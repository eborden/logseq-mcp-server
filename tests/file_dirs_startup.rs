//! A bad `LOGSEQ_MCP_FILE_DIRS` entry never stops the server from starting (ADR-0039, point 7): the server
//! starts, drops the entry and says so with one line on stderr, never on stdout (ADR-0004). The entries are made-up
//! directory names; the config names a LogSeq that is never called.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// The two messages that finish the handshake: the server says it is running once they are in.
const HANDSHAKE: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#,
    "\n",
    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    "\n"
);

/// Start the server with `LOGSEQ_MCP_FILE_DIRS` set to `value`, and return its stderr lines up to the one that
/// says it is running.
fn stderr_until_running(value: &str) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("lsmcp-file-dirs-startup-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.json");
    fs::write(&config, r#"{"apiUrl": "http://127.0.0.1:9", "authToken": "not-a-token"}"#).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_logseq-mcp-server"))
        .env("LOGSEQ_MCP_CONFIG", &config)
        .env("LOGSEQ_MCP_FILE_DIRS", value)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the server");
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(HANDSHAKE.as_bytes()).unwrap();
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
    fs::remove_dir_all(&dir).unwrap();
    seen
}

#[test]
fn a_bad_entry_is_dropped_with_one_line_and_the_server_starts() {
    let seen = stderr_until_running("relative/dir");
    assert_eq!(
        seen,
        ["LOGSEQ_MCP_FILE_DIRS: ignoring \"relative/dir\", which is not an absolute path", "LogSeq MCP server running on stdio"]
    );
}

#[test]
fn good_entries_and_a_missing_one_say_nothing() {
    let value = std::env::join_paths(["/srv/not-made-yet", "/srv/other"]).unwrap();
    assert_eq!(stderr_until_running(value.to_str().unwrap()), ["LogSeq MCP server running on stdio"]);
}
