//! The reconciler (#788, ADR-0040): the calls a pass makes to LogSeq and what it embeds, a first index, a pass with nothing to do, an
//! edit, a deletion, a failing embedder, a killed pass resumed, two reconcilers on one index, and where the index may be.
//!
//! LogSeq is `common::mock_logseq_answering` over a made-up graph (`Graph` below), so every call is counted and nothing touches a real
//! graph or LogSeq's own port. The embedder is the deterministic fake, wrapped to count what it is asked and to fail on cue. Every page,
//! block and word here is made up (BR-0001).

mod common;

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{MockLogseq, Reply, client, methods, mock_logseq_answering, mock_logseq_replying};
use logseq_mcp_server::dates::Clock;
use logseq_mcp_server::semantic::boot::{self, Setup, Start};
use logseq_mcp_server::semantic::chunker::CHUNKER_VERSION;
use logseq_mcp_server::semantic::embedder::{EmbedError, Embedder, EmbedderIdentity, FakeEmbedder};
use logseq_mcp_server::semantic::reconcile::{PassReport, Reconciler, Settings, Stop};
use logseq_mcp_server::client::LogseqClient;
use logseq_mcp_server::config::Config;
use logseq_mcp_server::semantic::config::SemanticConfig;
use logseq_mcp_server::semantic::http_embedder::HttpEmbedder;
use logseq_mcp_server::semantic::search::{SemanticSearch, partial_warning};
use logseq_mcp_server::semantic::status::{PassEnd, State, StatusCell, Unavailable};
use logseq_mcp_server::semantic::store::{GraphId, IndexPath, IndexReader, IndexWriter, Manifest, PageEntry, PathRefusal, StoreError, WriterOptions, inspect};
use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const DIMENSION: usize = 32;

// ---- a made-up graph, answering as LogSeq does ----

struct FakeBlock {
    id: i64,
    content: String,
}

struct FakePage {
    id: i64,
    /// The number the page's `:block/uuid` is made from. It starts as the id; `Graph::move_uuid` changes it, as LogSeq does to a page that an edit elsewhere touched (#801).
    uuid_number: i64,
    title: String,
    file_time: Option<String>,
    blocks: Vec<FakeBlock>,
}

struct Graph {
    dir: String,
    pages: Vec<FakePage>,
    next_block: i64,
    /// The next number a moved page's uuid is made from (above every page id and block id).
    next_uuid: i64,
    /// Answer `null` to every Datalog query, as LogSeq does with no graph open.
    no_answer: bool,
    /// How many `getCurrentGraph` calls were made. After the n-th, LogSeq says another graph is open (the user switched).
    graph_calls: usize,
    other_graph_after: Option<usize>,
    /// The n-th `getCurrentGraph` answer takes this long (a LogSeq that is busy).
    slow_graph_call: Option<(usize, Duration)>,
    /// Run when the n-th `getCurrentGraph` is asked, before it is answered (something else happens to the index while the pass waits on LogSeq).
    on_graph_call: Option<(usize, Box<dyn FnMut() + Send>)>,
    /// Run on every `getCurrentGraph`, with its number, before it is answered (a test that watches the status call by call).
    on_each_graph_call: Option<Box<dyn FnMut(usize) + Send>>,
    /// Some `getCurrentGraph` calls (by number, the ones that fail included) that LogSeq does not answer as it should (it is restarting).
    graph_outage: Option<GraphOutage>,
    /// How the blocks queries fail (a LogSeq that is busy), when they do.
    stall: Option<Stall>,
}

/// `getCurrentGraph` calls that go wrong, by their number (the first is 1): with an HTTP 503 (needs `World::stalling`), or with `null`, as LogSeq does
/// while a graph is being switched.
#[derive(Clone)]
struct GraphOutage {
    calls: std::ops::RangeInclusive<usize>,
    null: bool,
}

/// A blocks query that LogSeq does not answer in time, or answers with an error.
struct Stall {
    /// A query for more than this many pages is the one that fails.
    over: usize,
    /// A query that asks for any of these pages fails, whatever its size (a page too large to read in time).
    pages: Vec<i64>,
    /// Answer with this HTTP status instead of leaving the request unanswered.
    status: Option<u16>,
}

fn uuid(n: i64) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

/// A block of about 800 characters of its own words (a label of up to 11 characters keeps it in one chunk, under 1600): two of them never merge into one chunk (the target is 800).
fn paragraph(label: &str) -> String {
    format!("{label} {}", format!("{label}word ").repeat(80))
}

impl Graph {
    fn new(dir: &Path) -> Graph {
        Graph { dir: dir.to_string_lossy().into_owned(), pages: Vec::new(), next_block: 10_000, next_uuid: 50_000, no_answer: false, graph_calls: 0, other_graph_after: None, slow_graph_call: None, on_graph_call: None, on_each_graph_call: None, graph_outage: None, stall: None }
    }

    fn add_page(&mut self, title: &str, file_time: Option<&str>, blocks: &[String]) -> i64 {
        let id = 100 + self.pages.len() as i64;
        let mut page = FakePage { id, uuid_number: id, title: title.to_owned(), file_time: file_time.map(str::to_owned), blocks: Vec::new() };
        for content in blocks {
            self.next_block += 1;
            page.blocks.push(FakeBlock { id: self.next_block, content: content.clone() });
        }
        self.pages.push(page);
        id
    }

    fn page_mut(&mut self, id: i64) -> &mut FakePage {
        self.pages.iter_mut().find(|page| page.id == id).unwrap()
    }

    /// Give the page a new `:block/uuid`, with the same id, name, file time and blocks (#801): what LogSeq did to a page that an edit to a page linking to it touched.
    /// Returns the new uuid.
    fn move_uuid(&mut self, id: i64) -> String {
        self.next_uuid += 1;
        let number = self.next_uuid;
        self.page_mut(id).uuid_number = number;
        uuid(number)
    }

    fn pull(page: &FakePage) -> Value {
        json!({"id": page.id, "uuid": uuid(page.uuid_number), "name": page.title.to_lowercase(), "original-name": page.title, "journal?": false})
    }

    fn ids_in(query: &str) -> Vec<i64> {
        let start = query.find("[(ground [").expect("a grounded query") + "[(ground [".len();
        let end = query[start..].find(']').unwrap() + start;
        query[start..end].split(' ').map(|n| n.parse().unwrap()).collect()
    }

    /// Count a `getCurrentGraph` call, and run what a test hung on each call. Returns its number.
    fn note_graph_call(&mut self) -> usize {
        self.graph_calls += 1;
        if let Some(hook) = &mut self.on_each_graph_call {
            hook(self.graph_calls);
        }
        self.graph_calls
    }

    /// How a mock LogSeq that may stall answers: the blocks queries that match the stall hang (or fail), the rest are answered.
    fn reply(&mut self, request: &Value) -> Reply {
        if request["method"] == "logseq.App.getCurrentGraph" {
            if let Some(GraphOutage { calls, null: false }) = self.graph_outage.clone() {
                if calls.contains(&(self.graph_calls + 1)) {
                    self.note_graph_call();
                    return Reply::Status(503);
                }
            }
        }
        if request["method"] == "logseq.DB.datascriptQuery" {
            let query = request["args"][0].as_str().unwrap();
            if query.contains("(pull ?b [") {
                let ids = Graph::ids_in(query);
                if let Some(stall) = &self.stall {
                    if ids.len() > stall.over || ids.iter().any(|id| stall.pages.contains(id)) {
                        return stall.status.map_or(Reply::Hang, Reply::Status);
                    }
                }
            }
        }
        Reply::Answer(self.answer(request))
    }

    fn answer(&mut self, request: &Value) -> Value {
        match request["method"].as_str().unwrap() {
            "logseq.App.getCurrentGraph" => {
                self.note_graph_call();
                if self.graph_outage.as_ref().is_some_and(|outage| outage.null && outage.calls.contains(&self.graph_calls)) {
                    return Value::Null;
                }
                if let Some((n, hook)) = &mut self.on_graph_call {
                    if *n == self.graph_calls {
                        hook();
                    }
                }
                if let Some((n, delay)) = self.slow_graph_call {
                    if self.graph_calls == n {
                        // The thread that waits is LogSeq's own (`World::on_its_own_thread`), never the reconciler's.
                        std::thread::sleep(delay);
                    }
                }
                let path = if self.other_graph_after.is_some_and(|n| self.graph_calls > n) { format!("{}-other", self.dir) } else { self.dir.clone() };
                json!({"name": "made up", "path": path, "url": "logseq_local_made_up"})
            }
            "logseq.DB.datascriptQuery" => {
                if self.no_answer {
                    return Value::Null;
                }
                let query = request["args"][0].as_str().unwrap();
                if query.contains("file/last-modified-at") {
                    Value::Array(self.pages.iter().filter_map(|page| page.file_time.as_ref().map(|time| json!([Graph::pull(page), time]))).collect())
                } else if query.starts_with("[:find ?p :where [?b :block/page ?p]") {
                    // Any block, empty or not: the query has no condition on the content, and LogSeq makes today's journal with one empty block.
                    Value::Array(self.pages.iter().filter(|page| !page.blocks.is_empty()).map(|page| json!([page.id])).collect())
                } else if query.contains("(pull ?p [") {
                    let ids = Graph::ids_in(query);
                    Value::Array(self.pages.iter().filter(|page| ids.contains(&page.id)).map(|page| json!([Graph::pull(page)])).collect())
                } else if query.contains("(pull ?b [") {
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
                } else {
                    panic!("a query the made-up graph does not answer: {query}")
                }
            }
            other => panic!("a method the made-up graph does not answer: {other}"),
        }
    }
}

// ---- an embedder that counts, and fails on cue ----

type FailRule = Box<dyn Fn(&[String], usize) -> Option<EmbedError> + Send + Sync>;
/// What a test hangs on the n-th `embed_documents` call.
type Hook = Box<dyn Fn() + Send + Sync>;
type Once = Box<dyn FnOnce() + Send>;

/// Its counters and cues are shared with the embedders it reconnects to (#893), so a test reads them all in one place.
struct Recording {
    inner: FakeEmbedder,
    /// How many `embed_documents` calls, and every text asked for, in order.
    calls: Arc<AtomicUsize>,
    texts: Arc<Mutex<Vec<String>>>,
    fail: Arc<Mutex<Option<FailRule>>>,
    delay: Arc<Mutex<Duration>>,
    /// Run before the n-th call (1-based).
    hook: Arc<Mutex<Option<(usize, Hook)>>>,
    /// Requests in flight now, and the most there ever were at once (two passes at the same time would show as two).
    active: Arc<AtomicUsize>,
    most_active: Arc<AtomicUsize>,
    /// How many times the model's digest was asked for (#831), and what that fails with while the endpoint does not answer.
    digest_checks: Arc<AtomicUsize>,
    digest_down: Arc<Mutex<Option<EmbedError>>>,
    /// How many times a replaced model was connected to (#893), and what that fails with while it can't be.
    reconnects: Arc<AtomicUsize>,
    reconnect_down: Arc<Mutex<Option<EmbedError>>>,
    /// Run once, on the next connect to a replaced model.
    on_reconnect: Arc<Mutex<Option<Once>>>,
}

impl Recording {
    fn new() -> Arc<Recording> {
        Arc::new(Recording {
            inner: FakeEmbedder::new(NonZeroUsize::new(DIMENSION).unwrap()),
            calls: Arc::default(),
            texts: Arc::default(),
            fail: Arc::default(),
            delay: Arc::default(),
            hook: Arc::default(),
            active: Arc::default(),
            most_active: Arc::default(),
            digest_checks: Arc::default(),
            digest_down: Arc::default(),
            reconnects: Arc::default(),
            reconnect_down: Arc::default(),
            on_reconnect: Arc::default(),
        })
    }

    fn reconnects(&self) -> usize {
        self.reconnects.load(Ordering::SeqCst)
    }

    fn digest_checks(&self) -> usize {
        self.digest_checks.load(Ordering::SeqCst)
    }

    fn failing(&self, rule: impl Fn(&[String], usize) -> Option<EmbedError> + Send + Sync + 'static) {
        *self.fail.lock().unwrap() = Some(Box::new(rule));
    }

    fn healthy(&self) {
        *self.fail.lock().unwrap() = None;
    }

    fn texts_asked(&self) -> usize {
        self.texts.lock().unwrap().len()
    }

    fn reset(&self) {
        self.calls.store(0, Ordering::SeqCst);
        self.texts.lock().unwrap().clear();
    }
}

impl Embedder for Recording {
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some((at, hook)) = &*self.hook.lock().unwrap() {
            if *at == call {
                hook();
            }
        }
        let delay = *self.delay.lock().unwrap();
        let now_active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_active.fetch_max(now_active, Ordering::SeqCst);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        self.active.fetch_sub(1, Ordering::SeqCst);
        if let Some(rule) = &*self.fail.lock().unwrap() {
            if let Some(error) = rule(texts, call) {
                return Err(error);
            }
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
        self.digest_checks.fetch_add(1, Ordering::SeqCst);
        let down = self.digest_down.lock().unwrap().clone();
        match down {
            Some(error) => Err(error),
            None => self.inner.current_digest().await,
        }
    }

    async fn reconnect(&self, digest: String) -> Result<Recording, EmbedError> {
        self.reconnects.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = self.on_reconnect.lock().unwrap().take() {
            hook();
        }
        let down = self.reconnect_down.lock().unwrap().clone();
        if let Some(error) = down {
            return Err(error);
        }
        Ok(Recording {
            inner: self.inner.reconnect(digest).await?,
            calls: Arc::clone(&self.calls),
            texts: Arc::clone(&self.texts),
            fail: Arc::clone(&self.fail),
            delay: Arc::clone(&self.delay),
            hook: Arc::clone(&self.hook),
            active: Arc::clone(&self.active),
            most_active: Arc::clone(&self.most_active),
            digest_checks: Arc::clone(&self.digest_checks),
            digest_down: Arc::clone(&self.digest_down),
            reconnects: Arc::clone(&self.reconnects),
            reconnect_down: Arc::clone(&self.reconnect_down),
            on_reconnect: Arc::clone(&self.on_reconnect),
        })
    }
}

// ---- the world a test runs in ----

#[derive(Clone, Copy)]
enum Mock {
    Plain,
    OwnThread,
    Stalling,
}

static COUNT: AtomicU32 = AtomicU32::new(0);

struct World {
    root: PathBuf,
    graph_dir: PathBuf,
    config_path: PathBuf,
    graph: Arc<Mutex<Graph>>,
    logseq: MockLogseq,
    embedder: Arc<Recording>,
    status: Arc<StatusCell>,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl World {
    async fn new() -> World {
        World::build(Mock::Plain).await
    }

    /// The same, with the mock LogSeq on a thread and runtime of its own.
    async fn on_its_own_thread() -> World {
        World::build(Mock::OwnThread).await
    }

    /// The same, with a mock LogSeq that can leave a blocks query unanswered or answer it with an error (`Graph::stall`).
    async fn stalling() -> World {
        World::build(Mock::Stalling).await
    }

    async fn build(mock: Mock) -> World {
        let root = std::env::temp_dir().join(format!("logseq-mcp-reconcile-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::SeqCst)));
        let graph_dir = root.join("graph");
        std::fs::create_dir_all(&graph_dir).unwrap();
        let root = root.canonicalize().unwrap();
        let graph_dir = graph_dir.canonicalize().unwrap();
        let graph = Arc::new(Mutex::new(Graph::new(&graph_dir)));
        let seen = Arc::clone(&graph);
        let logseq = if matches!(mock, Mock::Stalling) {
            mock_logseq_replying(move |request| seen.lock().unwrap().reply(request)).await
        } else if matches!(mock, Mock::OwnThread) {
            let (sent, received) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                runtime.block_on(async move {
                    sent.send(mock_logseq_answering(move |request| seen.lock().unwrap().answer(request)).await).unwrap();
                    std::future::pending::<()>().await
                })
            });
            received.recv().unwrap()
        } else {
            mock_logseq_answering(move |request| seen.lock().unwrap().answer(request)).await
        };
        World { config_path: root.join("config").join("config.json"), root, graph_dir, graph, logseq, embedder: Recording::new(), status: Arc::new(StatusCell::new()) }
    }

    fn setup(&self) -> Setup {
        let mut setup = Setup::new(Arc::new(client(&self.logseq)), self.config_path.clone(), None);
        // The sweep (#802) is off here, so the counts of the tests above it are those of a pass that does only its own work; the sweep's tests turn it on
        // (`World::swept`) and one of them pins the default.
        setup.settings = Settings { page_batch: 2, sweep_pages: 0, ..Settings::default() }.without_waits();
        setup.start = Start::default().without_waits();
        setup
    }

    /// One boot of the reconciler with this world's embedder.
    async fn boot(&self) -> Option<PassReport> {
        boot::run_with(Arc::clone(&self.embedder), &self.setup(), &self.status).await
    }

    /// The setup with the sweep reading `share` pages a pass, in batches of `page_batch`.
    fn swept(&self, page_batch: usize, share: usize) -> Setup {
        let mut setup = self.setup();
        setup.settings.page_batch = page_batch;
        setup.settings.sweep_pages = share;
        setup
    }

    /// One boot with `setup`.
    async fn boot_with(&self, setup: &Setup) -> Option<PassReport> {
        boot::run_with(Arc::clone(&self.embedder), setup, &self.status).await
    }

    /// The setup for a stalling LogSeq: one batch holds `page_batch` pages, and a call is given up on after `timeout_ms`.
    fn stalling_setup(&self, page_batch: usize, timeout_ms: u64) -> Setup {
        let mut setup = self.setup();
        setup.client = Arc::new(LogseqClient::new(&Config { api_url: self.logseq.api_url.clone(), auth_token: "t".into(), timeout_ms: Some(timeout_ms), tips: None, semantic: None, memory: None }));
        setup.settings.page_batch = page_batch;
        setup
    }

    /// The pages (by id) each blocks query asked for, in the order the queries were made.
    fn blocks_queries(&self) -> Vec<Vec<i64>> {
        let queries: Vec<String> = self.logseq.seen.lock().unwrap().iter().filter_map(|call| call["args"][0].as_str().map(str::to_owned)).collect();
        queries.iter().filter(|q| q.contains("(pull ?b [")).map(|q| Graph::ids_in(q)).collect()
    }

    fn manifest(&self) -> Manifest {
        Manifest { embedder: self.embedder.identity(), chunker_version: CHUNKER_VERSION, graph: GraphId::parse(self.graph_dir.to_str().unwrap()).unwrap() }
    }

    fn index_path(&self) -> IndexPath {
        IndexPath::parse(&self.config_path.parent().unwrap().join("semantic-index.sqlite"), &[]).unwrap()
    }

    /// What the index holds now: its pages (by uuid, sorted) and its chunk count.
    fn held(&self) -> (Vec<String>, u64) {
        let (writer, _) = IndexWriter::open(&self.index_path(), &self.manifest(), &WriterOptions::default()).unwrap();
        let mut pages: Vec<String> = writer.indexed_pages().unwrap().iter().map(|entry| entry.page.as_str().to_owned()).collect();
        pages.sort();
        (pages, writer.coverage().unwrap().chunks)
    }

    fn logseq_calls(&self) -> usize {
        methods(&self.logseq).len()
    }
}

/// Three pages with two chunks each (told by their files), one page with one block and no file, and today's journal as LogSeq makes it:
/// no file, one empty block (so it is listed every pass and has no chunk).
fn standard(world: &World) -> (i64, i64, i64, i64) {
    let mut graph = world.graph.lock().unwrap();
    let a = graph.add_page("Alice Notes", Some("2025-01-01T00:00:00.000Z"), &[paragraph("alpha"), paragraph("bravo")]);
    let b = graph.add_page("Bob Notes", Some("2025-01-02T00:00:00.000Z"), &[paragraph("charlie"), paragraph("delta")]);
    let c = graph.add_page("Carol Notes", Some("2025-01-03T00:00:00.000Z"), &[paragraph("echo"), paragraph("foxtrot")]);
    let d = graph.add_page("Dave Draft", None, &["a single block of a page with no file".to_owned()]);
    graph.add_page("Journal Today", None, &[String::new()]);
    // A page that has neither a file nor a block, as LogSeq makes for a link target: it is not listed and not indexed.
    graph.add_page("Empty Target", None, &[]);
    (a, b, c, d)
}

// ---- what the reconciler leaves is what a search reads (#789) ----

#[tokio::test]
async fn the_index_a_boot_builds_is_the_one_a_search_opens_without_a_call_to_logseq() {
    let world = World::new().await;
    standard(&world);
    world.boot().await.expect("a pass");
    let calls_after_boot = world.logseq_calls();
    // A search with the same embedder: its manifest (model, dimension, prefixes, chunker, graph) is what the boot wrote, and the place and
    // the graph come from the status the boot published, so opening the index asks LogSeq nothing.
    let search = SemanticSearch::with_embedder(Arc::clone(&world.status), FakeEmbedder::new(NonZeroUsize::new(DIMENSION).unwrap()));
    let ready = search.prepare("alpha bravo").await.expect("the index of the boot is ready to rank");
    assert_eq!(world.logseq_calls(), calls_after_boot, "preparing a search makes no LogSeq call");
    assert!(ready.coverage.chunks >= 6 && ready.coverage.last_reconciled_ms.is_some(), "{:?}", ready.coverage);
    assert!(!ready.is_partial(), "{:?}", ready.status);
    let top = ready.rank(None).await.expect("a ranking");
    assert!(top.hits.len() >= 6 && top.complete, "every chunk is a candidate: {}", top.hits.len());
    // A query that is a stored chunk's text is as near to it as a vector can be (the fake's 32 coordinates can make two chunks equal, so not "first")
    let wanted = top.hits[3].text.clone();
    let again = search.prepare(&wanted).await.expect("ready").rank(None).await.expect("a ranking");
    assert!(again.hits[0].score > 0.99, "{}", again.hits[0].score);

    // Another model: the same index is refused by its manifest, and the search says to fall back.
    let other = SemanticSearch::with_embedder(Arc::clone(&world.status), FakeEmbedder::new(NonZeroUsize::new(DIMENSION).unwrap()).with_prefixes("q: ", ""));
    let fallback = other.prepare("alpha").await.err().expect("an index built for another prefix is not used");
    assert!(fallback.warning().message.contains("another query prefix"), "{}", fallback.warning().message);
}

// ---- a first index, and a pass with nothing to do ----

#[tokio::test]
async fn a_first_index_lists_in_a_fixed_number_of_calls_and_fetches_blocks_per_batch_of_pages() {
    let world = World::new().await;
    standard(&world);
    let report = world.boot().await.expect("the pass runs");
    assert_eq!((report.pages_listed, report.pages_written, report.pages_unchanged, report.pages_failed), (5, 5, 0, 0));
    assert_eq!(report.chunks_embedded, 7);
    assert_eq!(world.embedder.texts_asked(), 7);
    let (pages, chunks) = world.held();
    assert_eq!((pages.len(), chunks), (5, 7));
    // getCurrentGraph (boot), the two listings, the pages with blocks and no file, and for each of the 3 batches (5 pages, 2 at a time) its
    // blocks and a graph check before anything is embedded or written.
    let calls = methods(&world.logseq);
    assert_eq!(calls.len(), 1 + 2 + 1 + 3 * 2, "{calls:?}");
    assert_eq!(calls.iter().filter(|m| *m == "logseq.App.getCurrentGraph").count(), 1 + 3);
    let queries: Vec<String> = world.logseq.seen.lock().unwrap().iter().filter_map(|call| call["args"][0].as_str().map(str::to_owned)).collect();
    assert_eq!(queries.iter().filter(|q| q.contains("(pull ?b [")).count(), 3, "one blocks query per batch, never one per page");
    assert!(queries.iter().all(|q| !q.contains("updated-at")), "`:block/updated-at` is not a change signal");
    let status = world.status.snapshot();
    assert_eq!((status.state, status.pages_total, status.pages_indexed, status.chunks), (State::Idle, Some(5), 5, 7));
    assert_eq!(status.coverage(), Some(1.0));
    assert!(status.last_reconciled_ms.is_some());
}

#[tokio::test]
async fn a_pass_with_nothing_to_do_embeds_nothing_and_makes_a_fixed_small_number_of_calls() {
    let world = World::new().await;
    {
        let mut graph = world.graph.lock().unwrap();
        // 30 pages with files, so a pass that asked per page would show, and today's journal as LogSeq makes it (no file, one empty block).
        for n in 0..30 {
            graph.add_page(&format!("Page {n}"), Some("2025-01-01T00:00:00.000Z"), &[paragraph(&format!("topic{n}"))]);
        }
        graph.add_page("Journal Today", None, &[String::new()]);
    }
    world.boot().await.expect("the first pass runs");
    world.embedder.reset();
    let before = world.logseq_calls();
    let report = world.boot().await.expect("the second pass runs");
    assert_eq!((report.pages_listed, report.pages_unchanged, report.pages_written, report.chunks_embedded), (31, 31, 0, 0));
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0, "nothing is embedded");
    // getCurrentGraph, the pages with files, the pages with blocks, then the journal (it has blocks and no file, so it is listed every pass):
    // its id and its blocks. Five calls for 31 pages, the count a real LogSeq gave on the fixture instance. No graph check: nothing is written.
    assert_eq!(world.logseq_calls() - before, 5);
    assert_eq!(report.logseq_calls, 4, "the pass itself made four calls; the fifth was the boot's");
}

