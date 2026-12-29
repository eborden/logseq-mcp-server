//! The MCP server: `initialize`, `tools/list` and `tools/call` over rmcp. It only wires: each
//! tool is in `tools/`, and what they share is in `tool.rs`.
//!
//! Tools are listed by hand rather than with rmcp's `#[tool]` macros, so every byte of a tool's
//! definition is ours to match against the recorded `tool-list` golden (ADR-0016, ADR-0034 Decision 3).

use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, GetPromptRequestParams, GetPromptResponse, Implementation,
    CacheScope, ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams, ProtocolVersion, ReadResourceRequestParams, ReadResourceResponse, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};

use crate::client::LogseqClient;
use crate::dates::Clock;
use crate::env::FileDirs;
use crate::instructions::{MemoryText, server_instructions};
use crate::memory::{MemoryConfig, WriteLock};
use crate::project::ProjectName;
use crate::prompts;
use crate::resources;
use crate::semantic::search::SemanticSearch;
use crate::snapshots::Snapshots;
use crate::tool::{error_result, into_result};
use crate::tools;
use crate::tools::check_links::FileTextReader;

/// How long a client may keep the lists the process never changes (`tools/list`, `prompts/list`, `resources/list`):
/// an hour. They are fixed when the server starts (the build, and whether the config turns the memory tools on), so only
/// a restart changes them (SEP-2549, #589).
pub const STATIC_LIST_TTL_MS: u64 = 3_600_000;
/// The static lists hold no graph data, so any client or intermediary may share them.
pub const STATIC_LIST_CACHE_SCOPE: CacheScope = CacheScope::Public;
/// `resources/read` of a page changes as LogSeq is edited, so it is never fresh.
pub const RESOURCE_READ_TTL_MS: u64 = 0;
/// A read page is the person's own graph data.
pub const RESOURCE_READ_CACHE_SCOPE: CacheScope = CacheScope::Private;

/// Whether the client negotiated 2026-07-28 or later, the versions that carry `ttlMs` and `cacheScope`. An older
/// client gets the results it always did, with neither field (rmcp fills them in for newer clients only).
/// This copies the gate in rmcp 3.5.1's `ServerHandler::handle_request` (`src/handler/server.rs`): keep it in step
/// when rmcp is upgraded, or an older client could get fields it does not know.
fn carries_cache_hints(context: &RequestContext<RoleServer>) -> bool {
    // ISO `YYYY-MM-DD` versions compare lexically the same as chronologically
    context.protocol_version().is_some_and(|v| v.as_str() >= ProtocolVersion::V_2026_07_28.as_str())
}

/// The server name `serverInfo` reports.
pub const SERVER_NAME: &str = "logseq-mcp-server";

/// The package's `version` in `Cargo.toml`. Cargo owns it; `tests/rust-guards/version.test.ts` keeps it equal to
/// package.json and the plugin manifest.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
pub struct LogseqServer {
    client: Arc<LogseqClient>,
    /// Whether results carry next-step tips (`LOGSEQ_MCP_TIPS` over the config file's `tips`)
    tips_enabled: bool,
    /// Where the tools read "now" from: the system, or the instant `LOGSEQ_MCP_NOW` fixes
    clock: Clock,
    /// The lists the cursor tools kept for their later pages (ADR-0038): one owner, shared by every clone of the server
    snapshots: Arc<Snapshots>,
    /// What `logseq_check_links` may read a text from (ADR-0039): the temp directory, the graph's and `LOGSEQ_MCP_FILE_DIRS`
    files: FileTextReader,
    /// Semantic search (#789), when it is configured: the status of the background reconciler (#788) and the means to embed a query.
    /// `None` means the config has no `semantic` section, and `query` on `find_blocks` searches literally and says so.
    semantic: Option<Arc<SemanticSearch>>,
    /// The memory tools (ADR-0047), when the config has a `memory` section. `None` lists none and refuses their names.
    memory: Option<MemoryConfig>,
    /// The session's project (ADR-0050), which the instructions of a server with memory name
    project: Option<ProjectName>,
    /// One memory write at a time (ADR-0046 point 6): one owner, shared by every clone of the server
    writes: Arc<WriteLock>,
}

