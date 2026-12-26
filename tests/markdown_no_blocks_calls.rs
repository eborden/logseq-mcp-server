//! When Markdown says `(this page has no blocks)` (#908), against a mock LogSeq on a local port. The line is a claim
//! about the page, so it belongs only to a result whose read LogSeq answered with no block (BR-0005, BR-0011).
//! Every page and block here is made up (BR-0001).
//! Blocks that were sent on an earlier page, left out by a page size, not read or rendered as page properties are not
//! that.

mod common;

use common::{MockLogseq, client, editor_block, methods, mock_logseq, uuid};
use logseq_mcp_server::resources;
use logseq_mcp_server::snapshots::Snapshots;
use logseq_mcp_server::tools::{explore_context, get_page};
use serde_json::{Value, json};

const NO_BLOCKS: &str = "(this page has no blocks)";

fn resolved_page() -> Value {
    json!([[{"id": 10, "uuid": uuid(10), "name": "project atlas", "original-name": "Project Atlas", "file": {"id": 5010}, "journal?": false}, "name"]])
}

/// A block of the page as the blocks query pulls it.
fn pulled_block(id: i64, content: &str) -> Value {
    json!([{"id": id, "uuid": uuid(id), "content": content, "page": {"id": 10}, "parent": {"id": 10}, "left": {"id": 10}}])
}

/// Five blocks on Bob that link the page.
fn references() -> Value {
    let blocks: Vec<Value> = (201..206).map(|id| json!({"id": id, "uuid": uuid(id), "content": format!("Mentions [[Project Atlas]] ({id})"), "page": {"id": 20}})).collect();
    json!([[{"id": 20, "name": "bob", "originalName": "Bob"}, blocks]])
}

fn editor_page() -> Value {
    json!({"id": 10, "uuid": uuid(10), "name": "project atlas", "originalName": "Project Atlas", "journal?": false, "file": {"id": 5010}})
}

fn text_of(result: &rmcp::model::CallToolResult) -> String {
    serde_json::to_value(result).unwrap()["content"][0]["text"].as_str().unwrap().to_owned()
}

/// The `nextCursor` of a Markdown footer.
fn cursor_of(text: &str) -> Option<String> {
    text.lines().find_map(|line| line.strip_prefix("nextCursor: ")).map(str::to_owned)
}

async fn explore(logseq: &MockLogseq, snapshots: &Snapshots, arguments: Value) -> String {
    text_of(&explore_context::call(&client(logseq), false, snapshots, arguments.as_object().cloned()).await.unwrap())
}

async fn full_page(logseq: &MockLogseq, snapshots: &Snapshots, arguments: Value) -> String {
    text_of(&get_page::call(&client(logseq), false, snapshots, arguments.as_object().cloned()).await.unwrap())
}

/// Every page of a Markdown `explore_context` read, one reference block pair at a time.
async fn every_page(logseq: &MockLogseq, max_references: u64) -> Vec<String> {
    let snapshots = Snapshots::new(2);
    let mut pages = vec![explore(logseq, &snapshots, json!({"page": "Project Atlas", "format": "markdown", "max_references": max_references})).await];
    while let Some(cursor) = cursor_of(pages.last().unwrap()) {
        assert!(pages.len() < 10, "the cursor never ends");
        pages.push(explore(logseq, &snapshots, json!({"cursor": cursor})).await);
    }
    pages
}

#[tokio::test]
async fn the_pages_after_the_blocks_were_sent_say_nothing_about_them_908() {
    let logseq = mock_logseq(vec![resolved_page(), json!([pulled_block(11, "First"), pulled_block(12, "Second")]), references()]).await;
    let pages = every_page(&logseq, 2).await;
    assert_eq!(pages.len(), 3);
    assert!(pages[0].contains("- First\n- Second") && !pages[0].contains(NO_BLOCKS), "{}", pages[0]);
    for page in &pages[1..] {
        assert!(!page.contains(NO_BLOCKS) && !page.contains("## Blocks") && page.contains("## References"), "{page}");
    }
}

