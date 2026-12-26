//! The query side of semantic search (#789, ADR-0040 point 6): what `logseq_find_blocks` needs to rank blocks by meaning, and the reasons
//! it can't.
//!
//! [`SemanticSearch::prepare`] is the whole decision. It embeds the query, opens the index for reading and says it is ready, or says why
//! not as a [`Fallback`]. A fallback is never an error: the tool runs the literal search instead and puts [`Fallback::warning`] on the result,
//! naming the cause and the next step. The causes are the ones of the issue (not configured, an endpoint that is not on this machine, an
//! embedder that fails or is slow, an index that is missing, built for another model or graph, empty or unreadable, a pass that stopped), and
//! the `Unavailable` reasons of the reconciler are carried in words every call, never as a value from the config (the endpoint, a path).
//!
//! **A replaced model (#893).** While [`IndexStatus::model_changed`] is set a search makes no request to the embedder and says the index is
//! being rebuilt. The reconciler hands the new model over ([`StatusCell::model`]); a search never connects again because of a change.
//!
//! What this module never does:
//! - **Write.** It holds an [`IndexReader`] only, the read-only handle (BR-0002), and the status it reads is a snapshot.
//! - **Call LogSeq.** The index's place and its graph were published by the reconciler ([`StatusCell::site`]), so a search makes no call to
//!   learn them; the tool's own calls are the same as a literal search's.
//! - **Log.** Nothing here writes to stdout or stderr, and no message holds a query, a block's text, an endpoint or a path (ADR-0004).
//!
//! Every call is bounded: the embedder by [`QUERY_TIMEOUT`] (connect and request together), the store by [`STORE_TIMEOUT`], the ranking by
//! [`RANK_K`] chunks and [`MAX_SCAN_CHUNKS`](super::store::MAX_SCAN_CHUNKS) scanned, and the blocks it may be limited to by
//! [`MAX_CANDIDATE_BLOCKS`](super::store::MAX_CANDIDATE_BLOCKS).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::edn::BlockUuid;
use crate::meta::ResultWarning;
use crate::semantic::chunker::CHUNKER_VERSION;
use crate::semantic::config::SemanticConfig;
use crate::semantic::embedder::{EmbedError, Embedder, EmbedderIdentity, FakeEmbedder};
use crate::semantic::fusion::{RRF_K, reciprocal_rank_fusion};
use crate::semantic::http_embedder::{HttpEmbedder, RetryPolicy};
use crate::semantic::status::{IndexStatus, PassEnd, State, StatusCell, Unavailable};
use crate::semantic::store::{Coverage, DEFAULT_BUSY_TIMEOUT, IndexReader, LeftOutPages, MAX_CANDIDATE_BLOCKS, MAX_TOP_K, Manifest, ManifestField, StoreError, TopK};

/// How long embedding a query may take, connecting to the endpoint included. A model that is still loading, or an embedder busy with the
/// first build, can be slow; a search that waits longer than this is run literally instead and says so.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(15);

/// How a query's embedder retries: once, and quickly. A search is waited for, so an embedder that is down must fail fast and fall back to a
/// literal search, not retry for seconds as the reconciler's does (a blip is one retry; a dead one is one failed attempt twice).
fn query_retry() -> RetryPolicy {
    RetryPolicy::new(2, Duration::from_millis(100), Duration::from_millis(200), Duration::from_secs(2))
}

/// How long one read of the index may take. The store interrupts the statement past it.
pub const STORE_TIMEOUT: Duration = crate::semantic::store::DEFAULT_CALL_TIMEOUT;

/// The most chunks one ranking returns: the store's cap. A list ranked from the whole index is its `RANK_K` nearest chunks, and a result
/// that reaches it says so (`ranking_limited`).
pub const RANK_K: usize = MAX_TOP_K;

/// The code of the warning on a result that fell back to literal search.
pub const UNAVAILABLE_CODE: &str = "semantic_unavailable";
/// The code of the warning on a ranking over an index that is not complete.
pub const PARTIAL_CODE: &str = "index_partial";
/// The code of the warning on a ranking that lists fewer blocks than could have matched.
pub const LIMITED_CODE: &str = "ranking_limited";
/// The code of the warning on a ranking whose hits include blocks the graph no longer has.
pub const STALE_INDEX_CODE: &str = "index_stale";
/// The code of the warning on a filtered ranking that lists fewer blocks than the filters match.
pub const NOT_RANKED_CODE: &str = "blocks_not_ranked";

