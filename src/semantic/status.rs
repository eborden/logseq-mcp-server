//! What the background reconciler reports about the index it keeps, to the search path (#789): a [`StatusCell`] the reconciler
//! writes and a tool call reads. It holds counts and fixed reasons, never a page, a name or a text (ADR-0004).
//!
//! Only the process that holds the writer lease has the whole of it. Another process reads the store (`IndexReader::coverage`:
//! pages, chunks and the last-reconciled time) and learns from [`IndexStatus::state`] that it has no reconciler of its own.
//! A search reports what is known: the state, the pages indexed over the pages the last listing counted, and when the last
//! pass finished. It never claims the index is fresh (ADR-0040, Consequences).

use std::fmt;
use std::sync::{Mutex, PoisonError};

use crate::semantic::embedder::EmbedderIdentity;
use crate::semantic::store::{GraphId, IndexPath};

/// Why the index is not being kept, in words a warning can carry. No variant holds a value from the config or the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    /// `semantic.endpoint` is not plain `http` to this machine. The check ran before any request was made.
    EndpointNotLocal,
    /// The embedding endpoint did not answer, or answered something this server can't use.
    Embedder,
    /// LogSeq did not answer, or answered something this server can't use.
    LogSeq,
    /// LogSeq has no graph open, or did not say where it is, so the index can't be kept out of it.
    GraphUnknown,
    /// LogSeq has another graph open than the one the index is for (a pass found it, #828). The index is left as it was; a pass that finds the
    /// first graph open again goes on.
    OtherGraph,
    /// The embedding model's digest is not the one the index was built with: it was replaced under the same name while the server ran (#831).
    /// A pass stops on it, and the server builds the index again with the new model (#893).
    OtherModel,
    /// The graph has more pages than the index holds, so none is indexed (a pass over a cut list would delete what it did not see).
    TooManyPages,
    /// The index file can't be placed or opened (a path inside the repository or the graph, a file that isn't an index, a full disk).
    Index,
    /// The writer stopped for good: its file was deleted and the rebuild is spent, or the boot alone ([`crate::semantic::boot::run_with`], which nothing
    /// follows) lost its lease; the next boot finishes the work. A server that keeps the index and loses its lease to another process does **not** end
    /// here (#826): it waits for the lease again as a reader ([`State::OtherWriter`]).
    WriterStopped,
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Unavailable::EndpointNotLocal => "`semantic.endpoint` must be plain http on this machine (localhost, 127.0.0.1 or [::1])",
            Unavailable::Embedder => "the embedding endpoint did not answer in a way this server can use",
            Unavailable::LogSeq => "LogSeq did not answer in a way this server can use",
            Unavailable::GraphUnknown => "LogSeq reports no open graph with a directory, so the index can't be kept out of it",
            Unavailable::OtherGraph => "LogSeq has another graph open than the one the index is for, so the index is left as it is",
            Unavailable::OtherModel => "the embedding model changed since the index was built (its digest differs), so the index is built again",
            Unavailable::TooManyPages => "the graph has more pages than the semantic index holds, so it is not indexed",
            Unavailable::Index => "the semantic index file can't be opened",
            Unavailable::WriterStopped => "the index writer stopped (its lease or its file was lost)",
        })
    }
}

/// Where the reconciler is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Booting: checking the endpoint, reaching LogSeq, opening the index.
    Starting,
    /// A pass is running. The index may be partial.
    Indexing,
    /// The last pass finished, or stopped for a reason in [`IndexStatus::last_pass`]. The writer sleeps until its next pass (every [`crate::semantic::boot::Start::refresh`], 15 minutes, with the counts of the last pass kept); a server waiting for the lease ([`State::OtherWriter`]) runs a pass when it takes over.
    Idle,
    /// Another server process holds the writer lease and is keeping the index. This process reads it, and tries for the lease again every [`crate::semantic::boot::Start::lease_poll`].
    /// A writer that lost its lease to another process (it was cut off for longer than the lease's term, a machine's sleep for one) is here too (#826): its
    /// status is reset to that of a reader that never had the lease (`last_pass` and the counts of the pass it ran are gone, since another process is
    /// changing the index), and it takes the lease again, and runs a pass, when the other lets go or runs out.
    OtherWriter,
    /// The reconciler can't run, for this reason.
    Unavailable(Unavailable),
}

/// How the last pass ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassEnd {
    /// Every page was looked at. Some may have failed (see the counts); none was dropped without being counted.
    Finished,
    /// The embedder, LogSeq or the store failed past its retries: the rest was left for the next pass.
    Stopped(Unavailable),
}

/// The counts of the reconciler, as of now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexStatus {
    pub state: State,
    /// Pages the last listing counted as having something to index (a page with a file, or with blocks). `None` before the first listing.
    pub pages_total: Option<u64>,
    /// Pages the index holds. An entry kept under an old uuid because its replacement under a new one was not written (#815) is one of them; the page is also in
    /// `pages_failed`.
    pub pages_indexed: u64,
    /// Chunks the index holds.
    pub chunks: u64,
    /// Pages left alone in this pass because they failed for good (a chunk the model refuses is skipped, not the page; a page over a bound is skipped)
    /// or failed after the retries. Each is tried again on the next pass, and each is logged by page uuid.
    pub pages_failed: u64,
    /// Chunks the model refused, which the pages that hold them are searched without.
    pub chunks_skipped: u64,
    /// The content-hash sweep of the last pass (#802): pages with a file and an unchanged time that it read, and of those the pages whose
    /// content differed from what the index recorded (rewritten). Reset when a pass begins; `0` and `0` before the sweep has run.
    pub sweep_read: u64,
    pub sweep_differed: u64,
    /// Pages the sweep asked for and did not read: LogSeq did not answer in time for them alone, or gave no blocks for a page indexed with some.
    /// They are kept as they are and checked again after a full round (and are not in `pages_failed`, which is the pass's own pages).
    pub sweep_unread: u64,
    /// When a pass last finished, in milliseconds since the epoch (the store's `last_reconciled_ms`).
    pub last_reconciled_ms: Option<i64>,
    /// How the last pass ended, `None` while the first one runs.
    pub last_pass: Option<PassEnd>,
    /// The embedding model was found replaced under its name and the index for the new one can't be opened yet (#893): the server is
    /// reconnecting, or building, or another server process is. A search asks the embedder nothing while this is set.
    pub model_changed: bool,
}

