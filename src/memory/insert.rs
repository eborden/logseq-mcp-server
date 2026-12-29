//! `insert` (ADR-0047 point 5, ADR-0046 points 6 and 7): add blocks to a memory after a line of `view`'s text, and
//! report it done only when a read shows it. Everything that writes is in `write.rs`; this finds the place.
//!
//! The line must be the last line of a block, the block of the page's properties included, which is the earliest place.
//! When that block has children the new blocks go first among them, and otherwise after it, as its siblings: either way
//! `view` shows them right after the line.
//!
//! No insert is idempotent, so a repeat is found by reading: when the same blocks, nested the same way, already sit at
//! that place, nothing is written. LogSeq copies the numbered-list property of the block next to the place (the block
//! before it, or the first child it goes before) onto every block it inserts, which no repeat would then find, so such a
//! place is refused. They are added only to a page whose every block is in the form an edit is made in
//! (see `edit.rs`), since markup outside it can take the lines that follow into its own block.
//!
//! Calls are bounded whatever the text and the graph hold: 2 when nothing is written, 6 for an insert.

use std::fmt;

use crate::client::LogseqClient;
use crate::errors::ToolError;
use crate::memory::create::{holds_blocks, not_a_memory_path};
use crate::memory::edit::{Text, held_form, is_numbered};
use crate::memory::file_text::{Block, Reason, Refusal};
use crate::memory::lines::block_lines;
use crate::memory::outcome::{existing_memory, refused, require_free_file, sent, unseen, written};
use crate::memory::write::{self, MemoryPage, Place, Stored, Target, WriteLock};
use crate::memory::{MemoryPath, Namespace};

/// What a caller may do after an unknown outcome
const REPEAT: &str = "Repeating the call does not add the blocks twice.";

const NUMBERED: &str = "the block next to that place is an item of a numbered list (logseq.order-list-type), and LogSeq \
    would number the new blocks too, so a retry could not tell them from other blocks. Add them in LogSeq, or give an \
    insert_line whose place is not next to a numbered item";

/// Add `blocks` to the memory `path` names after line `line` of its text, counted from 1. `true` when this call changed
/// the graph, `false` when the blocks were already there.
pub async fn insert(
    client: &LogseqClient,
    writes: &WriteLock,
    namespace: &Namespace,
    path: &MemoryPath,
    line: usize,
    blocks: &[Block],
) -> Result<bool, ToolError> {
    let Some(target) = Target::of(path, namespace) else { return Err(not_a_memory_path(path).into()) };
    let _held = writes.hold().await;
    let page = existing_memory(client, &target).await?;
    let spot = spot(&page, line).map_err(|why| refused(&target, &why.to_string()))?;
    if spot.holds(blocks) {
        return Ok(false);
    }
    if is_numbered(spot.copies_from) {
        return Err(refused(&target, NUMBERED));
    }
    require_form(&target, &page)?;
    let free = require_free_file(client, &target, true).await?;
    let wanted = page.blocks().len() + count(blocks);
    sent(&target, REPEAT, async {
        write::insert_blocks(client, &free, spot.place, blocks).await?;
        let now = written(client, &target).await?;
        // the same line finds the same place, and the page has these blocks more and no others
        let shown = now.blocks().len() == wanted
            && self::spot(&now, line).is_ok_and(|now| now.place == spot.place && now.holds(blocks));
        if shown { Ok(()) } else { Err(unseen()) }
    })
    .await?;
    Ok(true)
}

/// Where the blocks of a call go.
struct Spot<'a> {
    place: Place<'a>,
    /// The blocks that already follow the place, under the same parent
    there: &'a [Stored],
    /// The text of the block whose list numbering LogSeq copies: the one inserted after, or the first child inserted
    /// before. No other neighbour's is (probed)
    copies_from: &'a str,
}

impl Spot<'_> {
    fn holds(&self, blocks: &[Block]) -> bool {
        self.there.get(..blocks.len()).is_some_and(|there| holds_blocks(there, blocks))
    }
}

/// Why a line is not a place to add blocks at.
#[derive(Debug, PartialEq, Eq)]
enum NoPlace {
    NoPropertyBlock,
    /// The line is before the last property line, which is this one
    BeforeBody(usize),
    /// The line is inside a block, which ends at this line
    MidBlock(usize),
    /// The page has this many lines
    PastEnd(usize),
}

impl fmt::Display for NoPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NoPlace::NoPropertyBlock => f.write_str(
                "the page does not start with a block of property lines that has nothing under it, so the place after the \
                 properties can't be told; fix it in LogSeq",
            ),
            NoPlace::BeforeBody(first) => {
                write!(f, "insert_line is before the end of the properties; the earliest place is after line {first}")
            }
            NoPlace::MidBlock(end) => write!(f, "insert_line is in the middle of a block, which ends at line {end}; give that line"),
            NoPlace::PastEnd(lines) => write!(f, "insert_line is past the end of the page, which has {lines} lines"),
        }
    }
}

/// The place after line `line` of the page's text.
fn spot(page: &MemoryPage, line: usize) -> Result<Spot<'_>, NoPlace> {
    let (Some(first), Some(properties)) = (page.first_block(), page.property_text()) else { return Err(NoPlace::NoPropertyBlock) };
    let mut end = block_lines(properties).count();
    if line < end {
        return Err(NoPlace::BeforeBody(end));
    }
    if line == end {
        return Ok(Spot { place: Place::After(first), there: page.body(), copies_from: properties });
    }
    find(page.body(), line, &mut end).unwrap_or(Err(NoPlace::PastEnd(end)))
}

/// The place after `line` among `siblings` and under them, `end` being the last line before them. `None` when the line
/// is after them all, with `end` then the last line of them all.
fn find<'a>(siblings: &'a [Stored], line: usize, end: &mut usize) -> Option<Result<Spot<'a>, NoPlace>> {
    for (at, stored) in siblings.iter().enumerate() {
        *end += block_lines(&stored.content).count();
        if line < *end {
            return Some(Err(NoPlace::MidBlock(*end)));
        }
        if line == *end {
            return Some(Ok(match stored.children.first() {
                None => Spot { place: Place::After(stored.block()), there: &siblings[at + 1..], copies_from: &stored.content },
                Some(child) => Spot { place: Place::Under(stored.block()), there: &stored.children, copies_from: &child.content },
            }));
        }
        if let Some(found) = find(&stored.children, line, end) {
            return Some(found);
        }
    }
    None
}

/// Refuse to add to a page with a block that is not in the form an edit is made in, naming the line it starts at.
fn require_form(target: &Target, page: &MemoryPage) -> Result<(), ToolError> {
    let mut line = 1;
    for (_, content, holds_properties) in page.blocks() {
        if let Err(reason) = held_form(Text { content, holds_properties }) {
            return Err(refused(target, &out_of_form(line, reason)));
        }
        line += block_lines(content).count();
    }
    Ok(())
}

fn out_of_form(line: usize, reason: Option<Reason>) -> String {
    let why = reason.map_or_else(|| "a line of the properties is not a key:: value line".to_owned(), |reason| {
        Refusal { line: None, reason }.to_string()
    });
    format!(
        "the block at line {line} holds what this tool can't add beside safely, so add the blocks in LogSeq. Blocks are \
         inserted only when every block of the page is what logseq_memory_create writes (text, links, tags and closed code \
         blocks), besides the macros, block references and property lines it already holds ({why})"
    )
}

/// The blocks of an outline, those nested included.
fn count(blocks: &[Block]) -> usize {
    blocks.iter().map(|block| 1 + count(block.children())).sum()
}
