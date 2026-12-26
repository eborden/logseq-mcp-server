//! The reads, over a connection or a transaction. The reader runs them on a snapshot, so each answer is of one moment.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};

use crate::edn::BlockUuid;

use super::vector::{BYTES_PER_COORDINATE, dot_packed, f16_bits_to_f32, to_unit};
use super::{
    ContentHash, Coverage, Hit, KeywordHit, Keywords, LeftOutPages, MAX_CANDIDATE_BLOCKS, MAX_CANDIDATE_PAGES, MAX_CHUNKS_PER_PAGE, MAX_FTS_LIMIT, MAX_INDEXED_PAGES, MAX_KEYWORDS, MAX_SCAN_CHUNKS, MAX_TOP_K, PageEntry,
    PageLabel, PageSignal, PageUuid, StoreError, TopK, sql,
};

/// Every page the index holds, by uuid. Over [`MAX_INDEXED_PAGES`] is an error and not a cut list: a reconciler that
/// believed a short list complete would index the rest again and again.
pub(super) fn indexed_pages(conn: &Connection) -> Result<Vec<PageEntry>, StoreError> {
    let mut statement = conn.prepare("SELECT page_uuid, page_name, signal, content_hash, indexed_at_ms FROM page ORDER BY page_uuid LIMIT ?1").map_err(sql)?;
    let rows = statement
        .query_map([(MAX_INDEXED_PAGES + 1) as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, i64>(4)?))
        })
        .map_err(sql)?;
    let mut pages = Vec::new();
    for row in rows {
        let (page, name, signal, hash, checked_at_ms) = row.map_err(sql)?;
        pages.push(PageEntry {
            page: stored(PageUuid::parse(&page))?,
            label: stored(PageLabel::new(&name))?,
            signal: stored(PageSignal::parse(&signal))?,
            content_hash: stored(ContentHash::parse(&hash))?,
            checked_at_ms,
        });
    }
    if pages.len() > MAX_INDEXED_PAGES {
        return Err(StoreError::TooLarge("the index holds more than 200000 pages"));
    }
    Ok(pages)
}

/// The condition that leaves out the rows of the pages bound as the two JSON lists of [`LeftOutPages::as_json`], at the parameters
/// `uuids` and `names`. `column` is the row's page uuid, one of the fixed names this module passes.
fn not_left_out(column: &str, uuids: usize, names: usize) -> String {
    format!("{column} NOT IN (SELECT page_uuid FROM page WHERE page_uuid IN (SELECT value FROM json_each(?{uuids})) OR page_name IN (SELECT value FROM json_each(?{names})))")
}

/// What the index holds, less the pages of `left_out`.
pub(super) fn coverage(conn: &Connection, left_out: &LeftOutPages) -> Result<Coverage, StoreError> {
    let left_out = left_out.as_json()?;
    let count = |table: &str| -> Result<u64, StoreError> {
        let n: i64 = match &left_out {
            Some(json) => conn.query_row(&format!("SELECT count(*) FROM {table} WHERE {}", not_left_out("page_uuid", 1, 2)), params_from_iter(json), |row| row.get(0)),
            None => conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)),
        }
        .map_err(sql)?;
        Ok(n.max(0) as u64)
    };
    let last_reconciled_ms = conn.query_row("SELECT last_reconciled_ms FROM meta WHERE id = 1", [], |row| row.get::<_, Option<i64>>(0)).map_err(sql)?;
    Ok(Coverage { pages: count("page")?, chunks: count("chunk")?, last_reconciled_ms })
}

