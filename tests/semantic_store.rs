//! The semantic index store (#786, ADR-0040): schema, manifest, single writer, read-only handle and the path guard.
//! Every test uses a scratch directory and the fake embedder. No LogSeq, no network, no model, and no data from any graph:
//! the pages and words here are made up.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use logseq_mcp_server::dates::Clock;
use logseq_mcp_server::edn::BlockUuid;
use logseq_mcp_server::env::Env;
use logseq_mcp_server::semantic::embedder::{Embedder, EmbedderIdentity, FakeEmbedder};
use logseq_mcp_server::semantic::store::{
    Chunk, ContentHash, GraphId, IndexPath, IndexReader, IndexWriter, Inspection, inspect, MAX_CANDIDATE_BLOCKS, MAX_CANDIDATE_PAGES, MAX_REKEYED_PAGES, MAX_TOP_K, MAX_TOUCHED_PAGES, Manifest, ManifestField, OpenOutcome, PageLabel, PageRecord, PageSignal,
    PageUuid, PathRefusal, RebuildReason, SCHEMA_VERSION, StoreError, WriterOptions, default_index_path,
};
use rusqlite::Connection;

const DIMENSION: usize = 64;
const BUSY: Duration = Duration::from_secs(5);

// ---- helpers ----

/// A scratch directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!("logseq-mcp-store-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path.canonicalize().unwrap())
    }

    fn dir(&self) -> &Path {
        &self.0
    }

    fn index(&self) -> IndexPath {
        IndexPath::parse(&self.0.join("config").join("semantic-index.sqlite"), &[]).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn embedder() -> FakeEmbedder {
    FakeEmbedder::new(NonZeroUsize::new(DIMENSION).unwrap())
}

fn manifest_of(identity: EmbedderIdentity, chunker_version: u32, graph: &str) -> Manifest {
    Manifest { embedder: identity, chunker_version, graph: GraphId::parse(graph).unwrap() }
}

fn manifest() -> Manifest {
    manifest_of(embedder().identity(), 1, "graph alpha")
}

fn open(scratch: &Scratch, manifest: &Manifest) -> (IndexWriter, OpenOutcome) {
    IndexWriter::open(&scratch.index(), manifest, &WriterOptions::default()).unwrap()
}

fn uuid(kind: u32, n: u32) -> String {
    format!("{kind:08x}-0000-4000-8000-{n:012x}")
}

fn page_uuid(n: u32) -> PageUuid {
    PageUuid::parse(&uuid(1, n)).unwrap()
}

fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// A page whose chunks are `(block number, text)`, embedded with the fake.
async fn record(page: u32, signal: &str, chunks: &[(u32, &str)]) -> PageRecord {
    let e = embedder();
    let texts: Vec<String> = chunks.iter().map(|(_, text)| (*text).to_owned()).collect();
    let vectors = if texts.is_empty() { Vec::new() } else { e.embed_documents(&texts).await.unwrap() };
    let chunks = chunks
        .iter()
        .zip(vectors)
        .map(|((block, text), vector)| {
            Chunk::new(BlockUuid::parse(&uuid(2, *block)).unwrap(), ContentHash::parse(&format!("{:016x}", fnv(text))).unwrap(), text, vector).unwrap()
        })
        .collect();
    PageRecord::new(page_uuid(page), PageLabel::new(&format!("Made Up Page {page}")).unwrap(), PageSignal::parse(signal).unwrap(), ContentHash::parse(&format!("{:016x}", fnv(signal))).unwrap(), chunks).unwrap()
}

async fn query(text: &str) -> Vec<f32> {
    embedder().embed_query(text).await.unwrap()
}

/// Everything the index holds, as a raw read: the chunk rows (without the row id) and the page rows without the time they were written.
fn dump(scratch: &Scratch) -> (Vec<(String, String, String, String, Vec<u8>)>, Vec<(String, String, String, i64)>) {
    let connection = Connection::open(scratch.index().as_path()).unwrap();
    let chunks = connection
        .prepare("SELECT block_uuid, content_hash, page_uuid, text, vector FROM chunk ORDER BY block_uuid, content_hash")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let pages = connection
        .prepare("SELECT page_uuid, signal, content_hash, chunk_count FROM page ORDER BY page_uuid")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    (chunks, pages)
}

/// The full-text index's own tables, as bytes: they change when a chunk's text is written to it and not otherwise.
fn full_text_index(scratch: &Scratch) -> Vec<(String, i64, Vec<u8>)> {
    let connection = Connection::open(scratch.index().as_path()).unwrap();
    let mut rows = Vec::new();
    for table in ["chunk_fts_data", "chunk_fts_docsize", "chunk_fts_idx"] {
        let column = if table == "chunk_fts_idx" { "segid" } else { "id" };
        let mut statement = connection.prepare(&format!("SELECT {column}, 0, CAST({} AS BLOB) FROM {table} ORDER BY 1, 2", if table == "chunk_fts_data" { "block" } else if table == "chunk_fts_docsize" { "sz" } else { "term" })).unwrap();
        rows.extend(statement.query_map([], |row| Ok((table.to_owned(), row.get::<_, i64>(0).unwrap_or(0), row.get::<_, Vec<u8>>(2).unwrap_or_default()))).unwrap().map(Result::unwrap));
    }
    rows
}

fn fts_is_consistent(scratch: &Scratch) {
    let connection = Connection::open(scratch.index().as_path()).unwrap();
    connection.execute("INSERT INTO chunk_fts (chunk_fts) VALUES ('integrity-check')", []).expect("the full-text index matches the chunk table");
}

const APPLE_PAGE: &[(u32, &str)] = &[(1, "apples grow on trees in the orchard"), (2, "an apple a day keeps the doctor away")];
const BOAT_PAGE: &[(u32, &str)] = &[(3, "the boat sailed across the harbour at dawn")];
const MATH_PAGE: &[(u32, &str)] = &[(4, "prime numbers have exactly two divisors"), (5, "the square root of sixteen is four")];

// ---- empty store, ranking and keywords ----

#[tokio::test]
async fn an_empty_store_has_nothing_and_says_so() {
    let scratch = Scratch::new();
    let (writer, outcome) = open(&scratch, &manifest());
    assert_eq!(outcome, OpenOutcome::Created);
    assert!(writer.indexed_pages().unwrap().is_empty());
    let coverage = writer.coverage().unwrap();
    assert_eq!((coverage.pages, coverage.chunks, coverage.last_reconciled_ms), (0, 0, None));

    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    let top = reader.top_k(&query("apples").await, 5, None).unwrap();
    assert_eq!((top.hits.len(), top.scanned, top.complete), (0, 0, true));
    let keywords = reader.keywords("apples", 5).unwrap();
    assert_eq!((keywords.hits.len(), keywords.words_ignored), (0, 0));
}

#[tokio::test]
async fn a_search_ranks_the_nearest_chunk_first_and_a_keyword_search_finds_the_words() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    for (page, signal, chunks) in [(1, "s1", APPLE_PAGE), (2, "s2", BOAT_PAGE), (3, "s3", MATH_PAGE)] {
        writer.replace_page(&record(page, signal, chunks).await).unwrap();
    }
    writer.mark_reconciled().unwrap();
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();

    let top = reader.top_k(&query("an apple a day keeps the doctor away").await, 3, None).unwrap();
    assert_eq!(top.hits.len(), 3);
    assert!(top.complete);
    assert_eq!(top.scanned, 5);
    assert_eq!(top.hits[0].text, "an apple a day keeps the doctor away");
    assert_eq!(top.hits[0].page, page_uuid(1));
    assert!((top.hits[0].score - 1.0).abs() < 1e-2, "{}", top.hits[0].score);
    assert!(top.hits.windows(2).all(|pair| pair[0].score >= pair[1].score));

    // Limited to one page, only that page's chunks are compared.
    let only_boats = reader.top_k(&query("apples").await, 5, Some(&[page_uuid(2)])).unwrap();
    assert_eq!((only_boats.hits.len(), only_boats.scanned), (1, 1));
    assert_eq!(only_boats.hits[0].page, page_uuid(2));

    let found = reader.keywords("harbour sailed", 10).unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].page, page_uuid(2));
    // Quote marks and operators in the query are words, not syntax.
    assert_eq!(reader.keywords("\"harbour\" AND (NOT", 10).unwrap().hits.len(), 1);
    assert_eq!(reader.keywords("!!! ...", 10).unwrap().hits.len(), 0);

    let coverage = reader.coverage().unwrap();
    assert_eq!((coverage.pages, coverage.chunks), (3, 5));
    assert!(coverage.last_reconciled_ms.is_some());
    assert_eq!(writer.indexed_pages().unwrap().len(), 3);
    assert_eq!(reader.indexed_pages().unwrap()[0].signal.as_str(), "s1");
}