/// Where the embedder of a query comes from.
enum Source {
    /// The configured endpoint, connected on the first search that needs it and kept. A failed connect is not kept: the next search tries again.
    Endpoint { config: SemanticConfig, connected: Mutex<Option<Arc<HttpEmbedder>>> },
    /// A deterministic embedder with no network, for tests.
    Fake(FakeEmbedder),
}

/// Semantic search as the tools see it: the reconciler's status, and the means to embed a query. One per server, shared by every call.
pub struct SemanticSearch {
    status: Arc<StatusCell>,
    source: Source,
    query_timeout: Duration,
}

impl SemanticSearch {
    /// Search over the index the reconciler of `status` keeps, embedding queries with the endpoint of `config`.
    pub fn new(config: SemanticConfig, status: Arc<StatusCell>) -> SemanticSearch {
        SemanticSearch { status, source: Source::Endpoint { config, connected: Mutex::new(None) }, query_timeout: QUERY_TIMEOUT }
    }

    /// The same search embedding queries with `embedder`, which needs no endpoint. For tests.
    pub fn with_embedder(status: Arc<StatusCell>, embedder: FakeEmbedder) -> SemanticSearch {
        SemanticSearch { status, source: Source::Fake(embedder), query_timeout: QUERY_TIMEOUT }
    }

    /// The same search with another bound on embedding a query.
    pub fn with_query_timeout(mut self, timeout: Duration) -> SemanticSearch {
        self.query_timeout = timeout;
        self
    }

    /// What the reconciler says now.
    pub fn status(&self) -> IndexStatus {
        self.status.snapshot()
    }

    /// Embed `query` and open the index to rank it, or say why a literal search must do instead.
    pub async fn prepare(&self, query: &str) -> Result<Ready, Fallback> {
        let status = self.status.snapshot();
        match status.state {
            State::Unavailable(reason) => return Err(Fallback::new(Cause::Unavailable(reason), status)),
            State::Starting => return Err(Fallback::new(Cause::Starting, status)),
            State::Indexing | State::Idle | State::OtherWriter => {}
        }
        if status.model_changed {
            return Err(Fallback::new(Cause::ModelChanged, status));
        }
        let Some(site) = self.status.site() else { return Err(Fallback::new(Cause::Starting, status)) };
        let (vector, identity) = match tokio::time::timeout(self.query_timeout, self.embed(query)).await {
            Ok(Ok(embedded)) => embedded,
            Ok(Err(error)) => return Err(Fallback::new(Cause::Embedder(error), status)),
            Err(_) => return Err(Fallback::new(Cause::EmbedTimeout(self.query_timeout), status)),
        };
        let manifest = Manifest { embedder: identity, chunker_version: CHUNKER_VERSION, graph: site.graph };
        let path = site.path;
        let opened = tokio::task::spawn_blocking(move || IndexReader::open(&path, &manifest, DEFAULT_BUSY_TIMEOUT)).await;
        let reader = match opened {
            Ok(Ok(reader)) => reader,
            Ok(Err(StoreError::Absent)) => return Err(Fallback::new(Cause::IndexAbsent, status)),
            Ok(Err(StoreError::Mismatch(fields))) => return Err(Fallback::new(Cause::IndexMismatch(fields), status)),
            Ok(Err(error)) => return Err(Fallback::new(Cause::IndexUnreadable(error), status)),
            Err(_) => return Err(Fallback::new(Cause::IndexUnreadable(StoreError::Internal("opening the semantic index panicked")), status)),
        };
        let coverage = reader.coverage_within(STORE_TIMEOUT).await.map_err(|error| Fallback::new(Cause::IndexUnreadable(error), status.clone()))?;
        if coverage.chunks == 0 {
            return Err(Fallback::new(Cause::IndexEmpty, status));
        }
        Ok(Ready { reader, vector, query: query.to_owned(), status, coverage })
    }