/// The stored vector of each of `keys` that the index holds, as unit vectors of `dimension` coordinates. A key the index does not hold
/// has no entry. At most [`MAX_CHUNKS_PER_PAGE`] keys: a caller asks about one page's chunks at a time.
pub(super) fn stored_vectors(conn: &Connection, dimension: usize, keys: &[(BlockUuid, ContentHash)]) -> Result<HashMap<(BlockUuid, ContentHash), Vec<f32>>, StoreError> {
    if keys.len() > MAX_CHUNKS_PER_PAGE {
        return Err(StoreError::TooLarge("more than 2000 chunk keys were asked for at once"));
    }
    let mut statement = conn.prepare("SELECT vector FROM chunk WHERE block_uuid = ?1 AND content_hash = ?2").map_err(sql)?;
    let mut found = HashMap::with_capacity(keys.len());
    for (block, hash) in keys {
        let blob: Option<Vec<u8>> = match statement.query_row(params![block.as_str(), hash.as_str()], |row| row.get(0)) {
            Ok(blob) => Some(blob),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => return Err(sql(error)),
        };
        let Some(blob) = blob else { continue };
        if blob.len() != dimension * BYTES_PER_COORDINATE {
            return Err(StoreError::Internal("the index holds a vector of another length than its manifest says"));
        }
        let vector = blob.chunks_exact(BYTES_PER_COORDINATE).map(|pair| f16_bits_to_f32(u16::from_le_bytes([pair[0], pair[1]]))).collect();
        found.insert((block.clone(), hash.clone()), vector);
    }
    Ok(found)
}

/// A stored value that no longer parses means the file was changed by something else.
fn stored<T>(parsed: Result<T, StoreError>) -> Result<T, StoreError> {
    parsed.map_err(|_| StoreError::Internal("the index holds a value this build can't read"))
}

fn stored_block(value: &str) -> Result<BlockUuid, StoreError> {
    BlockUuid::parse(value).map_err(|_| StoreError::Internal("the index holds a value this build can't read"))
}

/// A chunk in the heap of the best so far. Ordered so that the *worst* candidate is the greatest, which is what a
/// bounded max-heap pops: lower score is worse, and at equal scores the later-stored chunk is worse.
struct Candidate {
    score: f32,
    id: i64,
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Candidate {}
impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        other.score.total_cmp(&self.score).then(self.id.cmp(&other.id))
    }
}

