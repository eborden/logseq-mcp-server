//! `query` on `logseq_find_blocks` (#789, ADR-0040 point 6) through its `call`, against a mock LogSeq on a local port and an index built in a
//! scratch directory with the fake embedder: what a ranked search costs (no LogSeq call beyond a literal one's), how the other filters
//! combine with ranking, how each cause of a fallback reads, how a ranked list pages, and what a stale cursor says.
//!
//! No model, no network beyond 127.0.0.1, and every page, block and word here is made up (BR-0001).

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{MockLogseq, client, methods, mock_logseq_answering, uuid};
use logseq_mcp_server::dates::Clock;
use logseq_mcp_server::edn::BlockUuid;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::memory::Namespace;
use logseq_mcp_server::semantic::chunker::CHUNKER_VERSION;
use logseq_mcp_server::semantic::config::SemanticConfig;
use logseq_mcp_server::semantic::embedder::{Embedder, FakeEmbedder};
use logseq_mcp_server::semantic::search::SemanticSearch;
use logseq_mcp_server::semantic::status::{IndexSite, PassEnd, State, StatusCell, Unavailable};
use logseq_mcp_server::semantic::store::{Chunk, ContentHash, GraphId, IndexPath, IndexReader, IndexWriter, Manifest, PageLabel, PageRecord, PageSignal, PageUuid, WriterOptions};
use logseq_mcp_server::snapshots::Snapshots;
use logseq_mcp_server::tools::find_blocks;
use serde_json::{Value, json};

const NOW: Clock = Clock::Fixed(1_741_750_200_000);
const DATALOG: &str = "logseq.DB.datascriptQuery";
const DIMENSION: usize = 64;

// ---- a made-up graph and the LogSeq that holds it ----

#[derive(Clone)]
struct Block {
    id: i64,
    content: String,
    page: i64,
    /// Has the property `status` with the value `doing`
    doing: bool,
}

type Graph = Arc<Mutex<Vec<Block>>>;

fn block(id: i64, page: i64, content: &str, doing: bool) -> Block {
    Block { id, content: content.to_owned(), page, doing }
}

fn row(block: &Block) -> Value {
    json!([{"id": block.id, "uuid": uuid(block.id), "content": block.content,
            "page": {"id": block.page, "name": format!("page {}", block.page), "original-name": format!("Page {}", block.page)}}])
}

/// What LogSeq answers: by the shape of the query, as the finder asks it. The hits of a literal `text` search are the blocks whose content
/// holds the phrase (case-insensitive), the property search (`value` or `any_of`) the `doing` ones, a lookup of uuids the blocks with those uuids.
fn answer(graph: &Graph, request: &Value) -> Value {
    let query = request["args"][0].as_str().unwrap_or_default();
    let blocks = graph.lock().unwrap();
    if query.contains("#uuid") {
        Value::Array(blocks.iter().filter(|block| query.contains(&uuid(block.id))).map(row).collect())
    } else if query.contains("?items") {
        // `any_of`: its item pattern is a `re-pattern` too, so it is told apart before a `text` search
        Value::Array(blocks.iter().filter(|block| block.doing).map(row).collect())
    } else if query.contains("re-pattern") {
        let input = request["args"][request["args"].as_array().unwrap().len() - 1].as_str().unwrap_or_default();
        let phrase = input.trim_matches('"').trim_start_matches("(?i)").replace('\\', "").to_lowercase();
        Value::Array(blocks.iter().filter(|block| block.content.to_lowercase().contains(&phrase)).map(row).collect())
    } else if query.contains(":block/properties") {
        Value::Array(blocks.iter().filter(|block| block.doing).map(row).collect())
    } else if query.starts_with("[:find (pull ?p [*])") {
        let mut pages: Vec<i64> = blocks.iter().map(|block| block.page).collect();
        pages.sort_unstable();
        pages.dedup();
        Value::Array(pages.into_iter().map(|id| json!([{"id": id, "name": format!("page {id}"), "original-name": format!("Page {id}")}])).collect())
    } else {
        Value::Null
    }
}

async fn logseq_holding(graph: &Graph) -> MockLogseq {
    let graph = Arc::clone(graph);
    mock_logseq_answering(move |request| answer(&graph, request)).await
}

fn graph_of(blocks: Vec<Block>) -> Graph {
    Arc::new(Mutex::new(blocks))
}

/// Count of requests that were a search (not a page lookup).
fn lookups(logseq: &MockLogseq) -> usize {
    logseq.seen.lock().unwrap().iter().filter(|request| request["args"][0].as_str().is_some_and(|query| query.starts_with("[:find (pull ?b"))).count()
}

// ---- an index in a scratch directory ----

static DIRS: AtomicU32 = AtomicU32::new(0);

struct Index {
    dir: PathBuf,
    path: IndexPath,
    status: Arc<StatusCell>,
    pages: u64,
    chunks: u64,
}