#[tokio::test]
async fn a_page_with_no_file_is_read_every_pass_and_embedded_only_when_its_content_changed() {
    let world = World::new().await;
    let (_, _, _, draft) = standard(&world);
    world.boot().await.unwrap();
    world.embedder.reset();
    let before = world.logseq_calls();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_unchanged, report.pages_written, report.chunks_embedded), (5, 0, 0));
    // graph, files, blocks, the pages with blocks and no file (1), and their blocks (1): the draft and the journal are one batch.
    assert_eq!(world.logseq_calls() - before, 5);
    world.graph.lock().unwrap().page_mut(draft).blocks[0].content = "the same page with other words".to_owned();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_written, report.chunks_embedded), (1, 1));
}

// ---- an edit, a deletion ----

#[tokio::test]
async fn an_edited_page_embeds_only_its_changed_chunk() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    world.embedder.reset();
    {
        let mut graph = world.graph.lock().unwrap();
        let page = graph.page_mut(a);
        page.blocks[1].content = paragraph("bravoedited");
        page.file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
    }
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_written, report.pages_unchanged, report.chunks_embedded, report.chunks_reused), (1, 4, 1, 1));
    let texts = world.embedder.texts.lock().unwrap().clone();
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("bravoedited"), "only the edited block's chunk was embedded");
    assert_eq!(world.held().1, 7, "the old chunk is gone and the new one is in: no duplicate");
}

#[tokio::test]
async fn a_touched_file_with_the_same_content_moves_the_signal_and_embeds_nothing() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    world.embedder.reset();
    world.graph.lock().unwrap().page_mut(a).file_time = Some("2025-03-01T00:00:00.000Z".to_owned());
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_written, report.chunks_embedded, report.chunks_reused), (1, 0, 2));
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0);
    let again = world.boot().await.unwrap();
    assert_eq!((again.pages_written, again.pages_unchanged), (0, 5), "the new signal is recorded");
}

#[tokio::test]
async fn a_renamed_page_is_a_change_though_its_file_time_is_the_same() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    world.graph.lock().unwrap().page_mut(a).title = "Alice Renamed".to_owned();
    let report = world.boot().await.unwrap();
    assert_eq!(report.pages_written, 1);
}

#[tokio::test]
async fn a_deleted_page_and_a_page_that_lost_its_text_are_removed_from_the_index() {
    let world = World::new().await;
    let (a, _, _, draft) = standard(&world);
    world.boot().await.unwrap();
    {
        let mut graph = world.graph.lock().unwrap();
        graph.pages.retain(|page| page.id != a);
        graph.page_mut(draft).blocks.clear();
    }
    let report = world.boot().await.unwrap();
    assert_eq!(report.pages_removed, 2);
    let (pages, chunks) = world.held();
    assert_eq!((pages.len(), chunks), (3, 4));
    assert!(!pages.contains(&uuid(a)));
}

// ---- a page that comes back under a new uuid (#801) ----

/// The pages the index holds now, as (uuid, lowercase name's presence is not asked: the name never leaves the store), sorted by uuid.
fn held_entries(world: &World) -> Vec<logseq_mcp_server::semantic::store::PageEntry> {
    let (writer, _) = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).unwrap();
    let mut entries = writer.indexed_pages().unwrap();
    entries.sort_by(|a, b| a.page.as_str().cmp(b.page.as_str()));
    entries
}

#[tokio::test]
async fn an_edit_that_moves_the_uuids_of_the_pages_it_links_to_rewrites_only_the_edited_page() {
    let world = World::new().await;
    let (a, b, c, d) = standard(&world);
    world.boot().await.unwrap();
    world.embedder.reset();
    let (new_a, new_b, new_c) = {
        let mut graph = world.graph.lock().unwrap();
        // The live finding on #800: one edit to a page that links to two others gave the edited page and the pages it links to new uuids, and moved the time of
        // the edited page's file only.
        let page = graph.page_mut(a);
        page.blocks[1].content = paragraph("bravoedited");
        page.file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        (graph.move_uuid(a), graph.move_uuid(b), graph.move_uuid(c))
    };
    let seen = world.blocks_queries().len();
    let calls_before = world.logseq_calls();
    let report = world.boot().await.unwrap();
    // The boot's graph, the three listings, the graph check before the pages are moved, and the batches: the edited page with the draft (a blocks query and a check), and the
    // journal (a blocks query: nothing of it changed, so no check). The old entry of the edited page went with its write, so there is no removal and no check for one.
    assert_eq!(world.logseq_calls() - calls_before, 1 + 3 + 1 + 2 + 1);
    assert_eq!((report.pages_written, report.pages_removed), (1, 1), "only the edited page is written (its old entry goes); the pages it links to are kept, not read and written again");
    assert_eq!((report.chunks_embedded, report.chunks_reused), (1, 1));
    let texts = world.embedder.texts.lock().unwrap().clone();
    assert_eq!(texts.len(), 1, "one chunk is embedded: the edited one");
    let read: Vec<i64> = queries_since(&world, seen).into_iter().flatten().collect();
    assert!(read.contains(&a) && !read.contains(&b) && !read.contains(&c), "the blocks of the edited page were read, and the pages it links to were not: {read:?}");
    let held = held_entries(&world).into_iter().map(|entry| entry.page.as_str().to_owned()).collect::<Vec<_>>();
    let mut expected = vec![new_a, new_b, new_c, uuid(d), uuid(d + 1)];
    expected.sort();
    assert_eq!(held, expected, "each page is held once, under its new uuid, and no old uuid is left");
    assert_eq!(world.held().1, 7, "the old chunk of the edited page is gone and nothing is duplicated");
    // The next pass finds nothing to do.
    let again = world.boot().await.unwrap();
    assert_eq!((again.pages_written, again.pages_unchanged), (0, 5));
}

#[tokio::test]
async fn pages_that_only_moved_their_uuid_are_moved_in_the_index_with_no_block_read_and_nothing_embedded() {
    let world = World::new().await;
    let (a, b, c, d) = standard(&world);
    world.boot().await.unwrap();
    let before = held_entries(&world);
    let chunks_before = world.held().1;
    world.embedder.reset();
    let (new_a, new_b, new_c) = {
        let mut graph = world.graph.lock().unwrap();
        (graph.move_uuid(a), graph.move_uuid(b), graph.move_uuid(c))
    };
    let calls_before = world.logseq_calls();
    let seen = world.blocks_queries().len();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_rekeyed, report.pages_written, report.pages_removed, report.pages_failed), (3, 0, 0, 0));
    assert_eq!((report.pages_listed, report.pages_unchanged, report.chunks_embedded, report.chunks_reused), (5, 5, 0, 0));
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0, "nothing is embedded");
    // The boot's getCurrentGraph, the pages with files, the pages with blocks, the pages with blocks and no file and their blocks (the two told by their content),
    // and one more graph check before the rekey, which is a write. A page moved to its new uuid is read by no blocks query of its own.
    assert_eq!(world.logseq_calls() - calls_before, 6);
    let read: Vec<i64> = queries_since(&world, seen).into_iter().flatten().collect();
    assert!(!read.contains(&a) && !read.contains(&b) && !read.contains(&c), "{read:?}");
    // What the index holds: the same pages under the new uuids with the same signals, hashes and check times, and the same chunks.
    let after = held_entries(&world);
    assert_eq!(after.len(), before.len());
    let key = |entry: &logseq_mcp_server::semantic::store::PageEntry| (entry.signal.clone(), entry.content_hash.clone(), entry.checked_at_ms, entry.label.clone());
    for (old, new) in [(a, &new_a), (b, &new_b), (c, &new_c)] {
        let was = before.iter().find(|entry| entry.page.as_str() == uuid(old)).unwrap();
        let is = after.iter().find(|entry| entry.page.as_str() == new).expect("held under its new uuid");
        assert_eq!(key(was), key(is));
        assert!(after.iter().all(|entry| entry.page.as_str() != uuid(old)), "nothing under the old uuid");
    }
    assert!(after.iter().any(|entry| entry.page.as_str() == uuid(d)), "a page that kept its uuid is as it was");
    assert_eq!(world.held().1, chunks_before);
    let again = world.boot().await.unwrap();
    assert_eq!((again.pages_rekeyed, again.pages_written, again.pages_unchanged), (0, 0, 5));
}

#[tokio::test]
async fn the_edited_page_under_a_new_uuid_replaces_its_old_entry_and_is_never_held_twice() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    let new_a = {
        let mut graph = world.graph.lock().unwrap();
        graph.page_mut(a).blocks[1].content = paragraph("bravoedited");
        graph.page_mut(a).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        graph.move_uuid(a)
    };
    let calls_before = world.logseq_calls();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_written, report.pages_rekeyed, report.pages_removed), (1, 0, 1), "written under the new uuid, and the old entry went with it");
    let held = world.held().0;
    assert!(held.contains(&new_a) && !held.contains(&uuid(a)));
    assert_eq!(held.len(), 5);
    assert_eq!(world.held().1, 7);
    // The boot's graph, the three listings, a blocks query and a graph check for the batch of the edited page and the draft, and a blocks query for the journal
    // (nothing of it changed, so no check). The old entry went with the page, so there is no removal left at the end of the pass, and so no graph check for one.
    assert_eq!(world.logseq_calls() - calls_before, 1 + 3 + 2 + 1);
}

#[tokio::test]
async fn the_old_entry_of_a_rewritten_page_goes_with_the_write_and_not_at_the_end_of_a_pass_that_may_not_get_there() {
    let world = World::new().await;
    let (a, _, c, d) = standard(&world);
    world.boot().await.unwrap();
    let new_a = {
        let mut graph = world.graph.lock().unwrap();
        graph.page_mut(d).blocks[0].content = "a draft with other words".to_owned();
        graph.page_mut(a).blocks[1].content = paragraph("bravoedited");
        graph.page_mut(a).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        graph.page_mut(c).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        graph.move_uuid(a)
    };
    // Two batches: the edited page and another changed page, then the changed draft and the journal. The graph switches before the second batch writes, so the pass stops
    // before the end, where the pages the listing no longer has are removed.
    {
        let mut graph = world.graph.lock().unwrap();
        graph.other_graph_after = Some(graph.graph_calls + 2);
    }
    assert!(world.boot().await.is_none());
    let held = world.held().0;
    assert!(held.contains(&new_a), "the edited page is held under its new uuid");
    assert!(!held.contains(&uuid(a)), "and its old entry is not held beside it, though the pass stopped before its removals");
}

/// The edited page "Alice Notes" under a new uuid, with a changed second block and a later file time, so it cannot be moved and is written as a changed page (#815).
fn edit_under_a_new_uuid(world: &World, page: i64) -> String {
    let mut graph = world.graph.lock().unwrap();
    graph.page_mut(page).blocks[1].content = paragraph("bravoedited");
    graph.page_mut(page).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
    graph.move_uuid(page)
}

#[tokio::test]
async fn a_replacement_the_embedder_could_not_write_keeps_the_old_entry_and_the_next_pass_reuses_its_chunks() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    let chunks_before = world.held().1;
    let new_a = edit_under_a_new_uuid(&world, a);
    // The embedder is down for the edited chunk (and only for it, as the rest of the page's chunks are held).
    world.embedder.failing(|texts, _| texts.iter().any(|t| t.contains("bravoedited")).then(|| EmbedError::Transient("down".to_owned())));
    let calls_before = world.logseq_calls();
    let report = world.boot().await.expect("one failed batch is under the limit in a row, so the pass goes on to its end");
    assert_eq!((report.pages_failed, report.pages_removed), (1, 0), "the page is counted as failed and nothing is removed");
    // The same calls as the pass that lands (`1 + 3 + 2 + 1`): the old entry is not in `stale`, so there is no removal and no graph check for one.
    assert_eq!(world.logseq_calls() - calls_before, 1 + 3 + 2 + 1);
    let held = world.held();
    assert!(held.0.contains(&uuid(a)) && !held.0.contains(&new_a), "the old entry is kept until its replacement is written");
    assert_eq!(held.1, chunks_before, "the index is as it was, chunks included");
    // How the index reports it (#815): the entry is a page the index holds, so it is in `pages_indexed`; the page is also in `pages_failed`; nothing is added to the status.
    let status = world.status.snapshot();
    assert_eq!((status.pages_indexed, status.pages_failed, status.pages_total), (5, 1, Some(5)));

    // The next boot finds the page by the same path (its file time) and writes it, with the chunk it already has reused and one chunk embedded.
    world.embedder.healthy();
    world.embedder.reset();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_written, report.pages_removed, report.pages_failed, report.chunks_embedded, report.chunks_reused), (1, 1, 0, 1, 1));
    assert_eq!(world.embedder.texts_asked(), 1, "only the edited chunk is embedded");
    let held = world.held();
    assert!(held.0.contains(&new_a) && !held.0.contains(&uuid(a)) && held.0.len() == 5);
    assert_eq!(held.1, 7);
}

#[tokio::test]
async fn a_replacement_whose_blocks_logseq_could_not_read_keeps_the_old_entry() {
    let world = World::stalling().await;
    let (a, ..) = standard(&world);
    world.boot_with(&world.stalling_setup(8, 100)).await.unwrap();
    let chunks_before = world.held().1;
    let new_a = edit_under_a_new_uuid(&world, a);
    world.graph.lock().unwrap().stall = Some(Stall { over: 8, pages: vec![a], status: None });
    let report = world.boot_with(&world.stalling_setup(8, 100)).await.expect("the pass finishes");
    assert_eq!((report.pages_written, report.pages_failed, report.pages_removed), (0, 1, 0));
    let held = world.held();
    assert!(held.0.contains(&uuid(a)) && !held.0.contains(&new_a), "the old entry is kept");
    assert_eq!(held.1, chunks_before);

    world.graph.lock().unwrap().stall = None;
    world.embedder.reset();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_written, report.pages_removed, report.pages_failed, report.chunks_embedded, report.chunks_reused), (1, 1, 0, 1, 1));
    assert!(world.held().0.contains(&new_a) && !world.held().0.contains(&uuid(a)));
}

#[tokio::test]
async fn a_replacement_that_lands_without_a_chunk_the_model_refused_has_no_old_entry_left_and_no_removal_call() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    let new_a = edit_under_a_new_uuid(&world, a);
    world.graph.lock().unwrap().page_mut(a).blocks[1].content = paragraph("refusedtext");
    world.embedder.failing(|texts, _| texts.iter().any(|t| t.contains("refusedtext")).then(|| EmbedError::Permanent("longer than the context".to_owned())));
    let calls_before = world.logseq_calls();
    let report = world.boot().await.unwrap();
    // The page is written without the refused chunk: it landed, so its old entry went with it and nothing is left to remove at the end of the pass.
    assert_eq!((report.pages_written, report.pages_removed, report.chunks_skipped, report.pages_failed), (1, 1, 1, 0));
    let held = world.held();
    assert!(held.0.contains(&new_a) && !held.0.contains(&uuid(a)) && held.0.len() == 5);
    assert_eq!(held.1, 6, "the refused chunk is not in the index, and no chunk of the old entry is left");
    assert_eq!(world.logseq_calls() - calls_before, 1 + 3 + 2 + 1, "no graph check for a removal at the end of the pass");
}

#[tokio::test]
async fn a_replacement_the_model_refused_outright_keeps_the_old_entry() {
    let world = World::new().await;
    let (a, b, ..) = standard(&world);
    world.boot().await.unwrap();
    let chunks_before = world.held().1;
    let new_a = edit_under_a_new_uuid(&world, a);
    {
        let mut graph = world.graph.lock().unwrap();
        graph.page_mut(a).blocks[1].content = paragraph("refusedtext");
        // A second changed page in the batch, so that the pooled request holds two texts.
        graph.page_mut(b).blocks[0].content = paragraph("charlieedited");
        graph.page_mut(b).file_time = Some("2025-02-02T00:00:00.000Z".to_owned());
    }
    // The pooled request is refused, and the edited page asked for alone fails in a way that may pass: it is deferred, not written without its chunk.
    world.embedder.failing(|texts, _| texts.iter().any(|t| t.contains("refusedtext")).then(|| if texts.len() > 1 { EmbedError::Permanent("refused".to_owned()) } else { EmbedError::Transient("down".to_owned()) }));
    let mut setup = world.setup();
    setup.settings.page_batch = 8;
    let report = boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.expect("one failed page is under the limit in a row");
    assert_eq!((report.pages_written, report.pages_failed, report.pages_removed), (1, 1, 0), "the other page is written; the edited one is deferred");
    let held = world.held();
    assert!(held.0.contains(&uuid(a)) && !held.0.contains(&new_a), "the old entry is kept");
    assert_eq!(held.1, chunks_before, "the other page was rewritten with the same number of chunks");
}

#[tokio::test]
async fn a_page_told_by_its_content_that_comes_back_under_a_new_uuid_is_written_and_its_old_entry_removed() {
    let world = World::new().await;
    let (_, _, _, draft) = standard(&world);
    world.boot().await.unwrap();
    world.embedder.reset();
    let new_draft = world.graph.lock().unwrap().move_uuid(draft);
    let report = world.boot().await.unwrap();
    // It has no file, so nothing says it is the page it was but its content: it is read and written as a new page, with its chunk reused, and the old entry goes.
    assert_eq!((report.pages_rekeyed, report.pages_written, report.pages_removed, report.chunks_embedded, report.chunks_reused), (0, 1, 1, 0, 1));
    let held = world.held().0;
    assert!(held.contains(&new_draft) && !held.contains(&uuid(draft)) && held.len() == 5);
}

