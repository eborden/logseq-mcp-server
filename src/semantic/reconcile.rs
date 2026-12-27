//! The reconciler (#788): one pass that brings the index in step with the graph, and is safe to stop at any step. A pass runs on boot, and
//! then every [`crate::semantic::boot::Start::refresh`] (15 minutes) on the same writer, which keeps its lease across the sleep (#828, see
//! [`crate::semantic::boot`]): [`Reconciler::refresh`] is that later pass and [`Reconciler::rest`] the sleep. Each does what the first did.
//!
//! **What a pass does**, in a bounded number of LogSeq calls (ADR-0011):
//! 1. Lists every page with the signal #783 found: the last-modified time of the page's file (one call), and the pages that have
//!    blocks and no file (one call for their ids, and one per 200 of them for the pages), told by the hash of their content.
//!    `:block/updated-at` is not a change signal and is never read. The HTTP API has no change feed.
//!    **With the memory tools on** (ADR-0047 point 8) the listing pulls each page's properties too, at no call of its own, and the memory
//!    pages ([`is_memory_page`]) are set apart: they are not counted, read or embedded, and what the index holds of them (built before
//!    the tools were turned on, or a page adopted since) is removed first, before any page is embedded. A periodic pass asks the embedder
//!    for the model's digest before it gets here, so while that can't be answered the rows stay; `query` leaves them out either way. A page that stops
//!    being one, or a server with the tools off again, finds it as a page the index does not hold, and embeds it.
//! 2. Reads what the index holds ([`IndexWriter::indexed_pages`]) and compares. A page is unchanged when the signal it
//!    was indexed under is the one it has now. The signal includes a token of the page's name, so a rename is a change.
//!    **A page that came back under a new uuid** (#801): LogSeq gives a page a new `:block/uuid` when an edit elsewhere touches it, with the same name and file.
//!    The index stores each page's lowercase name beside its uuid. A listed uuid the index does not hold, whose name is the name of exactly one page of the
//!    index that the listing no longer has under its uuid (and of no other page of the listing), is that page. If its signal is the recorded one, the page's row and
//!    chunks are moved to the new uuid ([`IndexWriter::rekey_pages`]: one transaction, no blocks read, nothing embedded), after the same graph check as any write.
//!    If the signal differs it is written as a changed page, and its old entry is removed as it is written (and kept, not removed at the end of the pass, when the write does not land: #815). A name shared by two pages is not told apart: both go the
//!    normal way. The name is graph data and is never logged.
//! 3. Fetches the blocks of the changed and new pages in batches of [`Settings::page_batch`], one `ground`-batched query each (Pattern 4),
//!    with a pause between batches. A no-change pass makes no such call, and embeds nothing.
//! 4. Chunks each page, drops the chunks whose `(block uuid, hash of the chunk's text)` the index already holds (their vectors
//!    are reused), embeds the rest in one pooled request set per batch, and replaces the page in one transaction.
//! 5. Removes the pages the graph no longer has, and records when the pass finished.
//! 6. **The sweep** (#802). The file's time is the one signal for a page that has a file, and it does not see an edit it does not move (a page
//!    whose blocks changed in LogSeq's database under the same time, a time that did not move; `docs/logseq-behaviour.md`, "Detecting changed
//!    pages"). So after the pass's own work, the pages that have a file and an unchanged time are read in a small share:
//!    the [`Settings::sweep_pages`] pages least recently written or checked, in **one** `blocks` query and one graph check. Their blocks are
//!    hashed with the hash the index recorded ([`outline::content_hash`]). A page that matches is marked checked
//!    ([`IndexWriter::touch_pages`]) and nothing is embedded; a page that differs is rewritten as a changed page is (its chunks that
//!    are the same are reused). Every pass reads the next pages in the order of when they were last checked, so a graph of `N` such pages
//!    is covered in `ceil(N / sweep_pages)` passes, however the passes fall. The sweep runs **last**, after the pass's own work was written and
//!    recorded as finished, and has no budget of its own: its query is halved and counted against the same [`Settings::split_budget`]. A page
//!    that times out alone is counted in [`PassReport::sweep_unread`] (and not in `pages_failed`, which is the pass's own pages) and marked
//!    checked, so one page too large to read does not cost the halving on every pass; the cost is that it is read again after a full round.
//!    Any other failure of LogSeq or the embedder in the sweep stops the pass, as anywhere (BR-0003). A page that was indexed with blocks and comes
//!    back with none under the same file time is treated as not read as well: it is kept as it is, never rewritten with no chunks on one empty
//!    answer (BR-0011). **A pass that the sweep stops is recorded as stopped** ([`PassEnd::Stopped`]) though its own work finished, so a search
//!    says the index is partial until a pass runs clean: a sweep that keeps failing is worth showing, and the safe side is the one chosen.
//!
//! **The graph is checked before anything is written from it.** The listing's page ids are used for the whole pass, so a batch asks
//! LogSeq which graph is open (`getCurrentGraph`) after it fetched the blocks and before it embeds or writes anything, and the removals
//! ask once more. A graph switched mid-pass stops the pass with nothing of the other graph in the index. What this does not see: a
//! LogSeq re-index of the same graph, which renumbers the ids under the pass (the next pass finds the pages again by uuid and signal).
//!
//! **A periodic pass also checks the model** (#831): [`Reconciler::refresh`] asks the embedder for the model's digest, once, after the graph
//! check and before it lists anything. A digest other than the manifest's stops the pass with [`Stop::ModelChanged`]: the model was replaced
//! under the same name, and its vectors can't be mixed with the ones the index holds. The status is marked
//! ([`crate::semantic::status::IndexStatus::model_changed`]) and [`crate::semantic::boot`] builds the index again with a new writer (#893).
//! [`Reconciler::pass`] asks nothing: whoever opens the writer has just connected or checked the model, and one replaced while a pass runs is
//! found by the next one.
//!
//! **Every step can fail after the one before it succeeded**, and a second server may be doing the same. So:
//! - A page is written whole or not at all ([`IndexWriter::replace_page`]), and the same record twice leaves the same state, so a
//!   pass that is killed anywhere and run again ends where an uninterrupted one would, with no chunk twice.
//! - The writer holds a lease of 30 seconds. Every call that waits on LogSeq, the embedder or a pause is guarded by a
//!   heartbeat, so a slow model does not let the lease run out under a writer that is only waiting. Two reconcilers on one index: the
//!   second does not get the lease and does not write ([`StoreError::LeaseHeld`], see [`crate::semantic::boot`]).
//! - [`StoreError::Timeout`] from a `_within` write means the page **may have been written**: it is whole either way, and the write is
//!   repeated, never read as "nothing was written".
//! - A transient or rate-limited embedder failure is retried with backoff, up to [`Settings::embed_attempts`] on top of the embedder's own. Past that the batch's pages are
//!   left for the next pass (counted, not hidden), and after [`Settings::max_consecutive_failures`] such failures in a row the pass stops,
//!   since a dead endpoint would otherwise cost the whole retry budget for every batch.
//! - A blocks query that LogSeq does not answer in time (after its attempts) is asked again in halves, down to one page, so one page too
//!   large to read in time costs that page and not the pass: it is counted in [`PassReport::pages_failed`], logged by uuid and left for the next
//!   pass. Only a timeout is halved; any other failure of LogSeq stops the pass (BR-0003). The halving is bounded: [`Settings::split_budget`]
//!   timed-out queries are handled per pass, and the next one stops the pass as a timeout does.
//! - A text the model refuses for good (longer than its context: `truncate` is sent as `false` and the answer is an error, never a cut
//!   text) is found by splitting the batch in halves, so one bad chunk costs that chunk and not its page or its batch. A page with a
//!   skipped chunk is stored with a signal and hash that never match, so the next pass looks at it again, and the count is in
//!   [`PassReport`] and the status. A page that fails on its own (over a bound, a bad link) is logged by uuid, counted and skipped.
//!
//! The pass never writes to stdout and logs nothing but fixed text, counts and page uuids, never a page name, a block or a path (ADR-0004).
//! A `null` answer from LogSeq is not an empty graph (BR-0011): it stops the pass, and so does any infrastructure error (BR-0003).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::client::{LogseqClient, LogseqError};
use crate::edn::{BlockUuid, PageId, Query};
use crate::memory::Namespace;
use crate::memory_scope::is_memory_page;
use crate::semantic::chunker::{self, chunk_page};
use crate::semantic::embedder::{EmbedError, Embedder};
use crate::semantic::hash::{Hasher, hash_text, name_token};
use crate::semantic::outline;
use crate::semantic::queries;
use crate::semantic::status::{PassEnd, State, StatusCell, Unavailable};
use crate::semantic::store::{
    Chunk, ContentHash, DEFAULT_CALL_TIMEOUT, DEFAULT_LEASE_TTL, IndexWriter, MAX_CHUNKS_PER_PAGE, MAX_INDEXED_PAGES, MAX_REKEYED_PAGES, MAX_SIGNAL_CHARS, MAX_TOUCHED_PAGES, PageEntry, PageLabel, PageRecord, PageSignal, PageUuid,
    StoreError,
};
use crate::semantic::wire::{self, BlockRow, FileTime, ListedPage};
use crate::wire::ResponseError;