impl Drop for Index {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fake() -> FakeEmbedder {
    FakeEmbedder::new(NonZeroUsize::new(DIMENSION).unwrap())
}

fn manifest(graph: &str) -> Manifest {
    Manifest { embedder: fake().identity(), chunker_version: CHUNKER_VERSION, graph: GraphId::parse(graph).unwrap() }
}

fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

fn page_uuid(page: i64) -> PageUuid {
    PageUuid::parse(&format!("11111111-0000-4000-8000-{page:012}")).unwrap()
}

/// An index of the blocks `(id, page, text)` made for graph `graph`, one chunk each, with a status that says a pass finished.
async fn index_of(blocks: &[(i64, i64, &str)], graph: &str) -> Index {
    index_built(blocks, graph, true).await
}

/// The same, and when `reconciled` is false, as a writer that was killed before its first pass finished leaves it: the pages are in, and the
/// store's `last_reconciled_ms` was never set.
async fn index_built(blocks: &[(i64, i64, &str)], graph: &str, reconciled: bool) -> Index {
    let dir = std::env::temp_dir().join(format!("logseq-mcp-query-{}-{}", std::process::id(), DIRS.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let path = IndexPath::parse(&dir.join("semantic-index.sqlite"), &[]).unwrap();
    let (writer, _) = IndexWriter::open(&path, &manifest(graph), &WriterOptions::default()).unwrap();
    let mut pages: Vec<i64> = blocks.iter().map(|(_, page, _)| *page).collect();
    pages.sort_unstable();
    pages.dedup();
    for page in &pages {
        let mut chunks = Vec::new();
        for (id, _, text) in blocks.iter().filter(|(_, p, _)| p == page) {
            let vector = fake().embed_documents(&[(*text).to_owned()]).await.unwrap().remove(0);
            chunks.push(Chunk::new(BlockUuid::parse(&uuid(*id)).unwrap(), ContentHash::parse(&format!("{:016x}", fnv(text))).unwrap(), text, vector).unwrap());
        }
        let record = PageRecord::new(page_uuid(*page), PageLabel::new(&format!("made up page {page}")).unwrap(), PageSignal::parse("s").unwrap(), ContentHash::parse(&format!("{:016x}", fnv("page"))).unwrap(), chunks).unwrap();
        writer.replace_page(&record).unwrap();
    }
    if reconciled {
        writer.mark_reconciled().unwrap();
    }
    drop(writer);
    let (pages, chunks) = (pages.len() as u64, blocks.len() as u64);
    let mut index = Index { dir, path, status: Arc::new(StatusCell::new()), pages, chunks };
    index.status = index.staged_for(graph, |_| {});
    index
}

impl Index {
    /// A status a pass that finished leaves, changed by `change`, with the index placed as the reconciler of `graph` would place it.
    fn staged_for(&self, graph: &str, change: impl FnOnce(&mut logseq_mcp_server::semantic::status::IndexStatus)) -> Arc<StatusCell> {
        let site = IndexSite { path: self.path.clone(), graph: GraphId::parse(graph).unwrap() };
        let (pages, chunks) = (self.pages, self.chunks);
        Arc::new(StatusCell::staged(Some(site), |s| {
            s.state = State::Idle;
            s.pages_total = Some(pages);
            s.pages_indexed = pages;
            s.chunks = chunks;
            s.last_pass = Some(PassEnd::Finished);
            change(s);
        }))
    }

    /// A search whose status the reconciler would have left changed by `change`.
    fn search_staged(&self, change: impl FnOnce(&mut logseq_mcp_server::semantic::status::IndexStatus)) -> SemanticSearch {
        SemanticSearch::with_embedder(self.staged_for("graph alpha", change), fake())
    }

    fn search(&self) -> SemanticSearch {
        SemanticSearch::with_embedder(Arc::clone(&self.status), fake())
    }

    /// The instant a page of the index says it was last reconciled, plus `after_ms`: the clock to read its age against.
    fn clock_after(&self, after_ms: i64) -> Clock {
        let reader = IndexReader::open(&self.path, &manifest("graph alpha"), Duration::from_secs(5)).unwrap();
        Clock::Fixed(reader.coverage().unwrap().last_reconciled_ms.unwrap() + after_ms)
    }
}

/// The ids of the blocks in the order the store ranks `query` over the whole index or over `only` (its own order is the one under test, not
/// its arithmetic: vectors are kept in half precision, so a tie or a near tie is the store's to break), nearest first, with the chunks that
/// hold every word of the query fused in as the tool does (#790), each block once.
async fn ranked(index: &Index, query: &str, only: Option<&[i64]>) -> Vec<i64> {
    let vector = fake().embed_query(query).await.unwrap();
    let reader = IndexReader::open(&index.path, &manifest("graph alpha"), Duration::from_secs(5)).unwrap();
    let hits = match only {
        Some(only) => reader.top_k_in_blocks(&vector, 200, &only.iter().map(|id| BlockUuid::parse(&uuid(*id)).unwrap()).collect::<Vec<_>>()).unwrap().hits,
        None => reader.top_k(&vector, 200, None).unwrap().hits,
    };
    let by_meaning: Vec<(String, String)> = hits.iter().map(|hit| (hit.block.as_str().to_owned(), hit.hash.as_str().to_owned())).collect();
    let by_words: Vec<(String, String)> = reader
        .keywords_every_word(query, 200)
        .unwrap()
        .hits
        .iter()
        .filter(|hit| only.is_none_or(|only| only.iter().any(|id| uuid(*id) == hit.block.as_str())))
        .map(|hit| (hit.block.as_str().to_owned(), hit.hash.as_str().to_owned()))
        .collect();
    let fused = logseq_mcp_server::semantic::fusion::reciprocal_rank_fusion(&[&by_meaning, &by_words], logseq_mcp_server::semantic::fusion::RRF_K);
    let mut seen = std::collections::HashSet::new();
    fused.iter().filter(|(block, _)| seen.insert(block.clone())).map(|(block, _)| block.rsplit('-').next().unwrap().parse::<i64>().unwrap()).collect()
}

fn arguments(value: Value) -> Option<rmcp::model::JsonObject> {
    value.as_object().cloned()
}

async fn call_at(clock: Clock, logseq: &MockLogseq, snapshots: &Snapshots, search: Option<&SemanticSearch>, args: Value) -> Result<(Vec<Value>, Value), ToolError> {
    let result = find_blocks::call_with(&client(logseq), true, clock, snapshots, search, None, arguments(args)).await?;
    let content = serde_json::to_value(&result).unwrap()["content"].clone();
    let results = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    let meta = serde_json::from_str::<Value>(content[1]["text"].as_str().unwrap()).unwrap()["meta"].clone();
    Ok((results, meta))
}

async fn call(logseq: &MockLogseq, snapshots: &Snapshots, search: Option<&SemanticSearch>, args: Value) -> Result<(Vec<Value>, Value), ToolError> {
    call_at(NOW, logseq, snapshots, search, args).await
}

fn snapshots() -> Snapshots {
    Snapshots::new(1_760_000_000_000)
}

fn ids(results: &[Value]) -> Vec<String> {
    results.iter().map(|hit| hit["uuid"].as_str().unwrap().to_owned()).collect()
}

fn codes(meta: &Value) -> Vec<String> {
    meta["warnings"].as_array().unwrap().iter().map(|warning| warning["code"].as_str().unwrap().to_owned()).collect()
}

fn warning_count(meta: &Value, code: &str) -> usize {
    meta["warnings"].as_array().unwrap().iter().filter(|warning| warning["code"] == code).count()
}

fn warning<'a>(meta: &'a Value, code: &str) -> &'a Value {
    meta["warnings"].as_array().unwrap().iter().find(|warning| warning["code"] == code).unwrap_or_else(|| panic!("no {code} warning in {meta}"))
}

/// The blocks of the main fixture: five on three pages, one `doing`. The nearest to "importer crashes" is block 1.
const BLOCKS: &[(i64, i64, &str, bool)] = &[
    (1, 5, "the importer crashes on large files", false),
    (2, 5, "buy oat milk and fresh bread", true),
    (3, 6, "importer retry logic for failed files", true),
    (4, 6, "garden tomatoes need watering every morning", false),
    (5, 7, "it crashes when the importer reads files", true),
];

fn main_graph() -> Graph {
    graph_of(BLOCKS.iter().map(|(id, page, text, doing)| block(*id, *page, text, *doing)).collect())
}

async fn main_index() -> Index {
    main_index_built(true).await
}

/// The main fixture's index, with or without a finished pass recorded in the store (see [`index_built`]).
async fn main_index_built(reconciled: bool) -> Index {
    let blocks: Vec<(i64, i64, &str)> = BLOCKS.iter().map(|(id, page, text, _)| (*id, *page, *text)).collect();
    index_built(&blocks, "graph alpha", reconciled).await
}

// ---- text and query are two ways to find, and a call has one ----

#[tokio::test]
async fn text_and_query_together_are_refused_naming_both_before_any_call() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    let search = index.search();
    let error = call(&logseq, &snapshots(), Some(&search), json!({"text": "importer", "query": "why does it crash"})).await.unwrap_err();
    let message = error.to_string();
    assert!(matches!(error, ToolError::InvalidParameter(_)), "{message}");
    assert!(message.contains("text") && message.contains("query"), "{message}");
    assert!(methods(&logseq).is_empty(), "refused before any LogSeq call");
    // an empty text filters nothing, so it is no second way
    let (results, _) = call(&logseq, &snapshots(), Some(&search), json!({"text": "", "query": "importer crashes"})).await.unwrap();
    assert!(!results.is_empty());
}

// ---- a ranked search ----

#[tokio::test]
async fn a_query_ranks_the_whole_index_in_one_call_the_calls_a_literal_search_makes() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    let search = index.search();
    let clock = index.clock_after(90_000);

    let (results, meta) = call_at(clock, &logseq, &snapshots(), Some(&search), json!({"query": "importer crashes on files"})).await.unwrap();
    let expected = ranked(&index, "importer crashes on files", None).await;
    assert_eq!(ids(&results), expected.iter().map(|id| uuid(*id)).collect::<Vec<_>>(), "every indexed block, nearest first");
    assert_eq!(expected[0], 1);
    assert_eq!(methods(&logseq), [DATALOG], "one call: the lookup of the ranked blocks");
    assert_eq!(lookups(&logseq), 1);

    // the same block shape as a literal search's hit
    let literal_logseq = logseq_holding(&main_graph()).await;
    let (literal, _) = call(&literal_logseq, &snapshots(), None, json!({"text": "importer crashes"})).await.unwrap();
    assert_eq!(literal[0].as_object().unwrap().keys().collect::<Vec<_>>(), results[0].as_object().unwrap().keys().collect::<Vec<_>>());
    assert_eq!(methods(&literal_logseq).len(), methods(&logseq).len(), "a ranked search makes no call beyond a literal one's");

    // the meta says it is ranked by relevance, and what the index held and how old it was
    let ranking = &meta["ranking"];
    assert_eq!((ranking["by"].clone(), ranking["k"].clone(), ranking["ranked"].clone()), (json!("relevance"), json!(200), json!(5)));
    assert!(ranking.get("candidates").is_none(), "no other filter, so no candidates");
    assert_eq!(ranking["index"], json!({"state": "idle", "pagesIndexed": 3, "pagesCounted": 3, "chunks": 5, "ageSeconds": 90}));
    assert_eq!(meta["totals"]["matches"], 5);
    assert_eq!(codes(&meta), Vec::<String>::new(), "a complete index and a short list: nothing to warn of");
    assert_eq!(meta["hasMore"], false);
}

#[tokio::test]
async fn a_ranked_search_with_context_adds_the_one_page_lookup_of_a_literal_one() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    let search = index.search();
    let (results, _) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes", "include_context": true})).await.unwrap();
    assert_eq!(methods(&logseq), [DATALOG, DATALOG]);
    assert!(results.iter().all(|hit| hit["context"]["page"]["originalName"].is_string()));
}

