//! `logseq_memory_delete` (ADR-0047): delete one memory's page. It writes to the graph (BR-0002), so it is listed and
//! callable only when the config has a `memory` section. The argument is parsed here, before any call; what is deleted
//! and how it is checked is `crate::memory::delete`.

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::args::parse_args;
use crate::client::LogseqClient;
use crate::errors::ToolError;
use crate::memory::create::not_a_memory_path;
use crate::memory::delete::delete;
use crate::memory::{MemoryPath, Namespace, WriteLock};
use crate::tool::{input_schema, success_result};

pub const NAME: &str = "logseq_memory_delete";

const DESCRIPTION: &str = "Delete one memory's page. Links and block references to it are left dangling. The recycled \
copy is no backup: it can miss the last write, and a later delete of the path replaces it. Refuses /memories, a path \
with pages under it, a favorite and a non-memory. A missing path is an error, so a repeat deletes nothing. Can't find: \
the memory's path; use logseq_memory_view.";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Args {
    /// The memory's path, such as /memories/global/terse-prs
    pub path: String,
}

pub fn definition() -> Tool {
    let annotations = ToolAnnotations::with_title("Delete a memory").read_only(false).destructive(true).idempotent(true).open_world(false);
    Tool::new(NAME, DESCRIPTION, input_schema::<Args>()).with_annotations(annotations)
}

/// The result, in the order of its keys (BR-0013).
#[derive(Serialize)]
struct Output<'a> {
    path: &'a str,
    page: &'a str,
    /// Always `true`: a call that deletes nothing is an error
    changed: bool,
}

pub async fn call(
    client: &LogseqClient,
    writes: &WriteLock,
    namespace: &Namespace,
    arguments: Option<JsonObject>,
) -> Result<CallToolResult, ToolError> {
    let args = parse_args::<Args>(arguments.as_ref())?;
    let path = MemoryPath::parse(&args.path, "path")?;
    let Some(page) = path.page_name(namespace) else { return Err(not_a_memory_path(&path).into()) };

    delete(client, writes, namespace, &path).await?;
    let output = Output { path: path.as_str(), page: page.as_str(), changed: true };
    let body = serde_json::to_string(&output).expect("a tool's output serializes: its keys are strings");
    Ok(success_result(vec![ContentBlock::text(body)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::testing::meaning;
    use serde_json::json;

    #[test]
    fn the_definition_destroys_and_takes_one_required_path() {
        let tool = serde_json::to_value(definition()).unwrap();
        assert_eq!(tool["name"], NAME);
        assert_eq!(
            tool["annotations"],
            json!({"title": "Delete a memory", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false})
        );
        let schema = meaning(&tool["inputSchema"]);
        assert_eq!(schema["required"], json!(["path"]));
        assert_eq!(schema["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["path"]);
    }

    #[test]
    fn the_description_fits_its_cap_and_says_what_is_left_and_what_it_can_t_find() {
        assert!(DESCRIPTION.chars().count() <= 400, "{}", DESCRIPTION.chars().count());
        assert!(DESCRIPTION.starts_with("Delete"));
        for part in ["Can't find", "dangling"] {
            assert!(DESCRIPTION.contains(part), "{part}");
        }
    }
}
