//! The tools, one directory each. A tool's directory holds its entry points (`NAME`,
//! `definition`, `call`) and everything only it uses: its queries, the LogSeq answers it reads,
//! its tips and its tests. What several tools share is outside `tools/`: the client, the page
//! resolver, `ResultMeta`, the errors and the helpers in `tool.rs`. This file registers them: the tools every server
//! has in [`list`] and [`call`], and the memory tools (ADR-0047), which only a config with a `memory` section turns
//! on, in [`MEMORY_TOOLS`].

use std::future::Future;
use std::pin::Pin;

use rmcp::model::{CallToolResult, JsonObject, Tool};

use crate::client::LogseqClient;
use crate::dates::Clock;
use crate::errors::ToolError;
use crate::memory::{MemoryConfig, Namespace, WriteLock};
use crate::semantic::search::SemanticSearch;
use crate::snapshots::Snapshots;
use check_links::FileTextReader;

pub mod check_links;
pub mod explore_context;
pub mod explore_network;
pub mod explore_timeline;
pub mod find_blocks;
pub mod find_pages;
pub mod get_block;
pub mod get_current;
pub mod get_graph;
pub mod get_page;
pub mod memory_create;
pub mod memory_delete;
pub mod memory_insert;
pub mod memory_rename;
pub mod memory_str_replace;
pub mod memory_view;

/// What a memory tool is called with.
struct MemoryCall<'a> {
    client: &'a LogseqClient,
    namespace: &'a Namespace,
    snapshots: &'a Snapshots,
    /// The server's one memory write at a time
    writes: &'a WriteLock,
    arguments: Option<JsonObject>,
}

type Outcome<'a> = Pin<Box<dyn Future<Output = Result<CallToolResult, ToolError>> + Send + 'a>>;

struct MemoryTool {
    name: &'static str,
    definition: fn() -> Tool,
    call: for<'a> fn(MemoryCall<'a>) -> Outcome<'a>,
}

/// The memory tools: a new one is one entry here.
const MEMORY_TOOLS: &[MemoryTool] = &[
    MemoryTool {
        name: memory_view::NAME,
        definition: memory_view::definition,
        call: |call| Box::pin(memory_view::call(call.client, call.namespace, call.snapshots, call.arguments)),
    },
    MemoryTool {
        name: memory_create::NAME,
        definition: memory_create::definition,
        call: |call| Box::pin(memory_create::call(call.client, call.writes, call.namespace, call.arguments)),
    },
    MemoryTool {
        name: memory_str_replace::NAME,
        definition: memory_str_replace::definition,
        call: |call| Box::pin(memory_str_replace::call(call.client, call.writes, call.namespace, call.arguments)),
    },
    MemoryTool {
        name: memory_insert::NAME,
        definition: memory_insert::definition,
        call: |call| Box::pin(memory_insert::call(call.client, call.writes, call.namespace, call.arguments)),
    },
    MemoryTool {
        name: memory_delete::NAME,
        definition: memory_delete::definition,
        call: |call| Box::pin(memory_delete::call(call.client, call.writes, call.namespace, call.arguments)),
    },
    MemoryTool {
        name: memory_rename::NAME,
        definition: memory_rename::definition,
        call: |call| Box::pin(memory_rename::call(call.client, call.writes, call.namespace, call.arguments)),
    },
];

/// The memory tools, as `tools/list` shows them after the others when the config turns them on.
pub fn memory_list() -> Vec<Tool> {
    MEMORY_TOOLS.iter().map(|tool| (tool.definition)()).collect()
}

/// Every tool a server without a `memory` section has, as `tools/list` shows them.
pub fn list() -> Vec<Tool> {
    vec![
        check_links::definition(),
        explore_context::definition(),
        explore_network::definition(),
        explore_timeline::definition(),
        find_blocks::definition(),
        find_pages::definition(),
        get_block::definition(),
        get_current::definition(),
        get_graph::definition(),
        get_page::definition(),
    ]
}

/// Run the tool called `name`, or `None` when there is none. A memory tool is none unless `memory` is configured, and
/// with it the `find` and `explore` tools leave memory pages out (ADR-0047 point 8) and no tool guesses at a memory page
/// the call does not name (ADR-0048).
pub async fn call(
    name: &str,
    client: &LogseqClient,
    tips_enabled: bool,
    clock: Clock,
    snapshots: &Snapshots,
    files: &FileTextReader,
    semantic: Option<&SemanticSearch>,
    memory: Option<&MemoryConfig>,
    writes: &WriteLock,
    arguments: Option<JsonObject>,
) -> Option<Result<CallToolResult, ToolError>> {
    match name {
        check_links::NAME => Some(check_links::call_with(client, files, tips_enabled, memory.map(|m| &m.namespace), arguments).await),
        explore_context::NAME => Some(explore_context::call_with(client, tips_enabled, snapshots, memory.map(|m| &m.namespace), arguments).await),
        explore_network::NAME => Some(explore_network::call_with(client, tips_enabled, snapshots, memory.map(|m| &m.namespace), arguments).await),
        explore_timeline::NAME => Some(explore_timeline::call_with(client, tips_enabled, clock, snapshots, memory.map(|m| &m.namespace), arguments).await),
        find_blocks::NAME => {
            let namespace = memory.map(|memory| &memory.namespace);
            Some(find_blocks::call_with(client, tips_enabled, clock, snapshots, semantic, namespace, arguments).await)
        }
        find_pages::NAME => Some(find_pages::call_with(client, tips_enabled, snapshots, memory.map(|memory| &memory.namespace), arguments).await),
        get_block::NAME => Some(get_block::call_with(client, tips_enabled, snapshots, memory.map(|m| &m.namespace), arguments).await),
        get_current::NAME => Some(get_current::call(client, tips_enabled, arguments).await),
        get_graph::NAME => Some(get_graph::call(client, tips_enabled, arguments).await),
        get_page::NAME => Some(get_page::call_with(client, tips_enabled, snapshots, memory.map(|m| &m.namespace), arguments).await),
        _ => {
            let namespace = &memory?.namespace;
            let tool = MEMORY_TOOLS.iter().find(|tool| tool.name == name)?;
            Some((tool.call)(MemoryCall { client, namespace, snapshots, writes, arguments }).await)
        }
    }
}