#[tokio::test]
async fn a_search_limited_to_blocks_compares_only_the_chunks_anchored_at_them_and_refuses_too_many() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    for (page, signal, chunks) in [(1, "s1", APPLE_PAGE), (2, "s2", BOAT_PAGE), (3, "s3", MATH_PAGE)] {
        writer.replace_page(&record(page, signal, chunks).await).unwrap();
    }
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    let block = |n: u32| BlockUuid::parse(&uuid(2, n)).unwrap();
    let q = query("an apple a day keeps the doctor away").await;

    // Blocks 3 (a boat) and 5 (a number) only: the apple chunk, the nearest of all, is not a candidate and never appears.
    let top = reader.top_k_in_blocks(&q, 10, &[block(3), block(5)]).unwrap();
    let blocks: Vec<&str> = top.hits.iter().map(|hit| hit.block.as_str()).collect();
    assert_eq!(top.hits.len(), 2);
    assert!(blocks.contains(&block(3).as_str()) && blocks.contains(&block(5).as_str()) && !blocks.contains(&block(2).as_str()));
    assert_eq!((top.scanned, top.complete), (2, true), "the candidate chunks are what is counted");
    // A block with no chunk is not an answer, and no list is no hit and no scan
    assert_eq!(reader.top_k_in_blocks(&q, 10, &[block(99)]).unwrap().hits.len(), 0);
    let none = reader.top_k_in_blocks(&q, 10, &[]).unwrap();
    assert_eq!((none.hits.len(), none.scanned, none.complete), (0, 0, true));
    // The async form is the same search
    let again = reader.top_k_in_blocks_within(BUSY, q.clone(), 10, vec![block(3), block(5)]).await.unwrap();
    assert_eq!(again, top);
    // More blocks than the bound is an error and not a cut list
    let too_many: Vec<BlockUuid> = (0..=MAX_CANDIDATE_BLOCKS as u32).map(block).collect();
    assert!(matches!(reader.top_k_in_blocks(&q, 1, &too_many), Err(StoreError::TooLarge(_))));
}

#[tokio::test]
async fn the_bounds_on_a_search_refuse_instead_of_cutting() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s", BOAT_PAGE).await).unwrap();
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    let q = query("boat").await;
    assert!(matches!(reader.top_k(&q, 0, None), Err(StoreError::Invalid(_))));
    assert!(matches!(reader.top_k(&q, MAX_TOP_K + 1, None), Err(StoreError::Invalid(_))));
    assert!(matches!(reader.top_k(&q[..3], 1, None), Err(StoreError::Invalid(_))));
    assert!(matches!(reader.top_k(&vec![0.0; DIMENSION], 1, None), Err(StoreError::Invalid(_))));
    let mut nan = q.clone();
    nan[0] = f32::NAN;
    assert!(matches!(reader.top_k(&nan, 1, None), Err(StoreError::Invalid(_))));
    let too_many: Vec<PageUuid> = (0..=MAX_CANDIDATE_PAGES as u32).map(page_uuid).collect();
    assert!(matches!(reader.top_k(&q, 1, Some(&too_many)), Err(StoreError::TooLarge(_))));
    assert!(matches!(reader.keywords("boat", 0), Err(StoreError::Invalid(_))));
    // A query of 40 distinct words searches 32 and says that eight were left out.
    let long = (0..40).map(|i| format!("word{i}")).collect::<Vec<_>>().join(" ");
    assert_eq!(reader.keywords(&long, 5).unwrap().words_ignored, 8);
    // A word over 64 characters can match no token, so it is left out and counted, and the rest of the query still searches.
    let with_long_word = format!("boat {}", "x".repeat(65));
    let found = reader.keywords(&with_long_word, 5).unwrap();
    assert_eq!((found.hits.len(), found.words_ignored), (1, 1));
}

#[tokio::test]
async fn the_chunks_that_hold_every_word_are_a_narrower_search_than_the_keywords() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    for (page, signal, chunks) in [(1, "s1", APPLE_PAGE), (2, "s2", BOAT_PAGE), (3, "s3", MATH_PAGE)] {
        writer.replace_page(&record(page, signal, chunks).await).unwrap();
    }
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();

    // some of the words in a chunk is a keyword match and not an every-word one
    assert_eq!(reader.keywords("apple boat", 10).unwrap().hits.len(), 2);
    assert_eq!(reader.keywords_every_word("apple boat", 10).unwrap().hits.len(), 0);
    let found = reader.keywords_every_word("sailed the HARBOUR", 10).unwrap();
    assert_eq!((found.hits.len(), found.words_ignored), (1, 0));
    assert_eq!(found.hits[0].page, page_uuid(2));
    // the words are quoted as for the keywords: an operator is a word the chunk must hold
    assert_eq!(reader.keywords("\"harbour\" AND (NOT", 10).unwrap().hits.len(), 1);
    assert_eq!(reader.keywords_every_word("\"harbour\" AND (NOT", 10).unwrap().hits.len(), 0);
    assert_eq!(reader.keywords_every_word("!!! ...", 10).unwrap().hits.len(), 0);
    assert!(matches!(reader.keywords_every_word("boat", 0), Err(StoreError::Invalid(_))));
    // a query some of whose words could not be looked for holds no "every word": it matches nothing and says how many were left out
    let long = (0..40).map(|i| format!("word{i}")).collect::<Vec<_>>().join(" ");
    let found = reader.keywords_every_word(&long, 5).unwrap();
    assert_eq!((found.hits.len(), found.words_ignored), (0, 8));
    let found = reader.keywords_every_word(&format!("boat {}", "x".repeat(65)), 5).unwrap();
    assert_eq!((found.hits.len(), found.words_ignored), (0, 1));
}

#[tokio::test]
async fn a_page_with_a_vector_that_does_not_fit_is_refused_before_anything_is_written() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    let good = record(1, "s", BOAT_PAGE).await;
    writer.replace_page(&good).unwrap();
    let bad_length = PageRecord::new(
        page_uuid(1),
        PageLabel::new("made up page 1").unwrap(),
        PageSignal::parse("s2").unwrap(),
        ContentHash::parse("0123456789abcdef").unwrap(),
        vec![Chunk::new(BlockUuid::parse(&uuid(2, 9)).unwrap(), ContentHash::parse("0123456789abcdef").unwrap(), "text", vec![1.0; DIMENSION - 1]).unwrap()],
    )
    .unwrap();
    assert!(matches!(writer.replace_page(&bad_length), Err(StoreError::Invalid(_))));
    let zero = PageRecord::new(
        page_uuid(1),
        PageLabel::new("made up page 1").unwrap(),
        PageSignal::parse("s2").unwrap(),
        ContentHash::parse("0123456789abcdef").unwrap(),
        vec![Chunk::new(BlockUuid::parse(&uuid(2, 9)).unwrap(), ContentHash::parse("0123456789abcdef").unwrap(), "text", vec![0.0; DIMENSION]).unwrap()],
    )
    .unwrap();
    assert!(matches!(writer.replace_page(&zero), Err(StoreError::Invalid(_))));
    // The page is as it was.
    assert_eq!(writer.indexed_pages().unwrap()[0].signal.as_str(), "s");
    assert_eq!(writer.coverage().unwrap().chunks, 1);
}