/// Which chunks a vector search compares with the query.
#[derive(Clone, Copy)]
pub(super) enum Candidates<'a> {
    /// Every chunk of the index.
    All,
    /// The chunks of these pages (at most [`MAX_CANDIDATE_PAGES`]).
    Pages(&'a [PageUuid]),
    /// The chunks anchored at these blocks (at most [`MAX_CANDIDATE_BLOCKS`]): a search that has already filtered the graph's blocks.
    Blocks(&'a [BlockUuid]),
}

/// The `k` chunks nearest `query` by cosine similarity: a scan of every chunk of `candidates`, keeping the
/// best `k`, so memory is bounded by `k` and the scan by [`MAX_SCAN_CHUNKS`]. `query` need not be unit length.
/// The candidate filter is in the SQL, so the cap counts the candidate chunks and not every row of the table: a candidate past
/// the cap makes `complete` false whatever rows came before it.
pub(super) fn top_k(conn: &Connection, dimension: usize, query: &[f32], k: usize, candidates: Candidates<'_>, left_out: &LeftOutPages) -> Result<TopK, StoreError> {
    top_k_capped(conn, dimension, query, k, candidates, left_out, MAX_SCAN_CHUNKS)
}

/// [`top_k`] with the scan cap as an argument, so a test can reach it at a small size.
fn top_k_capped(conn: &Connection, dimension: usize, query: &[f32], k: usize, candidates: Candidates<'_>, left_out: &LeftOutPages, max_scan: usize) -> Result<TopK, StoreError> {
    if !(1..=MAX_TOP_K).contains(&k) {
        return Err(StoreError::Invalid("k must be from 1 to 200"));
    }
    if query.len() != dimension {
        return Err(StoreError::Invalid("the query vector's length is not the index's dimension"));
    }
    let query = to_unit(query).ok_or(StoreError::Invalid("the query vector is empty, has a coordinate that is not a finite number, or has no length"))?;
    let json_of = |values: Vec<&str>| serde_json::to_string(&values).map_err(|_| StoreError::Internal("the candidates could not be written as JSON"));
    let (only, column): (Option<String>, &str) = match candidates {
        Candidates::Pages(pages) if pages.len() > MAX_CANDIDATE_PAGES => return Err(StoreError::TooLarge("more than 1000 candidate pages")),
        Candidates::Pages(pages) => (Some(json_of(pages.iter().map(PageUuid::as_str).collect())?), "page_uuid"),
        Candidates::Blocks(blocks) if blocks.len() > MAX_CANDIDATE_BLOCKS => return Err(StoreError::TooLarge("more than 20000 candidate blocks")),
        Candidates::Blocks(blocks) => (Some(json_of(blocks.iter().map(BlockUuid::as_str).collect())?), "block_uuid"),
        Candidates::All => (None, ""),
    };
    // The candidate filter and the pages left out are both in the SQL, so neither takes a place among the `k` or a row of the scan.
    let mut bound = vec![Value::Integer((max_scan + 1) as i64)];
    let mut conditions = Vec::new();
    if let Some(json) = only {
        bound.push(Value::Text(json));
        // `column` is one of two fixed names above, never a value from the caller.
        conditions.push(format!("{column} IN (SELECT value FROM json_each(?2))"));
    }
    if let Some([uuids, names]) = left_out.as_json()? {
        bound.extend([Value::Text(uuids), Value::Text(names)]);
        conditions.push(not_left_out("page_uuid", bound.len() - 1, bound.len()));
    }
    let only_these = if conditions.is_empty() { String::new() } else { format!(" WHERE {}", conditions.join(" AND ")) };
    let mut statement = conn.prepare(&format!("SELECT id, vector FROM chunk{only_these} ORDER BY id LIMIT ?1")).map_err(sql)?;
    let mut rows = statement.query(params_from_iter(bound)).map_err(sql)?;
    let mut best: BinaryHeap<Candidate> = BinaryHeap::with_capacity(k + 1);
    let mut scanned = 0;
    let mut complete = true;
    while let Some(row) = rows.next().map_err(sql)? {
        if scanned == max_scan {
            complete = false;
            break;
        }
        scanned += 1;
        let id: i64 = row.get(0).map_err(sql)?;
        let blob = row.get_ref(1).map_err(sql)?.as_blob().map_err(|_| StoreError::Internal("a stored vector is not a blob"))?;
        let score = dot_packed(&query, blob).ok_or(StoreError::Internal("a stored vector is not the index's dimension"))?;
        best.push(Candidate { score, id });
        if best.len() > k {
            best.pop();
        }
    }
    // Best first: the heap's sorted order puts the least (best) candidate first.
    let ranked = best.into_sorted_vec();
    let mut hits = Vec::with_capacity(ranked.len());
    let mut lookup = conn.prepare("SELECT block_uuid, page_uuid, content_hash, text FROM chunk WHERE id = ?1").map_err(sql)?;
    for candidate in ranked {
        let (block, page, hash, text) = lookup
            .query_row([candidate.id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?)))
            .map_err(sql)?;
        hits.push(Hit {
            block: stored_block(&block)?,
            page: stored(PageUuid::parse(&page))?,
            hash: stored(ContentHash::parse(&hash))?,
            text,
            score: candidate.score,
        });
    }
    Ok(TopK { hits, scanned, complete })
}

/// The words of `text` as an FTS5 query: each word quoted (so a word that is an FTS5 operator, or has punctuation, is only a word),
/// joined with OR so a chunk with some of the words ranks, best matches first. At most [`MAX_KEYWORDS`] words, each at most 64 characters; the count of the rest is reported.
fn match_expression(text: &str) -> (Option<String>, usize) {
    match_words(text, " OR ")
}

/// [`match_expression`] with `join` between the words: ` OR ` for a chunk with some of them, ` AND ` for a chunk with every one.
fn match_words(text: &str, join: &str) -> (Option<String>, usize) {
    const MAX_WORD_CHARS: usize = 64;
    let mut words: Vec<String> = Vec::new();
    let mut too_long: Vec<&str> = Vec::new();
    for word in text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()) {
        // A word cut to 64 characters would match nothing (FTS5 compares whole tokens) and say so to nobody, so it is left out and counted.
        if word.chars().count() > MAX_WORD_CHARS {
            if !too_long.contains(&word) {
                too_long.push(word);
            }
        } else if !words.iter().any(|kept| kept == word) {
            words.push(word.to_string());
        }
    }
    let ignored = too_long.len() + words.len().saturating_sub(MAX_KEYWORDS);
    words.truncate(MAX_KEYWORDS);
    if words.is_empty() { (None, ignored) } else { (Some(words.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(join)), ignored) }
}

