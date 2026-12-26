//! The costs of the shipped configuration on a graph: the first index, a pass with nothing to change, the size of the index, the memory of the
//! process that holds the reconciler, and the latency of a search, all through the server's own code (`boot::run_with`, `SemanticSearch`).
//!
//! The graph is served by a child process (`mock.rs`) so this process holds none of it. LogSeq's own time is not in the numbers: the mock answers at
//! once, so the first-index time is the embedder, the chunker, the store and the reconciler's own pauses, and a no-change pass is its compute plus
//! the calls it makes (counted, so the time they take on a real LogSeq can be put beside them).

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use logseq_mcp_server::client::LogseqClient;
use logseq_mcp_server::config::Config;
use logseq_mcp_server::semantic::boot::{self, Setup};
use logseq_mcp_server::semantic::config::SemanticConfig;
use logseq_mcp_server::semantic::embedder::FakeEmbedder;
use logseq_mcp_server::semantic::http_embedder::HttpEmbedder;
use logseq_mcp_server::semantic::reconcile::PassReport;
use logseq_mcp_server::semantic::search::SemanticSearch;
use logseq_mcp_server::semantic::status::StatusCell;
use logseq_mcp_server::semantic::store::INDEX_FILE_NAME;
use serde_json::{Value, json};

use crate::corpus::Case;

pub fn peak_rss_bytes() -> u64 {
    // SAFETY: getrusage fills the struct it is given.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    let value = usage.ru_maxrss as u64;
    if cfg!(target_os = "macos") { value } else { value * 1024 }
}

/// The resident size of this process now, from `ps` (KB).
pub fn current_rss_bytes() -> u64 {
    let out = Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok();
    out.and_then(|o| String::from_utf8(o.stdout).ok()).and_then(|s| s.trim().parse::<u64>().ok()).map_or(0, |kb| kb * 1024)
}

fn mb(bytes: u64) -> f64 {
    (bytes as f64 / 1_048_576.0 * 10.0).round() / 10.0
}