#[test]
fn the_values_that_go_in_are_parsed_at_the_boundary() {
    assert!(PageUuid::parse("not a uuid").is_err());
    assert!(ContentHash::parse("xyz").is_err());
    assert!(ContentHash::parse("0123456789ABCDEF").unwrap().as_str() == "0123456789abcdef");
    assert!(PageSignal::parse("line\nbreak").is_err());
    assert!(GraphId::parse("  ").is_err());
    assert!(GraphId::parse(&"x".repeat(1025)).is_err());
    let block = BlockUuid::parse(&uuid(2, 1)).unwrap();
    let hash = ContentHash::parse("0123456789abcdef").unwrap();
    assert!(Chunk::new(block.clone(), hash.clone(), "   ", vec![1.0]).is_err());
    assert!(Chunk::new(block.clone(), hash.clone(), &"x".repeat(32 * 1024 + 1), vec![1.0]).is_err());
    let chunk = Chunk::new(block, hash.clone(), "text", vec![1.0]).unwrap();
    // Too many chunks is refused, and a repeated block and hash is kept once.
    let page = page_uuid(1);
    let label = PageLabel::new("Made Up").unwrap();
    assert_eq!(label.as_str(), "made up", "a name is kept lowercase, as PageName makes it");
    assert!(PageLabel::new("   ").is_err() && PageLabel::new("").is_err());
    assert!(PageLabel::new(&"x".repeat(1024)).is_ok() && PageLabel::new(&"x".repeat(1025)).is_err());
    let signal = PageSignal::parse("s").unwrap();
    assert!(PageRecord::new(page.clone(), label.clone(), signal.clone(), hash.clone(), vec![chunk.clone(); 2001]).is_err());
    assert_eq!(PageRecord::new(page, label, signal, hash, vec![chunk.clone(), chunk]).unwrap().page().as_str(), uuid(1, 1));
}

// ---- idempotency and transactions ----

#[tokio::test]
async fn debug_output_of_a_chunk_a_page_and_a_hit_never_holds_the_text() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    let page = record(1, "s", BOAT_PAGE).await;
    writer.replace_page(&page).unwrap();
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    let hits = reader.top_k(&query("boat").await, 1, None).unwrap();
    assert_eq!(hits.hits.len(), 1);
    for shown in [format!("{page:?}"), format!("{hits:?}"), format!("{:?}", hits.hits[0])] {
        assert!(!shown.contains("harbour"), "{shown}");
        assert!(shown.contains("redacted"), "{shown}");
    }
}

#[tokio::test]
async fn replacing_a_page_again_with_the_same_record_leaves_the_same_state() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    let apples = record(1, "s1", APPLE_PAGE).await;
    writer.replace_page(&apples).unwrap();
    writer.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap();
    let before = dump(&scratch);
    writer.replace_page(&apples).unwrap();
    writer.replace_page(&apples).unwrap();
    assert_eq!(dump(&scratch), before);
    fts_is_consistent(&scratch);
    // The keyword index holds each chunk once.
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    assert_eq!(reader.keywords("orchard", 10).unwrap().hits.len(), 1);
}

#[tokio::test]
async fn a_replaced_page_drops_the_chunks_it_no_longer_has_and_keeps_the_rest() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    writer.replace_page(&record(1, "s2", &[(2, "an apple a day keeps the doctor away"), (6, "pears are green")]).await).unwrap();
    let (chunks, pages) = dump(&scratch);
    let texts: Vec<&str> = chunks.iter().map(|c| c.3.as_str()).collect();
    assert_eq!(texts.len(), 2);
    assert!(texts.contains(&"pears are green") && texts.contains(&"an apple a day keeps the doctor away"));
    assert_eq!((pages.len(), pages[0].1.as_str(), pages[0].3), (1, "s2", 2));
    fts_is_consistent(&scratch);
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    assert!(reader.keywords("orchard", 10).unwrap().hits.is_empty());
    assert_eq!(reader.keywords("pears", 10).unwrap().hits.len(), 1);
}

#[tokio::test]
async fn a_page_can_be_emptied_and_removed() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    writer.replace_page(&record(1, "s2", &[]).await).unwrap();
    assert_eq!((writer.coverage().unwrap().pages, writer.coverage().unwrap().chunks), (1, 0));
    assert!(writer.remove_page(&page_uuid(1)).unwrap());
    assert!(!writer.remove_page(&page_uuid(1)).unwrap());
    assert_eq!(writer.coverage().unwrap().pages, 0);
    fts_is_consistent(&scratch);
}

/// A failure after the page's stale chunks were deleted and before its new chunks were all in leaves the old page: the
/// failure is a trigger that aborts the insert of one chunk, made by another connection to the same file.
#[tokio::test]
async fn a_failure_midway_leaves_the_old_page() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "old", APPLE_PAGE).await).unwrap();
    let before = dump(&scratch);

    let saboteur = Connection::open(scratch.index().as_path()).unwrap();
    saboteur
        .execute_batch(&format!(
            "CREATE TRIGGER boom BEFORE INSERT ON chunk WHEN new.block_uuid = '{}' BEGIN SELECT RAISE(ABORT, 'simulated failure'); END",
            uuid(2, 8)
        ))
        .unwrap();
    // The new page keeps neither old chunk (so both are deleted first), inserts a good chunk, then fails on the second.
    let replacement = record(1, "new", &[(7, "fresh chunk one"), (8, "fresh chunk two")]).await;
    let error = writer.replace_page(&replacement).unwrap_err();
    assert!(matches!(error, StoreError::Sqlite(ref message) if message.contains("simulated failure")), "{error:?}");
    assert_eq!(dump(&scratch), before);
    fts_is_consistent(&scratch);

    // The writer is still a writer, and the page can be replaced once the failure is gone.
    saboteur.execute_batch("DROP TRIGGER boom").unwrap();
    writer.replace_page(&replacement).unwrap();
    assert_eq!(dump(&scratch).1[0].1, "new");
}

/// A process that dies in the middle of a transaction leaves the old page: another connection that begins, deletes and is dropped without a commit.
#[tokio::test]
async fn a_connection_that_vanishes_midway_leaves_the_old_page() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "old", APPLE_PAGE).await).unwrap();
    let before = dump(&scratch);
    {
        let dying = Connection::open(scratch.index().as_path()).unwrap();
        dying.execute_batch("BEGIN IMMEDIATE; DELETE FROM chunk WHERE page_uuid IS NOT NULL; DELETE FROM page;").unwrap();
    }
    assert_eq!(dump(&scratch), before);
    fts_is_consistent(&scratch);
    writer.replace_page(&record(1, "new", BOAT_PAGE).await).unwrap();
}

// ---- manifest ----

#[tokio::test]
async fn a_changed_manifest_empties_the_index_and_an_unchanged_one_keeps_it() {
    let base = embedder().identity();
    let changes: Vec<(ManifestField, Manifest)> = vec![
        (ManifestField::Model, manifest_of(EmbedderIdentity { name: "other-model".into(), ..base.clone() }, 1, "graph alpha")),
        (ManifestField::Digest, manifest_of(EmbedderIdentity { digest: "sha256:other".into(), ..base.clone() }, 1, "graph alpha")),
        (ManifestField::Dimension, manifest_of(EmbedderIdentity { dimension: NonZeroUsize::new(DIMENSION + 1).unwrap(), ..base.clone() }, 1, "graph alpha")),
        (ManifestField::QueryPrefix, manifest_of(EmbedderIdentity { query_prefix: "query: ".into(), ..base.clone() }, 1, "graph alpha")),
        (ManifestField::DocumentPrefix, manifest_of(EmbedderIdentity { document_prefix: "passage: ".into(), ..base.clone() }, 1, "graph alpha")),
        (ManifestField::ChunkerVersion, manifest_of(base.clone(), 2, "graph alpha")),
        (ManifestField::Graph, manifest_of(base.clone(), 1, "graph beta")),
    ];
    for (field, changed) in changes {
        let scratch = Scratch::new();
        {
            let (writer, _) = open(&scratch, &manifest());
            writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
        }
        {
            // The same manifest again keeps the pages.
            let (writer, outcome) = open(&scratch, &manifest());
            assert_eq!(outcome, OpenOutcome::Reused, "{field:?}");
            assert_eq!(writer.coverage().unwrap().pages, 1);
        }
        let (writer, outcome) = open(&scratch, &changed);
        assert_eq!(outcome, OpenOutcome::Rebuilt(RebuildReason::Changed(vec![field])), "{field:?}");
        let coverage = writer.coverage().unwrap();
        assert_eq!((coverage.pages, coverage.chunks), (0, 0), "{field:?}");
        assert_eq!(writer.manifest(), &changed);
        fts_is_consistent(&scratch);
        drop(writer);
        // And what was rebuilt is the new manifest's, so opening for it keeps it.
        assert_eq!(open(&scratch, &changed).1, OpenOutcome::Reused);
    }
}

