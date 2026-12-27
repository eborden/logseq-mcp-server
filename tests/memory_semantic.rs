//! With the memory tools on, the semantic index does not embed memory pages and a `query` result holds none (ADR-0047
//! point 8, #918): the reconciler's passes over a made-up graph, and `find_blocks` `query` over an index that lags behind
//! the graph. One mock LogSeq answers both, so every call is counted. The embedder is the deterministic fake, wrapped to
//! keep what it embeds and to fail on cue. Every page, block and word here is made up (BR-0001).

mod common;

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use common::{MockLogseq, Reply, client, methods, mock_logseq_replying};
use logseq_mcp_server::dates::Clock;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::memory::Namespace;
use logseq_mcp_server::semantic::boot::{self, Setup, Start};
use logseq_mcp_server::semantic::chunker::CHUNKER_VERSION;
use logseq_mcp_server::semantic::embedder::{EmbedError, Embedder, EmbedderIdentity, FakeEmbedder};
use logseq_mcp_server::semantic::reconcile::{PassReport, Settings};
use logseq_mcp_server::semantic::search::SemanticSearch;
use logseq_mcp_server::semantic::status::{PassEnd, StatusCell, Unavailable};
use logseq_mcp_server::semantic::store::{GraphId, IndexPath, IndexReader, Manifest};
use logseq_mcp_server::snapshots::Snapshots;
use logseq_mcp_server::tools::find_blocks;
use serde_json::{Value, json};

const DIMENSION: usize = 64;
/// 2025-03-12T12:00:00Z
const NOW: Clock = Clock::Fixed(1_741_780_800_000);
const DATALOG: &str = "logseq.DB.datascriptQuery";

// ---- a made-up graph, answering as LogSeq does ----

#[derive(Clone)]
struct Block {
    id: i64,
    content: String,
    /// Has the property `status` with the value `doing`
    doing: bool,
}

#[derive(Clone)]
struct Page {
    id: i64,
    /// The number the page's `:block/uuid` is made from: the id, until LogSeq gives it another (#801). [`NO_UUID`] for a page
    /// with no uuid
    uuid_number: i64,
    title: String,
    marked: bool,
    /// `None` for a page with no file, told by its content
    file_time: Option<String>,
    blocks: Vec<Block>,
}

/// LogSeq holds some pages with no `:block/uuid` (docs/logseq-behaviour.md, "Pages without a uuid")
const NO_UUID: i64 = 0;

struct Graph {
    dir: String,
    pages: Vec<Page>,
    next_block: i64,
}

fn uuid(n: i64) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

/// A block of its own chunk (over 800 characters, so two never merge), holding the word `quokka` once.
fn paragraph(label: &str) -> String {
    format!("quokka {label} {}", format!("{label}word ").repeat(80))
}

/// A block of the word `quokka` over and over: the nearest there is to the query `quokka`, and its own chunk.
fn all_quokka() -> String {
    "quokka ".repeat(130)
}

impl Graph {
    fn add(&mut self, id: i64, title: &str, marked: bool, blocks: &[String]) {
        let blocks = blocks
            .iter()
            .map(|content| {
                self.next_block += 1;
                Block { id: self.next_block, content: content.clone(), doing: false }
            })
            .collect();
        self.pages.push(Page { id, uuid_number: id, title: title.to_owned(), marked, file_time: Some("2025-01-01T00:00:00.000Z".to_owned()), blocks });
    }

    fn page_mut(&mut self, id: i64) -> &mut Page {
        self.pages.iter_mut().find(|page| page.id == id).unwrap()
    }

    fn name(page: &Page) -> String {
        page.title.to_lowercase()
    }

    fn pull(page: &Page, query: &str) -> Value {
        let mut pulled = json!({"id": page.id, "uuid": uuid(page.uuid_number), "name": Graph::name(page), "original-name": page.title, "journal?": false});
        if page.uuid_number == NO_UUID {
            pulled.as_object_mut().unwrap().remove("uuid");
        }
        if page.marked && query.contains(":block/properties") {
            pulled["properties"] = json!({"agent-memory": true});
        }
        pulled
    }

    fn ids_in(query: &str) -> Vec<i64> {
        let start = query.find("[(ground [").expect("a grounded query") + "[(ground [".len();
        let end = query[start..].find(']').unwrap() + start;
        query[start..end].split(' ').map(|n| n.parse().unwrap()).collect()
    }

