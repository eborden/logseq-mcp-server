//! `query` on `logseq_find_blocks` (#789, ADR-0040 point 6): the blocks that match the other filters, ranked by how near their chunk is to
//! the meaning of the query, or, when that can't be done, the literal search with a warning that says why.
//!
//! **Filter, then rank.** The other filters (`page`, `links_to`, `property` with `value`, a period) are applied first, by the one
//! query a literal search makes, and the ranking runs over exactly the blocks they leave: the index is asked for the chunks anchored at those
//! blocks, so the set a hit comes from is the set the filters name, and no hit is thrown away after the ranking (BR-0006). The other order,
//! the top K of the whole index and then the filters, would cut a hit that a narrow filter should have kept whenever K nearer blocks sit
//! outside it, and says nothing. With no other filter the ranking is over the whole index and the hits are looked up by uuid.
//! The cost is one list of blocks read, as in a literal search, and a bound on it ([`MAX_CANDIDATE_BLOCKS`]): past it the search is literal and says so.
//!
//! **What is cut, and is said.** A ranking is the [`RANK_K`] nearest chunks, so it lists at most that many blocks (several chunks can
//! be one block). `meta.ranking` carries `k`, `ranked`, `candidates` (the blocks the filters left, when there are filters) and the index's
//! coverage and age, and, for the chunks that hold every word of the query (#790, fused in by `Ready::rank_blocks`), `keywordChunks` (how many chunks, not blocks), `keywordWordsIgnored` (words it could not look for, so none was fused in) and `keywordsCapped` (it stopped at its 200 best matches), each present only when it is not 0 or false; `ranking_limited` says when blocks were left unlisted because of the cap (K nearest chunks, or the scan limit).
//! `index_partial` says when the index is not the whole graph, `index_stale` when a ranked block is gone from the graph. A hit is the block a
//! chunk starts at (a chunk is a block's subtree, or small siblings together, `chunker.rs`), so with filters only a block that matches them
//! and starts a chunk can be listed. The store keeps no map from a block to the chunk it sits in, and making one means more LogSeq calls and
//! the chunker's rules re-run on the graph, so a block inside a larger chunk is not reachable from the chunk's anchor, which is not a block
//! the filters matched. What is left out is said, never dropped silently (BR-0006): when no matching block anchors a chunk the search runs
//! literally (`semantic_unavailable`, [`Cause::NoRankableBlocks`]), and when some do not, `blocks_not_ranked` gives the counts.
//!
//! **Memory pages** (ADR-0047 point 8). With the memory tools on, no result holds a block of a memory page, unless `page` names it. The
//! reconciler does not embed them, but the index can lag (built before the tools were turned on, a page adopted since), so three things
//! leave them out here: the filtered list is the literal search's, which holds none; the index ranks and counts without their pages
//! ([`Ready::leaving_out`]), before the nearest are cut; and a ranked block that turns out to sit on one (a page the index knew by another
//! name and uuid) is dropped from what was looked up.
//!
//! **Calls.** The literal search's one query is the filtered list when there are filters, or the lookup of the ranked hits when there are none;
//! nothing else is asked of LogSeq (the index's place and graph were published by the reconciler). `include_context` adds its one page lookup
//! as before. With the memory tools on and no `page`, one query asks which pages are memories, whatever the filters matched: the one the
//! filtered list's search makes, or else one of its own before the ranking.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::client::LogseqClient;
use crate::dates::Clock;
use crate::edn::BlockUuid;
use crate::errors::ToolError;
use crate::meta::ResultWarning;
use crate::semantic::search::{Cause, Fallback, LIMITED_CODE, NOT_RANKED_CODE, RANK_K, Ready, STALE_INDEX_CODE, SemanticSearch, partial_warning};
use crate::semantic::status::State;
use crate::semantic::store::MAX_CANDIDATE_BLOCKS;

use super::{Filters, LeftOut, find, queries, wire};

/// What a search by meaning came to.
pub(super) enum Outcome {
    /// Blocks in order of relevance, with what the result says about the ranking.
    Ranked(Ranked),
    /// LogSeq answered `null` to the block lookup: the search was not answered (BR-0011), which is not "no block is near".
    Unanswered,
    /// Semantic search could not run, and the literal search must: this is the warning that says why.
    Literal(ResultWarning),
}

/// A ranking.
pub(super) struct Ranked {
    /// The blocks, nearest first.
    pub blocks: Vec<Value>,
    /// What the result says about the ranking and the index, besides `meta.ranking`.
    pub warnings: Vec<ResultWarning>,
    /// `meta.ranking`.
    pub ranking: Value,
}