/// The pages asked for by id in one call, for the pages that have blocks and no file.
const IDS_PER_CALL: usize = 200;

/// The bounds of a pass. [`Settings::default`] is what the server runs with; a test shortens the waits.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    /// Pages whose blocks one query fetches, and whose chunks are embedded together. A fixed bound on the load put on LogSeq.
    pub page_batch: usize,
    /// The wait between two batches, so a first index does not hold LogSeq's API busy.
    pub batch_pause: Duration,
    /// How long one store call may take.
    pub call_timeout: Duration,
    /// Attempts at one LogSeq call or one store write that failed in a way that may pass, the first included.
    pub attempts: u32,
    /// Attempts at one embedding request, the first included. Fewer than `attempts`: [`crate::semantic::http_embedder::HttpEmbedder`] already
    /// retries a request four times with its own backoff, so each attempt here is a whole run of those.
    pub embed_attempts: u32,
    /// The wait before the second attempt; it doubles on each later one, up to `max_backoff`.
    pub backoff: Duration,
    pub max_backoff: Duration,
    /// The longest `Retry-After` of the embedder that is waited out. A longer ask ends the attempts.
    pub max_retry_after: Duration,
    /// Batches in a row that the embedder failed (past the attempts) before the pass stops.
    pub max_consecutive_failures: u32,
    /// How often the lease is renewed while the pass waits.
    pub heartbeat: Duration,
    /// The embedding requests spent on finding the chunk a model refuses in one page.
    pub isolate_budget: usize,
    /// The timed-out blocks queries one pass handles, each by asking for its pages in halves or, for a single page, by giving it up. The next
    /// one stops the pass as a timeout always did: LogSeq that keeps timing out is down or busy, not holding one large page.
    pub split_budget: u32,
    /// The pages the sweep reads in one pass (#802): pages that have a file and an unchanged time, in **one** `blocks` query, to compare their
    /// content hash with the recorded one. At most `page_batch` (the sweep is one batch), and `0` turns it off.
    pub sweep_pages: usize,
    /// The pages one pass lists, at most. A graph with more is an error: a pass over a cut list would delete what it did not see.
    pub max_pages: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            page_batch: 20,
            batch_pause: Duration::from_millis(250),
            call_timeout: DEFAULT_CALL_TIMEOUT,
            attempts: 3,
            embed_attempts: 2,
            backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(8),
            max_retry_after: Duration::from_secs(30),
            max_consecutive_failures: 3,
            heartbeat: DEFAULT_LEASE_TTL / 3,
            isolate_budget: 64,
            split_budget: 64,
            sweep_pages: 20,
            max_pages: MAX_INDEXED_PAGES,
        }
    }
}

impl Settings {
    /// The same with no waits, for tests.
    pub fn without_waits(self) -> Settings {
        Settings { batch_pause: Duration::ZERO, backoff: Duration::ZERO, max_backoff: Duration::ZERO, ..self }
    }
}

/// What a LogSeq call failed with, in fixed words (the client's own messages carry the API URL).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogseqFailure {
    NotRunning,
    Timeout,
    Auth,
    Http(u16),
    Api,
    InvalidBody,
    TooDeep,
}

impl LogseqFailure {
    pub fn of(error: &LogseqError) -> LogseqFailure {
        match error {
            LogseqError::NotRunning { .. } => LogseqFailure::NotRunning,
            LogseqError::Timeout { .. } => LogseqFailure::Timeout,
            LogseqError::Auth { .. } => LogseqFailure::Auth,
            LogseqError::Http { status, .. } => LogseqFailure::Http(*status),
            LogseqError::Api { .. } => LogseqFailure::Api,
            LogseqError::InvalidBody { .. } => LogseqFailure::InvalidBody,
            LogseqError::TooDeep { .. } => LogseqFailure::TooDeep,
        }
    }

    /// Might work if asked again soon.
    pub fn may_pass(self) -> bool {
        matches!(self, LogseqFailure::NotRunning | LogseqFailure::Timeout | LogseqFailure::Http(500..=599))
    }
}

impl std::fmt::Display for LogseqFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogseqFailure::NotRunning => f.write_str("LogSeq is not reachable"),
            LogseqFailure::Timeout => f.write_str("LogSeq did not answer in time"),
            LogseqFailure::Auth => f.write_str("LogSeq rejected the auth token"),
            LogseqFailure::Http(status) => write!(f, "LogSeq answered with HTTP {status}"),
            LogseqFailure::Api => f.write_str("LogSeq answered with an error"),
            LogseqFailure::InvalidBody => f.write_str("LogSeq answered with a body that is not JSON"),
            LogseqFailure::TooDeep => f.write_str("LogSeq answered with JSON nested deeper than this server reads"),
        }
    }
}