    /// The finder's row for a block: the block with its page nested.
    fn hit(page: &Page, block: &Block) -> Value {
        json!([{"id": block.id, "uuid": uuid(block.id), "content": block.content,
                "page": {"id": page.id, "name": Graph::name(page), "original-name": page.title}}])
    }

    fn hits(&self, keep: impl Fn(&Page, &Block) -> bool) -> Value {
        Value::Array(self.pages.iter().flat_map(|page| page.blocks.iter().map(move |block| (page, block))).filter(|(page, block)| keep(page, block)).map(|(page, block)| Graph::hit(page, block)).collect())
    }

    fn answer(&self, request: &Value) -> Value {
        if request["method"] == "logseq.App.getCurrentGraph" {
            return json!({"name": "made up", "path": self.dir, "url": "logseq_local_made_up"});
        }
        assert_eq!(request["method"], DATALOG, "a method the made-up graph does not answer: {request}");
        let query = request["args"][0].as_str().unwrap();
        if is_memory_query(request) {
            let prefix: String = serde_json::from_str(request["args"][1].as_str().unwrap()).unwrap();
            let below = self.pages.iter().filter(|page| Graph::name(page).starts_with(&prefix));
            Value::Array(below.map(|page| json!([Graph::pull(page, query)])).collect())
        } else if query.contains("file/last-modified-at") {
            Value::Array(self.pages.iter().filter_map(|page| page.file_time.as_ref().map(|time| json!([Graph::pull(page, query), time]))).collect())
        } else if query.starts_with("[:find ?p :where [?b :block/page ?p]") {
            Value::Array(self.pages.iter().filter(|page| !page.blocks.is_empty()).map(|page| json!([page.id])).collect())
        } else if query.starts_with("[:find (pull ?p [:db/id :block/uuid") {
            let ids = Graph::ids_in(query);
            Value::Array(self.pages.iter().filter(|page| ids.contains(&page.id)).map(|page| json!([Graph::pull(page, query)])).collect())
        } else if query.starts_with("[:find (pull ?b [:db/id") {
            let ids = Graph::ids_in(query);
            let mut rows = Vec::new();
            for page in self.pages.iter().filter(|page| ids.contains(&page.id)) {
                let mut left = page.id;
                for block in &page.blocks {
                    rows.push(json!([{"id": block.id, "uuid": uuid(block.id), "content": block.content, "parent": {"id": page.id}, "left": {"id": left}, "page": {"id": page.id}}]));
                    left = block.id;
                }
            }
            Value::Array(rows)
        } else if query.starts_with("[:find (pull ?b [* {:block/page") {
            if query.contains("#uuid") {
                self.hits(|_, block| query.contains(&uuid(block.id)))
            } else if query.contains("[?page ...]]") {
                let ids = Graph::ids_in(query);
                self.hits(|page, _| ids.contains(&page.id))
            } else if query.contains(":block/properties") {
                self.hits(|_, block| block.doing)
            } else {
                // A literal `text` search: the phrase is the last input, as `(?i)phrase`
                let input = request["args"].as_array().unwrap().last().unwrap().as_str().unwrap();
                let phrase = input.trim_matches('"').trim_start_matches("(?i)").to_lowercase();
                self.hits(|_, block| block.content.to_lowercase().contains(&phrase))
            }
        } else if query.contains(":in $ ?n :where (or-join [?n ?page ?via]") {
            let name: String = serde_json::from_str(request["args"][1].as_str().unwrap()).unwrap();
            Value::Array(self.pages.iter().filter(|page| Graph::name(page) == name).map(|page| json!([Graph::pull(page, ""), "name"])).collect())
        } else {
            panic!("a query the made-up graph does not answer: {query}")
        }
    }
}

fn is_memory_query(request: &Value) -> bool {
    request["args"][0].as_str().is_some_and(|query| query.contains("clojure.string/starts-with?"))
}

// ---- an embedder that keeps what it embeds, and fails on cue ----

struct Recording {
    inner: FakeEmbedder,
    texts: Arc<Mutex<Vec<String>>>,
    down: Arc<AtomicBool>,
}

impl Embedder for Recording {
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(EmbedError::Transient("down".to_owned()));
        }
        self.texts.lock().unwrap().extend(texts.iter().cloned());
        self.inner.embed_documents(texts).await
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        self.inner.embed_query(text).await
    }

    fn identity(&self) -> EmbedderIdentity {
        self.inner.identity()
    }

    async fn current_digest(&self) -> Result<String, EmbedError> {
        self.inner.current_digest().await
    }

    async fn reconnect(&self, digest: String) -> Result<Recording, EmbedError> {
        Ok(Recording { inner: self.inner.reconnect(digest).await?, texts: Arc::clone(&self.texts), down: Arc::clone(&self.down) })
    }
}

