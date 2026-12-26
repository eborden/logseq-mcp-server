//! The Datalog queries only `explore_network` makes. The frontier's ids are embedded, bound
//! straight to the entity variable (constraint 6): [`PageId`] makes sure each is a real id, and no
//! string is part of either query.

use crate::edn::{PageId, Query, ground_ids};

/// What a depth's query asks for beyond the pairs it always returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extras<'a> {
    /// One more row per pair, `"degree"`: how many pages the connected page links (the roll-up rule, #498). The counts
    /// become `count-distinct`, since the extra join repeats a block.
    pub degree: bool,
    /// One more cell per row: the text of one linking block of the pair (`min` of the blocks' content), `""` on a
    /// `"degree"` row (#498)
    pub snippets: bool,
    /// Pages a `"degree"` row does not count: the memory pages the walk leaves out (ADR-0047 point 8). The rows of the
    /// pairs still hold them; the caller drops those.
    pub uncounted: &'a [PageId],
}

/// The start of a query: the cells of a row, the count, and the snippet when it is asked for.
fn find(extras: Extras<'_>, source: &str, count: &str) -> String {
    let snippet = if extras.snippets { " (max ?key)" } else { "" };
    format!("[:find {source} ?connected ?name ?original-name ?journal ?rel-type ({count} ?block){snippet} ")
}

/// The two branches that make the `"degree"` rows: for each pair, the pages the connected page links, as `?block` (a
/// row's `?block` is a page here, so its distinct count is the number of pages). A page that links nothing makes no
/// row, which reads as 0 (an `or-join` with `ground nil` would drop the row, constraint 3). Only pages count: a
/// `((uuid))` ref is a block, and a page's link to itself is no link out. Both directions of the pair are covered, as
/// they are for the links. A journal makes no `"degree"` row: it is a leaf already, so its count is never read, and a
/// journal is the connected page with the most blocks and refs, so leaving it out takes most of the join's work.
fn degree_branches(uncounted: &[PageId]) -> String {
    let uncounted = if uncounted.is_empty() { String::new() } else { format!(" (not {})", ground_ids(uncounted, "?block")) };
    format!(
        " \
         (and [?b1 :block/page ?source] [?b1 :block/refs ?connected] (not [?connected :block/journal? true]) \
         [?o :block/page ?connected] [?o :block/refs ?block] \
         [?block :block/name] [(not= ?block ?connected)]{uncounted} [(ground \"degree\") ?rel-type]) \
         (and [?b1 :block/refs ?source] [?b1 :block/page ?connected] (not [?connected :block/journal? true]) \
         [?o :block/page ?connected] [?o :block/refs ?block] \
         [?block :block/name] [(not= ?block ?connected)]{uncounted} [(ground \"degree\") ?rel-type])"
    )
}

/// The block's text, for the snippet, as a key that `max` takes the best of among the blocks of a pair:
/// `[prose, length, content]`, where `prose` is 0 for a text that starts with a link or a tag (`[[` or `#`) and 1 for
/// any other, `length` is the content's length up to 200 characters, and `content` breaks a tie. So the block shown is
/// the longest prose block, up to 200 characters, and a bare link or tag only when the pair has nothing else. A page
/// (the `?block` of a `"degree"` row) has no text, and reads as `[1, 0, ""]`.
const SNIPPET_CLAUSE: &str = " [(get-else $ ?block :block/content \"\") ?content] [(count ?content) ?n] [(min ?n 200) ?len] \
     [(clojure.string/starts-with? ?content \"[[\") ?link] [(clojure.string/starts-with? ?content \"#\") ?tag] \
     [(or ?link ?tag) ?bare] [(compare ?bare false) ?flag] [(- 1 ?flag) ?prose] [(vector ?prose ?len ?content) ?key]";

/// The pages linked to or from every page of `frontier`, in both directions, one row per page pair
/// and direction: `[source, connected, name, original-name, journal?, "outbound" | "inbound",
/// count]`. When two frontier pages link to each other the same links come back once from each
/// side, so the caller sets (never adds) a pair's count. With [`Extras`] there is a `"degree"` row per pair, and a
/// snippet cell on every row.
///
/// The text keeps two `;;` comments. A comment runs to the end of its line,
/// so each is followed by a real newline and can't swallow the clauses after it.
pub fn connected_pages(frontier: &[PageId], extras: Extras<'_>) -> Query {
    assert!(!frontier.is_empty(), "connectedPages needs at least one frontier id");
    let count = if extras.degree { "count-distinct" } else { "count" };
    let degree = if extras.degree { degree_branches(extras.uncounted) } else { String::new() };
    let snippet = if extras.snippets { SNIPPET_CLAUSE } else { "" };
    Query {
        text: format!(
            "{}:where {} \
             [?source :block/name] \
             (or-join [?source ?connected ?block ?rel-type] \
             ;; Outbound: blocks on the source page that reference other pages\n\
             (and [?block :block/page ?source] [?block :block/refs ?connected] [(ground \"outbound\") ?rel-type]) \
             ;; Inbound: blocks on other pages that reference the source\n\
             (and [?block :block/refs ?source] [?block :block/page ?connected] [(ground \"inbound\") ?rel-type]){degree}) \
             [?connected :block/name ?name] \
             [(not= ?source ?connected)] \
             [(get-else $ ?connected :block/original-name \"\") ?original-name] \
             [(get-else $ ?connected :block/journal? false) ?journal]{snippet}]",
            find(extras, "?source", count),
            ground_ids(frontier, "?source")
        ),
        inputs: Vec::new(),
    }
}