impl IndexStatus {
    /// The status of a reconciler that has not begun: nothing counted, nothing run.
    pub(crate) fn starting() -> IndexStatus {
        IndexStatus { state: State::Starting, pages_total: None, pages_indexed: 0, chunks: 0, pages_failed: 0, chunks_skipped: 0, sweep_read: 0, sweep_differed: 0, sweep_unread: 0, last_reconciled_ms: None, last_pass: None, model_changed: false }
    }

    /// Indexed pages over counted pages, from 0 to 1, or `None` when no listing has been counted or it counted none.
    pub fn coverage(&self) -> Option<f64> {
        match self.pages_total {
            Some(0) | None => None,
            Some(total) => Some((self.pages_indexed as f64 / total as f64).min(1.0)),
        }
    }
}

/// Where the index is and which graph it was built for, as the reconciler decided at boot: what a search needs to open it for reading
/// without a LogSeq call of its own (#789). A path can hold a user name and a graph's id is a path, so `Debug` prints neither (ADR-0004).
#[derive(Clone, PartialEq, Eq)]
pub struct IndexSite {
    pub path: IndexPath,
    pub graph: GraphId,
}

impl fmt::Debug for IndexSite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IndexSite(<redacted>)")
    }
}

/// The shared cell. The reconciler holds one clone and the server another.
#[derive(Debug)]
pub struct StatusCell {
    inner: Mutex<IndexStatus>,
    site: Mutex<Option<IndexSite>>,
    model: Mutex<Option<EmbedderIdentity>>,
    confirmed: Mutex<Option<EmbedderIdentity>>,
}

impl StatusCell {
    pub fn new() -> StatusCell {
        StatusCell { inner: Mutex::new(IndexStatus::starting()), site: Mutex::new(None), model: Mutex::new(None), confirmed: Mutex::new(None) }
    }

    /// Where the index is, once the reconciler has placed it. `None` before that, and when it never gets that far (see [`IndexStatus::state`]).
    pub fn site(&self) -> Option<IndexSite> {
        self.site.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Say where the index is. Called by the reconciler's boot, after the path passed the keep-out check and before the file is opened.
    pub fn publish_site(&self, site: IndexSite) {
        *self.site.lock().unwrap_or_else(PoisonError::into_inner) = Some(site);
    }

    /// The model the reconciler reconnected to after a change (#893), for a search to embed its query with. `None` while it has not had to:
    /// a search then connects by itself.
    pub fn model(&self) -> Option<EmbedderIdentity> {
        self.model.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Hand a search the model the reconciler reconnected to.
    pub(crate) fn publish_model(&self, model: EmbedderIdentity) {
        self.confirm_model(model.clone());
        *self.model.lock().unwrap_or_else(PoisonError::into_inner) = Some(model);
    }

    /// The model the reconciler last found the index and the endpoint to agree on, for a search to drop an embedder of another one that it
    /// connected earlier (#893). Unlike [`StatusCell::model`] it says nothing to a search that has not connected yet.
    pub fn confirmed_model(&self) -> Option<EmbedderIdentity> {
        self.confirmed.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn confirm_model(&self, model: EmbedderIdentity) {
        *self.confirmed.lock().unwrap_or_else(PoisonError::into_inner) = Some(model);
    }

    /// The status now.
    pub fn snapshot(&self) -> IndexStatus {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// A cell in a state a test wants a search to report, with the index at `site`. Not for the server: the reconciler is the one writer of a
    /// live cell (`update`, which stays crate-private), and nothing in `src/tools` may call this (`tests/guards/semantic-read-side.test.ts`).
    #[doc(hidden)]
    pub fn staged(site: Option<IndexSite>, change: impl FnOnce(&mut IndexStatus)) -> StatusCell {
        let cell = StatusCell::new();
        cell.update(change);
        *cell.site.lock().unwrap_or_else(PoisonError::into_inner) = site;
        cell
    }

    /// Change the status. The reconciler is the one writer in the server.
    pub(crate) fn update(&self, change: impl FnOnce(&mut IndexStatus)) {
        change(&mut self.inner.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

impl Default for StatusCell {
    fn default() -> Self {
        StatusCell::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_is_indexed_over_total_and_unknown_before_a_listing() {
        let cell = StatusCell::new();
        assert_eq!(cell.snapshot().coverage(), None);
        cell.update(|s| s.pages_total = Some(0));
        assert_eq!(cell.snapshot().coverage(), None);
        cell.update(|s| {
            s.pages_total = Some(4);
            s.pages_indexed = 1;
        });
        assert_eq!(cell.snapshot().coverage(), Some(0.25));
        cell.update(|s| s.pages_indexed = 9);
        assert_eq!(cell.snapshot().coverage(), Some(1.0));
    }

    #[test]
    fn a_reason_is_fixed_text() {
        assert!(Unavailable::EndpointNotLocal.to_string().contains("`semantic.endpoint`"));
    }
}
