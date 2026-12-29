//! What the commands that write share (ADR-0046 points 6 and 7): the refusal before any write, the unknown outcome
//! after one, and the read that shows the page. Each command decides what to write; `write.rs` writes it.

use std::future::Future;

use crate::client::LogseqClient;
use crate::errors::ToolError;
use crate::memory::write::{self, Also, FreeFile, Found, MemoryPage, State, Target};

/// A call refused before any write was sent.
pub(super) fn refused(target: &Target, why: &str) -> ToolError {
    ToolError::Failed(format!("{} (page {}) is not written: {why}. Nothing was changed.", target.path(), target.page()))
}

/// The memory a command that edits one reads first, or why its page is not changed: 2 calls.
pub(super) async fn existing_memory(client: &LogseqClient, target: &Target) -> Result<MemoryPage, ToolError> {
    memory_or_why(client, target, Also::Nothing).await?.map_err(|why| refused(target, why))
}

/// The memory at the target, read now, or why its page is not one a write may change: 2 calls, 1 when no page is there.
pub(super) async fn memory_or_why(
    client: &LogseqClient,
    target: &Target,
    also: Also,
) -> Result<Result<MemoryPage, &'static str>, ToolError> {
    let found = write::read_also(client, target, also).await?;
    if found.aliased {
        return Ok(Err("the page is in an alias group, so a write by its name could reach another page"));
    }
    if found.org {
        return Ok(Err("the page is an Org page, and only Markdown pages are written"));
    }
    Ok(match found.state {
        State::Memory(page) => Ok(page),
        State::Absent(_) | State::Empty(_) => Err("there is no memory at this path; list the memories with logseq_memory_view"),
        State::NotMemory => Err("the page is not a memory (it has no agent-memory:: true property)"),
    })
}

/// Refuse the write when a file it could replace holds something else (see [`FreeFile`]). `memory` is whether the
/// page is a memory already, whose own file may hold text.
pub(super) async fn require_free_file(client: &LogseqClient, target: &Target, memory: bool) -> Result<FreeFile, ToolError> {
    write::free_file(client, target, memory).await?.ok_or_else(|| {
        refused(
            target,
            "a file of the graph already has the name LogSeq gives this page's file and holds something else (a title:: \
             line can name a file's page differently), so a write could replace it. Rename that file, or choose another \
             path",
        )
    })
}

/// Run the writes of a call. From the first one on, a failure leaves the graph in a state this call can't name: a
/// timeout, a lost connection, an error from LogSeq or a read that does not show the change. `repeat` says what
/// calling again does.
pub(super) async fn sent(target: &Target, repeat: &str, writes: impl Future<Output = Result<(), ToolError>>) -> Result<(), ToolError> {
    writes.await.map_err(|cause| {
        ToolError::Failed(format!(
            "Unknown outcome: a write for {} (page {}) was sent and could not be confirmed, so it is not reported as done. \
             Call logseq_memory_view to see what is there. {repeat}\n\nCause: {cause}",
            target.path(),
            target.page()
        ))
    })
}

/// A write answered and a read does not show it.
pub(super) fn unseen() -> ToolError {
    ToolError::Failed("LogSeq answered, but a read does not show the change (a page open in the editor can do this).".to_owned())
}

/// The page after a write: a memory, or the change is not there.
pub(super) async fn written(client: &LogseqClient, target: &Target) -> Result<MemoryPage, ToolError> {
    match write::read(client, target).await? {
        Found { state: State::Memory(page), aliased: false, org: false } => Ok(page),
        _ => Err(unseen()),
    }
}
