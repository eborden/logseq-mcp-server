//! Reading a text from a file the caller names (ADR-0039, #768, wired into `check_links` by #769). The unit makes no
//! LogSeq call. The caller takes the permit of step 2 ([`FileTextReader::try_permit`]), then gives the unit the graph
//! directory LogSeq reported (`logseq.App.getCurrentGraph`) as an `Option<PathBuf>`.
//!
//! **This is the tool's only security boundary** (ADR-0039, point 12): within the allow-list the tool is a read
//! primitive, because a verdict quotes the text. So what a path may open is decided in one place, in the order of
//! point 14, and the code that reads a file can only be handed an [`AllowedFile`], a type that exists only after
//! the allow-list check (foundations 4.1, 4.2). The steps, as the ADR numbers them:
//!
//! 1. the path's syntax ([`FileTextReader::parse`]): absolute, at most 4,096 characters, no NUL, no expansion;
//! 2. the permit ([`Permits`]): taken before any filesystem call, so "busy" answers the same for every path;
//! 3. the graph directory (the caller's call, made only when [`FileTextReader::needs_graph_dir`] says so);
//! 4. the allowed directories, resolved on every call, never cached;
//! 5. the path resolved: every failure is the one "not a file the tool may read" refusal;
//! 6. the allow-list and the file rules (`judge`);
//! 7. the open, read-only, and the handle checks (`open_checked`);
//! 8. the size, the bounded read, the UTF-8 decode and the code-point count (`read_text`).
//!
//! Steps 4 to 8 run in one blocking task that owns the permit (point 16): nothing in `std::fs` cancels a system
//! call stuck on a network mount, so the timeout bounds the call and the permit bounds the threads.
//!
//! A refusal names the path as the caller gave it, one reason from a fixed list and the allowed directories as
//! configured. It never carries file contents, where a symlink pointed or whether a path outside exists (point 13).
//! An I/O error inside the allowed directories is an error that names the parameter and `ErrorKind` and never a
//! resolved path (BR-0003, point 14). Nothing here turns a failed read into an empty text.
//!
//! Unix only: the handle check needs `libc` and `MetadataExt` (ADR-0035 leaves Windows for its own PR). Elsewhere
//! every file is refused, so the feature is off and the crate still builds.
//!

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf, is_separator};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use super::MAX_TEXT_CHARS;
use crate::errors::{InvalidParameter, ToolError};

/// Most characters a path may have (ADR-0039, point 1).
pub const MAX_PATH_CHARS: usize = 4_096;

/// Most bytes a text of [`MAX_TEXT_CHARS`] code points can take: 4 per code point (point 5).
const MAX_TEXT_BYTES: usize = MAX_TEXT_CHARS * 4;

/// Most bytes one read takes: one more than a text can hold, so a longer file shows itself.
const MAX_READ_BYTES: u64 = MAX_TEXT_BYTES as u64 + 1;

/// How many reads run at once, whatever the number of calls (point 16).
pub const READ_PERMITS: usize = 4;

/// The file extensions a read may open, compared in ASCII case (point 10).
const EXTENSIONS: [&str; 3] = ["md", "org", "txt"];

/// The subdirectory of the graph where LogSeq keeps settings, custom CSS and backups (point 10). Compared in
/// ASCII case.
const GRAPH_SETTINGS_DIR: &str = "logseq";

/// What the refusal says in place of the graph directory's path when the graph call was not made (point 13).
const GRAPH_DIR_WORDS: &str = "the current graph's directory";

/// How much of an over-long path a refusal echoes, so a refusal can't be as large as its argument.
const ECHOED_PATH_CHARS: usize = 200;

// --- the one reason, the errors ---------------------------------------------------------------------------------

/// The fixed list of reasons a refusal gives (point 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Step 1: not an absolute path of at most 4,096 characters with no NUL.
    NotAbsolute,
    /// Steps 5 to 7: outside the allowed directories, excluded by the file rules, missing, or not resolvable. One
    /// reason for all of them, so the answer says nothing about a path outside (point 13).
    NotAllowed,
    /// Step 8, after the allow-list passed.
    TooLarge,
    /// Step 8, after the allow-list passed.
    NotUtf8,
}

impl Reason {
    fn text(self) -> String {
        match self {
            Reason::NotAbsolute => format!("not an absolute path of at most {MAX_PATH_CHARS} characters, without NUL or ~"),
            Reason::NotAllowed => "not a file the tool may read".to_owned(),
            Reason::TooLarge => format!("too large, more than {MAX_TEXT_CHARS} characters"),
            Reason::NotUtf8 => "not valid UTF-8".to_owned(),
        }
    }
}

