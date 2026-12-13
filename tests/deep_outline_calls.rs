//! An outline nested deeper than the JSON parser reads (#665), through every read that parses a
//! block tree: `get_page` with `detail: "full"`, `get_block` with `include_children` and the
//! `logseq://page/{name}` resource. Each reaches LogSeq only through `LogseqClient::call_api`, so
//! each reports the same error, which names the depth limit and is neither an empty page nor "not
//! JSON" (BR-0003). Every page and block here is made up (BR-0001).

mod common;

use common::{client, mock_logseq, uuid};
use logseq_mcp_server::resources;
use logseq_mcp_server::tools::{get_block, get_page};
use serde_json::{Value, json};

/// 70 blocks, each the only child of the one above: 140 levels of objects and arrays.
fn deep_outline() -> Value {
    let mut block = json!({"id": 1, "uuid": uuid(1), "content": "leaf"});
    for id in 2..=70 {
        block = json!({"id": id, "uuid": uuid(id), "content": "block", "children": [block]});
    }
    block
}

fn editor_page() -> Value {
    json!({"id": 10, "uuid": uuid(10), "name": "project atlas", "originalName": "Project Atlas", "journal?": false, "file": {"id": 5010}})
}

const MESSAGE: &str = "LogSeq answered METHOD with JSON nested more than 127 levels deep, which this server does not read (about 60 levels of nested blocks)";

#[tokio::test]
async fn get_page_full_reports_the_depth_limit() {
    let logseq = mock_logseq(vec![editor_page(), json!([deep_outline()])]).await;
    let error = get_page::get_page(&client(&logseq), "Project Atlas", true, false).await.unwrap_err();
    assert_eq!(error.to_string(), MESSAGE.replace("METHOD", "logseq.Editor.getPageBlocksTree"));
}

#[tokio::test]
async fn get_block_with_children_reports_the_depth_limit() {
    let logseq = mock_logseq(vec![deep_outline()]).await;
    let error = get_block::get_block(&client(&logseq), &uuid(70), true, false).await.unwrap_err();
    assert_eq!(error.to_string(), MESSAGE.replace("METHOD", "logseq.Editor.getBlock"));
}

#[tokio::test]
async fn the_page_resource_reports_the_depth_limit() {
    let logseq = mock_logseq(vec![editor_page(), json!([deep_outline()])]).await;
    let error = resources::read(&client(&logseq), "logseq://page/Project%20Atlas").await.unwrap_err();
    assert!(error.to_string().contains(&MESSAGE.replace("METHOD", "logseq.Editor.getPageBlocksTree")), "{error}");
}
