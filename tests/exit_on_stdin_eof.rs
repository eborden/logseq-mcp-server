//! The server stops when the client closes stdin, and within a bounded time. `main` builds its runtime by hand and calls
//! `shutdown_timeout` (decided in #769, from the review of #773, and described in `docs/tool-behaviour.md`; ADR-0039
//! does not decide it), because dropping a Tokio runtime waits without a limit for every `spawn_blocking` task, and a
//! file read stuck on a dead mount is one.
//!
//! **What this pins, and what it does not.** It pins non-regression: the server still exits at the end of its input,
//! with and without the handshake, within 10 seconds. It would pass on the old `#[tokio::main]` runtime too, so it does
//! not hold the `shutdown_timeout` fix. A stuck read is not reproduced (it needs a hung mount), and nothing here
//! shows the process exiting with one. The config names a LogSeq that is never called.

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const HANDSHAKE: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#,
    "\n",
    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    "\n"
);

/// How long the server has to exit once stdin is closed: the shutdown grace of `main` (2 s) with a wide margin.
const EXIT_WITHIN: Duration = Duration::from_secs(10);

fn run_until_eof(send_handshake: bool) -> Duration {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("exit-on-eof-{}-{send_handshake}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.json");
    fs::write(&config, r#"{"apiUrl": "http://127.0.0.1:9", "authToken": "not-a-token"}"#).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_logseq-mcp-server"))
        .env("LOGSEQ_MCP_CONFIG", &config)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the server");
    let mut stdin = child.stdin.take().unwrap();
    if send_handshake {
        stdin.write_all(HANDSHAKE.as_bytes()).unwrap();
        stdin.flush().unwrap();
        std::thread::sleep(Duration::from_millis(500));
    }
    let closed = Instant::now();
    drop(stdin);
    let deadline = closed + EXIT_WITHIN;
    let elapsed = loop {
        if child.try_wait().unwrap().is_some() {
            break closed.elapsed();
        }
        if Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the server did not exit within {EXIT_WITHIN:?} of the end of its input");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    fs::remove_dir_all(&dir).unwrap();
    elapsed
}

#[test]
fn the_server_exits_when_its_client_closes_stdin_after_the_handshake() {
    run_until_eof(true);
}

#[test]
fn the_server_exits_when_its_client_closes_stdin_at_once() {
    run_until_eof(false);
}