/// Two pages with this made-up name, listed at once or held at once, are not told apart by it.
#[tokio::test]
async fn two_stored_pages_with_one_name_are_not_told_apart_and_the_page_is_written_normally() {
    let world = World::new().await;
    let (first, second) = {
        let mut graph = world.graph.lock().unwrap();
        // The same file time, so that whichever of the two stored pages a wrong pick took would match the listed page's recorded signal, and the page would be
        // moved: the test then fails whatever the order the stored pages come out in.
        let first = graph.add_page("Twin Page", Some("2025-01-01T00:00:00.000Z"), &[paragraph("alpha")]);
        let second = graph.add_page("Twin Page", Some("2025-01-01T00:00:00.000Z"), &[paragraph("bravo")]);
        (first, second)
    };
    world.boot().await.unwrap();
    assert_eq!(world.held().0.len(), 2, "the index holds two pages of the one name");
    world.embedder.reset();
    // One of them goes, and the other comes back under a new uuid with the file time it had.
    let new_first = {
        let mut graph = world.graph.lock().unwrap();
        graph.pages.retain(|page| page.id != second);
        graph.move_uuid(first)
    };
    let report = world.boot().await.unwrap();
    assert_eq!(report.pages_rekeyed, 0, "which of the two it is cannot be told by the name");
    assert_eq!((report.pages_written, report.pages_removed, report.chunks_embedded, report.chunks_reused), (1, 2, 0, 1), "it is written as a page and both old entries go");
    assert_eq!(world.held().0, vec![new_first], "one page is held, once");
}

#[tokio::test]
async fn two_listed_pages_with_one_name_are_not_taken_for_a_page_that_moved() {
    let world = World::new().await;
    let first = world.graph.lock().unwrap().add_page("Twin Page", Some("2025-01-01T00:00:00.000Z"), &[paragraph("alpha")]);
    world.boot().await.unwrap();
    world.embedder.reset();
    // The page comes back under a new uuid with its file time, and a second page of the same name is listed beside it (not a page LogSeq lists twice, but a name
    // the pass must not guess about if it ever does). Which of the two the indexed page is cannot be told by the name.
    let (new_first, second) = {
        let mut graph = world.graph.lock().unwrap();
        let second = graph.add_page("Twin Page", Some("2025-01-02T00:00:00.000Z"), &[paragraph("bravo")]);
        (graph.move_uuid(first), second)
    };
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_rekeyed, report.pages_written, report.pages_removed), (0, 2, 1));
    let mut expected = vec![new_first, uuid(second)];
    expected.sort();
    assert_eq!(world.held().0, expected, "each is held once, and the old uuid is not held");
}

#[tokio::test]
async fn a_new_page_with_the_old_name_of_a_page_that_is_still_listed_is_not_a_page_that_moved() {
    let world = World::new().await;
    let (a, b, ..) = standard(&world);
    world.boot().await.unwrap();
    world.embedder.reset();
    // An indexed page is renamed (it is still listed under its own uuid), and a new page takes the name it had, with the same file time. Another page is gone, so the
    // pass does have a page the listing no longer has, and it is not the one to move.
    let new = {
        let mut graph = world.graph.lock().unwrap();
        graph.pages.retain(|page| page.id != b);
        graph.page_mut(a).title = "Alice Renamed".to_owned();
        graph.add_page("Alice Notes", Some("2025-01-01T00:00:00.000Z"), &[paragraph("alpha"), paragraph("bravo")])
    };
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_rekeyed, report.pages_written, report.pages_removed), (0, 2, 1), "the renamed page and the new one are written; the page that is gone is removed");
    let held = world.held().0;
    assert!(held.contains(&uuid(a)) && held.contains(&uuid(new)) && !held.contains(&uuid(b)));
}

#[tokio::test]
async fn a_move_the_store_does_not_make_leaves_the_page_to_be_written_as_a_changed_one() {
    let world = World::new().await;
    let (a, b, ..) = standard(&world);
    world.boot().await.unwrap();
    let (new_a, new_b) = {
        let mut graph = world.graph.lock().unwrap();
        (graph.move_uuid(a), graph.move_uuid(b))
    };
    // The entry of one page is gone from the file between the listing and the move (something else removed it): the store has nothing to move.
    let asked = world.graph.lock().unwrap().graph_calls;
    let path = world.index_path();
    let doomed = uuid(a);
    world.graph.lock().unwrap().on_graph_call = Some((
        asked + 2,
        Box::new(move || {
            let connection = Connection::open(path.as_path()).unwrap();
            connection.execute("DELETE FROM chunk WHERE page_uuid = ?1", [&doomed]).unwrap();
            connection.execute("DELETE FROM page WHERE page_uuid = ?1", [&doomed]).unwrap();
        }),
    ));
    world.embedder.reset();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_rekeyed, report.pages_written, report.pages_failed), (1, 1, 0), "the page that could not be moved is written, the other was moved");
    assert_eq!(world.embedder.texts_asked(), 2, "its chunks were gone with its entry, so they are embedded again");
    let held = world.held().0;
    assert!(held.contains(&new_a) && held.contains(&new_b) && !held.contains(&uuid(a)) && !held.contains(&uuid(b)) && held.len() == 5);
}

#[tokio::test]
async fn a_graph_switched_before_a_page_is_moved_moves_nothing() {
    let world = World::new().await;
    let (a, b, ..) = standard(&world);
    world.boot().await.unwrap();
    let before = held_entries(&world);
    let asked = {
        let mut graph = world.graph.lock().unwrap();
        graph.move_uuid(a);
        graph.move_uuid(b);
        graph.graph_calls
    };
    // The boot asks which graph is open, and the check before the move asks next: that answer is another graph's, whose listing is what the pass holds.
    world.graph.lock().unwrap().other_graph_after = Some(asked + 1);
    assert!(world.boot().await.is_none());
    assert_eq!(world.status.snapshot().last_pass, Some(PassEnd::Stopped(Unavailable::OtherGraph)));
    assert_eq!(held_entries(&world), before, "no page was moved on the say-so of a listing of another graph");
}

#[tokio::test]
async fn a_writer_that_lost_its_lease_moves_no_page_and_the_pass_stops_as_a_writer_that_stopped() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    let before = held_entries(&world);
    let asked = {
        let mut graph = world.graph.lock().unwrap();
        graph.move_uuid(a);
        graph.graph_calls
    };
    // The lease runs out in a millisecond, and another process takes it while the pass waits on LogSeq's answer to the check made before the move
    // (the boot's call is the next one, then this).
    let taker: Arc<Mutex<Option<IndexWriter>>> = Arc::new(Mutex::new(None));
    {
        let (path, manifest, slot) = (world.index_path(), world.manifest(), Arc::clone(&taker));
        world.graph.lock().unwrap().on_graph_call = Some((
            asked + 2,
            Box::new(move || {
                std::thread::sleep(Duration::from_millis(20));
                let (writer, _) = IndexWriter::open(&path, &manifest, &WriterOptions::default()).expect("the lease had run out");
                *slot.lock().unwrap() = Some(writer);
            }),
        ));
    }
    let mut setup = world.setup();
    setup.writer = WriterOptions { lease_ttl: Duration::from_millis(1), clock: Clock::System, ..WriterOptions::default() };
    assert!(world.boot_with(&setup).await.is_none());
    assert_eq!(world.status.snapshot().last_pass, Some(PassEnd::Stopped(Unavailable::WriterStopped)));
    let taker = taker.lock().unwrap().take().expect("the other writer took the lease");
    let mut after = taker.indexed_pages().unwrap();
    after.sort_by(|x, y| x.page.as_str().cmp(y.page.as_str()));
    assert_eq!(after, before, "the writer that lost the lease moved nothing");
}

// ---- the embedder fails, and the pass is killed ----

#[tokio::test]
async fn an_embedder_that_fails_past_its_retries_stops_the_pass_and_the_next_boot_finishes_it() {
    let world = World::new().await;
    {
        let mut graph = world.graph.lock().unwrap();
        for n in 0..8 {
            graph.add_page(&format!("Page {n}"), Some("2025-01-01T00:00:00.000Z"), &[paragraph(&format!("topic{n}")), paragraph(&format!("other{n}"))]);
        }
    }
    // Healthy for the first batch (2 pages), then down.
    world.embedder.failing(|_, call| (call > 1).then(|| EmbedError::Transient("down".to_owned())));
    let outcome = world.boot().await;
    assert!(outcome.is_none(), "the pass stopped early");
    let status = world.status.snapshot();
    assert_eq!(status.state, State::Idle);
    assert!(matches!(status.last_pass, Some(logseq_mcp_server::semantic::status::PassEnd::Stopped(Unavailable::Embedder))));
    let attempts = Settings::default().embed_attempts as usize;
    let max_failures = Settings::default().max_consecutive_failures as usize;
    // One batch embedded, then `max_consecutive_failures` batches that each used all their attempts, and no more.
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 1 + attempts * max_failures);
    let (pages, _) = world.held();
    assert_eq!(pages.len(), 2, "what was written stays written, and nothing half-written is there");
    assert_eq!(world.status.snapshot().last_reconciled_ms, None, "a pass that did not finish is not recorded as one");

    world.embedder.healthy();
    world.embedder.reset();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_unchanged, report.pages_written), (2, 6));
    // The end state is the one a run that was never interrupted reaches: 8 pages, 16 chunks, none twice.
    let (pages, chunks) = world.held();
    assert_eq!((pages.len(), chunks), (8, 16));
    assert_eq!(world.embedder.texts_asked(), 12, "only what was missing was embedded");
}

#[tokio::test]
async fn a_rate_limit_is_waited_out_and_a_long_ask_is_not() {
    let world = World::new().await;
    standard(&world);
    world.embedder.failing(|_, call| (call == 1).then(|| EmbedError::RateLimited { retry_after: Some(Duration::from_millis(5)) }));
    let report = world.boot().await.unwrap();
    assert_eq!(report.pages_written, 5);
    let world = World::new().await;
    standard(&world);
    world.embedder.failing(|_, _| Some(EmbedError::RateLimited { retry_after: Some(Duration::from_secs(3600)) }));
    let report = world.boot().await.expect("two batches failed, which is under the limit in a row, so the pass goes on to its end");
    // An ask past the limit ends the attempts at once: 1 request per batch, not 3. The pages are counted as failed, not dropped. The
    // journal's batch needs no embedding, so it is written.
    assert_eq!((world.embedder.calls.load(Ordering::SeqCst), report.pages_failed, report.pages_written), (2, 4, 1));
    assert_eq!(world.status.snapshot().pages_failed, 4);
}

#[tokio::test]
async fn a_chunk_the_model_refuses_costs_that_chunk_and_not_its_page_or_its_batch() {
    let world = World::new().await;
    standard(&world);
    world.graph.lock().unwrap().pages[1].blocks[1].content = paragraph("refusedtext");
    world.embedder.failing(|texts, _| texts.iter().any(|t| t.contains("refusedtext")).then(|| EmbedError::Permanent("longer than the context".to_owned())));
    let report = world.boot().await.expect("one refused chunk does not stop the pass");
    assert_eq!((report.pages_written, report.chunks_skipped, report.pages_failed), (5, 1, 0));
    assert_eq!(world.held().1, 6, "every other chunk is in, and the page it belongs to is searched without that one");
    assert_eq!(world.status.snapshot().chunks_skipped, 1);

    // The page is looked at again on the next boot, and only its refused chunk is asked for again.
    world.embedder.reset();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_written, report.pages_unchanged, report.chunks_skipped), (1, 4, 1));
    assert!(world.embedder.texts.lock().unwrap().is_empty(), "the refused text never succeeds, and the others are reused");
}

#[tokio::test]
async fn killing_a_pass_at_any_batch_and_running_again_converges_to_the_same_end_state() {
    // The reference: an uninterrupted pass.
    let reference = World::new().await;
    {
        let mut graph = reference.graph.lock().unwrap();
        for n in 0..8 {
            graph.add_page(&format!("Page {n}"), Some("2025-01-01T00:00:00.000Z"), &[paragraph(&format!("topic{n}")), paragraph(&format!("other{n}"))]);
        }
    }
    reference.boot().await.unwrap();
    let (reference_pages, reference_chunks) = reference.held();

    // Killed after each batch in turn: the embedder fails for good from call `k` on.
    for k in 2..=3 {
        let world = World::new().await;
        {
            let mut graph = world.graph.lock().unwrap();
            for n in 0..8 {
                graph.add_page(&format!("Page {n}"), Some("2025-01-01T00:00:00.000Z"), &[paragraph(&format!("topic{n}")), paragraph(&format!("other{n}"))]);
            }
        }
        world.embedder.failing(move |_, call| (call >= k).then(|| EmbedError::Transient("killed".to_owned())));
        // k = 2 stops the pass (three batches in a row fail); k = 3 leaves two pages undone and finishes. Either way, what is done stays done.
        world.boot().await;
        world.embedder.healthy();
        world.boot().await.unwrap();
        let (pages, chunks) = world.held();
        assert_eq!((pages, chunks), (reference_pages.clone(), reference_chunks), "killed at call {k}");
    }
}

// ---- LogSeq answers badly ----

#[tokio::test]
async fn a_null_answer_is_not_an_empty_graph_and_nothing_is_removed_by_it() {
    let world = World::new().await;
    standard(&world);
    world.boot().await.unwrap();
    world.graph.lock().unwrap().no_answer = true;
    let outcome = world.boot().await;
    assert!(outcome.is_none());
    assert_eq!(world.held().0.len(), 5, "a pass that could not list the graph removes nothing");
    assert!(matches!(world.status.snapshot().last_pass, Some(logseq_mcp_server::semantic::status::PassEnd::Stopped(Unavailable::LogSeq))));
}

#[tokio::test]
async fn logseq_not_running_is_retried_a_bounded_number_of_times_and_then_reported() {
    let world = World::new().await;
    let mut setup = world.setup();
    // Nothing listens here.
    let dead = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    setup.client = Arc::new(logseq_mcp_server::client::LogseqClient::new(&logseq_mcp_server::config::Config {
        api_url: dead,
        auth_token: "t".into(),
        timeout_ms: Some(500),
        tips: None,
        semantic: None,
        memory: None,
    }));
    let outcome = boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await;
    assert!(outcome.is_none());
    assert_eq!(world.status.snapshot().state, State::Unavailable(Unavailable::LogSeq));
    assert!(!world.index_path().as_path().exists(), "no index file without a graph to index");
}

#[tokio::test]
async fn a_page_with_a_file_and_no_blocks_yet_is_looked_at_again_until_it_has_some() {
    // LogSeq can know a file's time before it has parsed the file's blocks. The page must not be recorded as done under that time.
    let world = World::new().await;
    let (a, ..) = standard(&world);
    let blocks = std::mem::take(&mut world.graph.lock().unwrap().page_mut(a).blocks);
    let first = world.boot().await.unwrap();
    assert_eq!((first.pages_listed, first.pages_written, first.chunks_embedded), (5, 5, 5));
    let second = world.boot().await.unwrap();
    assert_eq!((second.pages_unchanged, second.pages_written), (5, 0), "nothing to write while the page has no blocks, and no work repeated");
    // The blocks arrive; the file's time is the same.
    world.graph.lock().unwrap().page_mut(a).blocks = blocks;
    let third = world.boot().await.unwrap();
    assert_eq!((third.pages_written, third.chunks_embedded, third.pages_unchanged), (1, 2, 4));
    assert_eq!(world.held().1, 7);
    let fourth = world.boot().await.unwrap();
    assert_eq!((fourth.pages_written, fourth.pages_unchanged), (0, 5), "now it is told by its file");
}

#[tokio::test]
async fn a_graph_switched_during_the_pass_stops_it_before_the_next_batch_writes_anything() {
    let world = World::new().await;
    standard(&world);
    // getCurrentGraph is asked once at boot and once per batch before it writes: the third answer is another graph's.
    world.graph.lock().unwrap().other_graph_after = Some(2);
    let outcome = world.boot().await;
    assert!(outcome.is_none());
    assert_eq!(world.status.snapshot().last_pass, Some(logseq_mcp_server::semantic::status::PassEnd::Stopped(Unavailable::OtherGraph)));
    assert_eq!(world.held().0.len(), 2, "the first batch, which was the graph's, is there; nothing of the second is");
    assert_eq!(world.embedder.texts_asked(), 4, "and the second batch was not embedded");
}

#[tokio::test]
async fn a_graph_switched_before_the_removals_removes_nothing() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    let asked = {
        let mut graph = world.graph.lock().unwrap();
        graph.pages.retain(|page| page.id != a);
        graph.graph_calls
    };
    // The boot asks once; the removals ask next, and that answer is another graph's.
    world.graph.lock().unwrap().other_graph_after = Some(asked + 1);
    assert!(world.boot().await.is_none());
    assert_eq!(world.held().0.len(), 5, "no page was removed on the say-so of a listing of another graph");
}

#[tokio::test]
async fn an_empty_listing_while_the_index_holds_pages_leaves_the_index_alone() {
    let world = World::new().await;
    standard(&world);
    world.boot().await.unwrap();
    // LogSeq answers `[]`, as a graph that is loading or re-indexing does.
    world.graph.lock().unwrap().pages.clear();
    assert!(world.boot().await.is_none());
    assert_eq!(world.held().0.len(), 5, "an empty answer is not a graph with no pages");
    assert_eq!(world.status.snapshot().last_pass, Some(logseq_mcp_server::semantic::status::PassEnd::Stopped(Unavailable::LogSeq)));
    // An empty graph and an empty index agree, and the pass finishes.
    let empty = World::new().await;
    let report = empty.boot().await.expect("nothing to index is not a failure");
    assert_eq!((report.pages_listed, report.pages_written), (0, 0));
}

#[tokio::test]
async fn a_graph_over_the_page_limit_is_reported_as_that_and_not_as_logseq_failing() {
    let world = World::new().await;
    standard(&world);
    let mut setup = world.setup();
    setup.settings.max_pages = 3;
    assert!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.is_none());
    assert_eq!(world.status.snapshot().last_pass, Some(logseq_mcp_server::semantic::status::PassEnd::Stopped(Unavailable::TooManyPages)));
    assert!(!world.index_path().as_path().exists() || world.held().0.is_empty());
}

// ---- the stop rule, and the writes repeated ----

#[tokio::test]
async fn a_failure_in_a_row_stops_the_pass_but_failures_with_a_success_between_do_not() {
    let world = World::new().await;
    {
        let mut graph = world.graph.lock().unwrap();
        for n in 0..12 {
            graph.add_page(&format!("Page {n}"), Some("2025-01-01T00:00:00.000Z"), &[paragraph(&format!("topic{n}")), paragraph(&format!("other{n}"))]);
        }
    }
    // Six batches of 2 pages, two requests for each failed one: batches 1, 3 and 5 fail, 2, 4 and 6 succeed. That is three failures, none in a row.
    world.embedder.failing(|_, call| matches!(call, 1 | 2 | 4 | 5 | 7 | 8).then(|| EmbedError::Transient("down".to_owned())));
    let report = world.boot().await.expect("never three batches in a row, so the pass reaches its end");
    assert_eq!((report.pages_failed, report.pages_written), (6, 6));
}

#[tokio::test]
async fn a_dead_embedder_costs_the_retries_of_three_pages_and_not_of_the_whole_batch() {
    let world = World::new().await;
    {
        let mut graph = world.graph.lock().unwrap();
        for n in 0..6 {
            graph.add_page(&format!("Page {n}"), Some("2025-01-01T00:00:00.000Z"), &[paragraph(&format!("topic{n}"))]);
        }
    }
    // The pooled request is refused for good, so the batch is tried page by page; every page's request then fails in a way that may pass.
    world.embedder.failing(|texts, _| Some(if texts.len() > 1 { EmbedError::Permanent("refused".to_owned()) } else { EmbedError::Transient("down".to_owned()) }));
    let mut setup = world.setup();
    setup.settings.page_batch = 6;
    let outcome = boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await;
    assert!(outcome.is_none(), "three pages in a row failed");
    let attempts = Settings::default().embed_attempts as usize;
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 1 + 3 * attempts, "the pooled request, then three pages with all their attempts, and no more");
    assert_eq!(world.held().0.len(), 0, "the pages left are not written as if they had no text");
}

#[tokio::test]
async fn a_write_that_finds_the_index_locked_is_repeated() {
    let world = World::new().await;
    standard(&world);
    let mut setup = world.setup();
    setup.writer = WriterOptions { busy_timeout: Duration::from_millis(1), ..WriterOptions::default() };
    setup.settings.attempts = 3;
    setup.settings.backoff = Duration::from_millis(60);
    setup.settings.max_backoff = Duration::from_millis(60);
    // Another connection holds the write lock for 80 ms from before the first write: the first two attempts (at 0 and 60 ms) find it busy.
    let path = world.index_path().as_path().to_path_buf();
    *world.embedder.hook.lock().unwrap() = Some((1, Box::new(move || {
        let (held, wait) = std::sync::mpsc::channel();
        let path = path.clone();
        std::thread::spawn(move || {
            let other = rusqlite::Connection::open(&path).unwrap();
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            held.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(80));
            other.execute_batch("ROLLBACK").unwrap();
        });
        wait.recv().unwrap();
    })));
    let report = boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.expect("the write is repeated until the lock clears");
    assert_eq!(report.pages_written, 5);
    assert_eq!(world.held().1, 7);
}

// ---- two reconcilers, one index ----

/// The lease of the index, held by another process (here a second writer), with `ttl` as its term.
fn hold_lease(world: &World, ttl: Duration) -> IndexWriter {
    IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions { lease_ttl: ttl, ..WriterOptions::default() }).unwrap().0
}

/// What a test watches of a reconciler that waits for the lease: at each `getCurrentGraph`, its number, the state, and the calls made so far.
type Watched = Arc<Mutex<Vec<(usize, State, usize, usize)>>>;

/// Make the mock LogSeq note, on each `getCurrentGraph`, the status and the calls so far, and let go of `holder` at the `release_at`-th.
fn watch_and_release(world: &World, holder: IndexWriter, release_at: usize) -> Watched {
    let watched: Watched = Arc::new(Mutex::new(Vec::new()));
    let (noted, status, embedder, logseq_seen) = (Arc::clone(&watched), Arc::clone(&world.status), Arc::clone(&world.embedder), Arc::clone(&world.logseq.seen));
    let mut holder = Some(holder);
    world.graph.lock().unwrap().on_each_graph_call = Some(Box::new(move |n| {
        let calls = logseq_seen.lock().unwrap().len();
        noted.lock().unwrap().push((n, status.snapshot().state, embedder.calls.load(Ordering::SeqCst), calls));
        if n == release_at {
            drop(holder.take());
        }
    }));
    watched
}