/// A path the tool will not read: the parameter, the path as the caller gave it, the one reason and the allowed
/// directories as configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    param: &'static str,
    path: String,
    reason: Reason,
    dirs: Vec<String>,
}

impl Refusal {
    pub fn reason(&self) -> Reason {
        self.reason
    }

    /// The `InvalidParameter` for the parameter. Its text is fixed wording around the caller's own path, the
    /// reason and the directories as configured, so there is nowhere to put a file's contents or a link's target.
    pub fn into_invalid_parameter(self) -> InvalidParameter {
        let inline = self.param.strip_suffix("_path").unwrap_or(self.param);
        InvalidParameter {
            param: self.param.to_owned(),
            value: format!("{} ({})", serde_json::Value::String(self.path), self.reason.text()),
            expected: format!(
                "an absolute path to a .md, .org or .txt file under one of: {}. Dot-directories, dotfiles, the graph's \
                 logseq/ folder and files with more than one name are not read. To pass the text without a file, give {inline} instead of {}",
                self.dirs.join(", "),
                self.param
            ),
            example: None,
        }
    }
}

/// Why a read gave no text (ADR-0039, points 13, 14 and 16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileTextError {
    /// The caller's to fix: an `InvalidParameter` for the parameter.
    Refused(Refusal),
    /// Every read permit is held, so nothing was tried. The same for every path (step 2).
    Busy,
    /// An I/O error on a file inside the allowed directories (steps 7 and 8). The message is fixed text and the
    /// kind's own text, never a path (BR-0003).
    Io { param: &'static str, kind: io::ErrorKind },
    /// The read passed the allow-list and did not finish in time (steps 7 and 8). Before the allow-list passed a
    /// timeout is the one refusal.
    TimedOut { param: &'static str, timeout_ms: u64 },
}

impl From<FileTextError> for ToolError {
    fn from(error: FileTextError) -> Self {
        match error {
            FileTextError::Refused(refusal) => ToolError::InvalidParameter(refusal.into_invalid_parameter()),
            FileTextError::Busy => ToolError::Failed(
                "File reads are busy: other reads of files are still running. Try again in a moment, or pass the text inline \
                 (before, after) instead of a path."
                    .to_owned(),
            ),
            FileTextError::Io { param, kind } => ToolError::Failed(format!("could not read {param}: {kind}")),
            FileTextError::TimedOut { param, timeout_ms } => ToolError::Failed(format!(
                "Reading {param} did not finish within {timeout_ms}ms. The file may be on a slow or unreachable mount. \
                 Try again, or pass the text inline (before, after) instead of a path."
            )),
        }
    }
}

// --- the path, parsed -------------------------------------------------------------------------------------------

/// A path that has passed step 1: absolute, at most [`MAX_PATH_CHARS`] characters, no NUL, unexpanded. It is not
/// yet allowed to be read: only [`judge`] makes that (an [`AllowedFile`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePath {
    param: &'static str,
    raw: String,
}

impl FilePath {
    pub fn param(&self) -> &'static str {
        self.param
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }
}

/// Whether `path` as given has one of `dirs` as a prefix by whole path components and has no `.` or `..`
/// component (point 9). Only the strings count, never the filesystem: a path that exists and one that does not
/// give the same answer, which is what lets the caller decide to ask LogSeq for the graph directory without
/// telling anything about a path. Equal counts as a prefix.
///
/// `.` is looked for in the text, because `Path::components` drops a `.` inside a path.
pub fn lexically_under(path: &str, dirs: &[&Path]) -> bool {
    if path.split(is_separator).any(|part| part == "." || part == "..") {
        return false;
    }
    let path = Path::new(path);
    dirs.iter().any(|dir| path.starts_with(dir))
}

// --- the permits ------------------------------------------------------------------------------------------------

/// A process-wide count of reads allowed at once. Take one with [`Permits::try_acquire`] and move it into the
/// blocking task, which drops it when its last filesystem call returns. A caller that gave up does not give it
/// back, so a task stuck on a mount keeps its permit and at most [`READ_PERMITS`] such tasks exist.
#[derive(Debug, Clone)]
pub struct Permits {
    free: Arc<AtomicUsize>,
}

/// One read permit. Dropping it gives it back.
#[derive(Debug)]
pub struct Permit {
    free: Arc<AtomicUsize>,
}

