//! The project a session is in (ADR-0050 points 2 to 4): the folder the session was started in, or the git repository
//! around it, named by its path from the home directory. With memory on, the server instructions name that project's
//! memory folder.
//!
//! [`find_project`] reads the filesystem once, at startup, within [`LOOKUP_TIMEOUT`]. The only file it opens is a
//! `.git` that is a regular file and not a link, at most [`MAX_GIT_FILE_BYTES`] of it, for its `gitdir:` line. Nothing
//! that line names is opened or looked up, and no program is run. Neither the path, the name nor the file's text is
//! ever logged (ADR-0004): this module writes nothing, and the `Debug` of its types redacts them.

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// The time the whole lookup is given, so a stuck mount can't hold up startup. Past it there is no project.
pub const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
/// The most of a `.git` file that is read. A longer one is not read at all.
pub const MAX_GIT_FILE_BYTES: u64 = 4096;
/// The longest project name.
pub const MAX_NAME_CHARS: usize = 64;
/// What a name over [`MAX_NAME_CHARS`] keeps of its end, before `_` and 8 hex digits.
const CUT_NAME_CHARS: usize = 55;
/// What the name of a folder outside the home directory starts with.
const OUTSIDE_HOME_PREFIX: &str = "root_";

/// The directory `CLAUDE_PROJECT_DIR` names, and the home directory: parsed by [`crate::env`], both absolute. Whether
/// they exist is judged by [`find_project`].
#[derive(Clone, PartialEq, Eq)]
pub struct ProjectDir {
    dir: PathBuf,
    home: Option<PathBuf>,
}

/// Never prints a path (ADR-0004), so a `{:?}` of this or of [`crate::env::Env`] in a log line stays safe.
impl fmt::Debug for ProjectDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProjectDir(<redacted>)")
    }
}

impl ProjectDir {
    /// `None`, which is no project, for a value that is unset, empty or not absolute. A home directory that is not
    /// absolute is no home directory. Neither path is trimmed: a directory name may end in a space.
    pub fn parse(raw: Option<&str>, home: Option<&Path>) -> Option<ProjectDir> {
        let dir = Path::new(raw?);
        dir.is_absolute().then(|| ProjectDir { dir: dir.to_owned(), home: home.filter(|home| home.is_absolute()).map(Path::to_owned) })
    }
}

/// A project's name: one segment of the memory path grammar (`src/memory/path.rs`), at most [`MAX_NAME_CHARS`] long.
/// It can only be made by [`name_of`].
#[derive(Clone, PartialEq, Eq)]
pub struct ProjectName(String);

/// Never prints the name (ADR-0004): it spells the folders above the project.
impl fmt::Debug for ProjectName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProjectName(<redacted>)")
    }
}

impl ProjectName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The session's project, or `None`: not a directory, the home directory or the filesystem root, a path with nothing
/// to spell it by, or a lookup that takes longer than [`LOOKUP_TIMEOUT`].
pub fn find_project(project_dir: &ProjectDir) -> Option<ProjectName> {
    let project_dir = project_dir.clone();
    within(LOOKUP_TIMEOUT, move || lookup(&project_dir))
}

/// `work`'s answer if it comes within `limit`. It runs on a thread that is never joined: one stuck on a dead mount is
/// left behind, and the process can still exit.
fn within<T: Send + 'static>(limit: Duration, work: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    let (sender, receiver) = mpsc::sync_channel(1);
    // A send that finds nobody waiting is a late answer, and is dropped
    thread::Builder::new().name("project-lookup".to_owned()).spawn(move || drop(sender.send(work()))).ok()?;
    receiver.recv_timeout(limit).ok().flatten()
}

fn lookup(project_dir: &ProjectDir) -> Option<ProjectName> {
    // Both with links resolved, so where the search stops doesn't depend on how either path is spelled
    let dir = fs::canonicalize(&project_dir.dir).ok().filter(|dir| dir.is_dir())?;
    let home = project_dir.home.as_ref().map(|home| fs::canonicalize(home).unwrap_or_else(|_| home.clone()));
    let home = home.as_deref();
    let folder = project_folder(&dir, home);
    if Some(folder.as_path()) == home || folder.parent().is_none() {
        return None;
    }
    name_of(&folder, home)
}

/// The folder the first `.git` entry stands for, looking in `dir` and then in each parent, and stopping before `home`.
/// With none, `dir` itself.
fn project_folder(dir: &Path, home: Option<&Path>) -> PathBuf {
    for holder in dir.ancestors().take_while(|folder| Some(*folder) != home) {
        let entry = holder.join(".git");
        // of the entry itself, so a link is never followed
        if let Ok(metadata) = fs::symlink_metadata(&entry) {
            return folder_of(holder, &entry, &metadata);
        }
    }
    dir.to_owned()
}

/// The project folder of the `.git` entry `holder` holds. Only a regular file is read. A directory, a link and anything
/// else (a FIFO, say) stand for `holder`, as does a file that says nothing.
fn folder_of(holder: &Path, entry: &Path, metadata: &fs::Metadata) -> PathBuf {
    metadata
        .is_file()
        .then(|| read_gitdir(entry))
        .flatten()
        .and_then(|gitdir| repository_of(&normalised(&holder.join(gitdir))))
        .unwrap_or_else(|| holder.to_owned())
}

