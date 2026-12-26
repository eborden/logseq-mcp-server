//! What the three reads of a memory path answer: the pages under a prefix, their first blocks, and one page's block
//! tree. `null` is never an empty list (BR-0011): it is the caller's error to raise.

use serde::Deserialize;
use serde_json::Value;

use crate::memory::lines::Node;
use crate::wire::{DATALOG_METHOD, Id, Properties, ResponseError, parse};

/// The method a page's tree comes from, as a response error names it.
pub const TREE_METHOD: &str = "logseq.Editor.getPageBlocksTree";

/// A page from the Datalog pull.
#[derive(Debug, Deserialize)]
pub(super) struct PageRow {
    pub id: Id,
    /// LogSeq can hold a page with none (docs/logseq-behaviour.md, "Pages without a uuid"), and one such page under the
    /// prefix must not fail the read of the others
    pub uuid: Option<String>,
    pub name: String,
    #[serde(rename = "original-name")]
    pub original: Option<String>,
    pub properties: Option<Properties>,
}

pub(super) fn pages(answer: &Value) -> Result<Option<Vec<PageRow>>, ResponseError> {
    Ok(parse::<Option<Vec<(PageRow,)>>>(DATALOG_METHOD, answer)?.map(|rows| rows.into_iter().map(|(page,)| page).collect()))
}

#[derive(Deserialize)]
struct FirstBlock {
    content: Option<String>,
}

/// Each page's first block's text, with the page's id.
pub(super) fn first_blocks(answer: &Value) -> Result<Option<Vec<(i64, String)>>, ResponseError> {
    let rows = parse::<Option<Vec<(FirstBlock, Id)>>>(DATALOG_METHOD, answer)?;
    Ok(rows.map(|rows| rows.into_iter().map(|(block, page)| (page.0, block.content.unwrap_or_default())).collect()))
}

#[derive(Deserialize)]
struct TreeBlock {
    id: Id,
    content: Option<String>,
    #[serde(rename = "preBlock?")]
    pre: Option<bool>,
    children: Option<Vec<TreeBlock>>,
}

impl From<TreeBlock> for Node {
    fn from(block: TreeBlock) -> Node {
        Node {
            id: block.id.0,
            content: block.content.unwrap_or_default(),
            pre: block.pre.unwrap_or(false),
            children: block.children.unwrap_or_default().into_iter().map(Node::from).collect(),
        }
    }
}

/// A page's blocks, in page order.
pub(super) fn tree(answer: &Value) -> Result<Option<Vec<Node>>, ResponseError> {
    let blocks = parse::<Option<Vec<TreeBlock>>>(TREE_METHOD, answer)?;
    Ok(blocks.map(|blocks| blocks.into_iter().map(Node::from).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_tree_is_read_with_its_property_block_and_its_nesting() {
        let answer = json!([
            {"id": 1, "uuid": "a", "content": "k:: v", "preBlock?": true, "children": []},
            {"id": 2, "uuid": "b", "content": "x", "children": [{"id": 3, "uuid": "c"}]}
        ]);
        let tree = tree(&answer).unwrap().unwrap();
        assert!(tree[0].pre && !tree[1].pre);
        assert_eq!((tree[1].children[0].id, tree[1].children[0].content.as_str()), (3, ""));
    }

    #[test]
    fn null_is_not_an_empty_list_and_another_shape_names_the_method_and_path() {
        assert!(tree(&json!(null)).unwrap().is_none());
        assert!(pages(&json!(null)).unwrap().is_none());
        assert!(first_blocks(&json!(null)).unwrap().is_none());
        assert_eq!(tree(&json!([{"content": "x"}])).unwrap_err().path, "answer[0].id");
        assert_eq!(pages(&json!([[{"id": 1}]])).unwrap_err().method, DATALOG_METHOD);
    }
}