#[tokio::test]
async fn a_reader_is_only_given_an_index_built_for_its_manifest() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let other_graph = manifest_of(embedder().identity(), 1, "graph beta");
    let other_model = manifest_of(EmbedderIdentity { name: "other-model".into(), digest: "d".into(), ..embedder().identity() }, 1, "graph alpha");
    assert_eq!(IndexReader::open(&scratch.index(), &other_graph, BUSY).err(), Some(StoreError::Mismatch(vec![ManifestField::Graph])));
    assert_eq!(IndexReader::open(&scratch.index(), &other_model, BUSY).err(), Some(StoreError::Mismatch(vec![ManifestField::Model, ManifestField::Digest])));

    // A reader that is open when the writer rebuilds for another graph is refused on its next call, and never ranks the new vectors.
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    assert_eq!(reader.coverage().unwrap().pages, 1);
    drop(writer);
    let (_rebuilt, outcome) = open(&scratch, &other_graph);
    assert!(matches!(outcome, OpenOutcome::Rebuilt(_)));
    assert_eq!(reader.coverage().unwrap_err(), StoreError::Mismatch(vec![ManifestField::Graph]));
    assert!(matches!(reader.top_k(&query("apples").await, 1, None), Err(StoreError::Mismatch(_))));
}

#[test]
fn an_error_about_a_mismatch_names_fields_and_never_a_value() {
    let message = StoreError::Mismatch(vec![ManifestField::Graph, ManifestField::Model]).to_string();
    assert_eq!(message, "the semantic index was built for another graph, model");
}

#[tokio::test]
async fn a_file_with_another_layout_or_a_damaged_manifest_is_emptied() {
    let scratch = Scratch::new();
    {
        let (writer, _) = open(&scratch, &manifest());
        writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    }
    Connection::open(scratch.index().as_path()).unwrap().pragma_update(None, "user_version", SCHEMA_VERSION + 1).unwrap();
    let (writer, outcome) = open(&scratch, &manifest());
    assert_eq!(outcome, OpenOutcome::Rebuilt(RebuildReason::SchemaVersion));
    assert_eq!(writer.coverage().unwrap().pages, 0);
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    drop(writer);

    Connection::open(scratch.index().as_path()).unwrap().execute("UPDATE meta SET graph_id = ''", []).unwrap();
    assert_eq!(IndexReader::open(&scratch.index(), &manifest(), BUSY).err(), Some(StoreError::ManifestUnreadable));
    let (writer, outcome) = open(&scratch, &manifest());
    assert_eq!(outcome, OpenOutcome::Rebuilt(RebuildReason::ManifestUnreadable));
    assert_eq!(writer.coverage().unwrap().pages, 0);

    // A reader of a file with a layout it doesn't know reads nothing.
    drop(writer);
    Connection::open(scratch.index().as_path()).unwrap().pragma_update(None, "user_version", SCHEMA_VERSION + 1).unwrap();
    assert_eq!(IndexReader::open(&scratch.index(), &manifest(), BUSY).err(), Some(StoreError::SchemaVersion));
}

#[test]
fn a_database_that_is_not_ours_is_left_exactly_as_it_was() {
    let scratch = Scratch::new();
    let index = scratch.index();
    std::fs::create_dir_all(index.as_path().parent().unwrap()).unwrap();
    {
        let other = Connection::open(index.as_path()).unwrap();
        other.execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT); INSERT INTO notes (body) VALUES ('keep me');").unwrap();
    }
    let before = std::fs::read(index.as_path()).unwrap();
    let error = IndexWriter::open(&index, &manifest(), &WriterOptions::default()).err();
    assert_eq!(error, Some(StoreError::NotAnIndex));
    assert_eq!(std::fs::read(index.as_path()).unwrap(), before, "not even the journal mode was changed");
    let body: String = Connection::open(index.as_path()).unwrap().query_row("SELECT body FROM notes", [], |row| row.get(0)).unwrap();
    assert_eq!(body, "keep me");

    // And a file that is not a database at all.
    let scratch = Scratch::new();
    let index = scratch.index();
    std::fs::create_dir_all(index.as_path().parent().unwrap()).unwrap();
    std::fs::write(index.as_path(), b"this is not a database, it is just some text in a file").unwrap();
    assert_eq!(IndexWriter::open(&index, &manifest(), &WriterOptions::default()).err(), Some(StoreError::NotAnIndex));
    assert_eq!(std::fs::read(index.as_path()).unwrap(), b"this is not a database, it is just some text in a file");
}

// ---- the lease ----

fn at(ms: i64) -> WriterOptions {
    WriterOptions { clock: Clock::Fixed(ms), lease_ttl: Duration::from_millis(30_000), ..WriterOptions::default() }
}

#[tokio::test]
async fn two_processes_cannot_both_be_writers() {
    let scratch = Scratch::new();
    let (first, _) = open(&scratch, &manifest());
    // The second is turned away, even with a manifest that would have emptied the index: a refused writer touches nothing.
    first.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let other_graph = manifest_of(embedder().identity(), 1, "graph beta");
    assert_eq!(IndexWriter::open(&scratch.index(), &manifest(), &WriterOptions::default()).err(), Some(StoreError::LeaseHeld));
    assert_eq!(IndexWriter::open(&scratch.index(), &other_graph, &WriterOptions::default()).err(), Some(StoreError::LeaseHeld));
    assert_eq!(first.coverage().unwrap().pages, 1);
    // It reads, as a server that can't write does.
    assert_eq!(IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap().coverage().unwrap().pages, 1);
    // The first still writes.
    first.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap();
    // When the first is done with it, the lease is free at once.
    drop(first);
    let (second, outcome) = open(&scratch, &manifest());
    assert_eq!(outcome, OpenOutcome::Reused);
    assert_eq!(second.coverage().unwrap().pages, 2);
}

#[tokio::test]
async fn a_lease_that_runs_out_passes_to_the_next_writer_and_the_old_one_stops() {
    let scratch = Scratch::new();
    let (first, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(1_000)).unwrap();
    first.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    // 29 seconds after the last write it is still held; at 31 it has run out.
    assert_eq!(IndexWriter::open(&scratch.index(), &manifest(), &at(1_000 + 29_999)).err(), Some(StoreError::LeaseHeld));
    let (second, outcome) = IndexWriter::open(&scratch.index(), &manifest(), &at(1_000 + 30_001)).unwrap();
    assert_eq!(outcome, OpenOutcome::Reused);
    // The first finds out when it next writes, and writes nothing.
    let error = first.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap_err();
    assert_eq!(error, StoreError::LeaseLost);
    assert_eq!(second.coverage().unwrap().pages, 1);
    // And it stays stopped, even for a call that would have been safe.
    assert_eq!(first.heartbeat().unwrap_err(), StoreError::LeaseLost);
    assert_eq!(first.mark_reconciled().unwrap_err(), StoreError::LeaseLost);
    // Dropping the stopped one does not give up the lease the second now holds.
    drop(first);
    assert_eq!(IndexWriter::open(&scratch.index(), &manifest(), &at(1_000 + 30_002)).err(), Some(StoreError::LeaseHeld));
    second.heartbeat().unwrap();
}

