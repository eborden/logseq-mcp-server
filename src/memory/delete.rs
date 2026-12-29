//! `logseq_memory_delete` (ADR-0047 point 5): delete one memory's page, never a tree of them. It is the one command that
//! takes text away, so it asks more than the others: under the write lock it reads that no page is under the path, that
//! the page is not one of the user's favorites, and then that the page is a memory, the marker in its text included,
//! that LogSeq has saved to a file, so that its recycled copy exists. Done only when a read finds no page by the name.
//! A repeat finds no memory and writes nothing.
//!
//! What LogSeq does to the rest of the graph is in `docs/logseq-behaviour.md`, "deletePage".

use crate::client::LogseqClient;
use crate::errors::ToolError;
use crate::memory::create::not_a_memory_path;
use crate::memory::file_text::MARKER_KEY;
use crate::memory::lines::property;
use crate::memory::named::favorites;
use crate::memory::outcome::{memory_or_why, sent, unseen};
use crate::memory::write::{self, Also, MemoryPage, Target, WriteLock};
use crate::memory::{MemoryPath, Namespace};

const REPEAT: &str = "Repeating the call deletes nothing more: once the memory is gone, it fails.";

const PAGES_UNDER: &str = "there are pages under this path (memories or not, and a [[link]] alone makes one), and a \
    delete takes one page. Delete those first. A page only a link made stays after the link is gone, and no memory tool \
    deletes it: remove the link, then delete that page in LogSeq";

const NOT_SAVED: &str = "LogSeq has not saved the page to a file yet, so deleting it now would leave no copy in \
    logseq/.recycle. Call again in a few seconds; if that goes on failing, delete the page in LogSeq";

const FAVORITE: &str = "the page is one of the graph's favorites, and deleting it would also take it out of that list. \
    Remove it from the favorites in LogSeq first";

const UNMARKED_TEXT: &str = "the page's first block does not hold the agent-memory:: true line, though LogSeq still \
    lists the page as a memory, so it may have been released. Add the line, or delete the page in LogSeq";

/// Delete the memory at `path`.
pub async fn delete(client: &LogseqClient, writes: &WriteLock, namespace: &Namespace, path: &MemoryPath) -> Result<(), ToolError> {
    let Some(target) = Target::of(path, namespace) else { return Err(not_a_memory_path(path).into()) };
    let _held = writes.hold().await;
    let Some(childless) = write::childless(client, &target).await? else { return Err(kept(&target, PAGES_UNDER)) };
    if favorites(client).await?.iter().any(|favorite| favorite.as_str() == target.page()) {
        return Err(kept(&target, FAVORITE));
    }
    // last before the write: what proves the page is a memory
    let page = memory_or_why(client, &target, Also::File).await?.map_err(|why| kept(&target, why))?;
    if !says_it_is_a_memory(&page) {
        return Err(kept(&target, UNMARKED_TEXT));
    }
    if !page.saved() {
        return Err(kept(&target, NOT_SAVED));
    }
    sent(&target, REPEAT, async {
        write::delete_page(client, page, childless).await?;
        if write::gone(client, &target).await? { Ok(()) } else { Err(unseen()) }
    })
    .await
}

/// A call refused before the delete was sent.
fn kept(target: &Target, why: &str) -> ToolError {
    ToolError::Failed(format!("{} (page {}) is not deleted: {why}. Nothing was changed.", target.path(), target.page()))
}

/// Whether the page's block of property lines holds the marker. LogSeq's page property can outlast the line, after
/// another client removes the property through the HTTP API, and a page a person released is not deleted.
fn says_it_is_a_memory(page: &MemoryPage) -> bool {
    page.property_text().is_some_and(|text| property(text, MARKER_KEY) == Some("true"))
}
