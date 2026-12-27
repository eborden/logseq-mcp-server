//! `str_replace` (ADR-0047 point 5, ADR-0046 points 6 and 7): edit one block of a memory in place, so its uuid and the
//! references to it survive, and report it done only when a read shows it. What the replacement does, or why it is
//! refused, is `edit.rs`, which is pure; the write is in `write.rs`.
//!
//! Only a memory is edited. Before the write, one query asks whether a file of the page's name holds something else,
//! and an edit of the block that holds the page's properties also asks whether every page they name exists.
//!
//! Calls are bounded whatever the page and the graph hold: 2 when nothing is written, 6 for an edit of a block and 8 for
//! one of the page's properties.

use crate::client::LogseqClient;
use crate::errors::ToolError;
use crate::memory::create::not_a_memory_path;
use crate::memory::edit::{self, Edit, Edited, Plan, PropertyEdit, Text};
use crate::memory::file_text::PADDING;
use crate::memory::named;
use crate::memory::outcome::{refused, require_free_file, sent, unseen, written};
use crate::memory::write::{self, State, Target, WriteLock};
use crate::memory::{MemoryPath, Namespace};

/// What a caller may do after an unknown outcome
const REPEAT: &str = "Repeating the call does not replace twice.";
/// The keys LogSeq splits at commas whatever the graph's config lists
const ALWAYS_SPLIT: [&str; 3] = ["tags", "alias", "aliases"];

/// Make `edit` in the memory `path` names. `true` when this call changed the graph, `false` when the text was already
/// there.
pub async fn str_replace(
    client: &LogseqClient,
    writes: &WriteLock,
    namespace: &Namespace,
    path: &MemoryPath,
    edit: &Edit,
) -> Result<bool, ToolError> {
    let Some(target) = Target::of(path, namespace) else { return Err(not_a_memory_path(path).into()) };
    let _held = writes.hold().await;
    let found = write::read(client, &target).await?;
    if found.aliased {
        return Err(refused(&target, "the page is in an alias group, so a write by its name could reach another page"));
    }
    if found.org {
        return Err(refused(&target, "the page is an Org page, and only Markdown pages are written"));
    }
    let page = match found.state {
        State::Memory(page) => page,
        State::Absent(_) | State::Empty(_) => {
            return Err(refused(&target, "there is no memory at this path; list the memories with logseq_memory_view"));
        }
        State::NotMemory => return Err(refused(&target, "the page is not a memory (it has no agent-memory:: true property)")),
    };
    let blocks = page.blocks();
    let texts: Vec<Text> = blocks.iter().map(|&(_, content, holds_properties)| Text { content, holds_properties }).collect();
    let replacement = match edit::plan(&texts, edit).map_err(|why| refused(&target, &why.to_string()))? {
        Plan::Unchanged => return Ok(false),
        Plan::Replace(replacement) => replacement,
    };
    let free = require_free_file(client, &target, true).await?;
    if let Some(properties) = &replacement.properties {
        require_named_pages(client, &target, properties).await?;
    }
    let block = blocks[replacement.at].0;
    sent(&target, REPEAT, async {
        write::update_block(client, &free, block, &replacement.content).await?;
        let page = written(client, &target).await?;
        let shown = page.blocks().iter().any(|&(read, content, _)| read == block && shows(content, &replacement.content));
        if shown { Ok(()) } else { Err(unseen()) }
    })
    .await?;
    Ok(true)
}

/// The first block is rewritten only when it names no page or property key it did not, and every one it names exists:
/// LogSeq would make a missing one without a uuid (ADR-0046 point 7). 2 calls.
async fn require_named_pages(client: &LogseqClient, target: &Target, properties: &PropertyEdit) -> Result<(), ToolError> {
    let mut comma = named::comma_keys(client).await?;
    comma.extend(ALWAYS_SPLIT.map(str::to_owned));
    let names = |line: &(String, String)| named::named_pages(&[(&line.0, &line.1)], &comma);
    let unclear = || refused(target, "a property value holds a link or tag whose page name can't be told. Write plain [[page]] links and #tags");
    let held: Vec<_> = properties.before.iter().filter_map(names).flatten().collect();
    for line in &properties.changed {
        if names(line).ok_or_else(unclear)?.iter().any(|name| !held.contains(name)) {
            return Err(refused(
                target,
                "the new value names a page the page's properties do not name already, and no link or tag can be added to \
                 them. Put it in a block of the memory",
            ));
        }
    }
    let mut all = Vec::new();
    for line in &properties.after {
        all.extend(names(line).ok_or_else(unclear)?);
    }
    all.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
    all.dedup();
    let missing = named::missing_pages(client, all).await?;
    if missing.is_empty() {
        return Ok(());
    }
    Err(refused(
        target,
        &format!("its properties are rewritten only when every page they name exists. Missing: {}", missing.join(", ")),
    ))
}

/// Whether the block as read holds what was written: the same text, but for the `id::` and `collapsed::` lines LogSeq
/// writes into a block itself.
fn shows(content: &str, written: &Edited) -> bool {
    let written = written.as_str();
    let added = |line: &&str| (line.starts_with("id:: ") || line.starts_with("collapsed:: ")) && !written.split('\n').any(|own| own == *line);
    let read: Vec<&str> = content.split('\n').filter(|line| !added(line)).collect();
    read.join("\n").trim_matches(PADDING) == written
}