#[tokio::test]
async fn a_second_reconciler_does_not_write_while_the_first_holds_the_lease_and_takes_over_when_it_lets_go() {
    let world = World::new().await;
    standard(&world);
    let holder = hold_lease(&world, Duration::from_secs(30));
    // The holder lets go at the third question to LogSeq: two tries find the lease held, and the third takes it.
    let watched = watch_and_release(&world, holder, 3);
    let report = world.boot().await.expect("the lease is taken as soon as it is free, and a pass runs");
    assert_eq!(report.pages_written, 5);
    let watched = watched.lock().unwrap().clone();
    let (numbers, states): (Vec<usize>, Vec<State>) = watched.iter().map(|(n, state, _, _)| (*n, *state)).unzip();
    assert_eq!(&numbers[..4], &[1, 2, 3, 4]);
    // The first question is the first try's, before anything is known; the second and third come after a try found the lease held; the
    // fourth is the pass's own check of the graph, which comes after the takeover.
    assert_eq!(states[0], State::Starting);
    assert_eq!(&states[1..3], &[State::OtherWriter, State::OtherWriter]);
    assert_eq!(states[3], State::Indexing);
    assert_eq!(world.status.snapshot().state, State::Idle);
    // Nothing was embedded while waiting, and the only calls to LogSeq were one question per try (the count is of the calls before this one).
    assert!(watched[..3].iter().all(|(_, _, embedded, _)| *embedded == 0));
    assert_eq!(watched[..3].iter().map(|(_, _, _, calls)| *calls).collect::<Vec<_>>(), vec![0, 1, 2], "one question per try, and no other call");
    assert_eq!(world.held().1, 7);
}

/// A generous bound for a test that waits for something to happen: far longer than it takes on a loaded machine, and only there so a broken
/// build fails the test and does not hang it.
const BOUND: Duration = Duration::from_secs(30);

/// Wait until the status says `state`, or fail after [`BOUND`].
async fn until_state(world: &World, state: State) {
    tokio::time::timeout(BOUND, async {
        while world.status.snapshot().state != state {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the state never became {state:?}: {:?}", world.status.snapshot().state));
}

#[tokio::test]
async fn a_reconciler_that_finds_the_lease_held_asks_nobody_anything_while_it_waits() {
    let world = World::new().await;
    standard(&world);
    let holder = hold_lease(&world, Duration::from_secs(30));
    let mut setup = world.setup();
    setup.start.lease_poll = Duration::from_secs(3600);
    let (embedder, status) = (Arc::clone(&world.embedder), Arc::clone(&world.status));
    // An hour between tries: once its first try has found the lease held, it is asleep.
    let task = tokio::spawn(async move { boot::run_with(embedder, &setup, &status).await });
    until_state(&world, State::OtherWriter).await;
    assert!(!task.is_finished(), "it is still waiting");
    assert_eq!(methods(&world.logseq), vec!["logseq.App.getCurrentGraph".to_owned()], "the one try's question about the open graph, and nothing since");
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0);
    task.abort();
    drop(holder);
}

#[tokio::test]
async fn a_lease_that_is_renewed_is_never_taken_however_long_the_other_server_works() {
    let world = World::new().await;
    standard(&world);
    // A term of a second, renewed every 100 ms: a test thread that is held up for most of a second under load still renews in time.
    let holder = hold_lease(&world, Duration::from_secs(1));
    let mut setup = world.setup();
    setup.start.lease_poll = Duration::from_millis(20);
    let boot = world.boot_with(&setup);
    tokio::pin!(boot);
    // Two terms of the lease, polled every 20 ms.
    for _ in 0..20 {
        tokio::select! {
            _ = &mut boot => panic!("a reconciler took a lease that was being renewed"),
            _ = tokio::time::sleep(Duration::from_millis(100)) => holder.heartbeat().expect("the holder's lease was not taken"),
        }
    }
    assert_eq!(world.status.snapshot().state, State::OtherWriter);
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0);
    // It stops renewing and lets go: now the waiting one takes it.
    drop(holder);
    assert!(tokio::time::timeout(BOUND, boot).await.expect("it takes over").is_some());
    assert_eq!(world.held().1, 7);
}

#[tokio::test]
async fn a_lease_is_free_at_the_moment_it_runs_out_and_not_a_millisecond_before() {
    let world = World::new().await;
    // A fixed clock, so the instant is exact: the lease taken at 1,000,000 ms with a term of 30 s runs out at 1,030,000.
    let at = |now: i64| WriterOptions { lease_ttl: Duration::from_secs(30), clock: Clock::Fixed(now), ..WriterOptions::default() };
    let holder = IndexWriter::open(&world.index_path(), &world.manifest(), &at(1_000_000)).unwrap().0;
    assert_eq!(IndexWriter::open(&world.index_path(), &world.manifest(), &at(1_029_999)).err(), Some(StoreError::LeaseHeld), "a millisecond before it runs out");
    let taker = IndexWriter::open(&world.index_path(), &world.manifest(), &at(1_030_000)).expect("at the moment it runs out").0;
    assert_eq!(holder.heartbeat().unwrap_err(), StoreError::LeaseLost, "the old holder lost it");
    drop(taker);
}

#[tokio::test]
async fn a_lease_that_runs_out_is_taken_by_the_one_that_waits_and_the_old_holder_stops() {
    let world = World::new().await;
    standard(&world);
    // A holder that is alive but writes nothing: its 150 ms term runs out.
    let holder = hold_lease(&world, Duration::from_millis(150));
    let mut setup = world.setup();
    setup.start.lease_poll = Duration::from_millis(20);
    let started = std::time::Instant::now();
    let report = tokio::time::timeout(BOUND, world.boot_with(&setup)).await.expect("it takes over").expect("and runs a pass");
    assert!(started.elapsed() >= Duration::from_millis(100), "not before the lease ran out");
    assert_eq!(report.pages_written, 5);
    assert_eq!(holder.heartbeat().unwrap_err(), StoreError::LeaseLost, "the old holder finds out it lost the lease");
}

#[tokio::test]
async fn a_graph_switched_while_it_waits_is_the_one_the_lease_is_taken_for() {
    let world = World::new().await;
    standard(&world);
    let holder = hold_lease(&world, Duration::from_secs(30));
    // The user switches graph after the first question; the holder lets go at the third.
    world.graph.lock().unwrap().other_graph_after = Some(1);
    let _watched = watch_and_release(&world, holder, 3);
    assert!(world.boot().await.is_some());
    let other = Manifest { graph: GraphId::parse(&format!("{}-other", world.graph_dir.to_str().unwrap())).unwrap(), ..world.manifest() };
    let (writer, outcome) = IndexWriter::open(&world.index_path(), &other, &WriterOptions::default()).unwrap();
    assert_eq!(outcome, logseq_mcp_server::semantic::store::OpenOutcome::Reused, "the index is the new graph's, not the old one's");
    assert_eq!(writer.coverage().unwrap().chunks, 7);
}

/// The calls `getCurrentGraph` fails on while a server waits: two whole tries of a boot's attempts (more than one try's worth), then it answers.
fn two_failed_tries() -> std::ops::RangeInclusive<usize> {
    // The first call is the boot's own, which finds the lease held; the ones after it are the waiting tries'.
    2..=1 + 2 * Start::default().attempts as usize
}

/// The state the watch noted at each of the calls `during`.
fn states_during(watched: &Watched, during: std::ops::RangeInclusive<usize>) -> Vec<State> {
    watched.lock().unwrap().iter().filter(|(n, ..)| during.contains(n)).map(|(_, state, ..)| *state).collect()
}

#[tokio::test]
async fn a_waiting_reconciler_outlasts_a_logseq_that_does_not_answer_and_still_takes_over() {
    let world = World::stalling().await;
    standard(&world);
    let holder = hold_lease(&world, Duration::from_secs(30));
    let failing = two_failed_tries();
    world.graph.lock().unwrap().graph_outage = Some(GraphOutage { calls: failing.clone(), null: false });
    // LogSeq answers again at the call after, and the holder lets go then.
    let watched = watch_and_release(&world, holder, failing.end() + 1);
    let report = tokio::time::timeout(BOUND, world.boot()).await.expect("it takes over").expect("the wait did not end in Unavailable, and a pass runs");
    assert_eq!(report.pages_written, 5);
    let during = states_during(&watched, failing.clone());
    assert_eq!(during.len(), failing.clone().count());
    assert!(during.iter().all(|state| *state == State::OtherWriter), "{during:?}");
    assert_eq!(world.status.snapshot().state, State::Idle);
    assert_eq!(world.held().1, 7);
}

#[tokio::test]
async fn a_waiting_reconciler_outlasts_a_logseq_that_answers_null_for_the_open_graph() {
    let world = World::new().await;
    standard(&world);
    let holder = hold_lease(&world, Duration::from_secs(30));
    let failing = two_failed_tries();
    world.graph.lock().unwrap().graph_outage = Some(GraphOutage { calls: failing.clone(), null: true });
    let watched = watch_and_release(&world, holder, failing.end() + 1);
    let report = tokio::time::timeout(BOUND, world.boot()).await.expect("it takes over").expect("the wait did not end in Unavailable, and a pass runs");
    assert_eq!(report.pages_written, 5);
    let during = states_during(&watched, failing.clone());
    assert_eq!(during.len(), failing.clone().count());
    assert!(during.iter().all(|state| *state == State::OtherWriter), "{during:?}");
}

#[tokio::test]
async fn a_boot_that_finds_logseq_down_before_any_lease_is_met_is_unavailable_as_before() {
    let world = World::stalling().await;
    standard(&world);
    world.graph.lock().unwrap().graph_outage = Some(GraphOutage { calls: 1..=100, null: false });
    assert!(tokio::time::timeout(BOUND, world.boot()).await.expect("it ends").is_none());
    assert_eq!(world.status.snapshot().state, State::Unavailable(Unavailable::LogSeq));
}

#[tokio::test]
async fn a_graph_switched_while_logseq_was_away_is_the_one_the_lease_is_taken_for() {
    let world = World::stalling().await;
    standard(&world);
    let holder = hold_lease(&world, Duration::from_secs(30));
    let failing = two_failed_tries();
    {
        let mut graph = world.graph.lock().unwrap();
        graph.graph_outage = Some(GraphOutage { calls: failing.clone(), null: false });
        // The first call answered the first graph; every one after the outage answers the other.
        graph.other_graph_after = Some(*failing.end());
    }
    let _watched = watch_and_release(&world, holder, failing.end() + 1);
    assert!(tokio::time::timeout(BOUND, world.boot()).await.expect("it takes over").is_some());
    let other = Manifest { graph: GraphId::parse(&format!("{}-other", world.graph_dir.to_str().unwrap())).unwrap(), ..world.manifest() };
    let (writer, outcome) = IndexWriter::open(&world.index_path(), &other, &WriterOptions::default()).unwrap();
    assert_eq!(outcome, logseq_mcp_server::semantic::store::OpenOutcome::Reused, "the index is the graph that is open after the outage");
    assert_eq!(writer.coverage().unwrap().chunks, 7);
}

#[tokio::test]
async fn a_try_that_finds_the_index_locked_is_not_the_end_of_the_wait() {
    let world = World::new().await;
    standard(&world);
    let holder = hold_lease(&world, Duration::from_secs(30));
    let mut setup = world.setup();
    // A lock that is held for the whole of a try's wait is `Busy`, so the wait is 1 ms here and not the 5 s of the server.
    setup.writer = WriterOptions { busy_timeout: Duration::from_millis(1), ..WriterOptions::default() };
    let path = world.index_path().as_path().to_path_buf();
    let noted: Watched = Arc::new(Mutex::new(Vec::new()));
    let (seen, status) = (Arc::clone(&noted), Arc::clone(&world.status));
    let (mut lock, mut holder) = (None::<Connection>, Some(holder));
    world.graph.lock().unwrap().on_each_graph_call = Some(Box::new(move |n| {
        seen.lock().unwrap().push((n, status.snapshot().state, 0, 0));
        match n {
            // Before the first waiting try's open: another connection holds the write lock.
            2 => {
                let other = Connection::open(&path).unwrap();
                other.execute_batch("BEGIN IMMEDIATE").unwrap();
                lock = Some(other);
            }
            // Before the second's: the lock clears and the holder lets go.
            3 => {
                lock.take().unwrap().execute_batch("ROLLBACK").unwrap();
                drop(holder.take());
            }
            _ => {}
        }
    }));
    let report = tokio::time::timeout(BOUND, world.boot_with(&setup)).await.expect("it takes over").expect("a busy try did not end the wait");
    assert_eq!(report.pages_written, 5);
    let states: Vec<State> = noted.lock().unwrap().iter().take(3).map(|(_, state, ..)| *state).collect();
    assert_eq!(states, vec![State::Starting, State::OtherWriter, State::OtherWriter]);
}

#[tokio::test]
async fn a_reconciler_that_waits_for_the_lease_stops_at_once_when_the_process_does() {
    let world = World::new().await;
    standard(&world);
    let holder = hold_lease(&world, Duration::from_secs(30));
    let mut setup = world.setup();
    setup.start.lease_poll = Duration::from_secs(3600);
    let status = Arc::clone(&world.status);
    let embedder = Arc::clone(&world.embedder);
    let task = tokio::spawn(async move { boot::run_with(embedder, &setup, &status).await });
    until_state(&world, State::OtherWriter).await;
    // The server's end (the runtime shutting down drops its tasks) is the task's drop: it is asleep on a timer, which holds nothing.
    task.abort();
    let ended = tokio::time::timeout(BOUND, task).await.expect("an hour-long sleep does not hold the task up");
    assert!(ended.unwrap_err().is_cancelled());
    drop(holder);
}

#[tokio::test]
async fn two_reconcilers_booting_together_index_once() {
    let world = World::new().await;
    standard(&world);
    let (first, second) = tokio::join!(world.boot(), world.boot());
    // Either one held the lease throughout, or the second came after the first had let it go and found nothing to do.
    let reports: Vec<PassReport> = [first, second].into_iter().flatten().collect();
    assert!(!reports.is_empty());
    assert_eq!(world.embedder.texts_asked(), 7, "each chunk was embedded once, in all");
    assert_eq!(reports.iter().map(|r| r.chunks_embedded).sum::<u64>(), 7);
    assert_eq!(world.held().1, 7);
}

#[tokio::test]
async fn the_lease_is_kept_while_the_embedder_is_slow() {
    let world = World::new().await;
    standard(&world);
    *world.embedder.delay.lock().unwrap() = Duration::from_millis(900);
    let mut setup = world.setup();
    setup.writer = WriterOptions { lease_ttl: Duration::from_millis(300), clock: Clock::System, ..WriterOptions::default() };
    setup.settings.heartbeat = Duration::from_millis(50);
    let manifest = world.manifest();
    let path = world.index_path();
    let stealing = async {
        // While the first embedding request is in flight for three lease terms, try to take the lease.
        tokio::time::sleep(Duration::from_millis(600)).await;
        IndexWriter::open(&path, &manifest, &WriterOptions { lease_ttl: Duration::from_millis(300), ..WriterOptions::default() }).err()
    };
    let (outcome, stolen) = tokio::join!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status), stealing);
    assert_eq!(stolen, Some(StoreError::LeaseHeld), "a writer that is only waiting keeps its lease");
    assert!(outcome.is_some());
}

#[tokio::test]
async fn the_lease_is_kept_while_logseq_is_slow_to_answer() {
    // LogSeq on a thread of its own, so its slow answer blocks only that thread and the reconciler's heartbeat runs.
    let world = World::on_its_own_thread().await;
    standard(&world);
    // The second getCurrentGraph (the first batch's check) takes three lease terms to answer.
    world.graph.lock().unwrap().slow_graph_call = Some((2, Duration::from_millis(900)));
    let mut setup = world.setup();
    setup.writer = WriterOptions { lease_ttl: Duration::from_millis(300), clock: Clock::System, ..WriterOptions::default() };
    setup.settings.heartbeat = Duration::from_millis(50);
    let manifest = world.manifest();
    let path = world.index_path();
    let stealing = async {
        tokio::time::sleep(Duration::from_millis(600)).await;
        IndexWriter::open(&path, &manifest, &WriterOptions { lease_ttl: Duration::from_millis(300), ..WriterOptions::default() }).err()
    };
    let (outcome, stolen) = tokio::join!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status), stealing);
    assert_eq!(stolen, Some(StoreError::LeaseHeld), "a writer that is only waiting on LogSeq keeps its lease");
    assert!(outcome.is_some());
}

// ---- a blocks query that times out is halved (#803) ----

/// Eight pages with a file and one chunk each, ids 100 to 107.
fn eight_pages(world: &World) -> Vec<i64> {
    let mut graph = world.graph.lock().unwrap();
    (0..8).map(|n| graph.add_page(&format!("Page {n}"), Some(&format!("2025-01-0{}T00:00:00.000Z", n + 1)), &[paragraph(&format!("word{n}"))])).collect()
}

fn ids(range: std::ops::Range<usize>) -> Vec<i64> {
    range.map(|n| 100 + n as i64).collect()
}

#[tokio::test]
async fn a_batch_that_times_out_is_asked_again_in_halves_until_every_page_is_read() {
    let world = World::stalling().await;
    eight_pages(&world);
    // LogSeq cannot answer a query for more than one page in time (a busy LogSeq, or large pages).
    world.graph.lock().unwrap().stall = Some(Stall { over: 1, pages: Vec::new(), status: None });
    let setup = world.stalling_setup(8, 100);
    let report = boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.expect("the pass finishes");
    assert_eq!((report.pages_listed, report.pages_written, report.pages_failed), (8, 8, 0));
    assert_eq!(world.held().0.len(), 8);
    // The 7 queries for two pages or more each ran out their 3 attempts; the 8 for one page were answered.
    let queries = world.blocks_queries();
    assert_eq!(queries.iter().filter(|q| q.len() > 1).count(), 7 * 3, "{queries:?}");
    assert_eq!(queries.iter().filter(|q| q.len() == 1).count(), 8, "{queries:?}");
}

#[tokio::test]
async fn a_page_that_times_out_alone_is_counted_and_left_and_the_rest_of_its_batch_is_written() {
    let world = World::stalling().await;
    let pages = eight_pages(&world);
    let slow = pages[5];
    world.graph.lock().unwrap().stall = Some(Stall { over: 8, pages: vec![slow], status: None });
    let setup = world.stalling_setup(8, 100);
    let report = boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.expect("one page that cannot be read does not stop the pass");
    assert_eq!((report.pages_listed, report.pages_written, report.pages_failed), (8, 7, 1));
    let (held, _) = world.held();
    assert_eq!(held.len(), 7);
    assert!(!held.contains(&uuid(slow)), "the page that could not be read is not recorded as if it had been");
    // The halving, exactly: the batch (3 attempts), the half without the page, the half with it (3), its first half (3), the page's neighbour,
    // the page alone (3), the other half of the half with it.
    let expected: Vec<Vec<i64>> = [ids(0..8), ids(0..8), ids(0..8), ids(0..4), ids(4..8), ids(4..8), ids(4..8), ids(4..6), ids(4..6), ids(4..6), ids(4..5), ids(5..6), ids(5..6), ids(5..6), ids(6..8)].to_vec();
    assert_eq!(world.blocks_queries(), expected);
    // Counted in the status, and the index is not complete for the graph.
    let status = world.status.snapshot();
    assert_eq!((status.pages_failed, status.pages_indexed, status.pages_total), (1, 7, Some(8)));
    assert!(status.coverage().unwrap() < 1.0, "{status:?}");

    // The next boot, with LogSeq answering, finds the page again and writes it.
    world.graph.lock().unwrap().stall = None;
    let again = world.boot().await.expect("the next pass");
    assert_eq!((again.pages_written, again.pages_failed), (1, 0));
    assert_eq!(world.held().0.len(), 8);
}

#[tokio::test]
async fn the_halving_has_a_budget_and_a_pass_that_spends_it_stops_as_a_timeout_does() {
    let world = World::stalling().await;
    eight_pages(&world);
    world.graph.lock().unwrap().stall = Some(Stall { over: 1, pages: Vec::new(), status: None });
    let mut setup = world.stalling_setup(8, 100);
    setup.settings.split_budget = 2;
    assert!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.is_none(), "LogSeq that keeps timing out stops the pass (BR-0003)");
    // The batch times out (1 handled), its first half times out (2 handled), and that half's first half has no budget left: 3 attempts each.
    let expected: Vec<Vec<i64>> = [ids(0..8), ids(0..8), ids(0..8), ids(0..4), ids(0..4), ids(0..4), ids(0..2), ids(0..2), ids(0..2)].to_vec();
    assert_eq!(world.blocks_queries(), expected);
    assert_eq!(world.status.snapshot().last_pass, Some(PassEnd::Stopped(Unavailable::LogSeq)));
    assert_eq!(world.held().0.len(), 0, "nothing of the pages whose blocks were not all read is written");
}