#[tokio::test]
async fn the_other_filters_are_applied_first_and_the_ranking_is_over_what_they_leave() {
    // Block 1 is the nearest to the query overall, and is not `doing`: a top-K taken before the filter would have to drop it, and
    // a filter that is applied first never has it. The ranking is over blocks 2, 3 and 5 exactly.
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    let search = index.search();
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes on files", "property": "status", "value": "doing"})).await.unwrap();
    let expected = ranked(&index, "importer crashes on files", Some(&[2, 3, 5])).await;
    assert_eq!(expected.len(), 3);
    assert_eq!(ids(&results), expected.iter().map(|id| uuid(*id)).collect::<Vec<_>>());
    assert!(!ids(&results).contains(&uuid(1)));
    assert_eq!(methods(&logseq), [DATALOG], "the one filtered list is the only call, and it holds the blocks already");
    assert_eq!((meta["ranking"]["ranked"].clone(), meta["ranking"]["candidates"].clone()), (json!(3), json!(3)));
    assert_eq!(meta["totals"]["matches"], 3);
}

/// The answer to the memory-pages query: page 6 is the one memory
fn memory_page_six() -> Value {
    json!([[{"id": 6, "uuid": "00000000-0000-4000-8000-000000000006", "name": "agent/memories/field notes", "properties": {"agent-memory": true}}]])
}

#[tokio::test]
async fn with_the_memory_tools_on_a_filtered_ranking_holds_no_block_of_a_memory_page() {
    // Page 6 (block 3 of the `doing` blocks 2, 3 and 5) is a memory: the filtered list loses it before it is ranked
    let graph = main_graph();
    let logseq = mock_logseq_answering(move |request| {
        if request["args"][0].as_str().is_some_and(|query| query.contains("clojure.string/starts-with?")) {
            memory_page_six()
        } else {
            answer(&graph, request)
        }
    })
    .await;
    let index = main_index().await;
    let search = index.search();
    let args = arguments(json!({"query": "importer crashes on files", "property": "status", "value": "doing"}));
    let result = find_blocks::call_with(&client(&logseq), false, NOW, &snapshots(), Some(&search), Some(&Namespace::default()), args).await.unwrap();
    let content = serde_json::to_value(&result).unwrap()["content"].clone();
    let results: Vec<Value> = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    let meta = serde_json::from_str::<Value>(content[1]["text"].as_str().unwrap()).unwrap()["meta"].clone();

    let expected = ranked(&index, "importer crashes on files", Some(&[2, 5])).await;
    assert_eq!(ids(&results), expected.iter().map(|id| uuid(*id)).collect::<Vec<_>>());
    assert_eq!((meta["ranking"]["candidates"].clone(), meta["totals"]["matches"].clone()), (json!(2), json!(2)));
    assert_eq!(codes(&meta), Vec::<String>::new(), "leaving memory pages out warns of nothing");
    assert_eq!(methods(&logseq), [DATALOG, DATALOG]);
}

#[tokio::test]
async fn a_fallback_to_the_literal_search_asks_which_pages_are_memories_once() {
    // The index holds none of the `doing` blocks, so the filtered list is read, found unrankable, and the literal search runs
    let graph = main_graph();
    let logseq = mock_logseq_answering(move |request| {
        if request["args"][0].as_str().is_some_and(|query| query.contains("clojure.string/starts-with?")) {
            memory_page_six()
        } else {
            answer(&graph, request)
        }
    })
    .await;
    let index = index_of(&[(1, 5, "the importer crashes on large files"), (4, 6, "garden tomatoes need watering every morning")], "graph alpha").await;
    let search = index.search();
    let args = arguments(json!({"query": "importer", "property": "status", "value": "doing"}));
    let result = find_blocks::call_with(&client(&logseq), false, NOW, &snapshots(), Some(&search), Some(&Namespace::default()), args).await.unwrap();
    let content = serde_json::to_value(&result).unwrap()["content"].clone();
    let results: Vec<Value> = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    let meta = serde_json::from_str::<Value>(content[1]["text"].as_str().unwrap()).unwrap()["meta"].clone();

    assert_eq!(codes(&meta), ["semantic_unavailable"]);
    // block 3, on the memory page, is in neither search's answer
    assert_eq!(ids(&results), [uuid(5), uuid(1)]);
    let asked: Vec<bool> = logseq.seen.lock().unwrap().iter().map(|request| request["args"][0].as_str().unwrap().contains("starts-with?")).collect();
    assert_eq!(asked, [false, true, false], "the filtered list, the memory pages once, the literal search");
}

#[tokio::test]
async fn any_of_is_applied_before_the_ranking_and_stays_on_every_page_of_its_cursor() {
    // The mock answers a property search with the `doing` blocks (2, 3 and 5); block 1, the nearest to the query, has no such property.
    let filtered = json!({"property": "status", "any_of": ["doing", "waiting"]});
    let ranked_args = json!({"query": "importer crashes on files", "property": "status", "any_of": ["doing", "waiting"], "limit": 2});

    // the search a literal call with the same filter makes, which is the one a ranked call has to make too
    let literal_logseq = logseq_holding(&main_graph()).await;
    call(&literal_logseq, &snapshots(), None, filtered).await.unwrap();
    let search_sent = literal_logseq.seen.lock().unwrap()[0]["args"].clone();

    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    let search = index.search();
    let pages = snapshots();
    let expected: Vec<String> = ranked(&index, "importer crashes on files", Some(&[2, 3, 5])).await.iter().map(|id| uuid(*id)).collect();
    assert_eq!(expected.len(), 3);

    let (first, meta) = call(&logseq, &pages, Some(&search), ranked_args.clone()).await.unwrap();
    assert_eq!(ids(&first), expected[..2]);
    assert_eq!((meta["ranking"]["candidates"].clone(), meta["totals"]["matches"].clone(), meta["hasMore"].clone()), (json!(3), json!(3), json!(true)));
    assert_eq!(logseq.seen.lock().unwrap()[0]["args"], search_sent, "the any_of filter is in the query the ranking reads");

    let token = cursor_of(&meta);
    let (second, meta) = call(&logseq, &pages, Some(&search), json!({"cursor": token.clone()})).await.unwrap();
    assert_eq!(ids(&second), expected[2..]);
    assert_eq!(meta["hasMore"], false);
    assert_eq!(methods(&logseq), [DATALOG], "the second page is read from the snapshot");

    // with the snapshot gone, the cursor's own arguments rebuild the list, any_of among them
    let (rebuilt, _) = call(&logseq, &snapshots(), Some(&search), json!({"cursor": token})).await.unwrap();
    assert_eq!(ids(&rebuilt), expected[2..]);
    assert_eq!(logseq.seen.lock().unwrap()[1]["args"], search_sent);
}

#[tokio::test]
async fn filters_that_match_nothing_rank_nothing_and_say_no_block_matches_and_the_index_is_not_asked() {
    let graph = graph_of(vec![block(1, 5, "the importer crashes on large files", false)]);
    let logseq = logseq_holding(&graph).await;
    let index = main_index().await;
    let search = index.search();
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer", "property": "status", "value": "doing"})).await.unwrap();
    assert!(results.is_empty());
    assert_eq!((meta["ranking"]["ranked"].clone(), meta["ranking"]["candidates"].clone(), meta["totals"]["matches"].clone()), (json!(0), json!(0), json!(0)));
}

#[tokio::test]
async fn a_ranking_over_the_cap_says_how_many_chunks_it_ranks() {
    let many: Vec<(i64, i64, String)> = (1..=205).map(|n| (n, 5, format!("shared topic word{n}"))).collect();
    let borrowed: Vec<(i64, i64, &str)> = many.iter().map(|(id, page, text)| (*id, *page, text.as_str())).collect();
    let index = index_of(&borrowed, "graph alpha").await;
    let graph = graph_of(many.iter().map(|(id, page, text)| block(*id, *page, text, false)).collect());
    let logseq = logseq_holding(&graph).await;
    let search = index.search();
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "shared topic", "limit": 500})).await.unwrap();
    assert_eq!(results.len(), 200);
    assert_eq!((meta["ranking"]["k"].clone(), meta["ranking"]["ranked"].clone()), (json!(200), json!(200)));
    let limited = warning(&meta, "ranking_limited");
    assert!(limited["message"].as_str().unwrap().contains("200 nearest chunks"), "{limited}");
    assert!(limited.get("howToFetchAll").is_none(), "no parameter raises it");
    assert_eq!(meta["hasMore"], false);
}