    /// The query's vector and the identity of the embedder that made it, which is what the index must have been built with.
    async fn embed(&self, query: &str) -> Result<(Vec<f32>, EmbedderIdentity), EmbedError> {
        // The model the reconciler reconnected to after a change, if it had to (#893). A search does not reconnect for one itself.
        let handed = self.status.model();
        match &self.source {
            Source::Fake(embedder) => {
                let embedder = handed.map_or_else(|| embedder.clone(), |model| embedder.with_identity(model));
                Ok((embedder.embed_query(query).await?, embedder.identity()))
            }
            Source::Endpoint { config, connected } => {
                let kept = connected.lock().unwrap_or_else(PoisonError::into_inner).clone();
                let kept = kept.filter(|kept| handed.as_ref().is_none_or(|model| kept.identity() == *model));
                let embedder = match kept {
                    Some(embedder) => embedder,
                    None => {
                        let embedder = Arc::new(match handed {
                            Some(model) => HttpEmbedder::with_identity(config, query_retry(), model)?,
                            None => HttpEmbedder::connect_with(config, query_retry()).await?,
                        });
                        *connected.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&embedder));
                        embedder
                    }
                };
                Ok((embedder.embed_query(query).await?, embedder.identity()))
            }
        }
    }
}

/// A query embedded and an index opened for it, ready to rank.
pub struct Ready {
    reader: IndexReader,
    vector: Vec<f32>,
    /// The query's words, for the chunks that hold every one of them ([`Ready::rank`]). Kept for the search only: never logged.
    query: String,
    /// The reconciler's status when the search began.
    pub status: IndexStatus,
    /// What the index held when it was opened, and when it was last reconciled.
    pub coverage: Coverage,
}

impl Ready {
    /// The same search with `pages` left out of what it ranks, by meaning and by words, and of what it says the index holds: the
    /// memory pages (ADR-0047 point 8). It is done in the index, so their chunks take no place among the [`RANK_K`] nearest. An
    /// index that holds nothing else is an empty one.
    pub async fn leaving_out(mut self, pages: LeftOutPages) -> Result<Ready, Fallback> {
        self.reader = self.reader.leaving_out(pages);
        self.coverage = self.reader.coverage_within(STORE_TIMEOUT).await.map_err(|error| Fallback::new(Cause::IndexUnreadable(error), self.status.clone()))?;
        if self.coverage.chunks == 0 {
            return Err(Fallback::new(Cause::IndexEmpty, self.status));
        }
        Ok(self)
    }

    /// The [`RANK_K`] chunks nearest the query over the whole index, or over the chunks anchored at `blocks` when given (at most
    /// [`MAX_CANDIDATE_BLOCKS`](super::store::MAX_CANDIDATE_BLOCKS)). A block with no chunk can't be in the answer. By meaning alone: see
    /// [`Ready::rank_blocks`] for what the tool lists.
    pub async fn rank(&self, blocks: Option<Vec<BlockUuid>>) -> Result<TopK, Fallback> {
        let ranked = match blocks {
            Some(blocks) => self.reader.top_k_in_blocks_within(STORE_TIMEOUT, self.vector.clone(), RANK_K, blocks).await,
            None => self.reader.top_k_within(STORE_TIMEOUT, self.vector.clone(), RANK_K, None).await,
        };
        ranked.map_err(|error| Fallback::new(Cause::IndexUnreadable(error), self.status.clone()))
    }