#[tokio::test]
async fn a_page_of_a_page_with_no_blocks_says_so_on_every_page_908() {
    let logseq = mock_logseq(vec![resolved_page(), json!([]), references()]).await;
    let pages = every_page(&logseq, 2).await;
    assert_eq!(pages.len(), 3);
    for page in &pages {
        assert!(page.contains(NO_BLOCKS), "{page}");
    }
}

#[tokio::test]
async fn max_blocks_of_zero_does_not_say_the_page_has_no_blocks_908() {
    let logseq = mock_logseq(vec![resolved_page(), json!([pulled_block(11, "First")]), references()]).await;
    let text = explore(&logseq, &Snapshots::new(1), json!({"page": "Project Atlas", "format": "markdown", "max_blocks": 0})).await;
    assert!(!text.contains(NO_BLOCKS), "{text}");
    assert!(text.contains("- blocks_truncated: Showing 0 of 1 blocks."), "{text}");
}

#[tokio::test]
async fn blocks_logseq_did_not_answer_are_not_called_none_908() {
    // `explore_context`
    let logseq = mock_logseq(vec![resolved_page(), Value::Null, json!([])]).await;
    let text = explore(&logseq, &Snapshots::new(1), json!({"page": "Project Atlas", "format": "markdown"})).await;
    assert!(!text.contains(NO_BLOCKS) && text.contains("- page_blocks_unavailable: "), "{text}");

    // `get_page`
    let logseq = mock_logseq(vec![editor_page(), Value::Null]).await;
    let text = full_page(&logseq, &Snapshots::new(1), json!({"page": "Project Atlas", "detail": "full", "format": "markdown"})).await;
    assert!(!text.contains(NO_BLOCKS) && text.contains("- page_blocks_unavailable: "), "{text}");

    // the `logseq://page/{name}` resource
    let logseq = mock_logseq(vec![editor_page(), Value::Null]).await;
    let read = resources::read(&client(&logseq), "logseq://page/Project%20Atlas").await.unwrap();
    let text = serde_json::to_value(&read).unwrap()["contents"][0]["text"].as_str().unwrap().to_owned();
    assert!(!text.contains(NO_BLOCKS) && text.contains("- page_blocks_unavailable: "), "{text}");
}

#[tokio::test]
async fn a_full_page_read_past_the_end_of_a_shortened_tree_does_not_say_the_page_has_no_blocks_908() {
    // two blocks too big for one page; by the second call the snapshot is gone and only the block already sent is left
    let block = |id: i64| editor_block(id, &"x".repeat(20_000));
    let logseq = mock_logseq(vec![editor_page(), json!([block(11), block(12)]), editor_page(), json!([block(11)])]).await;
    let first = full_page(&logseq, &Snapshots::new(1), json!({"page": "Project Atlas", "detail": "full", "format": "markdown"})).await;
    let cursor = cursor_of(&first).expect("a second page");
    let second = full_page(&logseq, &Snapshots::new(1), json!({"cursor": cursor})).await;
    assert_eq!(methods(&logseq).len(), 4, "the tree was read again");
    assert_eq!(second, "# Project Atlas\n");
}

#[tokio::test]
async fn a_page_whose_one_block_is_its_properties_is_not_said_to_have_no_blocks_908() {
    let pre = json!({"id": 11, "uuid": uuid(11), "content": "alias:: atlas", "page": {"id": 10}, "preBlock?": true});
    let logseq = mock_logseq(vec![editor_page(), json!([pre])]).await;
    let text = full_page(&logseq, &Snapshots::new(1), json!({"page": "Project Atlas", "detail": "full", "format": "markdown"})).await;
    assert_eq!(text, "# Project Atlas\n\nalias:: atlas\n");
}

#[tokio::test]
async fn a_page_logseq_answered_has_no_blocks_still_says_so_908() {
    let logseq = mock_logseq(vec![editor_page(), json!([])]).await;
    let text = full_page(&logseq, &Snapshots::new(1), json!({"page": "Project Atlas", "detail": "full", "format": "markdown"})).await;
    assert_eq!(text, format!("# Project Atlas\n\n{NO_BLOCKS}\n"));
}
