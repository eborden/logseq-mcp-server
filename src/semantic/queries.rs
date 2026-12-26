//! The Datalog queries of the reconciler (#788). Nothing is bound with `:in`: no string reaches a query. The only
//! values embedded are page `:db/id`s, through [`ground_ids`], which takes [`PageId`]s and not numbers.
//!
//! How LogSeq tells that a page changed is `docs/logseq-behaviour.md` ("Detecting changed pages", #783): the
//! `:file/last-modified-at` of the page's file, one call for every page. Pages with no file are told by their content.
//!
//! A uuid is asked for through a pull: a bare `?uuid` in `:find` is not a shape this crate has seen LogSeq answer
//! (`docs/datalog.md`, constraint 7: pulls give uuids as plain strings).

use crate::edn::{PageId, Query, ground_ids};

/// What is pulled of a page: its id (to ask for its blocks), its uuid (the index's key), both spellings of its name, and whether it is a journal (a journal day is one chunk).
/// With `properties`, its properties too: what tells a memory page, asked for only when the memory tools are on (ADR-0047 point 8).
fn page_pull(properties: bool) -> &'static str {
    if properties {
        "(pull ?p [:db/id :block/uuid :block/name :block/original-name :block/journal? :block/properties])"
    } else {
        "(pull ?p [:db/id :block/uuid :block/name :block/original-name :block/journal?])"
    }
}

/// Every page that has a file, with the file's last-modified time: rows of `[page, "2026-01-01T00:00:00.000Z"]`.
/// One call whatever the size of the graph, about 47 bytes a row for the time and a pulled page for the rest. The time
/// is an opaque token (an ISO string, compared with `!=`), not a clock.
pub fn pages_with_files(properties: bool) -> Query {
    let pull = page_pull(properties);
    Query {
        text: format!("[:find {pull} ?l :where [?p :block/name] [?p :block/file ?f] [?f :file/last-modified-at ?l]]"),
        inputs: Vec::new(),
    }
}

/// The id of every page that has at least one block: rows of `[id]`. The pages with a file are told by their time,
/// and these, less those, are the pages that have blocks and no file (today's journal, which LogSeq makes with one empty block, so it
/// is here on every pass, and the like), told by their content. A page whose blocks are all empty is listed: the query puts no
/// condition on the content.
pub fn pages_with_blocks() -> Query {
    Query { text: "[:find ?p :where [?b :block/page ?p] [?p :block/name]]".to_owned(), inputs: Vec::new() }
}

/// The pulled pages with these ids, one row of one cell each. Used for the pages with blocks and no file, which the
/// first query does not list.
pub fn pages_by_id(ids: &[PageId], properties: bool) -> Query {
    assert!(!ids.is_empty(), "pagesById needs at least one page id");
    Query { text: format!("[:find {} :where {} [?p :block/name]]", page_pull(properties), ground_ids(ids, "?p")), inputs: Vec::new() }
}

/// Every block of these pages, flat: the fields a chunk is made from, and the links that make the tree. One query for
/// a batch of pages, never one per page (`docs/datalog.md`, pattern 4).
pub fn blocks_of_pages(ids: &[PageId]) -> Query {
    assert!(!ids.is_empty(), "blocksOfPages needs at least one page id");
    Query {
        text: format!(
            "[:find (pull ?b [:db/id :block/uuid :block/content :block/left :block/parent :block/page]) :where {} [?b :block/page ?p]]",
            ground_ids(ids, "?p")
        ),
        inputs: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(numbers: &[i64]) -> Vec<PageId> {
        numbers.iter().map(|n| PageId::new(*n).unwrap()).collect()
    }

    #[test]
    fn no_query_binds_or_embeds_a_string() {
        for query in [pages_with_files(true), pages_with_blocks(), pages_by_id(&ids(&[7]), true), blocks_of_pages(&ids(&[7, 9]))] {
            assert!(query.inputs.is_empty(), "{}", query.text);
            assert!(!query.text.contains('"'), "{}", query.text);
        }
    }

    #[test]
    fn the_listing_reads_the_time_of_the_pages_file() {
        let text = pages_with_files(false).text;
        assert!(text.contains("[?p :block/file ?f] [?f :file/last-modified-at ?l]"), "{text}");
        assert!(!text.contains("updated-at"), "`:block/updated-at` is not a change signal: {text}");
    }

    #[test]
    fn pages_and_blocks_are_asked_for_by_id_in_one_grounded_query() {
        assert_eq!(pages_by_id(&ids(&[3, 4]), false).text, "[:find (pull ?p [:db/id :block/uuid :block/name :block/original-name :block/journal?]) :where [(ground [3 4]) [?p ...]] [?p :block/name]]");
        // the properties are pulled only when memory pages are to be told apart
        for (off, on) in [(pages_with_files(false), pages_with_files(true)), (pages_by_id(&ids(&[3]), false), pages_by_id(&ids(&[3]), true))] {
            assert!(!off.text.contains(":block/properties"), "{}", off.text);
            assert_eq!(on.text, off.text.replace(":block/journal?])", ":block/journal? :block/properties])"));
        }
        assert_eq!(
            blocks_of_pages(&ids(&[3, 4])).text,
            "[:find (pull ?b [:db/id :block/uuid :block/content :block/left :block/parent :block/page]) :where [(ground [3 4]) [?p ...]] [?b :block/page ?p]]"
        );
    }
}