/// A keyword search over the chunks' text, best match first. A query with no word in it (only punctuation) is no match, not an error.
pub(super) fn keywords(conn: &Connection, text: &str, limit: usize, left_out: &LeftOutPages) -> Result<Keywords, StoreError> {
    let (expression, words_ignored) = match_expression(text);
    run_keywords(conn, expression, words_ignored, limit, left_out)
}

/// A keyword search for the chunks that hold every word of `text`, best match first (#790). A query with a word the search can't use (more than
/// [`MAX_KEYWORDS`] words, or one over 64 characters) matches nothing and says how many it left out: a chunk can't be said to hold every
/// word of a query some of whose words were not looked for.
pub(super) fn keywords_every_word(conn: &Connection, text: &str, limit: usize, left_out: &LeftOutPages) -> Result<Keywords, StoreError> {
    let (expression, words_ignored) = match_words(text, " AND ");
    run_keywords(conn, if words_ignored > 0 { None } else { expression }, words_ignored, limit, left_out)
}

fn run_keywords(conn: &Connection, expression: Option<String>, words_ignored: usize, limit: usize, left_out: &LeftOutPages) -> Result<Keywords, StoreError> {
    if !(1..=MAX_FTS_LIMIT).contains(&limit) {
        return Err(StoreError::Invalid("limit must be from 1 to 200"));
    }
    let Some(expression) = expression else { return Ok(Keywords { hits: Vec::new(), words_ignored }) };
    let mut bound = vec![Value::Text(expression), Value::Integer(limit as i64)];
    let mut left_out_of = String::new();
    if let Some([uuids, names]) = left_out.as_json()? {
        bound.extend([Value::Text(uuids), Value::Text(names)]);
        left_out_of = format!(" AND {}", not_left_out("c.page_uuid", 3, 4));
    }
    let mut statement = conn
        .prepare(&format!(
            "SELECT c.block_uuid, c.page_uuid, c.content_hash, bm25(chunk_fts) AS rank
             FROM chunk_fts JOIN chunk c ON c.id = chunk_fts.rowid
             WHERE chunk_fts MATCH ?1{left_out_of}
             ORDER BY rank, c.id
             LIMIT ?2",
        ))
        .map_err(sql)?;
    let rows = statement
        .query_map(params_from_iter(bound), |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, f64>(3)?)))
        .map_err(sql)?;
    let mut hits = Vec::new();
    for row in rows {
        let (block, page, hash, rank) = row.map_err(sql)?;
        hits.push(KeywordHit {
            block: stored_block(&block)?,
            page: stored(PageUuid::parse(&page))?,
            hash: stored(ContentHash::parse(&hash))?,
            rank,
        });
    }
    Ok(Keywords { hits, words_ignored })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_are_quoted_so_operators_and_punctuation_are_only_words() {
        assert_eq!(match_expression("alpha AND (beta) \"gamma\" NEAR/2").0.as_deref(), Some("\"alpha\" OR \"AND\" OR \"beta\" OR \"gamma\" OR \"NEAR\" OR \"2\""));
        assert_eq!(match_expression("  ... !!! "), (None, 0));
        assert_eq!(match_expression("same same Same").0.as_deref(), Some("\"same\" OR \"Same\""));
    }

    #[test]
    fn every_word_joins_the_same_quoted_words_with_and() {
        assert_eq!(match_words("alpha AND (beta)", " AND ").0.as_deref(), Some("\"alpha\" AND \"AND\" AND \"beta\""));
        assert_eq!(match_words("  ... ", " AND "), (None, 0));
    }

    #[test]
    fn words_past_the_cap_are_counted_not_dropped_silently() {
        let text = (0..MAX_KEYWORDS + 5).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" ");
        let (expression, ignored) = match_expression(&text);
        assert_eq!(ignored, 5);
        assert_eq!(expression.unwrap().matches(" OR ").count(), MAX_KEYWORDS - 1);
    }

    #[test]
    fn a_word_over_64_characters_is_counted_as_ignored_not_cut_silently() {
        let long = "x".repeat(65);
        let (expression, ignored) = match_expression(&format!("boat {long} {long}"));
        assert_eq!((expression.as_deref(), ignored), (Some("\"boat\""), 1));
        assert_eq!(match_expression(&"y".repeat(64)).1, 0);
        assert_eq!(match_expression(&long), (None, 1));
    }

    const PAGE_A: &str = "00000000-0000-4000-8000-00000000000a";
    const PAGE_B: &str = "00000000-0000-4000-8000-00000000000b";

    /// A `chunk` table filled by raw SQL: one row per page in `pages`, all the same unit vector, so the cap can be reached at a small size.
    fn filled(pages: &[&str]) -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("CREATE TABLE chunk (id INTEGER PRIMARY KEY, block_uuid TEXT NOT NULL, content_hash TEXT NOT NULL, page_uuid TEXT NOT NULL, text TEXT NOT NULL, vector BLOB NOT NULL)").unwrap();
        let vector = super::super::vector::pack_unit(&[1.0, 0.0]).unwrap();
        for (n, page) in pages.iter().enumerate() {
            let block = format!("00000000-0000-4000-8000-{n:012x}");
            connection
                .execute("INSERT INTO chunk (block_uuid, content_hash, page_uuid, text, vector) VALUES (?1, '0123456789abcdef', ?2, 'text', ?3)", params![block, page, vector])
                .unwrap();
        }
        connection
    }

    fn scan(connection: &Connection, pages: Option<&[&str]>, max_scan: usize) -> TopK {
        let pages: Option<Vec<PageUuid>> = pages.map(|pages| pages.iter().map(|page| PageUuid::parse(page).unwrap()).collect());
        top_k_capped(connection, 2, &[1.0, 0.0], 3, pages.as_deref().map_or(Candidates::All, Candidates::Pages), &LeftOutPages::default(), max_scan).unwrap()
    }

    #[test]
    fn a_scan_that_stops_at_the_cap_says_it_is_not_complete() {
        let connection = filled(&[PAGE_A; 8]);
        let cut = scan(&connection, None, 5);
        assert_eq!((cut.scanned, cut.complete), (5, false));
        // Exactly the cap is everything there is.
        let exact = scan(&connection, None, 8);
        assert_eq!((exact.scanned, exact.complete), (8, true));
        assert_eq!(scan(&connection, None, 9).complete, true);
    }

    #[test]
    fn the_cap_counts_the_candidate_chunks_not_every_row_of_the_table() {
        // Ten chunks of page A come first, then three of page B. A search of B alone reads three rows, whatever the cap on the table.
        let mut pages = vec![PAGE_A; 10];
        pages.extend([PAGE_B; 3]);
        let connection = filled(&pages);
        let only_b = scan(&connection, Some(&[PAGE_B]), 5);
        assert_eq!((only_b.hits.len(), only_b.scanned, only_b.complete), (3, 3, true));
    }

    #[test]
    fn a_filtered_scan_over_the_cap_says_it_is_not_complete() {
        // The candidate's chunks sit past the first 5 rows of the table, and there are more of them than the cap: the old count of
        // kept rows would have answered nothing, or all of it, as complete.
        let mut pages = vec![PAGE_A; 10];
        pages.extend([PAGE_B; 8]);
        let connection = filled(&pages);
        let cut = scan(&connection, Some(&[PAGE_B]), 5);
        assert_eq!((cut.scanned, cut.complete), (5, false));
        let nothing_listed = scan(&connection, Some(&[]), 5);
        assert_eq!((nothing_listed.hits.len(), nothing_listed.scanned, nothing_listed.complete), (0, 0, true));
    }

    #[test]
    fn the_worst_candidate_is_the_greatest_so_the_heap_drops_it() {
        let mut heap = BinaryHeap::new();
        for (score, id) in [(0.1, 1), (0.9, 2), (0.5, 3), (0.9, 4)] {
            heap.push(Candidate { score, id });
            if heap.len() > 2 {
                heap.pop();
            }
        }
        let kept: Vec<(f32, i64)> = heap.into_sorted_vec().into_iter().map(|c| (c.score, c.id)).collect();
        // Best first, and the earlier-stored chunk first on a tie.
        assert_eq!(kept, vec![(0.9, 2), (0.9, 4)]);
    }
}