/// Why a pass stopped before it finished. What was written stays written: the pass is safe to repeat.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    Logseq(LogseqFailure),
    /// LogSeq answered in a shape this server doesn't read.
    Response(ResponseError),
    /// LogSeq answered `null` where a list was asked for. `null` is not an empty graph (BR-0011).
    NoAnswer(&'static str),
    /// The graph has more pages than a pass lists, or a listing has more than it may.
    TooMany(&'static str),
    /// LogSeq listed no pages while the index holds some. The index is left alone: `[]` is what LogSeq answers while it loads or re-indexes.
    EmptyListing,
    Store(StoreError),
    /// The embedder failed past the retries, [`Settings::max_consecutive_failures`] batches in a row.
    Embedder(EmbedError),
    /// LogSeq has another graph open than the one the index is for: found before a pass lists anything, or in the middle of one.
    GraphChanged,
    /// The model's digest is not the one the index was built with (#831): found before a periodic pass lists anything. The boot builds the
    /// index again (#893).
    ModelChanged,
}

impl Stop {
    /// The reason the status carries.
    pub fn unavailable(&self) -> Unavailable {
        match self {
            Stop::Logseq(_) | Stop::Response(_) | Stop::NoAnswer(_) | Stop::EmptyListing => Unavailable::LogSeq,
            Stop::TooMany(_) => Unavailable::TooManyPages,
            Stop::Store(StoreError::LeaseLost | StoreError::FileGone | StoreError::LeaseHeld) => Unavailable::WriterStopped,
            Stop::Store(_) => Unavailable::Index,
            Stop::Embedder(_) => Unavailable::Embedder,
            Stop::GraphChanged => Unavailable::OtherGraph,
            Stop::ModelChanged => Unavailable::OtherModel,
        }
    }
}

impl std::fmt::Display for Stop {
    /// Fixed text and kinds, never a value from the graph or the config.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Logseq(failure) => write!(f, "{failure}"),
            Stop::Response(error) => write!(f, "LogSeq answered {} in a shape this server can't read ({}: {})", error.method, error.path, error.problem),
            Stop::NoAnswer(what) => write!(f, "LogSeq gave no answer to the query for {what} (no graph open, or a re-index in progress)"),
            Stop::TooMany(what) => write!(f, "{what}"),
            Stop::EmptyListing => f.write_str("LogSeq listed no pages while the index holds some, so the index was left alone (a graph that is loading or re-indexing answers an empty list); delete the index file to empty it"),
            Stop::Store(error) => write!(f, "{error}"),
            Stop::Embedder(error) => write!(f, "{error}"),
            Stop::GraphChanged => f.write_str("LogSeq has another graph open than the one the index is for, so nothing of it was written"),
            Stop::ModelChanged => f.write_str("the embedding model changed (its digest is not the one the index was built with), so nothing was written and the index is built again"),
        }
    }
}

impl std::error::Error for Stop {}

impl From<StoreError> for Stop {
    fn from(error: StoreError) -> Stop {
        Stop::Store(error)
    }
}

/// What one pass did, in counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PassReport {
    /// Pages the listing counted: those with a file, and those with blocks and no file.
    pub pages_listed: u64,
    /// Pages whose signal (or, with no file, whose content) is the one the index was built from. Includes `pages_rekeyed`.
    pub pages_unchanged: u64,
    /// Pages that came back under a new uuid with the same name and the same signal (#801): their rows and chunks were moved to the new uuid, with no
    /// blocks read, nothing embedded and nothing rewritten. Counted in `pages_unchanged` as well.
    pub pages_rekeyed: u64,
    /// Pages written: new ones and changed ones.
    pub pages_written: u64,
    /// Pages the graph no longer has, removed from the index.
    pub pages_removed: u64,
    /// Pages left alone for the next pass: a failure that did not pass, or a page over a bound.
    pub pages_failed: u64,
    /// Chunks embedded, and chunks whose vector the index already held.
    pub chunks_embedded: u64,
    pub chunks_reused: u64,
    /// Chunks the model refuses, which their pages are searched without.
    pub chunks_skipped: u64,
    /// The calls to LogSeq this pass made (a periodic pass's own question about the open graph included), and the embedding requests it made (as the
    /// pass asked: the embedder may split one). Counted from the start of each pass, not over the writer's life.
    pub logseq_calls: u64,
    pub embed_requests: u64,
    /// The sweep (#802): pages whose blocks it read, and of those the pages whose content differed from what the index recorded (they were
    /// rewritten, unless they are in `pages_failed`). `sweep_unread` is the pages it asked for and LogSeq did not answer for in time, even alone.
    pub sweep_read: u64,
    pub sweep_differed: u64,
    pub sweep_unread: u64,
}

/// A page the pass has to look at.
struct Pending {
    page: ListedPage,
    /// What the page's file said, `None` for a page told by its content.
    signal: Option<String>,
    /// The uuid the index holds this page under when it is a page it holds that came back under another uuid, and its signal differs (so it is written as
    /// a changed page): once the new entry is written, the old one goes (#801).
    supersedes: Option<PageUuid>,
}

/// What a listing found.
struct Listed {
    /// The pages to index.
    pages: Vec<Pending>,
    /// The memory pages, which are not indexed. None with the memory tools off.
    memories: Vec<Pending>,
}

/// A page whose blocks were fetched: its chunks, with the key each is stored under.
struct Work {
    page: ListedPage,
    signal: Option<String>,
    supersedes: Option<PageUuid>,
    hash: ContentHash,
    chunks: Vec<(BlockUuid, ContentHash, String)>,
}

type Key = (BlockUuid, ContentHash);

/// What a pass makes of the pages that came back under another uuid (#801).
struct Renames {
    /// `(old, new)`: the index holds the page under `old` with the signal the listing gives it under `new`. A move writes nothing else.
    moves: Vec<(PageUuid, PageUuid)>,
    /// `new` to `old`: the same page, but its signal differs (or it is told by its content), so it is written as a changed page and `old` goes after it.
    superseded: HashMap<PageUuid, PageUuid>,
}

/// Which listed pages with a uuid the index does not hold are a page the index holds under a uuid the listing no longer has (`stale`): LogSeq gave an
/// existing page a new `:block/uuid` (`docs/logseq-behaviour.md`). They are the same page when they have the same name **and nobody else has it**:
/// exactly one page of the index and exactly one of the listing carry the name, and the one of the index is not listed under its own uuid. Two of
/// either is a name this cannot tell apart, and neither is moved: both are written and removed as before. A page is moved only when its signal is the
/// recorded one (it has a file, its time is the one it was indexed under, and so is the name's token), which is what says nothing of it changed.
fn renames(listing: &[Pending], stored: &HashMap<PageUuid, PageEntry>, stale: &[PageUuid]) -> Renames {
    let mut renames = Renames { moves: Vec::new(), superseded: HashMap::new() };
    if stale.is_empty() {
        return renames;
    }
    let mut stored_by_name: HashMap<&str, Vec<&PageEntry>> = HashMap::new();
    for entry in stored.values() {
        stored_by_name.entry(entry.label.as_str()).or_default().push(entry);
    }
    let labels: Vec<Option<PageLabel>> = listing.iter().map(|pending| PageLabel::new(&pending.page.name).ok()).collect();
    let mut listed_by_name: HashMap<&str, usize> = HashMap::new();
    for label in labels.iter().flatten() {
        *listed_by_name.entry(label.as_str()).or_default() += 1;
    }
    let stale: HashSet<&PageUuid> = stale.iter().collect();
    for (pending, label) in listing.iter().zip(&labels) {
        let Some(label) = label else { continue };
        if stored.contains_key(&pending.page.uuid) || listed_by_name.get(label.as_str()) != Some(&1) {
            continue;
        }
        let [entry] = stored_by_name.get(label.as_str()).map(Vec::as_slice).unwrap_or_default() else { continue };
        if !stale.contains(&entry.page) {
            continue;
        }
        match &pending.signal {
            Some(signal) if entry.signal.as_str() == signal => renames.moves.push((entry.page.clone(), pending.page.uuid.clone())),
            _ => {
                renames.superseded.insert(pending.page.uuid.clone(), entry.page.clone());
            }
        }
    }
    renames.moves.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    renames
}

/// What the index records of a page that is missing a chunk: a hash no page content has, so the page is looked at again.
fn incomplete(hash: &ContentHash) -> ContentHash {
    Hasher::new().part(hash.as_str().as_bytes()).part(b"incomplete").finish()
}

/// The reconciler. It holds the writer, so it holds the lease; dropping it gives the lease up.
pub struct Reconciler<E: Embedder> {
    writer: IndexWriter,
    embedder: Arc<E>,
    client: Arc<LogseqClient>,
    settings: Settings,
    status: Arc<StatusCell>,
    logseq_calls: AtomicU64,
    embed_requests: AtomicU64,
    /// The timed-out blocks queries handled in this pass, against [`Settings::split_budget`].
    timeouts_handled: AtomicU32,
    /// The memory namespace, when the memory tools are on: its memory pages are not indexed (ADR-0047 point 8).
    memory: Option<Namespace>,
}

