//! The two reads of a memory path: the pages under a name prefix, and the first block of each page asked for.

use crate::edn::{DatalogInput, PageId, PageName, Query, ground_ids};

/// Every page whose name starts with `prefix`. It matches a longer name that only starts the same (`a-b` for `a`),
/// which the caller sorts out: the page named `prefix` and the pages under `prefix/` are the ones it wants.
pub fn pages_starting_with(prefix: &PageName) -> Query {
    let text = "[:find (pull ?p [:db/id :block/uuid :block/name :block/original-name :block/properties]) \
                :in $ ?prefix \
                :where [?p :block/name ?name] [(clojure.string/starts-with? ?name ?prefix)]]";
    Query { text: text.to_owned(), inputs: vec![DatalogInput::PageName(prefix.clone())] }
}

/// The first block of each of `pages`, with the page's id: the block whose left neighbour is the page itself. It is
/// where a page's properties are written.
pub fn first_blocks(pages: &[PageId]) -> Query {
    let text = format!(
        "[:find (pull ?b [:block/content]) ?p :where {} [?b :block/left ?p] [?b :block/page ?p]]",
        ground_ids(pages, "?p")
    );
    Query { text, inputs: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prefix_is_bound_and_never_written_into_the_query() {
        let query = pages_starting_with(&PageName::new("Agent/Memories/"));
        assert!(!query.text.to_lowercase().contains("agent"), "{}", query.text);
        assert_eq!(query.inputs, [DatalogInput::PageName(PageName::new("agent/memories/"))]);
    }

    #[test]
    fn the_first_blocks_are_asked_for_by_id_in_one_query() {
        let query = first_blocks(&[PageId::new(7).unwrap(), PageId::new(9).unwrap()]);
        assert!(query.text.contains("[(ground [7 9]) [?p ...]]"), "{}", query.text);
        assert!(query.inputs.is_empty());
    }
}