/// Like [`connected_pages`] for a frontier in which several pages stand for one: each `(id, group)`
/// pair folds the page `id` into the page `group` (an alias group is folded into its first page).
/// Rows have the same shape with the group's id as the source, and each count is the number of
/// distinct blocks across the whole group, so a block that links two names of the group counts once.
pub fn connected_pages_grouped(pairs: &[(PageId, PageId)], extras: Extras<'_>) -> Query {
    assert!(!pairs.is_empty(), "connectedPagesGrouped needs at least one frontier id");
    let pairs: Vec<String> = pairs.iter().map(|(id, group)| format!("[{} {}]", id.get(), group.get())).collect();
    let degree = if extras.degree { degree_branches(extras.uncounted) } else { String::new() };
    let snippet = if extras.snippets { SNIPPET_CLAUSE } else { "" };
    Query {
        text: format!(
            "{}:where [(ground [{}]) [[?source ?group] ...]] \
             [?source :block/name] \
             (or-join [?source ?connected ?block ?rel-type] \
             (and [?block :block/page ?source] [?block :block/refs ?connected] [(ground \"outbound\") ?rel-type]) \
             (and [?block :block/refs ?source] [?block :block/page ?connected] [(ground \"inbound\") ?rel-type]){degree}) \
             [?connected :block/name ?name] \
             [(not= ?group ?connected)] \
             [(get-else $ ?connected :block/original-name \"\") ?original-name] \
             [(get-else $ ?connected :block/journal? false) ?journal]{snippet}]",
            find(extras, "?group", "count-distinct"),
            pairs.join(" ")
        ),
        inputs: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: i64) -> PageId {
        PageId::new(n).unwrap()
    }

    const PLAIN: Extras = Extras { degree: false, snippets: false, uncounted: &[] };
    const DEGREE: Extras = Extras { degree: true, snippets: false, uncounted: &[] };
    const BOTH: Extras = Extras { degree: true, snippets: true, uncounted: &[] };

    #[test]
    fn the_frontier_is_bound_straight_to_the_source_and_nothing_is_an_input() {
        let query = connected_pages(&[id(10), id(11)], PLAIN);
        assert!(query.inputs.is_empty());
        assert!(query.text.contains(":where [(ground [10 11]) [?source ...]] [?source :block/name]"));
        assert!(query.text.contains("(or-join [?source ?connected ?block ?rel-type]"));
    }

    #[test]
    fn each_comment_of_the_query_ends_at_a_newline_so_it_cannot_swallow_the_clauses_after_it() {
        for extras in [PLAIN, DEGREE, BOTH] {
            let query = connected_pages(&[id(10)], extras);
            assert_eq!(query.text.matches(";;").count(), 2);
            assert!(query.text.contains(";; Outbound: blocks on the source page that reference other pages\n(and "));
            assert!(query.text.contains(";; Inbound: blocks on other pages that reference the source\n(and "));
            // a comment that ends its line leaves every clause after it on a line of its own
            let after_last_comment = query.text.rsplit(";;").next().unwrap();
            assert!(after_last_comment.starts_with(" Inbound"));
            assert!(after_last_comment.contains("\n(and [?block :block/refs ?source]"));
        }
    }

    #[test]
    fn the_plain_query_is_the_one_the_path_and_the_recorded_calls_have() {
        let query = connected_pages(&[id(10)], PLAIN);
        assert!(query.text.starts_with("[:find ?source ?connected ?name ?original-name ?journal ?rel-type (count ?block) :where "));
        assert!(!query.text.contains("degree") && !query.text.contains("content"));
        assert!(query.text.ends_with("[(get-else $ ?connected :block/journal? false) ?journal]]"));
    }

    #[test]
    fn the_degree_branches_join_the_or_join_and_the_counts_become_distinct() {
        let query = connected_pages(&[id(10)], DEGREE);
        assert!(query.text.starts_with("[:find ?source ?connected ?name ?original-name ?journal ?rel-type (count-distinct ?block) :where "));
        assert_eq!(query.text.matches("[(ground \"degree\") ?rel-type]").count(), 2);
        // both branches count pages (a block ref is no link out, nor a page's link to itself) and sit inside the or-join
        assert_eq!(query.text.matches("[?block :block/name] [(not= ?block ?connected)]").count(), 2);
        assert!(query.text.contains("[(ground \"inbound\") ?rel-type]) (and [?b1 :block/page ?source]"));
        assert!(query.text.contains("[(ground \"degree\") ?rel-type])) [?connected :block/name ?name]"));
        assert!(query.inputs.is_empty());
    }

    #[test]
    fn an_uncounted_page_is_left_out_of_both_degree_branches_and_of_nothing_else() {
        let hidden = [id(20), id(21)];
        let extras = Extras { degree: true, snippets: false, uncounted: &hidden };
        let clause = " (not [(ground [20 21]) [?block ...]])";
        for (query, plain) in [
            (connected_pages(&[id(10)], extras), connected_pages(&[id(10)], DEGREE)),
            (connected_pages_grouped(&[(id(10), id(10))], extras), connected_pages_grouped(&[(id(10), id(10))], DEGREE)),
        ] {
            assert_eq!(query.text.matches(clause).count(), 2);
            assert_eq!(query.text.replace(clause, ""), plain.text);
        }
        // without a degree row there is nothing to count
        let uncounted = Extras { uncounted: &hidden, ..PLAIN };
        assert_eq!(connected_pages(&[id(10)], uncounted), connected_pages(&[id(10)], PLAIN));
    }

    #[test]
    fn a_snippet_is_one_more_cell_taken_from_the_linking_block() {
        let query = connected_pages(&[id(10)], BOTH);
        assert!(query.text.contains("(count-distinct ?block) (max ?key) :where "));
        assert!(query.text.contains("?journal] [(get-else $ ?block :block/content \"\") ?content] [(count ?content) ?n] [(min ?n 200) ?len] "));
        // the key ranks the blocks of a pair: prose before a link or a tag, then the longer, then the content
        assert!(query.text.contains("[(clojure.string/starts-with? ?content \"[[\") ?link] [(clojure.string/starts-with? ?content \"#\") ?tag]"));
        assert!(query.text.ends_with("[(- 1 ?flag) ?prose] [(vector ?prose ?len ?content) ?key]]"));
    }

    #[test]
    fn a_journal_makes_no_degree_row_and_that_is_in_both_branches() {
        let query = connected_pages(&[id(10)], DEGREE);
        assert_eq!(query.text.matches("(not [?connected :block/journal? true])").count(), 2);
        // after the link that binds `?connected`, in each branch
        assert!(query.text.contains("[?b1 :block/refs ?connected] (not [?connected :block/journal? true])"));
        assert!(query.text.contains("[?b1 :block/page ?connected] (not [?connected :block/journal? true])"));
        // the links themselves are as they were: a journal is still a neighbour
        assert!(!connected_pages(&[id(10)], PLAIN).text.contains("journal? true"));
    }

    #[test]
    fn a_group_folds_its_members_into_one_source_and_counts_distinct_blocks() {
        let query = connected_pages_grouped(&[(id(10), id(10)), (id(11), id(10))], PLAIN);
        assert!(query.inputs.is_empty());
        assert_eq!(
            query.text,
            "[:find ?group ?connected ?name ?original-name ?journal ?rel-type (count-distinct ?block) \
             :where [(ground [[10 10] [11 10]]) [[?source ?group] ...]] [?source :block/name] \
             (or-join [?source ?connected ?block ?rel-type] \
             (and [?block :block/page ?source] [?block :block/refs ?connected] [(ground \"outbound\") ?rel-type]) \
             (and [?block :block/refs ?source] [?block :block/page ?connected] [(ground \"inbound\") ?rel-type])) \
             [?connected :block/name ?name] [(not= ?group ?connected)] \
             [(get-else $ ?connected :block/original-name \"\") ?original-name] \
             [(get-else $ ?connected :block/journal? false) ?journal]]"
        );
    }

    #[test]
    fn a_group_takes_the_degree_rows_and_the_snippet_the_same_way() {
        let query = connected_pages_grouped(&[(id(10), id(10))], BOTH);
        assert!(query.text.starts_with("[:find ?group ?connected ?name ?original-name ?journal ?rel-type (count-distinct ?block) (max ?key) :where "));
        assert_eq!(query.text.matches("[(ground \"degree\") ?rel-type]").count(), 2);
        assert!(query.text.ends_with("[(vector ?prose ?len ?content) ?key]]"));
    }
}
