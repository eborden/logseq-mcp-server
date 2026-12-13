//! Ranked lists and what is counted of them: recall at k, mean reciprocal rank, and whether the target beat its near-miss distractors.
//!
//! A list is blocks in the order a tool would show them, each with the page it is on and the text a hit is looked for in. For a ranking by
//! meaning that text is the chunk the block anchors, without its breadcrumb line; for the literal search it is the block's content. A case
//! is a hit when an item is on the case's page and its text holds the case's `answer`. The page-level numbers only ask for the page.

use serde_json::{Value, json};

use crate::corpus::Case;

pub struct Item {
    pub page: String,
    pub text: String,
}

/// 1-based rank of the first item on `page` whose text holds `answer`, or with no `answer` of the first item on the page among the
/// distinct pages listed; `None` if there is none.
fn rank_of(list: &[Item], page: &str, answer: Option<&str>) -> Option<usize> {
    match answer {
        Some(answer) => list.iter().position(|item| item.page == page && item.text.contains(answer)).map(|at| at + 1),
        None => {
            let mut seen: Vec<&str> = Vec::new();
            for item in list {
                if !seen.contains(&item.page.as_str()) {
                    seen.push(&item.page);
                    if item.page == page {
                        return Some(seen.len());
                    }
                }
            }
            None
        }
    }
}

#[derive(Default, Clone)]
pub struct Tally {
    pub n: usize,
    hit: [usize; 3],
    rr: f64,
    page_hit: [usize; 3],
    page_rr: f64,
    pair_n: usize,
    pair_ok: usize,
}

const KS: [usize; 3] = [1, 5, 10];

impl Tally {
    pub fn add(&mut self, case: &Case, list: &[Item]) {
        self.n += 1;
        let block = rank_of(list, &case.page, Some(&case.answer));
        let page = rank_of(list, &case.page, None);
        for (slot, k) in KS.iter().enumerate() {
            if block.is_some_and(|r| r <= *k) {
                self.hit[slot] += 1;
            }
            if page.is_some_and(|r| r <= *k) {
                self.page_hit[slot] += 1;
            }
        }
        self.rr += block.map_or(0.0, |r| 1.0 / r as f64);
        self.page_rr += page.map_or(0.0, |r| 1.0 / r as f64);
        if !case.distractors.is_empty() {
            self.pair_n += 1;
            let beaten = case.distractors.iter().any(|d| match (block, rank_of(list, &d.page, Some(&d.answer))) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(target), Some(distractor)) => distractor < target,
            });
            if !beaten {
                self.pair_ok += 1;
            }
        }
    }

    pub fn to_json(&self) -> Value {
        let n = self.n.max(1) as f64;
        let rate = |hits: usize| (hits as f64 / n * 1000.0).round() / 1000.0;
        let mut out = json!({
            "n": self.n,
            "recall1": rate(self.hit[0]), "recall5": rate(self.hit[1]), "recall10": rate(self.hit[2]),
            "mrr": (self.rr / n * 1000.0).round() / 1000.0,
            "pageRecall1": rate(self.page_hit[0]), "pageRecall5": rate(self.page_hit[1]), "pageRecall10": rate(self.page_hit[2]),
            "pageMrr": (self.page_rr / n * 1000.0).round() / 1000.0,
        });
        if self.pair_n > 0 {
            out["pairs"] = json!(self.pair_n);
            out["targetAboveDistractors"] = json!((self.pair_ok as f64 / self.pair_n as f64 * 1000.0).round() / 1000.0);
        }
        out
    }
}

/// Tallies for all cases and for each kind of case.
#[derive(Default)]
pub struct Report {
    pub all: Tally,
    pub kinds: Vec<(String, Tally)>,
}

impl Report {
    pub fn add(&mut self, case: &Case, list: &[Item]) {
        self.all.add(case, list);
        match self.kinds.iter_mut().find(|(kind, _)| *kind == case.kind) {
            Some((_, tally)) => tally.add(case, list),
            None => {
                let mut tally = Tally::default();
                tally.add(case, list);
                self.kinds.push((case.kind.clone(), tally));
            }
        }
    }

    pub fn to_json(&self) -> Value {
        let mut kinds = serde_json::Map::new();
        let mut sorted: Vec<&(String, Tally)> = self.kinds.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        for (kind, tally) in sorted {
            kinds.insert(kind.clone(), tally.to_json());
        }
        json!({ "all": self.all.to_json(), "byKind": Value::Object(kinds) })
    }
}

/// Reciprocal rank fusion of ranked lists of chunk keys, the server's own ([`logseq_mcp_server::semantic::fusion`]): the key's score is the sum of
/// `1 / (k + rank)` over the lists it is in. Keys are returned best first; a tie goes to the key that was ranked earlier in the first list that has it.
pub fn fuse(lists: &[Vec<String>], k: f64) -> Vec<String> {
    let slices: Vec<&[String]> = lists.iter().map(Vec::as_slice).collect();
    logseq_mcp_server::semantic::fusion::reciprocal_rank_fusion(&slices, k)
}