// ---- a ranking over an index that is not whole ----

#[tokio::test]
async fn a_partial_index_still_ranks_and_says_how_much_of_the_graph_it_holds() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    let search = index.search_staged(|s| {
        s.state = State::Indexing;
        s.pages_total = Some(12);
        s.pages_indexed = 3;
    });
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes"})).await.unwrap();
    assert_eq!(results.len(), 5, "what is indexed is ranked");
    let partial = warning(&meta, "index_partial");
    let message = partial["message"].as_str().unwrap();
    assert!(message.contains("3 of 12 pages") && message.contains("25%") && message.contains("still indexing"), "{message}");
    assert_eq!(meta["ranking"]["index"]["state"], "indexing");
}

/// What a process that did not build the index knows of it (#821): another server process holds the lease, so it has no listing count and no pass.
fn a_reader(s: &mut logseq_mcp_server::semantic::status::IndexStatus) {
    s.state = State::OtherWriter;
    s.pages_total = None;
    s.pages_indexed = 0;
    s.chunks = 0;
    s.last_pass = None;
}

#[tokio::test]
async fn a_reader_of_an_index_no_pass_has_finished_says_it_is_partial_and_does_not_make_up_a_total() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index_built(false).await;
    let search = index.search_staged(a_reader);
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes"})).await.unwrap();
    assert_eq!(results.len(), 5, "what is indexed is ranked");
    let message = warning(&meta, "index_partial")["message"].as_str().unwrap().to_owned();
    assert!(message.starts_with("The semantic index is partial: 3 pages are indexed, and how many the graph has is not known"), "{message}");
    assert!(message.contains("no indexing pass has finished") && message.contains("Another server process is building it"), "{message}");
    assert!(!message.contains(" of 3 pages") && !message.contains('%'), "no total or share is invented: {message}");
    let index_object = &meta["ranking"]["index"];
    assert_eq!(index_object["state"], "kept by another server");
    assert_eq!(index_object["pagesIndexed"], 3);
    assert!(index_object.get("pagesCounted").is_none(), "{index_object}");
    assert_eq!(index_object["ageSeconds"], Value::Null);
    assert_eq!(warning_count(&meta, "index_partial"), 1);
}

#[tokio::test]
async fn a_completed_index_is_never_partial_for_a_reader_or_for_the_process_that_built_it() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;

    // a second server process reading an index a pass finished: it has no status of its own to say so, and the store does
    let (_, meta) = call(&logseq, &snapshots(), Some(&index.search_staged(a_reader)), json!({"query": "importer crashes"})).await.unwrap();
    assert_eq!(warning_count(&meta, "index_partial"), 0, "{meta}");
    assert_eq!(meta["ranking"]["index"]["state"], "kept by another server");
    assert!(meta["ranking"]["index"]["ageSeconds"].is_number());

    // the process that built it, idle after its pass
    let (_, meta) = call(&logseq, &snapshots(), Some(&index.search()), json!({"query": "importer crashes"})).await.unwrap();
    assert_eq!(warning_count(&meta, "index_partial"), 0, "{meta}");
}

#[tokio::test]
async fn ready_is_partial_exactly_when_the_store_has_no_finished_pass_or_the_status_says_so() {
    for (reconciled, change, partial) in [
        (false, a_reader as fn(&mut logseq_mcp_server::semantic::status::IndexStatus), true),
        (true, a_reader, false),
        // a status that sees nothing wrong does not hide an index no pass finished
        (false, |_: &mut logseq_mcp_server::semantic::status::IndexStatus| {}, true),
        (true, |_: &mut logseq_mcp_server::semantic::status::IndexStatus| {}, false),
        // and the status still says what the store can't: this process's first pass is still running
        (true, |s: &mut logseq_mcp_server::semantic::status::IndexStatus| {
            s.state = State::Indexing;
            s.last_pass = None;
        }, true),
        // A periodic pass (#828) over an index an earlier pass finished is the index being brought up to date: not partial because it runs...
        (true, |s: &mut logseq_mcp_server::semantic::status::IndexStatus| {
            s.state = State::Indexing;
            s.last_pass = Some(PassEnd::Finished);
        }, false),
        // ...unless the pages it counts are not all in yet, or the pass before it stopped, or the store has no finished pass to show for it
        (true, |s: &mut logseq_mcp_server::semantic::status::IndexStatus| {
            s.state = State::Indexing;
            s.last_pass = Some(PassEnd::Finished);
            s.pages_total = Some(12);
            s.pages_indexed = 3;
        }, true),
        (true, |s: &mut logseq_mcp_server::semantic::status::IndexStatus| {
            s.state = State::Indexing;
            s.last_pass = Some(PassEnd::Stopped(Unavailable::LogSeq));
        }, true),
        (false, |s: &mut logseq_mcp_server::semantic::status::IndexStatus| {
            s.state = State::Indexing;
            s.last_pass = Some(PassEnd::Finished);
        }, true),
    ] {
        let index = main_index_built(reconciled).await;
        let search = index.search_staged(change);
        let ready = search.prepare("importer crashes").await.unwrap();
        assert_eq!(ready.is_partial(), partial, "reconciled: {reconciled}, status: {:?}", ready.status);
        assert_eq!(ready.coverage.last_reconciled_ms.is_some(), reconciled);
    }
}

#[tokio::test]
async fn the_partial_warning_for_a_reader_names_the_other_process_and_never_a_total() {
    let index = main_index_built(false).await;
    let ready = index.search_staged(a_reader).prepare("importer crashes").await.unwrap();
    let warning = logseq_mcp_server::semantic::search::partial_warning(&ready);
    assert_eq!(warning.code, "index_partial");
    assert_eq!(
        warning.message,
        "The semantic index is partial: 3 pages are indexed, and how many the graph has is not known: no indexing pass has finished on this index, so blocks on the other pages can't appear in this ranking. A repeat of this call may give another list while the index is built. Another server process is building it; try again later for the rest."
    );

    // the process that is indexing it itself, before its listing is counted: the same truth, in its own words
    let ready = index.search_staged(|s| {
        s.state = State::Indexing;
        s.pages_total = None;
        s.last_pass = None;
    }).prepare("importer crashes").await.unwrap();
    let message = logseq_mcp_server::semantic::search::partial_warning(&ready).message;
    assert!(message.contains("how many the graph has is not known") && message.contains("The server is still indexing") && !message.contains("Another server process"), "{message}");
}

#[tokio::test]
async fn a_pass_that_stopped_is_read_from_the_status_and_its_reason_is_in_the_warning() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    let search = index.search_staged(|s| {
        s.pages_total = Some(9);
        s.last_pass = Some(PassEnd::Stopped(Unavailable::Embedder));
    });
    let (_, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes"})).await.unwrap();
    let message = warning(&meta, "index_partial")["message"].as_str().unwrap().to_owned();
    assert!(message.contains("The last indexing pass stopped: the embedding endpoint did not answer in a way this server can use"), "{message}");
    assert!(message.contains("The server tries again at its next pass, within about 15 minutes, and no restart is needed."), "{message}");
    assert!(!message.contains("next server start"), "{message}");
}

#[tokio::test]
async fn a_pass_stopped_by_another_open_graph_goes_on_only_when_that_graph_is_open_again() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    let search = index.search_staged(|s| {
        s.pages_total = Some(9);
        s.last_pass = Some(PassEnd::Stopped(Unavailable::OtherGraph));
    });
    let (_, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes"})).await.unwrap();
    let message = warning(&meta, "index_partial")["message"].as_str().unwrap().to_owned();
    assert!(
        message.contains("The last indexing pass stopped: LogSeq has another graph open than the one the index is for, so the index is left as it is. The server tries again at its next pass, within about 15 minutes, and goes on once the graph the index is for is open again; to index the graph that is open now, the user restarts the server."),
        "{message}"
    );
    assert!(!message.contains("no restart is needed"), "it holds only if the user switches back: {message}");
}