    /// The blocks to list, best first: the chunks [`Ready::rank`] returns, with the chunks that hold **every word** of the query fused in when
    /// there are any (#790, [`crate::semantic::fusion`]). A query that is an exact token or a short name finds its chunk even where a code
    /// means nothing to a model, and a question in plain words usually has no chunk with all its words (a short one can), and is then ranked by meaning alone. Over `blocks`
    /// the words' chunks are kept to those anchored at `blocks`, and the list is at most [`RANK_K`] chunks.
    pub async fn rank_blocks(&self, blocks: Option<Vec<BlockUuid>>) -> Result<Ranking, Fallback> {
        let within: Option<HashSet<String>> = blocks.as_ref().map(|blocks| blocks.iter().map(|block| block.as_str().to_owned()).collect());
        let nearest = self.rank(blocks).await?;
        let words = self
            .reader
            .keywords_every_word_within(STORE_TIMEOUT, self.query.clone(), RANK_K)
            .await
            .map_err(|error| Fallback::new(Cause::IndexUnreadable(error), self.status.clone()))?;

        // a chunk is its block and the hash of its text
        let key = |block: &BlockUuid, hash: &crate::semantic::store::ContentHash| (block.as_str().to_owned(), hash.as_str().to_owned());
        let by_meaning: Vec<(String, String)> = nearest.hits.iter().map(|hit| key(&hit.block, &hit.hash)).collect();
        let by_words: Vec<(String, String)> = words
            .hits
            .iter()
            .filter(|hit| within.as_ref().is_none_or(|within| within.contains(hit.block.as_str())))
            .map(|hit| key(&hit.block, &hit.hash))
            .collect();
        let keyword_chunks = by_words.len();
        // the words search returns its best 200: at 200 there may be more matches than were fused in
        let keywords_capped = words.hits.len() >= RANK_K;
        let fused = if by_words.is_empty() { by_meaning } else { reciprocal_rank_fusion(&[&by_meaning, &by_words], RRF_K) };

        // the best chunk of each block, first: a block anchors several chunks
        let mut seen = HashSet::new();
        let mut order = Vec::new();
        for (block, _) in fused.iter().take(RANK_K) {
            if seen.insert(block.as_str()) {
                if let Ok(block) = BlockUuid::parse(block) {
                    order.push(block);
                }
            }
        }
        Ok(Ranking { order, chunks: nearest.hits.len(), complete: nearest.complete, keyword_chunks, words_ignored: words.words_ignored, keywords_capped })
    }

    /// Whether the index is not the whole graph as of its last pass: still being built, a pass that stopped, fewer pages than counted, or no
    /// pass has ever finished on it. The last one is what a reader can know of an index another server process is building (ADR-0040 point 6):
    /// it has no listing count or pass of its own, but the store's `last_reconciled_ms` is set only when a pass finishes, so `None` is a first
    /// pass that has not (a killed writer left it half built, or it is still going). An index with a finished pass is never partial on this
    /// ground, whichever process reads it.
    pub fn is_partial(&self) -> bool {
        // A pass over an index that an earlier pass finished (a periodic one, #828) is the index being brought up to date, not a partial one: the
        // pages it is still to write show in the coverage below, and a stopped pass in the next line.
        (self.status.state == State::Indexing && self.status.last_pass != Some(PassEnd::Finished))
            || matches!(self.status.last_pass, Some(PassEnd::Stopped(_)))
            || self.status.coverage().is_some_and(|coverage| coverage < 1.0)
            || self.coverage.last_reconciled_ms.is_none()
    }
}

/// A ranking of blocks: what [`Ready::rank`] made.
#[derive(Debug)]
pub struct Ranking {
    /// The blocks, best first, each once (the place of its best chunk).
    pub order: Vec<BlockUuid>,
    /// The chunks the vector scan returned: [`RANK_K`] means a nearer-than-listed chunk may exist (`ranking_limited`).
    pub chunks: usize,
    /// False when the scan stopped at [`MAX_SCAN_CHUNKS`](super::store::MAX_SCAN_CHUNKS).
    pub complete: bool,
    /// The chunks that hold every word of the query and were fused in (within the filters); 0 for a question in plain words.
    pub keyword_chunks: usize,
    /// Words of the query the words search left out (over 32 words, or one over 64 characters): above 0 no chunk can be said to hold every word,
    /// so none was fused in.
    pub words_ignored: usize,
    /// The words search returned its 200 best matches, so more chunks may hold every word than were looked at (a very common word, a narrow filter).
    pub keywords_capped: bool,
}

/// Why a search by meaning can't run.
#[derive(Debug)]
pub enum Cause {
    /// No `semantic` section in the config file.
    NotConfigured,
    /// The reconciler has not finished its boot: it is still checking the embedder and LogSeq.
    Starting,
    /// The reconciler can't run, for this reason.
    Unavailable(Unavailable),
    /// The embedding model was replaced under its name and the index for the new one can't be opened yet (#893).
    ModelChanged,
    /// The embedder did not answer, or refused the query.
    Embedder(EmbedError),
    /// Embedding the query took longer than this.
    EmbedTimeout(Duration),
    /// There is no index file yet.
    IndexAbsent,
    /// The index was built for another embedder, chunker or graph.
    IndexMismatch(Vec<ManifestField>),
    /// The index has no chunk in it.
    IndexEmpty,
    /// The index can't be read.
    IndexUnreadable(StoreError),
    /// The filters match more blocks than a ranking can be limited to.
    TooManyCandidates(usize),
    /// The filters match this many blocks and none of them anchors a chunk of the index.
    NoRankableBlocks(usize),
}