/// The ranking of `filters.query` over the blocks the other filters leave. `filters` has its pages resolved and no `text`.
pub(super) async fn rank(
    client: &LogseqClient,
    search: Option<&SemanticSearch>,
    query: &str,
    filters: &Filters,
    left_out: &mut LeftOut<'_>,
    clock: Clock,
) -> Result<Outcome, ToolError> {
    let Some(search) = search else { return Ok(Outcome::Literal(Fallback::not_configured().warning())) };
    let ready = match search.prepare(query).await {
        Ok(ready) => ready,
        Err(fallback) => return Ok(Outcome::Literal(fallback.warning())),
    };
    left_out.ranking = true;

    // The blocks the other filters leave, in hand with their entities, so no second lookup is needed
    let mut candidates: Option<Vec<Value>> = None;
    if filters.has_other_filters() {
        let Some(found) = find(client, filters, left_out).await? else { return Ok(Outcome::Unanswered) };
        candidates = Some(found);
    }
    let candidate_uuids: Option<Vec<BlockUuid>> = candidates.as_ref().map(|blocks| blocks.iter().filter_map(uuid_of).collect());
    if let Some(uuids) = &candidate_uuids {
        if uuids.len() > MAX_CANDIDATE_BLOCKS {
            return Ok(Outcome::Literal(Fallback::new(Cause::TooManyCandidates(uuids.len()), ready.status.clone()).warning()));
        }
    }
    let candidate_count = candidates.as_ref().map(Vec::len);
    let nothing_to_rank = candidate_uuids.as_ref().is_some_and(Vec::is_empty);

    // Memory pages are left out in the index, before the nearest are cut, since it may hold them still (ADR-0047 point 8). Also when the
    // filters leave nothing to rank: the counts in `meta.ranking.index` leave them out too. Not on a `page` the call names, which is read
    let memories = if filters.scope.page.is_none() { left_out.found(client).await? } else { None };
    let ready = match memories {
        Some(memories) => match ready.leaving_out(memories.indexed.clone()).await {
            Ok(ready) => ready,
            Err(fallback) => return Ok(Outcome::Literal(fallback.warning())),
        },
        None => ready,
    };

    let ranking = if nothing_to_rank {
        None
    } else {
        match ready.rank_blocks(candidate_uuids).await {
            Ok(ranking) => Some(ranking),
            Err(fallback) => return Ok(Outcome::Literal(fallback.warning())),
        }
    };

    // Best chunk of each block first, as `Ready::rank` made it: a block anchors several chunks
    let words = ranking.as_ref().map(|ranking| Words { chunks: ranking.keyword_chunks, ignored: ranking.words_ignored, capped: ranking.keywords_capped }).unwrap_or_default();
    let (chunks, complete) = ranking.as_ref().map_or((0, true), |ranking| (ranking.chunks, ranking.complete));
    let mut order_count = ranking.as_ref().map_or(0, |ranking| ranking.order.len());
    let order = ranking.map(|ranking| ranking.order).unwrap_or_default();

    let (blocks, gone) = match candidates {
        Some(found) => {
            let mut by_uuid: HashMap<String, Value> = found.into_iter().filter_map(|block| Some((uuid_of(&block)?.as_str().to_owned(), block))).collect();
            (order.iter().filter_map(|uuid| by_uuid.remove(uuid.as_str())).collect::<Vec<_>>(), 0)
        }
        None => match lookup(client, &order).await? {
            Some(mut found) => {
                let gone = order.len() - found.len();
                // A page the index did not know as a memory (renamed and given a new uuid since the last pass) is told by where its
                // block sits now. Its blocks were not to be ranked, so they are not counted as ranked either
                let held = found.len();
                left_out.remove_from(client, &mut found).await?;
                order_count -= held - found.len();
                (found, gone)
            }
            None => return Ok(Outcome::Unanswered),
        },
    };

    // Filters left blocks and none of them anchors a chunk: an empty list would be silent, so the literal search runs and says why
    if candidate_count.is_some_and(|count| count > 0) && blocks.is_empty() {
        let mut warning = Fallback::new(Cause::NoRankableBlocks(candidate_count.unwrap_or(0)), ready.status.clone()).warning();
        if left_out.is_on() && filters.scope.page.is_some() {
            warning.message.push_str(" If this is a memory page, the index never holds it, so `query` on it is always searched literally.");
        }
        return Ok(Outcome::Literal(warning));
    }

    let mut warnings = Vec::new();
    if ready.is_partial() {
        warnings.push(partial_warning(&ready));
    }
    let mut unlisted = Vec::new();
    if chunks >= RANK_K {
        unlisted.push(format!("only the {RANK_K} nearest chunks are ranked, so less near blocks are not listed"));
    }
    if !complete {
        unlisted.push("the scan of the index stopped at its limit, so a nearer block may exist past it".to_owned());
    }
    if !unlisted.is_empty() {
        warnings.push(ResultWarning::new(LIMITED_CODE, format!("The ranking does not list every block it could: {}. No parameter raises this; narrow with `page`, `links_to` or a period to rank fewer blocks.", unlisted.join("; "))));
    }
    if let Some(matching) = candidate_count.filter(|matching| *matching > blocks.len()) {
        warnings.push(ResultWarning::new(
            NOT_RANKED_CODE,
            format!("{} of the {matching} blocks the filters match are not listed: a block inside a larger indexed chunk, or on a page not indexed yet, has no chunk of its own to rank (and the cap above may leave others out). To list every match, use `text` with the same filters.", matching - blocks.len()),
        ));
    }
    if gone > 0 {
        warnings.push(ResultWarning::new(
            STALE_INDEX_CODE,
            format!("{gone} of the {order_count} ranked blocks are no longer in the graph (the index is older than the graph, or LogSeq has another graph open) and were left out. Repeat the call later, or search with `text`."),
        ));
    }
    let ranking = ranking_object(&ready, blocks.len(), candidate_count, &words, clock);
    Ok(Outcome::Ranked(Ranked { blocks, warnings, ranking }))
}