// ---- the world ----

static COUNT: AtomicU32 = AtomicU32::new(0);

struct World {
    root: PathBuf,
    graph_dir: PathBuf,
    config_path: PathBuf,
    graph: Arc<Mutex<Graph>>,
    logseq: MockLogseq,
    embedder: Arc<Recording>,
    status: Arc<StatusCell>,
    /// Set to make LogSeq answer the memory query with this
    memory_reply: Arc<Mutex<Option<Reply>>>,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn fake() -> FakeEmbedder {
    FakeEmbedder::new(NonZeroUsize::new(DIMENSION).unwrap())
}

fn namespace() -> Namespace {
    Namespace::default()
}

const PROJECT: i64 = 1;
const ALICE: i64 = 2;
const TERSE: i64 = 10;
const SURVEY: i64 = 11;
const SCRATCH: i64 = 12;
const OUTSIDE: i64 = 13;
const NAMESPACE_PAGE: i64 = 14;

/// The pages that are indexed whether or not the feature is on, by their lowercase names.
const ORDINARY: [&str; 5] = ["agent/memories", "agent/memories/scratch", "alice", "notes/quokka", "project atlas"];
const MEMORIES: [&str; 2] = ["agent/memories/projects/quokka", "agent/memories/terse-prs"];

impl World {
    async fn new() -> World {
        let root = std::env::temp_dir().join(format!("logseq-mcp-memory-semantic-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::SeqCst)));
        let graph_dir = root.join("graph");
        std::fs::create_dir_all(&graph_dir).unwrap();
        let root = root.canonicalize().unwrap();
        let graph_dir = graph_dir.canonicalize().unwrap();
        let graph = Arc::new(Mutex::new(Graph { dir: graph_dir.to_string_lossy().into_owned(), pages: Vec::new(), next_block: 1000 }));
        let seen = Arc::clone(&graph);
        let memory_reply: Arc<Mutex<Option<Reply>>> = Arc::default();
        let replied = Arc::clone(&memory_reply);
        let logseq = mock_logseq_replying(move |request| {
            if is_memory_query(request) {
                if let Some(reply) = replied.lock().unwrap().take() {
                    return reply;
                }
            }
            Reply::Answer(seen.lock().unwrap().answer(request))
        })
        .await;
        let embedder = Arc::new(Recording { inner: fake(), texts: Arc::default(), down: Arc::default() });
        World { config_path: root.join("config").join("config.json"), root, graph_dir, graph, logseq, embedder, status: Arc::new(StatusCell::new()), memory_reply }
    }

    /// The pages of the made-up graph: two memories (`terse-prs`, `projects/quokka`), and beside them an unmarked page under
    /// the namespace, the namespace page itself, a marked page outside the namespace and two ordinary pages.
    async fn standard() -> World {
        let world = World::new().await;
        {
            let mut graph = world.graph.lock().unwrap();
            graph.add(PROJECT, "Project Atlas", false, &[paragraph("atlas")]);
            graph.add(ALICE, "Alice", false, &[paragraph("alice")]);
            graph.add(TERSE, "agent/memories/terse-prs", true, &[paragraph("terse"), paragraph("brief")]);
            graph.add(SURVEY, "agent/memories/projects/quokka", true, &[paragraph("survey")]);
            graph.add(SCRATCH, "agent/memories/scratch", false, &[paragraph("scratch")]);
            graph.add(OUTSIDE, "notes/quokka", true, &[paragraph("notes")]);
            graph.add(NAMESPACE_PAGE, "agent/memories", true, &[paragraph("index")]);
        }
        world
    }

    fn setup(&self, memory: bool) -> Setup {
        let mut setup = Setup::new(Arc::new(client(&self.logseq)), self.config_path.clone(), None);
        setup.settings = Settings { page_batch: 2, sweep_pages: 0, ..Settings::default() }.without_waits();
        setup.start = Start::default().without_waits();
        setup.memory = memory.then(namespace);
        setup
    }

    /// One boot of the reconciler, to the end of its first pass, with the memory tools on or off.
    async fn boot(&self, memory: bool) -> Option<PassReport> {
        boot::run_with(Arc::clone(&self.embedder), &self.setup(memory), &self.status).await
    }

    fn reader(&self) -> IndexReader {
        let path = IndexPath::parse(&self.config_path.parent().unwrap().join("semantic-index.sqlite"), &[]).unwrap();
        let manifest = Manifest { embedder: fake().identity(), chunker_version: CHUNKER_VERSION, graph: GraphId::parse(self.graph_dir.to_str().unwrap()).unwrap() };
        IndexReader::open(&path, &manifest, std::time::Duration::from_secs(5)).unwrap()
    }

    /// The names of the pages the index holds, sorted.
    fn held(&self) -> Vec<String> {
        let mut names: Vec<String> = self.reader().indexed_pages().unwrap().iter().map(|entry| entry.label.as_str().to_owned()).collect();
        names.sort();
        names
    }

    fn chunks(&self) -> u64 {
        self.reader().coverage().unwrap().chunks
    }

    fn texts_embedded(&self) -> usize {
        self.embedder.texts.lock().unwrap().len()
    }

    /// The queries of the calls made after the first `from`.
    fn queries_from(&self, from: usize) -> Vec<String> {
        self.logseq.seen.lock().unwrap()[from..].iter().filter_map(|request| request["args"][0].as_str().map(str::to_owned)).collect()
    }

    fn calls(&self) -> usize {
        methods(&self.logseq).len()
    }

    /// The ids of the blocks of these pages.
    fn blocks_of(&self, pages: &[i64]) -> Vec<String> {
        let graph = self.graph.lock().unwrap();
        graph.pages.iter().filter(|page| pages.contains(&page.id)).flat_map(|page| page.blocks.iter().map(|block| uuid(block.id))).collect()
    }

    async fn find(&self, memory: bool, args: Value) -> Result<(Vec<Value>, Value), ToolError> {
        let search = SemanticSearch::with_embedder(Arc::clone(&self.status), fake());
        let namespace = namespace();
        let result = find_blocks::call_with(&client(&self.logseq), false, NOW, &Snapshots::new(1), Some(&search), memory.then_some(&namespace), args.as_object().cloned()).await?;
        let content = serde_json::to_value(&result).unwrap()["content"].clone();
        let block = |at: usize| serde_json::from_str::<Value>(content[at]["text"].as_str().unwrap()).unwrap();
        Ok((block(0).as_array().unwrap().clone(), block(1)["meta"].clone()))
    }
}

fn uuids(results: &[Value]) -> Vec<String> {
    let mut uuids: Vec<String> = results.iter().map(|hit| hit["uuid"].as_str().unwrap().to_owned()).collect();
    uuids.sort();
    uuids
}

fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values
}

fn codes(meta: &Value) -> Vec<&str> {
    meta["warnings"].as_array().unwrap().iter().map(|warning| warning["code"].as_str().unwrap()).collect()
}

fn warning(meta: &Value, code: &str) -> String {
    meta["warnings"].as_array().unwrap().iter().find(|warning| warning["code"] == code).unwrap_or_else(|| panic!("no {code} in {meta}"))["message"].as_str().unwrap().to_owned()
}

fn every_name() -> Vec<String> {
    sorted(ORDINARY.iter().chain(&MEMORIES).map(|name| (*name).to_owned()).collect())
}

// ---- the reconciler ----

#[tokio::test]
async fn with_the_feature_off_memory_pages_are_indexed_and_no_query_asks_for_properties() {
    let world = World::standard().await;
    let report = world.boot(false).await.expect("a pass");
    assert_eq!((report.pages_listed, report.pages_written), (7, 7));
    assert_eq!(world.held(), every_name());
    assert_eq!(world.chunks(), 8);
    assert!(world.queries_from(0).iter().all(|query| !query.contains(":block/properties")), "{:?}", world.queries_from(0));
}

#[tokio::test]
async fn with_it_on_no_memory_page_is_embedded_and_every_other_page_is_at_the_same_calls() {
    let off = World::standard().await;
    off.boot(false).await.expect("a pass");
    let world = World::standard().await;
    let report = world.boot(true).await.expect("a pass");

    assert_eq!((report.pages_listed, report.pages_written), (5, 5));
    assert_eq!(world.held(), ORDINARY);
    assert_eq!(world.chunks(), 5);
    let embedded = world.embedder.texts.lock().unwrap().join("\n");
    for word in ["terseword", "briefword", "surveyword"] {
        assert!(!embedded.contains(word), "a memory block was embedded");
    }
    for word in ["atlasword", "aliceword", "scratchword", "notesword", "indexword"] {
        assert!(embedded.contains(word), "{word}");
    }
    let status = world.status.snapshot();
    assert_eq!((status.pages_total, status.pages_indexed, status.coverage()), (Some(5), 5, Some(1.0)));
    // the listing carries the properties, so telling the memories apart costs no call: one blocks query fewer, for two pages fewer
    assert_eq!(off.calls() - world.calls(), 2, "{:?} {:?}", off.queries_from(0), world.queries_from(0));
    assert!(world.queries_from(0).iter().all(|query| !query.contains("starts-with?")));
}

#[tokio::test]
async fn an_index_built_before_loses_the_memory_pages_on_the_next_pass_and_gets_them_back_when_it_is_turned_off() {
    let world = World::standard().await;
    world.boot(false).await.expect("a pass");
    let embedded = world.texts_embedded();

    let report = world.boot(true).await.expect("a pass");
    assert_eq!((report.pages_removed, report.pages_written, report.chunks_embedded), (2, 0, 0));
    assert_eq!(world.held(), ORDINARY);
    assert_eq!(world.chunks(), 5);
    assert_eq!(world.texts_embedded(), embedded);

    let report = world.boot(false).await.expect("a pass");
    assert_eq!((report.pages_removed, report.pages_written), (0, 2));
    assert_eq!(world.held(), every_name());
    assert_eq!(world.chunks(), 8);
}

#[tokio::test]
async fn memory_pages_leave_the_index_even_when_no_text_can_be_embedded() {
    let world = World::standard().await;
    world.boot(false).await.expect("a pass");
    // an edit that needs the embedder, and a memory page LogSeq gave a new uuid: told by its name then
    {
        let mut graph = world.graph.lock().unwrap();
        graph.page_mut(PROJECT).blocks[0].content = paragraph("edited");
        graph.page_mut(PROJECT).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        graph.page_mut(SURVEY).uuid_number = 9_000;
    }
    world.embedder.down.store(true, Ordering::SeqCst);
    let mut setup = world.setup(true);
    setup.settings.max_consecutive_failures = 1;
    assert!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.is_none(), "the pass stops");
    assert_eq!(world.status.snapshot().last_pass, Some(PassEnd::Stopped(Unavailable::Embedder)));
    assert_eq!(world.held(), ORDINARY);
}

/// The page the index knows by a memory's name is another page now: it moved away, and a new memory took its old name. Its
/// rows are its own, and stay until it is written again.
#[tokio::test]
async fn a_page_moved_off_a_name_that_a_new_memory_takes_keeps_its_rows() {
    let world = World::standard().await;
    world.boot(true).await.expect("a pass");
    {
        let mut graph = world.graph.lock().unwrap();
        let moved = graph.page_mut(SCRATCH);
        moved.title = "notes/scratch".to_owned();
        moved.file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        graph.add(20, "agent/memories/scratch", true, &[paragraph("taken")]);
    }
    world.embedder.down.store(true, Ordering::SeqCst);
    let mut setup = world.setup(true);
    setup.settings.max_consecutive_failures = 1;
    boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await;
    assert_eq!(world.held(), ORDINARY, "still there under the name it was written with");

    world.embedder.down.store(false, Ordering::SeqCst);
    world.boot(true).await.expect("a pass");
    assert_eq!(world.held(), ["agent/memories", "alice", "notes/quokka", "notes/scratch", "project atlas"]);
}

#[tokio::test]
async fn a_page_adopted_as_a_memory_leaves_the_index_and_a_released_one_comes_back() {
    let world = World::standard().await;
    world.boot(true).await.expect("a pass");
    {
        let mut graph = world.graph.lock().unwrap();
        for (id, marked) in [(SCRATCH, true), (TERSE, false)] {
            let page = graph.page_mut(id);
            page.marked = marked;
            page.file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        }
    }
    let report = world.boot(true).await.expect("a pass");
    assert_eq!((report.pages_removed, report.pages_written), (1, 1));
    assert_eq!(world.held(), ["agent/memories", "agent/memories/terse-prs", "alice", "notes/quokka", "project atlas"]);
}

#[tokio::test]
async fn a_memory_page_with_no_file_is_told_apart_as_well() {
    let world = World::standard().await;
    world.graph.lock().unwrap().page_mut(SURVEY).file_time = None;
    world.boot(true).await.expect("a pass");
    assert_eq!(world.held(), ORDINARY);
}

#[tokio::test]
async fn a_graph_of_memory_pages_only_empties_the_index_and_is_not_taken_for_an_empty_listing() {
    let world = World::standard().await;
    world.boot(false).await.expect("a pass");
    world.graph.lock().unwrap().pages.retain(|page| page.id == TERSE || page.id == SURVEY);
    let report = world.boot(true).await.expect("a pass");
    assert_eq!((report.pages_listed, report.pages_removed), (0, 7));
    assert_eq!(world.held(), Vec::<String>::new());
}

#[tokio::test]
async fn a_memory_page_is_not_read_by_the_sweep() {
    let world = World::standard().await;
    world.boot(true).await.expect("a pass");
    let from = world.calls();
    let mut setup = world.setup(true);
    setup.settings.page_batch = 20;
    setup.settings.sweep_pages = 20;
    let report = boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.expect("a pass");
    assert_eq!(report.sweep_read, 5);
    let blocks: Vec<String> = world.queries_from(from).into_iter().filter(|query| query.starts_with("[:find (pull ?b [:db/id")).collect();
    assert_eq!(blocks.len(), 1);
    assert!(blocks[0].contains("(ground [1 2 12 13 14])"), "{}", blocks[0]);
}

// ---- `query` over an index that lags behind ----

/// An index built with the feature off, so it holds the memory pages: what a search finds before the next pass.
async fn lagging() -> World {
    let world = World::standard().await;
    world.boot(false).await.expect("a pass");
    world
}

const ORDINARY_PAGES: [i64; 5] = [PROJECT, ALICE, SCRATCH, OUTSIDE, NAMESPACE_PAGE];

#[tokio::test]
async fn with_the_feature_off_a_query_ranks_the_memory_blocks_too_at_one_call() {
    let world = lagging().await;
    let from = world.calls();
    let (results, meta) = world.find(false, json!({"query": "quokka"})).await.unwrap();
    assert_eq!(results.len(), 8);
    assert_eq!((&meta["totals"]["matches"], &meta["ranking"]["ranked"], &meta["ranking"]["keywordChunks"]), (&json!(8), &json!(8), &json!(8)));
    assert_eq!((&meta["ranking"]["index"]["chunks"], &meta["ranking"]["index"]["pagesIndexed"]), (&json!(8), &json!(7)));
    assert_eq!(world.calls() - from, 1);
}

#[tokio::test]
async fn a_query_holds_no_memory_block_and_its_counts_agree_before_the_index_has_caught_up() {
    let world = lagging().await;
    let from = world.calls();
    let (results, meta) = world.find(true, json!({"query": "quokka"})).await.unwrap();
    assert_eq!(uuids(&results), sorted(world.blocks_of(&ORDINARY_PAGES)));
    assert_eq!(codes(&meta), Vec::<&str>::new());
    assert_eq!((&meta["totals"]["matches"], &meta["ranking"]["ranked"], &meta["ranking"]["keywordChunks"]), (&json!(5), &json!(5), &json!(5)));
    assert_eq!((&meta["ranking"]["index"]["chunks"], &meta["ranking"]["index"]["pagesIndexed"]), (&json!(5), &json!(5)));
    // which pages are memories (bound with `:in`), then the ranked blocks by uuid
    let queries = world.queries_from(from);
    assert_eq!(queries.len(), 2, "{queries:?}");
    assert!(queries[0].contains("starts-with?") && !queries[0].contains("agent"), "{}", queries[0]);
    assert!(queries[1].contains("#uuid") && world.blocks_of(&[TERSE, SURVEY]).iter().all(|uuid| !queries[1].contains(uuid)), "{}", queries[1]);
}

/// The memory blocks are the nearest to the query, and more of them than a ranking lists: they take no place in it.
#[tokio::test]
async fn memory_chunks_take_no_place_among_the_nearest_or_among_the_keyword_matches() {
    let world = World::standard().await;
    world.graph.lock().unwrap().page_mut(TERSE).blocks = (0..210).map(|n| Block { id: 2000 + n, content: all_quokka(), doing: false }).collect();
    world.boot(false).await.expect("a pass");

    let (results, meta) = world.find(false, json!({"query": "quokka"})).await.unwrap();
    assert_eq!(meta["ranking"]["ranked"], 200);
    assert!(!uuids(&results).iter().any(|uuid| world.blocks_of(&ORDINARY_PAGES).contains(uuid)), "the memory blocks crowd the others out");

    let (results, meta) = world.find(true, json!({"query": "quokka"})).await.unwrap();
    assert_eq!(uuids(&results), sorted(world.blocks_of(&ORDINARY_PAGES)));
    assert_eq!((&meta["ranking"]["keywordChunks"], &meta["ranking"].get("keywordsCapped")), (&json!(5), &None));
    assert_eq!(codes(&meta), Vec::<&str>::new());
}

#[tokio::test]
async fn a_filtered_query_holds_no_memory_block_at_the_calls_of_a_literal_search() {
    let world = lagging().await;
    for page in [ALICE, TERSE] {
        world.graph.lock().unwrap().page_mut(page).blocks.iter_mut().for_each(|block| block.doing = true);
    }
    let from = world.calls();
    let (results, meta) = world.find(true, json!({"query": "quokka", "property": "status", "value": "doing"})).await.unwrap();
    assert_eq!(uuids(&results), world.blocks_of(&[ALICE]));
    assert_eq!((&meta["totals"]["matches"], &meta["ranking"]["candidates"], &meta["ranking"]["keywordChunks"]), (&json!(1), &json!(1), &json!(1)));
    assert_eq!(codes(&meta), Vec::<&str>::new());
    let queries = world.queries_from(from);
    assert_eq!(queries.len(), 2, "{queries:?}");
    assert!(queries[1].contains("starts-with?"), "the search first, as a literal one does: {queries:?}");
}

/// Each way the index may still know a memory page is enough on its own: by name after LogSeq gave it a new uuid, by uuid
/// after it was renamed. The dropped blocks would hide a miss, so the counts are what is read.
#[tokio::test]
async fn a_memory_page_is_left_out_of_a_lagging_index_by_its_name_alone_or_by_its_uuid_alone() {
    let new_uuid: fn(&mut Page) = |page| page.uuid_number = 9_000;
    let renamed: fn(&mut Page) = |page| page.title = "agent/memories/renamed".to_owned();
    for (by, change) in [("name", new_uuid), ("uuid", renamed)] {
        let world = lagging().await;
        change(world.graph.lock().unwrap().page_mut(TERSE));
        let (results, meta) = world.find(true, json!({"query": "quokka"})).await.unwrap();
        assert_eq!(uuids(&results), sorted(world.blocks_of(&ORDINARY_PAGES)), "by {by}");
        assert_eq!((&meta["ranking"]["index"]["chunks"], &meta["ranking"]["index"]["pagesIndexed"]), (&json!(5), &json!(5)), "by {by}");
        assert_eq!(meta["ranking"]["keywordChunks"], 5, "by {by}");
    }
}

/// An unmarked page under the namespace with no uuid, as a link written by `updateBlock` leaves one: no memory, and no error.
#[tokio::test]
async fn an_unmarked_page_with_no_uuid_under_the_namespace_does_not_stop_a_query() {
    let world = lagging().await;
    {
        let mut graph = world.graph.lock().unwrap();
        graph.add(30, "agent/memories/review stub", false, &[]);
        let stub = graph.page_mut(30);
        (stub.uuid_number, stub.file_time) = (NO_UUID, None);
        graph.page_mut(ALICE).blocks.iter_mut().for_each(|block| block.doing = true);
    }
    let (results, meta) = world.find(true, json!({"query": "quokka"})).await.unwrap();
    assert_eq!(uuids(&results), sorted(world.blocks_of(&ORDINARY_PAGES)));
    assert_eq!(codes(&meta), Vec::<&str>::new());
    let (results, _) = world.find(true, json!({"query": "quokka", "property": "status", "value": "doing"})).await.unwrap();
    assert_eq!(uuids(&results), world.blocks_of(&[ALICE]));
}

#[tokio::test]
async fn filters_that_leave_only_memory_blocks_find_nothing_and_say_nothing_of_them() {
    let world = lagging().await;
    world.graph.lock().unwrap().page_mut(TERSE).blocks.iter_mut().for_each(|block| block.doing = true);
    let (results, meta) = world.find(true, json!({"query": "quokka", "property": "status", "value": "doing"})).await.unwrap();
    assert!(results.is_empty());
    assert_eq!((&meta["totals"]["matches"], codes(&meta)), (&json!(0), Vec::<&str>::new()));
    assert_eq!((&meta["ranking"]["index"]["chunks"], &meta["ranking"]["index"]["pagesIndexed"]), (&json!(5), &json!(5)));
}

#[tokio::test]
async fn filters_that_match_nothing_still_count_the_index_without_its_memory_pages() {
    let world = lagging().await;
    let from = world.calls();
    let (results, meta) = world.find(true, json!({"query": "quokka", "property": "status", "value": "doing"})).await.unwrap();
    assert!(results.is_empty());
    assert_eq!((&meta["ranking"]["index"]["chunks"], &meta["ranking"]["index"]["pagesIndexed"]), (&json!(5), &json!(5)));
    let queries = world.queries_from(from);
    assert_eq!(queries.len(), 2, "the search, then which pages are memories: {queries:?}");
    assert!(queries[1].contains("starts-with?"), "{queries:?}");
}

/// A page moved into the namespace and given a new uuid since the last pass: the index holds it under neither, and the page id
/// of the block LogSeq finds says where it sits now.
#[tokio::test]
async fn a_memory_page_the_index_does_not_know_as_one_is_still_left_out_and_is_not_counted_as_gone() {
    let world = lagging().await;
    let gone = world.blocks_of(&[ALICE]);
    {
        let mut graph = world.graph.lock().unwrap();
        let page = graph.page_mut(PROJECT);
        page.title = "agent/memories/atlas".to_owned();
        page.marked = true;
        page.uuid_number = 9_001;
        graph.page_mut(ALICE).blocks.clear();
    }
    let (results, meta) = world.find(true, json!({"query": "quokka"})).await.unwrap();
    assert_eq!(uuids(&results), sorted(world.blocks_of(&[SCRATCH, OUTSIDE, NAMESPACE_PAGE])));
    assert!(!uuids(&results).contains(&gone[0]));
    assert_eq!((&meta["totals"]["matches"], &meta["ranking"]["ranked"]), (&json!(3), &json!(3)));
    assert_eq!(codes(&meta), ["index_stale"]);
    // four blocks were ranked that are not memories'; one is gone from the graph
    assert!(warning(&meta, "index_stale").starts_with("1 of the 4 ranked blocks are no longer in the graph"), "{meta}");
}

#[tokio::test]
async fn a_query_on_the_memory_page_the_call_names_reads_it_and_asks_nothing_about_memories() {
    let world = lagging().await;
    let (results, _) = world.find(true, json!({"query": "quokka", "page": "agent/memories/terse-prs"})).await.unwrap();
    assert_eq!(uuids(&results), sorted(world.blocks_of(&[TERSE])));
    assert!(world.queries_from(0).iter().all(|query| !query.contains("starts-with?")));
}

#[tokio::test]
async fn once_the_index_holds_no_memory_page_a_query_on_one_is_searched_literally_and_says_why() {
    let world = World::standard().await;
    world.boot(true).await.expect("a pass");
    let (results, meta) = world.find(true, json!({"query": "quokka", "page": "agent/memories/terse-prs"})).await.unwrap();
    assert_eq!(uuids(&results), sorted(world.blocks_of(&[TERSE])));
    let message = warning(&meta, "semantic_unavailable");
    assert!(message.ends_with("If this is a memory page, the index never holds it, so `query` on it is always searched literally."), "{message}");
    // with the feature off the same warning says nothing of it
    let (_, meta) = world.find(false, json!({"query": "quokka", "page": "agent/memories/terse-prs"})).await.unwrap();
    assert!(!warning(&meta, "semantic_unavailable").contains("memory"), "{meta}");
}

#[tokio::test]
async fn a_memory_query_that_fails_is_an_error_and_never_an_unfiltered_ranking() {
    for (reply, says) in [(Reply::Status(500), "500"), (Reply::Answer(Value::Null), "which pages are memories"), (Reply::Answer(json!({})), "answer")] {
        let world = lagging().await;
        *world.memory_reply.lock().unwrap() = Some(reply);
        let from = world.calls();
        let error = world.find(true, json!({"query": "quokka"})).await.unwrap_err();
        assert!(error.to_string().contains(says), "{says}: {error}");
        assert_eq!(world.calls() - from, 1, "nothing is looked up after it");
    }
}

#[tokio::test]
async fn an_index_of_memory_pages_only_is_an_empty_one_to_a_query() {
    let world = World::standard().await;
    world.graph.lock().unwrap().pages.retain(|page| page.id == TERSE || page.id == SURVEY);
    world.boot(false).await.expect("a pass");
    let (results, meta) = world.find(true, json!({"query": "quokka"})).await.unwrap();
    assert!(results.is_empty());
    assert!(warning(&meta, "semantic_unavailable").starts_with("The semantic index holds nothing yet."), "{meta}");
}