impl<E: Embedder + Send + Sync> Reconciler<E> {
    pub fn new(writer: IndexWriter, embedder: Arc<E>, client: Arc<LogseqClient>, settings: Settings, status: Arc<StatusCell>) -> Reconciler<E> {
        Reconciler { writer, embedder, client, settings, status, logseq_calls: AtomicU64::new(0), embed_requests: AtomicU64::new(0), timeouts_handled: AtomicU32::new(0), memory: None }
    }

    /// The same reconciler leaving the memory pages of `namespace` out of the index, or none with `None` (the memory tools off).
    pub fn leaving_out_memory(mut self, namespace: Option<Namespace>) -> Reconciler<E> {
        self.memory = namespace;
        self
    }

    pub fn writer(&self) -> &IndexWriter {
        &self.writer
    }

    /// One pass. Records its end in the status, and in the index (the last-reconciled time) when it finished.
    pub async fn pass(&self) -> Result<PassReport, Stop> {
        self.begin_counts();
        self.counted_pass().await
    }

    /// A pass that follows an earlier one on the same writer (#828): the question the boot asks before its pass (is the graph LogSeq has open
    /// the one the index is for?), then whether the model is still the one the index was built with (#831, one request to the embedder, no
    /// text in it), then the pass. A graph switched or a model replaced since the last pass stops it here, before anything is listed or
    /// written. Whatever stops it is recorded in the status as a pass that stopped, and the index is as it was. The report counts this pass's
    /// own calls, the question included.
    pub async fn refresh(&self) -> Result<PassReport, Stop> {
        self.begin_counts();
        self.status.update(|s| s.state = State::Indexing);
        if let Err(stop) = self.ready_to_refresh().await {
            let result = Err(stop);
            self.record_end(&result);
            return result;
        }
        self.counted_pass().await
    }

    /// A reconciler runs a pass every interval, so what [`PassReport::logseq_calls`] and [`PassReport::embed_requests`] count starts again with each.
    fn begin_counts(&self) {
        self.logseq_calls.store(0, Ordering::SeqCst);
        self.embed_requests.store(0, Ordering::SeqCst);
    }

    async fn counted_pass(&self) -> Result<PassReport, Stop> {
        self.status.update(|s| s.state = State::Indexing);
        let result = self.run().await;
        self.record_end(&result);
        result
    }

    /// Wait `wait` between two passes **with the lease kept**: the heartbeat renews it as it does while a pass waits on LogSeq, so no other
    /// server takes the index over in the meantime. A writer that has lost its lease or its file stops waiting with that as the reason, and
    /// the status says the last pass stopped ([`Unavailable::WriterStopped`]). A zero `wait` only gives the other tasks a turn.
    pub async fn rest(&self, wait: Duration) -> Result<(), Stop> {
        let result = self.pause(wait).await;
        if let Err(stop) = &result {
            self.record_end::<()>(&Err(stop.clone()));
        }
        tokio::task::yield_now().await;
        result
    }

    fn record_end<T>(&self, result: &Result<T, Stop>) {
        match result {
            Ok(_) => self.status.update(|s| {
                s.state = State::Idle;
                s.last_pass = Some(PassEnd::Finished);
            }),
            Err(stop) => {
                let reason = stop.unavailable();
                self.status.update(|s| {
                    s.state = State::Idle;
                    s.last_pass = Some(PassEnd::Stopped(reason));
                    // In the same change, so no search sees the stop without it (#893).
                    s.model_changed |= reason == Unavailable::OtherModel;
                });
            }
        }
    }

    async fn run(&self) -> Result<PassReport, Stop> {
        let mut report = PassReport::default();
        self.timeouts_handled.store(0, Ordering::SeqCst);
        let before = self.writer.coverage_within(self.settings.call_timeout).await?;
        self.status.update(|s| {
            s.pages_indexed = before.pages;
            s.chunks = before.chunks;
            s.last_reconciled_ms = before.last_reconciled_ms;
            s.pages_failed = 0;
            s.chunks_skipped = 0;
            s.sweep_read = 0;
            s.sweep_differed = 0;
            s.sweep_unread = 0;
        });

        let Listed { pages: mut listing, memories } = self.list().await?;
        report.pages_listed = listing.len() as u64;
        self.status.update(|s| s.pages_total = Some(listing.len() as u64));
        let mut stored: HashMap<PageUuid, PageEntry> = self.stored_pages().await?;
        if listing.is_empty() && memories.is_empty() && !stored.is_empty() {
            return Err(Stop::EmptyListing);
        }
        // Before any page is embedded, so an index that holds memory pages loses them though embedding then fails.
        self.remove_memory_pages(&memories, &listing, &mut stored, &mut report).await?;

        let listed: HashSet<&PageUuid> = listing.iter().map(|pending| &pending.page.uuid).collect();
        let mut stale: Vec<PageUuid> = {
            let mut stale: Vec<PageUuid> = stored.keys().filter(|uuid| !listed.contains(uuid)).cloned().collect();
            stale.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            stale
        };
        // A page that came back under a new uuid (#801). It is a write, so it comes after the graph is known to be the index's.
        let Renames { moves, mut superseded } = renames(&listing, &stored, &stale);
        if !moves.is_empty() {
            self.same_graph().await?;
            for ((old, new), moved) in moves.iter().zip(self.rekey(moves.clone()).await?) {
                if !moved {
                    // The store did not move it (another writer or a repeated call left it as it was): it is a page to write, and the old entry goes with the write
                    // when it lands and is kept when it does not (#815), as for a page whose signal differs.
                    superseded.insert(new.clone(), old.clone());
                    continue;
                }
                if let Some(mut entry) = stored.remove(old) {
                    entry.page = new.clone();
                    stored.insert(new.clone(), entry);
                }
                stale.retain(|uuid| uuid != old);
                report.pages_rekeyed += 1;
            }
            if report.pages_rekeyed > 0 {
                eprintln!("semantic index: {} page(s) came back under a new uuid and were moved to it, with nothing read or embedded", report.pages_rekeyed);
            }
        }
        for item in &mut listing {
            item.supersedes = superseded.get(&item.page.uuid).cloned();
        }
        // An old entry that a page under a new uuid replaces is not a removal of this pass's end: it goes with the write of its replacement (`write`), and when
        // that does not land (the page failed, the embedder was down for it, LogSeq could not read it) it is kept, so the page is not absent from the index until
        // the next pass and its unchanged chunks are not embedded again (#815).
        {
            let replaced: HashSet<&PageUuid> = superseded.values().collect();
            stale.retain(|uuid| !replaced.contains(uuid));
        }
        let mut pending: Vec<Pending> = Vec::new();
        // The pages the file's time says nothing new about: the sweep's to read, a few of them.
        let mut told_by_file: Vec<Pending> = Vec::new();
        for item in listing {
            // A page told by its file is unchanged when it was indexed under the same signal. A page told by its content has to be read to be told.
            let unchanged = matches!((&item.signal, stored.get(&item.page.uuid)), (Some(signal), Some(entry)) if entry.signal.as_str() == signal);
            if unchanged {
                report.pages_unchanged += 1;
                told_by_file.push(item);
            } else {
                pending.push(item);
            }
        }

        let mut consecutive = 0;
        let batches: Vec<&[Pending]> = pending.chunks(self.settings.page_batch.max(1)).collect();
        let ran_batches = !batches.is_empty();
        for (n, batch) in batches.iter().enumerate() {
            if n > 0 {
                self.pause(self.settings.batch_pause).await?;
                tokio::task::yield_now().await;
            }
            let embedder_down = self.batch(batch, &stored, &mut report, &mut consecutive).await?;
            let coverage = self.writer.coverage_within(self.settings.call_timeout).await?;
            self.status.update(|s| {
                s.pages_indexed = coverage.pages;
                s.chunks = coverage.chunks;
                s.pages_failed = report.pages_failed;
                s.chunks_skipped = report.chunks_skipped;
            });
            if let Some(error) = embedder_down {
                return Err(Stop::Embedder(error));
            }
        }

        // Every batch checked the graph before it wrote. The removals are the other step that acts on the listing's say-so.
        if !stale.is_empty() {
            self.same_graph().await?;
        }
        for page in stale {
            if self.remove(page).await? {
                report.pages_removed += 1;
            }
        }
        self.guard(self.writer.mark_reconciled_within(self.settings.call_timeout)).await??;
        let coverage = self.writer.coverage_within(self.settings.call_timeout).await?;
        self.status.update(|s| {
            s.pages_indexed = coverage.pages;
            s.chunks = coverage.chunks;
            s.last_reconciled_ms = coverage.last_reconciled_ms;
            s.pages_failed = report.pages_failed;
            s.chunks_skipped = report.chunks_skipped;
        });
        // The pass's own work is written and recorded. The sweep is read after it, so a failure in it leaves that work as it is.
        if self.sweep(told_by_file, &stored, &mut report, &mut consecutive, ran_batches).await? {
            let coverage = self.writer.coverage_within(self.settings.call_timeout).await?;
            self.status.update(|s| {
                s.pages_indexed = coverage.pages;
                s.chunks = coverage.chunks;
                s.pages_failed = report.pages_failed;
                s.chunks_skipped = report.chunks_skipped;
            });
        }
        report.logseq_calls = self.logseq_calls.load(Ordering::SeqCst);
        report.embed_requests = self.embed_requests.load(Ordering::SeqCst);
        Ok(report)
    }

