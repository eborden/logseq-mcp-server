//! The outline-aware chunker (#787) on made-up pages (BR-0001): what it returns for a flat page, a
//! deep tree, a journal day, an over-long block, empty and property-only blocks, and Unicode. The
//! invariants of the issue (deterministic, none empty, none over the cap, every block's text in one
//! chunk) are checked on every page.

use logseq_mcp_server::edn::BlockUuid;
use logseq_mcp_server::semantic::chunker::{Block, CHUNKER_VERSION, Chunk, ChunkOptions, MAX_CHUNK_CHARS, Page, TARGET_CHUNK_CHARS, chunk_page, chunk_page_with};

fn uuid(n: usize) -> BlockUuid {
    BlockUuid::parse(&format!("00000000-0000-4000-8000-{n:012}")).unwrap()
}

/// A block whose uuid is `n`, with children.
fn block(n: usize, content: &str, children: Vec<Block>) -> Block {
    Block { uuid: uuid(n), content: content.to_owned(), children }
}

fn leaf(n: usize, content: &str) -> Block {
    block(n, content, Vec::new())
}

fn page(name: &str, blocks: Vec<Block>) -> Page {
    Page { name: name.to_owned(), is_journal: false, blocks }
}

fn journal(name: &str, blocks: Vec<Block>) -> Page {
    Page { name: name.to_owned(), is_journal: true, blocks }
}

/// `n` characters of made-up sentences, each tagged `tag` so that no text is part of another.
fn prose(tag: &str, n: usize) -> String {
    let mut text = String::new();
    let mut i = 0;
    while text.chars().count() < n {
        text.push_str(&format!("{tag} sentence {i} says something about the apple orchard. "));
        i += 1;
    }
    text.chars().take(n).collect::<String>().trim_end().to_owned()
}

/// The text of a chunk without its breadcrumb line.
fn body(chunk: &Chunk) -> &str {
    chunk.text.split_once('\n').map_or(chunk.text.as_str(), |(_, body)| body)
}

fn count(text: &str) -> usize {
    text.chars().count()
}

/// The invariants that hold for any page. `texts` are the blocks that must each appear whole in
/// exactly one chunk body (none of them is split, and none is part of another).
fn assert_invariants(page: &Page, chunks: &[Chunk], texts: &[&str]) {
    assert_eq!(chunks, chunk_page(page), "the same page gives the same chunks");
    let mut keys: Vec<(&BlockUuid, usize)> = chunks.iter().map(|chunk| (&chunk.block_uuid, chunk.piece)).collect();
    keys.sort_by_key(|(uuid, piece)| (uuid.as_str(), *piece));
    keys.dedup();
    assert_eq!(keys.len(), chunks.len(), "(block_uuid, piece) is not unique");
    for chunk in chunks {
        assert!(!chunk.text.trim().is_empty(), "an empty chunk");
        assert!(count(&chunk.text) <= MAX_CHUNK_CHARS, "a chunk of {} characters", count(&chunk.text));
    }
    for text in texts {
        let found = chunks.iter().filter(|chunk| body(chunk).contains(text)).count();
        assert_eq!(found, 1, "{text:?} is in {found} chunks");
    }
}

#[test]
fn the_size_target_is_under_the_cap() {
    assert!(TARGET_CHUNK_CHARS < MAX_CHUNK_CHARS);
    assert_eq!(CHUNKER_VERSION, 1);
}

#[test]
fn an_empty_page_has_no_chunks() {
    let p = page("Empty", Vec::new());
    assert_invariants(&p, &chunk_page(&p), &[]);
    assert!(chunk_page(&p).is_empty());
}

#[test]
fn one_block_is_one_chunk_with_the_page_title_first() {
    let p = page("Project Atlas", vec![leaf(1, "Order the apple crates")]);
    let chunks = chunk_page(&p);
    assert_eq!(chunks, vec![Chunk { block_uuid: uuid(1), piece: 0, text: "Project Atlas\nOrder the apple crates".to_owned() }]);
    assert_invariants(&p, &chunks, &["Order the apple crates"]);
}