/// A search by meaning that can't run, and everything its warning says. Never an error of the call (BR-0003 is about the graph, which is still
/// read: a search that can still run is run literally, and this says what happened).
#[derive(Debug)]
pub struct Fallback {
    cause: Cause,
    status: IndexStatus,
}

impl Fallback {
    pub fn new(cause: Cause, status: IndexStatus) -> Fallback {
        Fallback { cause, status }
    }

    /// The fallback of a search with no semantic search configured at all.
    pub fn not_configured() -> Fallback {
        Fallback { cause: Cause::NotConfigured, status: IndexStatus::starting() }
    }

    pub fn cause(&self) -> &Cause {
        &self.cause
    }

    /// The warning for the result: what happened, what was done instead (the `query` searched literally as the exact phrase), and what to do next.
    /// Fixed text and counts, never a value of the config or the graph.
    pub fn warning(&self) -> ResultWarning {
        let what = match &self.cause {
            Cause::NotConfigured => "Semantic search is not configured".to_owned(),
            Cause::Starting => "Semantic search is still starting (the server is checking the embedder and LogSeq)".to_owned(),
            Cause::Unavailable(reason) => format!("Semantic search is unavailable: {reason}"),
            Cause::ModelChanged => "The embedding model changed, so the semantic index is being rebuilt".to_owned(),
            Cause::Embedder(error @ (EmbedError::Transient(_) | EmbedError::RateLimited { .. })) => format!("The embedder is not reachable ({error})"),
            Cause::Embedder(error) => format!("The embedder refused the query ({error})"),
            Cause::EmbedTimeout(after) => format!("Embedding the query took longer than {} seconds (the embedder may be loading its model or busy indexing)", after.as_secs_f64()),
            Cause::IndexAbsent => "There is no semantic index yet".to_owned(),
            Cause::IndexMismatch(fields) => {
                let names: Vec<&str> = fields.iter().map(|field| field.name()).collect();
                format!("The semantic index was built for another {}, so its vectors can't be compared with this query", names.join(", "))
            }
            Cause::IndexEmpty => "The semantic index holds nothing yet".to_owned(),
            Cause::IndexUnreadable(error) => format!("The semantic index can't be read ({error})"),
            Cause::TooManyCandidates(count) => format!(
                "The filters match {count} blocks, more than the {MAX_CANDIDATE_BLOCKS} a ranking can cover"
            ),
            Cause::NoRankableBlocks(count) => format!(
                "None of the {count} blocks the filters match has a chunk of its own in the semantic index (a block inside a larger indexed chunk, a block on a page not indexed yet, or a graph the index was not built for, such as another graph open in LogSeq)"
            ),
        };
        let next = match &self.cause {
            Cause::NotConfigured => "To search by meaning the user adds a `semantic` section to the config file (the \"Semantic search\" section of the configuration docs, and Ollama or a compatible embedder running on this machine), then restarts the server.",
            Cause::Starting => "Try `query` again in a few seconds.",
            Cause::Unavailable(Unavailable::EndpointNotLocal) => "The user sets `semantic.endpoint` to an http address on this machine in the config file, then restarts the server.",
            Cause::Unavailable(Unavailable::Embedder) => "The user starts the embedding server and pulls the model named in `semantic.model`, then restarts the server; the index is kept.",
            Cause::Unavailable(Unavailable::LogSeq) => "The user opens LogSeq with its HTTP API on, then restarts the server.",
            Cause::Unavailable(Unavailable::GraphUnknown) => "The user opens a graph in LogSeq, then restarts the server.",
            Cause::Unavailable(Unavailable::OtherGraph) => "The user opens the graph the index was built for in LogSeq (no restart is needed), or restarts the server to index the graph that is open.",
            Cause::Unavailable(Unavailable::OtherModel) | Cause::ModelChanged => "Try `query` again later. If this stays, the server's stderr says why the new model can't be connected.",
            Cause::Unavailable(Unavailable::TooManyPages) => "This graph has more pages than the index holds, so it is not ranked at all here. Narrowing with `page`, `links_to` or a period helps the literal search that ran instead, and a shorter phrase finds more of it.",
            Cause::Unavailable(Unavailable::Index) => "The user moves the config file out of the repository or the graph (the index is kept next to it), then restarts the server.",
            Cause::Unavailable(Unavailable::WriterStopped) => "The user restarts the server, which builds the index again.",
            Cause::Embedder(EmbedError::Permanent(_)) => "The user checks that `semantic.model` names an embedding model the endpoint has.",
            Cause::Embedder(_) => "The user starts the embedder; no restart is needed. Try `query` again after that.",
            Cause::EmbedTimeout(_) => "Try `query` again in a moment.",
            Cause::IndexAbsent => "The server builds it in the background from its first start with `semantic` configured; try again later.",
            Cause::IndexMismatch(_) => "The server builds it again for the current setup; try again after that.",
            Cause::IndexEmpty => "The server is building it in the background; try again later.",
            Cause::IndexUnreadable(StoreError::Busy | StoreError::Timeout) => "It is busy; try `query` again in a moment.",
            Cause::IndexUnreadable(StoreError::NotAnIndex) => "The file at the index path, next to the config file, is not this server's index and is never deleted or emptied by it. The user looks at what it is, and moves the config file (or the file) so the index gets its own path, then restarts the server.",
            Cause::IndexUnreadable(_) => "Deleting the index file next to the config file, then restarting the server, builds it again.",
            Cause::TooManyCandidates(_) => "Narrow with `page`, `links_to` or a period to rank them.",
            Cause::NoRankableBlocks(_) => "To list every match, use `text` with the same filters. The index is kept up to date in the background (a pass about every 15 minutes); try `query` again after the next pass.",
        };
        let mut message = format!("{what}. `query` was searched literally as the exact phrase instead, so synonyms and related words are not found. {next}");
        // A rebuild for a replaced model says all there is to say: the pass that found it is why it runs.
        if let (false, Some(PassEnd::Stopped(reason))) = (matches!(self.cause, Cause::ModelChanged), self.status.last_pass) {
            message.push_str(&stopped_pass(reason));
        }
        ResultWarning::new(UNAVAILABLE_CODE, message)
    }
}