impl Permits {
    pub fn new(count: usize) -> Permits {
        Permits { free: Arc::new(AtomicUsize::new(count)) }
    }

    /// The permits every reader of this process shares.
    pub fn process() -> Permits {
        static PROCESS: LazyLock<Permits> = LazyLock::new(|| Permits::new(READ_PERMITS));
        PROCESS.clone()
    }

    pub fn try_acquire(&self) -> Option<Permit> {
        self.free.fetch_update(Ordering::AcqRel, Ordering::Acquire, |free| free.checked_sub(1)).ok()?;
        Some(Permit { free: Arc::clone(&self.free) })
    }

    /// How many permits are free. Only the tests look.
    #[cfg(test)]
    pub fn available(&self) -> usize {
        self.free.load(Ordering::Acquire)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.free.fetch_add(1, Ordering::AcqRel);
    }
}

// --- the reader -------------------------------------------------------------------------------------------------

/// Reads the text of files under the allow-list of ADR-0039, points 6 to 11.
#[derive(Debug, Clone)]
pub struct FileTextReader {
    /// `LOGSEQ_MCP_FILE_DIRS`, as `Env` parsed it
    configured: Vec<PathBuf>,
    /// The timeout of the LogSeq client (`timeoutMs`)
    timeout: Duration,
    permits: Permits,
    /// A test names the temp directory here. `None` reads `std::env::temp_dir()` on every call (point 6).
    temp_dir: Option<PathBuf>,
}

/// A place a test can stop the task at (the seam of ADR-0039, point 15 and 16's tests). Production passes
/// [`no_seam`].
// The fields are read by the tests' seam only
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum Seam<'a> {
    /// Step 5 begins for the path at this position
    Resolving(usize),
    /// Step 6 accepted the file and step 7 has not opened it
    BeforeOpen(&'a Path),
}

