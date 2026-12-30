//! `logseq_memory_rename` (ADR-0047): rename one memory's page. It writes to the graph (BR-0002), so it is listed and
//! callable only when the config has a `memory` section. The arguments are parsed here, before any call; what is renamed
//! and how it is checked is `crate::memory::rename`.

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::args::parse_args;
use crate::client::LogseqClient;
use crate::errors::{InvalidParameter, ToolError};
use crate::memory::create::not_a_memory_path;
use crate::memory::rename::rename;
use crate::memory::{MemoryPath, Namespace, WriteLock};
use crate::tool::{input_schema, success_result};

pub const NAME: &str = "logseq_memory_rename";

const DESCRIPTION: &str = "Rename one memory's page, rewriting links to it on memory pages. Refuses a page at new_path, \
pages under old_path, a favorite, a link it can't rewrite, and a block or title of a non-memory page naming it. A \
missing old_path is an error saying whether new_path exists, so a repeat renames nothing. Can't find: the memory's path; \
use logseq_memory_view.";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Args {
    /// The memory's path, such as /memories/global/terse-prs
    pub old_path: String,
    /// Its new path, where no page is yet
    pub new_path: String,
}

pub fn definition() -> Tool {
    let annotations = ToolAnnotations::with_title("Rename a memory").read_only(false).destructive(true).idempotent(true).open_world(false);
    Tool::new(NAME, DESCRIPTION, input_schema::<Args>()).with_annotations(annotations)
}

/// The result, in the order of its keys (BR-0013).
#[derive(Serialize)]
struct Output<'a> {
    /// The memory's path now
    path: &'a str,
    page: &'a str,
    #[serde(rename = "oldPath")]
    old_path: &'a str,
    /// Always `true`: a call that renames nothing is an error
    changed: bool,
}

/// `/memories` names the list, not a page: the refusal of the other memory tools, for one of this tool's parameters.
fn root(path: &MemoryPath, param: &str) -> InvalidParameter {
    InvalidParameter { param: param.to_owned(), example: Some(format!("{param}: \"/memories/global/terse-prs\"")), ..not_a_memory_path(path) }
}

pub async fn call(
    client: &LogseqClient,
    writes: &WriteLock,
    namespace: &Namespace,
    arguments: Option<JsonObject>,
) -> Result<CallToolResult, ToolError> {
    let args = parse_args::<Args>(arguments.as_ref())?;
    let old = MemoryPath::parse(&args.old_path, "old_path")?;
    let new = MemoryPath::parse(&args.new_path, "new_path")?;
    if old.page_name(namespace).is_none() {
        return Err(root(&old, "old_path").into());
    }
    let Some(page) = new.page_name(namespace) else { return Err(root(&new, "new_path").into()) };

    rename(client, writes, namespace, &old, &new).await?;
    let output = Output { path: new.as_str(), page: page.as_str(), old_path: old.as_str(), changed: true };
    let body = serde_json::to_string(&output).expect("a tool's output serializes: its keys are strings");
    Ok(success_result(vec![ContentBlock::text(body)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::testing::meaning;
    use serde_json::json;

    #[test]
    fn the_definition_destroys_and_takes_two_required_paths() {
        let tool = serde_json::to_value(definition()).unwrap();
        assert_eq!(tool["name"], NAME);
        assert_eq!(
            tool["annotations"],
            json!({"title": "Rename a memory", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false})
        );
        let schema = meaning(&tool["inputSchema"]);
        assert_eq!(schema["required"], json!(["new_path", "old_path"]));
        let mut names: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        names.sort();
        assert_eq!(names, ["new_path", "old_path"]);
    }

    #[test]
    fn the_description_fits_its_cap_and_says_what_is_refused_and_what_it_can_t_find() {
        assert!(DESCRIPTION.chars().count() <= 400, "{}", DESCRIPTION.chars().count());
        assert!(DESCRIPTION.starts_with("Rename"));
        for part in ["Can't find", "new_path exists", "non-memory"] {
            assert!(DESCRIPTION.contains(part), "{part}");
        }
    }
}
