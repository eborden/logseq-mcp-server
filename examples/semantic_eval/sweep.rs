//! The retrieval sweep: for each graph and its cases, each chunk size and breadcrumb setting, chunk with the server's chunker, embed with the
//! model (through a disk cache), write the index with the server's store, and rank every case three ways: literal `text`, vector only
//! (the store's brute-force cosine), and vector plus FTS5 keywords fused by reciprocal rank.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use logseq_mcp_server::semantic::chunker::{CHUNKER_VERSION, Chunk as TextChunk, ChunkOptions, chunk_page_with};
use logseq_mcp_server::semantic::embedder::Embedder;
use logseq_mcp_server::semantic::fusion::RRF_K;
use logseq_mcp_server::semantic::hash::hash_text;
use logseq_mcp_server::semantic::store::{Chunk, GraphId, IndexPath, IndexReader, IndexWriter, Manifest, PageLabel, PageRecord, PageSignal, PageUuid, WriterOptions};
use serde_json::{Value, json};

use crate::cache::CachedEmbedder;
use crate::corpus::{Case, Corpus};
use crate::score::{Item, Report, fuse};

pub struct EvalSet {
    pub name: String,
    pub corpus: Corpus,
    pub cases: Vec<Case>,
}

pub struct Matrix {
    pub targets: Vec<usize>,
    pub breadcrumbs: Vec<bool>,
}