    // ---- the listing ----

    /// Every page with something to index, with the signal its file gives, in the order of the page ids. With the memory tools on
    /// the memory pages are set apart, at no call of their own: the listing pulls the properties that tell them.
    async fn list(&self) -> Result<Listed, Stop> {
        let properties = self.memory.is_some();
        let answer = self.ask(queries::pages_with_files(properties)).await?;
        let rows = wire::pages_with_times(&answer).map_err(Stop::Response)?.ok_or(Stop::NoAnswer("the pages with files"))?;
        self.check_cap(rows.len())?;
        let answer = self.ask(queries::pages_with_blocks()).await?;
        let with_blocks = wire::page_ids(&answer).map_err(Stop::Response)?.ok_or(Stop::NoAnswer("the pages with blocks"))?;
        self.check_cap(with_blocks.len())?;

        let mut seen: HashSet<PageUuid> = HashSet::new();
        let mut listed: Vec<Pending> = Vec::new();
        let mut with_file: HashSet<PageId> = HashSet::new();
        for (page, time) in rows {
            with_file.insert(page.id);
            if !seen.insert(page.uuid.clone()) {
                continue;
            }
            // A time that is not text, or is more than a signal may be, is no signal: the page is told by its content.
            let signal = match time {
                FileTime::Text(time) => {
                    let signal = format!("{}@{time}", name_token(&page.name));
                    (signal.chars().count() <= MAX_SIGNAL_CHARS && PageSignal::parse(&signal).is_ok()).then_some(signal)
                }
                FileTime::Other => None,
            };
            listed.push(Pending { page, signal, supersedes: None });
        }
        // The pages that have blocks and no file: their blocks are all that says what they hold.
        let mut missing: Vec<PageId> = with_blocks.into_iter().filter(|id| !with_file.contains(id)).collect();
        missing.sort();
        missing.dedup();
        for ids in missing.chunks(IDS_PER_CALL) {
            let answer = self.ask(queries::pages_by_id(ids, properties)).await?;
            for page in wire::pages(&answer).map_err(Stop::Response)?.ok_or(Stop::NoAnswer("the pages with blocks and no file"))? {
                if seen.insert(page.uuid.clone()) {
                    listed.push(Pending { page, signal: None, supersedes: None });
                }
            }
        }
        self.check_cap(listed.len())?;
        listed.sort_by_key(|pending| pending.page.id);
        let is_memory = |pending: &Pending| self.memory.as_ref().is_some_and(|namespace| is_memory_page(namespace, &pending.page.name, pending.page.properties.as_ref()));
        let (memories, pages) = listed.into_iter().partition(is_memory);
        Ok(Listed { pages, memories })
    }

    /// Removes what the index holds of the memory pages: those held under their uuid, and those held by their name under a uuid
    /// the listing no longer has (a memory page LogSeq gave a new uuid, #801).
    async fn remove_memory_pages(&self, memories: &[Pending], listing: &[Pending], stored: &mut HashMap<PageUuid, PageEntry>, report: &mut PassReport) -> Result<(), Stop> {
        let uuids: HashSet<&PageUuid> = memories.iter().map(|pending| &pending.page.uuid).collect();
        let names: HashSet<PageLabel> = memories.iter().filter_map(|pending| PageLabel::new(&pending.page.name).ok()).collect();
        let listed: HashSet<&PageUuid> = listing.iter().map(|pending| &pending.page.uuid).collect();
        let mut held: Vec<PageUuid> = stored
            .values()
            .filter(|entry| uuids.contains(&entry.page) || (names.contains(&entry.label) && !listed.contains(&entry.page)))
            .map(|entry| entry.page.clone())
            .collect();
        if held.is_empty() {
            return Ok(());
        }
        held.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        self.same_graph().await?;
        for page in held {
            stored.remove(&page);
            if self.remove(page).await? {
                report.pages_removed += 1;
            }
        }
        Ok(())
    }

    fn check_cap(&self, count: usize) -> Result<(), Stop> {
        if count > self.settings.max_pages {
            return Err(Stop::TooMany("the graph has more pages than one pass lists, so it is not indexed (a list cut short would delete what it did not see)"));
        }
        Ok(())
    }

    async fn stored_pages(&self) -> Result<HashMap<PageUuid, PageEntry>, Stop> {
        let entries = self.guard(self.writer.indexed_pages_within(self.settings.call_timeout)).await??;
        Ok(entries.into_iter().map(|entry| (entry.page.clone(), entry)).collect())
    }

    /// Fails when LogSeq has another graph open than the index was made for.
    async fn same_graph(&self) -> Result<(), Stop> {
        let answer = self.ask_method("logseq.App.getCurrentGraph").await?;
        let graph = wire::current_graph(&answer).map_err(Stop::Response)?.ok_or(Stop::NoAnswer("the open graph"))?;
        match graph.id() {
            Some(id) if id == self.writer.manifest().graph.as_str() => Ok(()),
            _ => Err(Stop::GraphChanged),
        }
    }

    async fn ready_to_refresh(&self) -> Result<(), Stop> {
        self.same_graph().await?;
        self.same_model().await
    }

    /// Fails when the model's digest is not the manifest's. An embedder that can't be asked is its own failure (BR-0003), never read as
    /// "unchanged" or "changed".
    async fn same_model(&self) -> Result<(), Stop> {
        let digest = self.guard(self.embedder.current_digest()).await?.map_err(Stop::Embedder)?;
        if digest == self.writer.manifest().embedder.digest { Ok(()) } else { Err(Stop::ModelChanged) }
    }

