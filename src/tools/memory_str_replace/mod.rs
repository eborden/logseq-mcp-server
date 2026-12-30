//! `logseq_memory_str_replace` (ADR-0047): replace text in one block of a memory. It writes to the graph (BR-0002), so
//! it is listed and callable only when the config has a `memory` section. The arguments are parsed here, before any
//! call; what is written and how it is checked is `crate::memory::str_replace`.

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::args::parse_args;
use crate::client::LogseqClient;
use crate::errors::{InvalidParameter, ToolError};
use crate::memory::create::not_a_memory_path;
use crate::memory::str_replace::str_replace;
use crate::memory::{Edit, MemoryPath, Namespace, WriteLock};
use crate::tool::{input_schema, success_result};

pub const NAME: &str = "logseq_memory_str_replace";

const DESCRIPTION: &str = "Replace text in one block of a memory. old_str must occur exactly once in the page, within one \
block, without view's line numbers, bullets or indent. Refused when a retry would replace again: give a longer old_str. \
After an unknown outcome, view before repeating. Can't find: a memory or its text; use logseq_memory_view.";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Args {
    /// The memory's path, such as /memories/global/terse-prs
    pub path: String,
    /// The text to replace, as the block holds it
    pub old_str: String,
    /// The text to put there; empty removes old_str
    pub new_str: String,
}

pub fn definition() -> Tool {
    let annotations = ToolAnnotations::with_title("Edit a memory").read_only(false).destructive(true).idempotent(true).open_world(false);
    Tool::new(NAME, DESCRIPTION, input_schema::<Args>()).with_annotations(annotations)
}

/// The result, in the order of its keys (BR-0013).
#[derive(Serialize)]
struct Output<'a> {
    path: &'a str,
    page: &'a str,
    /// `false` when the text was already there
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
    let edit = Edit::parse(&args.old_str, &args.new_str).map_err(|(param, expected)| {
        let given = if param == "old_str" { &args.old_str } else { &args.new_str };
        // not echoed: it is a memory's text, or longer than any
        InvalidParameter { param: param.to_owned(), value: format!("a string of {} characters", given.chars().count()), expected, example: None }
    })?;

    let changed = str_replace(client, writes, namespace, &path, &edit).await?;
    let output = Output { path: path.as_str(), page: page.as_str(), changed };
    let body = serde_json::to_string(&output).expect("a tool's output serializes: its keys are strings");
    Ok(success_result(vec![ContentBlock::text(body)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::testing::meaning;
    use serde_json::json;

    #[test]
    fn the_definition_destroys_and_repeats_safely_and_takes_three_required_arguments() {
        let tool = serde_json::to_value(definition()).unwrap();
        assert_eq!(tool["name"], NAME);
        assert_eq!(
            tool["annotations"],
            json!({"title": "Edit a memory", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false})
        );
        let schema = meaning(&tool["inputSchema"]);
        assert_eq!(schema["required"], json!(["new_str", "old_str", "path"]));
        assert_eq!(schema["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["path", "old_str", "new_str"]);
    }

    #[test]
    fn the_description_fits_its_cap_and_says_what_it_can_t_find() {
        assert!(DESCRIPTION.chars().count() <= 400, "{}", DESCRIPTION.chars().count());
        assert!(DESCRIPTION.starts_with("Replace"));
        for part in ["exactly once", "Can't find"] {
            assert!(DESCRIPTION.contains(part), "{part}");
        }
    }
}
