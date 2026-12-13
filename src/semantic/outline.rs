//! A page's flat blocks, as LogSeq answers them, made into the tree the chunker reads, and the hash of what a page says.
//!
//! LogSeq links blocks by `parent` (a block, or the page for a top-level one) and orders siblings by a `left` chain, as
//! [`crate::block_tree::order_siblings`] reads it. Nothing is lost to a broken link: a block whose parent is not on the page is a
//! top-level block, and a block in a parent cycle (no root reaches it) becomes a root where the cycle is first met, with the
//! rest of the cycle under it, since an index that leaves a block out for a bad link would be a silent gap (BR-0006).
//! The tree is made without recursion, and [`Block`] drops iteratively, so a page nested thousands of levels deep does not use the stack.

use std::collections::HashMap;

use crate::block_tree::order_siblings;
use crate::semantic::chunker::{Block, Page};
use crate::semantic::hash::Hasher;
use crate::semantic::store::ContentHash;
use crate::semantic::wire::BlockRow;

/// The page's block tree. `rows` are the blocks of this one page.
pub fn page_of(title: &str, is_journal: bool, mut rows: Vec<BlockRow>) -> Page {
    let count = rows.len();
    let mut index_of: HashMap<i64, usize> = HashMap::with_capacity(count);
    for (i, row) in rows.iter().enumerate() {
        index_of.entry(row.id).or_insert(i);
    }
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); count];
    let mut roots: Vec<usize> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        match row.parent.and_then(|parent| index_of.get(&parent)) {
            Some(&parent) if parent != i => children[parent].push(i),
            _ => roots.push(i),
        }
    }
    let ordered = |siblings: Vec<usize>, rows: &[BlockRow]| order_siblings(siblings, |&i| rows[i].id, |&i| rows[i].left);
    roots = ordered(roots, &rows);
    for list in &mut children {
        *list = ordered(std::mem::take(list), &rows);
    }

    // Walk from the roots, then from what no root reaches (a cycle), in the order of the ids.
    let mut reached = vec![false; count];
    let mut tree_parent: Vec<Option<usize>> = vec![None; count];
    let mut preorder: Vec<usize> = Vec::with_capacity(count);
    let walk = |start: usize, reached: &mut Vec<bool>, preorder: &mut Vec<usize>, children: &Vec<Vec<usize>>, tree_parent: &mut Vec<Option<usize>>| {
        let mut stack = vec![start];
        while let Some(i) = stack.pop() {
            if std::mem::replace(&mut reached[i], true) {
                continue;
            }
            preorder.push(i);
            for &child in children[i].iter().rev() {
                if !reached[child] {
                    tree_parent[child] = Some(i);
                    stack.push(child);
                }
            }
        }
    };
    for &root in &roots {
        walk(root, &mut reached, &mut preorder, &children, &mut tree_parent);
    }
    let mut by_id: Vec<usize> = (0..count).filter(|&i| !reached[i]).collect();
    by_id.sort_by_key(|&i| rows[i].id);
    for i in by_id {
        if reached[i] {
            continue;
        }
        tree_parent[i] = None;
        roots.push(i);
        walk(i, &mut reached, &mut preorder, &children, &mut tree_parent);
    }

    // Children are built before the block that holds them: the reverse of the pre-order.
    let mut built: Vec<Option<Block>> = (0..count).map(|_| None).collect();
    for &i in preorder.iter().rev() {
        let kids: Vec<Block> = children[i].iter().filter(|&&child| tree_parent[child] == Some(i)).filter_map(|&child| built[child].take()).collect();
        built[i] = Some(Block { uuid: rows[i].uuid.clone(), content: std::mem::take(&mut rows[i].content), children: kids });
    }
    let blocks = roots.iter().filter_map(|&root| built[root].take()).collect();
    Page { name: title.to_owned(), is_journal, blocks }
}

/// A hash of what a page says: its title and each block's uuid and text, in the order of the block ids. It is what a page with
/// no file is told apart by (`docs/logseq-behaviour.md`), and what the index records of every page it indexes.
pub fn content_hash(title: &str, rows: &[BlockRow]) -> ContentHash {
    let mut order: Vec<&BlockRow> = rows.iter().collect();
    order.sort_by_key(|row| row.id);
    let mut hasher = Hasher::new();
    hasher.part(title.as_bytes());
    for row in order {
        hasher.part(row.uuid.as_str().as_bytes()).part(row.content.as_bytes());
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edn::BlockUuid;

    fn row(id: i64, parent: Option<i64>, left: Option<i64>, content: &str) -> BlockRow {
        BlockRow { id, uuid: BlockUuid::parse(&format!("00000000-0000-4000-8000-{id:012}")).unwrap(), content: content.to_owned(), parent, left, page: 1 }
    }

    /// The tree as nested text: `a(b c(d))`.
    fn show(blocks: &[Block]) -> String {
        blocks.iter().map(|b| if b.children.is_empty() { b.content.clone() } else { format!("{}({})", b.content, show(&b.children)) }).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn blocks_become_a_tree_in_the_order_of_the_left_chain() {
        // the page is entity 1: blocks 10 and 12 are top-level, 12 is left of 10; 11 is the child of 10
        let page = page_of("My Page", false, vec![row(10, Some(1), Some(12), "ten"), row(11, Some(10), Some(10), "eleven"), row(12, Some(1), Some(1), "twelve")]);
        assert_eq!(show(&page.blocks), "twelve ten(eleven)");
        assert_eq!((page.name.as_str(), page.is_journal), ("My Page", false));
    }

    #[test]
    fn a_block_whose_parent_is_not_on_the_page_is_a_top_level_block() {
        let page = page_of("p", false, vec![row(10, Some(99), None, "orphan"), row(11, None, None, "bare")]);
        assert_eq!(show(&page.blocks), "orphan bare");
    }

    #[test]
    fn a_parent_cycle_loses_no_block() {
        // 20 and 21 are each other's parent: no root reaches them
        let page = page_of("p", false, vec![row(10, Some(1), None, "a"), row(20, Some(21), None, "b"), row(21, Some(20), None, "c")]);
        let text = show(&page.blocks);
        for word in ["a", "b", "c"] {
            assert!(text.contains(word), "{text}");
        }
    }

    #[test]
    fn a_block_that_is_its_own_parent_is_a_root() {
        assert_eq!(show(&page_of("p", false, vec![row(10, Some(10), None, "self")]).blocks), "self");
    }

    #[test]
    fn a_page_nested_deeper_than_the_stack_is_made_and_dropped() {
        let depth = 50_000_i64;
        let rows: Vec<BlockRow> = (1..=depth).map(|i| row(i + 1, Some(i), None, "x")).collect();
        let page = page_of("deep", false, rows);
        assert_eq!(page.blocks.len(), 1);
        drop(page);
    }

    #[test]
    fn the_hash_follows_the_title_and_the_text_and_not_the_order_the_rows_came() {
        let rows = vec![row(10, Some(1), None, "one"), row(11, Some(1), Some(10), "two")];
        let swapped = vec![rows[1].clone(), rows[0].clone()];
        assert_eq!(content_hash("t", &rows), content_hash("t", &swapped));
        assert_ne!(content_hash("t", &rows), content_hash("t2", &rows));
        let mut edited = rows.clone();
        edited[1].content = "three".to_owned();
        assert_ne!(content_hash("t", &rows), content_hash("t", &edited));
    }
}