    // ---- one batch of pages ----

    /// The batch's pages: fetch their blocks, chunk, reuse and embed, write. Returns the embedder's error when it has failed
    /// [`Settings::max_consecutive_failures`] batches in a row, after the batch's pages that needed no embedding were written.
    async fn batch(&self, batch: &[Pending], stored: &HashMap<PageUuid, PageEntry>, report: &mut PassReport, consecutive: &mut u32) -> Result<Option<EmbedError>, Stop> {
        let ids: Vec<PageId> = batch.iter().map(|pending| pending.page.id).collect();
        let fetched = self.blocks_of(&ids).await?;
        self.process(batch, fetched, false, stored, report, consecutive).await
    }

    /// The batch's pages once their blocks are read: chunk, reuse and embed, write. `graph_checked` says the caller asked LogSeq which graph is
    /// open after it fetched `fetched` and before this, so the check is not made twice.
    async fn process(
        &self,
        batch: &[Pending],
        fetched: (Vec<BlockRow>, HashSet<PageId>),
        graph_checked: bool,
        stored: &HashMap<PageUuid, PageEntry>,
        report: &mut PassReport,
        consecutive: &mut u32,
    ) -> Result<Option<EmbedError>, Stop> {
        let (rows, unread) = fetched;
        let mut by_page: HashMap<i64, Vec<BlockRow>> = HashMap::new();
        for row in rows {
            by_page.entry(row.page).or_default().push(row);
        }

        let mut works: Vec<Work> = Vec::new();
        for pending in batch {
            if unread.contains(&pending.page.id) {
                // Its blocks were never read, so nothing of the page is known: the index keeps what it held, and the next pass tries again.
                report.pages_failed += 1;
                eprintln!("semantic index: page {}: LogSeq did not answer in time for its blocks, even asked for alone, so the page is left for the next pass", pending.page.uuid.as_str());
                continue;
            }
            let rows = by_page.remove(&(pending.page.id.get() as i64)).unwrap_or_default();
            let hash = outline::content_hash(&pending.page.title, &rows);
            // A page with a file and no blocks is told by its content too: LogSeq may know the file's time before it has parsed the blocks,
            // and recording the file's signal then would skip the page until its file changed again.
            let signal = if rows.is_empty() { None } else { pending.signal.clone() };
            // A page told by its content is unchanged when its stored hash is this one (a page missing a chunk stores another).
            if signal.is_none() && stored.get(&pending.page.uuid).is_some_and(|entry| entry.signal.as_str().is_empty() && entry.content_hash == hash) {
                report.pages_unchanged += 1;
                continue;
            }
            let page = outline::page_of(&pending.page.title, pending.page.is_journal, rows);
            let chunks: Vec<(BlockUuid, ContentHash, String)> = chunk_page(&page).into_iter().map(|chunk: chunker::Chunk| (chunk.block_uuid, hash_text(&chunk.text), chunk.text)).collect();
            drop(page);
            works.push(Work { page: pending.page.clone(), signal, supersedes: pending.supersedes.clone(), hash, chunks });
        }
        tokio::task::yield_now().await;
        if works.is_empty() {
            return Ok(None);
        }
        // The blocks came by the listing's ids. Before anything of them is embedded or written, make sure they are the graph's the index is for.
        if !graph_checked {
            self.same_graph().await?;
        }

        // What the index already holds, and what is left to embed, by key.
        let mut keys: Vec<Key> = Vec::new();
        let mut known: HashSet<Key> = HashSet::new();
        for work in &works {
            for (block, hash, _) in &work.chunks {
                if known.insert((block.clone(), hash.clone())) {
                    keys.push((block.clone(), hash.clone()));
                }
            }
        }
        let mut vectors: HashMap<Key, Vec<f32>> = HashMap::new();
        for slice in keys.chunks(MAX_CHUNKS_PER_PAGE) {
            vectors.extend(self.guard(self.writer.stored_vectors_within(self.settings.call_timeout, slice.to_vec())).await??);
        }
        let held: HashSet<Key> = vectors.keys().cloned().collect();
        report.chunks_reused += held.len() as u64;
        let mut to_embed: Vec<(Key, String)> = Vec::new();
        let mut queued: HashSet<Key> = HashSet::new();
        for work in &works {
            for (block, hash, text) in &work.chunks {
                let key = (block.clone(), hash.clone());
                if !held.contains(&key) && queued.insert(key.clone()) {
                    to_embed.push((key, text.clone()));
                }
            }
        }

        let mut deferred: HashSet<PageUuid> = HashSet::new();
        let mut last_error: Option<EmbedError> = None;
        if !to_embed.is_empty() {
            let texts: Vec<String> = to_embed.iter().map(|(_, text)| text.clone()).collect();
            match self.embed(&texts).await? {
                Ok(vs) => {
                    *consecutive = 0;
                    report.chunks_embedded += texts.len() as u64;
                    for ((key, _), vector) in to_embed.iter().zip(vs) {
                        vectors.insert(key.clone(), vector);
                    }
                }
                Err(EmbedError::Permanent(_)) => {
                    // Something in the batch is refused for good. Look page by page, and inside a page by halves.
                    for work in &works {
                        let mut own: Vec<(Key, String)> = Vec::new();
                        let mut taken: HashSet<Key> = HashSet::new();
                        for (block, hash, text) in &work.chunks {
                            let key = (block.clone(), hash.clone());
                            if !held.contains(&key) && !vectors.contains_key(&key) && taken.insert(key.clone()) {
                                own.push((key, text.clone()));
                            }
                        }
                        if own.is_empty() {
                            continue;
                        }
                        if *consecutive >= self.settings.max_consecutive_failures {
                            // The pass is about to stop: don't spend the retry budget of the rest of the batch on a dead endpoint.
                            deferred.insert(work.page.uuid.clone());
                            continue;
                        }
                        let texts: Vec<String> = own.iter().map(|(_, text)| text.clone()).collect();
                        match self.embed_isolating(&texts).await? {
                            Ok(found) => {
                                *consecutive = 0;
                                for ((key, _), vector) in own.into_iter().zip(found) {
                                    if let Some(vector) = vector {
                                        report.chunks_embedded += 1;
                                        vectors.insert(key, vector);
                                    }
                                }
                            }
                            Err(error) => {
                                *consecutive += 1;
                                deferred.insert(work.page.uuid.clone());
                                last_error = Some(error);
                            }
                        }
                    }
                }
                Err(error) => {
                    *consecutive += 1;
                    last_error = Some(error);
                    for work in &works {
                        if work.chunks.iter().any(|(block, hash, _)| !held.contains(&(block.clone(), hash.clone()))) {
                            deferred.insert(work.page.uuid.clone());
                        }
                    }
                }
            }
        }

        for work in works {
            if deferred.contains(&work.page.uuid) {
                report.pages_failed += 1;
                eprintln!("semantic index: page {}: the embedder failed past its retries, so the page is left for the next pass", work.page.uuid.as_str());
                continue;
            }
            self.write(work, &vectors, report).await?;
        }
        let down = (*consecutive >= self.settings.max_consecutive_failures).then(|| last_error.unwrap_or(EmbedError::Transient("the embedder failed".to_owned())));
        Ok(down)
    }

    // ---- the sweep ----