pub(crate) fn no_seam(_: Seam<'_>) {}

/// What the task needs to know about each path, worked out from the caller's strings alone before any
/// filesystem call.
#[derive(Debug, Clone)]
struct Plan {
    path: FilePath,
    /// The path as given is not lexically under the temp or a configured directory, so the graph directory is
    /// one of the directories it is judged against (point 9)
    graph_applies: bool,
    /// The allowed directories as configured, for a refusal (point 13)
    dirs: Vec<String>,
}

impl Plan {
    fn refuse(&self, reason: Reason) -> FileTextError {
        refusal(self.path.param, &self.path.raw, reason, self.dirs.clone())
    }
}

fn refusal(param: &'static str, path: &str, reason: Reason, dirs: Vec<String>) -> FileTextError {
    let echoed: String = if path.chars().take(ECHOED_PATH_CHARS + 1).count() > ECHOED_PATH_CHARS {
        path.chars().take(ECHOED_PATH_CHARS).chain("...".chars()).collect()
    } else {
        path.to_owned()
    };
    FileTextError::Refused(Refusal { param, path: echoed, reason, dirs })
}

impl FileTextReader {
    /// `configured` is `Env::file_dirs`, `timeout` the LogSeq client's `timeoutMs`.
    pub fn new(configured: Vec<PathBuf>, timeout: Duration) -> FileTextReader {
        FileTextReader { configured, timeout, permits: Permits::process(), temp_dir: None }
    }

    fn temp_dir(&self) -> PathBuf {
        self.temp_dir.clone().unwrap_or_else(std::env::temp_dir)
    }

    /// The directories a path under none of them still has in common with every call: the temp directory and each
    /// configured directory, as configured (never resolved).
    fn lexical_dirs(&self) -> Vec<PathBuf> {
        std::iter::once(self.temp_dir()).chain(self.configured.iter().cloned()).collect()
    }

    /// Step 1: the caller's string, parsed once into a [`FilePath`] or refused. Nothing here touches the
    /// filesystem.
    pub fn parse(&self, param: &'static str, raw: &str) -> Result<FilePath, FileTextError> {
        let too_long = raw.chars().take(MAX_PATH_CHARS + 1).count() > MAX_PATH_CHARS;
        if too_long || raw.contains('\0') || !Path::new(raw).is_absolute() {
            return Err(refusal(param, raw, Reason::NotAbsolute, self.dirs_as_configured(None)));
        }
        Ok(FilePath { param, raw: raw.to_owned() })
    }

    /// Whether the call needs the graph directory: some path as given is not lexically under the temp or a
    /// configured directory (point 9). The caller asks LogSeq once if so, before any filesystem call.
    pub fn needs_graph_dir(&self, paths: &[FilePath]) -> bool {
        let dirs = self.lexical_dirs();
        let dirs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        paths.iter().any(|path| !lexically_under(&path.raw, &dirs))
    }

    /// The allowed directories as a refusal lists them (point 13): the temp directory as the platform names it,
    /// each configured entry as written and the graph directory as LogSeq reported it, or its description when it
    /// was not asked for.
    fn dirs_as_configured(&self, graph: Option<&Path>) -> Vec<String> {
        let mut dirs = vec![self.temp_dir().display().to_string()];
        dirs.extend(self.configured.iter().map(|dir| dir.display().to_string()));
        dirs.push(graph.map_or_else(|| GRAPH_DIR_WORDS.to_owned(), |graph| graph.display().to_string()));
        dirs
    }

    fn plan(&self, path: FilePath, graph_dir: Option<&Path>) -> Plan {
        let lexical = self.lexical_dirs();
        let lexical: Vec<&Path> = lexical.iter().map(PathBuf::as_path).collect();
        let graph_applies = !lexically_under(&path.raw, &lexical);
        let dirs = self.dirs_as_configured(graph_dir.filter(|_| graph_applies));
        Plan { path, graph_applies, dirs }
    }

    /// Step 2: one permit for the whole call, taken before any filesystem call and before the caller asks LogSeq for
    /// the graph directory, so that "busy" is the same answer for every path and costs no LogSeq call (point 14).
    pub fn try_permit(&self) -> Result<Permit, FileTextError> {
        self.permits.try_acquire().ok_or(FileTextError::Busy)
    }

    /// The same reader with its own pool of `count` permits in place of the process's, so a test can hold them all.
    pub fn with_permits(mut self, count: usize) -> FileTextReader {
        self.permits = Permits::new(count);
        self
    }

    /// Steps 2 to 8 for every path of one call: the texts in the order of `paths`, or the first failure. One
    /// permit and one blocking task serve the call, however many paths it has. `graph_dir` is what LogSeq
    /// reported when [`needs_graph_dir`](Self::needs_graph_dir) was true, else `None`, and only a path that
    /// needed it is judged against it.
    pub async fn read_texts(&self, paths: Vec<FilePath>, graph_dir: Option<PathBuf>) -> Result<Vec<String>, FileTextError> {
        self.read_texts_with(paths, graph_dir, no_seam).await
    }

    pub(crate) async fn read_texts_with(
        &self,
        paths: Vec<FilePath>,
        graph_dir: Option<PathBuf>,
        seam: impl Fn(Seam<'_>) + Send + 'static,
    ) -> Result<Vec<String>, FileTextError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        // Step 2, before the first filesystem call, so the answer depends on nothing about the paths
        let permit = self.try_permit()?;
        self.read_texts_permitted_with(permit, paths, graph_dir, seam).await
    }

    /// Steps 3 onward for a caller that took the permit of step 2 itself with [`try_permit`](Self::try_permit), so
    /// that it could ask LogSeq for the graph directory between the two. The permit moves into the blocking task.
    pub async fn read_texts_permitted(&self, permit: Permit, paths: Vec<FilePath>, graph_dir: Option<PathBuf>) -> Result<Vec<String>, FileTextError> {
        self.read_texts_permitted_with(permit, paths, graph_dir, no_seam).await
    }

    async fn read_texts_permitted_with(
        &self,
        permit: Permit,
        paths: Vec<FilePath>,
        graph_dir: Option<PathBuf>,
        seam: impl Fn(Seam<'_>) + Send + 'static,
    ) -> Result<Vec<String>, FileTextError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let plans: Arc<Vec<Plan>> = Arc::new(paths.into_iter().map(|path| self.plan(path, graph_dir.as_deref())).collect());
        let progress = Arc::new(AtomicUsize::new(encode_progress(0, Phase::Judging)));
        let job = {
            let (plans, progress) = (Arc::clone(&plans), Arc::clone(&progress));
            let (temp, configured) = (self.temp_dir(), self.configured.clone());
            move || {
                // Dropped when the last filesystem call returns, not when the caller stops waiting
                let _permit = permit;
                read_all(&plans, &temp, &configured, graph_dir.as_deref(), &progress, &seam)
            }
        };
        let timeout_ms = u64::try_from(self.timeout.as_millis()).unwrap_or(u64::MAX);
        match tokio::time::timeout(self.timeout, tokio::task::spawn_blocking(job)).await {
            Ok(Ok(result)) => result,
            // The task panicked: say so as an I/O failure, never as an empty text
            Ok(Err(_)) => Err(FileTextError::Io { param: plans[0].path.param, kind: io::ErrorKind::Other }),
            Err(_) => {
                let (index, phase) = decode_progress(&progress);
                let plan = &plans[index];
                match phase {
                    // Before the allow-list passed the server can't know whether the path is inside or outside
                    Phase::Judging => Err(plan.refuse(Reason::NotAllowed)),
                    Phase::Reading => Err(FileTextError::TimedOut { param: plan.path.param, timeout_ms }),
                }
            }
        }
    }
}

/// Which path the task is at and whether it has passed the allow-list, in one atomic number, so a timeout knows
/// whether it is the refusal of step 5 or a timeout error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Judging,
    Reading,
}