#[tokio::test]
async fn while_the_index_is_rebuilt_for_a_new_model_a_query_asks_the_endpoint_nothing_and_says_to_retry() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    // An endpoint with nothing listening: a search that asked it anything would say it is not reachable.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    // The server that found the change (resting, or building), and one that waits for another to build.
    for state in [State::Idle, State::Indexing, State::OtherWriter] {
        let status = index.staged_for("graph alpha", |s| {
            s.state = state;
            s.model_changed = true;
            s.last_pass = Some(PassEnd::Stopped(Unavailable::OtherModel));
        });
        let search = SemanticSearch::new(endpoint_config(&dead), status);
        let (results, message) = fell_back(&logseq, Some(&search)).await;
        assert_eq!(ids(&results), [uuid(1)], "the literal results, never an error");
        assert_eq!(
            message,
            "The embedding model changed, so the semantic index is being rebuilt. `query` was searched literally as the exact phrase instead, so synonyms and related words are not found. Try `query` again later. If this stays, the server's stderr says why the new model can't be connected.",
            "{state:?}"
        );
    }
}

#[tokio::test]
async fn a_reconciler_that_cannot_run_is_said_before_a_changed_model() {
    let logseq = logseq_holding(&main_graph()).await;
    let status = Arc::new(StatusCell::staged(None, |s| {
        s.state = State::Unavailable(Unavailable::Index);
        s.model_changed = true;
    }));
    let search = SemanticSearch::with_embedder(status, fake());
    let (_, message) = fell_back(&logseq, Some(&search)).await;
    assert!(message.starts_with("Semantic search is unavailable: the semantic index file can't be opened."), "{message}");
}

#[tokio::test]
async fn a_writer_that_ended_asks_for_a_restart() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;
    let search = index.search_staged(|s| {
        s.pages_total = Some(9);
        s.last_pass = Some(PassEnd::Stopped(Unavailable::WriterStopped));
    });
    let (_, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes"})).await.unwrap();
    let message = warning(&meta, "index_partial")["message"].as_str().unwrap().to_owned();
    assert!(message.contains("It is finished on the next server start."), "{message}");
}

#[tokio::test]
async fn a_ranked_block_the_graph_no_longer_has_is_counted_and_left_out() {
    let graph = main_graph();
    graph.lock().unwrap().retain(|block| block.id != 1);
    let logseq = logseq_holding(&graph).await;
    let index = main_index().await;
    let search = index.search();
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes on files"})).await.unwrap();
    assert_eq!(results.len(), 4);
    assert!(!ids(&results).contains(&uuid(1)));
    let stale = warning(&meta, "index_stale")["message"].as_str().unwrap().to_owned();
    assert!(stale.starts_with("1 of the 5 ranked blocks are no longer in the graph"), "{stale}");
}

// ---- the fallback, for each cause ----

/// A call that must have fallen back: the literal results (the exact phrase), one `semantic_unavailable` warning, and the message.
async fn fell_back(logseq: &MockLogseq, search: Option<&SemanticSearch>) -> (Vec<Value>, String) {
    let (results, meta) = call(logseq, &snapshots(), search, json!({"query": "importer crashes"})).await.unwrap();
    assert!(meta.get("ranking").is_none(), "a literal result is not said to be ranked");
    assert_eq!(codes(&meta), ["semantic_unavailable"], "{meta}");
    let message = warning(&meta, "semantic_unavailable")["message"].as_str().unwrap().to_owned();
    assert!(message.contains("`query` was searched literally as the exact phrase instead"), "{message}");
    (results, message)
}

#[tokio::test]
async fn with_no_semantic_search_configured_a_query_is_searched_as_the_exact_phrase_and_says_how_to_turn_it_on() {
    let logseq = logseq_holding(&main_graph()).await;
    let (results, message) = fell_back(&logseq, None).await;
    assert_eq!(ids(&results), [uuid(1)], "the literal search for the phrase");
    assert!(message.starts_with("Semantic search is not configured."), "{message}");
    assert!(message.contains("`semantic` section") && message.contains("restarts the server"), "{message}");
    assert_eq!(methods(&logseq), [DATALOG], "the literal search's one call");
    // never an empty result for a phrase that has no hit: the list is empty because nothing matches, and the warning still says why
    let (none, meta) = call(&logseq, &snapshots(), None, json!({"query": "zzz nothing here"})).await.unwrap();
    assert!(none.is_empty());
    assert_eq!(codes(&meta), ["semantic_unavailable"]);
}

#[tokio::test]
async fn every_reason_the_reconciler_cannot_run_is_said_in_words_on_every_call_and_never_with_the_endpoint() {
    let logseq = logseq_holding(&main_graph()).await;
    let reasons = [
        (Unavailable::EndpointNotLocal, "`semantic.endpoint` must be plain http on this machine (localhost, 127.0.0.1 or [::1])", "restarts the server"),
        (Unavailable::Embedder, "the embedding endpoint did not answer in a way this server can use", "starts the embedding server"),
        (Unavailable::LogSeq, "LogSeq did not answer in a way this server can use", "opens LogSeq"),
        (Unavailable::GraphUnknown, "LogSeq reports no open graph with a directory, so the index can't be kept out of it", "opens a graph"),
        (Unavailable::OtherGraph, "LogSeq has another graph open than the one the index is for, so the index is left as it is", "no restart is needed"),
        (Unavailable::OtherModel, "the embedding model changed since the index was built (its digest differs), so the index is built again", "Try `query` again later"),
        (Unavailable::TooManyPages, "the graph has more pages than the semantic index holds, so it is not indexed", "helps the literal search that ran instead"),
        (Unavailable::Index, "the semantic index file can't be opened", "moves the config file"),
        (Unavailable::WriterStopped, "the index writer stopped (its lease or its file was lost)", "restarts the server"),
    ];
    let secret = "http://user:hunter2@203.0.113.9:11434";
    let config = SemanticConfig {
        endpoint: secret.to_owned(),
        model: "made-up-model".to_owned(),
        dimension: Some(DIMENSION),
        query_prefix: String::new(),
        document_prefix: String::new(),
        batch_size: 32,
        request_timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(1),
    };
    for (reason, text, next) in reasons {
        let search = SemanticSearch::new(config.clone(), Arc::new(StatusCell::staged(None, |s| s.state = State::Unavailable(reason))));
        // every call, not the first only
        for _ in 0..2 {
            let (results, message) = fell_back(&logseq, Some(&search)).await;
            assert_eq!(ids(&results), [uuid(1)]);
            assert!(message.starts_with(&format!("Semantic search is unavailable: {text}.")), "{message}");
            assert!(message.contains(next), "{reason:?}: {message}");
            assert!(!message.contains("203.0.113.9") && !message.contains("hunter2") && !message.contains("user:"), "the endpoint is never said: {message}");
        }
    }
    assert_eq!(methods(&logseq).len(), 18, "one literal search per call and nothing else: no call to the endpoint was made");
}

#[tokio::test]
async fn a_pass_that_stopped_is_said_in_the_fallback_too() {
    let logseq = logseq_holding(&main_graph()).await;
    let status = Arc::new(StatusCell::staged(None, |s| {
        s.state = State::Unavailable(Unavailable::Index);
        s.last_pass = Some(PassEnd::Stopped(Unavailable::LogSeq));
    }));
    let search = SemanticSearch::with_embedder(status, fake());
    let (_, message) = fell_back(&logseq, Some(&search)).await;
    assert!(message.contains("The last indexing pass stopped: LogSeq did not answer in a way this server can use. The server tries again at its next pass, within about 15 minutes, and no restart is needed."), "{message}");
}

#[tokio::test]
async fn a_server_still_starting_asks_for_a_retry_in_a_moment() {
    let logseq = logseq_holding(&main_graph()).await;
    let search = SemanticSearch::with_embedder(Arc::new(StatusCell::new()), fake());
    let (results, message) = fell_back(&logseq, Some(&search)).await;
    assert_eq!(ids(&results), [uuid(1)]);
    assert!(message.starts_with("Semantic search is still starting") && message.contains("in a few seconds"), "{message}");
}

/// A server on a free local port that answers every request with `status` and an empty body, or never answers (`hang`).
struct Http {
    url: String,
    stop: Arc<AtomicBool>,
}