/// The same temp directory names as the server's tests use, never inside the repository.
fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("semantic-eval-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

/// The size of the index file alone: SQLite's write-ahead log next to it is scratch the store leaves for the next checkpoint, not the index.
fn file_bytes(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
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

pub fn literal_report(set: &EvalSet) -> Report {
    let blocks = set.corpus.blocks();
    let mut report = Report::default();
    for case in &set.cases {
        let needle = case.query.to_lowercase();
        // `find_blocks` with `text`: a case-insensitive substring of the block's content, newest first. Later in the file is newer.
        let list: Vec<Item> = blocks
            .iter()
            .rev()
            .filter(|(_, block)| block.content.to_lowercase().contains(&needle))
            .map(|(page, block)| Item { page: set.corpus.pages[*page].page.name.clone(), text: block.content.clone() })
            .collect();
        report.add(case, &list);
    }
    report
}

pub async fn run_config<E: Embedder + Sync>(embedder: &CachedEmbedder<E>, set: &EvalSet, options: ChunkOptions) -> Result<Value, String> {
    // ---- chunk ----
    let started = Instant::now();
    let per_page: Vec<Vec<TextChunk>> = set.corpus.pages.iter().map(|page| chunk_page_with(&page.page, options)).collect();
    let chunk_seconds = started.elapsed().as_secs_f64();
    let texts: Vec<String> = per_page.iter().flatten().map(|chunk| chunk.text.clone()).collect();
    let total_chars: usize = texts.iter().map(|t| t.chars().count()).sum();
    let max_chars = texts.iter().map(|t| t.chars().count()).max().unwrap_or(0);

    // ---- embed ----
    let before = embedder.stats();
    let started = Instant::now();
    let vectors = embedder.embed_documents(&texts).await.map_err(|e| format!("embedding the chunks: {e}"))?;
    let embed_wall = started.elapsed().as_secs_f64();
    let after = embedder.stats();
    let new_texts = after.misses - before.misses;

    // ---- index ----
    let dir = scratch(&format!("{}-{}-{}", set.name, options.target_chars, options.breadcrumb));
    let path = IndexPath::parse(&dir.join("semantic-index.sqlite"), &[]).map_err(|e| format!("{e:?}"))?;
    let manifest = Manifest { embedder: embedder.identity(), chunker_version: CHUNKER_VERSION, graph: GraphId::parse("semantic-eval").map_err(|e| e.to_string())? };
    let (writer, _) = IndexWriter::open(&path, &manifest, &WriterOptions::default()).map_err(|e| e.to_string())?;
    let started = Instant::now();
    // (block uuid, hash) to the page and body of the chunk, for the keyword hits, which carry no text
    let mut known: HashMap<String, (usize, String)> = HashMap::new();
    let mut at = 0;
    for (page_index, (page, chunks)) in set.corpus.pages.iter().zip(&per_page).enumerate() {
        let mut stored = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let hash = hash_text(&chunk.text);
            let body = if options.breadcrumb { chunk.text.split_once('\n').map_or(chunk.text.as_str(), |(_, rest)| rest) } else { chunk.text.as_str() };
            known.insert(format!("{}|{}", chunk.block_uuid.as_str(), hash.as_str()), (page_index, body.to_owned()));
            stored.push(Chunk::new(chunk.block_uuid.clone(), hash, &chunk.text, vectors[at].clone()).map_err(|e| e.to_string())?);
            at += 1;
        }
        let record = PageRecord::new(PageUuid::parse(&page.uuid).map_err(|e| e.to_string())?, PageLabel::new(&page.page.name).map_err(|e| e.to_string())?, PageSignal::parse("eval").map_err(|e| e.to_string())?, hash_text(&page.page.name), stored)
            .map_err(|e| e.to_string())?;
        writer.replace_page(&record).map_err(|e| e.to_string())?;
    }
    let write_seconds = started.elapsed().as_secs_f64();
    let reader = IndexReader::open(&path, &manifest, std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;

    // ---- rank ----
    let (mut vector, mut fusion, mut fusion_heavy, mut keyword_only) = (Report::default(), Report::default(), Report::default(), Report::default());
    let (mut fusion_top3, mut fusion_all) = (Report::default(), Report::default());
    let (mut scan_ms, mut fts_ms) = (Vec::new(), Vec::new());
    let item_of = |key: &str| -> Item {
        let (page, body) = &known[key];
        Item { page: set.corpus.pages[*page].page.name.clone(), text: body.clone() }
    };
    let dedupe = |keys: &[String]| -> Vec<Item> {
        let mut seen = std::collections::HashSet::new();
        keys.iter().filter(|key| seen.insert(key.split('|').next().unwrap_or("").to_owned())).map(|key| item_of(key)).collect()
    };
    for case in &set.cases {
        let query = embedder.embed_query(&case.query).await.map_err(|e| format!("embedding a query: {e}"))?;
        let started = Instant::now();
        let top = reader.top_k(&query, 200, None).map_err(|e| e.to_string())?;
        scan_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        let started = Instant::now();
        let words = reader.keywords(&case.query, 200).map_err(|e| e.to_string())?;
        fts_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        let vector_keys: Vec<String> = top.hits.iter().map(|hit| format!("{}|{}", hit.block.as_str(), hit.hash.as_str())).collect();
        let keyword_keys: Vec<String> = words.hits.iter().map(|hit| format!("{}|{}", hit.block.as_str(), hit.hash.as_str())).collect();
        vector.add(case, &dedupe(&vector_keys));
        keyword_only.add(case, &dedupe(&keyword_keys));
        fusion.add(case, &dedupe(&fuse(&[vector_keys.clone(), keyword_keys.clone()], RRF_K)));
        // only the best few keyword hits join the fusion, so a query's common words cannot crowd the vector list
        fusion_top3.add(case, &dedupe(&fuse(&[vector_keys.clone(), keyword_keys.iter().take(3).cloned().collect()], RRF_K)));
        // what the server ships: the chunks that hold every word of the query, fused with the nearest (`Ready::rank_blocks`)
        fusion_all.add(case, &dedupe(&shipped_ranking(&reader, &vector_keys, &case.query)?));
        fusion_heavy.add(case, &dedupe(&fuse(&[vector_keys.clone(), vector_keys, keyword_keys], RRF_K)));
    }
    let coverage = reader.coverage().map_err(|e| e.to_string())?;
    let store_bytes = file_bytes(path.as_path());
    drop(reader);
    drop(writer);
    let _ = std::fs::remove_dir_all(&dir);

    Ok(json!({
        "target": options.target_chars,
        "breadcrumb": options.breadcrumb,
        "chunks": coverage.chunks,
        "avgChunkChars": round(total_chars as f64 / texts.len().max(1) as f64, 0),
        "maxChunkChars": max_chars,
        "storeBytes": store_bytes,
        "chunkSeconds": round(chunk_seconds, 3),
        "newTextsEmbedded": new_texts,
        "embedSeconds": round(embed_wall, 1),
        "writeSeconds": round(write_seconds, 2),
        "scanMsP50": round(percentile(&mut scan_ms.clone(), 0.5), 2),
        "scanMsP95": round(percentile(&mut scan_ms, 0.95), 2),
        "ftsMsP50": round(percentile(&mut fts_ms.clone(), 0.5), 2),
        "vector": vector.to_json(),
        "keywordsOnly": keyword_only.to_json(),
        "fusion": fusion.to_json(),
        "fusionVectorWeight2": fusion_heavy.to_json(),
        "fusionKeywordsTop3": fusion_top3.to_json(),
        "fusionEveryWord": fusion_all.to_json(),
    }))
}

pub async fn run_model<E: Embedder + Sync>(embedder: &CachedEmbedder<E>, sets: &[EvalSet], matrix: &Matrix) -> Result<Value, String> {
    let identity = embedder.identity();
    let mut out_sets = serde_json::Map::new();
    for set in sets {
        eprintln!("set {}: {} pages, {} blocks, {} cases", set.name, set.corpus.pages.len(), set.corpus.block_count(), set.cases.len());
        let mut configs = Vec::new();
        for &target in &matrix.targets {
            for &breadcrumb in &matrix.breadcrumbs {
                eprintln!("  config target {target} breadcrumb {breadcrumb}");
                configs.push(run_config(embedder, set, ChunkOptions { target_chars: target, breadcrumb }).await?);
            }
        }
        out_sets.insert(
            set.name.clone(),
            json!({
                "pages": set.corpus.pages.len(), "blocks": set.corpus.block_count(), "cases": set.cases.len(),
                "literal": literal_report(set).to_json(), "configs": configs,
            }),
        );
    }
    Ok(json!({
        "model": identity.name, "digest": identity.digest, "dimension": identity.dimension.get(),
        "queryPrefix": identity.query_prefix, "documentPrefix": identity.document_prefix,
        "sets": Value::Object(out_sets),
    }))
}

/// The chunk keys (`block|hash`) of the ranking the server ships, in order: the nearest chunks `vector_keys` fused with the chunks that hold every
/// word of `query`, at most 200. It is the harness's copy of `Ready::rank_blocks` (which needs a running search to be called), so a test holds the two
/// to the same order (`tests.rs`), and the recall figures are from this copy while the latency figures are from the shipped function.
pub fn shipped_ranking(reader: &IndexReader, vector_keys: &[String], query: &str) -> Result<Vec<String>, String> {
    let every_word: Vec<String> = reader.keywords_every_word(query, 200).map_err(|e| e.to_string())?.hits.iter().map(|hit| format!("{}|{}", hit.block.as_str(), hit.hash.as_str())).collect();
    let fused = if every_word.is_empty() { vector_keys.to_vec() } else { fuse(&[vector_keys.to_vec(), every_word], RRF_K) };
    Ok(fused.into_iter().take(200).collect())
}
