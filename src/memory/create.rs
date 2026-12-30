//! `create` (ADR-0047 point 5, ADR-0046 points 6 and 7): write a new memory, or finish one an earlier call started, and
//! report it done only when a read shows it. Everything that writes is in `write.rs`; this decides what to write.
//!
//! What the page is before the call decides what happens:
//! - no page: `createPage` with the properties, then the blocks;
//! - a page with no blocks and no properties (one only a link made): its first block is appended and then updated to
//!   set the properties, but only when every page the property lines name exists, then the blocks;
//! - a memory that already holds what the text says: nothing;
//! - a memory that holds those properties and no block: the blocks;
//! - anything else: an error. `create` never overwrites.
//!
//! Before the first write, one query asks whether a file of the page's name holds something else, and refuses if so.
//!
//! Calls are bounded whatever the text and the graph hold: 3 when nothing is written, 6 or 9 for a new page (without
//! and with blocks), at most 15 for an empty page.

use serde_json::Value;

use crate::client::LogseqClient;
use crate::errors::{InvalidParameter, ToolError};
use crate::memory::file_text::{Block, FileText};
use crate::memory::named;
use crate::memory::outcome::{refused, require_free_file, sent, unseen, written};
use crate::memory::write::{self, FreeFile, MemoryPage, Place, State, Stored, Target, WriteLock};
use crate::memory::{MemoryPath, Namespace};
use crate::resolve::RETRY_ADVICE;
use crate::wire::parse;

const USER_CONFIGS: &str = "logseq.App.getUserConfigs";
/// What a caller may do after an unknown outcome
const REPEAT: &str = "Repeating the call overwrites nothing.";

/// Create the memory `path` names from `text`. `true` when this call changed the graph, `false` when the page already
/// held what `text` says.
pub async fn create(
    client: &LogseqClient,
    writes: &WriteLock,
    namespace: &Namespace,
    path: &MemoryPath,
    text: &FileText,
) -> Result<bool, ToolError> {
    let Some(target) = Target::of(path, namespace) else { return Err(not_a_memory_path(path).into()) };
    let _held = writes.hold().await;
    require_markdown(client).await?;
    let found = write::read(client, &target).await?;
    if found.aliased {
        return Err(refused(&target, "the page is in an alias group, so a write by its name could reach another page"));
    }
    if found.org {
        return Err(refused(&target, "the page is an Org page, and only Markdown pages are written"));
    }
    match found.state {
        State::Absent(page) => {
            let free = require_free_file(client, &target, false).await?;
            sent(&target, REPEAT, async {
                write::create_page(client, &page, &free, text).await?;
                let page = written(client, &target).await?;
                add_blocks(client, &target, &free, page, text).await
            })
            .await?;
            Ok(true)
        }
        State::Empty(page) => {
            let free = require_free_file(client, &target, false).await?;
            require_named_pages(client, &target, text).await?;
            sent(&target, REPEAT, async {
                let appended = write::append_first_block(client, &page, &free, text).await?;
                let block = write::own_block(client, &page, appended).await?.ok_or_else(unseen)?;
                write::set_properties(client, &block, text).await?;
                let page = written(client, &target).await?;
                add_blocks(client, &target, &free, page, text).await
            })
            .await?;
            Ok(true)
        }
        State::Memory(page) => {
            if holds_properties(&page, text) && holds_blocks(page.body(), text.blocks()) {
                return Ok(false);
            }
            if !(holds_properties(&page, text) && page.body().is_empty()) {
                return Err(refused(
                    &target,
                    "the page already holds a memory that differs from file_text, and create never overwrites. Read it with \
                     logseq_memory_view, or choose another path",
                ));
            }
            // an earlier call set the properties and stopped there
            let free = require_free_file(client, &target, true).await?;
            sent(&target, REPEAT, add_blocks(client, &target, &free, page, text)).await?;
            Ok(true)
        }
        State::NotMemory => Err(refused(
            &target,
            "the page already exists and is not a memory (it has no agent-memory:: true property), and create never \
             overwrites. Read it with logseq_get_page, or choose another path",
        )),
    }
}

/// `/memories` names the list, not a page.
pub fn not_a_memory_path(path: &MemoryPath) -> InvalidParameter {
    InvalidParameter {
        param: "path".to_owned(),
        value: Value::from(path.as_str()).to_string(),
        expected: "a memory's path, \"/memories/\" then at least one name: /memories itself is the list and is never written".to_owned(),
        example: Some("path: \"/memories/global/terse-prs\"".to_owned()),
    }
}

