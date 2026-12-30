//! `logseq_memory_create` (ADR-0047): write a new memory from a path and a text. It is the one tool here that writes
//! to the graph (BR-0002), listed and callable only when the config has a `memory` section. The arguments are parsed
//! here, before any call; what is written and how it is checked is `crate::memory::create`.

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::args::parse_args;
use crate::client::LogseqClient;
use crate::errors::{InvalidParameter, ToolError};
use crate::memory::create::{create, not_a_memory_path};
use crate::memory::file_text::FileText;
use crate::memory::{MemoryPath, Namespace, WriteLock};
use crate::tool::{input_schema, success_result};

pub const NAME: &str = "logseq_memory_create";

const DESCRIPTION: &str = "Create a new memory, one fact a page. file_text is key:: value lines (description; memory-type: user, \
feedback, project or reference), then - blocks. Never overwrites: a repeat changes nothing, other content there is an \
error. After an unknown outcome, view before repeating. Can't find: existing memories; list them with logseq_memory_view.";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Args {
    /// The new memory's path, such as /memories/global/terse-prs: names of lowercase letters, digits, - and _
    pub path: String,
    /// Properties, then - blocks, indented to nest. Task markers, macros, block refs and HTML only in code fences
    pub file_text: String,
}

pub fn definition() -> Tool {
    let annotations = ToolAnnotations::with_title("Create a memory").read_only(false).destructive(false).idempotent(true).open_world(false);
    Tool::new(NAME, DESCRIPTION, input_schema::<Args>()).with_annotations(annotations)
}

/// The result, in the order of its keys (BR-0013).
#[derive(Serialize)]
struct Output<'a> {
    path: &'a str,
    page: &'a str,
    /// `false` when the page already held what was asked for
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
    let text = FileText::parse(&args.file_text).map_err(|refusal| InvalidParameter {
        param: "file_text".to_owned(),
        // the refusal names the line and the reason and none of the text
        value: refusal.to_string(),
        expected: "a text LogSeq stores as written".to_owned(),
        example: Some("file_text: \"description:: Alice wants short notes\\nmemory-type:: feedback\\n- Keep them short.\"".to_owned()),
    })?;

    let changed = create(client, writes, namespace, &path, &text).await?;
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
    fn the_definition_writes_without_destroying_and_takes_two_required_arguments() {
        let tool = serde_json::to_value(definition()).unwrap();
        assert_eq!(tool["name"], NAME);
        assert_eq!(
            tool["annotations"],
            json!({"title": "Create a memory", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false})
        );
        let schema = meaning(&tool["inputSchema"]);
        assert_eq!(schema["required"], json!(["file_text", "path"]));
        assert_eq!(schema["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["path", "file_text"]);
    }

    #[test]
    fn the_description_fits_its_cap_and_says_what_it_can_t_find() {
        assert!(DESCRIPTION.chars().count() <= 400, "{}", DESCRIPTION.chars().count());
        assert!(DESCRIPTION.starts_with("Create"));
        for part in ["Never overwrites", "Can't find"] {
            assert!(DESCRIPTION.contains(part), "{part}");
        }
    }
}