#[tokio::test]
async fn an_indexed_page_that_is_edited_and_then_times_out_alone_keeps_its_old_entry_and_is_read_again_next_boot() {
    let world = World::stalling().await;
    let pages = eight_pages(&world);
    let slow = pages[5];
    world.boot().await.expect("a first pass");
    let entry = |world: &World| {
        let (writer, _) = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).unwrap();
        let entries = writer.indexed_pages().unwrap();
        let found = entries.iter().find(|entry| entry.page.as_str() == uuid(slow)).expect("the page is indexed");
        (found.signal.as_str().to_owned(), found.content_hash.as_str().to_owned())
    };
    let before = entry(&world);
    let (_, chunks_before) = world.held();
    // The page is edited (its file moves, its text changes), and then LogSeq cannot read it in time.
    {
        let mut graph = world.graph.lock().unwrap();
        let page = graph.page_mut(slow);
        page.file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        page.blocks[0].content = paragraph("edited");
        graph.stall = Some(Stall { over: 8, pages: vec![slow], status: None });
    }
    let report = boot::run_with(Arc::clone(&world.embedder), &world.stalling_setup(8, 100), &world.status).await.expect("the pass finishes");
    assert_eq!((report.pages_written, report.pages_failed, report.pages_unchanged), (0, 1, 7));
    assert_eq!(entry(&world), before, "the old entry and its signal are kept, so the next boot reads the page again");
    assert_eq!(world.held(), ((0..8).map(|n| uuid(100 + n)).collect::<Vec<_>>(), chunks_before));
    assert_eq!(world.status.snapshot().pages_failed, 1);

    world.graph.lock().unwrap().stall = None;
    let again = world.boot().await.expect("the next pass");
    assert_eq!((again.pages_written, again.pages_failed), (1, 0));
    assert_ne!(entry(&world), before, "the edited page is written on the next boot");
}

#[tokio::test]
async fn the_budget_is_the_pass_s_and_not_each_batch_s() {
    let world = World::stalling().await;
    eight_pages(&world);
    world.graph.lock().unwrap().stall = Some(Stall { over: 1, pages: Vec::new(), status: None });
    let mut setup = world.stalling_setup(4, 100);
    setup.settings.split_budget = 3;
    assert!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.is_none());
    // The first batch of 4 spends the 3 (its batch and its two halves); the second batch's own query times out with none left.
    let expected: Vec<Vec<i64>> = [
        vec![ids(0..4); 3],
        vec![ids(0..2); 3],
        vec![ids(0..1), ids(1..2)],
        vec![ids(2..4); 3],
        vec![ids(2..3), ids(3..4)],
        vec![ids(4..8); 3],
    ]
    .concat();
    assert_eq!(world.blocks_queries(), expected);
    assert_eq!(world.held().0.len(), 4, "the first batch is written, the second is not");
    assert_eq!(world.status.snapshot().last_pass, Some(PassEnd::Stopped(Unavailable::LogSeq)));
}

#[tokio::test]
async fn only_a_timeout_is_halved_any_other_failure_of_logseq_stops_the_pass_whole() {
    for (status, attempts) in [(401u16, 1usize), (503, 3)] {
        let world = World::stalling().await;
        eight_pages(&world);
        world.graph.lock().unwrap().stall = Some(Stall { over: 1, pages: Vec::new(), status: Some(status) });
        let setup = world.stalling_setup(8, 100);
        assert!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.is_none(), "HTTP {status}");
        assert_eq!(world.blocks_queries(), vec![ids(0..8); attempts], "HTTP {status}: asked again at most as before, and never in halves");
        assert_eq!(world.status.snapshot().last_pass, Some(PassEnd::Stopped(Unavailable::LogSeq)));
    }
}

#[tokio::test]
async fn the_lease_is_kept_while_a_batch_is_retried_and_halved() {
    let world = World::stalling().await;
    // Four pages, and LogSeq answers none of the queries for two or more: the batch (3 attempts of 150 ms) and its two halves (the same)
    // take about 1.4 s, more than four lease terms.
    {
        let mut graph = world.graph.lock().unwrap();
        for n in 0..4 {
            graph.add_page(&format!("Page {n}"), Some(&format!("2025-01-0{}T00:00:00.000Z", n + 1)), &[paragraph(&format!("word{n}"))]);
        }
        graph.stall = Some(Stall { over: 1, pages: Vec::new(), status: None });
    }
    let mut setup = world.stalling_setup(4, 150);
    setup.writer = WriterOptions { lease_ttl: Duration::from_millis(300), clock: Clock::System, ..WriterOptions::default() };
    setup.settings.heartbeat = Duration::from_millis(50);
    let manifest = world.manifest();
    let path = world.index_path();
    let stealing = async {
        // While the second half is retried, try to take the lease.
        tokio::time::sleep(Duration::from_millis(1000)).await;
        IndexWriter::open(&path, &manifest, &WriterOptions { lease_ttl: Duration::from_millis(300), ..WriterOptions::default() }).err()
    };
    let (outcome, stolen) = tokio::join!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status), stealing);
    assert_eq!(stolen, Some(StoreError::LeaseHeld), "a writer that is only waiting on LogSeq keeps its lease");
    let report = outcome.expect("the pass finishes");
    assert_eq!((report.pages_written, report.pages_failed), (4, 0));
}

// ---- the index file is deleted under the writer ----

#[tokio::test]
async fn a_deleted_index_file_stops_the_writer_and_the_next_pass_builds_it_again() {
    let world = World::new().await;
    standard(&world);
    let path = world.index_path().as_path().to_path_buf();
    // The file goes while the first batch is being embedded.
    *world.embedder.hook.lock().unwrap() = Some((1, Box::new(move || {
        let _ = std::fs::remove_file(&path);
    })));
    let report = world.boot().await.expect("the pass after the rebuild finishes");
    assert_eq!(report.pages_written, 5, "the new index was built from the start");
    let (pages, chunks) = world.held();
    assert_eq!((pages.len(), chunks), (5, 7));
}

// ---- where the index may be ----

#[tokio::test]
async fn the_index_is_kept_out_of_the_graph_directory_and_out_of_the_repository() {
    // The config file, and so the index, would be in the graph directory.
    let world = World::new().await;
    standard(&world);
    let mut setup = world.setup();
    setup.config_path = world.graph_dir.join("config.json");
    assert!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.is_none());
    assert_eq!(world.status.snapshot().state, State::Unavailable(Unavailable::Index));
    assert!(!world.graph_dir.join("semantic-index.sqlite").exists(), "nothing was written in the graph");
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0);

    // The config file in a repository: the repository root the caller passes is refused too.
    let repo = world.root.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("config")).unwrap();
    let mut setup = world.setup();
    setup.config_path = repo.join("config").join("config.json");
    setup.repository_root = Some(repo.clone());
    assert!(boot::run_with(Arc::clone(&world.embedder), &setup, &world.status).await.is_none());
    assert_eq!(world.status.snapshot().state, State::Unavailable(Unavailable::Index));
    assert!(!repo.join("config").join("semantic-index.sqlite").exists());
}

#[test]
fn the_index_path_is_built_with_both_keep_out_roots() {
    let root = std::env::temp_dir().join(format!("logseq-mcp-keepout-{}", std::process::id()));
    let graph = root.join("graph");
    let repo = root.join("repo");
    std::fs::create_dir_all(&graph).unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    let root_real = root.canonicalize().unwrap();
    let (graph, repo, home) = (root_real.join("graph"), root_real.join("repo"), root_real.join("home"));

    // Each root alone is enough to refuse, so a caller that passed only one, or neither, fails one of these two lines.
    assert_eq!(boot::index_path(&graph.join("config.json"), Some(&repo), &graph).err(), Some(StoreError::Path(PathRefusal::InsideKeepOut)));
    assert_eq!(boot::index_path(&repo.join("config.json"), Some(&repo), &graph).err(), Some(StoreError::Path(PathRefusal::InsideKeepOut)));
    // With no repository (the server was not started in one), the graph still keeps it out.
    assert_eq!(boot::index_path(&graph.join("config.json"), None, &graph).err(), Some(StoreError::Path(PathRefusal::InsideKeepOut)));
    // A config file elsewhere is fine, and the index is next to it.
    let path = boot::index_path(&home.join("config.json"), Some(&repo), &graph).unwrap();
    assert_eq!(path.as_path(), home.join("semantic-index.sqlite"));
    let _ = std::fs::remove_dir_all(&root);
}

// ---- the endpoint ----

#[tokio::test]
async fn an_endpoint_off_this_machine_is_refused_before_any_request_and_names_the_field() {
    use logseq_mcp_server::semantic::config::SemanticConfig;
    for endpoint in ["http://example.invalid:11434", "https://127.0.0.1:11434", "http://10.0.0.5:11434"] {
        let world = World::new().await;
        standard(&world);
        let file = serde_json::json!({"apiUrl": "http://127.0.0.1:12345", "authToken": "t", "semantic": {"endpoint": endpoint, "model": "m"}});
        let path = world.root.join("c.json");
        std::fs::write(&path, file.to_string()).unwrap();
        let config = logseq_mcp_server::config::load_config(&path).unwrap().semantic.expect("the section is valid");
        let _: &SemanticConfig = &config;
        let outcome = boot::run(config, world.setup(), Arc::clone(&world.status)).await;
        assert!(outcome.is_none(), "{endpoint}");
        assert_eq!(world.status.snapshot().state, State::Unavailable(Unavailable::EndpointNotLocal), "{endpoint}");
        assert_eq!(world.logseq_calls(), 0, "no request to LogSeq, and none to the endpoint");
        assert!(!world.index_path().as_path().exists());
        assert!(Unavailable::EndpointNotLocal.to_string().contains("`semantic.endpoint`"));
        assert!(!Unavailable::EndpointNotLocal.to_string().contains("example"), "never the value");
    }
}

// ---- the content-hash sweep (#802): a page whose blocks changed under a file time that did not ----

/// `n` pages with a file and two chunks each, with the same file time, and nothing that has no file (so every page is told by its file).
fn file_pages(world: &World, n: usize) -> Vec<i64> {
    let mut graph = world.graph.lock().unwrap();
    (0..n).map(|k| graph.add_page(&format!("Page {k}"), Some("2025-01-01T00:00:00.000Z"), &[paragraph(&format!("topic{k}")), paragraph(&format!("other{k}"))])).collect()
}

/// The pages (by id) that the blocks queries since `from` asked for, with the queries' sizes kept.
fn queries_since(world: &World, from: usize) -> Vec<Vec<i64>> {
    world.blocks_queries().into_iter().skip(from).collect()
}

#[tokio::test]
async fn without_the_sweep_a_page_whose_blocks_changed_under_an_unchanged_file_time_is_never_found() {
    // The gap #802 closes, pinned: the file's time is the only signal for a page with a file.
    let world = World::new().await;
    let pages = file_pages(&world, 7);
    world.boot().await.unwrap();
    world.graph.lock().unwrap().page_mut(pages[3]).blocks[1].content = paragraph("driftedtext");
    for _ in 0..10 {
        assert_eq!(world.boot().await.unwrap().pages_written, 0);
    }
}

#[tokio::test]
async fn a_page_whose_blocks_changed_under_an_unchanged_file_time_is_rewritten_within_a_bounded_number_of_boots() {
    // 7 pages, 2 read per pass: every page is read within ceil(7 / 2) = 4 boots, so a page that drifted is rewritten by then, whichever it is.
    for drifted in 0..7 {
        let world = World::new().await;
        let pages = file_pages(&world, 7);
        let setup = world.swept(2, 2);
        world.boot_with(&setup).await.expect("the first pass indexes");
        world.graph.lock().unwrap().page_mut(pages[drifted]).blocks[1].content = paragraph("driftedtext");
        world.embedder.reset();
        let mut boots = 0;
        let mut found = None;
        while found.is_none() && boots < 4 {
            boots += 1;
            let graph_checks = world.graph.lock().unwrap().graph_calls;
            let report = world.boot_with(&setup).await.expect("a pass");
            if report.pages_written > 0 {
                // The boot's own question, and the one the sweep asked before it marked or wrote anything: the page it found is written under that
                // check, not under a second one.
                assert_eq!(world.graph.lock().unwrap().graph_calls - graph_checks, 2);
                found = Some(report);
            }
        }
        let report = found.unwrap_or_else(|| panic!("page {drifted} was not rewritten within 4 boots"));
        assert_eq!((report.pages_written, report.sweep_read, report.sweep_differed, report.sweep_unread, report.pages_failed), (1, 2, 1, 0, 0));
        assert_eq!((report.chunks_embedded, report.chunks_reused), (1, 1), "only the drifted chunk is embedded; the other is reused");
        let texts = world.embedder.texts.lock().unwrap().clone();
        assert_eq!(texts.len(), 1);
        assert!(texts[0].contains("driftedtext"));
        assert_eq!(world.held().1, 14, "the old chunk is replaced, not kept beside the new one");
        let status = world.status.snapshot();
        assert_eq!((status.sweep_read, status.sweep_differed, status.pages_failed), (2, 1, 0));
        // And it is settled: the next rounds find nothing more to rewrite.
        world.embedder.reset();
        for _ in 0..4 {
            let report = world.boot_with(&setup).await.unwrap();
            assert_eq!((report.pages_written, report.sweep_differed), (0, 0));
        }
        assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0, "nothing is embedded when the hash matches");
    }
}

#[tokio::test]
async fn the_sweep_reads_the_pages_checked_longest_ago_first_and_every_page_in_a_round() {
    let world = World::new().await;
    let pages = file_pages(&world, 6);
    let setup = world.swept(2, 2);
    world.boot_with(&setup).await.unwrap();
    let first_pass_queries = world.blocks_queries().len();
    for _ in 0..3 {
        world.boot_with(&setup).await.unwrap();
    }
    let swept = queries_since(&world, first_pass_queries);
    assert_eq!(swept.len(), 3, "one blocks query per pass, and nothing else reads blocks in a pass with no change");
    assert!(swept.iter().all(|ids| ids.len() == 2), "{swept:?}");
    let mut seen: Vec<i64> = swept.concat();
    seen.sort();
    assert_eq!(seen, pages, "three passes of two pages read each of the six pages once: a page is not read again before the rest have been");
    // The next round starts over with the page checked first.
    world.boot_with(&setup).await.unwrap();
    let again = queries_since(&world, first_pass_queries + 3);
    assert_eq!(again[0], swept[0]);
}

#[tokio::test]
async fn the_sweep_adds_one_blocks_query_and_one_graph_check_to_a_pass_and_embeds_nothing_when_nothing_differs() {
    let world = World::new().await;
    {
        let mut graph = world.graph.lock().unwrap();
        // The documented case: 30 pages with files, and today's journal as LogSeq makes it (no file, one empty block).
        for n in 0..30 {
            graph.add_page(&format!("Page {n}"), Some("2025-01-01T00:00:00.000Z"), &[paragraph(&format!("topic{n}"))]);
        }
        graph.add_page("Journal Today", None, &[String::new()]);
    }
    let setup = world.swept(20, 20);
    world.boot_with(&setup).await.expect("the first pass");
    world.embedder.reset();
    let before = world.logseq_calls();
    let blocks_before = world.blocks_queries().len();
    let report = world.boot_with(&setup).await.expect("the second pass");
    assert_eq!((report.pages_listed, report.pages_unchanged, report.pages_written, report.chunks_embedded), (31, 31, 0, 0));
    assert_eq!((report.sweep_read, report.sweep_differed, report.sweep_unread), (20, 0, 0));
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0, "nothing is embedded when the hash matches");
    // The no-change pass of the case above made 5 calls (getCurrentGraph of the boot, the two listings, the journal's id and blocks) and 4 in the pass. The sweep adds
    // two: its one blocks query for 20 pages, and the graph check made before anything is marked.
    assert_eq!(world.logseq_calls() - before, 5 + 2);
    assert_eq!(report.logseq_calls, 4 + 2);
    let queries = queries_since(&world, blocks_before);
    assert_eq!(queries.len(), 2, "the journal's (it is told by its content) and the sweep's: one more than a pass without the sweep");
    let swept = queries.iter().find(|ids| ids.len() == 20).expect("the sweep's query");
    assert!(swept.iter().all(|id| *id < 130), "only pages that have a file are swept, never the journal that is told by its content");
    // Pinned: the default settings sweep, so a server that has a `semantic` section reads a share of the pages every pass.
    assert_eq!(Settings::default().sweep_pages, 20);
}

#[tokio::test]
async fn the_sweep_marks_what_it_read_so_a_later_pass_reads_other_pages_and_the_index_keeps_what_it_held() {
    let world = World::new().await;
    file_pages(&world, 4);
    let setup = world.swept(2, 2);
    world.boot_with(&setup).await.unwrap();
    let held = |world: &World| {
        let (writer, _) = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).unwrap();
        let mut entries = writer.indexed_pages().unwrap();
        entries.sort_by(|a, b| a.page.as_str().cmp(b.page.as_str()));
        entries
    };
    let before = held(&world);
    world.boot_with(&setup).await.unwrap();
    let after = held(&world);
    let moved: Vec<bool> = before.iter().zip(&after).map(|(b, a)| a.checked_at_ms > b.checked_at_ms).collect();
    assert_eq!(moved.iter().filter(|moved| **moved).count(), 2, "the two pages the sweep read are marked, and no more: {moved:?}");
    for (b, a) in before.iter().zip(&after) {
        assert_eq!((&a.page, &a.signal, &a.content_hash), (&b.page, &b.signal, &b.content_hash), "marking a page changes nothing it holds");
    }
    assert_eq!(world.held().1, 8);
}

#[tokio::test]
async fn a_sweep_batch_that_times_out_is_halved_within_the_pass_budget_and_a_page_too_large_to_read_does_not_fail_the_pass() {
    let world = World::stalling().await;
    let pages = file_pages(&world, 4);
    let mut setup = world.stalling_setup(4, 200);
    setup.settings.sweep_pages = 2;
    world.boot_with(&setup).await.expect("the first pass indexes, nothing stalls yet");
    // The page checked longest ago is one LogSeq can't read in time, alone or with others.
    world.graph.lock().unwrap().stall = Some(Stall { over: usize::MAX, pages: vec![pages[0]], status: None });
    let seen = world.blocks_queries().len();
    let report = world.boot_with(&setup).await.expect("the pass is not failed by a page the sweep could not read");
    assert_eq!((report.sweep_read, report.sweep_unread, report.sweep_differed, report.pages_failed, report.pages_written), (1, 1, 0, 0, 0));
    // The query for two pages times out (the client's 3 attempts), then each half is asked: the page that can't be read times out alone (3 attempts)
    // and the other answers. The halving of #803, nothing of the sweep's own.
    let queries = queries_since(&world, seen);
    assert_eq!(queries.iter().filter(|ids| ids.len() == 2).count(), 3);
    assert_eq!(queries.iter().filter(|ids| *ids == &vec![pages[0]]).count(), 3);
    assert_eq!(queries.iter().filter(|ids| *ids == &vec![pages[1]]).count(), 1);
    let status = world.status.snapshot();
    assert_eq!((status.pages_failed, status.sweep_read, status.last_pass), (0, 1, Some(PassEnd::Finished)));
    // The unreadable page is marked checked like the others, so the next pass reads the pages after it and does not spend the halving on it again.
    let seen = world.blocks_queries().len();
    world.boot_with(&setup).await.unwrap();
    assert_eq!(queries_since(&world, seen), vec![vec![pages[2], pages[3]]]);
}

#[tokio::test]
async fn the_sweep_shares_the_pass_budget_and_a_spent_budget_stops_the_pass_after_its_own_work() {
    let world = World::stalling().await;
    let pages = file_pages(&world, 4);
    let mut setup = world.stalling_setup(4, 200);
    setup.settings.sweep_pages = 4;
    world.boot_with(&setup).await.unwrap();
    {
        let mut graph = world.graph.lock().unwrap();
        // The pass's own page: a changed file time, read without trouble. The sweep's three pages: each times out, alone or with others.
        graph.page_mut(pages[0]).blocks[0].content = paragraph("edited");
        graph.page_mut(pages[0]).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        graph.stall = Some(Stall { over: usize::MAX, pages: pages[1..].to_vec(), status: None });
    }
    setup.settings.split_budget = 2;
    let outcome = world.boot_with(&setup).await;
    assert!(outcome.is_none(), "the sweep spent the budget of the pass, which stops it as a timeout does");
    let status = world.status.snapshot();
    assert_eq!(status.last_pass, Some(PassEnd::Stopped(Unavailable::LogSeq)));
    assert_eq!(status.pages_failed, 0, "no page of the pass's own is counted as failed by the sweep");
    assert!(status.last_reconciled_ms.is_some());
    let texts = world.embedder.texts.lock().unwrap().clone();
    assert!(texts.iter().any(|t| t.contains("edited")), "the pass's own work was done before the sweep ran");
    // Checked: the changed page is in the index with its new signal, so a pass that can read does not write it again.
    world.graph.lock().unwrap().stall = None;
    let report = world.boot_with(&setup).await.unwrap();
    assert_eq!(report.pages_written, 0);
}

#[tokio::test]
async fn any_other_failure_of_logseq_in_the_sweep_stops_the_pass_and_is_not_a_page_that_could_not_be_read() {
    let world = World::stalling().await;
    let pages = file_pages(&world, 4);
    let mut setup = world.stalling_setup(4, 500);
    setup.settings.sweep_pages = 4;
    world.boot_with(&setup).await.unwrap();
    world.graph.lock().unwrap().stall = Some(Stall { over: usize::MAX, pages: pages.clone(), status: Some(401) });
    let outcome = world.boot_with(&setup).await;
    assert!(outcome.is_none());
    let status = world.status.snapshot();
    assert_eq!(status.last_pass, Some(PassEnd::Stopped(Unavailable::LogSeq)));
    assert_eq!((status.sweep_read, status.pages_failed), (0, 0));
    assert_eq!(world.held().0.len(), 4, "nothing was removed or rewritten on the strength of a failed read");
}