/// What the search for the chunks that hold every word of the query came to (#790), for `meta.ranking`.
#[derive(Default)]
struct Words {
    /// Chunks fused in (after the other filters).
    chunks: usize,
    /// Words of the query it could not look for.
    ignored: usize,
    /// It stopped at its 200 best matches.
    capped: bool,
}

/// `meta.ranking`: that the list is ranked by relevance, over how many, and what the index held and how old it was.
fn ranking_object(ready: &Ready, ranked: usize, candidates: Option<usize>, words: &Words, clock: Clock) -> Value {
    let mut index = serde_json::Map::new();
    index.insert("state".into(), json!(match ready.status.state {
        State::Indexing => "indexing",
        State::OtherWriter => "kept by another server",
        _ => "idle",
    }));
    index.insert("pagesIndexed".into(), json!(ready.coverage.pages));
    if let Some(total) = ready.status.pages_total {
        index.insert("pagesCounted".into(), json!(total));
    }
    index.insert("chunks".into(), json!(ready.coverage.chunks));
    // Never "fresh": how long since the last pass finished, which is what a reader can judge it by (ADR-0040, Consequences)
    index.insert("ageSeconds".into(), ready.coverage.last_reconciled_ms.map_or(Value::Null, |at| json!((clock.now_ms() - at).max(0) / 1000)));
    let mut object = serde_json::Map::new();
    object.insert("by".into(), json!("relevance"));
    object.insert("k".into(), json!(RANK_K));
    object.insert("ranked".into(), json!(ranked));
    if let Some(candidates) = candidates {
        object.insert("candidates".into(), json!(candidates));
    }
    // What the words of the query did, said only when they did something or could not (#790): a question that no chunk holds every word of says nothing
    if words.chunks > 0 {
        object.insert("keywordChunks".into(), json!(words.chunks));
    }
    if words.ignored > 0 {
        object.insert("keywordWordsIgnored".into(), json!(words.ignored));
    }
    if words.capped {
        object.insert("keywordsCapped".into(), json!(true));
    }
    object.insert("index".into(), Value::Object(index));
    Value::Object(object)
}

/// The blocks of the ranked hits, nearest first, as found in the graph: one query. `None` when LogSeq answers `null`. A block the graph
/// no longer has is left out, and the caller counts it.
async fn lookup(client: &LogseqClient, order: &[BlockUuid]) -> Result<Option<Vec<Value>>, ToolError> {
    if order.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let query = queries::blocks_by_uuids(order);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let Some(found) = wire::hits(&answer, false)? else { return Ok(None) };
    let mut by_uuid: HashMap<String, Value> = found.into_iter().filter_map(|block| Some((uuid_of(&block)?.as_str().to_owned(), block))).collect();
    Ok(Some(order.iter().filter_map(|uuid| by_uuid.remove(uuid.as_str())).collect()))
}

/// A block's uuid, if it has one that is well formed.
fn uuid_of(block: &Value) -> Option<BlockUuid> {
    block.get("uuid").and_then(Value::as_str).and_then(|uuid| BlockUuid::parse(uuid).ok())
}