fn encode_progress(index: usize, phase: Phase) -> usize {
    index * 2 + usize::from(phase == Phase::Reading)
}

fn decode_progress(at: &AtomicUsize) -> (usize, Phase) {
    let value = at.load(Ordering::Acquire);
    (value / 2, if value % 2 == 1 { Phase::Reading } else { Phase::Judging })
}

// --- steps 4 to 8, in the blocking task ----------------------------------------------------------------------------

/// An allowed directory, resolved.
#[derive(Debug)]
struct AllowedDir {
    root: PathBuf,
    is_graph: bool,
}

/// The file that passed the allow-list: its resolved path and its device and inode as step 6 saw them. The only
/// thing [`read_text`] takes.
#[derive(Debug)]
struct AllowedFile {
    path: PathBuf,
    identity: Identity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
}

fn read_all(
    plans: &[Plan],
    temp: &Path,
    configured: &[PathBuf],
    graph_dir: Option<&Path>,
    progress: &AtomicUsize,
    seam: &dyn Fn(Seam<'_>),
) -> Result<Vec<String>, FileTextError> {
    // Step 4: the allowed directories, resolved now
    let mut dirs: Vec<AllowedDir> = std::iter::once(temp).chain(configured.iter().map(PathBuf::as_path)).filter_map(|dir| resolve_dir(dir, false)).collect();
    let graph = graph_dir.filter(|_| plans.iter().any(|plan| plan.graph_applies)).and_then(|dir| resolve_dir(dir, true));
    let temp_and_configured = dirs.len();
    dirs.extend(graph);
    // Steps 5 and 6 for every path, before any is opened
    let mut allowed = Vec::with_capacity(plans.len());
    for (index, plan) in plans.iter().enumerate() {
        progress.store(encode_progress(index, Phase::Judging), Ordering::Release);
        seam(Seam::Resolving(index));
        let candidates = if plan.graph_applies { &dirs[..] } else { &dirs[..temp_and_configured] };
        allowed.push(judge(plan, candidates)?);
    }
    // Steps 7 and 8
    let mut texts = Vec::with_capacity(plans.len());
    for (index, (plan, file)) in plans.iter().zip(&allowed).enumerate() {
        progress.store(encode_progress(index, Phase::Reading), Ordering::Release);
        seam(Seam::BeforeOpen(&file.path));
        texts.push(read_text(plan, file)?);
    }
    Ok(texts)
}

/// A directory resolved, or `None` when it contributes nothing to this call: it does not exist now, is not a
/// directory, or resolves to the filesystem root, which would turn the allow-list into "everything" (point 7).
/// A graph directory that is not absolute contributes nothing either (point 6). The same holds for the temp
/// directory, which the ADR does not name: a root there would be as wide.
fn resolve_dir(dir: &Path, is_graph: bool) -> Option<AllowedDir> {
    if !dir.is_absolute() {
        return None;
    }
    let root = fs::canonicalize(dir).ok()?;
    if root.parent().is_none() || !root.is_dir() {
        return None;
    }
    Some(AllowedDir { root, is_graph })
}

/// Steps 5 and 6: the path resolved with every symlink followed, then the allow-list and the file rules of point
/// 10, each judged against the same directory. Every failure is the one refusal.
fn judge(plan: &Plan, dirs: &[AllowedDir]) -> Result<AllowedFile, FileTextError> {
    let refuse = || plan.refuse(Reason::NotAllowed);
    let resolved = fs::canonicalize(&plan.path.raw).map_err(|_| refuse())?;
    let metadata = fs::metadata(&resolved).map_err(|_| refuse())?;
    let (identity, links) = identity_of(&metadata).ok_or_else(refuse)?;
    if !metadata.is_file() || links != 1 {
        return Err(refuse());
    }
    if !dirs.iter().any(|dir| rules_allow(dir, &resolved)) {
        return Err(refuse());
    }
    Ok(AllowedFile { path: resolved, identity })
}

/// The name rules of point 10 against one allowed directory. Each directory is judged alone (`any` at the caller), so
/// the graph's `logseq/` exclusion holds only for the graph's own entry: a graph directory that is also under the
/// temp directory or a configured one is open through that one (pinned by a test, current behaviour, not endorsed).
fn rules_allow(dir: &AllowedDir, resolved: &Path) -> bool {
    let Ok(below) = resolved.strip_prefix(&dir.root) else { return false };
    if below.as_os_str().is_empty() {
        return false;
    }
    let has_dot_component = below.components().any(|part| part.as_os_str().to_string_lossy().starts_with('.'));
    let in_settings = dir.is_graph
        && below.components().next().is_some_and(|first| first.as_os_str().to_string_lossy().eq_ignore_ascii_case(GRAPH_SETTINGS_DIR));
    let extension_ok = resolved
        .extension()
        .is_some_and(|extension| EXTENSIONS.iter().any(|allowed| extension.to_string_lossy().eq_ignore_ascii_case(allowed)));
    extension_ok && !has_dot_component && !in_settings
}

/// Steps 7 and 8 for one file that passed: open it, check the handle, read it under the cap and decode it.
fn read_text(plan: &Plan, file: &AllowedFile) -> Result<String, FileTextError> {
    let param = plan.path.param;
    let io_error = |error: io::Error| FileTextError::Io { param, kind: error.kind() };
    let handle = open_checked(plan, file)?;
    let size = handle.metadata().map_err(io_error)?.len();
    if size > MAX_TEXT_BYTES as u64 {
        return Err(plan.refuse(Reason::TooLarge));
    }
    let mut bytes = Vec::new();
    handle.take(MAX_READ_BYTES).read_to_end(&mut bytes).map_err(io_error)?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(plan.refuse(Reason::TooLarge));
    }
    // Never lossy: a replacement character would change the prose check (point 5). No trimming, no newline change.
    let text = String::from_utf8(bytes).map_err(|_| plan.refuse(Reason::NotUtf8))?;
    if text.chars().take(MAX_TEXT_CHARS + 1).count() > MAX_TEXT_CHARS {
        return Err(plan.refuse(Reason::TooLarge));
    }
    Ok(text)
}