/// The path on the `gitdir:` line of a `.git` file: `None` when the file can't be read, is no longer a regular file
/// once open, is over [`MAX_GIT_FILE_BYTES`] or has no such line.
fn read_gitdir(entry: &Path) -> Option<PathBuf> {
    let file = open_without_following(entry)?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_GIT_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_GIT_FILE_BYTES).read_to_end(&mut bytes).ok()?;
    let line = bytes.split(|&byte| byte == b'\n').find_map(|line| line.strip_prefix(b"gitdir:"))?;
    let path = line.strip_suffix(b"\r").unwrap_or(line).trim_ascii_start();
    (!path.is_empty()).then(|| path_from_bytes(path))
}

/// The entry was a regular file a moment ago. Should it be swapped since, a link is not followed (`O_NOFOLLOW`) and a
/// FIFO is not waited on (`O_NONBLOCK`).
#[cfg(unix)]
fn open_without_following(path: &Path) -> Option<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()
}

#[cfg(not(unix))]
fn open_without_following(path: &Path) -> Option<fs::File> {
    fs::File::open(path).ok()
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// `path`, which is absolute, with `.` and `..` resolved as text: no filesystem call.
fn normalised(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            // does nothing at the root
            Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other),
        }
    }
    normal
}

/// The project folder a git directory's normalised path names (ADR-0050 point 3), or `None` when no part of it does.
fn repository_of(gitdir: &Path) -> Option<PathBuf> {
    let parts: Vec<&OsStr> = gitdir.components().map(Component::as_os_str).collect();
    // `<main>/.git/worktrees/<id>`, a submodule's `<super>/.git/modules/<name>`, `atlas/.bare/worktrees/<id>`
    if let Some(at) = parts.iter().position(|part| *part == ".git" || *part == ".bare") {
        return Some(parts[..at].iter().collect());
    }
    // a bare repository, `<name>.git`. `...git` and `..git` name none: a `.` or `..` put back in the path would not be
    // normalised, and could spell the home directory or the root
    let (at, stem) = parts.iter().enumerate().rev().find_map(|(at, part)| {
        let stem = part.as_encoded_bytes().strip_suffix(b".git")?;
        (!matches!(stem, b"" | b"." | b"..")).then_some((at, stem))
    })?;
    Some(parts[..at].iter().collect::<PathBuf>().join(path_from_bytes(stem)))
}

/// The name of a project folder (ADR-0050 point 4), from its path below `home`, or from the root when it is not below
/// it. `None` when nothing in the path can be spelled. It reads nothing.
pub fn name_of(folder: &Path, home: Option<&Path>) -> Option<ProjectName> {
    let (path, prefix) = match home.and_then(|home| folder.strip_prefix(home).ok()) {
        Some(below) => (below.components().map(|part| part.as_os_str().as_encoded_bytes()).collect::<Vec<_>>().join(&b'/'), ""),
        None => (folder.as_os_str().as_encoded_bytes().to_vec(), OUTSIDE_HOME_PREFIX),
    };
    // every run of other bytes (`/`, `_` and non-ASCII letters among them) is one `-`
    let words: Vec<String> = path
        .split(|byte| !byte.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| word.iter().map(|byte| char::from(byte.to_ascii_lowercase())).collect())
        .collect();
    if words.is_empty() {
        return None;
    }
    let name = format!("{prefix}{}", words.join("-"));
    if name.len() <= MAX_NAME_CHARS {
        return Some(ProjectName(name));
    }
    // the name is ASCII, so any byte index is a character boundary
    let end = name[name.len() - CUT_NAME_CHARS..].trim_start_matches('-');
    // the first 8 hex digits are the high half
    Some(ProjectName(format!("{end}_{:08x}", fnv1a_64(&path) >> 32)))
}

/// The 64-bit FNV-1a hash.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_that_outlasts_the_limit_gives_nothing_and_is_not_waited_for() {
        let (release, blocked) = mpsc::channel::<()>();
        let started = std::time::Instant::now();
        let answer = within(Duration::from_millis(50), move || blocked.recv().ok());
        assert_eq!(answer, None);
        assert!(started.elapsed() < Duration::from_secs(5), "waited {:?}", started.elapsed());
        drop(release);
    }

    #[test]
    fn work_within_the_limit_gives_its_answer_and_a_panic_gives_none() {
        assert_eq!(within(Duration::from_secs(5), || Some(1)), Some(1));
        assert_eq!(within::<u8>(Duration::from_secs(5), || panic!("made-up failure")), None);
    }

    #[test]
    fn the_whole_lookup_is_given_two_seconds() {
        assert_eq!(LOOKUP_TIMEOUT, Duration::from_secs(2));
    }

    #[test]
    fn a_dot_and_a_dot_dot_are_resolved_as_text() {
        for (path, expected) in [("/a/b/./c/../d", "/a/b/d"), ("/a/../../b", "/b"), ("/..", "/"), ("/a//b/", "/a/b")] {
            assert_eq!(normalised(Path::new(path)), Path::new(expected), "{path}");
        }
    }

    #[test]
    fn the_hash_is_fnv_1a() {
        // the published values for the empty string and "a"
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn no_debug_shows_a_path_or_a_name() {
        let dir = ProjectDir::parse(Some("/home/alice/project-atlas"), Some(Path::new("/home/alice"))).unwrap();
        let name = name_of(Path::new("/home/alice/project-atlas"), Some(Path::new("/home/alice"))).unwrap();
        let shown = format!("{dir:?} {name:?}");
        assert!(!shown.contains("alice") && !shown.contains("atlas"), "{shown}");
    }
}
