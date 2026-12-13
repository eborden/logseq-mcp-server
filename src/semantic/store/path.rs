//! Where the index file may live (ADR-0040 point 8, BR-0002): outside the repository and outside the graph directory.
//!
//! [`IndexPath`] is the only way to name the file to the store, and it refuses a path inside any of the keep-out roots it
//! is **given**: `IndexPath::parse(&path, &[])` accepts any absolute path. The store takes the places to keep out as an
//! argument and does not look for them: the graph directory is what LogSeq reports, the repository is where the server
//! was started from, and the caller (the reconciler, #788) knows both and has to pass both. [`repository_root`] finds the
//! second. So the type guarantees "not inside the roots passed in", and that the right roots are passed is the caller's to
//! keep and to test (the test here covers the config-derived path against the repository).
//!
//! The check is on the path as the file system resolves it, so a link into the graph, a `..` that climbs
//! back into it, or a different spelling of the same place is caught. It never reads a file.

use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The index file's name in the directory of the config file.
pub const INDEX_FILE_NAME: &str = "semantic-index.sqlite";

/// Why a path can't be the index's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathRefusal {
    /// A relative path names another file for each working directory.
    NotAbsolute,
    /// A `..` component, which the check would have to resolve against files that may change.
    ParentComponent,
    /// The path has no file name (the filesystem root).
    NoFileName,
    /// The path names a directory.
    IsADirectory,
    /// It is, or leads through a link that is, inside the repository or the graph directory.
    InsideKeepOut,
    /// A link on the way (or the file itself) points nowhere, so where it would write can't be known.
    Unresolvable,
}

impl fmt::Display for PathRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PathRefusal::NotAbsolute => "the index path must be absolute",
            PathRefusal::ParentComponent => "the index path must not contain a `..` component",
            PathRefusal::NoFileName => "the index path must name a file",
            PathRefusal::IsADirectory => "the index path names a directory",
            PathRefusal::InsideKeepOut => "the index must not be inside the repository or the graph directory",
            PathRefusal::Unresolvable => "the index path goes through a link that points nowhere",
        })
    }
}

impl std::error::Error for PathRefusal {}

/// A place the index file may be created in or opened from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexPath(PathBuf);

