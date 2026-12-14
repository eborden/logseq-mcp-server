//! The tests of the file-read unit (ADR-0039, #768). Every file is made up and lives in a per-test directory
//! under the platform temp directory, which each test pins to its own `tmp/` so that nothing else on the machine
//! is read. No LogSeq is involved: the graph directory is an argument.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::*;

static NEXT_WORLD: AtomicUsize = AtomicUsize::new(0);

/// A scratch directory with the directories a test needs, resolved so that its paths are the same spelled
/// either way (on macOS the temp directory is behind a link).
struct World {
    root: PathBuf,
}

impl World {
    fn new() -> World {
        let name = format!("lsmcp-file-text-{}-{}", std::process::id(), NEXT_WORLD.fetch_add(1, Ordering::SeqCst));
        let root = fs::canonicalize(std::env::temp_dir()).unwrap().join(name);
        for dir in ["tmp", "graph", "conf", "outside"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        World { root }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn text(&self, relative: &str) -> String {
        self.path(relative).display().to_string()
    }

    fn write(&self, relative: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    /// The temp directory is `tmp/`, one directory is configured (`conf/`), and four permits.
    fn reader(&self) -> FileTextReader {
        FileTextReader {
            configured: vec![self.path("conf")],
            timeout: Duration::from_secs(10),
            permits: Permits::new(READ_PERMITS),
            temp_dir: Some(self.path("tmp")),
        }
    }

    fn graph(&self) -> Option<PathBuf> {
        Some(self.path("graph"))
    }

    /// The directories a refusal lists for a path that needs the graph directory.
    fn dirs_with_graph(&self) -> String {
        format!("{}, {}, {}", self.text("tmp"), self.text("conf"), self.text("graph"))
    }

    /// The directories a refusal lists when the graph call was not made.
    fn dirs_without_graph(&self) -> String {
        format!("{}, {}, {GRAPH_DIR_WORDS}", self.text("tmp"), self.text("conf"))
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // a test that made a directory unreadable
        if let Ok(entries) = fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let _ = fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o755));
            }
        }
        let _ = fs::set_permissions(self.path("tmp/locked"), fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The caller's side: parse, then read the one path.
async fn read_with(reader: &FileTextReader, param: &'static str, path: &str, graph: Option<PathBuf>) -> Result<String, FileTextError> {
    let path = reader.parse(param, path)?;
    let graph = if reader.needs_graph_dir(std::slice::from_ref(&path)) { graph } else { None };
    reader.read_texts(vec![path], graph).await.map(|mut texts| texts.remove(0))
}

async fn read(w: &World, path: &str) -> Result<String, FileTextError> {
    read_with(&w.reader(), "before_path", path, w.graph()).await
}

/// The text a refusal of `before_path` has, written out here and not built by the code under test.
fn expected_text(path: &str, reason: &str, dirs: &str) -> String {
    format!(
        "Invalid parameter 'before_path': {} ({reason})\n\nExpected: an absolute path to a .md, .org or .txt file under one of: {dirs}. \
         Dot-directories, dotfiles, the graph's logseq/ folder and files with more than one name are not read. \
         To pass the text without a file, give before instead of before_path",
        serde_json::Value::String(path.to_owned())
    )
}

const NOT_ALLOWED: &str = "not a file the tool may read";

/// The refusal as the caller sees it, which must be exactly `expected`, and must hold none of the `secrets`.
fn assert_refused(result: Result<String, FileTextError>, expected: String, secrets: &[&str]) {
    let error = result.expect_err("a refusal");
    assert!(matches!(error, FileTextError::Refused(_)), "{error:?}");
    let message = ToolError::from(error).to_string();
    assert_eq!(message, expected);
    for secret in secrets {
        assert!(!message.contains(secret), "{secret} is in {message}");
    }
}

/// A path that is refused as one that the tool may not read, with the graph call made.
async fn assert_not_allowed(w: &World, path: &Path, secrets: &[&str]) {
    let path = path.display().to_string();
    assert_refused(read(w, &path).await, expected_text(&path, NOT_ALLOWED, &w.dirs_with_graph()), secrets);
}

// --- the lexical test (point 9) -----------------------------------------------------------------------------------

#[test]
fn the_lexical_test_is_prefix_by_whole_components_with_no_dot_components() {
    let dirs = [Path::new("/tmp/jobs"), Path::new("/var/scratch/")];
    for (path, expected) in [
        ("/tmp/jobs/a.md", true),
        ("/tmp/jobs/deep/er/a.md", true),
        ("/tmp/jobs", true),
        ("/tmp/jobs/", true),
        ("/tmp//jobs//a.md", true),
        ("/var/scratch/a.md", true),
        ("/var/scratch", true),
        // not by whole components
        ("/tmp/jobs-evil/a.md", false),
        ("/tmp/jobsa.md", false),
        ("/tmp/job/a.md", false),
        ("/tmp/a.md", false),
        ("/tmp", false),
        ("/", false),
        // a `.` or `..` anywhere, even where it only names the same place
        ("/tmp/jobs/./a.md", false),
        ("/tmp/jobs/../jobs/a.md", false),
        ("/tmp/jobs/../../etc/a.md", false),
        ("/tmp/./jobs/a.md", false),
        ("/tmp/jobs/a/..", false),
        ("/tmp/jobs/.", false),
        // dotfiles and names that only start with dots are names
        ("/tmp/jobs/.hidden/a.md", true),
        ("/tmp/jobs/..a/b.md", true),
        ("/tmp/jobs/a..md", true),
        // not absolute: no prefix by components
        ("tmp/jobs/a.md", false),
        ("~/jobs/a.md", false),
        ("", false),
    ] {
        assert_eq!(lexically_under(path, &dirs), expected, "{path:?}");
    }
    assert!(!lexically_under("/tmp/jobs/a.md", &[]));
}

#[test]
fn a_configured_root_is_a_lexical_prefix_of_everything() {
    // as configured: the root contributes nothing when the call is judged, see the test of that below
    assert!(lexically_under("/etc/a.md", &[Path::new("/")]));
}

// --- the path's syntax (point 1) ------------------------------------------------------------------------------------

#[tokio::test]
async fn a_path_that_is_not_absolute_is_refused_before_anything_is_looked_at() {
    let w = World::new();
    let reader = w.reader();
    let long = format!("/{}.md", "a".repeat(MAX_PATH_CHARS));
    for path in ["note.md", "./note.md", "../note.md", "~/note.md", "$HOME/note.md", "", "a\0b.md", "/tmp/a\0b.md", long.as_str()] {
        let error = reader.parse("before_path", path).expect_err(path);
        let echoed: String = path.chars().take(ECHOED_PATH_CHARS + 1).collect();
        let shown = if path.chars().count() > ECHOED_PATH_CHARS { format!("{}...", &echoed[..ECHOED_PATH_CHARS]) } else { path.to_owned() };
        assert_eq!(
            ToolError::from(error).to_string(),
            expected_text(
                &shown,
                &format!("not an absolute path of at most {MAX_PATH_CHARS} characters, without NUL or ~"),
                &w.dirs_without_graph()
            ),
            "{path:?}"
        );
    }
}

#[tokio::test]
async fn a_path_of_exactly_the_longest_length_passes_the_syntax() {
    let w = World::new();
    let path = format!("/{}.md", "a".repeat(MAX_PATH_CHARS - 4));
    assert_eq!(path.chars().count(), MAX_PATH_CHARS);
    assert!(w.reader().parse("before_path", &path).is_ok());
    // a code point is a character, not a byte
    let wide = format!("/{}.md", "é".repeat(MAX_PATH_CHARS - 4));
    assert!(w.reader().parse("before_path", &wide).is_ok());
    let over = format!("/{}.md", "é".repeat(MAX_PATH_CHARS - 3));
    assert!(w.reader().parse("before_path", &over).is_err());
}

#[tokio::test]
async fn a_parsed_path_that_does_not_exist_is_still_a_path() {
    let w = World::new();
    let path = w.text("tmp/not-made.md");
    assert_eq!(w.reader().parse("after_path", &path).unwrap().as_str(), path);
    assert_eq!(w.reader().parse("after_path", &path).unwrap().param(), "after_path");
}

// --- what is accepted (points 4, 6, 10) -----------------------------------------------------------------------------

#[tokio::test]
async fn a_file_is_read_as_it_is_with_no_trimming_and_no_newline_change() {
    let w = World::new();
    let text = "  Alice\r\n\r\n- [[Bob]] and café \u{feff}\r\n  last line, no newline  ";
    let path = w.write("tmp/note.md", text);
    assert_eq!(read(&w, &path.display().to_string()).await.unwrap(), text);
}

#[tokio::test]
async fn an_empty_file_is_an_empty_text() {
    let w = World::new();
    let path = w.write("tmp/empty.md", "");
    assert_eq!(read(&w, &path.display().to_string()).await.unwrap(), "");
}

#[tokio::test]
async fn a_file_under_each_of_the_three_allowed_directories_is_read() {
    let w = World::new();
    for (path, text) in [("tmp/job/raw.txt", "temp"), ("conf/note.org", "configured"), ("graph/pages/page.md", "graph")] {
        let path = w.write(path, text);
        assert_eq!(read(&w, &path.display().to_string()).await.unwrap(), text, "{path:?}");
    }
}

#[tokio::test]
async fn the_three_extensions_are_read_in_any_ascii_case_and_judged_on_the_resolved_name() {
    let w = World::new();
    for name in ["a.md", "a.org", "a.txt", "a.MD", "a.Org", "a.TXT", "a.b.md"] {
        let path = w.write(&format!("tmp/{name}"), "x");
        assert_eq!(read(&w, &path.display().to_string()).await.unwrap(), "x", "{name}");
    }
    // a link is judged by the file it points at
    let target = w.write("tmp/real.TXT", "linked");
    symlink(&target, w.path("tmp/link.md")).unwrap();
    assert_eq!(read(&w, &w.text("tmp/link.md")).await.unwrap(), "linked");
}

#[tokio::test]
async fn a_link_that_stays_inside_the_temp_directory_is_read() {
    let w = World::new();
    let target = w.write("tmp/real/note.md", "inside");
    symlink(&target, w.path("tmp/alias.md")).unwrap();
    symlink(w.path("tmp/real"), w.path("tmp/dir-alias")).unwrap();
    assert_eq!(read(&w, &w.text("tmp/alias.md")).await.unwrap(), "inside");
    assert_eq!(read(&w, &w.text("tmp/dir-alias/note.md")).await.unwrap(), "inside");
}

#[tokio::test]
async fn a_path_spelled_with_a_link_to_the_temp_directory_makes_the_graph_call_and_is_read() {
    // the caller's spelling is not under the temp directory as configured, so the graph call is made (point 9)
    let w = World::new();
    w.write("tmp/note.md", "via a link");
    symlink(w.path("tmp"), w.path("outside/tmp-link")).unwrap();
    let path = w.reader().parse("before_path", &w.text("outside/tmp-link/note.md")).unwrap();
    assert!(w.reader().needs_graph_dir(&[path]));
    assert_eq!(read(&w, &w.text("outside/tmp-link/note.md")).await.unwrap(), "via a link");
}

#[tokio::test]
async fn the_cap_is_50000_code_points_and_200000_bytes() {
    let w = World::new();
    // 50,000 four-byte code points are 200,000 bytes, exactly at both caps
    let at_the_cap = "😀".repeat(MAX_TEXT_CHARS);
    assert_eq!(at_the_cap.len(), 200_000);
    w.write("tmp/cap.md", &at_the_cap);
    assert_eq!(read(&w, &w.text("tmp/cap.md")).await.unwrap(), at_the_cap);
    // 50,000 three-byte code points are under the byte cap
    w.write("tmp/three.md", "€".repeat(MAX_TEXT_CHARS));
    assert_eq!(read(&w, &w.text("tmp/three.md")).await.unwrap().chars().count(), MAX_TEXT_CHARS);
    // 50,000 ASCII characters
    w.write("tmp/ascii.md", "a".repeat(MAX_TEXT_CHARS));
    assert_eq!(read(&w, &w.text("tmp/ascii.md")).await.unwrap().len(), MAX_TEXT_CHARS);
}

// --- what is refused after the allow-list passed (points 5, 13, 14) ------------------------------------------------

fn too_large() -> String {
    format!("too large, more than {MAX_TEXT_CHARS} characters")
}

#[tokio::test]
async fn a_file_over_the_byte_cap_is_too_large_and_never_shows_its_text() {
    let w = World::new();
    for bytes in [200_001, 1_000_000] {
        let path = w.write("tmp/big.md", "SECRET-LINE\n".repeat(bytes / 12 + 1)[..bytes].to_owned());
        assert_refused(read(&w, &path.display().to_string()).await, expected_text(&path.display().to_string(), &too_large(), &w.dirs_without_graph()), &["SECRET"]);
    }
}

#[tokio::test]
async fn a_file_over_the_code_point_cap_is_too_large_however_wide_its_characters() {
    let w = World::new();
    for character in ["a", "é", "€", "😀"] {
        let path = w.write("tmp/long.md", character.repeat(MAX_TEXT_CHARS + 1));
        assert_refused(read(&w, &path.display().to_string()).await, expected_text(&path.display().to_string(), &too_large(), &w.dirs_without_graph()), &[&character.repeat(5)]);
    }
}

#[tokio::test]
async fn a_file_that_is_not_utf8_is_refused_and_never_decoded_lossily() {
    let w = World::new();
    for (name, bytes) in [("bad.md", &b"ok \xff\xfe"[..]), ("cut.md", &b"caf\xc3"[..]), ("latin.txt", &b"caf\xe9"[..])] {
        let path = w.write(&format!("tmp/{name}"), bytes);
        let text = path.display().to_string();
        assert_refused(read(&w, &text).await, expected_text(&text, "not valid UTF-8", &w.dirs_without_graph()), &["caf", "ok "]);
    }
}

// --- what is refused by the allow-list (points 10, 13) -------------------------------------------------------------

#[tokio::test]
async fn a_path_outside_the_allowed_directories_is_refused_whether_or_not_it_exists() {
    let w = World::new();
    let exists = w.write("outside/note.md", "TOP-SECRET-TEXT");
    assert_not_allowed(&w, &exists, &["TOP-SECRET"]).await;
    assert_not_allowed(&w, &w.path("outside/missing.md"), &[]).await;
    assert_not_allowed(&w, Path::new("/definitely/not/here/note.md"), &[]).await;
}

#[tokio::test]
async fn a_path_that_does_not_exist_gets_the_same_refusal_as_one_outside_in_every_directory() {
    let w = World::new();
    for dir in ["tmp", "conf", "graph", "outside"] {
        let missing = w.path(&format!("{dir}/nothing.md"));
        let text = missing.display().to_string();
        let dirs = if dir == "outside" || dir == "graph" { w.dirs_with_graph() } else { w.dirs_without_graph() };
        assert_refused(read(&w, &text).await, expected_text(&text, NOT_ALLOWED, &dirs), &[]);
    }
}

#[tokio::test]
async fn every_failure_to_resolve_is_the_one_refusal() {
    let w = World::new();
    // a symlink loop
    symlink(w.path("tmp/b.md"), w.path("tmp/a.md")).unwrap();
    symlink(w.path("tmp/a.md"), w.path("tmp/b.md")).unwrap();
    // a name too long for the filesystem
    let long = format!("tmp/{}.md", "n".repeat(300));
    // a parent that is a file
    w.write("tmp/plain.txt", "x");
    // a parent that can't be searched
    w.write("tmp/locked/inner.md", "x");
    fs::set_permissions(w.path("tmp/locked"), fs::Permissions::from_mode(0o000)).unwrap();
    for relative in ["tmp/a.md", long.as_str(), "tmp/plain.txt/inner.md", "tmp/locked/inner.md"] {
        let text = w.text(relative);
        // a path of more than 200 characters is echoed cut
        let shown = if text.chars().count() > ECHOED_PATH_CHARS { format!("{}...", text.chars().take(ECHOED_PATH_CHARS).collect::<String>()) } else { text.clone() };
        assert_refused(read(&w, &text).await, expected_text(&shown, NOT_ALLOWED, &w.dirs_without_graph()), &[]);
    }
}

#[tokio::test]
async fn a_symlink_that_escapes_is_refused_without_its_target_or_contents() {
    let w = World::new();
    let outside = w.write("outside/notes.md", "TOP-SECRET-TEXT");
    symlink(&outside, w.path("tmp/escape.md")).unwrap();
    // a link in the configured and graph directories too
    symlink(&outside, w.path("conf/escape.md")).unwrap();
    symlink(&outside, w.path("graph/escape.md")).unwrap();
    // a link to a key-like file, named x.md
    let key = w.write("outside/id_key.json", "KEY-MATERIAL");
    symlink(&key, w.path("tmp/x.md")).unwrap();
    // a link to a directory outside
    w.write("outside/dir/inner.md", "TOP-SECRET-TEXT");
    symlink(w.path("outside/dir"), w.path("tmp/dir-escape")).unwrap();
    let target = w.text("outside");
    for relative in ["tmp/escape.md", "conf/escape.md", "graph/escape.md", "tmp/x.md", "tmp/dir-escape/inner.md"] {
        let text = w.text(relative);
        let dirs = if relative.starts_with("graph") { w.dirs_with_graph() } else { w.dirs_without_graph() };
        assert_refused(read(&w, &text).await, expected_text(&text, NOT_ALLOWED, &dirs), &["TOP-SECRET", "KEY-MATERIAL", &target, "id_key"]);
    }
}

#[tokio::test]
async fn a_link_in_the_temp_directory_to_the_graph_directory_is_refused() {
    // the path is lexically under the temp directory, so the graph directory is not asked for and does not apply
    let w = World::new();
    let page = w.write("graph/pages/page.md", "graph text");
    symlink(&page, w.path("tmp/to-graph.md")).unwrap();
    let text = w.text("tmp/to-graph.md");
    assert_refused(read(&w, &text).await, expected_text(&text, NOT_ALLOWED, &w.dirs_without_graph()), &["graph text"]);
    // named directly it is read
    assert_eq!(read(&w, &page.display().to_string()).await.unwrap(), "graph text");
}

#[tokio::test]
async fn a_directory_is_refused() {
    let w = World::new();
    fs::create_dir_all(w.path("tmp/folder.md")).unwrap();
    fs::create_dir_all(w.path("tmp/folder")).unwrap();
    for relative in ["tmp/folder.md", "tmp/folder", "tmp"] {
        let text = w.text(relative);
        assert_refused(read(&w, &text).await, expected_text(&text, NOT_ALLOWED, &w.dirs_without_graph()), &[]);
    }
}

#[tokio::test]
async fn a_fifo_is_refused_without_waiting_on_it() {
    let w = World::new();
    let made = std::process::Command::new("mkfifo").arg(w.path("tmp/pipe.md")).status().unwrap();
    assert!(made.success());
    let text = w.text("tmp/pipe.md");
    let started = Instant::now();
    assert_refused(read(&w, &text).await, expected_text(&text, NOT_ALLOWED, &w.dirs_without_graph()), &[]);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn a_device_fails_the_handle_check_even_when_it_is_the_file_that_was_checked() {
    // A device named x.md can't be made without privilege, so the handle check is pinned directly: /dev/null opened
    // as step 7 opens a file, with its own identity as the "checked" one, is still not a regular file.
    let handle = File::open("/dev/null").unwrap();
    let metadata = handle.metadata().unwrap();
    let (identity, _) = identity_of(&metadata).unwrap();
    assert!(!handle_is_the_checked_file(&metadata, identity));
}

#[tokio::test]
async fn a_file_with_a_second_name_is_refused_whichever_name_is_given() {
    let w = World::new();
    w.write("tmp/a.md", "ZZ-CONTENT");
    fs::hard_link(w.path("tmp/a.md"), w.path("tmp/b.md")).unwrap();
    // a hard link in an allowed directory to a file elsewhere
    w.write("outside/other.md", "OTHER-SECRET");
    fs::hard_link(w.path("outside/other.md"), w.path("tmp/other-link.md")).unwrap();
    for relative in ["tmp/a.md", "tmp/b.md", "tmp/other-link.md"] {
        let text = w.text(relative);
        assert_refused(read(&w, &text).await, expected_text(&text, NOT_ALLOWED, &w.dirs_without_graph()), &["OTHER-SECRET", "ZZ-CONTENT"]);
    }
    // one name again once the other is gone
    fs::remove_file(w.path("tmp/b.md")).unwrap();
    assert_eq!(read(&w, &w.text("tmp/a.md")).await.unwrap(), "ZZ-CONTENT");
}

#[tokio::test]
async fn a_wrong_extension_is_refused() {
    let w = World::new();
    for name in ["x.json", "x", "x.md.bak", "x.mdx", "x.markdown", "x.pem", "x.", "md", "x.md ", "x.rs"] {
        let path = w.write(&format!("tmp/{name}"), "x");
        let text = path.display().to_string();
        assert_refused(read(&w, &text).await, expected_text(&text, NOT_ALLOWED, &w.dirs_without_graph()), &[]);
    }
}

#[tokio::test]
async fn a_dot_directory_or_a_dotfile_below_the_allowed_directory_is_refused() {
    let w = World::new();
    for relative in ["tmp/.git/config.md", "tmp/.hidden.md", "tmp/job/.notes.md", "tmp/job/.cache/deep/x.md", "conf/.ssh/n.txt", "tmp/..odd/x.md"] {
        let path = w.write(relative, "x");
        let text = path.display().to_string();
        assert_refused(read(&w, &text).await, expected_text(&text, NOT_ALLOWED, &w.dirs_without_graph()), &[]);
    }
    let in_graph = w.write("graph/.trash/x.md", "x");
    assert_not_allowed(&w, &in_graph, &[]).await;
    // a dot above the allowed directory is not below it
    let dotted = w.path("conf/.base/inner");
    fs::create_dir_all(&dotted).unwrap();
    let hidden_root = FileTextReader { configured: vec![w.path("conf/.base")], ..w.reader() };
    w.write("conf/.base/inner/a.md", "under a dotted root");
    assert_eq!(read_with(&hidden_root, "before_path", &w.text("conf/.base/inner/a.md"), None).await.unwrap(), "under a dotted root");
}

#[tokio::test]
async fn the_graphs_logseq_directory_is_refused_in_any_case() {
    let w = World::new();
    let ok = w.write("graph/pages/page.md", "page");
    assert_eq!(read(&w, &ok.display().to_string()).await.unwrap(), "page");
    for relative in ["graph/logseq/custom.md", "graph/logseq/bak/pages/page.md", "graph/Logseq/custom.md", "graph/LOGSEQ/x.txt"] {
        let path = w.write(relative, "SETTINGS");
        // on a case-insensitive filesystem these are one directory; each must be refused whatever it is called
        assert_not_allowed(&w, &path, &["SETTINGS"]).await;
    }
    // only the graph has the rule: a directory called logseq elsewhere is a directory
    let elsewhere = w.write("tmp/logseq/page.md", "temp logseq");
    assert_eq!(read(&w, &elsewhere.display().to_string()).await.unwrap(), "temp logseq");
    // and only its top level: a deeper folder of the same name is a folder
    let deeper = w.write("graph/pages/logseq/page.md", "deeper");
    assert_eq!(read(&w, &deeper.display().to_string()).await.unwrap(), "deeper");
}

/// Current behaviour, documented and not endorsed (a reviewer's note on #773, for the maintainer). Point 10 judges
/// every rule "against that same directory", so the graph's `logseq/` folder is protected only as the graph
/// directory's own entry. Where the graph directory is also reachable through the temp directory or a configured
/// one (nested under it, or listed in `LOGSEQ_MCP_FILE_DIRS`), the file passes against that other directory and is
/// read. The configuration is the maintainer's, so this fits the ADR; a change would be a decision for a new ADR.
#[tokio::test]
async fn current_behaviour_the_graphs_logseq_folder_is_readable_through_another_allowed_directory() {
    let w = World::new();
    // the graph directory nested under the temp directory
    let nested = w.write("tmp/my-graph/logseq/custom.md", "NESTED-SETTINGS");
    assert_eq!(read_with(&w.reader(), "before_path", &nested.display().to_string(), Some(w.path("tmp/my-graph"))).await.unwrap(), "NESTED-SETTINGS");
    // the graph directory listed as a configured directory too
    let listed = w.write("graph/logseq/custom.md", "LISTED-SETTINGS");
    let reader = FileTextReader { configured: vec![w.path("graph")], ..w.reader() };
    assert_eq!(read_with(&reader, "before_path", &listed.display().to_string(), w.graph()).await.unwrap(), "LISTED-SETTINGS");
    // the same file is refused where the graph directory is its only way in
    assert_not_allowed(&w, &listed, &["LISTED-SETTINGS"]).await;
}

#[tokio::test]
async fn a_directory_whose_name_only_starts_like_an_allowed_one_is_not_under_it() {
    let w = World::new();
    let reader = FileTextReader { configured: vec![w.path("jobs")], ..w.reader() };
    w.write("jobs/a.md", "in jobs");
    w.write("jobs-evil/a.md", "EVIL");
    assert_eq!(read_with(&reader, "before_path", &w.text("jobs/a.md"), None).await.unwrap(), "in jobs");
    // spelled as given it is not under /jobs, so the graph call is made and the graph directory does not hold it
    let evil = w.text("jobs-evil/a.md");
    assert_refused(
        read_with(&reader, "before_path", &evil, w.graph()).await,
        expected_text(&evil, NOT_ALLOWED, &format!("{}, {}, {}", w.text("tmp"), w.text("jobs"), w.text("graph"))),
        &["EVIL"],
    );
    // and the dot-dot spelling of a path into it is no shortcut
    let dotdot = format!("{}/jobs/../jobs-evil/a.md", w.root.display());
    assert!(reader.needs_graph_dir(&[reader.parse("before_path", &dotdot).unwrap()]));
    assert!(read_with(&reader, "before_path", &dotdot, w.graph()).await.is_err());
}

// --- the allowed directories (points 6 to 8, 13) ------------------------------------------------------------------

#[tokio::test]
async fn a_configured_directory_that_does_not_exist_yet_adds_nothing_and_adds_itself_when_it_appears() {
    let w = World::new();
    let reader = FileTextReader { configured: vec![w.path("later"), w.path("conf")], ..w.reader() };
    let later = w.text("later/job/raw.md");
    assert_refused(
        read_with(&reader, "before_path", &later, None).await,
        expected_text(&later, NOT_ALLOWED, &format!("{}, {}, {}, {GRAPH_DIR_WORDS}", w.text("tmp"), w.text("later"), w.text("conf"))),
        &[],
    );
    // the other directories still work
    w.write("conf/ok.md", "still fine");
    assert_eq!(read_with(&reader, "before_path", &w.text("conf/ok.md"), None).await.unwrap(), "still fine");
    // made after the server started: judged on this call, not cached
    w.write("later/job/raw.md", "now here");
    assert_eq!(read_with(&reader, "before_path", &later, None).await.unwrap(), "now here");
}

#[tokio::test]
async fn a_configured_directory_that_is_a_file_or_the_filesystem_root_adds_nothing() {
    let w = World::new();
    w.write("a-file", "x");
    let reader = FileTextReader { configured: vec![w.path("a-file"), PathBuf::from("/")], ..w.reader() };
    let text = w.text("outside/note.md");
    w.write("outside/note.md", "NOT-READ");
    assert_refused(
        read_with(&reader, "before_path", &text, w.graph()).await,
        // a path under "/" as configured is lexically under a configured directory: no graph call
        expected_text(&text, NOT_ALLOWED, &format!("{}, {}, /, {GRAPH_DIR_WORDS}", w.text("tmp"), w.text("a-file"))),
        &["NOT-READ"],
    );
    // nor does a root through a link
    symlink("/", w.path("root-link")).unwrap();
    let reader = FileTextReader { configured: vec![w.path("root-link")], ..w.reader() };
    assert!(read_with(&reader, "before_path", &text, w.graph()).await.is_err());
    assert!(read_with(&reader, "before_path", "/etc/hosts.txt", w.graph()).await.is_err());
}

#[tokio::test]
async fn the_allowed_directories_are_resolved_on_every_call() {
    let w = World::new();
    let reader = w.reader();
    w.write("conf/a.md", "in conf");
    w.write("elsewhere/a.md", "in elsewhere");
    assert_eq!(read_with(&reader, "before_path", &w.text("conf/a.md"), None).await.unwrap(), "in conf");
    // conf is replaced by a link: it is judged by where it points now (a directory resolved at startup would
    // still be the old conf, and elsewhere/a.md is not under it)
    fs::remove_dir_all(w.path("conf")).unwrap();
    symlink(w.path("elsewhere"), w.path("conf")).unwrap();
    assert_eq!(read_with(&reader, "before_path", &w.text("conf/a.md"), None).await.unwrap(), "in elsewhere");
}

#[tokio::test]
async fn a_configured_link_is_listed_as_configured_and_never_as_resolved() {
    let w = World::new();
    fs::create_dir_all(w.path("hidden-target-name")).unwrap();
    symlink(w.path("hidden-target-name"), w.path("friendly")).unwrap();
    let reader = FileTextReader { configured: vec![w.path("friendly")], ..w.reader() };
    let text = w.text("outside/n.md");
    let result = read_with(&reader, "before_path", &text, w.graph()).await;
    assert_refused(
        result,
        expected_text(&text, NOT_ALLOWED, &format!("{}, {}, {}", w.text("tmp"), w.text("friendly"), w.text("graph"))),
        &["hidden-target-name"],
    );
    // and a file under the link is read
    w.write("hidden-target-name/a.md", "via the link");
    assert_eq!(read_with(&reader, "before_path", &w.text("friendly/a.md"), None).await.unwrap(), "via the link");
}

#[tokio::test]
async fn the_graph_directory_is_listed_as_reported_and_only_when_it_was_asked_for() {
    let w = World::new();
    symlink(w.path("graph"), w.path("graph-link")).unwrap();
    let outside = w.text("outside/n.md");
    // asked for and answered with a link: the link as reported, not its target
    assert_refused(
        read_with(&w.reader(), "before_path", &outside, Some(w.path("graph-link"))).await,
        expected_text(&outside, NOT_ALLOWED, &format!("{}, {}, {}", w.text("tmp"), w.text("conf"), w.text("graph-link"))),
        &[],
    );
    // asked for and LogSeq reported no path
    assert_refused(
        read_with(&w.reader(), "before_path", &outside, None).await,
        expected_text(&outside, NOT_ALLOWED, &w.dirs_without_graph()),
        &[],
    );
    // not asked for (the path is under the temp directory): the graph directory is not named, and not used
    w.write("graph/g.md", "graph");
    let under_temp = w.text("tmp/missing.md");
    let reader = w.reader();
    let path = reader.parse("before_path", &under_temp).unwrap();
    assert!(!reader.needs_graph_dir(&[path.clone()]));
    let result = reader.read_texts(vec![path], w.graph()).await;
    assert_refused(
        result.map(|mut texts| texts.remove(0)),
        expected_text(&under_temp, NOT_ALLOWED, &w.dirs_without_graph()),
        &[],
    );
}

#[tokio::test]
async fn a_graph_directory_that_is_not_an_absolute_directory_adds_nothing_and_is_no_error() {
    let w = World::new();
    w.write("graph/g.md", "graph");
    let file = w.write("outside/f.txt", "a file");
    for graph in [PathBuf::from("graph"), w.path("no-such-graph"), file, PathBuf::from("/"), PathBuf::new()] {
        let text = w.text("graph/g.md");
        let error = read_with(&w.reader(), "before_path", &text, Some(graph.clone())).await.expect_err("nothing allows it");
        assert!(matches!(&error, FileTextError::Refused(refusal) if refusal.reason() == Reason::NotAllowed), "{graph:?}: {error:?}");
    }
}

#[tokio::test]
async fn the_graph_directory_only_applies_to_the_path_that_needed_it() {
    let w = World::new();
    let in_temp = w.write("tmp/t.md", "temp text");
    let in_graph = w.write("graph/g.md", "graph text");
    let reader = w.reader();
    let paths = vec![
        reader.parse("before_path", &in_temp.display().to_string()).unwrap(),
        reader.parse("after_path", &in_graph.display().to_string()).unwrap(),
    ];
    assert!(reader.needs_graph_dir(&paths));
    assert!(!reader.needs_graph_dir(&paths[..1]));
    assert_eq!(reader.read_texts(paths, w.graph()).await.unwrap(), ["temp text", "graph text"]);
}

// --- the order of checks (point 14) -------------------------------------------------------------------------------

#[tokio::test]
async fn too_large_and_not_utf8_never_answer_for_a_path_outside_the_allow_list() {
    let w = World::new();
    w.write("outside/big.md", "a".repeat(MAX_TEXT_CHARS + 1));
    w.write("outside/bad.md", b"\xff\xfe");
    w.write("tmp/big.json", "a".repeat(MAX_TEXT_CHARS + 1));
    w.write("tmp/.dot/big.md", "a".repeat(MAX_TEXT_CHARS + 1));
    w.write("graph/logseq/bad.md", b"\xff\xfe");
    symlink(w.path("outside/big.md"), w.path("tmp/link-to-big.md")).unwrap();
    for relative in ["outside/big.md", "outside/bad.md", "tmp/big.json", "tmp/.dot/big.md", "graph/logseq/bad.md", "tmp/link-to-big.md"] {
        let error = read(&w, &w.text(relative)).await.expect_err(relative);
        assert!(matches!(&error, FileTextError::Refused(refusal) if refusal.reason() == Reason::NotAllowed), "{relative}: {error:?}");
    }
}

#[tokio::test]
async fn busy_is_the_same_answer_for_an_allowed_an_outside_and_a_missing_path() {
    let w = World::new();
    w.write("tmp/ok.md", "fine");
    w.write("outside/out.md", "out");
    let mut reader = w.reader();
    reader.permits = Permits::new(READ_PERMITS);
    let held: Vec<Permit> = (0..READ_PERMITS).map(|_| reader.permits.try_acquire().unwrap()).collect();
    assert_eq!(reader.permits.available(), 0);
    for relative in ["tmp/ok.md", "outside/out.md", "tmp/missing.md", "outside/missing.md", "tmp/ok.json", "tmp/.dot/x.md"] {
        let text = w.text(relative);
        let error = read_with(&reader, "before_path", &text, w.graph()).await.expect_err(relative);
        assert_eq!(error, FileTextError::Busy, "{relative}");
    }
    assert_eq!(
        ToolError::from(FileTextError::Busy).to_string(),
        "File reads are busy: other reads of files are still running. Try again in a moment, or pass the text inline (before, after) instead of a path."
    );
    // a fifth call fails at once, a permit back and it works
    drop(held);
    assert_eq!(reader.permits.available(), READ_PERMITS);
    assert_eq!(read_with(&reader, "before_path", &w.text("tmp/ok.md"), None).await.unwrap(), "fine");
    assert_eq!(reader.permits.available(), READ_PERMITS, "a finished call gives its permit back");
}

#[tokio::test]
async fn a_call_with_two_paths_takes_one_permit() {
    let w = World::new();
    w.write("tmp/a.md", "a");
    w.write("tmp/b.md", "b");
    let mut reader = w.reader();
    reader.permits = Permits::new(1);
    let paths = vec![reader.parse("before_path", &w.text("tmp/a.md")).unwrap(), reader.parse("after_path", &w.text("tmp/b.md")).unwrap()];
    assert_eq!(reader.read_texts(paths, None).await.unwrap(), ["a", "b"]);
    assert_eq!(reader.permits.available(), 1);
}

#[tokio::test]
async fn the_first_failing_path_is_reported_and_steps_5_and_6_run_for_every_path_before_a_read() {
    let w = World::new();
    w.write("tmp/big.md", "a".repeat(MAX_TEXT_CHARS + 1));
    let reader = w.reader();
    // before is too large (step 8), after is not allowed (step 6): the refusal of step 6 comes first
    let paths = vec![reader.parse("before_path", &w.text("tmp/big.md")).unwrap(), reader.parse("after_path", &w.text("tmp/missing.json")).unwrap()];
    match reader.read_texts(paths, None).await.expect_err("a refusal") {
        FileTextError::Refused(refusal) => {
            assert_eq!(refusal.param, "after_path");
            assert_eq!(refusal.reason(), Reason::NotAllowed);
        }
        other => panic!("{other:?}"),
    }
    // with both allowed, the first (before) is the one reported
    w.write("tmp/bad.md", b"\xff");
    let paths = vec![reader.parse("before_path", &w.text("tmp/big.md")).unwrap(), reader.parse("after_path", &w.text("tmp/bad.md")).unwrap()];
    match reader.read_texts(paths, None).await.expect_err("a refusal") {
        FileTextError::Refused(refusal) => assert_eq!((refusal.param, refusal.reason()), ("before_path", Reason::TooLarge)),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn no_paths_is_no_texts_and_takes_no_permit() {
    let w = World::new();
    let mut reader = w.reader();
    reader.permits = Permits::new(0);
    assert_eq!(reader.read_texts(Vec::new(), None).await.unwrap(), Vec::<String>::new());
}

// --- the handle check (point 15) ----------------------------------------------------------------------------------

/// Runs a read of `tmp/note.md` that calls `swap` after step 6 accepted it and before step 7 opened it.
async fn read_with_a_swap(w: &World, swap: impl Fn(&Path) + Send + 'static) -> Result<String, FileTextError> {
    let reader = w.reader();
    let path = reader.parse("before_path", &w.text("tmp/note.md")).unwrap();
    reader
        .read_texts_with(vec![path], None, move |seam: Seam<'_>| {
            if let Seam::BeforeOpen(path) = seam {
                swap(path);
            }
        })
        .await
        .map(|mut texts| texts.remove(0))
}

fn refused_as_not_allowed(result: Result<String, FileTextError>) {
    match result {
        Err(FileTextError::Refused(refusal)) => assert_eq!(refusal.reason(), Reason::NotAllowed),
        other => panic!("expected the refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn the_swap_seam_alone_changes_nothing() {
    let w = World::new();
    w.write("tmp/note.md", "unchanged");
    assert_eq!(read_with_a_swap(&w, |_| {}).await.unwrap(), "unchanged");
}

#[tokio::test]
async fn a_file_replaced_by_another_file_between_the_checks_is_refused() {
    let w = World::new();
    w.write("tmp/note.md", "the checked file");
    let other = w.write("outside/other.md", "OTHER-SECRET");
    let result = read_with_a_swap(&w, move |path| fs::rename(&other, path).unwrap()).await;
    refused_as_not_allowed(result);
}

#[tokio::test]
async fn a_file_replaced_by_a_copy_with_the_same_text_is_refused_too() {
    // same bytes, other inode: the identity is the file and not its text
    let w = World::new();
    w.write("tmp/note.md", "same text");
    let copy = w.write("tmp/copy.md", "same text");
    refused_as_not_allowed(read_with_a_swap(&w, move |path| fs::rename(&copy, path).unwrap()).await);
}

#[tokio::test]
async fn a_file_replaced_by_a_link_between_the_checks_is_refused() {
    let w = World::new();
    w.write("tmp/note.md", "the checked file");
    let secret = w.write("outside/secret.md", "OTHER-SECRET");
    let result = read_with_a_swap(&w, move |path| {
        fs::remove_file(path).unwrap();
        symlink(&secret, path).unwrap();
    })
    .await;
    refused_as_not_allowed(result);
}

#[tokio::test]
async fn a_parent_directory_replaced_by_a_link_between_the_checks_is_refused() {
    let w = World::new();
    w.write("tmp/job/note.md", "the checked file");
    w.write("outside/job/note.md", "OTHER-SECRET");
    let reader = w.reader();
    let path = reader.parse("before_path", &w.text("tmp/job/note.md")).unwrap();
    let root = w.root.clone();
    let result = reader
        .read_texts_with(vec![path], None, move |seam: Seam<'_>| {
            if let Seam::BeforeOpen(_) = seam {
                fs::rename(root.join("tmp/job"), root.join("tmp/job-moved")).unwrap();
                symlink(root.join("outside/job"), root.join("tmp/job")).unwrap();
            }
        })
        .await
        .map(|mut texts| texts.remove(0));
    refused_as_not_allowed(result);
}

#[tokio::test]
async fn a_hard_link_made_between_the_checks_is_refused() {
    let w = World::new();
    w.write("tmp/note.md", "the checked file");
    let name = w.path("tmp/second-name.md");
    refused_as_not_allowed(read_with_a_swap(&w, move |path| fs::hard_link(path, &name).unwrap()).await);
}

#[tokio::test]
async fn a_file_swapped_for_a_fifo_or_a_directory_between_the_checks_is_refused_without_blocking() {
    let w = World::new();
    w.write("tmp/note.md", "the checked file");
    let started = Instant::now();
    refused_as_not_allowed(
        read_with_a_swap(&w, |path| {
            fs::remove_file(path).unwrap();
            assert!(std::process::Command::new("mkfifo").arg(path).status().unwrap().success());
        })
        .await,
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    // the FIFO is still there: writing to it would wait for a reader
    fs::remove_file(w.path("tmp/note.md")).unwrap();
    w.write("tmp/note.md", "the checked file");
    refused_as_not_allowed(
        read_with_a_swap(&w, |path| {
            fs::remove_file(path).unwrap();
            fs::create_dir(path).unwrap();
        })
        .await,
    );
}

#[tokio::test]
async fn a_file_that_disappears_between_the_checks_is_an_error_and_not_an_empty_text() {
    let w = World::new();
    w.write("tmp/note.md", "the checked file");
    let result = read_with_a_swap(&w, |path| fs::remove_file(path).unwrap()).await;
    assert_eq!(result, Err(FileTextError::Io { param: "before_path", kind: io::ErrorKind::NotFound }));
    assert_eq!(ToolError::from(result.unwrap_err()).to_string(), "could not read before_path: entity not found");
}

#[test]
fn the_identity_check_compares_device_inode_kind_and_link_count() {
    let w = World::new();
    let a = w.write("tmp/a.md", "a");
    let b = w.write("tmp/b.md", "b");
    let meta = |path: &Path| fs::metadata(path).unwrap();
    let (identity_a, links) = identity_of(&meta(&a)).unwrap();
    assert_eq!(links, 1);
    assert!(handle_is_the_checked_file(&meta(&a), identity_a));
    assert!(!handle_is_the_checked_file(&meta(&b), identity_a));
    assert!(!handle_is_the_checked_file(&meta(&a), Identity { device: identity_a.device + 1, ..identity_a }));
    assert!(!handle_is_the_checked_file(&meta(&a), Identity { inode: identity_a.inode + 1, ..identity_a }));
    fs::hard_link(&a, w.path("tmp/a2.md")).unwrap();
    assert!(!handle_is_the_checked_file(&meta(&a), identity_a));
    assert!(!handle_is_the_checked_file(&meta(w.path("tmp").as_path()), identity_of(&meta(&w.path("tmp"))).unwrap().0));
}

// --- the timeout and the permit (point 16) ------------------------------------------------------------------------

#[tokio::test]
async fn a_timeout_before_the_allow_list_passed_is_the_one_refusal() {
    let w = World::new();
    w.write("tmp/note.md", "fine");
    let mut reader = w.reader();
    reader.timeout = Duration::from_millis(50);
    let path = reader.parse("before_path", &w.text("tmp/note.md")).unwrap();
    // an allowed path that is slow to resolve looks exactly like any other that is
    let result = reader
        .read_texts_with(vec![path], None, |seam: Seam<'_>| {
            // the one path is at position 0; naming it reads the field the seam carries
            if let Seam::Resolving(0) = seam {
                std::thread::sleep(Duration::from_millis(400));
            }
        })
        .await;
    let text = w.text("tmp/note.md");
    assert_refused(result.map(|mut texts| texts.remove(0)), expected_text(&text, NOT_ALLOWED, &w.dirs_without_graph()), &[]);
}

#[tokio::test]
async fn a_timeout_after_the_allow_list_passed_is_a_timeout_error() {
    let w = World::new();
    w.write("tmp/note.md", "fine");
    let mut reader = w.reader();
    reader.timeout = Duration::from_millis(50);
    let path = reader.parse("after_path", &w.text("tmp/note.md")).unwrap();
    let result = reader
        .read_texts_with(vec![path], None, |seam: Seam<'_>| {
            if let Seam::BeforeOpen(_) = seam {
                std::thread::sleep(Duration::from_millis(400));
            }
        })
        .await;
    let error = result.expect_err("a timeout");
    assert_eq!(error, FileTextError::TimedOut { param: "after_path", timeout_ms: 50 });
    assert_eq!(
        ToolError::from(error).to_string(),
        "Reading after_path did not finish within 50ms. The file may be on a slow or unreachable mount. \
         Try again, or pass the text inline (before, after) instead of a path."
    );
}

#[tokio::test]
async fn a_permit_is_given_back_when_the_task_finishes_and_not_when_the_caller_gives_up() {
    let w = World::new();
    w.write("tmp/note.md", "fine");
    let mut reader = w.reader();
    reader.timeout = Duration::from_millis(50);
    reader.permits = Permits::new(1);
    let finished = Arc::new(AtomicBool::new(false));
    let path = reader.parse("before_path", &w.text("tmp/note.md")).unwrap();
    let seen = Arc::clone(&finished);
    let started = Instant::now();
    let result = reader
        .read_texts_with(vec![path], None, move |seam: Seam<'_>| {
            if let Seam::BeforeOpen(_) = seam {
                std::thread::sleep(Duration::from_millis(500));
                seen.store(true, Ordering::SeqCst);
            }
        })
        .await;
    // the caller gave up at the timeout, long before the task finished
    assert!(matches!(result, Err(FileTextError::TimedOut { .. })), "{result:?}");
    assert!(started.elapsed() < Duration::from_millis(400), "{:?}", started.elapsed());
    assert!(!finished.load(Ordering::SeqCst));
    // the task still holds the only permit, so the next call is busy
    assert_eq!(reader.permits.available(), 0);
    assert_eq!(read_with(&reader, "before_path", &w.text("tmp/note.md"), None).await, Err(FileTextError::Busy));
    // when the task is done the permit is back
    let deadline = Instant::now() + Duration::from_secs(10);
    while reader.permits.available() == 0 {
        assert!(Instant::now() < deadline, "the permit was never given back");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(finished.load(Ordering::SeqCst));
    reader.timeout = Duration::from_secs(10);
    assert_eq!(read_with(&reader, "before_path", &w.text("tmp/note.md"), None).await.unwrap(), "fine");
}

#[tokio::test]
async fn a_permit_is_given_back_when_the_task_panics() {
    let w = World::new();
    w.write("tmp/note.md", "fine");
    let mut reader = w.reader();
    reader.permits = Permits::new(1);
    let path = reader.parse("before_path", &w.text("tmp/note.md")).unwrap();
    let result = reader.read_texts_with(vec![path], None, |_: Seam<'_>| panic!("a seam that fails")).await;
    assert_eq!(result, Err(FileTextError::Io { param: "before_path", kind: io::ErrorKind::Other }));
    assert_eq!(reader.permits.available(), 1);
}

#[test]
fn permits_count_down_to_none_and_back() {
    let permits = Permits::new(2);
    let first = permits.try_acquire().unwrap();
    let second = permits.try_acquire().unwrap();
    assert!(permits.try_acquire().is_none());
    assert_eq!(permits.available(), 0);
    drop(first);
    assert_eq!(permits.available(), 1);
    drop(second);
    assert_eq!(permits.available(), 2);
}

// --- errors carry no path (point 14) ------------------------------------------------------------------------------

#[tokio::test]
async fn an_io_error_inside_the_allowed_directories_names_the_parameter_and_the_kind_and_no_path() {
    let w = World::new();
    // a file that can be judged but not opened: no read permission
    let path = w.write("tmp/private-name.md", "x");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::File::open(&path).is_err();
    let result = read(&w, &path.display().to_string()).await;
    if denied {
        let error = result.expect_err("permission denied");
        assert_eq!(error, FileTextError::Io { param: "before_path", kind: io::ErrorKind::PermissionDenied });
        let message = ToolError::from(error).to_string();
        assert_eq!(message, "could not read before_path: permission denied");
        assert!(!message.contains("private-name"));
    } else {
        // running as a user who ignores permissions (root): nothing to check
        assert_eq!(result.unwrap(), "x");
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
}

#[tokio::test]
async fn a_read_never_creates_or_changes_a_file() {
    let w = World::new();
    let path = w.write("tmp/note.md", "unchanged");
    let before = fs::metadata(&path).unwrap();
    let mut listing: Vec<_> = fs::read_dir(w.path("tmp")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    listing.sort();
    read(&w, &path.display().to_string()).await.unwrap();
    let after = fs::metadata(&path).unwrap();
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    assert_eq!(fs::read_to_string(&path).unwrap(), "unchanged");
    let mut again: Vec<_> = fs::read_dir(w.path("tmp")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    again.sort();
    assert_eq!(listing, again);
    // the file is also only ever opened read-only: a read-only file is read
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(read(&w, &path.display().to_string()).await.unwrap(), "unchanged");
}

#[tokio::test]
async fn a_long_path_is_echoed_cut() {
    let w = World::new();
    let reader = w.reader();
    let long = format!("/{}", "a".repeat(MAX_PATH_CHARS * 3));
    let message = ToolError::from(reader.parse("before_path", &long).unwrap_err()).to_string();
    assert!(message.len() < 1_500, "{}", message.len());
    assert!(message.contains(&format!("{}...", "a".repeat(ECHOED_PATH_CHARS - 1))));
}