fn percentile(values: &mut [f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values[((values.len() as f64 - 1.0) * p).round() as usize]
}

fn round(value: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    (value * scale).round() / scale
}

struct Mock {
    child: Option<Child>,
    port: u16,
}

impl Drop for Mock {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn start_mock(corpus: &Path, graph_dir: &Path, port_file: &Path) -> Result<Mock, String> {
    let mut mock = Mock { child: None, port: 0 };
    if cfg!(test) {
        // Under `cargo test` the executable is the test runner, which can't be asked to serve: the mock runs on a thread of its own.
        let (corpus, graph_dir, port_file) = (corpus.to_path_buf(), graph_dir.to_path_buf(), port_file.to_path_buf());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
            let corpus = crate::corpus::load_corpus(&corpus).expect("the corpus");
            let _ = runtime.block_on(crate::mock::serve(corpus, &graph_dir, &port_file));
        });
    } else {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        mock.child = Some(
            Command::new(exe)
                .args(["mock", "--corpus", &corpus.to_string_lossy(), "--graph-dir", &graph_dir.to_string_lossy(), "--port-file", &port_file.to_string_lossy()])
                .stdout(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?,
        );
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(port_file) {
            if let Ok(port) = text.trim().parse::<u16>() {
                mock.port = port;
                return Ok(mock);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("the mock LogSeq did not start".to_owned())
}

fn report_json(report: &PassReport, seconds: f64) -> Value {
    json!({
        "seconds": round(seconds, 2),
        "pagesListed": report.pages_listed, "pagesWritten": report.pages_written, "pagesUnchanged": report.pages_unchanged,
        "chunksEmbedded": report.chunks_embedded, "chunksReused": report.chunks_reused, "chunksSkipped": report.chunks_skipped, "sweepRead": report.sweep_read, "sweepDiffered": report.sweep_differed,
        "logseqCalls": report.logseq_calls, "embedRequests": report.embed_requests,
    })
}

fn file_bytes(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

/// Which embedder the passes and the searches use: the model at an endpoint, or the deterministic fake (the path the tests take).
pub enum Backend {
    Http(SemanticConfig),
    Fake(NonZeroUsize),
}

impl Backend {
    fn model(&self) -> String {
        match self {
            Backend::Http(config) => config.model.clone(),
            Backend::Fake(dimension) => format!("fake-{dimension}"),
        }
    }

    async fn pass(&self, setup: &Setup, status: &Arc<StatusCell>) -> Result<Option<PassReport>, String> {
        match self {
            Backend::Http(config) => {
                let embedder = HttpEmbedder::connect(config).await.map_err(|e| e.to_string())?;
                Ok(boot::run_with(Arc::new(embedder), setup, status).await)
            }
            Backend::Fake(dimension) => Ok(boot::run_with(Arc::new(FakeEmbedder::new(*dimension)), setup, status).await),
        }
    }

    fn search(&self, status: &Arc<StatusCell>) -> SemanticSearch {
        match self {
            Backend::Http(config) => SemanticSearch::new(config.clone(), Arc::clone(status)),
            Backend::Fake(dimension) => SemanticSearch::with_embedder(Arc::clone(status), FakeEmbedder::new(*dimension)),
        }
    }
}

pub async fn run(corpus_path: &Path, backend: Backend, queries: &[Case]) -> Result<Value, String> {
    let root: PathBuf = std::env::temp_dir().join(format!("semantic-eval-system-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let graph_dir = root.join("graph");
    let config_dir = root.join("config");
    std::fs::create_dir_all(&graph_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&config_dir).map_err(|e| e.to_string())?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let graph_dir = graph_dir.canonicalize().map_err(|e| e.to_string())?;
    let config_path = root.join("config").join("config.json");

    let mock = start_mock(corpus_path, &graph_dir, &root.join("port"))?;
    let client = Arc::new(LogseqClient::new(&Config { api_url: format!("http://127.0.0.1:{}", mock.port), auth_token: "t".into(), timeout_ms: Some(60_000), tips: None, semantic: None, memory: None }));
    let status = Arc::new(StatusCell::new());
    let setup = Setup::new(Arc::clone(&client), config_path.clone(), None);

    let rss_before = current_rss_bytes();

    // ---- first index ----
    let started = Instant::now();
    let first = backend.pass(&setup, &status).await?.ok_or("the first pass did not run")?;
    let first_seconds = started.elapsed().as_secs_f64();
    let rss_after_index = current_rss_bytes();
    let peak_after_index = peak_rss_bytes();
    let index_dir = config_path.parent().unwrap().to_path_buf();
    let index_file = index_dir.join(INDEX_FILE_NAME);
    let store_bytes = file_bytes(&index_file);
    let wal_bytes = file_bytes(&index_dir.join(format!("{INDEX_FILE_NAME}-wal")));

    // ---- a pass with nothing to change ----
    let mut seconds = Vec::new();
    let mut last = None;
    for _ in 0..3 {
        let started = Instant::now();
        let report = backend.pass(&setup, &status).await?.ok_or("a no-change pass did not run")?;
        seconds.push(started.elapsed().as_secs_f64());
        last = Some(report);
    }
    let no_change = last.expect("three passes");
    let no_change_seconds = percentile(&mut seconds.clone(), 0.5);

    // ---- searches ----
    let search = backend.search(&status);
    // warm-up: the model is loaded and the connection made
    if let Some(case) = queries.first() {
        if let Ok(ready) = search.prepare(&case.query).await {
            let _ = ready.rank_blocks(None).await;
        }
    }
    let (mut prepare_ms, mut rank_ms, mut total_ms) = (Vec::new(), Vec::new(), Vec::new());
    let mut failed = 0;
    for case in queries {
        let started = Instant::now();
        let ready = match search.prepare(&case.query).await {
            Ok(ready) => ready,
            Err(_) => {
                failed += 1;
                continue;
            }
        };
        let prepared = started.elapsed();
        match ready.rank_blocks(None).await {
            Ok(_) => {}
            Err(_) => {
                failed += 1;
                continue;
            }
        }
        let total = started.elapsed();
        prepare_ms.push(prepared.as_secs_f64() * 1000.0);
        rank_ms.push((total - prepared).as_secs_f64() * 1000.0);
        total_ms.push(total.as_secs_f64() * 1000.0);
    }
    let peak_final = peak_rss_bytes();
    let stats = |values: &mut Vec<f64>| json!({"p50": round(percentile(values, 0.5), 1), "p95": round(percentile(values, 0.95), 1), "max": round(percentile(values, 1.0), 1)});
    let result = json!({
        "model": backend.model(),
        "firstIndex": report_json(&first, first_seconds),
        "noChangePass": report_json(&no_change, no_change_seconds),
        "storeBytes": store_bytes,
        "walBytes": wal_bytes,
        "storeMb": mb(store_bytes),
        "rssMb": { "beforeIndex": mb(rss_before), "afterIndex": mb(rss_after_index), "peakAfterIndex": mb(peak_after_index), "peakAfterSearches": mb(peak_final) },
        "queries": { "n": total_ms.len(), "failed": failed, "prepareMs": stats(&mut prepare_ms), "rankMs": stats(&mut rank_ms), "totalMs": stats(&mut total_ms) },
    });
    drop(mock);
    let _ = std::fs::remove_dir_all(&root);
    Ok(result)
}