    /// Read the pages least recently checked among `candidates` (pages with a file whose time is the one the index recorded), compare the
    /// hash of their blocks with the recorded one, mark the matching ones checked and rewrite the ones that differ. One `blocks` query (halved if
    /// it times out, within the pass's budget) and one graph check, whatever the graph's size. Returns whether it read anything.
    async fn sweep(&self, mut candidates: Vec<Pending>, stored: &HashMap<PageUuid, PageEntry>, report: &mut PassReport, consecutive: &mut u32, ran_batches: bool) -> Result<bool, Stop> {
        let share = self.settings.sweep_pages.min(self.settings.page_batch.max(1)).min(MAX_TOUCHED_PAGES);
        if share == 0 || candidates.is_empty() {
            return Ok(false);
        }
        let checked = |pending: &Pending| stored.get(&pending.page.uuid).map_or(i64::MIN, |entry| entry.checked_at_ms);
        candidates.sort_by(|a, b| checked(a).cmp(&checked(b)).then_with(|| a.page.uuid.as_str().cmp(b.page.uuid.as_str())));
        candidates.truncate(share);
        if ran_batches {
            self.pause(self.settings.batch_pause).await?;
        }
        let ids: Vec<PageId> = candidates.iter().map(|pending| pending.page.id).collect();
        let (rows, unread) = self.blocks_of(&ids).await?;
        // The ids are the listing's: before a page is marked or written from what they answered, make sure it is the index's graph.
        self.same_graph().await?;

        let mut by_page: HashMap<i64, Vec<BlockRow>> = HashMap::new();
        for row in rows {
            by_page.entry(row.page).or_default().push(row);
        }
        let mut differing: Vec<Pending> = Vec::new();
        let mut differing_rows: Vec<BlockRow> = Vec::new();
        let mut checked_pages: Vec<PageUuid> = Vec::new();
        for pending in candidates {
            if unread.contains(&pending.page.id) {
                report.sweep_unread += 1;
                eprintln!("semantic index: page {}: LogSeq did not answer in time for its blocks in the sweep, so it is checked again after the other pages", pending.page.uuid.as_str());
                checked_pages.push(pending.page.uuid.clone());
                continue;
            }
            let rows = by_page.remove(&(pending.page.id.get() as i64)).unwrap_or_default();
            if rows.is_empty() {
                // The page was indexed with blocks (it is told by its file, so the index holds a signal for it) and its file time is the same, yet LogSeq
                // gives it none: a page that is still being parsed, or a bad answer. That is not a page that lost its blocks (its file would have changed, and
                // the pass's own signal finds that), and rewriting it with no chunks on one empty answer could empty 20 healthy pages in a pass
                // (BR-0003, BR-0011). It is counted as not read, kept as it is, and read again after a full round.
                report.sweep_unread += 1;
                eprintln!("semantic index: page {}: LogSeq gave no blocks for it in the sweep, so the index keeps it as it is and checks it again after the other pages", pending.page.uuid.as_str());
                checked_pages.push(pending.page.uuid.clone());
                continue;
            }
            report.sweep_read += 1;
            let hash = outline::content_hash(&pending.page.title, &rows);
            if stored.get(&pending.page.uuid).is_some_and(|entry| entry.content_hash == hash) {
                checked_pages.push(pending.page.uuid.clone());
            } else {
                report.sweep_differed += 1;
                differing_rows.extend(rows);
                differing.push(pending);
            }
        }
        self.status.update(|s| {
            s.sweep_read = report.sweep_read;
            s.sweep_differed = report.sweep_differed;
            s.sweep_unread = report.sweep_unread;
        });
        if !checked_pages.is_empty() {
            self.touch(checked_pages).await?;
        }
        if !differing.is_empty() {
            // The pass's own count of batches in a row that the embedder failed goes on here: a dead endpoint stops the pass in the sweep too.
            if let Some(error) = self.process(&differing, (differing_rows, HashSet::new()), true, stored, report, consecutive).await? {
                return Err(Stop::Embedder(error));
            }
        }
        Ok(true)
    }

    /// The blocks of these pages, and the pages whose blocks LogSeq did not answer for in time. A query that times out (past its attempts) is asked
    /// again for each half of its pages, down to one page; a page that times out alone is returned in the second part. At most
    /// [`Settings::split_budget`] timeouts are handled in a pass: the next stops it as a timeout does. Any other failure stops it at once.
    async fn blocks_of(&self, ids: &[PageId]) -> Result<(Vec<BlockRow>, HashSet<PageId>), Stop> {
        let mut rows: Vec<BlockRow> = Vec::new();
        let mut unread: HashSet<PageId> = HashSet::new();
        let mut asks: Vec<&[PageId]> = vec![ids];
        while let Some(range) = asks.pop() {
            match self.ask(queries::blocks_of_pages(range)).await {
                Ok(answer) => rows.extend(wire::blocks(&answer).map_err(Stop::Response)?.ok_or(Stop::NoAnswer("the blocks of the pages"))?),
                Err(Stop::Logseq(LogseqFailure::Timeout)) => {
                    if self.timeouts_handled.fetch_add(1, Ordering::SeqCst) >= self.settings.split_budget {
                        return Err(Stop::Logseq(LogseqFailure::Timeout));
                    }
                    if let [only] = range {
                        unread.insert(*only);
                    } else {
                        let (first, second) = range.split_at(range.len() / 2);
                        asks.push(second);
                        asks.push(first);
                    }
                }
                Err(stop) => return Err(stop),
            }
        }
        Ok((rows, unread))
    }

    /// Records one page: its chunks with their vectors, and the signal it was built from.
    async fn write(&self, work: Work, vectors: &HashMap<Key, Vec<f32>>, report: &mut PassReport) -> Result<(), Stop> {
        let mut chunks: Vec<Chunk> = Vec::with_capacity(work.chunks.len());
        let mut missing = 0u64;
        for (block, hash, text) in &work.chunks {
            let key = (block.clone(), hash.clone());
            match vectors.get(&key) {
                Some(vector) => match Chunk::new(block.clone(), hash.clone(), text, vector.clone()) {
                    Ok(chunk) => chunks.push(chunk),
                    Err(error) => return self.page_failed(&work, &error, report),
                },
                None => missing += 1,
            }
        }
        let complete = missing == 0;
        let signal = if complete { work.signal.clone().unwrap_or_default() } else { String::new() };
        let hash = if complete { work.hash.clone() } else { incomplete(&work.hash) };
        let record = match PageLabel::new(&work.page.name).and_then(|label| PageSignal::parse(&signal).and_then(|signal| PageRecord::new(work.page.uuid.clone(), label, signal, hash, chunks))) {
            Ok(record) => record,
            Err(error) => return self.page_failed(&work, &error, report),
        };
        match self.replace(record).await {
            Ok(()) => {
                report.pages_written += 1;
                // The page is held under its new uuid now: the entry it had under the old one is the same page, and goes (#801), so no pass leaves both.
                if let Some(old) = &work.supersedes {
                    if self.remove(old.clone()).await? {
                        report.pages_removed += 1;
                    }
                }
                if missing > 0 {
                    report.chunks_skipped += missing;
                    eprintln!("semantic index: page {}: {missing} chunk(s) were refused by the model and are left out; the page is looked at again on the next pass", work.page.uuid.as_str());
                }
                Ok(())
            }
            Err(Stop::Store(error @ (StoreError::Invalid(_) | StoreError::TooLarge(_)))) => self.page_failed(&work, &error, report),
            Err(stop) => Err(stop),
        }
    }

    /// One page that can't be written as it is: counted, logged by uuid, and left. The rest of the pass goes on.
    fn page_failed(&self, work: &Work, error: &StoreError, report: &mut PassReport) -> Result<(), Stop> {
        report.pages_failed += 1;
        eprintln!("semantic index: page {}: skipped: {error}", work.page.uuid.as_str());
        Ok(())
    }

    // ---- the embedder ----