#[tokio::test]
async fn a_graph_switched_before_the_sweep_marks_or_writes_stops_it_with_nothing_changed() {
    let world = World::new().await;
    let pages = file_pages(&world, 4);
    let setup = world.swept(4, 4);
    world.boot_with(&setup).await.unwrap();
    let calls = world.graph.lock().unwrap().graph_calls;
    // The next boot asks once for the graph itself, and the sweep asks again before it marks anything: that one is another graph's.
    {
        let mut graph = world.graph.lock().unwrap();
        graph.other_graph_after = Some(calls + 1);
        // A change the sweep would find if it were let to write.
        graph.page_mut(pages[1]).blocks[0].content = paragraph("otherthing");
    }
    let (writer, _) = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).unwrap();
    let before = writer.indexed_pages().unwrap();
    drop(writer);
    world.embedder.reset();
    let outcome = world.boot_with(&setup).await;
    assert!(outcome.is_none());
    assert_eq!(world.status.snapshot().last_pass, Some(PassEnd::Stopped(Unavailable::OtherGraph)));
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0);
    let (writer, _) = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).unwrap();
    assert_eq!(writer.indexed_pages().unwrap(), before, "no page was marked or rewritten");
}

#[tokio::test]
async fn a_page_the_sweep_finds_drifted_while_the_embedder_is_down_is_counted_failed_and_read_first_again() {
    let world = World::new().await;
    let pages = file_pages(&world, 4);
    let setup = world.swept(2, 2);
    world.boot_with(&setup).await.unwrap();
    world.graph.lock().unwrap().page_mut(pages[0]).blocks[0].content = paragraph("driftedtext");
    world.embedder.failing(|_, _| Some(EmbedError::Transient("down".to_owned())));
    // The sweep reads the two pages checked longest ago, and the drifted page is one of the first two.
    let report = world.boot_with(&setup).await.expect("one failed batch is under the limit in a row, so the pass goes on to its end");
    assert_eq!((report.sweep_read, report.sweep_differed, report.pages_failed, report.pages_written), (2, 1, 1, 0));
    assert_eq!(world.status.snapshot().pages_failed, 1);
    world.embedder.healthy();
    // It was not marked checked, so it is still among the first read: written now, and the other page of the batch was marked.
    let report = world.boot_with(&setup).await.unwrap();
    assert_eq!((report.pages_written, report.sweep_differed, report.pages_failed), (1, 1, 0));
}

#[tokio::test]
async fn the_sweep_waits_the_batch_pause_after_the_batches_of_the_pass() {
    let world = World::new().await;
    let pages = file_pages(&world, 4);
    let mut setup = world.swept(2, 2);
    setup.settings.batch_pause = Duration::from_millis(150);
    // A first index: two batches (one pause between them), then the sweep finds nothing to read (every page was just written, so none is a candidate).
    world.boot_with(&setup).await.unwrap();
    // One edited page is one batch, and the sweep follows it: its pause is the one the batches' do not make.
    world.graph.lock().unwrap().page_mut(pages[0]).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
    let started = std::time::Instant::now();
    let report = world.boot_with(&setup).await.unwrap();
    assert_eq!((report.pages_written, report.sweep_read), (1, 2));
    assert!(started.elapsed() >= Duration::from_millis(150), "the sweep's query came after a pause, not on the heels of the batch");
}

#[tokio::test]
async fn a_page_indexed_with_blocks_that_comes_back_with_none_under_the_same_file_time_is_kept_and_not_rewritten_empty() {
    let world = World::new().await;
    let pages = file_pages(&world, 4);
    let setup = world.swept(4, 4);
    world.boot_with(&setup).await.unwrap();
    assert_eq!(world.held().1, 8);
    // LogSeq answers no blocks for one page whose file is as it was (it is being parsed, or the answer is bad).
    let blocks = std::mem::take(&mut world.graph.lock().unwrap().page_mut(pages[1]).blocks);
    world.embedder.reset();
    let before = held_entries(&world);
    let report = world.boot_with(&setup).await.unwrap();
    assert_eq!((report.pages_written, report.sweep_read, report.sweep_differed, report.sweep_unread, report.pages_failed), (0, 3, 0, 1, 0));
    assert_eq!(world.held().1, 8, "its chunks are still in the index");
    assert_eq!(world.embedder.calls.load(Ordering::SeqCst), 0);
    let status = world.status.snapshot();
    assert_eq!((status.sweep_read, status.sweep_differed, status.sweep_unread, status.last_pass), (3, 0, 1, Some(PassEnd::Finished)));
    // The page that answered with no blocks is marked checked, as the pages that matched are (#812 review): it goes to the back of the sweep's order, and
    // nothing else of it changed.
    let after = held_entries(&world);
    let key = |entries: &[logseq_mcp_server::semantic::store::PageEntry], page: i64| entries.iter().find(|entry| entry.page.as_str() == uuid(page)).cloned().unwrap();
    let (was, is) = (key(&before, pages[1]), key(&after, pages[1]));
    assert!(is.checked_at_ms > was.checked_at_ms, "{} then {}", was.checked_at_ms, is.checked_at_ms);
    assert_eq!((is.signal, is.content_hash), (was.signal, was.content_hash), "marking it checked changed nothing it holds");
    // The sweep's counts in the status are of the pass that ran: a pass that stops before its sweep starts them from 0 (#812 review).
    world.graph.lock().unwrap().no_answer = true;
    assert!(world.boot_with(&setup).await.is_none());
    let status = world.status.snapshot();
    assert_eq!((status.sweep_read, status.sweep_differed, status.sweep_unread), (0, 0, 0), "the last pass's sweep counts are not shown for this one");
    world.graph.lock().unwrap().no_answer = false;
    // The blocks come back: nothing differs from what the index recorded, so nothing is embedded.
    world.graph.lock().unwrap().page_mut(pages[1]).blocks = blocks;
    let report = world.boot_with(&setup).await.unwrap();
    assert_eq!((report.pages_written, report.sweep_read, report.sweep_unread, report.chunks_embedded), (0, 4, 0, 0));
}

#[tokio::test]
async fn the_embedder_failing_in_the_sweep_counts_with_the_batches_of_the_pass_before_it() {
    let world = World::new().await;
    let pages = file_pages(&world, 4);
    let mut setup = world.swept(2, 2);
    setup.settings.max_consecutive_failures = 2;
    world.boot_with(&setup).await.unwrap();
    {
        let mut graph = world.graph.lock().unwrap();
        // The pass's own batch: a page whose file changed. The sweep's: a drifted page among the two checked longest ago.
        graph.page_mut(pages[3]).blocks[0].content = paragraph("edited");
        graph.page_mut(pages[3]).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        graph.page_mut(pages[0]).blocks[0].content = paragraph("driftedtext");
    }
    world.embedder.failing(|_, _| Some(EmbedError::Transient("down".to_owned())));
    // One failed batch is under the limit of 2 in a row, and the sweep's is the second: the pass stops, as three in a row stop it anywhere.
    let outcome = world.boot_with(&setup).await;
    assert!(outcome.is_none());
    assert_eq!(world.status.snapshot().last_pass, Some(PassEnd::Stopped(Unavailable::Embedder)));
}

#[tokio::test]
async fn the_share_is_never_more_than_a_batch_and_never_more_than_the_pages_one_call_may_mark() {
    // A share above the batch size: still one batch.
    let world = World::new().await;
    file_pages(&world, 6);
    let setup = world.swept(2, 5);
    world.boot_with(&setup).await.unwrap();
    let seen = world.blocks_queries().len();
    let report = world.boot_with(&setup).await.unwrap();
    assert_eq!(report.sweep_read, 2);
    assert_eq!(queries_since(&world, seen).iter().map(Vec::len).collect::<Vec<_>>(), vec![2]);

    // A batch above what one call may mark (1,000): the share stops there, and the pass is not failed by a call over the bound.
    let world = World::new().await;
    {
        let mut graph = world.graph.lock().unwrap();
        for n in 0..1_001 {
            graph.add_page(&format!("Page {n}"), Some("2025-01-01T00:00:00.000Z"), &[format!("a short block {n}")]);
        }
    }
    let setup = world.swept(2_000, 2_000);
    world.boot_with(&setup).await.unwrap();
    let report = world.boot_with(&setup).await.expect("the sweep stays within the bound");
    assert_eq!((report.sweep_read, report.pages_failed), (1_000, 0));
}

#[tokio::test]
async fn a_kept_old_entry_is_removed_when_its_page_is_later_deleted_from_the_graph() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    let new_a = edit_under_a_new_uuid(&world, a);
    world.embedder.failing(|texts, _| texts.iter().any(|t| t.contains("bravoedited")).then(|| EmbedError::Transient("down".to_owned())));
    world.boot().await.expect("the pass goes on to its end");
    assert!(world.held().0.contains(&uuid(a)), "the old entry is kept after the failed write");
    // The page is deleted from the graph before the next boot: neither its old entry nor a replacement may linger.
    world.graph.lock().unwrap().pages.retain(|page| page.id != a);
    world.embedder.healthy();
    let report = world.boot().await.unwrap();
    assert_eq!((report.pages_removed, report.pages_written, report.pages_failed), (1, 0, 0));
    let held = world.held().0;
    assert!(!held.contains(&uuid(a)) && !held.contains(&new_a) && held.len() == 4, "the page has no entry left, under either uuid");
}

#[tokio::test]
async fn a_move_the_store_declined_whose_write_does_not_land_keeps_the_old_entry() {
    let world = World::stalling().await;
    let (a, ..) = standard(&world);
    world.boot_with(&world.stalling_setup(8, 100)).await.unwrap();
    let chunks_before = world.held().1;
    // Nothing in the page changed but its uuid, so its signal is the recorded one and the reconciler tries to move its entry.
    let new_a = world.graph.lock().unwrap().move_uuid(a);
    // The new uuid is already held when the store is asked to move to it (another writer got there first): the store declines, which is not an error.
    let asked = world.graph.lock().unwrap().graph_calls;
    let path = world.index_path();
    let (old, new) = (uuid(a), new_a.clone());
    world.graph.lock().unwrap().on_graph_call = Some((
        asked + 2,
        Box::new(move || {
            let connection = Connection::open(path.as_path()).unwrap();
            connection
                .execute("INSERT INTO page (page_uuid, page_name, signal, content_hash, chunk_count, indexed_at_ms) SELECT ?1, page_name, signal, content_hash, 0, indexed_at_ms FROM page WHERE page_uuid = ?2", [&new, &old])
                .unwrap();
        }),
    ));
    // The page is then to be written, and LogSeq cannot read its blocks.
    world.graph.lock().unwrap().stall = Some(Stall { over: 8, pages: vec![a], status: None });
    let report = world.boot_with(&world.stalling_setup(8, 100)).await.expect("the pass finishes");
    assert_eq!((report.pages_rekeyed, report.pages_written, report.pages_failed, report.pages_removed), (0, 0, 1, 0), "declined, then not written, and nothing removed");
    let held = world.held();
    assert!(held.0.contains(&uuid(a)), "the old entry is kept, as it is for a page whose signal differs");
    assert_eq!(held.1, chunks_before, "its chunks are all still held");
}

// ---- the writer keeps the index fresh while the server runs (#828) ----

/// The setup with a pause of `every_ms` between a pass and the next (zero is no pause: the next pass follows at once).
fn refreshing_every(world: &World, every_ms: u64) -> Setup {
    let mut setup = world.setup();
    setup.start.refresh = Duration::from_millis(every_ms);
    setup
}

/// The server's task: the boot, then a pass every interval, for as long as the test lets it live.
fn keep(world: &World, setup: Setup) -> tokio::task::JoinHandle<()> {
    keep_with_status(world, setup, Arc::clone(&world.status))
}

fn keep_with_status(world: &World, setup: Setup, status: Arc<StatusCell>) -> tokio::task::JoinHandle<()> {
    let embedder = Arc::clone(&world.embedder);
    tokio::spawn(async move { boot::keep_with(embedder, &setup, &status).await })
}

/// End the server's task the way the process's end does (the runtime drops it), and wait for it to be gone: the lease it held is let go.
async fn stop(task: tokio::task::JoinHandle<()>) {
    task.abort();
    let ended = tokio::time::timeout(BOUND, task).await.expect("a task that is asleep or between calls ends at once");
    assert!(ended.is_err_and(|error| error.is_cancelled()));
}

/// Wait until `condition` holds, or fail after [`BOUND`] with `what`. It polls, so no test depends on how long anything takes.
async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(BOUND, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never happened: {what}"));
}

/// The status of a pass that finished and is not followed by one that runs yet.
fn rested(world: &World) -> bool {
    let status = world.status.snapshot();
    status.state == State::Idle && status.last_pass == Some(PassEnd::Finished)
}

#[test]
fn the_interval_is_fifteen_minutes_and_a_test_without_waits_has_none() {
    assert_eq!(Start::default().refresh, Duration::from_secs(15 * 60));
    assert_eq!(Start::default().without_waits().refresh, Duration::ZERO);
}

#[tokio::test]
async fn an_edit_made_after_the_first_pass_is_indexed_by_a_later_one_with_only_the_changed_page_read_and_embedded() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    // No pause between passes: they run one after the other, so the test waits for state and never for a time.
    let task = keep(&world, world.setup());
    until("the first pass", || rested(&world) && world.embedder.texts_asked() == 7).await;
    let seen = world.blocks_queries().len();
    {
        let mut graph = world.graph.lock().unwrap();
        let page = graph.page_mut(a);
        page.blocks[1].content = paragraph("bravoedited");
        page.file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
    }
    until("the edited chunk is embedded", || world.embedder.texts_asked() == 8).await;
    // Passes keep coming and find nothing: wait for a few more, then look.
    let calls = world.logseq_calls();
    until("later passes", || world.logseq_calls() >= calls + 20).await;
    stop(task).await;
    let texts = world.embedder.texts.lock().unwrap().clone();
    assert_eq!(texts.len(), 8, "the edit's chunk was embedded once and no pass after it embedded anything");
    assert!(texts[7].contains("bravoedited"));
    let read: Vec<i64> = queries_since(&world, seen).into_iter().flatten().collect();
    assert_eq!(read.iter().filter(|id| **id == a).count(), 1, "the edited page's blocks were read once: {read:?}");
    assert!(!read.iter().any(|id| *id == a + 1 || *id == a + 2), "the pages the file's time says nothing new about were not read: {read:?}");
    let (pages, chunks) = world.held();
    assert_eq!((pages.len(), chunks), (5, 7), "the old chunk is gone and nothing is duplicated");
}

#[tokio::test]
async fn a_pass_with_nothing_to_do_repeats_with_the_calls_of_a_boot_with_nothing_to_do_and_embeds_nothing() {
    // The calls of a boot's first pass, and of one that follows it and finds nothing: what the loop's passes must repeat. The sweep is on, as the server has it.
    let reference = World::new().await;
    standard(&reference);
    let swept = reference.swept(20, 20);
    reference.boot_with(&swept).await.unwrap();
    let first = reference.logseq.seen.lock().unwrap().len();
    reference.boot_with(&swept).await.unwrap();
    let all: Vec<Value> = reference.logseq.seen.lock().unwrap().clone();
    let (first_pass, one_pass) = (all[..first].to_vec(), all[first..].to_vec());
    assert_eq!(one_pass.len(), 7, "the graph, the two listings, the journal's two calls, the sweep's two");

    let world = World::new().await;
    standard(&world);
    let mut setup = world.swept(20, 20);
    setup.start.refresh = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world)).await;
    let finished_at = world.status.snapshot().last_reconciled_ms.expect("the first pass recorded when it finished");
    until("three passes after the first", || world.logseq_calls() >= first + 3 * one_pass.len() && rested(&world)).await;
    // `ageSeconds` counts from the last pass that finished: a pass with nothing to do moves it on.
    assert!(world.status.snapshot().last_reconciled_ms.unwrap() > finished_at, "each completed pass records its end");
    stop(task).await;
    let seen: Vec<Value> = world.logseq.seen.lock().unwrap().clone();
    assert_eq!(&seen[..first], &first_pass[..], "the first pass is the boot's");
    let repeats = &seen[first..];
    for pass in repeats.chunks(one_pass.len()) {
        assert_eq!(pass, &one_pass[..pass.len()], "a pass that stopped midway because the task did is a prefix of the whole");
    }
    assert!(repeats.len() >= 3 * one_pass.len());
    assert_eq!(world.embedder.texts_asked(), 7, "only the first pass embedded anything");
}

#[tokio::test]
async fn the_sweep_runs_on_every_pass_so_a_change_the_file_time_does_not_show_is_found_within_a_round_and_without_a_restart() {
    let world = World::new().await;
    let pages = file_pages(&world, 4);
    // Two pages of the four a pass, and the page whose blocks change under an unchanged time is the last one: found by the second pass of the round.
    let mut setup = world.swept(4, 2);
    setup.start.refresh = Duration::from_millis(10);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world) && world.embedder.texts_asked() == 8).await;
    world.graph.lock().unwrap().page_mut(pages[3]).blocks[0].content = paragraph("sweptedit");
    until("the sweep finds the edit", || world.embedder.texts_asked() == 9).await;
    // And it is found once: later passes read the pages they are due and find nothing.
    let calls = world.logseq_calls();
    until("more passes", || world.logseq_calls() >= calls + 20).await;
    stop(task).await;
    assert_eq!(world.embedder.texts_asked(), 9);
    assert!(world.embedder.texts.lock().unwrap()[8].contains("sweptedit"));
}

/// A pass that stops leaves the index as it was and shows it, the loop goes on, and the next interval's pass finishes once what stopped it is over.
/// `break_it` makes the stop and `mend_it` ends it; `reason` is what the status shows meanwhile.
async fn a_stopped_pass_is_shown_and_the_next_one_runs(world: World, reason: Unavailable, break_it: impl FnOnce(&World), mend_it: impl FnOnce(&World)) -> World {
    let task = keep(&world, refreshing_every(&world, 20));
    until("the first pass", || rested(&world)).await;
    let before = world.status.snapshot();
    break_it(&world);
    until("the stop is shown", || world.status.snapshot().last_pass == Some(PassEnd::Stopped(reason))).await;
    // It is asked again and keeps stopping, and the task is alive: a stopped pass does not end the loop.
    let calls = world.logseq_calls();
    until("another try", || world.logseq_calls() >= calls + 3).await;
    assert!(!task.is_finished());
    let during = world.status.snapshot();
    assert_eq!((during.pages_indexed, during.chunks), (before.pages_indexed, before.chunks), "the index is as it was");
    assert_eq!(world.embedder.texts_asked(), 7);
    mend_it(&world);
    until("a pass finishes again", || rested(&world)).await;
    assert!(!task.is_finished());
    stop(task).await;
    world
}

#[tokio::test]
async fn a_pass_that_stops_because_logseq_is_down_is_shown_and_the_next_interval_tries_again() {
    let world = World::stalling().await;
    standard(&world);
    let world = a_stopped_pass_is_shown_and_the_next_one_runs(
        world,
        Unavailable::LogSeq,
        |world| {
            let mut graph = world.graph.lock().unwrap();
            graph.graph_outage = Some(GraphOutage { calls: graph.graph_calls + 1..=1_000_000, null: false });
        },
        |world| world.graph.lock().unwrap().graph_outage = None,
    )
    .await;
    assert_eq!(world.held().1, 7);
}

#[tokio::test]
async fn a_pass_that_finds_an_empty_listing_while_the_index_holds_pages_leaves_the_index_alone_and_the_next_interval_tries_again() {
    let world = World::new().await;
    standard(&world);
    let saved = Arc::new(Mutex::new(Vec::new()));
    let (hide, restore) = (Arc::clone(&saved), Arc::clone(&saved));
    let world = a_stopped_pass_is_shown_and_the_next_one_runs(
        world,
        Unavailable::LogSeq,
        move |world| *hide.lock().unwrap() = std::mem::take(&mut world.graph.lock().unwrap().pages),
        move |world| world.graph.lock().unwrap().pages = std::mem::take(&mut restore.lock().unwrap()),
    )
    .await;
    let (pages, chunks) = world.held();
    assert_eq!((pages.len(), chunks), (5, 7), "BR-0003: an empty listing is not an empty graph");
}

#[tokio::test]
async fn a_pass_that_finds_another_graph_open_stops_before_it_lists_it_and_the_next_interval_tries_again() {
    let world = World::new().await;
    standard(&world);
    let task = keep(&world, refreshing_every(&world, 20));
    until("the first pass", || rested(&world)).await;
    {
        let mut graph = world.graph.lock().unwrap();
        graph.other_graph_after = Some(graph.graph_calls);
    }
    until("the stop is shown", || world.status.snapshot().last_pass == Some(PassEnd::Stopped(Unavailable::OtherGraph))).await;
    // From here on every pass is one question about the open graph: the other graph's pages are not listed, let alone read.
    let from = world.logseq_calls();
    until("more passes", || world.logseq_calls() >= from + 4).await;
    let asked: Vec<String> = methods(&world.logseq)[from..].to_vec();
    assert!(asked.iter().all(|method| method == "logseq.App.getCurrentGraph"), "{asked:?}");
    assert!(!task.is_finished());
    assert_eq!((world.status.snapshot().pages_indexed, world.status.snapshot().chunks), (5, 7));
    // The user switches back: the next pass finishes.
    world.graph.lock().unwrap().other_graph_after = None;
    until("a pass finishes again", || rested(&world)).await;
    stop(task).await;
    assert_eq!(world.held().1, 7);
}

#[tokio::test]
async fn a_pass_that_stops_because_the_embedder_is_down_is_shown_and_the_next_interval_finishes_the_edit() {
    let world = World::new().await;
    let pages = file_pages(&world, 3);
    let mut setup = world.setup();
    // One page a batch: three batches in a row that the embedder fails stop the pass.
    setup.settings.page_batch = 1;
    setup.start.refresh = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world) && world.embedder.texts_asked() == 6).await;
    world.embedder.failing(|texts, _| texts.iter().any(|text| text.contains("outage")).then(|| EmbedError::Transient("down".to_owned())));
    {
        let mut graph = world.graph.lock().unwrap();
        for (n, id) in pages.iter().enumerate() {
            let page = graph.page_mut(*id);
            page.blocks[0].content = paragraph(&format!("outage{n}"));
            page.file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        }
    }
    until("the stop is shown", || world.status.snapshot().last_pass == Some(PassEnd::Stopped(Unavailable::Embedder))).await;
    assert!(!task.is_finished());
    assert_eq!(world.embedder.texts_asked(), 6, "nothing of the edit is in");
    world.embedder.healthy();
    until("the edit is finished by the next pass", || rested(&world) && world.embedder.texts_asked() == 9).await;
    stop(task).await;
    assert_eq!(world.held().1, 6, "each edited chunk replaced its old one");
}