#[tokio::test]
async fn a_writer_whose_lease_ran_out_but_was_not_taken_renews_it_by_writing() {
    let scratch = Scratch::new();
    let short = WriterOptions { lease_ttl: Duration::from_millis(100), ..WriterOptions::default() };
    let (writer, _) = IndexWriter::open(&scratch.index(), &manifest(), &short).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    // Over its time, and nobody took it: the writer still holds it, and a write renews it for another 100 ms.
    writer.replace_page(&record(1, "s1", BOAT_PAGE).await).unwrap();
    assert_eq!(IndexWriter::open(&scratch.index(), &manifest(), &short).err(), Some(StoreError::LeaseHeld));
}

// ---- what a server with no writer can see (#893) ----

#[tokio::test]
async fn an_inspection_says_who_holds_the_lease_and_what_the_index_was_built_with_and_writes_nothing() {
    let scratch = Scratch::new();
    // No file: nothing is held, nothing is built, and nothing is made.
    assert_eq!(inspect(&scratch.index(), 1_000, BUSY), Ok(Inspection::default()));
    assert!(!scratch.index().as_path().exists() && !scratch.index().as_path().parent().unwrap().exists());

    let (writer, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(1_000)).unwrap();
    let digest = embedder().identity().digest;
    let held = Inspection { lease_held: true, digest: Some(digest.clone()), last_reconciled_ms: None };
    assert_eq!(inspect(&scratch.index(), 1_000 + 29_999, BUSY), Ok(held.clone()));
    // Run out by the time asked about, as `IndexWriter::open` judges it, and asking took nothing.
    assert_eq!(inspect(&scratch.index(), 1_000 + 30_000, BUSY), Ok(Inspection { lease_held: false, ..held }));
    writer.mark_reconciled().unwrap();
    let finished = inspect(&scratch.index(), 1_000, BUSY).unwrap();
    assert_eq!((finished.lease_held, finished.last_reconciled_ms), (true, Some(1_000)));
    writer.heartbeat().expect("the lease is still the writer's");
    drop(writer);
    assert_eq!(inspect(&scratch.index(), 1_000, BUSY), Ok(Inspection { lease_held: false, digest: Some(digest), last_reconciled_ms: Some(1_000) }), "a released lease");
}

#[test]
fn an_inspection_refuses_a_database_that_is_not_the_index() {
    let scratch = Scratch::new();
    let index = scratch.index();
    std::fs::create_dir_all(index.as_path().parent().unwrap()).unwrap();
    Connection::open(index.as_path()).unwrap().execute_batch("CREATE TABLE notes (text TEXT)").unwrap();
    assert_eq!(inspect(&index, 1_000, BUSY), Err(StoreError::NotAnIndex));
}

// ---- a reader during writes ----

#[tokio::test]
async fn a_reader_during_writes_sees_each_page_whole_old_or_new() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    let done = Arc::new(AtomicBool::new(false));

    let generations = 60;
    let mut records = Vec::new();
    for generation in 0..generations {
        let chunks: Vec<(u32, String)> = (0..8).map(|n| (n, format!("generation {generation} chunk {n} about orchards"))).collect();
        let borrowed: Vec<(u32, &str)> = chunks.iter().map(|(n, text)| (*n, text.as_str())).collect();
        records.push(record(1, &format!("g{generation}"), &borrowed).await);
    }
    let writing = {
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            for record in &records {
                writer.replace_page(record).unwrap();
            }
            done.store(true, Ordering::SeqCst);
        })
    };
    let q = query("generation chunk about orchards").await;
    let mut reads = 0;
    let mut saw_a_page = false;
    while !done.load(Ordering::SeqCst) || reads < 5 {
        let top = reader.top_k(&q, 50, None).unwrap();
        // Either nothing yet, or the page whole: eight chunks, all of one generation.
        assert!(top.hits.is_empty() || top.hits.len() == 8, "{} hits", top.hits.len());
        if let Some(first) = top.hits.first() {
            saw_a_page = true;
            let generation = first.text.split_whitespace().nth(1).unwrap().to_owned();
            assert!(top.hits.iter().all(|hit| hit.text.split_whitespace().nth(1) == Some(generation.as_str())), "a page mixing generations");
        }
        reads += 1;
    }
    writing.join().unwrap();
    assert!(saw_a_page);
    assert_eq!(reader.coverage().unwrap().chunks, 8);
}

// ---- the reader ----

#[test]
fn a_reader_makes_nothing_and_there_is_no_way_to_write_through_it() {
    let scratch = Scratch::new();
    assert_eq!(IndexReader::open(&scratch.index(), &manifest(), BUSY).err(), Some(StoreError::Absent));
    assert!(!scratch.index().as_path().exists());
    assert!(!scratch.index().as_path().parent().unwrap().exists(), "not even the directory");
}

#[tokio::test]
async fn the_readers_connection_is_read_only() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", BOAT_PAGE).await).unwrap();
    // The reader's own reads cannot change the file: its bytes (and so its change counter) are the same after a burst of reads.
    drop(writer);
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    let before = std::fs::read(scratch.index().as_path()).unwrap();
    for _ in 0..5 {
        reader.top_k(&query("boat").await, 3, None).unwrap();
        reader.keywords("boat", 3).unwrap();
        reader.coverage().unwrap();
    }
    drop(reader);
    assert_eq!(std::fs::read(scratch.index().as_path()).unwrap(), before);
}

#[test]
fn a_file_created_for_the_index_is_private_to_the_user() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new();
        let (_writer, _) = open(&scratch, &manifest());
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(scratch.index().as_path()), 0o600);
        assert_eq!(mode(scratch.index().as_path().parent().unwrap()), 0o700);
    }
}

#[test]
fn an_existing_file_that_others_can_read_is_tightened_to_the_owner_when_the_writer_opens_it() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new();
        let (writer, _) = open(&scratch, &manifest());
        drop(writer);
        let path = scratch.index().as_path().to_path_buf();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (_writer, _) = open(&scratch, &manifest());
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

// ---- a deleted file under a running writer ----

#[tokio::test]
async fn a_writer_whose_file_was_deleted_stops_and_the_next_open_builds_a_new_index() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();

    std::fs::remove_file(scratch.index().as_path()).unwrap();
    assert_eq!(writer.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap_err(), StoreError::FileGone);
    assert_eq!(reader.coverage().unwrap_err(), StoreError::FileGone);
    assert_eq!(IndexReader::open(&scratch.index(), &manifest(), BUSY).err(), Some(StoreError::Absent));

    // The next pass opens again: a new file, built from nothing, and not written to by the old writer.
    let (fresh, outcome) = open(&scratch, &manifest());
    assert_eq!(outcome, OpenOutcome::Created);
    assert_eq!(fresh.coverage().unwrap().pages, 0);
    assert_eq!(writer.replace_page(&record(3, "s3", MATH_PAGE).await).unwrap_err(), StoreError::FileGone);
    assert_eq!(writer.heartbeat().unwrap_err(), StoreError::FileGone);
    drop(writer);
    fresh.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    assert_eq!(fresh.coverage().unwrap().pages, 1);
    fts_is_consistent(&scratch);
    // Closing the old writer did not take the new index's log from under it.
    fresh.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap();
    assert_eq!(fresh.coverage().unwrap().pages, 2);
}

#[tokio::test]
async fn a_writer_whose_directory_was_deleted_stops_too() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    std::fs::remove_dir_all(scratch.index().as_path().parent().unwrap()).unwrap();
    assert_eq!(writer.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap_err(), StoreError::FileGone);
    let (fresh, outcome) = open(&scratch, &manifest());
    assert_eq!(outcome, OpenOutcome::Created);
    assert_eq!(fresh.coverage().unwrap().pages, 0);
}

