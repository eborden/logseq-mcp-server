//! A `LOGSEQ_MCP_CONFIG` that is not valid UTF-8 (#806). It runs the built server, since the value is lost or kept
//! where the process environment is read. No LogSeq is called: startup stops at the config. Unix only, as the value
//! is made from raw bytes.
#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::process::{Command, Stdio};

#[test]
fn a_config_path_that_is_not_utf8_is_refused_and_says_so_806() {
    let value = OsString::from_vec(b"/nonexistent/atlas-\xff/config.json".to_vec());
    let output = Command::new(env!("CARGO_BIN_EXE_logseq-mcp-server"))
        .env("LOGSEQ_MCP_CONFIG", value)
        .stdin(Stdio::null())
        .output()
        .expect("start the server");
    assert!(!output.status.success());
    assert_eq!(output.stdout, b"");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "Failed to start server: Configuration validation failed: LOGSEQ_MCP_CONFIG must be valid UTF-8 (got \"/nonexistent/atlas-\\xFF/config.json\")\n"
    );
}