impl LogseqServer {
    pub fn new(client: LogseqClient, tips_enabled: bool) -> Self {
        // The start time is half of every snapshot key, so it is the system's, never a fixed clock's: a restarted
        // server must not hand out a key a client still holds
        let started = Clock::System.now_ms().max(0) as u64;
        let files = FileTextReader::new(Vec::new(), client.timeout());
        LogseqServer { client: Arc::new(client), tips_enabled, clock: Clock::System, snapshots: Arc::new(Snapshots::new(started)), files, semantic: None, memory: None, project: None, writes: Arc::default() }
    }

    /// The same server reading files from the directories `LOGSEQ_MCP_FILE_DIRS` names, besides the temp and graph
    /// directories (ADR-0039, point 7).
    pub fn with_file_dirs(mut self, dirs: &FileDirs) -> Self {
        self.files = FileTextReader::new(dirs.as_slice().to_vec(), self.client.timeout());
        self
    }

    /// The same server, with semantic search (#789). Only set when it is configured: the tool list is the same either way.
    pub fn with_semantic(mut self, search: Arc<SemanticSearch>) -> Self {
        self.semantic = Some(search);
        self
    }

    /// The same server with the memory tools, which list and answer only when this is set.
    pub fn with_memory(mut self, memory: MemoryConfig) -> Self {
        self.memory = Some(memory);
        self
    }

    /// The same server in `project`, whose memory folder the instructions then name (ADR-0050 point 6). It changes
    /// nothing without [`Self::with_memory`].
    pub fn with_project(mut self, project: ProjectName) -> Self {
        self.project = Some(project);
        self
    }

    /// What the instructions, and the guide that quotes them, say about memory.
    fn memory_text(&self) -> MemoryText<'_> {
        MemoryText::new(self.memory.is_some(), self.project.as_ref())
    }

    /// The tools this server has, as `tools/list` shows them.
    fn tools(&self) -> Vec<Tool> {
        let mut tools = tools::list();
        if self.memory.is_some() {
            tools.extend(tools::memory_list());
        }
        tools
    }

    /// Semantic search: `None` when it is not configured.
    pub fn semantic(&self) -> Option<&Arc<SemanticSearch>> {
        self.semantic.as_ref()
    }

    /// The same server reading "now" from `clock`.
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    async fn dispatch(&self, request: CallToolRequestParams) -> CallToolResult {
        match tools::call(request.name.as_ref(), &self.client, self.tips_enabled, self.clock, &self.snapshots, &self.files, self.semantic.as_deref(), self.memory.as_ref(), &self.writes, request.arguments).await {
            Some(outcome) => into_result(outcome),
            None => error_result(&format!("Unknown tool: {}", request.name)),
        }
    }
}