#[tokio::test]
async fn a_writer_whose_file_was_replaced_by_another_file_stops() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let elsewhere = scratch.dir().join("copy.sqlite");
    std::fs::write(&elsewhere, b"").unwrap();
    std::fs::rename(&elsewhere, scratch.index().as_path()).unwrap();
    assert_eq!(writer.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap_err(), StoreError::FileGone);
}

// ---- timeouts ----

#[tokio::test]
async fn the_async_methods_run_the_same_calls_on_the_blocking_pool() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    let timeout = Duration::from_secs(10);
    writer.replace_page_within(timeout, record(1, "s1", APPLE_PAGE).await).await.unwrap();
    writer.mark_reconciled_within(timeout).await.unwrap();
    assert_eq!(writer.indexed_pages_within(timeout).await.unwrap().len(), 1);
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    assert_eq!(reader.top_k_within(timeout, query("orchard").await, 2, None).await.unwrap().hits.len(), 2);
    assert_eq!(reader.keywords_within(timeout, "orchard".into(), 2).await.unwrap().hits.len(), 1);
    assert_eq!(reader.coverage_within(timeout).await.unwrap().pages, 1);
    assert!(writer.remove_page_within(timeout, page_uuid(1)).await.unwrap());
    // Another connection holding the file's write lock for longer than the busy timeout fails the call with `Busy`, which may clear.
    let blocker = Connection::open(scratch.index().as_path()).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let short = IndexWriter::open(&scratch.index(), &manifest(), &WriterOptions { busy_timeout: Duration::from_millis(50), ..WriterOptions::default() });
    assert_eq!(short.err(), Some(StoreError::Busy));
    blocker.execute_batch("ROLLBACK").unwrap();
}

/// A write that timed out is not known to have been rolled back: SQLite stops a running statement, but an interrupt between two
/// statements or during the commit is lost. The page is whole either way, and repeating the write gives the new page.
#[tokio::test]
async fn a_write_that_timed_out_may_have_landed_the_page_is_whole_and_repeating_it_is_safe() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "old", BOAT_PAGE).await).unwrap();
    let result = writer.replace_page_within(Duration::ZERO, record(1, "new", APPLE_PAGE).await).await;
    assert!(matches!(result, Ok(()) | Err(StoreError::Timeout)), "{result:?}");
    // Let a write that did start finish, then look at what is in the file.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (chunks, pages) = dump(&scratch);
    let blocks: Vec<&str> = chunks.iter().map(|chunk| chunk.0.as_str()).collect();
    match pages[0].1.as_str() {
        "old" => assert_eq!(blocks, vec![uuid(2, 3).as_str()]),
        "new" => assert_eq!(blocks, vec![uuid(2, 1).as_str(), uuid(2, 2).as_str()]),
        other => panic!("the page is neither the old one nor the new one: {other}"),
    }
    fts_is_consistent(&scratch);
    writer.replace_page(&record(1, "new", APPLE_PAGE).await).unwrap();
    let (chunks, pages) = dump(&scratch);
    assert_eq!((chunks.len(), pages.len(), pages[0].1.as_str()), (2, 1, "new"));
}

// ---- where the file may be (BR-0002, ADR-0040 point 8) ----

/// The guard: the index path the server would really use, from its actual config location, is not in the repository,
/// and an index path in the repository or the graph directory is refused. It reads the real environment (`LOGSEQ_MCP_CONFIG`, home)
/// on purpose: a run whose config sits in the repository fails here.
#[test]
fn the_index_path_of_the_actual_config_is_outside_the_repository() {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let env = Env::from_process().expect("the process environment parses");
    let wanted = default_index_path(env.config_path.as_path()).expect("the config path has a directory");
    assert!(wanted.starts_with(env.config_path.as_path().parent().unwrap()), "the index lives next to the config file");
    let accepted = IndexPath::parse(&wanted, std::slice::from_ref(&repository));
    assert!(accepted.is_ok(), "the index path {:?} would be inside the repository: {:?}", wanted.file_name(), accepted.err());
}

#[test]
fn an_index_path_in_the_repository_or_the_graph_is_refused_and_the_default_follows_the_config_file() {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let keep_out = [repository.clone()];

    // A config file in the repository puts the index there, and the guard refuses it.
    let vars = HashMap::from([("LOGSEQ_MCP_CONFIG".to_owned(), repository.join("tests").join("config.json").to_string_lossy().into_owned())]);
    let env = Env::from_vars(&vars, Some(Path::new("/home/alice"))).unwrap();
    let wanted = default_index_path(env.config_path.as_path()).unwrap();
    assert_eq!(wanted, repository.join("tests").join("semantic-index.sqlite"));
    assert_eq!(IndexPath::parse(&wanted, &keep_out), Err(PathRefusal::InsideKeepOut));
    // The default, with no variable, is in the home directory's own folder.
    let env = Env::from_vars(&HashMap::new(), Some(Path::new("/home/alice"))).unwrap();
    assert_eq!(default_index_path(env.config_path.as_path()), Some(PathBuf::from("/home/alice/.logseq-mcp/semantic-index.sqlite")));

    // The repository's own fixture graph, and any path under the graph directory LogSeq reports.
    assert_eq!(IndexPath::parse(&repository.join("tests").join("fixtures").join("graph").join("x.sqlite"), &keep_out), Err(PathRefusal::InsideKeepOut));
    let scratch = Scratch::new();
    let graph = scratch.dir().join("my graph");
    std::fs::create_dir_all(graph.join("pages")).unwrap();
    assert_eq!(IndexPath::parse(&graph.join("pages").join("x.sqlite"), std::slice::from_ref(&graph)), Err(PathRefusal::InsideKeepOut));
    assert_eq!(IndexPath::parse(&scratch.dir().join("my graph").join("..").join("x.sqlite"), std::slice::from_ref(&graph)), Err(PathRefusal::ParentComponent));
    assert!(IndexPath::parse(&scratch.dir().join("elsewhere").join("x.sqlite"), &[graph]).is_ok());
}

/// A writer cannot be opened on a refused path because there is no way to name one: `IndexWriter::open` takes an `IndexPath`.
#[test]
fn a_refused_path_creates_nothing() {
    let scratch = Scratch::new();
    let graph = scratch.dir().join("graph");
    std::fs::create_dir_all(&graph).unwrap();
    let wanted = graph.join("semantic-index.sqlite");
    assert!(IndexPath::parse(&wanted, std::slice::from_ref(&graph)).is_err());
    assert!(!wanted.exists());
}

// ---- stored vectors, for a reconciler that embeds only what is new (#788) ----

#[tokio::test]
async fn a_stored_vector_is_found_by_its_block_and_hash_wherever_it_is_and_a_new_key_has_none() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let key = |block: u32, text: &str| (BlockUuid::parse(&uuid(2, block)).unwrap(), ContentHash::parse(&format!("{:016x}", fnv(text))).unwrap());
    let apple = key(1, APPLE_PAGE[0].1);
    let edited = key(1, "an apple that was edited");
    let found = writer.stored_vectors(&[apple.clone(), edited.clone()]).unwrap();
    assert_eq!(found.len(), 1, "the same block with other text is a new chunk");
    let expected = embedder().embed_documents(&[APPLE_PAGE[0].1.to_owned()]).await.unwrap().remove(0);
    let stored = &found[&apple];
    assert_eq!(stored.len(), DIMENSION);
    let dot: f32 = stored.iter().zip(&expected).map(|(a, b)| a * b).sum();
    assert!(dot > 0.999, "the stored vector is the unit vector it was given, to half precision: {dot}");
    assert!(writer.stored_vectors(&[]).unwrap().is_empty());
    let too_many: Vec<_> = (0..2001).map(|n| key(n, "x")).collect();
    assert!(matches!(writer.stored_vectors(&too_many), Err(StoreError::TooLarge(_))));
    assert_eq!(writer.stored_vectors_within(Duration::from_secs(5), vec![apple.clone()]).await.unwrap().len(), 1);
    writer.heartbeat_within(Duration::from_secs(5)).await.unwrap();
    assert_eq!(writer.coverage_within(Duration::from_secs(5)).await.unwrap().chunks, 2);
}

