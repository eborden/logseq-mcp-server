//! Tests of the harness itself, with the deterministic fake embedder and made-up pages: the scoring, the fusion, the sweep over chunk sizes
//! and the system phase (a real reconciler pass against the mock LogSeq). Nothing here needs an endpoint or a model.

use std::num::NonZeroUsize;

use logseq_mcp_server::edn::BlockUuid;
use logseq_mcp_server::semantic::chunker::{Block, ChunkOptions, Page};
use logseq_mcp_server::semantic::embedder::FakeEmbedder;
use logseq_mcp_server::semantic::fusion::RRF_K;
use serde_json::json;

use crate::cache::CachedEmbedder;
use crate::corpus::{Case, Corpus, CorpusPage, Distractor};
use crate::score::{Item, Report, fuse};
use crate::sweep::{EvalSet, Matrix, literal_report, run_config, run_model};
use crate::system::{self, Backend};

fn uuid(page: usize, block: usize) -> BlockUuid {
    BlockUuid::parse(&format!("{page:08x}-0000-4000-8000-{block:012x}")).unwrap()
}

fn block(page: usize, n: usize, content: &str) -> Block {
    Block { uuid: uuid(page, n), content: content.to_owned(), children: Vec::new() }
}

/// Three made-up pages: a long outline (so the chunk size matters), and two short ones.
fn corpus() -> Corpus {
    let long: Vec<Block> = (1..=30).map(|n| block(1, n, &format!("note number {n} about harvest planning and the {} bed, written in a plain way", ["north", "south", "east"][n % 3]))).collect();
    let mut pages = vec![CorpusPage { uuid: uuid(1, 0).as_str().to_owned(), page: Page { name: "garden plan".into(), is_journal: false, blocks: long } }];
    pages.push(CorpusPage {
        uuid: uuid(2, 0).as_str().to_owned(),
        page: Page { name: "boat repairs".into(), is_journal: false, blocks: vec![block(2, 1, "Replaced the bilge pump with part ZQ-7731 on Saturday"), block(2, 2, "Painted the hull with two coats")] },
    });
    pages.push(CorpusPage {
        uuid: uuid(3, 0).as_str().to_owned(),
        page: Page { name: "boat repairs old".into(), is_journal: false, blocks: vec![block(3, 1, "Replaced the bilge pump with part ZQ-7713 on Sunday")] },
    });
    Corpus { pages }
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            kind: "exact".into(),
            query: "ZQ-7731".into(),
            page: "boat repairs".into(),
            answer: "part ZQ-7731".into(),
            distractors: vec![Distractor { page: "boat repairs old".into(), answer: "part ZQ-7713".into() }],
        },
        Case { kind: "paraphrase".into(), query: "what did I swap in the pump of the boat on Saturday".into(), page: "boat repairs".into(), answer: "part ZQ-7731".into(), distractors: Vec::new() },
    ]
}

fn item(page: &str, text: &str) -> Item {
    Item { page: page.to_owned(), text: text.to_owned() }
}

#[test]
fn fusion_puts_what_both_lists_rank_first_and_keeps_what_only_one_has() {
    let vector = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
    let words = vec!["c".to_owned(), "d".to_owned(), "a".to_owned()];
    // a: 1/61 + 1/63, c: 1/63 + 1/61 (a tie, broken by the first list's order), then b (1/62) and d (1/62; b was seen first)
    assert_eq!(fuse(&[vector, words], RRF_K), ["a", "c", "b", "d"]);
    assert!(fuse(&[], RRF_K).is_empty());
    // a list given twice counts twice
    assert_eq!(fuse(&[vec!["x".into(), "y".into()], vec!["x".into(), "y".into()], vec!["y".into()]], RRF_K), ["y", "x"]);
}

#[test]
fn a_report_counts_the_rank_of_the_answer_and_of_the_page_and_the_pair() {
    let case = &cases()[0];
    let mut report = Report::default();
    // The distractor first, the answer second: block rank 2, page rank 2, and the target is under its distractor.
    report.add(case, &[item("boat repairs old", "part ZQ-7713"), item("boat repairs", "Replaced with part ZQ-7731")]);
    // The answer first: rank 1.
    report.add(case, &[item("boat repairs", "part ZQ-7731"), item("boat repairs old", "part ZQ-7713")]);
    // Nothing right.
    report.add(case, &[item("garden plan", "x")]);
    let all = report.all.to_json();
    assert_eq!(all["n"], 3);
    assert_eq!(all["recall1"], 0.333);
    assert_eq!(all["recall5"], 0.667);
    assert_eq!(all["mrr"], 0.5);
    assert_eq!(all["pairs"], 3);
    assert_eq!(all["targetAboveDistractors"], 0.333);
    // The right page with the wrong text counts for the page and not for the block.
    let mut page_only = Report::default();
    page_only.add(case, &[item("boat repairs", "Painted the hull")]);
    let json = page_only.all.to_json();
    assert_eq!((json["recall1"].as_f64(), json["pageRecall1"].as_f64()), (Some(0.0), Some(1.0)));
}