/// What a user is told about a pass that stopped (#828): the writer runs a pass about every 15 minutes, so a stop is tried again without a restart.
/// Only a writer that ended (its file lost with no rebuild left, or a boot that is not followed by a loop) needs one, and another graph open needs
/// the user to switch back, or to restart the server for the graph that is open.
fn stopped_pass(reason: Unavailable) -> String {
    match reason {
        Unavailable::WriterStopped => format!(" The last indexing pass stopped: {reason}. It is finished on the next server start."),
        Unavailable::OtherGraph => format!(
            " The last indexing pass stopped: {reason}. The server tries again at its next pass, within about 15 minutes, and goes on once the graph the index is for is open again; to index the graph that is open now, the user restarts the server."
        ),
        _ => format!(" The last indexing pass stopped: {reason}. The server tries again at its next pass, within about 15 minutes, and no restart is needed."),
    }
}

/// The warning for a ranking over an index that is not complete: how much it holds, and that a repeat may differ.
pub fn partial_warning(ready: &Ready) -> ResultWarning {
    let status = &ready.status;
    let held = match (status.pages_total, status.coverage()) {
        (Some(total), Some(coverage)) => format!("{} of {total} pages are indexed ({}%)", status.pages_indexed.max(ready.coverage.pages), (coverage * 100.0).floor()),
        // No pass has finished on an index this process did not count (another server process is building it, or a killed one left it half built):
        // how many pages the graph has is unknown here, and no number is made up for it
        _ if ready.coverage.last_reconciled_ms.is_none() => format!("{} pages are indexed, and how many the graph has is not known: no indexing pass has finished on this index", ready.coverage.pages),
        _ => format!("{} pages are indexed", ready.coverage.pages),
    };
    let mut message = format!("The semantic index is partial: {held}, so blocks on the other pages can't appear in this ranking. A repeat of this call may give another list while the index is built.");
    match status.last_pass {
        Some(PassEnd::Stopped(reason)) => message.push_str(&stopped_pass(reason)),
        _ if status.state == State::Indexing => message.push_str(" The server is still indexing; try again later for the rest."),
        _ if status.state == State::OtherWriter => message.push_str(" Another server process is building it; try again later for the rest."),
        _ => {}
    }
    ResultWarning::new(PARTIAL_CODE, message)
}