// ---- marking pages as checked (#802) ----

#[tokio::test]
async fn touching_pages_moves_their_check_time_and_nothing_they_hold() {
    let scratch = Scratch::new();
    let (writer, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(1_000)).unwrap();
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    writer.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap();
    let before = dump(&scratch);
    let times = |writer: &IndexWriter| -> Vec<(String, i64)> {
        let mut entries: Vec<(String, i64)> = writer.indexed_pages().unwrap().into_iter().map(|e| (e.page.as_str().to_owned(), e.checked_at_ms)).collect();
        entries.sort();
        entries
    };
    assert_eq!(times(&writer), vec![(uuid(1, 1), 1_000), (uuid(1, 2), 1_000)]);
    drop(writer);
    let (writer, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(5_000)).unwrap();
    // A page the index does not hold is skipped, and not counted.
    assert_eq!(writer.touch_pages(&[page_uuid(1), page_uuid(99)]).unwrap(), 1);
    assert_eq!(times(&writer), vec![(uuid(1, 1), 5_000), (uuid(1, 2), 1_000)], "only the page named moved, to the time of the call");
    assert_eq!(dump(&scratch), before, "chunks, signals and hashes are as they were");
    fts_is_consistent(&scratch);
}

#[tokio::test]
async fn a_clock_set_back_does_not_leave_the_pages_just_checked_the_oldest() {
    let scratch = Scratch::new();
    let (writer, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(9_000)).unwrap();
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    writer.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap();
    drop(writer);
    // The clock is now earlier than the pages' times: a touch at 100 must still sort after both.
    let (writer, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(100)).unwrap();
    writer.touch_pages(&[page_uuid(1)]).unwrap();
    let mut entries = writer.indexed_pages().unwrap();
    entries.sort_by_key(|entry| entry.checked_at_ms);
    assert_eq!(entries.last().unwrap().page, page_uuid(1), "the page just checked is the newest, so the sweep reads the other first");
    assert!(entries.last().unwrap().checked_at_ms > entries[0].checked_at_ms);
}

#[tokio::test]
async fn touching_more_pages_than_the_bound_is_refused_and_touches_none() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let many: Vec<PageUuid> = (0..=MAX_TOUCHED_PAGES as u32).map(page_uuid).collect();
    assert!(matches!(writer.touch_pages(&many), Err(StoreError::TooLarge(_))));
    // At the bound it is fine.
    assert_eq!(writer.touch_pages(&many[..MAX_TOUCHED_PAGES]).unwrap(), 1);
}

#[tokio::test]
async fn a_writer_that_lost_its_lease_marks_nothing() {
    let scratch = Scratch::new();
    let (first, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(1_000)).unwrap();
    first.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let (_second, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(1_000 + 30_001)).unwrap();
    assert_eq!(first.touch_pages(&[page_uuid(1)]).unwrap_err(), StoreError::LeaseLost);
}

// ---- the page's name, and a page that comes back under a new uuid (#801) ----

/// A page row as a raw read sees it: (uuid, name, signal, content hash, chunk count, checked time).
fn page_rows(scratch: &Scratch) -> Vec<(String, String, String, String, i64, i64)> {
    Connection::open(scratch.index().as_path())
        .unwrap()
        .prepare("SELECT page_uuid, page_name, signal, content_hash, chunk_count, indexed_at_ms FROM page ORDER BY page_uuid")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[tokio::test]
async fn a_page_is_stored_with_its_lowercase_name_and_the_name_comes_back_with_the_entry() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let entries = writer.indexed_pages().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].label.as_str(), "made up page 1");
    assert_eq!(page_rows(&scratch)[0].1, "made up page 1");
    // Writing the page again with another name replaces it: a rename is the page's own row changing.
    let renamed = PageRecord::new(page_uuid(1), PageLabel::new("Another Name").unwrap(), PageSignal::parse("s2").unwrap(), ContentHash::parse("0123456789abcdef").unwrap(), Vec::new()).unwrap();
    writer.replace_page(&renamed).unwrap();
    assert_eq!(writer.indexed_pages().unwrap()[0].label.as_str(), "another name");
}

#[tokio::test]
async fn the_name_of_a_page_is_never_printed_by_the_store() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    let name = "Secret Project Atlas Notes";
    let record = PageRecord::new(page_uuid(1), PageLabel::new(name).unwrap(), PageSignal::parse("s").unwrap(), ContentHash::parse("0123456789abcdef").unwrap(), Vec::new()).unwrap();
    writer.replace_page(&record).unwrap();
    let entries = writer.indexed_pages().unwrap();
    let printed = format!("{record:?} {entries:?} {:?} {:?}", PageLabel::new(name).unwrap(), entries[0].label);
    assert!(!printed.to_lowercase().contains("secret") && !printed.to_lowercase().contains("atlas"), "{printed}");
    // An error about a name says what is wrong and not the name.
    let blank = PageLabel::new("   ").unwrap_err().to_string();
    let long = PageLabel::new(&format!("secret{}", "x".repeat(2000))).unwrap_err().to_string();
    assert!(!blank.contains("secret") && !long.contains("secret") && !long.contains("xxx"), "{blank} / {long}");
}

#[tokio::test]
async fn re_keying_a_page_moves_its_row_and_chunks_and_changes_nothing_else() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    writer.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap();
    let (chunks_before, _) = dump(&scratch);
    let rows_before = page_rows(&scratch);
    let held_before = writer.indexed_pages().unwrap();
    let full_text_before = full_text_index(&scratch);

    assert_eq!(writer.rekey_pages(&[(page_uuid(1), page_uuid(10))]).unwrap(), vec![true]);

    let (chunks_after, _) = dump(&scratch);
    let rows_after = page_rows(&scratch);
    // The chunks are the same rows with the new page, and the vectors, text and hashes are as they were.
    let expected: Vec<_> = chunks_before.iter().map(|(b, h, page, t, v)| (b.clone(), h.clone(), if *page == uuid(1, 1) { uuid(1, 10) } else { page.clone() }, t.clone(), v.clone())).collect();
    assert_eq!(chunks_after, expected);
    // The page row is the same under its new key: name, signal, hash, chunk count and the time it was last checked.
    let moved = rows_after.iter().find(|row| row.0 == uuid(1, 10)).expect("the page is held under its new uuid");
    let old = rows_before.iter().find(|row| row.0 == uuid(1, 1)).unwrap();
    assert_eq!((&moved.1, &moved.2, &moved.3, moved.4, moved.5), (&old.1, &old.2, &old.3, old.4, old.5));
    assert!(rows_after.iter().all(|row| row.0 != uuid(1, 1)), "nothing is held under the old uuid");
    assert_eq!(rows_after.len(), 2);
    assert_eq!(writer.indexed_pages().unwrap().iter().map(|e| (e.signal.clone(), e.checked_at_ms)).collect::<Vec<_>>().len(), held_before.len());
    fts_is_consistent(&scratch);
    assert_eq!(full_text_index(&scratch), full_text_before, "moving a chunk to another page does not rewrite the full-text index: the text is the same");

    // What a search reads is under the new uuid: both the ranking and the keywords.
    let reader = IndexReader::open(&scratch.index(), &manifest(), BUSY).unwrap();
    let top = reader.top_k(&query("apples grow on trees in the orchard").await, 2, None).unwrap();
    assert_eq!(top.hits[0].page, page_uuid(10), "the nearest chunk is the moved page's");
    assert!(top.hits.iter().all(|hit| hit.page == if hit.text.contains("boat") { page_uuid(2) } else { page_uuid(10) }), "no chunk is left under the old uuid");
    let keywords = reader.keywords("orchard", 5).unwrap();
    assert_eq!(keywords.hits.len(), 1);
    assert_eq!(keywords.hits[0].page, page_uuid(10));
}