#[test]
fn small_sibling_blocks_merge_into_one_chunk_anchored_at_the_first() {
    let p = page("Shopping", vec![leaf(1, "Apples"), leaf(2, "Pears"), leaf(3, "Plums")]);
    let chunks = chunk_page(&p);
    assert_eq!(chunks, vec![Chunk { block_uuid: uuid(1), piece: 0, text: "Shopping\nApples\nPears\nPlums".to_owned() }]);
    assert_invariants(&p, &chunks, &["Apples", "Pears", "Plums"]);
}

#[test]
fn siblings_merge_up_to_the_target_and_no_further() {
    let texts: Vec<String> = (0..4).map(|n| prose(&format!("b{n}"), 300)).collect();
    let p = page("Flat", texts.iter().enumerate().map(|(n, t)| leaf(n + 1, t)).collect());
    let chunks = chunk_page(&p);
    // two 300-character blocks fit the 800-character target, three do not
    assert_eq!(chunks.iter().map(|c| c.block_uuid.clone()).collect::<Vec<_>>(), vec![uuid(1), uuid(3)]);
    assert!(chunks.iter().all(|c| count(&c.text) <= TARGET_CHUNK_CHARS));
    assert_invariants(&p, &chunks, &texts.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn chunks_follow_document_order() {
    let texts: Vec<String> = (0..5).map(|n| prose(&format!("b{n}"), 700)).collect();
    let p = page("Ordered", texts.iter().enumerate().map(|(n, t)| leaf(n + 1, t)).collect());
    let chunks = chunk_page(&p);
    assert_eq!(chunks.iter().map(|c| c.block_uuid.clone()).collect::<Vec<_>>(), (1..=5).map(uuid).collect::<Vec<_>>());
    assert_invariants(&p, &chunks, &texts.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn a_subtree_that_fits_is_one_chunk_anchored_at_its_root() {
    let p = page("Notes", vec![block(1, "Trip plan", vec![leaf(2, "Book the train"), leaf(3, "Pack the bags")])]);
    let chunks = chunk_page(&p);
    assert_eq!(chunks, vec![Chunk { block_uuid: uuid(1), piece: 0, text: "Notes\nTrip plan\nBook the train\nPack the bags".to_owned() }]);
}

#[test]
fn a_deep_tree_carries_its_ancestors_as_a_breadcrumb() {
    let own: Vec<String> = (0..4).map(|n| prose(&format!("level{n}"), 250)).collect();
    let tree = block(1, &own[0], vec![block(2, &own[1], vec![block(3, &own[2], vec![leaf(4, &own[3])])])]);
    let p = page("Deep", vec![tree]);
    let chunks = chunk_page(&p);
    let crumb = |text: &str| -> String { text.chars().take(57).collect::<String>().trim_end().to_owned() + "..." };
    // the whole tree is about 1000 characters, and so are the three levels under the root: the first
    // two levels each give their own text a chunk, the last two fit together under their ancestors
    assert_eq!(chunks.iter().map(|c| c.block_uuid.clone()).collect::<Vec<_>>(), vec![uuid(1), uuid(2), uuid(3)]);
    assert_eq!(chunks[0].text, format!("Deep\n{}", own[0]));
    assert_eq!(chunks[1].text, format!("Deep > {}\n{}", crumb(&own[0]), own[1]));
    let last = chunks.last().unwrap();
    assert_eq!(last.text, format!("Deep > {} > {}\n{}\n{}", crumb(&own[0]), crumb(&own[1]), own[2], own[3]));
    assert_invariants(&p, &chunks, &own.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn a_long_ancestor_line_is_cut_in_the_breadcrumb() {
    let parent = format!("{} {}", "word".repeat(30), prose("p", 900));
    let kid = prose("k", 600);
    let p = page("Crumbs", vec![block(1, &parent, vec![leaf(2, &kid)])]);
    let chunks = chunk_page(&p);
    let prefix = chunks.last().unwrap().text.lines().next().unwrap().to_owned();
    assert_eq!(count(&prefix), "Crumbs > ".len() + 60);
    assert!(prefix.ends_with("..."));
    assert_invariants(&p, &chunks, &[&parent, &kid]);
}

#[test]
fn a_very_deep_outline_keeps_the_breadcrumb_short() {
    let mut tree = leaf(40, &prose("bottom", 700));
    for n in (1..40).rev() {
        tree = block(n, &prose(&format!("lv{n:02}"), 700), vec![tree]);
    }
    let p = page("Very deep", vec![tree]);
    let chunks = chunk_page(&p);
    assert_eq!(chunks.len(), 40);
    for chunk in &chunks {
        let prefix = chunk.text.lines().next().unwrap();
        assert!(count(prefix) <= 100 + 2 * 3 + 3 + 240, "a breadcrumb of {} characters", count(prefix));
    }
    assert!(chunks.last().unwrap().text.starts_with("Very deep > ... > "));
    assert_invariants(&p, &chunks, &[]);
}

#[test]
fn a_journal_day_is_one_chunk() {
    let p = journal("Jan 1st, 2025", vec![leaf(1, "Walked by the river"), block(2, "Cooked", vec![leaf(3, "Soup"), leaf(4, "Bread")])]);
    let chunks = chunk_page(&p);
    assert_eq!(chunks, vec![Chunk { block_uuid: uuid(1), piece: 0, text: "Jan 1st, 2025\nWalked by the river\nCooked\nSoup\nBread".to_owned() }]);
}

#[test]
fn a_journal_day_between_the_target_and_the_cap_is_still_one_chunk() {
    let texts: Vec<String> = (0..4).map(|n| prose(&format!("entry{n}"), 350)).collect();
    let p = journal("Jan 2nd, 2025", texts.iter().enumerate().map(|(n, t)| leaf(n + 1, t)).collect());
    let chunks = chunk_page(&p);
    assert_eq!(chunks.len(), 1);
    assert_invariants(&p, &chunks, &texts.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn a_journal_day_over_the_cap_falls_back_to_the_outline_rules() {
    let texts: Vec<String> = (0..6).map(|n| prose(&format!("entry{n}"), 500)).collect();
    let p = journal("Jan 3rd, 2025", texts.iter().enumerate().map(|(n, t)| leaf(n + 1, t)).collect());
    let chunks = chunk_page(&p);
    assert!(chunks.len() > 1);
    assert_eq!(chunks[0].block_uuid, uuid(1));
    assert_invariants(&p, &chunks, &texts.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn an_over_long_block_is_split_on_sentences_and_keeps_its_anchor() {
    let long = prose("long", 5000);
    let p = page("Essay", vec![leaf(7, &long)]);
    let chunks = chunk_page(&p);
    assert!(chunks.len() >= 4, "{} chunks", chunks.len());
    assert!(chunks.iter().all(|c| c.block_uuid == uuid(7) && c.text.starts_with("Essay\n")));
    // the pieces of one block are told apart by their index, from 0, in text order
    assert_eq!(chunks.iter().map(|c| c.piece).collect::<Vec<_>>(), (0..chunks.len()).collect::<Vec<_>>());
    // a cut falls where a sentence ends
    // (the last piece ends where the made-up text was cut)
    assert!(chunks[..chunks.len() - 1].iter().all(|c| body(c).ends_with("orchard.")));
    // nothing is lost but the white space at the cuts
    let joined: String = chunks.iter().map(body).collect::<Vec<_>>().concat();
    assert_eq!(joined.split_whitespace().collect::<String>(), long.split_whitespace().collect::<String>());
    assert_invariants(&p, &chunks, &[]);
}

#[test]
fn an_over_long_block_is_split_on_paragraphs_first() {
    let first = prose("first", 900);
    let second = prose("second", 900);
    let long = format!("{first}\n\n{second}");
    let p = page("Essay", vec![leaf(1, &long)]);
    let chunks = chunk_page(&p);
    assert_eq!(chunks.iter().map(body).collect::<Vec<_>>(), vec![first.as_str(), second.as_str()]);
    assert_invariants(&p, &chunks, &[]);
}

#[test]
fn a_block_with_no_boundary_is_cut_at_the_cap() {
    let long = "x".repeat(4000);
    let p = page("Blob", vec![leaf(1, &long)]);
    let chunks = chunk_page(&p);
    assert_eq!(chunks.iter().map(|c| count(body(c))).sum::<usize>(), 4000);
    assert!(chunks.len() >= 3);
    assert_invariants(&p, &chunks, &[]);
}

#[test]
fn a_long_block_still_carries_its_children_under_its_own_breadcrumb() {
    let long = prose("long", 2500);
    let kid = prose("kid", 300);
    let p = page("Essay", vec![block(1, &long, vec![leaf(2, &kid)])]);
    let chunks = chunk_page(&p);
    let last = chunks.last().unwrap();
    assert_eq!(last.block_uuid, uuid(2));
    assert_eq!(last.piece, 0);
    assert!(chunks[..chunks.len() - 1].iter().all(|c| c.block_uuid == uuid(1)));
    assert!(last.text.starts_with("Essay > long sentence 0 says something about the apple orchard."), "{}", last.text);
    assert_invariants(&p, &chunks, &[&kid]);
}

#[test]
fn empty_and_blank_blocks_are_skipped() {
    let p = page("Sparse", vec![leaf(1, ""), leaf(2, "   \n  "), leaf(3, "Real text"), block(4, "", vec![leaf(5, "Under an empty parent")])]);
    let chunks = chunk_page(&p);
    assert_eq!(chunks, vec![Chunk { block_uuid: uuid(3), piece: 0, text: "Sparse\nReal text\nUnder an empty parent".to_owned() }]);
    assert_invariants(&p, &chunks, &["Real text", "Under an empty parent"]);
}

#[test]
fn a_page_of_only_empty_and_property_blocks_has_no_chunks() {
    let p = page("Bare", vec![leaf(1, "title:: Bare\nalias:: Plain"), leaf(2, ""), leaf(3, "id:: 00000000-0000-4000-8000-000000000099"), leaf(4, "collapsed:: true")]);
    assert!(chunk_page(&p).is_empty());
}

#[test]
fn a_property_only_block_is_skipped_but_its_children_are_not() {
    let p = page("Props", vec![block(1, "status:: open\nowner:: Alice", vec![leaf(2, "Child text")])]);
    let chunks = chunk_page(&p);
    assert_eq!(chunks, vec![Chunk { block_uuid: uuid(2), piece: 0, text: "Props\nChild text".to_owned() }]);
}

#[test]
fn bookkeeping_properties_are_dropped_from_a_block_with_text_and_others_stay() {
    let p = page("Props", vec![leaf(1, "Pick the apples\nstatus:: open\nid:: 00000000-0000-4000-8000-000000000001\ncollapsed:: true")]);
    assert_eq!(chunk_page(&p)[0].text, "Props\nPick the apples\nstatus:: open");
}

#[test]
fn only_the_property_run_after_the_first_line_loses_id_and_collapsed() {
    let id = "id:: 00000000-0000-4000-8000-000000000001";
    // the run keeps its order, and its other properties
    let p = page("Props", vec![leaf(1, &format!("Title\nstatus:: open\n{id}\ncollapsed:: true\nbody text"))]);
    assert_eq!(chunk_page(&p)[0].text, "Props\nTitle\nstatus:: open\nbody text");
    // a block that starts with its properties
    let p = page("Props", vec![leaf(1, &format!("{id}\ncollapsed:: true\nBody first"))]);
    assert_eq!(chunk_page(&p)[0].text, "Props\nBody first");
}

#[test]
fn id_and_collapsed_lines_in_prose_or_a_code_fence_are_the_authors_text() {
    let id = "id:: 00000000-0000-4000-8000-000000000001";
    // in a fence below the first line
    let fenced = format!("Example config\n```\n{id}\ncollapsed:: true\n```");
    let p = page("Props", vec![leaf(1, &fenced)]);
    assert_eq!(chunk_page(&p)[0].text, format!("Props\n{fenced}"));
    // in a block whose first line opens the fence
    let fenced = format!("```yaml\n{id}\n```");
    let p = page("Props", vec![leaf(1, &fenced)]);
    assert_eq!(chunk_page(&p)[0].text, format!("Props\n{fenced}"));
    // in the body, after text that is not a property
    let p = page("Props", vec![leaf(1, "Notes\nstatus:: open\nthe word below is prose\ncollapsed:: true\nmore prose")]);
    assert_eq!(chunk_page(&p)[0].text, "Props\nNotes\nstatus:: open\nthe word below is prose\ncollapsed:: true\nmore prose");
    // after a blank line the run is over
    let p = page("Props", vec![leaf(1, "Notes\n\ncollapsed:: true")]);
    assert_eq!(chunk_page(&p)[0].text, "Props\nNotes\n\ncollapsed:: true");
}

#[test]
fn links_tags_and_block_refs_stay_as_written() {
    let text = "Call [[Alice]] about #orchard and ((00000000-0000-4000-8000-000000000077))";
    let p = page("Refs", vec![leaf(1, text)]);
    assert_eq!(chunk_page(&p)[0].text, format!("Refs\n{text}"));
}

#[test]
fn windows_line_endings_become_newlines() {
    let p = page("CRLF", vec![leaf(1, "one\r\ntwo")]);
    assert_eq!(chunk_page(&p)[0].text, "CRLF\none\ntwo");
}

#[test]
fn unicode_is_counted_and_cut_by_characters() {
    let accents = "Crème brûlée, façade, naïve, jalapeño. ".repeat(60);
    let cjk = "苹果园里有很多苹果树。".repeat(300);
    let emoji = "🍎🍐🍊 ".repeat(500);
    let p = page("Ünïcödé 日本語", vec![leaf(1, &accents), leaf(2, &cjk), leaf(3, &emoji), leaf(4, "Ça va 👨‍👩‍👧")]);
    let chunks = chunk_page(&p);
    assert!(chunks.iter().all(|c| c.text.starts_with("Ünïcödé 日本語\n")));
    // the Chinese text is cut after a full stop
    let cjk_chunks: Vec<&Chunk> = chunks.iter().filter(|c| c.block_uuid == uuid(2)).collect();
    assert!(cjk_chunks.len() >= 2);
    assert!(cjk_chunks.iter().all(|c| body(c).ends_with('。')));
    assert!(chunks.last().unwrap().text.ends_with("Ça va 👨‍👩‍👧"));
    assert_invariants(&p, &chunks, &["Ça va 👨‍👩‍👧"]);
}

#[test]
fn a_long_page_title_is_cut() {
    let p = page(&"Long title ".repeat(40), vec![leaf(1, "Text")]);
    let chunks = chunk_page(&p);
    let prefix = chunks[0].text.lines().next().unwrap();
    assert_eq!(count(prefix), 100);
    assert!(prefix.ends_with("..."));
}

#[test]
fn a_page_with_no_name_has_no_title_line() {
    let p = page("", vec![leaf(1, "Text")]);
    assert_eq!(chunk_page(&p)[0].text, "Text");
}

/// A chain of `depth` blocks, each the only child of the one before, built from the bottom up so
/// that building it takes no recursion.
fn chain(depth: usize, content: impl Fn(usize) -> String) -> Block {
    let mut tree = leaf(depth, &content(depth));
    for n in (1..depth).rev() {
        tree = block(n, &content(n), vec![tree]);
    }
    tree
}

/// Every block's one-line text is in exactly one chunk, in page order, and no chunk is over the cap.
/// The chunks are not compared with `assert_eq!` and the blocks not cloned or printed: those recurse
/// once per level, and the point is that the chunker does not.
fn assert_chain_chunked(depth: usize) {
    let text = |n: usize| format!("level {n} says something about the apple orchard");
    let p = page("Chain", vec![chain(depth, text)]);
    let chunks = chunk_page(&p);
    let lines: Vec<&str> = chunks.iter().flat_map(|c| c.text.lines().skip(1)).collect();
    assert_eq!(lines.len(), depth);
    assert!(lines.iter().enumerate().all(|(i, line)| *line == text(i + 1)), "a level is missing, repeated or out of order");
    assert!(chunks.iter().all(|c| count(&c.text) <= MAX_CHUNK_CHARS && c.piece == 0));
    assert_eq!(chunks[0].block_uuid, uuid(1));
    assert!(chunks.iter().all(|c| c.text.lines().next().unwrap().starts_with("Chain")));
    assert!(chunks.last().unwrap().text.lines().next().unwrap().contains(" > ... > "));
    let mut anchors: Vec<&BlockUuid> = chunks.iter().map(|c| &c.block_uuid).collect();
    anchors.dedup();
    assert_eq!(anchors.len(), chunks.len(), "two chunks of one anchor");
}

#[test]
fn a_chain_a_thousand_blocks_deep_is_chunked() {
    assert_chain_chunked(1000);
}

#[test]
fn a_chain_twenty_thousand_blocks_deep_is_chunked_on_the_test_stack() {
    // 20000 levels overflowed a 2 MB stack in the walk and in the drop of the tree, and the work
    // was cubic in the depth; now both are loops and the work is linear in the blocks
    assert_chain_chunked(20_000);
}

#[test]
fn a_chain_of_empty_blocks_around_one_text_is_one_chunk() {
    let text = |n: usize| if n == 15_000 { "The only text".to_owned() } else { String::new() };
    for is_journal in [false, true] {
        let p = Page { name: "Hollow".to_owned(), is_journal, blocks: vec![chain(20_000, text)] };
        let chunks = chunk_page(&p);
        assert_eq!(chunks.len(), 1);
        assert_eq!((chunks[0].block_uuid.clone(), chunks[0].piece, chunks[0].text.as_str()), (uuid(15_000), 0, "Hollow\nThe only text"));
    }
}

#[test]
fn a_page_of_wide_and_deep_blocks_is_chunked_in_one_pass() {
    // 200 top-level blocks, each a chain of 100: the cost of a block does not depend on how many are
    // above or beside it
    let blocks: Vec<Block> = (0..200)
        .map(|w| {
            let mut tree = leaf(w * 1000 + 100, &format!("w{w} level 100"));
            for d in (1..100).rev() {
                tree = block(w * 1000 + d, &format!("w{w} level {d}"), vec![tree]);
            }
            tree
        })
        .collect();
    let chunks = chunk_page(&page("Grid", blocks));
    let lines = chunks.iter().flat_map(|c| c.text.lines().skip(1)).count();
    assert_eq!(lines, 200 * 100);
}

/// FNV-1a, which is fixed by its definition, so the pinned value below does not depend on a
/// library version or on `std`'s hasher.
fn fnv1a(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// The exact output on a fixed set of made-up pages, as a hash. A change to what the chunker returns
/// for some page changes it, and that must come with a bump of `CHUNKER_VERSION` (the index manifest
/// records it, and a bump rebuilds the index). If this fails: decide whether the change is meant,
/// bump `CHUNKER_VERSION`, and update both values here in the same commit.
#[test]
fn the_output_on_a_fixed_page_set_is_pinned_to_the_chunker_version() {
    let long = prose("long", 3000);
    let kids: Vec<Block> = (0..5).map(|n| leaf(20 + n, &prose(&format!("kid{n}"), 350))).collect();
    let pages = vec![
        page("Project Atlas", vec![leaf(1, "title:: Project Atlas"), block(2, "Tasks\nid:: 00000000-0000-4000-8000-000000000002", vec![leaf(3, "Order crates"), leaf(4, "Call [[Alice]] #orchard")])]),
        page("Essay", vec![block(10, &long, vec![leaf(11, "A short reply")])]),
        page("Wide", vec![block(19, &prose("parent", 400), kids)]),
        journal("Jan 4th, 2025", vec![leaf(30, "Walked"), block(31, "Cooked", vec![leaf(32, "Soup\r\nBread")])]),
        journal("Jan 5th, 2025", (0..6).map(|n| leaf(40 + n, &prose(&format!("entry{n}"), 500))).collect()),
        page("Ünïcödé 日本語", vec![leaf(50, &"苹果园里有很多苹果树。".repeat(200)), leaf(51, "Ça va 👨\u{200d}👩\u{200d}👧")]),
    ];
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut total = 0;
    for p in &pages {
        for chunk in chunk_page(p) {
            fnv1a(&mut hash, chunk.block_uuid.as_str().as_bytes());
            fnv1a(&mut hash, &chunk.piece.to_le_bytes());
            fnv1a(&mut hash, chunk.text.as_bytes());
            fnv1a(&mut hash, &[0]);
            total += 1;
        }
    }
    assert_eq!((CHUNKER_VERSION, total, hash), (1, 18, 3_342_839_530_301_589_520), "the chunker's output changed: bump CHUNKER_VERSION and update this pin");
}

// ---- the options the retrieval eval turns (#790) ----

/// A page of 40 short sibling blocks under one parent, so the size target decides how they merge.
fn many_small_blocks() -> Page {
    let children: Vec<Block> = (2..=41).map(|n| leaf(n, &format!("note {n} about the apple orchard and the cider press, {}", prose(&format!("t{n}"), 40)))).collect();
    page("Orchard notes", vec![block(1, "Orchard", children)])
}

#[test]
fn the_default_options_are_what_the_server_runs_with() {
    assert_eq!(ChunkOptions::default(), ChunkOptions { target_chars: TARGET_CHUNK_CHARS, breadcrumb: true });
    let page = many_small_blocks();
    assert_eq!(chunk_page_with(&page, ChunkOptions::default()), chunk_page(&page));
}

#[test]
fn a_smaller_target_makes_more_chunks_none_over_it_and_the_same_text_is_kept() {
    let page = many_small_blocks();
    let small = chunk_page_with(&page, ChunkOptions { target_chars: 300, breadcrumb: true });
    let large = chunk_page_with(&page, ChunkOptions { target_chars: 1600, breadcrumb: true });
    assert!(small.len() > chunk_page(&page).len() && chunk_page(&page).len() > large.len(), "{} {} {}", small.len(), chunk_page(&page).len(), large.len());
    assert!(small.iter().all(|chunk| count(&chunk.text) <= 300), "no chunk over the target when each block fits it");
    // every block's text is in exactly one chunk body, at any size
    for chunks in [&small, &large] {
        for n in 2..=41 {
            let needle = format!("note {n} about");
            assert_eq!(chunks.iter().filter(|chunk| body(chunk).contains(&needle)).count(), 1, "{needle}");
        }
    }
}

#[test]
fn without_the_breadcrumb_a_chunk_is_its_text_and_nothing_else() {
    let page = many_small_blocks();
    let with = chunk_page_with(&page, ChunkOptions { target_chars: 800, breadcrumb: true });
    let without = chunk_page_with(&page, ChunkOptions { target_chars: 800, breadcrumb: false });
    assert!(with.iter().skip(1).all(|chunk| chunk.text.starts_with("Orchard notes > Orchard\n")));
    assert!(with[0].text.starts_with("Orchard notes\n"));
    assert!(without.iter().all(|chunk| !chunk.text.contains("Orchard notes") && !chunk.text.contains(" > ")), "{:?}", without.first());
    assert_eq!(without[0].text, "Orchard", "the parent's own text is a chunk with nothing before it");
    assert!(without[1].text.starts_with("note 2 about"));
    // the texts are the same blocks, so the bodies joined are the same
    let joined = |chunks: &[Chunk]| chunks.iter().map(|chunk| body(chunk).to_owned()).collect::<Vec<_>>().join("\n");
    let bare = without.iter().map(|chunk| chunk.text.clone()).collect::<Vec<_>>().join("\n");
    assert!(joined(&with).contains("note 2 about") && bare.contains("note 41 about"));
    // a journal day is a chunk of its text alone too
    let day = journal("Dec 1st, 2025", vec![leaf(1, "walked to the market"), leaf(2, "bought pears")]);
    let chunks = chunk_page_with(&day, ChunkOptions { target_chars: 800, breadcrumb: false });
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].text, "walked to the market\nbought pears");
}

#[test]
fn a_target_over_the_cap_counts_as_the_cap_and_a_chunk_is_never_over_the_cap() {
    let page = many_small_blocks();
    let at_cap = chunk_page_with(&page, ChunkOptions { target_chars: MAX_CHUNK_CHARS, breadcrumb: true });
    let over = chunk_page_with(&page, ChunkOptions { target_chars: 100_000, breadcrumb: true });
    assert_eq!(at_cap, over);
    assert!(over.iter().all(|chunk| count(&chunk.text) <= MAX_CHUNK_CHARS));
}
