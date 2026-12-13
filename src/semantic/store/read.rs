//! The reads, over a connection or a transaction. The reader runs them on a snapshot, so each answer is of one moment.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};

use rusqlite::{Connection, params};

use crate::edn::BlockUuid;

use super::vector::{dot_packed, to_unit};
use super::{
    ContentHash, Coverage, Hit, KeywordHit, Keywords, MAX_CANDIDATE_PAGES, MAX_FTS_LIMIT, MAX_INDEXED_PAGES, MAX_KEYWORDS, MAX_SCAN_CHUNKS, MAX_TOP_K, PageEntry,
    PageSignal, PageUuid, StoreError, TopK, sql,
};

/// Every page the index holds, by uuid. Over [`MAX_INDEXED_PAGES`] is an error and not a cut list: a reconciler that
/// believed a short list complete would index the rest again and again.
pub(super) fn indexed_pages(conn: &Connection) -> Result<Vec<PageEntry>, StoreError> {
    let mut statement = conn.prepare("SELECT page_uuid, signal, content_hash FROM page ORDER BY page_uuid LIMIT ?1").map_err(sql)?;
    let rows = statement
        .query_map([(MAX_INDEXED_PAGES + 1) as i64], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))
        .map_err(sql)?;
    let mut pages = Vec::new();
    for row in rows {
        let (page, signal, hash) = row.map_err(sql)?;
        pages.push(PageEntry { page: stored(PageUuid::parse(&page))?, signal: stored(PageSignal::parse(&signal))?, content_hash: stored(ContentHash::parse(&hash))? });
    }
    if pages.len() > MAX_INDEXED_PAGES {
        return Err(StoreError::TooLarge("the index holds more than 200000 pages"));
    }
    Ok(pages)
}

pub(super) fn coverage(conn: &Connection) -> Result<Coverage, StoreError> {
    let count = |table: &str| -> Result<u64, StoreError> {
        let n: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).map_err(sql)?;
        Ok(n.max(0) as u64)
    };
    let last_reconciled_ms = conn.query_row("SELECT last_reconciled_ms FROM meta WHERE id = 1", [], |row| row.get::<_, Option<i64>>(0)).map_err(sql)?;
    Ok(Coverage { pages: count("page")?, chunks: count("chunk")?, last_reconciled_ms })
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

/// The `k` chunks nearest `query` by cosine similarity: a scan of every chunk of `pages` (or of all pages), keeping the
/// best `k`, so memory is bounded by `k` and the scan by [`MAX_SCAN_CHUNKS`]. `query` need not be unit length.
pub(super) fn top_k(conn: &Connection, dimension: usize, query: &[f32], k: usize, pages: Option<&[PageUuid]>) -> Result<TopK, StoreError> {
    if !(1..=MAX_TOP_K).contains(&k) {
        return Err(StoreError::Invalid("k must be from 1 to 200"));
    }
    if query.len() != dimension {
        return Err(StoreError::Invalid("the query vector's length is not the index's dimension"));
    }
    let query = to_unit(query).ok_or(StoreError::Invalid("the query vector is empty, has a coordinate that is not a finite number, or has no length"))?;
    let only: Option<HashSet<&str>> = match pages {
        Some(pages) if pages.len() > MAX_CANDIDATE_PAGES => return Err(StoreError::TooLarge("more than 1000 candidate pages")),
        Some(pages) => Some(pages.iter().map(PageUuid::as_str).collect()),
        None => None,
    };
    let mut statement = conn.prepare("SELECT id, page_uuid, vector FROM chunk ORDER BY id LIMIT ?1").map_err(sql)?;
    let mut rows = statement.query([(MAX_SCAN_CHUNKS + 1) as i64]).map_err(sql)?;
    let mut best: BinaryHeap<Candidate> = BinaryHeap::with_capacity(k + 1);
    let mut scanned = 0;
    let mut complete = true;
    while let Some(row) = rows.next().map_err(sql)? {
        if scanned == MAX_SCAN_CHUNKS {
            complete = false;
            break;
        }
        let page: String = row.get(1).map_err(sql)?;
        if only.as_ref().is_some_and(|only| !only.contains(page.as_str())) {
            continue;
        }
        scanned += 1;
        let id: i64 = row.get(0).map_err(sql)?;
        let blob = row.get_ref(2).map_err(sql)?.as_blob().map_err(|_| StoreError::Internal("a stored vector is not a blob"))?;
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
/// joined with OR so a chunk with some of the words ranks, best matches first. At most [`MAX_KEYWORDS`] words; the count of the rest is reported.
fn match_expression(text: &str) -> (Option<String>, usize) {
    const MAX_WORD_CHARS: usize = 64;
    let mut words: Vec<String> = Vec::new();
    for word in text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()) {
        let word: String = word.chars().take(MAX_WORD_CHARS).collect();
        if !words.contains(&word) {
            words.push(word);
        }
    }
    let ignored = words.len().saturating_sub(MAX_KEYWORDS);
    words.truncate(MAX_KEYWORDS);
    if words.is_empty() { (None, ignored) } else { (Some(words.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(" OR ")), ignored) }
}

/// A keyword search over the chunks' text, best match first. A query with no word in it (only punctuation) is no match, not an error.
pub(super) fn keywords(conn: &Connection, text: &str, limit: usize) -> Result<Keywords, StoreError> {
    if !(1..=MAX_FTS_LIMIT).contains(&limit) {
        return Err(StoreError::Invalid("limit must be from 1 to 200"));
    }
    let (expression, words_ignored) = match_expression(text);
    let Some(expression) = expression else { return Ok(Keywords { hits: Vec::new(), words_ignored }) };
    let mut statement = conn
        .prepare(
            "SELECT c.block_uuid, c.page_uuid, c.content_hash, bm25(chunk_fts) AS rank
             FROM chunk_fts JOIN chunk c ON c.id = chunk_fts.rowid
             WHERE chunk_fts MATCH ?1
             ORDER BY rank, c.id
             LIMIT ?2",
        )
        .map_err(sql)?;
    let rows = statement
        .query_map(params![expression, limit as i64], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, f64>(3)?)))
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
    fn words_past_the_cap_are_counted_not_dropped_silently() {
        let text = (0..MAX_KEYWORDS + 5).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" ");
        let (expression, ignored) = match_expression(&text);
        assert_eq!(ignored, 5);
        assert_eq!(expression.unwrap().matches(" OR ").count(), MAX_KEYWORDS - 1);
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