#[tokio::test]
async fn re_keying_is_idempotent_and_leaves_alone_what_is_not_a_move() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    writer.replace_page(&record(2, "s2", BOAT_PAGE).await).unwrap();
    let before = (dump(&scratch), page_rows(&scratch));
    // The new uuid is held as well as the old: two pages, so not a move. The old one is not held: nothing to move. Old and new the same: nothing.
    let moves = [(page_uuid(1), page_uuid(2)), (page_uuid(7), page_uuid(8)), (page_uuid(1), page_uuid(1))];
    assert_eq!(writer.rekey_pages(&moves).unwrap(), vec![false, false, false]);
    assert_eq!((dump(&scratch), page_rows(&scratch)), before, "a refused move changes nothing");
    // A move done twice (a repeat after a timeout) reads as done and changes nothing the second time.
    assert_eq!(writer.rekey_pages(&[(page_uuid(1), page_uuid(10))]).unwrap(), vec![true]);
    let once = (dump(&scratch), page_rows(&scratch));
    assert_eq!(writer.rekey_pages(&[(page_uuid(1), page_uuid(10))]).unwrap(), vec![true]);
    assert_eq!((dump(&scratch), page_rows(&scratch)), once);
    // An empty list is a call that writes nothing.
    assert_eq!(writer.rekey_pages(&[]).unwrap(), Vec::<bool>::new());
}

#[tokio::test]
async fn re_keying_more_pages_than_the_bound_is_refused_and_moves_none() {
    let scratch = Scratch::new();
    let (writer, _) = open(&scratch, &manifest());
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let many: Vec<(PageUuid, PageUuid)> = (0..=MAX_REKEYED_PAGES as u32).map(|n| (page_uuid(1), page_uuid(100 + n))).collect();
    assert!(matches!(writer.rekey_pages(&many), Err(StoreError::TooLarge(_))));
    assert_eq!(page_rows(&scratch)[0].0, uuid(1, 1));
}

#[tokio::test]
async fn a_writer_that_lost_its_lease_moves_nothing() {
    let scratch = Scratch::new();
    let (first, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(1_000)).unwrap();
    first.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    let (_second, _) = IndexWriter::open(&scratch.index(), &manifest(), &at(1_000 + 30_001)).unwrap();
    assert_eq!(first.rekey_pages(&[(page_uuid(1), page_uuid(10))]).unwrap_err(), StoreError::LeaseLost);
    assert_eq!(page_rows(&scratch)[0].0, uuid(1, 1), "the page is under the uuid it had");
}

/// The layout of version 1, before the page's name (#801): what an index built by the build before this one holds.
const LAYOUT_1: &str = "
CREATE TABLE meta (id INTEGER PRIMARY KEY CHECK (id = 1), embedder_name TEXT NOT NULL, model_digest TEXT NOT NULL, dimension INTEGER NOT NULL CHECK (dimension > 0),
    query_prefix TEXT NOT NULL, document_prefix TEXT NOT NULL, chunker_version INTEGER NOT NULL, graph_id TEXT NOT NULL, last_reconciled_ms INTEGER);
CREATE TABLE page (page_uuid TEXT PRIMARY KEY, signal TEXT NOT NULL, content_hash TEXT NOT NULL, chunk_count INTEGER NOT NULL, indexed_at_ms INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE chunk (id INTEGER PRIMARY KEY, block_uuid TEXT NOT NULL, content_hash TEXT NOT NULL, page_uuid TEXT NOT NULL, text TEXT NOT NULL, vector BLOB NOT NULL, UNIQUE (block_uuid, content_hash));
CREATE INDEX chunk_page ON chunk (page_uuid);
CREATE VIRTUAL TABLE chunk_fts USING fts5(text, content = 'chunk', content_rowid = 'id');
CREATE TRIGGER chunk_after_insert AFTER INSERT ON chunk BEGIN INSERT INTO chunk_fts (rowid, text) VALUES (new.id, new.text); END;
CREATE TRIGGER chunk_after_delete AFTER DELETE ON chunk BEGIN INSERT INTO chunk_fts (chunk_fts, rowid, text) VALUES ('delete', old.id, old.text); END;
CREATE TRIGGER chunk_after_update AFTER UPDATE ON chunk BEGIN
    INSERT INTO chunk_fts (chunk_fts, rowid, text) VALUES ('delete', old.id, old.text);
    INSERT INTO chunk_fts (rowid, text) VALUES (new.id, new.text);
END;
";

/// An index file as the build before this one left it: the layout of version 1, for `manifest()`, with one page and one chunk.
fn write_layout_1(scratch: &Scratch) {
    let index = scratch.index();
    std::fs::create_dir_all(index.as_path().parent().unwrap()).unwrap();
    let manifest = manifest();
    let connection = Connection::open(index.as_path()).unwrap();
    connection.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE lease (id INTEGER PRIMARY KEY CHECK (id = 1), holder TEXT NOT NULL, expires_at_ms INTEGER NOT NULL);").unwrap();
    connection.execute_batch(LAYOUT_1).unwrap();
    let e = &manifest.embedder;
    connection
        .execute(
            "INSERT INTO meta VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
            rusqlite::params![e.name, e.digest, e.dimension.get() as i64, e.query_prefix, e.document_prefix, i64::from(manifest.chunker_version), manifest.graph.as_str()],
        )
        .unwrap();
    connection.execute("INSERT INTO page VALUES (?1, 's', '0123456789abcdef', 1, 5)", [uuid(1, 1)]).unwrap();
    connection
        .execute("INSERT INTO chunk (block_uuid, content_hash, page_uuid, text, vector) VALUES (?1, '0123456789abcdef', ?2, 'an old chunk', x'00')", [uuid(2, 1), uuid(1, 1)])
        .unwrap();
    connection.pragma_update(None, "user_version", 1).unwrap();
}

#[tokio::test]
async fn an_index_of_the_layout_before_the_page_name_is_emptied_and_built_again_and_not_read() {
    let scratch = Scratch::new();
    write_layout_1(&scratch);
    // A reader that finds it refuses it, and reads nothing.
    assert_eq!(IndexReader::open(&scratch.index(), &manifest(), BUSY).err(), Some(StoreError::SchemaVersion));
    // The writer empties it: no page of it is read as a page of the new layout, and the file is the new layout after.
    let (writer, outcome) = open(&scratch, &manifest());
    assert_eq!(outcome, OpenOutcome::Rebuilt(RebuildReason::SchemaVersion));
    let coverage = writer.coverage().unwrap();
    assert_eq!((coverage.pages, coverage.chunks), (0, 0));
    assert_eq!(Connection::open(scratch.index().as_path()).unwrap().pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
    writer.replace_page(&record(1, "s1", APPLE_PAGE).await).unwrap();
    assert_eq!(page_rows(&scratch)[0].1, "made up page 1");
    fts_is_consistent(&scratch);
    drop(writer);
    assert_eq!(open(&scratch, &manifest()).1, OpenOutcome::Reused, "and the new layout is kept");
}

#[test]
fn a_database_with_a_page_table_of_its_own_is_still_refused_untouched() {
    let scratch = Scratch::new();
    let index = scratch.index();
    std::fs::create_dir_all(index.as_path().parent().unwrap()).unwrap();
    {
        // Somebody else's database that happens to have a table called `page`, beside tables of its own.
        let other = Connection::open(index.as_path()).unwrap();
        other.execute_batch("CREATE TABLE page (id INTEGER PRIMARY KEY, title TEXT); CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('keep me'); PRAGMA user_version = 1;").unwrap();
    }
    let before = std::fs::read(index.as_path()).unwrap();
    assert_eq!(IndexWriter::open(&index, &manifest(), &WriterOptions::default()).err(), Some(StoreError::NotAnIndex));
    assert_eq!(std::fs::read(index.as_path()).unwrap(), before);
}