/// Step 7 (point 15): open read-only, then judge the handle and not the path. The final component must not be a
/// link (`O_NOFOLLOW`) and the open must not wait on a FIFO that was swapped in (`O_NONBLOCK`). Then `fstat` on
/// the handle must give the device and inode step 6 saw, a regular file and a link count of 1.
#[cfg(unix)]
fn open_checked(plan: &Plan, file: &AllowedFile) -> Result<File, FileTextError> {
    use std::os::unix::fs::OpenOptionsExt;

    let param = plan.path.param;
    let handle = match fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&file.path) {
        Ok(handle) => handle,
        // The file became a link since step 6: that is a swap, not an I/O error
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => return Err(plan.refuse(Reason::NotAllowed)),
        Err(error) => return Err(FileTextError::Io { param, kind: error.kind() }),
    };
    let metadata = handle.metadata().map_err(|error| FileTextError::Io { param, kind: error.kind() })?;
    if handle_is_the_checked_file(&metadata, file.identity) { Ok(handle) } else { Err(plan.refuse(Reason::NotAllowed)) }
}

#[cfg(not(unix))]
fn open_checked(plan: &Plan, _file: &AllowedFile) -> Result<File, FileTextError> {
    Err(plan.refuse(Reason::NotAllowed))
}

/// The handle's own metadata is what step 6 judged: same device and inode, a regular file, one name.
fn handle_is_the_checked_file(handle: &Metadata, checked: Identity) -> bool {
    matches!(identity_of(handle), Some((identity, 1)) if identity == checked && handle.is_file())
}

/// The device and inode of a file and its link count.
#[cfg(unix)]
fn identity_of(metadata: &Metadata) -> Option<(Identity, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((Identity { device: metadata.dev(), inode: metadata.ino() }, metadata.nlink()))
}

#[cfg(not(unix))]
fn identity_of(_metadata: &Metadata) -> Option<(Identity, u64)> {
    None
}

#[cfg(test)]
mod tests;
