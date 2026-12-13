//! What the background reconciler reports about the index it keeps, to the search path (#789): a [`StatusCell`] the reconciler
//! writes and a tool call reads. It holds counts and fixed reasons, never a page, a name or a text (ADR-0004).
//!
//! Only the process that holds the writer lease has the whole of it. Another process reads the store (`IndexReader::coverage`:
//! pages, chunks and the last-reconciled time) and learns from [`IndexStatus::state`] that it has no reconciler of its own.
//! A search reports what is known: the state, the pages indexed over the pages the last listing counted, and when the last
//! pass finished. It never claims the index is fresh (ADR-0040, Consequences).

use std::fmt;
use std::sync::{Mutex, PoisonError};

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
    /// The graph has more pages than the index holds, so none is indexed (a pass over a cut list would delete what it did not see).
    TooManyPages,
    /// The index file can't be placed or opened (a path inside the repository or the graph, a file that isn't an index, a full disk).
    Index,
    /// The writer lost its lease or its file; the next boot builds the index again.
    WriterStopped,
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Unavailable::EndpointNotLocal => "`semantic.endpoint` must be plain http on this machine (localhost, 127.0.0.1 or [::1])",
            Unavailable::Embedder => "the embedding endpoint did not answer in a way this server can use",
            Unavailable::LogSeq => "LogSeq did not answer in a way this server can use",
            Unavailable::GraphUnknown => "LogSeq reports no open graph with a directory, so the index can't be kept out of it",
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
    /// The last pass finished, or stopped for a reason in [`IndexStatus::last_pass`]. Nothing runs until the next boot.
    Idle,
    /// Another server process holds the writer lease and is keeping the index. This process only reads it.
    OtherWriter,
    /// The reconciler can't run, for this reason.
    Unavailable(Unavailable),
}

/// How the last pass ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassEnd {
    /// Every page was looked at. Some may have failed (see the counts); none was dropped without being counted.
    Finished,
    /// The embedder, LogSeq or the store failed past its retries: the rest was left for the next boot.
    Stopped(Unavailable),
}

/// The counts of the reconciler, as of now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexStatus {
    pub state: State,
    /// Pages the last listing counted as having something to index (a page with a file, or with blocks). `None` before the first listing.
    pub pages_total: Option<u64>,
    /// Pages the index holds.
    pub pages_indexed: u64,
    /// Chunks the index holds.
    pub chunks: u64,
    /// Pages left alone in this pass because they failed for good (a chunk the model refuses is skipped, not the page; a page over a bound is skipped)
    /// or failed after the retries. Each is tried again on the next boot, and each is logged by page uuid.
    pub pages_failed: u64,
    /// Chunks the model refused, which the pages that hold them are searched without.
    pub chunks_skipped: u64,
    /// When a pass last finished, in milliseconds since the epoch (the store's `last_reconciled_ms`).
    pub last_reconciled_ms: Option<i64>,
    /// How the last pass ended, `None` while the first one runs.
    pub last_pass: Option<PassEnd>,
}

impl IndexStatus {
    fn starting() -> IndexStatus {
        IndexStatus { state: State::Starting, pages_total: None, pages_indexed: 0, chunks: 0, pages_failed: 0, chunks_skipped: 0, last_reconciled_ms: None, last_pass: None }
    }

    /// Indexed pages over counted pages, from 0 to 1, or `None` when no listing has been counted or it counted none.
    pub fn coverage(&self) -> Option<f64> {
        match self.pages_total {
            Some(0) | None => None,
            Some(total) => Some((self.pages_indexed as f64 / total as f64).min(1.0)),
        }
    }
}

/// The shared cell. The reconciler holds one clone and the server another.
#[derive(Debug)]
pub struct StatusCell {
    inner: Mutex<IndexStatus>,
}

impl StatusCell {
    pub fn new() -> StatusCell {
        StatusCell { inner: Mutex::new(IndexStatus::starting()) }
    }

    /// The status now.
    pub fn snapshot(&self) -> IndexStatus {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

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