// ---- the model is replaced under its name while the server runs (#831) ----

#[tokio::test]
async fn a_periodic_pass_asks_for_the_digest_once_and_the_boot_pass_not_at_all() {
    let world = World::new().await;
    standard(&world);
    let embedder = Arc::clone(&world.embedder);
    let status = Arc::new(StatusCell::new());
    let writer = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).unwrap().0;
    let setup = world.setup();
    let reconciler = Reconciler::new(writer, Arc::clone(&embedder), Arc::clone(&setup.client), setup.settings, status);
    reconciler.pass().await.expect("the first pass");
    assert_eq!(embedder.digest_checks(), 0, "the connect has just read it");
    for checks in 1..=3 {
        let calls = world.logseq_calls();
        let report = reconciler.refresh().await.expect("a refresh with the same model");
        assert_eq!(embedder.digest_checks(), checks, "one a pass");
        assert_eq!((world.logseq_calls() - calls, report.logseq_calls, report.embed_requests), (5, 5, 0), "the check is no LogSeq call and embeds nothing");
    }
}

// ---- the index is built again for the new model, with no restart (#893) ----

const PULLED: &str = "sha256-pulled-again";
/// The vector length of the model that replaces the one of [`DIMENSION`] in these tests.
const NEW_DIMENSION: usize = 16;

fn pull_a_new_model(world: &World) {
    world.embedder.inner.change_model(PULLED, NonZeroUsize::new(NEW_DIMENSION).unwrap());
}

/// The manifest of an index built with the model that replaced the first.
fn new_manifest(world: &World) -> Manifest {
    let mut manifest = world.manifest();
    manifest.embedder.digest = PULLED.to_owned();
    manifest.embedder.dimension = NonZeroUsize::new(NEW_DIMENSION).unwrap();
    manifest
}

/// The pages and chunks the index holds, read with no lease and no write, or why it is not an index of `manifest`.
fn read_as(world: &World, manifest: &Manifest) -> Result<(u64, u64), StoreError> {
    let coverage = IndexReader::open(&world.index_path(), manifest, Duration::from_secs(5))?.coverage()?;
    Ok((coverage.pages, coverage.chunks))
}

fn entries_as(world: &World, manifest: &Manifest) -> Vec<PageEntry> {
    let mut entries = IndexReader::open(&world.index_path(), manifest, Duration::from_secs(5)).unwrap().indexed_pages().unwrap();
    entries.sort_by(|a, b| a.page.as_str().cmp(b.page.as_str()));
    entries
}

/// A search over the status of this world's server, as `find_blocks` makes it.
fn search(world: &World) -> SemanticSearch {
    SemanticSearch::with_embedder(Arc::clone(&world.status), FakeEmbedder::new(NonZeroUsize::new(DIMENSION).unwrap()))
}

/// A search that would have to reach an endpoint to embed, and finds nothing listening: it says "not reachable" if it tries.
fn search_with_no_endpoint(world: &World) -> SemanticSearch {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    SemanticSearch::new(semantic_config(&endpoint, None), Arc::clone(&world.status))
}

fn semantic_config(endpoint: &str, dimension: Option<usize>) -> SemanticConfig {
    SemanticConfig {
        endpoint: endpoint.to_owned(),
        model: "made-up-model".to_owned(),
        dimension,
        query_prefix: String::new(),
        document_prefix: String::new(),
        batch_size: 32,
        request_timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_millis(500),
    }
}

/// The fallback of a search while the index is being rebuilt: no request to the embedder, and a warning that says to try again.
async fn says_it_is_being_rebuilt(world: &World) {
    let fallback = search_with_no_endpoint(world).prepare("alpha").await.err().expect("no ranking while the model and the index differ");
    let message = fallback.warning().message;
    assert!(message.starts_with("The embedding model changed, so the semantic index is being rebuilt. `query` was searched literally"), "{message}");
    assert!(message.ends_with("Try `query` again later. If this stays, the server's stderr says why the new model can't be connected."), "{message}");
}

#[tokio::test]
async fn a_model_replaced_under_its_name_is_indexed_again_by_the_running_server_with_the_new_dimension() {
    let world = World::new().await;
    standard(&world);
    let task = keep(&world, refreshing_every(&world, 20));
    until("the first pass", || rested(&world) && world.embedder.texts_asked() == 7).await;
    assert_eq!(world.status.model(), None, "a search connects by itself until a model is replaced");
    pull_a_new_model(&world);
    until("every chunk is embedded again", || rested(&world) && world.embedder.texts_asked() == 14).await;
    assert!(!world.status.snapshot().model_changed);
    assert_eq!(world.status.model().map(|model| (model.digest, model.dimension.get())), Some((PULLED.to_owned(), NEW_DIMENSION)), "handed to the searches");
    // Later passes find the digest the index now has and do nothing: one connect for one change.
    let checks = world.embedder.digest_checks();
    until("later passes", || world.embedder.digest_checks() >= checks + 3).await;
    stop(task).await;
    assert_eq!((world.embedder.reconnects(), world.embedder.texts_asked()), (1, 14));
    assert_eq!(read_as(&world, &new_manifest(&world)), Ok((5, 7)));
    assert!(matches!(read_as(&world, &world.manifest()), Err(StoreError::Mismatch(_))), "nothing of the old model is left");
    // And a search ranks the new index, embedding with the new model.
    let ready = search(&world).prepare("alpha").await.expect("ready");
    assert!(!ready.is_partial(), "{:?}", ready.status);
    assert!(!ready.rank(None).await.expect("a ranking").hits.is_empty());
}

#[tokio::test]
async fn once_the_rebuild_has_started_a_search_ranks_what_the_new_index_holds_and_says_it_is_partial() {
    let world = World::new().await;
    standard(&world);
    let mut setup = refreshing_every(&world, 3_600_000);
    setup.settings.heartbeat = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world)).await;
    // The rebuild cannot embed one page, so it ends with the index holding less than the graph.
    world.embedder.failing(|texts, _| texts.iter().any(|text| text.contains("charlie")).then(|| EmbedError::Transient("down".to_owned())));
    pull_a_new_model(&world);
    std::fs::remove_file(world.index_path().as_path()).unwrap();
    until("the rebuild's pass is over", || rested(&world) && world.status.snapshot().pages_failed > 0).await;
    let ready = search(&world).prepare("alpha").await.expect("a partial index is ranked");
    assert!(ready.is_partial(), "{:?}", ready.status);
    assert!(partial_warning(&ready).message.starts_with("The semantic index is partial"), "{}", partial_warning(&ready).message);
    assert!(!ready.rank(None).await.expect("a ranking").hits.is_empty());
    stop(task).await;
}

#[tokio::test]
async fn while_the_new_model_cannot_be_connected_the_old_index_is_left_alone_a_search_asks_nothing_and_it_is_tried_again() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.expect("the index is built");
    let entries = entries_as(&world, &world.manifest());
    let task = keep(&world, refreshing_every(&world, 20));
    until("the first pass of the server that keeps it", || rested(&world)).await;
    *world.embedder.reconnect_down.lock().unwrap() = Some(EmbedError::Transient("down".to_owned()));
    pull_a_new_model(&world);
    until("it is tried again at later intervals", || world.embedder.reconnects() >= 3).await;
    // Now an edit a pass would index, and a removal it would act on.
    {
        let mut graph = world.graph.lock().unwrap();
        let page = graph.page_mut(a);
        page.blocks[0].content = paragraph("afterthepull");
        page.file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
        graph.pages.retain(|page| page.title != "Bob Notes");
    }
    let tries = world.embedder.reconnects();
    until("more tries", || world.embedder.reconnects() >= tries + 3).await;
    assert!(!task.is_finished());
    assert!(world.status.snapshot().model_changed);
    says_it_is_being_rebuilt(&world).await;
    assert_eq!(world.embedder.texts_asked(), 7, "nothing is embedded");
    assert_eq!(entries_as(&world, &world.manifest()), entries, "nothing is written");
    // The endpoint answers: the next try builds the index of the graph as it is now.
    *world.embedder.reconnect_down.lock().unwrap() = None;
    until("the index is built again", || rested(&world) && !world.status.snapshot().model_changed).await;
    stop(task).await;
    assert_eq!(read_as(&world, &new_manifest(&world)), Ok((4, 5)));
}

#[tokio::test]
async fn a_model_put_back_before_the_new_one_could_be_connected_keeps_the_index() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    let task = keep(&world, refreshing_every(&world, 20));
    until("the first pass", || rested(&world)).await;
    *world.embedder.reconnect_down.lock().unwrap() = Some(EmbedError::Transient("down".to_owned()));
    world.embedder.inner.change_digest(PULLED);
    until("the change is found", || world.embedder.reconnects() >= 2).await;
    {
        let mut graph = world.graph.lock().unwrap();
        let page = graph.page_mut(a);
        page.blocks[0].content = paragraph("whileaway");
        page.file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
    }
    world.embedder.inner.change_digest(&world.embedder.identity().digest);
    until("the edit is indexed", || rested(&world) && world.embedder.texts_asked() == 8).await;
    assert!(!world.status.snapshot().model_changed);
    assert_eq!(world.status.model(), Some(world.embedder.identity()), "a search that connected while the other model was there drops it");
    stop(task).await;
    assert_eq!(world.held().1, 7, "the index was kept: only the edited chunk was embedded");
    assert!(world.embedder.texts.lock().unwrap()[7].contains("whileaway"));
}

// ---- every other open of a writer checks first (#893) ----

/// The index is built, another process takes the lease, and the server waits for it.
async fn waiting_behind_another_server(world: &World) -> (IndexWriter, tokio::task::JoinHandle<()>) {
    world.boot().await.expect("the index is built");
    world.embedder.reset();
    let keeper = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).unwrap().0;
    let mut setup = refreshing_every(world, 3_600_000);
    setup.start.lease_poll = Duration::from_millis(10);
    let task = keep(world, setup);
    until("it waits", || world.status.snapshot().state == State::OtherWriter).await;
    (keeper, task)
}

/// Another server that started after the new model was pulled takes the index over (by a clock a day on) and builds it with that model.
async fn another_server_builds_it_again(world: &World) -> IndexWriter {
    let far = Clock::Fixed(Clock::System.now_ms() + 3_600_000 * 24);
    let writer = IndexWriter::open(&world.index_path(), &new_manifest(world), &WriterOptions { clock: far, ..WriterOptions::default() }).expect("the lease had run out by that clock").0;
    let embedder = FakeEmbedder::new(NonZeroUsize::new(DIMENSION).unwrap()).with_identity(new_manifest(world).embedder);
    let setup = world.setup();
    Reconciler::new(writer.clone(), Arc::new(embedder), Arc::clone(&setup.client), setup.settings, Arc::new(StatusCell::new())).pass().await.expect("its pass");
    writer
}

#[tokio::test]
async fn a_server_that_waits_asks_the_endpoint_nothing_until_the_index_is_built_for_another_model_and_then_connects_it_once() {
    let world = World::new().await;
    standard(&world);
    let (keeper, task) = waiting_behind_another_server(&world).await;
    // The model is replaced, and the server that keeps the index has not found it yet.
    pull_a_new_model(&world);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!((world.embedder.digest_checks(), world.embedder.reconnects()), (0, 0), "a server that waits asks the endpoint nothing");
    let builder = another_server_builds_it_again(&world).await;
    until("it connects the new model", || world.status.model().is_some() && !world.status.snapshot().model_changed).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!((world.embedder.digest_checks(), world.embedder.reconnects()), (1, 1), "once, however often it looks");
    assert_eq!(world.embedder.texts_asked(), 0, "it runs no pass of its own");
    let ready = search(&world).prepare("alpha").await.expect("it ranks against the other server's index with no restart");
    assert!(!ready.rank(None).await.expect("a ranking").hits.is_empty());
    stop(task).await;
    drop((keeper, builder));
}

#[tokio::test]
async fn a_server_that_waits_and_cannot_connect_the_new_model_says_the_index_is_being_rebuilt_and_tries_again() {
    let world = World::new().await;
    standard(&world);
    let (keeper, task) = waiting_behind_another_server(&world).await;
    *world.embedder.reconnect_down.lock().unwrap() = Some(EmbedError::Transient("down".to_owned()));
    pull_a_new_model(&world);
    let builder = another_server_builds_it_again(&world).await;
    until("it tries again", || world.embedder.reconnects() >= 3).await;
    assert!(world.status.snapshot().model_changed && !task.is_finished());
    says_it_is_being_rebuilt(&world).await;
    *world.embedder.reconnect_down.lock().unwrap() = None;
    until("it connects the new model", || !world.status.snapshot().model_changed).await;
    assert!(search(&world).prepare("alpha").await.is_ok());
    stop(task).await;
    drop((keeper, builder));
}

#[tokio::test]
async fn a_server_that_takes_over_after_the_model_was_replaced_builds_the_index_with_the_new_one() {
    let world = World::new().await;
    standard(&world);
    let (keeper, task) = waiting_behind_another_server(&world).await;
    // The keeper stops before any pass of its own has found the change.
    pull_a_new_model(&world);
    drop(keeper);
    until("it takes over and embeds every chunk again", || rested(&world) && world.embedder.texts_asked() == 7).await;
    assert_eq!((world.embedder.digest_checks(), world.embedder.reconnects()), (1, 1));
    stop(task).await;
    assert_eq!(read_as(&world, &new_manifest(&world)), Ok((5, 7)));
}

#[tokio::test]
async fn a_takeover_that_cannot_check_the_model_takes_no_lease_leaves_the_index_alone_and_tries_again() {
    let world = World::new().await;
    standard(&world);
    let (keeper, task) = waiting_behind_another_server(&world).await;
    let entries = entries_as(&world, &world.manifest());
    *world.embedder.digest_down.lock().unwrap() = Some(EmbedError::Transient("down".to_owned()));
    pull_a_new_model(&world);
    drop(keeper);
    until("it asks again", || world.embedder.digest_checks() >= 3).await;
    let seen = inspect(&world.index_path(), Clock::System.now_ms(), Duration::from_secs(5)).unwrap();
    assert!(!seen.lease_held, "a failed check is not \"unchanged\": no writer is opened");
    assert_eq!(entries_as(&world, &world.manifest()), entries);
    assert_eq!(world.embedder.texts_asked(), 0);
    *world.embedder.digest_down.lock().unwrap() = None;
    until("it takes over", || rested(&world) && world.embedder.texts_asked() == 7).await;
    stop(task).await;
    assert_eq!(read_as(&world, &new_manifest(&world)), Ok((5, 7)));
}

#[tokio::test]
async fn an_index_deleted_after_the_model_was_replaced_is_built_with_the_new_model() {
    let world = World::new().await;
    standard(&world);
    let mut setup = refreshing_every(&world, 3_600_000);
    setup.settings.heartbeat = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world) && world.embedder.texts_asked() == 7).await;
    // No periodic pass runs in this hour: the rebuild of the deleted file is what has to check.
    pull_a_new_model(&world);
    std::fs::remove_file(world.index_path().as_path()).unwrap();
    until("it is built again", || rested(&world) && world.embedder.texts_asked() == 14).await;
    assert_eq!((world.embedder.digest_checks(), world.embedder.reconnects()), (1, 1));
    stop(task).await;
    assert_eq!(read_as(&world, &new_manifest(&world)), Ok((5, 7)), "never written under the old digest");
}

// ---- what may pass, and what cannot, while a rebuild is pending (#893) ----

/// How many `getCurrentGraph` calls LogSeq has had.
fn graph_calls(world: &World) -> usize {
    world.graph.lock().unwrap().graph_calls
}

/// LogSeq fails the next ten `getCurrentGraph` calls: two whole tries of a boot's attempts.
fn fail_the_next_two_tries(graph: &mut Graph) {
    graph.graph_outage = Some(GraphOutage { calls: graph.graph_calls + 1..=graph.graph_calls + 2 * Start::default().attempts as usize, null: false });
}

#[tokio::test]
async fn a_locked_index_and_then_a_logseq_that_does_not_answer_do_not_end_a_pending_rebuild() {
    let world = World::stalling().await;
    standard(&world);
    let mut setup = refreshing_every(&world, 20);
    setup.writer.busy_timeout = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world)).await;
    // As the new model is connected, something else locks the index file, so the open that follows finds it busy; and LogSeq stops answering.
    let locked: Arc<Mutex<Option<Connection>>> = Arc::default();
    let (holder, graph, path) = (Arc::clone(&locked), Arc::clone(&world.graph), world.index_path());
    *world.embedder.on_reconnect.lock().unwrap() = Some(Box::new(move || {
        let connection = Connection::open(path.as_path()).unwrap();
        connection.execute_batch("BEGIN IMMEDIATE").unwrap();
        *holder.lock().unwrap() = Some(connection);
        fail_the_next_two_tries(&mut graph.lock().unwrap());
    }));
    pull_a_new_model(&world);
    until("the change is found", || locked.lock().unwrap().is_some()).await;
    let calls = graph_calls(&world);
    until("LogSeq answers again", || graph_calls(&world) > calls + 2 * Start::default().attempts as usize + 1).await;
    assert!(!task.is_finished(), "{:?}", world.status.snapshot());
    assert!(world.status.snapshot().model_changed);
    drop(locked.lock().unwrap().take());
    until("the index is built again", || rested(&world) && world.embedder.texts_asked() == 14).await;
    stop(task).await;
    assert_eq!(read_as(&world, &new_manifest(&world)), Ok((5, 7)));
}

#[tokio::test]
async fn an_index_deleted_while_logseq_does_not_answer_is_built_once_it_does_and_nothing_says_to_restart() {
    let world = World::stalling().await;
    standard(&world);
    let mut setup = refreshing_every(&world, 3_600_000);
    setup.settings.heartbeat = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world)).await;
    let seen: Arc<Mutex<Vec<Option<PassEnd>>>> = Arc::default();
    {
        let mut graph = world.graph.lock().unwrap();
        let (record, status) = (Arc::clone(&seen), Arc::clone(&world.status));
        graph.on_each_graph_call = Some(Box::new(move |_| record.lock().unwrap().push(status.snapshot().last_pass)));
        fail_the_next_two_tries(&mut graph);
    }
    std::fs::remove_file(world.index_path().as_path()).unwrap();
    until("it is built again", || rested(&world) && world.embedder.texts_asked() == 14).await;
    stop(task).await;
    let seen = seen.lock().unwrap();
    assert!(seen.len() > 2 * Start::default().attempts as usize);
    assert_eq!(seen.iter().take(2 * Start::default().attempts as usize).filter(|end| end.is_some()).count(), 0, "no stopped writer is left to be reported: {seen:?}");
}

#[tokio::test]
async fn a_model_that_cannot_be_connected_as_things_are_is_asked_about_once_an_interval_and_again_for_another_index() {
    let world = World::new().await;
    standard(&world);
    let (keeper, task) = waiting_behind_another_server(&world).await;
    *world.embedder.reconnect_down.lock().unwrap() = Some(EmbedError::Permanent("vectors of another length".to_owned()));
    pull_a_new_model(&world);
    // The keeper stops, and the takeover cannot connect the new model.
    drop(keeper);
    until("it tries", || world.embedder.reconnects() == 1).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!((world.embedder.digest_checks(), world.embedder.reconnects()), (1, 1), "not at every poll: nothing has changed that could let it work");
    assert!(!inspect(&world.index_path(), Clock::System.now_ms(), Duration::from_secs(5)).unwrap().lease_held);
    // Another server can: the index is another one, which is asked about at once, and again not at every poll.
    let builder = another_server_builds_it_again(&world).await;
    until("it asks about the new index", || world.embedder.reconnects() == 2).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(world.embedder.reconnects(), 2);
    assert!(world.status.snapshot().model_changed && !task.is_finished());
    stop(task).await;
    drop(builder);
}

#[tokio::test]
async fn a_server_that_let_the_lease_go_sees_another_one_rebuild_long_before_its_own_next_try() {
    let world = World::new().await;
    standard(&world);
    let mut setup = refreshing_every(&world, 3_600_000);
    setup.settings.heartbeat = Duration::from_millis(20);
    setup.start.lease_poll = Duration::from_millis(10);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world)).await;
    *world.embedder.reconnect_down.lock().unwrap() = Some(EmbedError::Permanent("vectors of another length".to_owned()));
    pull_a_new_model(&world);
    std::fs::remove_file(world.index_path().as_path()).unwrap();
    until("it tries, and fails", || world.embedder.reconnects() == 1).await;
    says_it_is_being_rebuilt(&world).await;
    // Its next try is an hour off. Another server takes the index over and builds it meanwhile.
    *world.embedder.reconnect_down.lock().unwrap() = None;
    let builder = another_server_builds_it_again(&world).await;
    until("it searches that server's index", || !world.status.snapshot().model_changed).await;
    assert_eq!(world.status.snapshot().state, State::OtherWriter);
    assert!(search(&world).prepare("alpha").await.is_ok());
    stop(task).await;
    drop(builder);
}

