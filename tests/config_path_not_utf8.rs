//! A `LOGSEQ_MCP_CONFIG` that is not valid UTF-8 (#806). It runs the built server, since the value is lost or kept
//! where the process environment is read. No LogSeq is called: startup stops at the config. Unix only, as the value
//! is made from raw bytes.
#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::process::{Command, Stdio};

#[test]
fn a_config_path_that_is_not_utf8_is_reported_as_a_missing_file_806() {
    let value = OsString::from_vec(b"/nonexistent/atlas-\xff/config.json".to_vec());
    let output = Command::new(env!("CARGO_BIN_EXE_logseq-mcp-server"))
        .env("LOGSEQ_MCP_CONFIG", value)
        .stdin(Stdio::null())
        .output()
        .expect("start the server");
    assert!(!output.status.success());
    assert_eq!(output.stdout, b"");
    // Current wrong behaviour (#806): the byte is replaced by U+FFFD, and the error blames a file nobody named.
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "Failed to start server: Configuration file not found: /nonexistent/atlas-\u{fffd}/config.json\n"
    );
}