#[test]
fn the_literal_search_finds_a_substring_and_nothing_for_a_paraphrase() {
    let set = EvalSet { name: "tiny".into(), corpus: corpus(), cases: cases() };
    let report = literal_report(&set).to_json();
    assert_eq!(report["byKind"]["exact"]["recall1"], 1.0);
    assert_eq!(report["byKind"]["paraphrase"]["recall10"], 0.0);
}

#[tokio::test]
async fn a_sweep_chunks_each_size_and_scores_the_three_rankings() {
    let set = EvalSet { name: "tiny".into(), corpus: corpus(), cases: cases() };
    let embedder = CachedEmbedder::new(FakeEmbedder::new(NonZeroUsize::new(64).unwrap()), None);
    let small = run_config(&embedder, &set, ChunkOptions { target_chars: 200, breadcrumb: true }).await.unwrap();
    let large = run_config(&embedder, &set, ChunkOptions { target_chars: 1600, breadcrumb: true }).await.unwrap();
    let bare = run_config(&embedder, &set, ChunkOptions { target_chars: 1600, breadcrumb: false }).await.unwrap();
    assert!(small["chunks"].as_u64() > large["chunks"].as_u64(), "a smaller target gives more chunks: {small} {large}");
    assert!(bare["avgChunkChars"].as_f64() < large["avgChunkChars"].as_f64(), "no breadcrumb gives shorter chunks");
    // The exact token is in the text, so the keyword side finds it and the fused list has it first; the distractor has another token.
    assert_eq!(large["fusion"]["byKind"]["exact"]["recall1"], 1.0);
    assert_eq!(large["keywordsOnly"]["byKind"]["exact"]["recall1"], 1.0);
    assert_eq!(large["fusion"]["byKind"]["exact"]["targetAboveDistractors"], 1.0);
    // Chunks the second run shares with the first were not embedded again.
    assert!(embedder.stats().hits > 0);
}

#[tokio::test]
async fn a_model_run_reports_every_set_and_configuration() {
    let sets = vec![EvalSet { name: "one".into(), corpus: corpus(), cases: cases() }, EvalSet { name: "two".into(), corpus: corpus(), cases: cases() }];
    let embedder = CachedEmbedder::new(FakeEmbedder::new(NonZeroUsize::new(32).unwrap()).with_prefixes("q: ", "d: "), None);
    let out = run_model(&embedder, &sets, &Matrix { targets: vec![400, 800], breadcrumbs: vec![true, false] }).await.unwrap();
    assert_eq!(out["queryPrefix"], "q: ");
    assert_eq!(out["documentPrefix"], "d: ");
    for set in ["one", "two"] {
        assert_eq!(out["sets"][set]["configs"].as_array().unwrap().len(), 4);
        assert_eq!(out["sets"][set]["cases"], 2);
    }
}