    /// `texts` embedded, retried while the failure may pass. The inner error is the embedder's, after the attempts.
    async fn embed(&self, texts: &[String]) -> Result<Result<Vec<Vec<f32>>, EmbedError>, Stop> {
        let mut attempt = 1;
        loop {
            self.embed_requests.fetch_add(1, Ordering::SeqCst);
            let outcome = self.guard(self.embedder.embed_documents(texts)).await?;
            let error = match outcome {
                Ok(vectors) if vectors.len() == texts.len() => return Ok(Ok(vectors)),
                Ok(_) => return Ok(Err(EmbedError::Permanent("the embedder returned another number of vectors than texts".to_owned()))),
                Err(error) => error,
            };
            let wait = match &error {
                EmbedError::Permanent(_) => return Ok(Err(error)),
                EmbedError::RateLimited { retry_after: Some(asked) } if *asked > self.settings.max_retry_after => return Ok(Err(error)),
                EmbedError::RateLimited { retry_after: Some(asked) } => *asked,
                _ => self.backoff(attempt),
            };
            if attempt >= self.settings.embed_attempts {
                return Ok(Err(error));
            }
            self.pause(wait).await?;
            attempt += 1;
        }
    }

    /// `texts` embedded one page's worth, finding what the model refuses by halves: a vector for each text it takes, `None` for
    /// each it refuses. At most [`Settings::isolate_budget`] requests; a range not tried by then is left out, and counted by the caller.
    async fn embed_isolating(&self, texts: &[String]) -> Result<Result<Vec<Option<Vec<f32>>>, EmbedError>, Stop> {
        let mut found: Vec<Option<Vec<f32>>> = vec![None; texts.len()];
        let mut stack: Vec<std::ops::Range<usize>> = vec![0..texts.len()];
        let mut requests = 0;
        while let Some(range) = stack.pop() {
            if requests >= self.settings.isolate_budget {
                continue;
            }
            requests += 1;
            match self.embed(&texts[range.clone()]).await? {
                Ok(vectors) => {
                    for (slot, vector) in found[range.clone()].iter_mut().zip(vectors) {
                        *slot = Some(vector);
                    }
                }
                Err(EmbedError::Permanent(_)) if range.len() > 1 => {
                    let middle = range.start + range.len() / 2;
                    stack.push(middle..range.end);
                    stack.push(range.start..middle);
                }
                Err(EmbedError::Permanent(_)) => {}
                Err(error) => return Ok(Err(error)),
            }
        }
        Ok(Ok(found))
    }

    // ---- the store ----

    /// Replaces a page. A timeout or a lock that does not clear may have left the page written, whole: so it is repeated.
    async fn replace(&self, record: PageRecord) -> Result<(), Stop> {
        let mut attempt = 1;
        loop {
            match self.guard(self.writer.replace_page_within(self.settings.call_timeout, record.clone())).await? {
                Ok(()) => return Ok(()),
                Err(StoreError::Timeout | StoreError::Busy) if attempt < self.settings.attempts => {
                    self.pause(self.backoff(attempt)).await?;
                    attempt += 1;
                }
                Err(error) => return Err(Stop::Store(error)),
            }
        }
    }

    /// Marks pages as checked. Idempotent, so a timeout or a lock that does not clear is repeated.
    async fn touch(&self, pages: Vec<PageUuid>) -> Result<(), Stop> {
        let mut attempt = 1;
        loop {
            match self.guard(self.writer.touch_pages_within(self.settings.call_timeout, pages.clone())).await? {
                Ok(_) => return Ok(()),
                Err(StoreError::Timeout | StoreError::Busy) if attempt < self.settings.attempts => {
                    self.pause(self.backoff(attempt)).await?;
                    attempt += 1;
                }
                Err(error) => return Err(Stop::Store(error)),
            }
        }
    }

    /// Moves pages to their new uuids, in calls of at most [`MAX_REKEYED_PAGES`]. One flag per move (see [`IndexWriter::rekey_pages`]).
    /// Idempotent, so a timeout or a lock that does not clear is repeated.
    async fn rekey(&self, moves: Vec<(PageUuid, PageUuid)>) -> Result<Vec<bool>, Stop> {
        let mut moved = Vec::with_capacity(moves.len());
        for part in moves.chunks(MAX_REKEYED_PAGES) {
            let mut attempt = 1;
            loop {
                match self.guard(self.writer.rekey_pages_within(self.settings.call_timeout, part.to_vec())).await? {
                    Ok(flags) => {
                        moved.extend(flags);
                        break;
                    }
                    Err(StoreError::Timeout | StoreError::Busy) if attempt < self.settings.attempts => {
                        self.pause(self.backoff(attempt)).await?;
                        attempt += 1;
                    }
                    Err(error) => return Err(Stop::Store(error)),
                }
            }
        }
        Ok(moved)
    }

    /// Removes a page. True if the index held it.
    async fn remove(&self, page: PageUuid) -> Result<bool, Stop> {
        let mut attempt = 1;
        loop {
            match self.guard(self.writer.remove_page_within(self.settings.call_timeout, page.clone())).await? {
                Ok(held) => return Ok(held),
                Err(StoreError::Timeout | StoreError::Busy) if attempt < self.settings.attempts => {
                    self.pause(self.backoff(attempt)).await?;
                    attempt += 1;
                }
                Err(error) => return Err(Stop::Store(error)),
            }
        }
    }

    // ---- LogSeq ----

    async fn ask(&self, query: Query) -> Result<Value, Stop> {
        self.call(|| self.client.execute_datalog_query(&query.text, &query.inputs)).await
    }

    async fn ask_method(&self, method: &'static str) -> Result<Value, Stop> {
        self.call(|| self.client.call_api(method, &[])).await
    }

    /// One LogSeq call, again while it fails in a way that may pass, up to [`Settings::attempts`].
    async fn call<F, Fut>(&self, make: F) -> Result<Value, Stop>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<Value, LogseqError>>,
    {
        let mut attempt = 1;
        loop {
            self.logseq_calls.fetch_add(1, Ordering::SeqCst);
            match self.guard(make()).await? {
                Ok(value) => return Ok(value),
                Err(error) => {
                    let failure = LogseqFailure::of(&error);
                    if !failure.may_pass() || attempt >= self.settings.attempts {
                        return Err(Stop::Logseq(failure));
                    }
                    self.pause(self.backoff(attempt)).await?;
                    attempt += 1;
                }
            }
        }
    }

    // ---- waiting, with the lease kept ----

    fn backoff(&self, attempt: u32) -> Duration {
        let doubled = self.settings.backoff.saturating_mul(1u32.checked_shl(attempt.saturating_sub(1)).unwrap_or(u32::MAX));
        doubled.min(self.settings.max_backoff)
    }

    async fn pause(&self, wait: Duration) -> Result<(), Stop> {
        if wait.is_zero() {
            return Ok(());
        }
        self.guard(tokio::time::sleep(wait)).await
    }

    /// Await `future`, renewing the lease every [`Settings::heartbeat`] meanwhile. A writer that has lost its lease or its file stops the pass.
    async fn guard<T>(&self, future: impl Future<Output = T>) -> Result<T, Stop> {
        tokio::pin!(future);
        let every = self.settings.heartbeat.max(Duration::from_millis(1));
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                output = &mut future => return Ok(output),
                _ = ticker.tick() => match self.writer.heartbeat_within(self.settings.call_timeout).await {
                    Err(error @ (StoreError::LeaseLost | StoreError::FileGone)) => return Err(Stop::Store(error)),
                    // A lock or a slow disk: the next beat tries again, and a lease that did run out shows at the next write.
                    Ok(()) | Err(_) => {}
                },
            }
        }
    }
}
