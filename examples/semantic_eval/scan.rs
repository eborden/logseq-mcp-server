//! How long the store's brute-force cosine scan takes as the index grows, with random unit vectors and made-up chunk text of about the length of a
//! real chunk (about 500 characters of 4,000 pseudo-words, a few of them common), so the store's size and the keyword search's time are realistic.
//! It answers "is a scan fast enough, so no vector extension is needed" at sizes past the synthetic graph's, up to the store's own cap.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use logseq_mcp_server::edn::BlockUuid;
use logseq_mcp_server::semantic::chunker::CHUNKER_VERSION;
use logseq_mcp_server::semantic::embedder::EmbedderIdentity;
use logseq_mcp_server::semantic::hash::hash_text;
use logseq_mcp_server::semantic::store::{Chunk, GraphId, IndexPath, IndexReader, IndexWriter, Manifest, PageLabel, PageRecord, PageSignal, PageUuid, WriterOptions};
use serde_json::{Value, json};

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0
    }
}

/// The pseudo-words chunks are made of: 4,000 of 3 to 8 letters, made once.
fn vocabulary(rng: &mut Lcg) -> Vec<String> {
    (0..4000)
        .map(|_| {
            let length = 3 + (((rng.next() + 1.0) * 2.5) as usize).min(5);
            (0..length).map(|_| (b'a' + (((rng.next() + 1.0) * 13.0) as u8).min(25)) as char).collect()
        })
        .collect()
}

/// About 520 characters of words from `words`, the lower ones much more often than the higher (so a few words are common, as in prose).
fn chunk_text(rng: &mut Lcg, words: &[String]) -> String {
    let mut text = String::new();
    while text.len() < 520 {
        let u = (rng.next() + 1.0) / 2.0;
        let word = &words[((u * u * u) * words.len() as f32) as usize % words.len()];
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(word);
    }
    text
}

fn uuid(page: usize, block: usize) -> String {
    format!("{page:08x}-0000-4000-8000-{block:012x}")
}

fn percentile(values: &mut [f64], p: f64) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values[((values.len() as f64 - 1.0) * p).round() as usize]
}

pub fn run(sizes: &[usize], dimension: usize) -> Result<Value, String> {
    let mut rows = Vec::new();
    for &size in sizes {
        let dir: PathBuf = std::env::temp_dir().join(format!("semantic-eval-scan-{}-{size}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = IndexPath::parse(&dir.join("semantic-index.sqlite"), &[]).map_err(|e| format!("{e:?}"))?;
        let identity = EmbedderIdentity {
            name: "scan".into(),
            digest: String::new(),
            dimension: std::num::NonZeroUsize::new(dimension).ok_or("dimension")?,
            query_prefix: String::new(),
            document_prefix: String::new(),
        };
        let manifest = Manifest { embedder: identity, chunker_version: CHUNKER_VERSION, graph: GraphId::parse("scan").map_err(|e| e.to_string())? };
        let (writer, _) = IndexWriter::open(&path, &manifest, &WriterOptions::default()).map_err(|e| e.to_string())?;
        let mut rng = Lcg(0x5eed);
        let words = vocabulary(&mut rng);
        let started = Instant::now();
        let per_page = 500;
        let mut made = 0;
        let mut page = 0;
        while made < size {
            page += 1;
            let count = per_page.min(size - made);
            let mut chunks = Vec::with_capacity(count);
            for block in 0..count {
                let text = format!("{page} {block} {}", chunk_text(&mut rng, &words));
                let vector: Vec<f32> = (0..dimension).map(|_| rng.next()).collect();
                chunks.push(Chunk::new(BlockUuid::parse(&uuid(page, block + 1)).map_err(|e| e.to_string())?, hash_text(&text), &text, vector).map_err(|e| e.to_string())?);
            }
            let record = PageRecord::new(PageUuid::parse(&uuid(page, 0)).map_err(|e| e.to_string())?, PageLabel::new(&format!("page {page}")).map_err(|e| e.to_string())?, PageSignal::parse("scan").map_err(|e| e.to_string())?, hash_text(&format!("page {page}")), chunks)
                .map_err(|e| e.to_string())?;
            writer.replace_page(&record).map_err(|e| e.to_string())?;
            made += count;
        }
        let write_seconds = started.elapsed().as_secs_f64();
        let reader = IndexReader::open(&path, &manifest, Duration::from_secs(5)).map_err(|e| e.to_string())?;
        let (mut scans, mut keywords) = (Vec::new(), Vec::new());
        let mut complete = true;
        for round in 0..22 {
            let query: Vec<f32> = (0..dimension).map(|_| rng.next()).collect();
            let started = Instant::now();
            let top = reader.top_k(&query, 200, None).map_err(|e| e.to_string())?;
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            complete &= top.complete;
            let started = Instant::now();
            reader.keywords(&words[..4].join(" "), 200).map_err(|e| e.to_string())?;
            let fts = started.elapsed().as_secs_f64() * 1000.0;
            if round >= 2 {
                scans.push(elapsed);
                keywords.push(fts);
            }
        }
        let bytes: u64 = std::fs::read_dir(&dir).map(|e| e.filter_map(Result::ok).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0);
        rows.push(json!({
            "chunks": size, "dimension": dimension, "complete": complete,
            "scanMsP50": (percentile(&mut scans.clone(), 0.5) * 10.0).round() / 10.0, "scanMsP95": (percentile(&mut scans, 0.95) * 10.0).round() / 10.0,
            "ftsMsP50": (percentile(&mut keywords, 0.5) * 10.0).round() / 10.0,
            "storeMb": (bytes as f64 / 1_048_576.0 * 10.0).round() / 10.0, "writeSeconds": (write_seconds * 10.0).round() / 10.0,
        }));
        drop(reader);
        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("scan {size} chunks at {dimension} dimensions done");
    }
    Ok(json!(rows))
}