#[tokio::test]
async fn a_rebuild_for_a_new_model_waits_for_the_graph_the_index_is_for() {
    let world = World::new().await;
    standard(&world);
    let task = keep(&world, refreshing_every(&world, 20));
    until("the first pass", || rested(&world)).await;
    let entries = entries_as(&world, &world.manifest());
    *world.embedder.reconnect_down.lock().unwrap() = Some(EmbedError::Transient("down".to_owned()));
    pull_a_new_model(&world);
    until("the change is found", || world.embedder.reconnects() >= 1).await;
    // The user switches graph before the new model can be connected.
    world.graph.lock().unwrap().other_graph_after = Some(0);
    *world.embedder.reconnect_down.lock().unwrap() = None;
    let calls = graph_calls(&world);
    until("it looks again, several times", || graph_calls(&world) >= calls + 10).await;
    assert_eq!(world.embedder.texts_asked(), 7, "nothing of the other graph is embedded");
    assert_eq!(entries_as(&world, &world.manifest()), entries, "and the index is as it was");
    assert!(world.status.snapshot().model_changed && !task.is_finished());
    world.graph.lock().unwrap().other_graph_after = None;
    until("the index is built again", || rested(&world) && world.embedder.texts_asked() == 14).await;
    stop(task).await;
    assert_eq!(read_as(&world, &new_manifest(&world)), Ok((5, 7)));
}

// ---- the whole path, through the HTTP embedder ----

/// A made-up embedding endpoint: `GET /api/tags` lists one model under `digest`, and `POST /api/embed` answers vectors of `dimension`.
struct Endpoint {
    url: String,
    model: Arc<Mutex<(String, usize)>>,
    /// The path of every request, in order.
    seen: Arc<Mutex<Vec<String>>>,
}

impl Endpoint {
    async fn start(digest: &str, dimension: usize) -> Endpoint {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let model = Arc::new(Mutex::new((digest.to_owned(), dimension)));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (serving, record) = (Arc::clone(&model), Arc::clone(&seen));
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buffer = Vec::new();
                let (path, body) = loop {
                    let mut chunk = [0u8; 8192];
                    let n = socket.read(&mut chunk).await.unwrap();
                    buffer.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buffer).to_string();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let length = head
                        .lines()
                        .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ").and_then(|value| value.trim().parse::<usize>().ok()))
                        .unwrap_or(0);
                    if body.len() >= length || n == 0 {
                        break (head.split_whitespace().nth(1).unwrap_or_default().to_owned(), body.to_owned());
                    }
                };
                record.lock().unwrap().push(path.clone());
                let (digest, dimension) = serving.lock().unwrap().clone();
                let reply = if path == "/api/tags" {
                    json!({"models": [{"name": "made-up-model:latest", "digest": digest}]})
                } else {
                    let request: Value = serde_json::from_str(&body).unwrap();
                    let vectors: Vec<Vec<f32>> = request["input"].as_array().unwrap().iter().map(|_| vec![1.0; dimension]).collect();
                    json!({ "embeddings": vectors })
                }
                .to_string();
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        Endpoint { url, model, seen }
    }

    fn requests(&self, path: &str) -> usize {
        self.seen.lock().unwrap().iter().filter(|seen| *seen == path).count()
    }
}

#[tokio::test]
async fn a_search_embeds_with_the_model_the_server_reconnected_to_without_connecting_of_its_own() {
    let world = World::new().await;
    standard(&world);
    let endpoint = Endpoint::start("sha256-first", 8).await;
    let config = semantic_config(&endpoint.url, None);
    let search = SemanticSearch::new(config.clone(), Arc::clone(&world.status));
    let embedder = Arc::new(HttpEmbedder::connect(&config).await.unwrap());
    let (setup, status) = (refreshing_every(&world, 20), Arc::clone(&world.status));
    let task = tokio::spawn(async move { boot::keep_with(embedder, &setup, &status).await });
    until("the first pass", || rested(&world)).await;
    // The first search connects by itself, as before: it keeps the model it finds.
    assert!(search.prepare("alpha").await.is_ok());
    *endpoint.model.lock().unwrap() = ("sha256-second".to_owned(), 12);
    until("the index is built with the new model", || rested(&world) && world.status.model().is_some_and(|model| model.digest == "sha256-second")).await;
    stop(task).await;
    let (tags, embeds) = (endpoint.requests("/api/tags"), endpoint.requests("/api/embed"));
    let ready = search.prepare("alpha").await.expect("the search uses the model handed to it");
    assert!(!ready.rank(None).await.expect("a ranking").hits.is_empty());
    assert_eq!((endpoint.requests("/api/tags") - tags, endpoint.requests("/api/embed") - embeds), (0, 1), "the query, and no connect");
}

/// The model is pulled, a search connects and falls back, and the search is made again. A search that connected to the new model must keep
/// to it: one of the old model's identity, built for it behind its back, would rank the new model's query vector against the old vectors.
/// Then the old model is put back before anyone checks.
///
/// The last part pins a known limit (docs/configuration.md, "A replaced model"), not a wanted behaviour: the search keeps the model it connected to.
#[tokio::test]
async fn a_search_that_connected_after_a_pull_stays_literal_on_every_retry() {
    for (new_dimension, says) in [(8, "another model digest"), (12, "another model digest, dimension")] {
        let world = World::new().await;
        standard(&world);
        let endpoint = Endpoint::start("sha256-first", 8).await;
        let config = semantic_config(&endpoint.url, None);
        let embedder = Arc::new(HttpEmbedder::connect(&config).await.unwrap());
        boot::run_with(Arc::clone(&embedder), &world.setup(), &world.status).await.expect("the index is built");
        // Another process keeps the index, so this server waits: it asks the endpoint nothing while the index is of its own model.
        let manifest = Manifest { embedder: embedder.identity(), ..world.manifest() };
        let keeper = IndexWriter::open(&world.index_path(), &manifest, &WriterOptions::default()).unwrap().0;
        let mut setup = refreshing_every(&world, 3_600_000);
        setup.start.lease_poll = Duration::from_millis(10);
        let status = Arc::clone(&world.status);
        let task = tokio::spawn(async move { boot::keep_with(embedder, &setup, &status).await });
        until("it waits", || world.status.snapshot().state == State::OtherWriter).await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        *endpoint.model.lock().unwrap() = ("sha256-second".to_owned(), new_dimension);
        let search = SemanticSearch::new(config, Arc::clone(&world.status));
        for call in 1..=3 {
            let message = search.prepare("alpha").await.err().unwrap_or_else(|| panic!("call {call} ranked across two models")).warning().message;
            assert!(message.contains(says), "call {call}: {message}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }

        *endpoint.model.lock().unwrap() = ("sha256-first".to_owned(), 8);
        let message = search.prepare("alpha").await.err().expect("the known limit: it keeps the model it connected to").warning().message;
        let limit = if new_dimension == 8 { "another model digest" } else { "The embedder refused the query" };
        assert!(message.contains(limit), "{message}");
        stop(task).await;
        drop(keeper);
    }
}

#[tokio::test]
async fn an_endpoint_that_does_not_answer_the_digest_check_stops_the_pass_as_an_embedder_failure_and_not_as_unchanged() {
    let world = World::new().await;
    standard(&world);
    let world = a_stopped_pass_is_shown_and_the_next_one_runs(
        world,
        Unavailable::Embedder,
        |world| *world.embedder.digest_down.lock().unwrap() = Some(EmbedError::Transient("down".to_owned())),
        |world| *world.embedder.digest_down.lock().unwrap() = None,
    )
    .await;
    assert_eq!(world.held().1, 7);
}

#[tokio::test]
async fn a_failed_digest_check_lists_nothing_and_returns_the_embedders_error() {
    let world = World::new().await;
    standard(&world);
    let writer = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).unwrap().0;
    let setup = world.setup();
    let reconciler = Reconciler::new(writer, Arc::clone(&world.embedder), Arc::clone(&setup.client), setup.settings, Arc::clone(&world.status));
    let down = EmbedError::Transient("down".to_owned());
    *world.embedder.digest_down.lock().unwrap() = Some(down.clone());
    assert_eq!(reconciler.refresh().await, Err(Stop::Embedder(down)));
    assert_eq!(methods(&world.logseq), ["logseq.App.getCurrentGraph"]);
    assert_eq!(world.status.snapshot().last_pass, Some(PassEnd::Stopped(Unavailable::Embedder)));
}

#[tokio::test]
async fn a_pass_that_takes_longer_than_the_interval_is_not_overlapped() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    // The first index takes a while (each embedding request waits), and the pause between passes is much shorter than a pass.
    *world.embedder.delay.lock().unwrap() = Duration::from_millis(60);
    let task = keep(&world, refreshing_every(&world, 1));
    until("the first pass", || rested(&world) && world.embedder.texts_asked() == 7).await;
    {
        let mut graph = world.graph.lock().unwrap();
        graph.page_mut(a).blocks[0].content = paragraph("slowedit");
        graph.page_mut(a).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
    }
    until("the edit", || world.embedder.texts_asked() == 8).await;
    let calls = world.logseq_calls();
    until("more passes", || world.logseq_calls() >= calls + 15).await;
    stop(task).await;
    assert_eq!(world.embedder.most_active.load(Ordering::SeqCst), 1, "never two embedding requests at once, so never two passes");
    assert_eq!(world.embedder.texts_asked(), 8, "the edit was embedded once, not by a second pass that began while the first still waited on the model");
}

// ---- the lease, across the sleep ----

/// What a displaced writer reads as while it waits (#826): a reader like any other that found the lease held, with nothing of the pass it ran.
fn waits_as_a_reader(world: &World) -> bool {
    let status = world.status.snapshot();
    status.state == State::OtherWriter && status.last_pass.is_none() && status.pages_total.is_none() && status.pages_indexed == 0 && status.chunks == 0
}

#[tokio::test]
async fn a_server_that_loses_the_lease_while_it_sleeps_waits_as_a_reader_writes_nothing_and_takes_the_lease_again_when_it_is_let_go() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    // An hour of sleep, and a heartbeat every 20 ms: the loss is found by the heartbeat, not by the next pass.
    let mut setup = refreshing_every(&world, 3_600_000);
    setup.settings.heartbeat = Duration::from_millis(20);
    setup.start.lease_poll = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world)).await;
    // Another process takes the lease (by its clock, a day on: the lease the writer holds has run out for it).
    let far = Clock::System.now_ms() + 3_600_000 * 24;
    let taker = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions { clock: Clock::Fixed(far), ..WriterOptions::default() }).expect("the lease had run out by that clock").0;
    until("the displaced writer waits as a reader", || waits_as_a_reader(&world)).await;
    assert!(!task.is_finished(), "it does not end: it waits for the lease (#826)");
    // An edit now would be picked up by a pass; none runs while the other process holds the lease, and the other process's index is as it was.
    {
        let mut graph = world.graph.lock().unwrap();
        graph.page_mut(a).blocks[0].content = paragraph("lateedit");
        graph.page_mut(a).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
    }
    let seen = world.logseq_calls();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let asked: Vec<String> = methods(&world.logseq).split_off(seen);
    assert!(!asked.is_empty() && asked.iter().all(|method| method == "logseq.App.getCurrentGraph"), "a try asks which graph is open and nothing else: {asked:?}");
    assert_eq!(world.embedder.texts_asked(), 7);
    assert_eq!(taker.coverage().unwrap().chunks, 7);
    assert!(waits_as_a_reader(&world), "{:?}", world.status.snapshot());
    // The other process lets go: the waiting one takes the lease and runs a pass, which finds the edit.
    drop(taker);
    until("it takes the lease again and runs a pass", || rested(&world) && world.embedder.texts_asked() == 8).await;
    assert!(!task.is_finished());
    assert_eq!(IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).err(), Some(StoreError::LeaseHeld), "it holds the lease again");
    stop(task).await;
    let (pages, chunks) = world.held();
    assert_eq!((pages.len(), chunks), (5, 7));
}

#[tokio::test]
async fn a_boot_pass_that_loses_the_lease_to_another_process_waits_as_a_reader_and_takes_it_again_when_the_other_lets_go() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    world.boot().await.unwrap();
    let before = held_entries(&world);
    let asked = {
        let mut graph = world.graph.lock().unwrap();
        graph.move_uuid(a);
        graph.graph_calls
    };
    // Another process takes the lease while the second boot's pass waits on LogSeq (by its clock, a day on, so the lease has run out for it).
    let taker: Arc<Mutex<Option<IndexWriter>>> = Arc::new(Mutex::new(None));
    {
        let (path, manifest, slot) = (world.index_path(), world.manifest(), Arc::clone(&taker));
        world.graph.lock().unwrap().on_graph_call = Some((
            asked + 2,
            Box::new(move || {
                let far = Clock::System.now_ms() + 3_600_000 * 24;
                let (writer, _) = IndexWriter::open(&path, &manifest, &WriterOptions { clock: Clock::Fixed(far), ..WriterOptions::default() }).expect("the lease had run out");
                *slot.lock().unwrap() = Some(writer);
            }),
        ));
    }
    // An hour before the next pass and before the next heartbeat: it is the boot pass's own end that puts the status right, and not a later one.
    let mut setup = refreshing_every(&world, 3_600_000);
    setup.settings.heartbeat = Duration::from_secs(3600);
    setup.start.lease_poll = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("the displaced writer waits as a reader", || waits_as_a_reader(&world)).await;
    assert!(!task.is_finished());
    let taker = taker.lock().unwrap().take().expect("the other writer took the lease");
    let mut after = taker.indexed_pages().unwrap();
    after.sort_by(|x, y| x.page.as_str().cmp(y.page.as_str()));
    assert_eq!(after, before, "the writer that lost the lease moved nothing");
    drop(taker);
    until("it takes the lease again and finishes the pass", || rested(&world)).await;
    stop(task).await;
    assert_eq!(world.held().1, 7);
}

/// A displaced writer waits like a reader, LogSeq's silence included (#826): a machine that slept past the lease's term often wakes before LogSeq answers.
async fn a_displaced_writer_outlasts_a_logseq_that_does_not_say_which_graph_is_open(null: bool) {
    let world = if null { World::new().await } else { World::stalling().await };
    standard(&world);
    let mut setup = refreshing_every(&world, 3_600_000);
    setup.settings.heartbeat = Duration::from_millis(20);
    setup.start.lease_poll = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("the first pass", || rested(&world)).await;
    // LogSeq does not answer (or answers `null`) for more than a boot's attempts at the question, from the next call on, and the lease is taken then.
    let outage = {
        let mut graph = world.graph.lock().unwrap();
        let from = graph.graph_calls;
        let calls = from + 1..=from + 2 * Start::default().attempts as usize;
        graph.graph_outage = Some(GraphOutage { calls: calls.clone(), null });
        calls
    };
    let far = Clock::System.now_ms() + 3_600_000 * 24;
    let taker = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions { clock: Clock::Fixed(far), ..WriterOptions::default() }).expect("the lease had run out by that clock").0;
    until("the displaced writer waits as a reader", || waits_as_a_reader(&world)).await;
    // Through every try that LogSeq does not answer: the task is still there, and still a reader, and not `Unavailable`.
    until("the outage has been tried through", || world.graph.lock().unwrap().graph_calls > *outage.end()).await;
    assert!(!task.is_finished(), "{:?}", world.status.snapshot());
    assert!(waits_as_a_reader(&world), "{:?}", world.status.snapshot());
    drop(taker);
    until("it takes the lease again and runs a pass", || rested(&world)).await;
    assert!(!task.is_finished());
    stop(task).await;
}

#[tokio::test]
async fn a_displaced_writer_outlasts_a_logseq_that_answers_null_for_the_open_graph() {
    a_displaced_writer_outlasts_a_logseq_that_does_not_say_which_graph_is_open(true).await;
}

#[tokio::test]
async fn a_displaced_writer_outlasts_a_logseq_that_does_not_answer_for_the_open_graph() {
    a_displaced_writer_outlasts_a_logseq_that_does_not_say_which_graph_is_open(false).await;
}

#[tokio::test]
async fn the_lease_is_kept_across_the_sleep_so_a_server_that_waits_runs_no_pass_of_its_own() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    // A term of 600 ms renewed every 50 ms, and a sleep of 1 s: without the heartbeat the lease would run out in the middle of every sleep.
    let options = WriterOptions { lease_ttl: Duration::from_millis(600), clock: Clock::System, ..WriterOptions::default() };
    let mut writing = refreshing_every(&world, 1000);
    writing.writer = options;
    writing.settings.heartbeat = Duration::from_millis(50);
    let writer_task = keep(&world, writing);
    until("the first pass", || rested(&world)).await;
    // A second server on the same index and the same graph.
    let waiting = Arc::new(StatusCell::new());
    let mut second = refreshing_every(&world, 1000);
    second.writer = options;
    second.start.lease_poll = Duration::from_millis(20);
    second.settings.heartbeat = Duration::from_millis(50);
    let waiter_task = keep_with_status(&world, second, Arc::clone(&waiting));
    until("it finds the lease held", || waiting.snapshot().state == State::OtherWriter).await;
    world.embedder.reset();
    {
        let mut graph = world.graph.lock().unwrap();
        graph.page_mut(a).blocks[0].content = paragraph("sleptedit");
        graph.page_mut(a).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
    }
    // The writer's next pass picks the edit up, and the waiting server stays what it was through every sleep and every pass: more than two terms of the lease.
    let started = std::time::Instant::now();
    while world.embedder.texts_asked() == 0 || started.elapsed() < Duration::from_millis(1500) {
        assert_eq!(waiting.snapshot().state, State::OtherWriter, "a waiting server never takes the lease the writer renews");
        assert!(!waiter_task.is_finished());
        assert!(started.elapsed() < BOUND, "the writer's pass never came");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(world.embedder.texts_asked(), 1, "the edit was embedded once, by the writer");
    stop(waiter_task).await;
    stop(writer_task).await;
}

#[tokio::test]
async fn a_server_that_waits_for_the_lease_takes_over_runs_its_pass_and_then_follows_the_interval() {
    let world = World::new().await;
    let (a, ..) = standard(&world);
    // A holder that is alive and writes nothing: its 150 ms term runs out.
    let holder = hold_lease(&world, Duration::from_millis(150));
    let mut setup = refreshing_every(&world, 30);
    setup.start.lease_poll = Duration::from_millis(20);
    let task = keep(&world, setup);
    until("it takes over and finishes its pass", || rested(&world) && world.embedder.texts_asked() == 7).await;
    assert_eq!(holder.heartbeat().unwrap_err(), StoreError::LeaseLost, "the old holder lost it");
    {
        let mut graph = world.graph.lock().unwrap();
        graph.page_mut(a).blocks[0].content = paragraph("afteredit");
        graph.page_mut(a).file_time = Some("2025-02-01T00:00:00.000Z".to_owned());
    }
    until("the next interval's pass picks the edit up", || world.embedder.texts_asked() == 8).await;
    stop(task).await;
}

#[tokio::test]
async fn shutdown_while_the_writer_sleeps_is_prompt_and_gives_the_lease_up() {
    let world = World::new().await;
    standard(&world);
    let task = keep(&world, refreshing_every(&world, 3_600_000));
    until("the first pass", || rested(&world)).await;
    assert!(!task.is_finished(), "asleep for an hour");
    stop(task).await;
    // The task's end dropped the writer: the lease is free at once, not at the end of its term.
    IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).expect("the lease was let go").0;
}

#[tokio::test]
async fn an_index_file_deleted_under_the_sleeping_writer_is_built_again_by_the_next_pass() {
    let world = World::new().await;
    standard(&world);
    let task = keep(&world, refreshing_every(&world, 30));
    until("the first pass", || rested(&world) && world.embedder.texts_asked() == 7).await;
    let path = world.index_path();
    let _ = std::fs::remove_file(path.as_path());
    let _ = std::fs::remove_file(format!("{}-wal", path.as_path().display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.as_path().display()));
    // It is rebuilt from the start, as a boot does when the file goes during its pass: every chunk is embedded again.
    until("the index is built again", || world.embedder.texts_asked() == 14 && rested(&world)).await;
    stop(task).await;
    assert_eq!(world.held().1, 7);
}

#[tokio::test]
async fn a_first_pass_that_stops_does_not_end_the_server_s_task_and_a_later_pass_finishes_the_index() {
    let world = World::new().await;
    standard(&world);
    // One page a batch, and an embedder that is down: the boot's own pass stops (three batches in a row), with the index empty.
    let mut setup = refreshing_every(&world, 20);
    setup.settings.page_batch = 1;
    world.embedder.failing(|_, _| Some(EmbedError::Transient("down".to_owned())));
    let task = keep(&world, setup);
    until("the boot's pass stops", || world.status.snapshot().last_pass == Some(PassEnd::Stopped(Unavailable::Embedder))).await;
    assert!(!task.is_finished(), "the writer is still the index's");
    world.embedder.healthy();
    until("a later pass finishes the index", || rested(&world) && world.embedder.texts_asked() == 7).await;
    stop(task).await;
    assert_eq!(world.held().1, 7);
}

#[tokio::test]
async fn a_reports_calls_and_requests_are_the_passes_own_and_a_refresh_counts_its_question_about_the_graph() {
    let world = World::new().await;
    standard(&world);
    let setup = world.setup();
    let (writer, _) = IndexWriter::open(&world.index_path(), &world.manifest(), &WriterOptions::default()).unwrap();
    let reconciler = Reconciler::new(writer, Arc::clone(&world.embedder), Arc::clone(&setup.client), setup.settings, Arc::clone(&world.status));
    let first = reconciler.pass().await.unwrap();
    assert!(first.embed_requests > 0 && first.logseq_calls > 0, "{first:?}");
    // Nothing changed: the question about the open graph, the two listings, the pages with blocks and no file, and their blocks.
    let before = world.logseq_calls();
    let second = reconciler.refresh().await.unwrap();
    assert_eq!(world.logseq_calls() - before, 5);
    assert_eq!((second.logseq_calls, second.embed_requests), (5, 0), "this pass's own, not the writer's so far");
    let third = reconciler.refresh().await.unwrap();
    assert_eq!((third.logseq_calls, third.embed_requests), (5, 0), "and the same again on the next");
    // A pass that is not a refresh counts the same way: it has no question of its own to count.
    let fourth = reconciler.pass().await.unwrap();
    assert_eq!((fourth.logseq_calls, fourth.embed_requests), (4, 0));
}