#[tokio::test]
async fn the_system_phase_indexes_through_the_reconciler_and_a_second_pass_does_nothing() {
    let dir = std::env::temp_dir().join(format!("semantic-eval-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("graph.json");
    let tree = |c: &Block| json!({"uuid": c.uuid.as_str(), "content": c.content, "children": []});
    let pages: Vec<_> = corpus()
        .pages
        .iter()
        .map(|p| json!({"uuid": p.uuid, "name": p.page.name, "journal": false, "blocks": p.page.blocks.iter().map(tree).collect::<Vec<_>>()}))
        .collect();
    std::fs::write(&path, json!({"name": "tiny", "pages": pages}).to_string()).unwrap();

    let result = system::run(&path, Backend::Fake(NonZeroUsize::new(16).unwrap()), &cases()).await.unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(result["firstIndex"]["pagesWritten"], 3);
    assert!(result["firstIndex"]["chunksEmbedded"].as_u64().unwrap() >= 3);
    assert_eq!(result["noChangePass"]["pagesUnchanged"], 3);
    assert_eq!(result["noChangePass"]["chunksEmbedded"], 0);
    assert_eq!(result["noChangePass"]["embedRequests"], 0);
    assert_eq!(result["queries"]["failed"], 0);
    assert_eq!(result["queries"]["n"], 2);
    assert!(result["storeBytes"].as_u64().unwrap() > 0);
}

#[test]
fn the_scan_phase_writes_and_scans_an_index_of_the_size_asked() {
    let rows = crate::scan::run(&[300], 16).unwrap();
    assert_eq!(rows[0]["chunks"], 300);
    assert_eq!(rows[0]["complete"], true);
}

/// The recall figures come from `sweep::shipped_ranking`, a copy of what `Ready::rank_blocks` does: they must list the same blocks in the same order.
#[tokio::test]
async fn the_sweeps_copy_of_the_shipped_ranking_lists_what_rank_blocks_lists() {
    use std::sync::Arc;

    use logseq_mcp_server::semantic::chunker::CHUNKER_VERSION;
    use logseq_mcp_server::semantic::embedder::Embedder;
    use logseq_mcp_server::semantic::hash::hash_text;
    use logseq_mcp_server::semantic::search::SemanticSearch;
    use logseq_mcp_server::semantic::status::{IndexSite, PassEnd, State, StatusCell};
    use logseq_mcp_server::semantic::store::{Chunk, GraphId, IndexPath, IndexReader, IndexWriter, Manifest, PageLabel, PageRecord, PageSignal, PageUuid, WriterOptions};

    let embedder = FakeEmbedder::new(NonZeroUsize::new(32).unwrap());
    let dir = std::env::temp_dir().join(format!("semantic-eval-agree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let path = IndexPath::parse(&dir.join("semantic-index.sqlite"), &[]).unwrap();
    let graph = GraphId::parse("graph agree").unwrap();
    let manifest = Manifest { embedder: embedder.identity(), chunker_version: CHUNKER_VERSION, graph: graph.clone() };
    let (writer, _) = IndexWriter::open(&path, &manifest, &WriterOptions::default()).unwrap();
    // The fake embedder is a bag of words, so a short chunk that shares two words with a query is nearer than a long one that shares three: the long
    // chunk (1) holds every word of the first query and is not the nearest, which the words must change.
    let texts = [
        "the importer crashes on large files",
        "closed after a long review of the importer retry logic and the files, the garden tomatoes and the watering rota (ticket KX-4417)",
        "buy oat milk and fresh bread",
        "importer retry logic for failed files",
        "it crashes when the importer reads files",
        "importer files importer files importer files garden garden garden garden garden garden tomatoes tomatoes tomatoes",
    ];
    let mut chunks = Vec::new();
    for (n, text) in texts.iter().enumerate() {
        let vector = embedder.embed_documents(&[(*text).to_owned()]).await.unwrap().remove(0);
        chunks.push(Chunk::new(uuid(1, n + 1), hash_text(text), text, vector).unwrap());
    }
    let page = PageRecord::new(PageUuid::parse(&uuid(1, 0).as_str().to_owned()).unwrap(), PageLabel::new("page").unwrap(), PageSignal::parse("s").unwrap(), hash_text("page"), chunks).unwrap();
    writer.replace_page(&page).unwrap();
    writer.mark_reconciled().unwrap();
    drop(writer);

    let status = Arc::new(StatusCell::staged(Some(IndexSite { path: path.clone(), graph }), |s| {
        s.state = State::Idle;
        s.pages_total = Some(1);
        s.pages_indexed = 1;
        s.chunks = 6;
        s.last_pass = Some(PassEnd::Finished);
    }));
    let search = SemanticSearch::with_embedder(status, embedder.clone());
    let reader = IndexReader::open(&path, &manifest, std::time::Duration::from_secs(5)).unwrap();
    // (query, whether the words must change the order the vectors give): a code and words, where only a long chunk holds all of them; words
    // that are in four chunks, whose order the words list sets; and a question no chunk holds every word of
    for (query, words_change_it) in [("importer files KX-4417", true), ("importer files", true), ("why does the importer crash on large files", false)] {
        let vector = embedder.embed_query(query).await.unwrap();
        let keys: Vec<String> = reader.top_k(&vector, 200, None).unwrap().hits.iter().map(|hit| format!("{}|{}", hit.block.as_str(), hit.hash.as_str())).collect();
        let by_meaning: Vec<String> = keys.iter().map(|key| key.split('|').next().unwrap().to_owned()).collect();
        let copy = crate::sweep::shipped_ranking(&reader, &keys, query).unwrap();
        let mut seen = std::collections::HashSet::new();
        let copy_blocks: Vec<String> = copy.iter().map(|key| key.split('|').next().unwrap().to_owned()).filter(|block| seen.insert(block.clone())).collect();
        let shipped = search.prepare(query).await.unwrap().rank_blocks(None).await.unwrap();
        let shipped_blocks: Vec<String> = shipped.order.iter().map(|block| block.as_str().to_owned()).collect();
        assert_eq!(copy_blocks, shipped_blocks, "{query}");
        // the precondition that makes the test bite: the words move something, or (for the question) they do not
        if words_change_it {
            assert_ne!(shipped_blocks, by_meaning, "{query}: the vectors alone already give this order, so the test would pass without the words");
        } else {
            assert_eq!(shipped_blocks, by_meaning, "{query}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