impl ServerHandler for LogseqServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_prompts().enable_resources().build())
            .with_server_info(Implementation::new(SERVER_NAME, SERVER_VERSION))
            .with_instructions(server_instructions(self.memory_text()))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let result = ListToolsResult::with_all_items(self.tools());
        Ok(if carries_cache_hints(&context) {
            result.with_ttl_ms(STATIC_LIST_TTL_MS).with_cache_scope(STATIC_LIST_CACHE_SCOPE)
        } else {
            result
        })
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        let result = ListPromptsResult::with_all_items(prompts::list());
        Ok(if carries_cache_hints(&context) {
            result.with_ttl_ms(STATIC_LIST_TTL_MS).with_cache_scope(STATIC_LIST_CACHE_SCOPE)
        } else {
            result
        })
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        Ok(prompts::get(&request.name, request.arguments.as_ref(), self.clock.today(), self.memory.is_some())?.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let result = ListResourcesResult::with_all_items(resources::list());
        Ok(if carries_cache_hints(&context) {
            result.with_ttl_ms(STATIC_LIST_TTL_MS).with_cache_scope(STATIC_LIST_CACHE_SCOPE)
        } else {
            result
        })
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(ListResourceTemplatesResult::with_all_items(resources::templates()))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let memory = self.memory.as_ref().map(|memory| &memory.namespace);
        let result = resources::read_with(&self.client, &request.uri, memory, self.memory_text()).await?;
        Ok(if carries_cache_hints(&context) {
            result.with_ttl_ms(RESOURCE_READ_TTL_MS).with_cache_scope(RESOURCE_READ_CACHE_SCOPE).into()
        } else {
            result.into()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        Ok(self.dispatch(request).await.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::instructions::SERVER_INSTRUCTIONS;
    use crate::project::name_of;
    use crate::tools::get_page;
    use rmcp::ServiceExt;
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn the_version_is_the_cargo_packages() {
        assert!(SERVER_VERSION.split('.').count() == 3, "{SERVER_VERSION}");
    }

    /// Runs the server over an in-memory pipe and sends it raw JSON-RPC lines, so the test sees
    /// what a client sees on stdio. `api_url` should be [`closed_port_url`]: nothing reaches LogSeq.
    async fn exchange(api_url: &str, requests: &[Value]) -> Vec<Value> {
        exchange_with(api_url, None, requests).await
    }

    /// [`exchange`] with semantic search set, as `main` sets it when the config has a `semantic` section.
    async fn exchange_with(api_url: &str, semantic: Option<Arc<SemanticSearch>>, requests: &[Value]) -> Vec<Value> {
        let configure = |server: LogseqServer| match semantic {
            Some(search) => server.with_semantic(search),
            None => server,
        };
        exchange_server(api_url, configure, requests).await
    }

    /// [`exchange`] with the server `configure` returns.
    async fn exchange_server(
        api_url: &str,
        configure: impl FnOnce(LogseqServer) -> LogseqServer,
        requests: &[Value],
    ) -> Vec<Value> {
        let client = LogseqClient::new(&Config {
            api_url: api_url.into(),
            auth_token: "unused".into(),
            timeout_ms: Some(2000),
            tips: None,
            semantic: None,
            memory: None,
        });
        let (server_io, client_io) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server = configure(LogseqServer::new(client, true));
        let running = tokio::spawn(async move {
            let service = server.serve((server_read, server_write)).await.unwrap();
            let _ = service.waiting().await;
        });
        let (client_read, mut client_write) = tokio::io::split(client_io);
        let mut lines = BufReader::new(client_read).lines();
        let mut responses = Vec::new();
        for request in requests {
            client_write.write_all(format!("{request}\n").as_bytes()).await.unwrap();
            if request.get("id").is_some() {
                let line = lines.next_line().await.unwrap().expect("a response line");
                responses.push(serde_json::from_str(&line).unwrap());
            }
        }
        running.abort();
        responses
    }

    /// A local URL nothing listens on: port 1 is privileged and never bound, so a call is refused. A port freed by
    /// dropping a listener could be handed to a parallel test that binds `127.0.0.1:0` (#450).
    fn closed_port_url() -> String {
        "http://127.0.0.1:1".to_owned()
    }

    fn initialize() -> Value {
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}
        }})
    }

    const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

    /// ADR-0040 point 6: the input schema, and so the list, is the same whether or not semantic search is configured (#789), and so are the
    /// guide and the instructions, which quote it. A model's tool list must never depend on the user's setup.
    #[tokio::test]
    async fn the_tool_list_the_guide_and_the_instructions_are_identical_with_and_without_semantic_search() {
        use crate::semantic::config::SemanticConfig;
        use crate::semantic::status::StatusCell;
        let requests = [
            initialize(),
            serde_json::from_str(INITIALIZED).unwrap(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "resources/read", "params": {"uri": "logseq://guide"}}),
        ];
        let config = SemanticConfig {
            endpoint: "http://127.0.0.1:1".to_owned(),
            model: "made-up-model".to_owned(),
            dimension: Some(8),
            query_prefix: String::new(),
            document_prefix: String::new(),
            batch_size: 32,
            request_timeout: std::time::Duration::from_secs(1),
            connect_timeout: std::time::Duration::from_secs(1),
        };
        let off = exchange_with(&closed_port_url(), None, &requests).await;
        let on = exchange_with(&closed_port_url(), Some(Arc::new(SemanticSearch::new(config, Arc::new(StatusCell::new())))), &requests).await;
        assert_eq!(off[1]["result"], on[1]["result"], "tools/list");
        assert_eq!(off[2]["result"], on[2]["result"], "the guide");
        assert_eq!(off[0]["result"]["instructions"], on[0]["result"]["instructions"]);
        let find = off[1]["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "logseq_find_blocks").unwrap();
        assert!(find["inputSchema"]["properties"]["query"].is_object(), "`query` is in the schema, configured or not");
    }

    #[tokio::test]
    async fn initialize_reports_the_name_version_and_instructions() {
        let responses = exchange(&closed_port_url(), &[initialize()]).await;
        let result = &responses[0]["result"];
        assert_eq!(result["serverInfo"]["name"], SERVER_NAME);
        assert_eq!(result["serverInfo"]["version"], SERVER_VERSION);
        assert_eq!(result["instructions"], SERVER_INSTRUCTIONS);
        assert_eq!(result["protocolVersion"], "2025-06-18");
        assert!(result["capabilities"]["tools"].is_object());
        assert!(result["capabilities"]["prompts"].is_object());
        assert!(result["capabilities"]["resources"].is_object());
    }

    /// ADR-0047 point 2: the instructions, and the guide that quotes them, depend on the `memory` section. `main` sets
    /// it with `with_memory`; the text and the guide's index of tools follow from that alone, with no LogSeq call.
    #[tokio::test]
    async fn with_memory_the_instructions_and_the_guide_are_the_memory_ones() {
        let requests = [
            initialize(),
            serde_json::from_str(INITIALIZED).unwrap(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "resources/read", "params": {"uri": "logseq://guide"}}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "prompts/get", "params": {"name": "continue_on", "arguments": {"topic": "project atlas"}}}),
        ];
        let memory = MemoryConfig { namespace: crate::memory::Namespace::default() };
        let project = name_of(std::path::Path::new("/home/alice/work/project-atlas"), Some(std::path::Path::new("/home/alice"))).unwrap();
        let on = exchange_server(&closed_port_url(), |server| server.with_memory(memory.clone()), &requests).await;
        let in_project = project.clone();
        let named = exchange_server(&closed_port_url(), |server| server.with_memory(memory.clone()).with_project(in_project), &requests).await;
        let off = exchange(&closed_port_url(), &requests).await;
        // ADR-0050: a project changes nothing without the `memory` section
        let in_project = project.clone();
        let off_in_project = exchange_server(&closed_port_url(), |server| server.with_project(in_project), &requests).await;
        assert_eq!(off_in_project[..2], off[..2]);
        for (responses, instructions) in [
            (&on, server_instructions(MemoryText::Global)),
            (&named, server_instructions(MemoryText::Project(&project))),
            (&off, SERVER_INSTRUCTIONS.into()),
        ] {
            assert_eq!(responses[0]["result"]["instructions"], *instructions);
            let guide = responses[1]["result"]["contents"][0]["text"].as_str().unwrap();
            assert!(guide.starts_with(&format!("# LogSeq MCP guide\n\n{instructions}\n\n## Tools\n\n")));
        }
        let guide = |responses: &[Value]| responses[1]["result"]["contents"][0]["text"].as_str().unwrap().to_owned();
        assert_eq!(guide(&on).matches("\n- logseq_memory_").count(), 6);
        assert_eq!(guide(&named).matches("\n- logseq_memory_").count(), 6);
        assert_eq!(guide(&off).matches("\n- logseq_memory_").count(), 0);
        // #951: the prompts' closing note follows the section too
        let prompt = |responses: &[Value]| responses[2]["result"]["messages"][0]["content"]["text"].as_str().unwrap().to_owned();
        assert!(prompt(&on).contains("only the logseq_memory_* ones write"));
        assert!(prompt(&off).contains("The logseq_* tools only read."));
    }

    #[tokio::test]
    async fn prompts_are_listed_and_got_and_a_bad_request_is_invalid_params() {
        let responses = exchange(&closed_port_url(), &[
            initialize(),
            serde_json::from_str(INITIALIZED).unwrap(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "prompts/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "prompts/get", "params": {"name": "continue_on", "arguments": {"topic": "project atlas"}}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "prompts/get", "params": {"name": "continue_on"}}),
            json!({"jsonrpc": "2.0", "id": 5, "method": "prompts/get", "params": {"name": "continue_on", "arguments": {"topic": 5}}}),
        ])
        .await;
        let names: Vec<&str> = responses[1]["result"]["prompts"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["weekly_summary", "monthly_summary", "continue_on", "what_do_i_know", "prioritize_tasks"]);
        let got = &responses[2]["result"];
        assert_eq!(got["messages"][0]["role"], "user");
        assert!(got["messages"][0]["content"]["text"].as_str().unwrap().starts_with("Help me continue where I left off on \"project atlas\""));
        assert!(got.get("resultType").is_none(), "the result carries no resultType field: {got}");
        assert_eq!(responses[3]["error"]["code"], -32602);
        assert_eq!(responses[3]["error"]["message"], r#"Prompt "continue_on" needs a non-empty "topic" argument."#);
        assert_eq!(responses[4]["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn the_guide_is_listed_and_read() {
        let responses = exchange(&closed_port_url(), &[
            initialize(),
            serde_json::from_str(INITIALIZED).unwrap(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "resources/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "resources/read", "params": {"uri": "logseq://guide"}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "resources/read", "params": {"uri": "logseq://nope"}}),
        ])
        .await;
        assert_eq!(responses[1]["result"]["resources"][0]["uri"], "logseq://guide");
        let guide = &responses[2]["result"]["contents"][0];
        assert_eq!((guide["uri"].as_str(), guide["mimeType"].as_str()), (Some("logseq://guide"), Some("text/markdown")));
        assert!(guide["text"].as_str().unwrap().starts_with("# LogSeq MCP guide\n\nRead-only access to a LogSeq graph."));
        assert_eq!(
            responses[3]["error"]["message"],
            r#"Unknown resource "logseq://nope". Available: logseq://guide, logseq://page/{name}."#
        );
        assert_eq!(responses[3]["error"]["data"], serde_json::json!({ "uri": "logseq://nope" }));
    }

    #[tokio::test]
    async fn tools_list_returns_every_tool_read_only() {
        let responses = exchange(&closed_port_url(), &[
            initialize(),
            serde_json::from_str(INITIALIZED).unwrap(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        ])
        .await;
        let tools = responses[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), tools::list().len());
        let page = tools.iter().find(|tool| tool["name"] == get_page::NAME).expect("the page tool is listed");
        let ours = tools::list().into_iter().find(|tool| tool.name == get_page::NAME).unwrap();
        assert_eq!(page["inputSchema"], serde_json::to_value(&ours).unwrap()["inputSchema"]);
        for tool in tools {
            let name = tool["name"].as_str().unwrap();
            let annotations = &tool["annotations"];
            // BR-0002: every tool is read-only, titled, non-destructive and closed-world; all but the tool that reads
            // what the person has open in LogSeq (its answer changes between calls) are idempotent
            assert_eq!(annotations["readOnlyHint"], true, "{name}");
            assert_eq!(annotations["destructiveHint"], false, "{name}");
            assert_eq!(annotations["openWorldHint"], false, "{name}");
            assert_eq!(annotations["idempotentHint"], name != "logseq_get_current", "{name}");
            assert!(tool["title"].as_str().is_some_and(|title| !title.is_empty()), "{name} has a title");
            assert_eq!(tool["title"], annotations["title"], "{name}: the title and the annotation's title agree");
        }
    }

    #[tokio::test]
    async fn a_failed_call_is_an_error_result_not_a_protocol_error() {
        let api_url = closed_port_url();
        let responses = exchange(&api_url, &[
            initialize(),
            serde_json::from_str(INITIALIZED).unwrap(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": get_page::NAME, "arguments": {"page": "Alice"}}}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "logseq_nope", "arguments": {}}}),
        ])
        .await;
        let failed = &responses[1]["result"];
        assert_eq!(failed["isError"], true);
        let text: Value = serde_json::from_str(failed["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(text["error"].as_str().unwrap().starts_with(&format!("Cannot connect to LogSeq at {api_url}")), "{text}");
        let unknown = &responses[2]["result"];
        assert_eq!(unknown["isError"], true);
        assert_eq!(unknown["content"][0]["text"], r#"{"error":"Unknown tool: logseq_nope"}"#);
    }

    /// A request that negotiates 2026-07-28 inline, in its own `_meta`, with no `initialize`.
    fn inline_2026(id: u64, method: &str, params: Value) -> Value {
        let mut params = params;
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0"},
            "io.modelcontextprotocol/clientCapabilities": {}
        });
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    }

    /// The cache hints of the five cacheable results (SEP-2549, #589), as a 2026-07-28 client sees them.
    #[tokio::test]
    async fn a_2026_client_gets_the_cache_hints_pinned_here() {
        let responses = exchange(&closed_port_url(), &[
            inline_2026(1, "tools/list", json!({})),
            inline_2026(2, "prompts/list", json!({})),
            inline_2026(3, "resources/list", json!({})),
            inline_2026(4, "resources/templates/list", json!({})),
            inline_2026(5, "resources/read", json!({"uri": "logseq://guide"})),
        ])
        .await;
        let hints = |i: usize| (responses[i]["result"]["ttlMs"].clone(), responses[i]["result"]["cacheScope"].clone());
        for i in 0..3 {
            assert_eq!(hints(i), (json!(STATIC_LIST_TTL_MS), json!("public")), "{}", responses[i]);
        }
        assert!(STATIC_LIST_TTL_MS > 0);
        assert_eq!(STATIC_LIST_CACHE_SCOPE, CacheScope::Public);
        // the templates list stays at rmcp's defaults: not in #589's decision, so not cached
        assert_eq!(hints(3), (json!(0), json!("private")), "{}", responses[3]);
        assert_eq!(hints(4), (json!(RESOURCE_READ_TTL_MS), json!("private")), "{}", responses[4]);
        assert_eq!(RESOURCE_READ_TTL_MS, 0);
        assert_eq!(RESOURCE_READ_CACHE_SCOPE, CacheScope::Private);
    }

    /// A client that negotiated an older version gets the results it always did: no cache fields.
    #[tokio::test]
    async fn an_older_client_sees_no_cache_hints() {
        let responses = exchange(&closed_port_url(), &[
            initialize(),
            serde_json::from_str(INITIALIZED).unwrap(),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "prompts/list"}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "resources/list"}),
            json!({"jsonrpc": "2.0", "id": 5, "method": "resources/templates/list"}),
            json!({"jsonrpc": "2.0", "id": 6, "method": "resources/read", "params": {"uri": "logseq://guide"}}),
        ])
        .await;
        for response in &responses[1..] {
            let result = response["result"].as_object().unwrap();
            assert!(!result.contains_key("ttlMs") && !result.contains_key("cacheScope"), "{response}");
        }
    }
}
