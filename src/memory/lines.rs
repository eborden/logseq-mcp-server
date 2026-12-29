//! A memory page's text: the numbered lines `view` shows and `insert` counts, and the properties its first block
//! writes. Pure.
//!
//! A line of the page is a line of a block's stored content, taken as LogSeq holds it (`id::` and `collapsed::` lines
//! included), so the numbers are the same for the same page every time:
//! - the first block's lines, when it holds the page properties, stand as they are;
//! - every other block starts with `- `, and its later lines are indented two spaces under it;
//! - each level of nesting adds two spaces. A block with no text is `-`. Newlines at the end of a block are not lines.

/// One block of a page's tree, in page order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// The block's `:db/id`
    pub id: i64,
    pub content: String,
    /// The block that holds the page's properties, written before the first `- ` of the file
    pub pre: bool,
    pub children: Vec<Node>,
}

/// One line of a page. Its number is its place in the list, counted from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The block the line is of
    pub block: i64,
    /// The line's place in its block, from 0. With `block` it names the line across reads of the page
    pub offset: usize,
    pub text: String,
}

/// The lines of the tree under a page.
pub fn page_lines(blocks: &[Node]) -> Vec<Line> {
    let mut lines = Vec::new();
    add(&mut lines, blocks, 0);
    lines
}

/// The lines of one block's content, as the page's text numbers them: newlines at its end are not lines, and a block
/// with no text is one line.
pub fn block_lines(content: &str) -> impl Iterator<Item = &str> {
    content.trim_end_matches(['\n', '\r']).split('\n')
}

fn add(lines: &mut Vec<Line>, blocks: &[Node], depth: usize) {
    for block in blocks {
        let indent = "  ".repeat(depth);
        for (offset, line) in block_lines(&block.content).enumerate() {
            let text = match (block.pre, offset) {
                (true, _) => format!("{indent}{line}"),
                (false, 0) if line.is_empty() => format!("{indent}-"),
                (false, 0) => format!("{indent}- {line}"),
                (false, _) => format!("{indent}  {line}"),
            };
            lines.push(Line { block: block.id, offset, text });
        }
        add(lines, &block.children, depth + 1);
    }
}

/// The value of the `key:: value` line of a page's first block, or `None` when there is none or it is empty. Read
/// from the text, since `:block/properties` keeps only the link names of a value that holds a `[[link]]` (ADR-0046
/// point 7). A line inside a code fence is not a property: reading stops at the first fence.
pub fn property<'a>(first_block: &'a str, key: &str) -> Option<&'a str> {
    first_block
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with("```") && !line.starts_with("~~~"))
        .filter_map(|line| line.split_once("::"))
        // LogSeq reads a key in capitals as the same key
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: i64, content: &str) -> Node {
        Node { id, content: content.to_owned(), pre: false, children: vec![] }
    }

    fn texts(blocks: &[Node]) -> Vec<String> {
        page_lines(blocks).into_iter().map(|line| line.text).collect()
    }

    #[test]
    fn the_property_block_stands_as_it_is_and_every_other_block_is_a_bullet() {
        let pre = Node { pre: true, ..node(1, "agent-memory:: true\ndescription:: d\n\n") };
        let parent = Node { children: vec![Node { children: vec![node(4, "deeper")], ..node(3, "child\nmore") }], ..node(2, "parent") };
        assert_eq!(texts(&[pre, parent]), ["agent-memory:: true", "description:: d", "- parent", "  - child", "    more", "    - deeper"]);
    }

    #[test]
    fn a_block_with_no_text_is_a_bare_bullet_and_a_blank_line_inside_a_block_is_a_line() {
        assert_eq!(texts(&[node(1, ""), node(2, "```\n\nx\n```\n")]), ["-", "- ```", "  ", "  x", "  ```"]);
    }

    #[test]
    fn a_line_is_named_by_its_block_and_its_place_in_it() {
        let lines = page_lines(&[node(7, "a\nb"), node(9, "c")]);
        assert_eq!(lines.iter().map(|line| (line.block, line.offset)).collect::<Vec<_>>(), [(7, 0), (7, 1), (9, 0)]);
    }

    #[test]
    fn a_page_with_no_block_has_no_line() {
        assert!(page_lines(&[]).is_empty());
    }

    #[test]
    fn a_property_is_read_from_the_text_with_its_links_as_written() {
        let text = "agent-memory:: true\ndescription:: Notes on [[project atlas]] and #tags\nmemory-type::  project \n\n";
        assert_eq!(property(text, "description"), Some("Notes on [[project atlas]] and #tags"));
        assert_eq!(property(text, "memory-type"), Some("project"));
        assert_eq!(property("- x\ndescription:: after a line of text", "description"), Some("after a line of text"));
        assert_eq!(property("Description:: in capitals", "description"), Some("in capitals"));
        assert_eq!(property("description:: a :: b", "description"), Some("a :: b"));
    }

    #[test]
    fn a_missing_or_empty_property_and_one_inside_a_fence_are_none() {
        assert_eq!(property("agent-memory:: true", "description"), None);
        assert_eq!(property("description::", "description"), None);
        assert_eq!(property("description::   \n", "description"), None);
        assert_eq!(property("```\ndescription:: code\n```", "description"), None);
        assert_eq!(property("~~~\ndescription:: code", "description"), None);
        assert_eq!(property("my description:: x", "description"), None);
        assert_eq!(property("", "description"), None);
    }
}
