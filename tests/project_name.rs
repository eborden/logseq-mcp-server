//! The project a session is in (ADR-0050 points 2 to 4) and what the server does with it (point 6). Every folder is made
//! up, under a scratch directory in the temp directory, and the home directory is one made there: nothing reads the
//! real one. The `.git` entries are written by hand, so nothing runs git.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use logseq_mcp_server::memory::MemoryPath;
use logseq_mcp_server::project::{MAX_GIT_FILE_BYTES, MAX_NAME_CHARS, ProjectDir, find_project, name_of};
use serde_json::{Value, json};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A scratch directory of its own, holding a `home` directory, removed when dropped.
struct World {
    /// With links resolved, so an absolute `gitdir:` written from it is spelled as the lookup spells the home
    root: PathBuf,
}

impl World {
    fn new() -> World {
        let dir = std::env::temp_dir().join(format!("lsmcp-project-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("home")).unwrap();
        World { root: fs::canonicalize(dir).unwrap() }
    }

    fn path(&self, below: &str) -> PathBuf {
        self.root.join(below)
    }

    fn dir(&self, below: &str) -> PathBuf {
        let path = self.path(below);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn file(&self, below: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(below);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path
    }

    /// The name of the project a session started in `below` is in, with this world's `home` as the home directory.
    fn project(&self, below: &str) -> Option<String> {
        find(&self.path(below), Some(&self.path("home")))
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn find(dir: &Path, home: Option<&Path>) -> Option<String> {
    let dir = ProjectDir::parse(dir.to_str(), home)?;
    find_project(&dir).map(|name| name.as_str().to_owned())
}

fn named(name: &str) -> Option<String> {
    Some(name.to_owned())
}

#[test]
fn a_variable_that_is_unset_empty_not_absolute_or_not_a_directory_is_no_project() {
    let world = World::new();
    let home = world.path("home");
    for raw in [None, Some(""), Some("  "), Some("work/project-atlas"), Some("~/work")] {
        assert_eq!(ProjectDir::parse(raw, Some(&home)), None, "{raw:?}");
    }
    world.file("home/work/notes.md", "made up");
    assert_eq!(world.project("home/work/notes.md"), None, "a file");
    assert_eq!(world.project("home/work/not-made"), None, "a missing directory");
}

#[test]
fn a_folder_that_is_no_repository_is_the_project_and_its_parts_are_joined() {
    let world = World::new();
    world.dir("home/notes/Atlas Planning");
    assert_eq!(world.project("home/notes/Atlas Planning"), named("notes-atlas-planning"));
    world.dir("home/Work.2025/__Atlas_v2 (draft)__");
    assert_eq!(world.project("home/Work.2025/__Atlas_v2 (draft)__"), named("work-2025-atlas-v2-draft"));
    world.dir("home/résumé");
    assert_eq!(world.project("home/résumé"), named("r-sum"), "letters outside ASCII are dropped");
}

#[test]
fn a_name_with_nothing_usable_is_no_project() {
    let world = World::new();
    world.dir("home/___/é.é");
    assert_eq!(world.project("home/___/é.é"), None);
    assert_eq!(name_of(Path::new("/___"), Some(Path::new("/home/alice"))), None, "not `root_` alone");
}

#[test]
fn a_subdirectory_of_a_repository_is_in_the_repository() {
    let world = World::new();
    world.dir("home/work/project-atlas/.git");
    world.dir("home/work/project-atlas/src/deep");
    assert_eq!(world.project("home/work/project-atlas"), named("work-project-atlas"));
    assert_eq!(world.project("home/work/project-atlas/src/deep"), named("work-project-atlas"));
    // the nearest entry wins
    world.dir("home/work/project-atlas/src/deep/.git");
    assert_eq!(world.project("home/work/project-atlas/src/deep"), named("work-project-atlas-src-deep"));
}

#[test]
fn a_worktree_is_in_its_main_repository_whether_its_gitdir_is_absolute_or_relative() {
    let world = World::new();
    world.dir("home/work/atlas/.git/worktrees/fix");
    // nothing a `gitdir:` names is looked up, so neither needs to exist
    let absolute = world.path("home/work/atlas/.git/worktrees/gone");
    world.file("home/elsewhere/fix/.git", format!("gitdir: {}\n", absolute.display()));
    world.file("home/work/atlas/.worktrees/fix/.git", "gitdir: ../../.git/worktrees/fix\r\n");
    world.dir("home/elsewhere/fix/src");
    assert_eq!(world.project("home/elsewhere/fix"), named("work-atlas"));
    assert_eq!(world.project("home/elsewhere/fix/src"), named("work-atlas"));
    assert_eq!(world.project("home/work/atlas/.worktrees/fix"), named("work-atlas"));
}

#[test]
fn a_bare_directory_layout_is_the_folder_that_holds_it() {
    let world = World::new();
    world.file("home/work/atlas/.git", "gitdir: ./.bare\n");
    world.file("home/work/atlas/main/.git", format!("gitdir: {}/.bare/worktrees/main\n", world.path("home/work/atlas").display()));
    world.file("home/other/atlas-hotfix/.git", "gitdir: ../../work/atlas/.bare/worktrees/hotfix\n");
    for dir in ["home/work/atlas", "home/work/atlas/main", "home/other/atlas-hotfix"] {
        assert_eq!(world.project(dir), named("work-atlas"), "{dir}");
    }
}

#[test]
fn a_bare_repository_named_dot_git_gives_its_name_without_the_suffix() {
    let world = World::new();
    world.file("home/work/atlas-fix/.git", "gitdir: ../../repos/atlas.git/worktrees/atlas-fix\n");
    assert_eq!(world.project("home/work/atlas-fix"), named("repos-atlas"));
    // the last such part
    world.file("home/work/nested/.git", "gitdir: ../../mirrors.git/atlas.git/worktrees/nested\n");
    assert_eq!(world.project("home/work/nested"), named("mirrors-git-atlas"));
}

#[test]
fn a_part_that_would_leave_a_dot_or_two_is_no_bare_repository() {
    let world = World::new();
    for (folder, part) in [("two-dots", "...git"), ("one-dot", "..git")] {
        // taken as a name, `...git` would give `<home>/x/..`: the home directory, spelled so that the check misses it
        world.file(&format!("home/work/{folder}/.git"), format!("gitdir: {}/x/{part}\n", world.path("home").display()));
        assert_eq!(world.project(&format!("home/work/{folder}")), Some(format!("work-{folder}")), "{part}");
        // an earlier part that does name one still counts
        world.file(&format!("home/work/{folder}-nested/.git"), format!("gitdir: ../../repos/atlas.git/{part}\n"));
        assert_eq!(world.project(&format!("home/work/{folder}-nested")), named("repos-atlas"), "{part}");
    }
}

#[test]
fn a_submodule_is_in_its_superproject() {
    let world = World::new();
    world.dir("home/work/atlas/.git/modules/lib");
    world.file("home/work/atlas/vendor/lib/.git", "gitdir: ../../.git/modules/lib\n");
    assert_eq!(world.project("home/work/atlas/vendor/lib"), named("work-atlas"));
}

#[test]
fn a_separate_git_directory_leaves_the_folder_that_holds_the_file() {
    let world = World::new();
    world.file("home/work/atlas/.git", format!("gitdir: {}\n", world.path("home/stores/atlas-data").display()));
    assert_eq!(world.project("home/work/atlas"), named("work-atlas"));
}

#[test]
fn a_linked_git_entry_is_not_followed() {
    let world = World::new();
    world.dir("home/work/other/.git");
    world.file("home/work/redirect", "gitdir: ../other/.git/worktrees/x\n");
    for (holder, target) in [("home/work/to-a-directory", "home/work/other/.git"), ("home/work/to-a-file", "home/work/redirect"), ("home/work/to-nothing", "home/work/not-made")] {
        world.dir(holder);
        symlink(world.path(target), world.path(holder).join(".git")).unwrap();
        world.dir(&format!("{holder}/src"));
        let name = holder.strip_prefix("home/").unwrap().replace('/', "-");
        assert_eq!(world.project(&format!("{holder}/src")), Some(name), "{holder}");
    }
}

#[test]
fn a_git_file_that_is_too_long_or_says_nothing_leaves_the_folder_that_holds_it() {
    let world = World::new();
    let line = "gitdir: ../other/.git/worktrees/x\n";
    let max = MAX_GIT_FILE_BYTES as usize;
    let padded = |length: usize| format!("{line}{}", "#".repeat(length - line.len()));
    world.file("home/work/at-the-limit/.git", padded(max));
    assert_eq!(world.project("home/work/at-the-limit"), named("work-other"), "4 KiB is read");
    world.file("home/work/oversized/.git", padded(max + 1));
    assert_eq!(world.project("home/work/oversized"), named("work-oversized"));
    for (folder, contents) in [("empty", &b""[..]), ("no-line", b"made up\n"), ("no-path", b"gitdir:   \n"), ("binary", &[0, 159, 146, 150])] {
        world.file(&format!("home/work/{folder}/.git"), contents);
        assert_eq!(world.project(&format!("home/work/{folder}")), Some(format!("work-{folder}")), "{folder}");
    }
}

#[test]
fn a_git_file_that_cannot_be_read_leaves_the_folder_that_holds_it() {
    let world = World::new();
    let file = world.file("home/work/locked/.git", "gitdir: ../other/.git/worktrees/x\n");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    // root reads a file of mode 000, and then it is followed
    let expected = if fs::File::open(&file).is_err() { "work-locked" } else { "work-other" };
    assert_eq!(world.project("home/work/locked"), named(expected));
}

#[test]
fn a_git_entry_that_is_a_fifo_is_not_opened() {
    let world = World::new();
    world.dir("home/work/fifo");
    let path = world.path("home/work/fifo/.git");
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: a NUL-terminated path and a mode
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    // opening it to read would wait for a writer, past the lookup's limit
    assert_eq!(world.project("home/work/fifo"), named("work-fifo"));
}

#[test]
fn a_dotfiles_repository_in_the_home_directory_does_not_take_in_the_folders_under_it() {
    let world = World::new();
    world.dir("home/.git");
    world.dir("home/notes/atlas");
    assert_eq!(world.project("home/notes/atlas"), named("notes-atlas"));
}

#[test]
fn the_home_directory_and_the_root_are_no_project() {
    let world = World::new();
    assert_eq!(world.project("home"), None);
    world.dir("home/.git");
    assert_eq!(world.project("home"), None);
    // a `gitdir:` that points into the home directory's repository, or at the root's
    world.file("home/work/dots/.git", "gitdir: ../../.git/worktrees/dots\n");
    assert_eq!(world.project("home/work/dots"), None);
    world.file("home/work/rooted/.git", "gitdir: /.git/worktrees/rooted\n");
    assert_eq!(world.project("home/work/rooted"), None);
    assert_eq!(find(Path::new("/"), Some(&world.path("home"))), None);
}

#[test]
fn links_in_the_session_directory_and_the_home_directory_are_resolved() {
    let world = World::new();
    world.dir("home/work/project-atlas");
    symlink(world.path("home"), world.path("home-link")).unwrap();
    symlink(world.path("home/work/project-atlas"), world.path("shortcut")).unwrap();
    let linked_home = world.path("home-link");
    assert_eq!(find(&world.path("home/work/project-atlas"), Some(&linked_home)), named("work-project-atlas"));
    assert_eq!(find(&world.path("shortcut"), Some(&linked_home)), named("work-project-atlas"));
    assert_eq!(find(&linked_home, Some(&world.path("home"))), None);
}

#[test]
fn a_folder_outside_the_home_directory_takes_its_path_from_the_root() {
    let world = World::new();
    // its own `.git`, so the search stops there whatever is above the temp directory
    world.dir("srv/atlas.v2/.git");
    let folder = world.path("srv/atlas.v2");
    let home = world.path("home");
    let expected = name_of(&folder, Some(&home)).unwrap();
    assert_eq!(world.project("srv/atlas.v2"), named(expected.as_str()));
    assert_eq!(find(&folder, None), named(expected.as_str()), "with no home directory every folder is outside it");
    assert_eq!(find(&folder, Some(Path::new("relative"))), named(expected.as_str()), "a relative home is none");

    // the made-up folders of ADR-0050
    let home = Some(Path::new("/home/alice"));
    assert_eq!(name_of(Path::new("/srv/atlas.v2"), home).unwrap().as_str(), "root_srv-atlas-v2");
    assert_eq!(name_of(Path::new("/srv/atlas.v2"), None).unwrap().as_str(), "root_srv-atlas-v2");
    // so it is never taken for a folder under the home directory
    assert_eq!(name_of(Path::new("/home/alice/root/srv-atlas-v2"), home).unwrap().as_str(), "root-srv-atlas-v2");
}

#[test]
fn a_name_over_64_characters_is_cut_and_hashed_so_two_paths_with_the_same_end_stay_apart() {
    let home = Some(Path::new("/home/alice"));
    let name = |folder: &str| name_of(Path::new(folder), home).unwrap().as_str().to_owned();
    // the table in ADR-0050 point 4
    for (folder, expected) in [
        ("/home/alice/work/project-atlas", "work-project-atlas"),
        (
            "/home/alice/work/clients/example-org/research-and-development/platform/project-atlas-service",
            "research-and-development-platform-project-atlas-service_159db8a6",
        ),
        (
            "/home/alice/work/clients/sample-org/research-and-development/platform/project-atlas-service",
            "research-and-development-platform-project-atlas-service_d54fa353",
        ),
    ] {
        assert_eq!(name(folder), expected, "{folder}");
    }
    let whole = "a".repeat(MAX_NAME_CHARS);
    assert_eq!(name(&format!("/home/alice/{whole}")), whole, "64 characters are not cut");
    let over = name(&format!("/home/alice/{whole}b"));
    assert_eq!(over.len(), MAX_NAME_CHARS);
    assert!(over.starts_with(&format!("{}b_", "a".repeat(54))), "{over}");
    // the joiner a cut would start with is dropped
    let joined = name(&format!("/home/alice/{}/{}", "a".repeat(20), "b".repeat(54)));
    assert!(joined.starts_with("bbb") && joined.len() == MAX_NAME_CHARS - 1, "{joined}");
    // a cut name from outside home keeps no `root_`, and its hash is of the path with the leading `/`
    let outside = name(&format!("/srv/{}", "a".repeat(70)));
    let inside = name(&format!("/home/alice/srv/{}", "a".repeat(70)));
    assert_eq!(outside[..55], inside[..55]);
    assert_ne!(outside, inside);
}

#[test]
fn every_name_is_one_segment_of_a_memory_path() {
    let home = Some(Path::new("/home/alice"));
    for folder in ["/home/alice/work/atlas", "/srv/Atlas V2!", "/home/alice/a/b/c/d/e/f/g/h/i/j", &format!("/srv/{}", "x-".repeat(80))] {
        let name = name_of(Path::new(folder), home).unwrap();
        let path = format!("/memories/projects/{}", name.as_str());
        assert!(name.as_str().len() <= MAX_NAME_CHARS, "{path}");
        assert!(MemoryPath::parse(&path, "path").is_ok(), "{path}");
        assert!(!name.as_str().contains('/'), "{path}");
    }
}

// ---- the server as a whole

/// What a server started with these settings answers to `initialize`, and everything it wrote to stderr up to the line
/// that says it is running. LogSeq is never called: the config names a port nothing is on.
fn start(world: &World, memory: bool, project_dir: &str) -> (String, Vec<String>) {
    let section = if memory { r#", "memory": {}"# } else { "" };
    let config = world.file("config.json", format!(r#"{{"apiUrl": "http://127.0.0.1:1", "authToken": "not-a-token"{section}}}"#));
    let mut child = Command::new(env!("CARGO_BIN_EXE_logseq-mcp-server"))
        .env("LOGSEQ_MCP_CONFIG", &config)
        .env("HOME", world.path("home"))
        .env("CLAUDE_PROJECT_DIR", project_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the server");
    let mut stdin = child.stdin.take().unwrap();
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params":
        {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}});
    let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    stdin.write_all(format!("{initialize}\n{initialized}\n").as_bytes()).unwrap();
    let mut reply = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut reply).unwrap();
    let stderr = child.stderr.take().unwrap();
    let (sender, lines) = channel();
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    let mut seen = Vec::new();
    while let Ok(line) = lines.recv_timeout(Duration::from_secs(30)) {
        let running = line.contains("running on stdio");
        seen.push(line);
        if running {
            break;
        }
    }
    drop(stdin);
    child.kill().unwrap();
    child.wait().unwrap();
    let reply: Value = serde_json::from_str(&reply).expect("a JSON-RPC reply on stdout");
    (reply["result"]["instructions"].as_str().expect("instructions").to_owned(), seen)
}

#[test]
fn the_server_names_the_project_in_its_instructions_and_logs_neither_it_nor_the_path() {
    let world = World::new();
    world.dir("home/work/project-atlas/.git");
    let session = world.dir("home/work/project-atlas/src");
    let (instructions, stderr) = start(&world, true, session.to_str().unwrap());
    assert!(instructions.contains("logseq_memory_view /memories/projects/work-project-atlas (it lists global memories too)"), "{instructions}");
    assert_eq!(stderr, ["LogSeq MCP server running on stdio"]);
}

#[test]
fn the_server_starts_with_the_global_folder_alone_when_there_is_no_project() {
    let world = World::new();
    for bad in ["", "work/project-atlas", "/not/a/made-up/directory"] {
        let (instructions, stderr) = start(&world, true, bad);
        assert!(instructions.contains("logseq_memory_view /memories/global and read"), "{bad:?}: {instructions}");
        assert!(!instructions.contains("/memories/projects"), "{bad:?}: {instructions}");
        assert_eq!(stderr, ["LogSeq MCP server running on stdio"], "{bad:?}");
    }
}

#[test]
fn without_a_memory_section_the_instructions_do_not_change_with_the_project() {
    let world = World::new();
    let session = world.dir("home/work/project-atlas");
    let (instructions, _) = start(&world, false, session.to_str().unwrap());
    assert_eq!(instructions, logseq_mcp_server::instructions::SERVER_INSTRUCTIONS);
}
