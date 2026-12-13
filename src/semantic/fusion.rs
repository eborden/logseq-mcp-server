//! Reciprocal rank fusion (#790): how the nearest chunks by meaning and the chunks that hold every word of the query become one ranking.
//!
//! **Why this fusion and not another.** The vectors can't find an exact token (a code, a name, a number): on a made-up graph of 2,000 pages
//! (`docs/performance.md`, "Semantic search: the evaluation") the right chunk for such a query was among the 5 nearest for between 0 and 34% of
//! the cases, with three models, while the keyword search found it every time. Fusing the vector ranking with *every* keyword match of a
//! long query instead lost recall on questions in plain words (a keyword hit for a common word of the question pushed the nearest chunk
//! down). So only the chunks that hold **every** word of the query take part ([`IndexReader::keywords_every_word`](super::store::IndexReader::keywords_every_word)):
//! a short exact query (`"KX-4417"`, `"coffee machine"`) has such chunks, and a question has none, so a question is ranked by the vectors
//! alone, as before.

use std::collections::HashMap;
use std::hash::Hash;

/// The `k` of reciprocal rank fusion: a key's score is the sum of `1 / (k + rank)` over the lists it is in, `rank` counted from 1. 60 is the value
/// of the method's paper and of the evaluation that chose this fusion; the evaluation did not tune it.
pub const RRF_K: f64 = 60.0;

/// The keys of `lists` in one order, best first: each key scores `1 / (k + rank)` in every list that holds it, and the scores add. A key in two
/// lists outranks a key at the same rank in one. A tie goes to the key seen first, scanning the lists in order. A key once in the answer, whatever
/// the number of lists it was in (and a key repeated within one list counts at its first place only).
pub fn reciprocal_rank_fusion<K: Eq + Hash + Clone>(lists: &[&[K]], k: f64) -> Vec<K> {
    let mut scores: HashMap<&K, (f64, usize)> = HashMap::new();
    let mut seen = 0;
    for list in lists {
        let mut in_this_list: Vec<&K> = Vec::new();
        for (index, key) in list.iter().enumerate() {
            if in_this_list.contains(&key) {
                continue;
            }
            in_this_list.push(key);
            let entry = scores.entry(key).or_insert_with(|| {
                seen += 1;
                (0.0, seen)
            });
            entry.0 += 1.0 / (k + index as f64 + 1.0);
        }
    }
    let mut keys: Vec<(&K, f64, usize)> = scores.into_iter().map(|(key, (score, order))| (key, score, order)).collect();
    keys.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.2.cmp(&b.2)));
    keys.into_iter().map(|(key, _, _)| key.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_in_both_lists_outranks_one_at_the_same_place_in_one() {
        let vector = ["a", "b", "c"];
        let keywords = ["c", "d"];
        assert_eq!(reciprocal_rank_fusion(&[&vector, &keywords], RRF_K), vec!["c", "a", "b", "d"]);
    }

    #[test]
    fn one_list_keeps_its_order() {
        let vector = ["x", "y", "z"];
        assert_eq!(reciprocal_rank_fusion(&[&vector, &[]], RRF_K), vec!["x", "y", "z"]);
        assert_eq!(reciprocal_rank_fusion::<&str>(&[&[], &[]], RRF_K), Vec::<&str>::new());
    }

    #[test]
    fn a_tie_goes_to_the_key_seen_first_and_a_repeat_counts_once() {
        // first of each list: the same score, so the first list's key is first
        assert_eq!(reciprocal_rank_fusion(&[&["a", "a"], &["b"]], RRF_K), vec!["a", "b"]);
        // a repeat within a list adds nothing, so "a" scores 1/61 and the fusion is the same as for ["a"]
        assert_eq!(reciprocal_rank_fusion(&[&["a", "a", "c"], &["b", "c"]], RRF_K), vec!["c", "a", "b"]);
    }

    #[test]
    fn a_deep_exact_match_rises_above_the_nearest_chunk() {
        // the chunk found by its token is 150th by meaning and 1st by words: it takes the first place
        let vector: Vec<usize> = (0..200).collect();
        let keywords = [150usize];
        let fused = reciprocal_rank_fusion(&[&vector, &keywords], RRF_K);
        assert_eq!(fused[0], 150);
        assert_eq!(fused.len(), 200);
    }
}
