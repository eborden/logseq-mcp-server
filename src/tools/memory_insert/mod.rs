//! `logseq_memory_insert` (ADR-0047): add blocks to a memory at a line of `view`'s text. It writes to the graph
//! (BR-0002), so it is listed and callable only when the config has a `memory` section. The arguments are parsed here,
//! before any call; what is written and how it is checked is `crate::memory::insert`.

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::args::parse_args;
use crate::client::LogseqClient;
use crate::errors::{InvalidParameter, ToolError};
use crate::memory::create::not_a_memory_path;
use crate::memory::file_text::parse_blocks;
use crate::memory::insert::insert;
use crate::memory::{MemoryPath, Namespace, WriteLock};
use crate::tool::{input_schema, success_result};

pub const NAME: &str = "logseq_memory_insert";

const DESCRIPTION: &str = "Insert blocks into a memory after line insert_line of logseq_memory_view's text, which must \
end a block: first under that block if it has children, else after it. Same blocks already there: nothing changes. \
After an unknown outcome, view before repeating. Can't find: a memory or its lines; use logseq_memory_view.";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Args {
    /// The memory's path, such as /memories/global/terse-prs
    pub path: String,
    /// The line of view's text to add after; the last property line is the earliest
    #[schemars(range(min = 1))]
    pub insert_line: u32,
    /// "- " lines are blocks, indented to nest; no property lines
    pub insert_text: String,
}

pub fn definition() -> Tool {
    let annotations = ToolAnnotations::with_title("Add to a memory").read_only(false).destructive(false).idempotent(true).open_world(false);
    Tool::new(NAME, DESCRIPTION, input_schema::<Args>()).with_annotations(annotations)
}

/// The result, in the order of its keys (BR-0013).
#[derive(Serialize)]
struct Output<'a> {
    path: &'a str,
    page: &'a str,
    /// `false` when the blocks were already there
    changed: bool,
}

fn refused_text(value: String) -> InvalidParameter {
    InvalidParameter {
        param: "insert_text".to_owned(),
        value,
        expected: "blocks LogSeq stores as written".to_owned(),
        example: Some("insert_text: \"- Keep them short.\\n  - Why: a long one stalls.\"".to_owned()),
    }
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
    // the refusal names the line and the reason and none of the text
    let blocks = parse_blocks(&args.insert_text).map_err(|refusal| refused_text(refusal.to_string()))?;
    if blocks.is_empty() {
        return Err(refused_text("a text with no block".to_owned()).into());
    }

    let changed = insert(client, writes, namespace, &path, args.insert_line as usize, &blocks).await?;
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
    fn the_definition_adds_without_destroying_and_takes_three_required_arguments() {
        let tool = serde_json::to_value(definition()).unwrap();
        assert_eq!(tool["name"], NAME);
        assert_eq!(
            tool["annotations"],
            json!({"title": "Add to a memory", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false})
        );
        let schema = meaning(&tool["inputSchema"]);
        assert_eq!(schema["required"], json!(["insert_line", "insert_text", "path"]));
        assert_eq!(schema["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["path", "insert_line", "insert_text"]);
    }

    #[test]
    fn the_description_fits_its_cap_and_says_what_it_can_t_find() {
        assert!(DESCRIPTION.chars().count() <= 400, "{}", DESCRIPTION.chars().count());
        assert!(DESCRIPTION.starts_with("Insert"));
        for part in ["Can't find", "children"] {
            assert!(DESCRIPTION.contains(part), "{part}");
        }
    }
}