impl Http {
    fn start(status: u16, hang: bool) -> Http {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut held = Vec::new();
            while !done.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket.set_nonblocking(false).unwrap();
                        socket.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
                        let mut buffer = [0u8; 4096];
                        let _ = socket.read(&mut buffer);
                        if hang {
                            held.push(socket);
                        } else {
                            let _ = write!(socket, "HTTP/1.1 {status} X\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        Http { url, stop }
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn endpoint_config(endpoint: &str) -> SemanticConfig {
    SemanticConfig {
        endpoint: endpoint.to_owned(),
        model: "made-up-model".to_owned(),
        dimension: None,
        query_prefix: String::new(),
        document_prefix: String::new(),
        batch_size: 32,
        request_timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_millis(500),
    }
}

#[tokio::test]
async fn an_embedder_that_is_down_refuses_or_is_too_slow_falls_back_and_says_which() {
    let logseq = logseq_holding(&main_graph()).await;
    let index = main_index().await;

    // Nothing listens: unreachable, and the next call tries again (no restart is needed).
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let search = SemanticSearch::new(endpoint_config(&dead), Arc::clone(&index.status));
    let (results, message) = fell_back(&logseq, Some(&search)).await;
    assert_eq!(ids(&results), [uuid(1)]);
    assert!(message.starts_with("The embedder is not reachable"), "{message}");
    assert!(message.contains("no restart is needed"), "{message}");
    assert!(!message.contains(&dead), "the endpoint is never said: {message}");

    // An endpoint that refuses what it is asked: a client error is for good, and the model is what to check.
    let refusing = Http::start(400, false);
    let search = SemanticSearch::new(endpoint_config(&refusing.url), Arc::clone(&index.status));
    let (_, message) = fell_back(&logseq, Some(&search)).await;
    assert!(message.starts_with("The embedder refused the query") && message.contains("`semantic.model`"), "{message}");
    assert!(!message.contains(&refusing.url), "{message}");

    // An endpoint that takes the connection and never answers: the call is bounded and says how long it waited.
    let slow = Http::start(200, true);
    let search = SemanticSearch::new(endpoint_config(&slow.url), Arc::clone(&index.status)).with_query_timeout(Duration::from_millis(400));
    let (_, message) = fell_back(&logseq, Some(&search)).await;
    assert!(message.starts_with("Embedding the query took longer than 0.4 seconds"), "{message}");
    assert!(message.contains("try `query` again in a moment") || message.contains("Try `query` again in a moment"), "{message}");
}

#[tokio::test]
async fn an_index_that_is_missing_built_for_another_graph_or_model_empty_or_unreadable_falls_back_naming_which() {
    let logseq = logseq_holding(&main_graph()).await;

    // Missing: the reconciler placed it and has not made the file.
    let index = main_index().await;
    std::fs::remove_file(index.path.as_path()).unwrap();
    let (_, message) = fell_back(&logseq, Some(&index.search())).await;
    assert!(message.starts_with("There is no semantic index yet") && message.contains("builds it in the background"), "{message}");

    // Built for another graph: its vectors are not used, and the message says what differs and not the graph's name.
    let other = index_of(&[(1, 5, "the importer crashes on large files")], "graph beta").await;
    let other_search = SemanticSearch::with_embedder(other.staged_for("graph alpha", |_| {}), fake());
    let (_, message) = fell_back(&logseq, Some(&other_search)).await;
    assert!(message.starts_with("The semantic index was built for another graph, so its vectors can't be compared with this query"), "{message}");
    assert!(!message.contains("beta") && !message.contains("alpha"), "{message}");

    // Built for another model (here: another prefix, which is part of the identity).
    let prefixed = main_index().await;
    let search = SemanticSearch::with_embedder(Arc::clone(&prefixed.status), fake().with_prefixes("search_query: ", ""));
    let (_, message) = fell_back(&logseq, Some(&search)).await;
    assert!(message.contains("another query prefix"), "{message}");

    // Empty: a file with a manifest and no chunk, as a first build has just made it.
    let empty = index_of(&[], "graph alpha").await;
    let (_, message) = fell_back(&logseq, Some(&empty.search())).await;
    assert!(message.starts_with("The semantic index holds nothing yet"), "{message}");

    // Unreadable: something else is in the file.
    let broken = main_index().await;
    std::fs::write(broken.path.as_path(), b"this is not a database at all, and long enough to be read as a header").unwrap();
    let (_, message) = fell_back(&logseq, Some(&broken.search())).await;
    assert!(message.starts_with("The semantic index can't be read"), "{message}");
    // A file that is not a database is somebody's: the store refuses to empty it, so the advice is never to delete it
    assert!(message.contains("is never deleted or emptied by it") && message.contains("moves the config file") && !message.contains("Deleting"), "{message}");
}

#[tokio::test]
async fn more_matching_blocks_than_a_ranking_can_cover_fall_back_and_say_to_narrow() {
    let many: Vec<Block> = (1..=20_001).map(|n| block(n, 5, "doing a small thing", true)).collect();
    let logseq = logseq_holding(&graph_of(many)).await;
    let index = main_index().await;
    let (results, meta) = call(&logseq, &snapshots(), Some(&index.search()), json!({"query": "doing", "property": "status", "value": "doing"})).await.unwrap();
    assert_eq!(codes(&meta), ["semantic_unavailable", "results_truncated"]);
    let message = warning(&meta, "semantic_unavailable")["message"].as_str().unwrap().to_owned();
    assert!(message.starts_with("The filters match 20001 blocks, more than the 20000 a ranking can cover") && message.contains("Narrow with"), "{message}");
    assert!(!results.is_empty(), "never an empty result for a search that can still run");
}

// ---- infrastructure errors still propagate ----

#[tokio::test]
async fn a_logseq_that_is_down_is_the_error_of_the_call_and_never_an_empty_list() {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = MockLogseq { api_url: format!("http://{}", closed.local_addr().unwrap()), seen: Arc::new(Mutex::new(Vec::new())) };
    drop(closed);
    let index = main_index().await;
    // semantic search is fine; LogSeq is what failed: the lookup of the ranked blocks is an error
    let error = call(&dead, &snapshots(), Some(&index.search()), json!({"query": "importer"})).await;
    assert!(error.is_err(), "an unreachable LogSeq is an error, not []");
    // and the same for the literal search a fallback runs
    let error = call(&dead, &snapshots(), None, json!({"query": "importer"})).await;
    assert!(error.is_err());
}

#[tokio::test]
async fn a_lookup_logseq_answers_with_null_is_not_an_answer_and_is_not_a_fallback() {
    let logseq = mock_logseq_answering(|_| Value::Null).await;
    let index = main_index().await;
    let (results, meta) = call(&logseq, &snapshots(), Some(&index.search()), json!({"query": "importer"})).await.unwrap();
    assert!(results.is_empty());
    assert_eq!(codes(&meta), ["search_unavailable"], "BR-0011: the empty list may not mean nothing is near");
    assert!(warning(&meta, "search_unavailable")["message"].as_str().unwrap().contains("are about \"importer\""));
}

// ---- paging a ranked list ----

/// Thirty blocks that all share a word with the query, so each has a different distance.
fn thirty() -> (Vec<(i64, i64, String)>, Graph) {
    let blocks: Vec<(i64, i64, String)> = (1..=30).map(|n| (n, 5 + n % 3, format!("shared topic notes word{n} extra{}", n * 7))).collect();
    let graph = graph_of(blocks.iter().map(|(id, page, text)| block(*id, *page, text, false)).collect());
    (blocks, graph)
}

async fn thirty_index(blocks: &[(i64, i64, String)]) -> Index {
    let borrowed: Vec<(i64, i64, &str)> = blocks.iter().map(|(id, page, text)| (*id, *page, text.as_str())).collect();
    index_of(&borrowed, "graph alpha").await
}

fn cursor_of(meta: &Value) -> String {
    meta["nextCursor"].as_str().expect("a page that leaves hits has a nextCursor").to_owned()
}

#[tokio::test]
async fn a_ranked_list_pages_through_a_cursor_without_a_gap_or_a_repeat_and_later_pages_cost_no_call() {
    let (blocks, graph) = thirty();
    let logseq = logseq_holding(&graph).await;
    let index = thirty_index(&blocks).await;
    let search = index.search();
    let snapshots = snapshots();
    let expected = ranked(&index, "shared topic", None).await;

    let (first, meta) = call(&logseq, &snapshots, Some(&search), json!({"query": "shared topic", "limit": 12})).await.unwrap();
    assert_eq!((first.len(), meta["hasMore"].clone(), meta["totals"]["matches"].clone()), (12, json!(true), json!(30)));
    assert_eq!(meta["warnings"][0]["code"], "results_truncated");
    assert_eq!(meta["ranking"]["by"], "relevance");
    assert_eq!(methods(&logseq).len(), 1);

    // the graph changes under the pages: a page read from the snapshot still shows the list as the first page ranked it
    graph.lock().unwrap().clear();
    let (second, meta) = call(&logseq, &snapshots, Some(&search), json!({"cursor": cursor_of(&meta)})).await.unwrap();
    assert_eq!(second.len(), 12);
    assert!(!codes(&meta).contains(&"cursor_stale".to_owned()), "a snapshot is the list as it was, so it did not move");
    let (third, meta) = call(&logseq, &snapshots, Some(&search), json!({"cursor": cursor_of(&meta)})).await.unwrap();
    assert_eq!((third.len(), meta["hasMore"].clone()), (6, json!(false)));
    assert!(meta.get("nextCursor").is_none() && meta["warnings"].as_array().unwrap().is_empty());
    assert_eq!(methods(&logseq).len(), 1, "pages 2 and 3 made no LogSeq call");

    let all: Vec<String> = [first, second, third].iter().flat_map(|page| ids(page)).collect();
    assert_eq!(all, expected.iter().map(|id| uuid(*id)).collect::<Vec<_>>(), "every block once, in the order of the ranking");
}

#[tokio::test]
async fn a_cursor_whose_snapshot_is_gone_ranks_again_and_says_so_when_the_list_moved() {
    let (blocks, graph) = thirty();
    let logseq = logseq_holding(&graph).await;
    let index = thirty_index(&blocks).await;
    let search = index.search();
    let first_snapshots = snapshots();
    let expected = ranked(&index, "shared topic", None).await;

    let (first, meta) = call(&logseq, &first_snapshots, Some(&search), json!({"query": "shared topic", "limit": 12})).await.unwrap();
    let token = cursor_of(&meta);
    assert_eq!(ids(&first), expected[..12].iter().map(|id| uuid(*id)).collect::<Vec<_>>());

    // Nothing changed, the snapshot is gone: the list is ranked again with the first page's call, and the page resumes where it was.
    let (second, meta) = call(&logseq, &snapshots(), Some(&search), json!({"cursor": token.clone()})).await.unwrap();
    assert_eq!(ids(&second), expected[12..24].iter().map(|id| uuid(*id)).collect::<Vec<_>>());
    assert!(!codes(&meta).contains(&"cursor_stale".to_owned()), "{meta}");
    assert_eq!(methods(&logseq).len(), 2, "the snapshot was gone, so the first page's one call was made again");

    // A block of the first page is edited out of the graph (the last one it showed), then the snapshot is gone: the anchor can't be found.
    let anchor = expected[11];
    graph.lock().unwrap().retain(|block| block.id != anchor);
    let (gone, meta) = call(&logseq, &snapshots(), Some(&search), json!({"cursor": token.clone()})).await.unwrap();
    assert_eq!(warning(&meta, "cursor_stale")["message"].as_str().unwrap().contains("the last one it showed is gone"), true, "{meta}");
    assert!(!ids(&gone).contains(&uuid(anchor)));
    assert!(!gone.is_empty());

    // A block before the anchor is removed: the list moved up, and the page resumes right after the anchor, repeating none.
    graph.lock().unwrap().push(block(anchor, 5, &blocks.iter().find(|(id, _, _)| *id == anchor).unwrap().2, false));
    let before = expected[0];
    graph.lock().unwrap().retain(|block| block.id != before);
    let (moved, meta) = call(&logseq, &snapshots(), Some(&search), json!({"cursor": token})).await.unwrap();
    let stale = warning(&meta, "cursor_stale")["message"].as_str().unwrap().to_owned();
    assert!(stale.contains("resumes right after it, so none is repeated"), "{stale}");
    assert_eq!(ids(&moved)[0], uuid(expected[12]), "the page starts after the block the first page ended with");
}

#[tokio::test]
async fn a_cursor_of_a_fallback_listing_pages_the_literal_list_and_a_ranked_cursor_is_refused_with_other_arguments() {
    let blocks: Vec<Block> = (1..=30).map(|n| block(n, 5, "the importer crashed again", false)).collect();
    let logseq = logseq_holding(&graph_of(blocks)).await;
    let snapshots = snapshots();
    let (first, meta) = call(&logseq, &snapshots, None, json!({"query": "importer crashed", "limit": 10})).await.unwrap();
    assert_eq!(first.len(), 10);
    assert_eq!(codes(&meta), ["semantic_unavailable", "results_truncated"]);
    // the literal list is newest first
    assert_eq!(ids(&first)[0], uuid(30));
    let (second, meta) = call(&logseq, &snapshots, None, json!({"cursor": cursor_of(&meta)})).await.unwrap();
    assert_eq!(ids(&second)[0], uuid(20));
    assert_eq!(codes(&meta)[0], "semantic_unavailable", "every page of a literal fallback says so");
    let error = call(&logseq, &snapshots, None, json!({"cursor": cursor_of(&meta), "query": "other"})).await.unwrap_err();
    assert!(error.to_string().contains("query"), "{error}");
}

// ---- filters and blocks that do not anchor a chunk (BR-0006) ----

/// The main graph and two `doing` blocks (101, 102) the index does not have.
fn graph_with_blocks_the_index_lacks() -> Graph {
    let graph = main_graph();
    graph.lock().unwrap().push(block(101, 8, "the importer crashes in a nested block", true));
    graph.lock().unwrap().push(block(102, 8, "importer crashes on startup", true));
    graph
}

#[tokio::test]
async fn filters_that_leave_blocks_with_no_chunk_of_their_own_are_searched_literally_and_say_so_never_an_empty_list() {
    // The index has blocks 1 to 5. The filter leaves 101 and 102, which anchor no chunk of it (a block inside a larger chunk, a page not
    // indexed yet, or another graph open in LogSeq): a ranking of them is empty, and an empty list with no warning would read as "no match".
    let graph = graph_of(vec![block(101, 8, "the importer crashes in a nested block", true), block(102, 8, "importer crashes on startup", true)]);
    let logseq = logseq_holding(&graph).await;
    let index = main_index().await;
    let search = index.search();
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes", "property": "status", "value": "doing"})).await.unwrap();
    assert_eq!(ids(&results).len(), 2, "the blocks the filters match are listed, by the literal search");
    assert!(meta.get("ranking").is_none(), "a literal result is not said to be ranked");
    let message = warning(&meta, "semantic_unavailable")["message"].as_str().unwrap().to_owned();
    assert!(message.starts_with("None of the 2 blocks the filters match has a chunk of its own in the semantic index"), "{message}");
    assert!(message.contains("another graph open in LogSeq") && message.contains("`query` was searched literally as the exact phrase instead") && message.contains("use `text` with the same filters"), "{message}");
    assert!(!meta.to_string().contains("No match"), "{meta}");
    assert_eq!(methods(&logseq).len(), 2, "the filtered list that left nothing to rank, and the literal search that lists them");
}

#[tokio::test]
async fn a_filtered_ranking_that_leaves_some_matching_blocks_out_counts_them_in_a_warning() {
    // 2, 3 and 5 are `doing` and in the index; 101 and 102 are `doing` and are not
    let graph = graph_with_blocks_the_index_lacks();
    let logseq = logseq_holding(&graph).await;
    let index = main_index().await;
    let search = index.search();
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer crashes on files", "property": "status", "value": "doing"})).await.unwrap();
    let expected = ranked(&index, "importer crashes on files", Some(&[2, 3, 5])).await;
    assert_eq!(ids(&results), expected.iter().map(|id| uuid(*id)).collect::<Vec<_>>());
    assert_eq!((meta["ranking"]["ranked"].clone(), meta["ranking"]["candidates"].clone()), (json!(3), json!(5)));
    let message = warning(&meta, "blocks_not_ranked")["message"].as_str().unwrap().to_owned();
    assert!(message.starts_with("2 of the 5 blocks the filters match are not listed"), "{message}");
    assert!(message.contains("use `text` with the same filters"), "{message}");
    assert_eq!(methods(&logseq).len(), 1, "no call beyond the filtered list");
}

#[tokio::test]
async fn filters_over_a_graph_the_index_was_not_built_for_are_not_ranked_and_say_which_graph_may_be_open() {
    // The index is of another graph than the one LogSeq has open: nothing the filters leave is in it
    let other_graph = graph_of((201..=203).map(|id| block(id, 9, "the importer crashes in another graph", true)).collect());
    let logseq = logseq_holding(&other_graph).await;
    let index = main_index().await;
    let (results, meta) = call(&logseq, &snapshots(), Some(&index.search()), json!({"query": "importer crashes", "property": "status", "value": "doing"})).await.unwrap();
    assert_eq!(results.len(), 3);
    assert!(warning(&meta, "semantic_unavailable")["message"].as_str().unwrap().contains("a graph the index was not built for"), "{meta}");
}

// ---- a cursor whose list can not be read again as it was ----

#[tokio::test]
async fn a_cursor_of_a_ranked_list_whose_rebuild_is_literal_starts_the_new_list_from_the_top_and_says_the_kind_changed() {
    let (blocks, graph) = thirty();
    let logseq = logseq_holding(&graph).await;
    let index = thirty_index(&blocks).await;
    let search = index.search();
    let (first, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "shared topic", "limit": 12})).await.unwrap();
    assert_eq!(first.len(), 12);
    // The snapshot is gone and the embedder is not there now: the list is rebuilt literally (newest first, a different order)
    let (second, meta) = call(&logseq, &snapshots(), None, json!({"cursor": cursor_of(&meta)})).await.unwrap();
    assert_eq!(ids(&second)[0], uuid(30), "the literal list from its top, not at the place the ranked anchor had");
    let stale = warning(&meta, "cursor_stale")["message"].as_str().unwrap().to_owned();
    assert!(stale.contains("was ranked by meaning") && stale.contains("now searched literally") && stale.contains("starts from the top"), "{stale}");
    assert!(codes(&meta).contains(&"semantic_unavailable".to_owned()), "the literal list says why too: {meta}");
}

#[tokio::test]
async fn a_cursor_of_a_literal_list_whose_rebuild_is_ranked_starts_the_new_list_from_the_top_and_says_the_kind_changed() {
    let (blocks, graph) = thirty();
    let logseq = logseq_holding(&graph).await;
    let index = thirty_index(&blocks).await;
    let search = index.search();
    let (first, meta) = call(&logseq, &snapshots(), None, json!({"query": "shared topic", "limit": 12})).await.unwrap();
    assert_eq!(ids(&first)[0], uuid(30));
    // The snapshot is gone and the embedder is back: the list is ranked now
    let (second, meta) = call(&logseq, &snapshots(), Some(&search), json!({"cursor": cursor_of(&meta)})).await.unwrap();
    let expected = ranked(&index, "shared topic", None).await;
    assert_eq!(ids(&second)[..12], expected[..12].iter().map(|id| uuid(*id)).collect::<Vec<_>>()[..], "the ranked list from its top");
    let stale = warning(&meta, "cursor_stale")["message"].as_str().unwrap().to_owned();
    assert!(stale.contains("was searched literally") && stale.contains("now ranked by meaning"), "{stale}");
}

// ---- the chunks that hold every word of the query (#790) ----

/// The main fixture and a sixth block that holds an exact token, which a model's vector has no sense of.
fn with_a_ticket() -> (Vec<(i64, i64, &'static str, bool)>, Graph) {
    let mut blocks = BLOCKS.to_vec();
    blocks.push((6, 7, "closed after a long review of the importer retry logic and the files, the garden tomatoes and the watering rota (ticket KX-4417)", false));
    let graph = graph_of(blocks.iter().map(|(id, page, text, doing)| block(*id, *page, text, *doing)).collect());
    (blocks, graph)
}

async fn index_with_a_ticket(blocks: &[(i64, i64, &str, bool)]) -> Index {
    let plain: Vec<(i64, i64, &str)> = blocks.iter().map(|(id, page, text, _)| (*id, *page, *text)).collect();
    index_of(&plain, "graph alpha").await
}

#[tokio::test]
async fn a_query_that_is_an_exact_token_lists_its_block_first() {
    let (blocks, graph) = with_a_ticket();
    let logseq = logseq_holding(&graph).await;
    let index = index_with_a_ticket(&blocks).await;
    let search = index.search();

    // by meaning alone the fake embedder puts another block first: that is what the words are for
    let query = "importer files KX-4417";
    let vector = fake().embed_query(query).await.unwrap();
    let reader = IndexReader::open(&index.path, &manifest("graph alpha"), Duration::from_secs(5)).unwrap();
    let nearest = reader.top_k(&vector, 200, None).unwrap().hits;
    assert_ne!(nearest[0].block.as_str(), uuid(6), "the test needs a token the vectors do not put first");

    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": query})).await.unwrap();
    assert_eq!(ids(&results)[0], uuid(6));
    assert_eq!(results.len(), 6, "every block is still listed: the words put one chunk first and drop none");
    assert_eq!(meta["ranking"]["keywordChunks"], 1);
    assert_eq!(methods(&logseq), [DATALOG], "no call beyond the lookup of the ranked blocks");
    let expected = ranked(&index, query, None).await;
    assert_eq!(ids(&results), expected.iter().map(|id| uuid(*id)).collect::<Vec<_>>());
}

#[tokio::test]
async fn a_question_no_chunk_holds_every_word_of_is_ranked_by_meaning_alone() {
    let (blocks, graph) = with_a_ticket();
    let logseq = logseq_holding(&graph).await;
    let index = index_with_a_ticket(&blocks).await;
    let search = index.search();
    let question = "why does the importer crash on large files";
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": question})).await.unwrap();
    assert!(meta["ranking"].get("keywordChunks").is_none(), "{meta}");
    let vector = fake().embed_query(question).await.unwrap();
    let reader = IndexReader::open(&index.path, &manifest("graph alpha"), Duration::from_secs(5)).unwrap();
    let nearest: Vec<String> = reader.top_k(&vector, 200, None).unwrap().hits.iter().map(|hit| hit.block.as_str().to_owned()).collect();
    assert_eq!(ids(&results), nearest, "the order of the vectors, untouched");
}

#[tokio::test]
async fn the_words_chunks_are_kept_to_the_blocks_the_other_filters_leave() {
    // "importer files" is in blocks 1, 3 and 5; the filter leaves 2, 3 and 5, so block 1's chunk is not fused in
    let (blocks, graph) = with_a_ticket();
    let logseq = logseq_holding(&graph).await;
    let index = index_with_a_ticket(&blocks).await;
    let search = index.search();
    let (results, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer files", "property": "status", "value": "doing"})).await.unwrap();
    assert_eq!(meta["ranking"]["keywordChunks"], 2);
    let expected = ranked(&index, "importer files", Some(&[2, 3, 5])).await;
    assert_eq!(ids(&results), expected.iter().map(|id| uuid(*id)).collect::<Vec<_>>());
    assert!(!ids(&results).contains(&uuid(1)), "a block the filter leaves out is never listed");
}

#[tokio::test]
async fn a_query_the_words_search_could_not_take_says_how_many_words_were_left_out() {
    let (blocks, graph) = with_a_ticket();
    let logseq = logseq_holding(&graph).await;
    let index = index_with_a_ticket(&blocks).await;
    let search = index.search();
    // 40 distinct words: 32 are looked for and 8 are not, so no chunk can be said to hold every word and none is fused in
    let long = (0..40).map(|i| format!("importer{i}")).collect::<Vec<_>>().join(" ");
    let (_, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": long})).await.unwrap();
    assert_eq!(meta["ranking"]["keywordWordsIgnored"], 8);
    assert!(meta["ranking"].get("keywordChunks").is_none() && meta["ranking"].get("keywordsCapped").is_none(), "{meta}");
    // a query that was taken whole says nothing of it
    let (_, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "importer files"})).await.unwrap();
    assert!(meta["ranking"].get("keywordWordsIgnored").is_none(), "{meta}");
}

#[tokio::test]
async fn a_words_search_that_stopped_at_its_200_best_matches_says_so() {
    // 201 blocks hold the word, so the search returns its 200 best and there may be more than were looked at
    let blocks: Vec<(i64, i64, String)> = (1..=201).map(|n| (n, 5 + n % 3, format!("common notes entry{n}"))).collect();
    let graph = graph_of(blocks.iter().map(|(id, page, text)| block(*id, *page, text, false)).collect());
    let logseq = logseq_holding(&graph).await;
    let index = thirty_index(&blocks).await;
    let search = index.search();
    let (_, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "common", "limit": 5})).await.unwrap();
    assert_eq!((meta["ranking"]["keywordChunks"].clone(), meta["ranking"]["keywordsCapped"].clone()), (json!(200), json!(true)));
    // with fewer matches than the cap it is not said
    let (_, meta) = call(&logseq, &snapshots(), Some(&search), json!({"query": "entry7"})).await.unwrap();
    assert!(meta["ranking"].get("keywordsCapped").is_none(), "{meta}");
}