impl IndexPath {
    /// `candidate`, if it is an absolute path to a file (or a place for one) that is not inside any of `keep_out`.
    ///
    /// The comparison is by path components, ignoring case (a case-insensitive disk would otherwise let
    /// `Graph` stand for `graph`), after following every link that exists. A root that doesn't exist yet is compared as written.
    pub fn parse(candidate: &Path, keep_out: &[PathBuf]) -> Result<IndexPath, PathRefusal> {
        if !candidate.is_absolute() {
            return Err(PathRefusal::NotAbsolute);
        }
        if candidate.components().any(|c| c == Component::ParentDir) {
            return Err(PathRefusal::ParentComponent);
        }
        if candidate.file_name().is_none() {
            return Err(PathRefusal::NoFileName);
        }
        let resolved = resolve(candidate)?;
        if resolved.is_dir() {
            return Err(PathRefusal::IsADirectory);
        }
        if keep_out.iter().any(|root| is_inside(&resolved, &resolve_lenient(root))) {
            return Err(PathRefusal::InsideKeepOut);
        }
        Ok(IndexPath(candidate.components().collect()))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

/// The index file next to the config file: `<config directory>/semantic-index.sqlite`, or `None` when the config path has no directory.
/// The path comes from the config file's actual location, so `LOGSEQ_MCP_CONFIG` moves the index with it.
pub fn default_index_path(config_path: &Path) -> Option<PathBuf> {
    config_path.parent().map(|directory| directory.join(INDEX_FILE_NAME))
}

/// The nearest directory at or above `start` that holds a `.git` entry: the repository a server started from a checkout belongs to.
pub fn repository_root(start: &Path) -> Option<PathBuf> {
    start.ancestors().find(|directory| directory.join(".git").symlink_metadata().is_ok()).map(Path::to_path_buf)
}

/// `path` with every link that exists followed: the deepest existing ancestor canonicalised, the rest appended as written.
fn resolve(path: &Path) -> Result<PathBuf, PathRefusal> {
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    let mut ancestor = path;
    loop {
        match ancestor.canonicalize() {
            Ok(real) => return Ok(missing.iter().rev().fold(real, |built, name| built.join(name))),
            Err(error) if error.kind() == io::ErrorKind::NotFound && ancestor.symlink_metadata().is_err() => {
                // Nothing there at all: the file is yet to be created, so look one level up.
                match (ancestor.file_name(), ancestor.parent()) {
                    (Some(name), Some(parent)) => {
                        missing.push(name);
                        ancestor = parent;
                    }
                    _ => return Err(PathRefusal::Unresolvable),
                }
            }
            // Something is there, and can't be followed: a dangling link, or a directory this process may not enter.
            Err(_) => return Err(PathRefusal::Unresolvable),
        }
    }
}

/// [`resolve`] for a place to keep out: one that can't be resolved is compared as written, since refusing the
/// index over a root that is unreadable would say nothing about where the index is.
fn resolve_lenient(root: &Path) -> PathBuf {
    resolve(root).unwrap_or_else(|_| root.components().collect())
}

/// Whether `path` is `root` or below it, by whole components and ignoring case.
fn is_inside(path: &Path, root: &Path) -> bool {
    let fold = |p: &Path| -> Vec<String> { p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect() };
    let (path, root) = (fold(path), fold(root));
    !root.is_empty() && path.starts_with(&root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> tempdir::Dir {
        tempdir::Dir::new()
    }

    /// A scratch directory under the system temp directory, removed on drop. (`tempfile` is not a dependency.)
    mod tempdir {
        use std::path::{Path, PathBuf};
        use std::sync::atomic::{AtomicU32, Ordering};

        pub struct Dir(PathBuf);
        static COUNTER: AtomicU32 = AtomicU32::new(0);

        impl Dir {
            pub fn new() -> Dir {
                let path = std::env::temp_dir().join(format!("logseq-mcp-path-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
                std::fs::create_dir_all(&path).unwrap();
                Dir(path.canonicalize().unwrap())
            }
            pub fn path(&self) -> &Path {
                &self.0
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn a_file_outside_every_keep_out_root_is_accepted_even_when_it_does_not_exist() {
        let dir = temp();
        let graph = dir.path().join("graph");
        std::fs::create_dir_all(&graph).unwrap();
        let wanted = dir.path().join("config").join("semantic-index.sqlite");
        let parsed = IndexPath::parse(&wanted, &[graph]).unwrap();
        assert_eq!(parsed.as_path(), wanted);
    }

    #[test]
    fn a_path_inside_a_keep_out_root_is_refused_however_it_is_spelled() {
        let dir = temp();
        let graph = dir.path().join("Graph");
        std::fs::create_dir_all(graph.join("pages")).unwrap();
        let roots = [graph.clone()];
        assert_eq!(IndexPath::parse(&graph.join("index.sqlite"), &roots), Err(PathRefusal::InsideKeepOut));
        assert_eq!(IndexPath::parse(&graph.join("pages").join("deeper").join("index.sqlite"), &roots), Err(PathRefusal::InsideKeepOut));
        // The same place in another case, as a case-insensitive disk would see it.
        assert_eq!(IndexPath::parse(&dir.path().join("graph").join("index.sqlite"), &roots), Err(PathRefusal::InsideKeepOut));
        // A neighbour whose name only starts the same is not inside.
        assert!(IndexPath::parse(&dir.path().join("Graph-notes").join("index.sqlite"), &roots).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_into_a_keep_out_root_does_not_hide_it() {
        let dir = temp();
        let graph = dir.path().join("graph");
        std::fs::create_dir_all(&graph).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::os::unix::fs::symlink(&graph, &elsewhere).unwrap();
        let roots = [graph];
        assert_eq!(IndexPath::parse(&elsewhere.join("index.sqlite"), &roots), Err(PathRefusal::InsideKeepOut));
        let dangling = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling).unwrap();
        assert_eq!(IndexPath::parse(&dangling, &roots), Err(PathRefusal::Unresolvable));
        assert_eq!(IndexPath::parse(&dangling.join("index.sqlite"), &roots), Err(PathRefusal::Unresolvable));
    }

    #[test]
    fn a_path_that_is_not_a_plain_absolute_file_is_refused() {
        let dir = temp();
        assert_eq!(IndexPath::parse(Path::new("relative/index.sqlite"), &[]), Err(PathRefusal::NotAbsolute));
        assert_eq!(IndexPath::parse(&dir.path().join("a").join("..").join("index.sqlite"), &[]), Err(PathRefusal::ParentComponent));
        assert_eq!(IndexPath::parse(Path::new("/"), &[]), Err(PathRefusal::NoFileName));
        assert_eq!(IndexPath::parse(dir.path(), &[]), Err(PathRefusal::IsADirectory));
    }

    #[test]
    fn the_default_path_sits_next_to_the_config_file() {
        assert_eq!(default_index_path(Path::new("/home/alice/.logseq-mcp/config.json")), Some(PathBuf::from("/home/alice/.logseq-mcp/semantic-index.sqlite")));
        assert_eq!(default_index_path(Path::new("/tmp/instance/config.json")), Some(PathBuf::from("/tmp/instance/semantic-index.sqlite")));
    }

    #[test]
    fn the_repository_root_is_the_nearest_directory_with_a_git_entry() {
        let dir = temp();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src").join("deep")).unwrap();
        assert_eq!(repository_root(&repo.join("src").join("deep")), Some(repo.clone()));
        assert_eq!(repository_root(&repo), Some(repo));
    }
}