/// `page` holds the properties of `text` and no block: add the blocks and read them back.
async fn add_blocks(
    client: &LogseqClient,
    target: &Target,
    free: &FreeFile,
    page: MemoryPage,
    text: &FileText,
) -> Result<(), ToolError> {
    if !(holds_properties(&page, text) && page.body().is_empty()) {
        return Err(unseen());
    }
    if text.blocks().is_empty() {
        return Ok(());
    }
    let first = page.first_block().ok_or_else(unseen)?;
    write::insert_blocks(client, free, Place::After(first), text.blocks()).await?;
    let page = written(client, target).await?;
    if holds_properties(&page, text) && holds_blocks(page.body(), text.blocks()) { Ok(()) } else { Err(unseen()) }
}

/// Whether the text of the page's first block holds exactly the properties of `text`, in any order. Read from the
/// text: `:block/properties` keeps only the link names of a value that holds a `[[link]]` (ADR-0046 point 7).
fn holds_properties(page: &MemoryPage, text: &FileText) -> bool {
    let Some(block) = page.property_text() else { return false };
    let mut held = Vec::new();
    for line in block.lines().filter(|line| !line.trim().is_empty()) {
        let Some((key, value)) = line.split_once("::") else { return false };
        let key = key.trim().to_ascii_lowercase();
        // LogSeq writes `id::` under a block another refers to
        if key != "id" {
            held.push((key, value.trim().to_owned()));
        }
    }
    let mut wanted: Vec<(String, String)> =
        write::properties_of(text).into_iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect();
    held.sort_unstable();
    wanted.sort_unstable();
    held == wanted
}

/// A block's content as it is compared: without the lines LogSeq writes into a block itself (`id::` once another
/// refers to it, `collapsed::` once it is folded), and without the blanks at the ends of its lines.
fn comparable(content: &str) -> String {
    let mut fenced = false;
    let lines: Vec<&str> = content
        .split('\n')
        .filter(|line| {
            let line = line.trim_start();
            if line.starts_with("```") || line.starts_with("~~~") {
                fenced = !fenced;
            }
            fenced || !(line.starts_with("id:: ") || line.starts_with("collapsed:: "))
        })
        .map(str::trim_end)
        .collect();
    lines.join("\n").trim_end().to_owned()
}

/// Whether the page's blocks are the blocks of the text, nested the same way, and no others.
pub(super) fn holds_blocks(held: &[Stored], wanted: &[Block]) -> bool {
    held.len() == wanted.len()
        && held.iter().zip(wanted).all(|(held, wanted)| {
            comparable(&held.content) == comparable(wanted.content()) && holds_blocks(&held.children, wanted.children())
        })
}

/// `create` is refused on a graph whose preferred format is not Markdown: only Markdown was probed (ADR-0046).
async fn require_markdown(client: &LogseqClient) -> Result<(), ToolError> {
    #[derive(serde::Deserialize)]
    struct UserConfigs {
        #[serde(rename = "preferredFormat")]
        preferred_format: String,
    }
    let answer = client.call_api(USER_CONFIGS, &[]).await?;
    let configs = parse::<Option<UserConfigs>>(USER_CONFIGS, &answer)?.ok_or_else(|| {
        ToolError::Failed(format!("LogSeq returned no answer when asked for the graph's preferred format. {RETRY_ADVICE}"))
    })?;
    if configs.preferred_format.eq_ignore_ascii_case("markdown") {
        return Ok(());
    }
    Err(ToolError::Failed("create is refused: this graph's preferred format is not Markdown. Nothing was changed.".to_owned()))
}

/// Refuse to write property lines into an existing block unless every page they name exists: LogSeq would make a
/// missing one without a uuid, and a later `createPage` naming it would fail (ADR-0046 point 7). 2 calls.
async fn require_named_pages(client: &LogseqClient, target: &Target, text: &FileText) -> Result<(), ToolError> {
    let comma = named::comma_keys(client).await?;
    let Some(names) = named::named_pages(&write::properties_of(text), &comma) else {
        return Err(refused(
            target,
            "the page exists with no content, and a property value holds a link or tag whose page name can't be told. Write \
             plain [[page]] links and #tags, or choose another path",
        ));
    };
    let missing = named::missing_pages(client, names).await?;
    if missing.is_empty() {
        return Ok(());
    }
    Err(refused(
        target,
        &format!(
            "the page exists with no content, and properties can be added to it only when every page they name already exists. \
             Missing: {}. Choose another path, or leave those properties and links out",
            missing.join(", ")
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_logseq_writes_into_a_block_is_not_compared() {
        assert_eq!(comparable("a  \nid:: 0\ncollapsed:: true\nb"), "a\nb");
        assert_eq!(comparable("a\n```\nid:: 0\n```\nid:: 1"), "a\n```\nid:: 0\n```");
        assert_eq!(comparable("a\n\n"), "a");
        assert_ne!(comparable("a\n  b"), comparable("a\nb"));
    }
}
