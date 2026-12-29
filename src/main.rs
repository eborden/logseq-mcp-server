use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use logseq_mcp_server::client::LogseqClient;
use logseq_mcp_server::config::load_config;
use logseq_mcp_server::env::Env;
use logseq_mcp_server::project::find_project;
use logseq_mcp_server::semantic::boot;
use logseq_mcp_server::semantic::search::SemanticSearch;
use logseq_mcp_server::semantic::status::StatusCell;
use logseq_mcp_server::semantic::store::repository_root;
use logseq_mcp_server::server::LogseqServer;
use rmcp::ServiceExt;

/// How long the process waits for blocking tasks once the server has stopped (decided in #769, from the review of #773).
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// The runtime is built here and not by `#[tokio::main]`, because dropping a runtime waits, without a limit, for
/// every `spawn_blocking` task, and a file read stuck on a dead mount is one (the permit of ADR-0039, point 16, bounds
/// how many such threads there are, not whether the process can exit). `shutdown_timeout` gives such a task
/// `SHUTDOWN_GRACE` and then lets the process exit with it. This is not a decision of the ADR: it was taken in #769, as
/// the answer to the open question of the review of #773, and is described in `docs/tool-behaviour.md`. A really stuck
/// read is not reproduced by a test. `tests/exit_on_stdin_eof.rs` only pins that the server still stops when the
/// client closes stdin.
fn main() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Failed to start server: {error}");
            return ExitCode::FAILURE;
        }
    };
    let code = match runtime.block_on(run()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Display, not Debug: the messages are written to be read and never hold the token.
            eprintln!("Failed to start server: {error}");
            ExitCode::FAILURE
        }
    };
    runtime.shutdown_timeout(SHUTDOWN_GRACE);
    code
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    // ~/.logseq-mcp/config.json, or the file LOGSEQ_MCP_CONFIG names; LOGSEQ_MCP_TIPS checked too
    let env = Env::from_process()?;
    let config = load_config(env.config_path.as_path())?;
    // LOGSEQ_MCP_TIPS wins over the config file's `tips`; a bad value was rejected above
    let tips_enabled = env.tips.tips_enabled(config.tips);

    let mut server = LogseqServer::new(LogseqClient::new(&config), tips_enabled).with_clock(env.clock).with_file_dirs(&env.file_dirs);
    // Opt-in (ADR-0047): with no `memory` section no memory tool is listed or answers.
    if let Some(memory) = config.memory.clone() {
        server = server.with_memory(memory);
        // ADR-0050: only the instructions of a server with memory name a project, so only then is one looked for. The
        // lookup is given 2 seconds, and says nothing on stderr either way.
        if let Some(project) = env.project_dir.as_ref().and_then(find_project) {
            server = server.with_project(project);
        }
    }
    // Opt-in (#781): with no `semantic` section there is no status, no task, no file and no call.
    let semantic = config.semantic.clone().map(|section| (section, Arc::new(StatusCell::new())));
    if let Some((section, status)) = &semantic {
        server = server.with_semantic(Arc::new(SemanticSearch::new(section.clone(), Arc::clone(status))));
    }
    let running = server.serve(rmcp::transport::stdio()).await?;
    eprintln!("LogSeq MCP server running on stdio");
    // After the handshake, so indexing never delays it. The task is background work and writes nothing to stdout.
    if let Some((section, status)) = semantic {
        let start = std::env::current_dir().ok().and_then(|directory| repository_root(&directory));
        let mut setup = boot::Setup::new(Arc::new(LogseqClient::new(&config)), env.config_path.as_path().to_path_buf(), start);
        setup.memory = config.memory.map(|memory| memory.namespace);
        boot::spawn(section, setup, status);
    }
    running.waiting().await?;
    Ok(())
}
