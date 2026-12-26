//! The character budget (#507, #485) of the `get` and `find` tools #509 and #506 left out, through each tool's `call`
//! against a mock LogSeq: a result over the budget comes back cut with a `result_size_truncated` warning, one under it
//! is unchanged, and the cut costs no LogSeq call. The unit tests beside each tool cover under, at and over the
//! budget and a single entry larger than the budget; the parity harness holds the recorded results. Every page and
//! block here is made up (BR-0001).

mod common;

use common::{args_of, client, methods, mock_logseq, uuid};
use logseq_mcp_server::budget::{BUDGET_CHARS, size};
use logseq_mcp_server::markdown::STATUS_LINE;
use logseq_mcp_server::snapshots::Snapshots;
use std::time::Duration;

use logseq_mcp_server::tools::check_links::FileTextReader;
use logseq_mcp_server::tools::{check_links, explore_context, find_pages, get_block, get_page};
use serde_json::{Value, json};

const PAGE: &str = "logseq.Editor.getPage";
const TREE: &str = "logseq.Editor.getPageBlocksTree";

fn arguments(value: Value) -> Option<rmcp::model::JsonObject> {
    value.as_object().cloned()
}

fn text_of(result: &rmcp::model::CallToolResult, block: usize) -> String {
    serde_json::to_value(result).unwrap()["content"][block]["text"].as_str().unwrap().to_owned()
}

fn editor_page() -> Value {
    json!({"id": 10, "uuid": uuid(10), "name": "project atlas", "originalName": "Project Atlas", "journal?": false, "file": {"id": 5010}})
}

/// A top-level block of `length` characters with `children` children of `length` characters each.
fn block(id: i64, length: usize, children: i64) -> Value {
    let child = |n: i64| json!({"id": id * 100 + n, "uuid": uuid(id * 100 + n), "content": format!("child {n} {}", "y".repeat(length)), "page": {"id": 10}, "children": []});
    json!({"id": id, "uuid": uuid(id), "content": format!("block {id} {}", "x".repeat(length)), "page": {"id": 10}, "children": (1..=children).map(child).collect::<Vec<_>>()})
}

fn all_uuids(blocks: &[Value]) -> Vec<String> {
    blocks.iter().flat_map(|block| std::iter::once(block["uuid"].as_str().unwrap().to_owned()).chain(all_uuids(block["children"].as_array().map_or(&[][..], Vec::as_slice)))).collect()
}

// ---- logseq_get_page, detail full

#[tokio::test]
async fn a_full_page_under_the_budget_is_unchanged_and_one_over_it_is_cut_with_no_extra_call() {
    let small: Vec<Value> = (1..=5).map(|id| block(id, 100, 2)).collect();
    let logseq = mock_logseq(vec![editor_page(), json!(small)]).await;
    let result = get_page::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "detail": "full"}))).await.unwrap();
    let page: Value = serde_json::from_str(&text_of(&result, 0)).unwrap();
    assert!(page.get("warnings").is_none() && page.get("hasMore").is_none(), "{page}");
    assert_eq!(page["children"], json!(small));

    // 30 blocks of 1,000 characters with 2 children of 1,000 each: ~90,000 characters
    let big: Vec<Value> = (1..=30).map(|id| block(id, 1000, 2)).collect();
    let logseq = mock_logseq(vec![editor_page(), json!(big)]).await;
    let result = get_page::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "detail": "full"}))).await.unwrap();
    // the cut reads no more than the page does
    assert_eq!(methods(&logseq), [PAGE, TREE]);
    assert_eq!(args_of(&logseq, 1), [json!("Project Atlas")]);
    let (page_text, tips) = (text_of(&result, 0), text_of(&result, 1));
    assert!(size(&page_text) + size(&tips) <= BUDGET_CHARS, "{}", size(&page_text) + size(&tips));
    let page: Value = serde_json::from_str(&page_text).unwrap();
    // `hasMore`, `nextCursor` and `warnings` come last, and the warning says to pass the cursor (ADR-0038, #552)
    assert_eq!(page["hasMore"], true);
    assert!(page["nextCursor"].as_str().is_some_and(|cursor| !cursor.is_empty()));
    let warnings = page["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0]["code"], "result_size_truncated");
    assert_eq!(warnings[0]["howToFetchAll"], "Pass nextCursor as cursor, with no other argument, to read the next page.");
    let message = warnings[0]["message"].as_str().unwrap();
    assert!(message.starts_with("Showing ") && message.contains(" of 90 blocks of the page (nested ones counted"), "{message}");
    assert!(message.contains("detail \"outline\"") && message.contains("logseq_get_block"), "{message}");
    assert_eq!(page.as_object().unwrap().keys().rev().take(3).collect::<Vec<_>>(), ["warnings", "nextCursor", "hasMore"]);
    // the first blocks in page order are kept, whole, and the last block kept says it lost children when it did
    let kept = all_uuids(page["children"].as_array().unwrap());
    let sent: Vec<String> = all_uuids(&big);
    assert_eq!(kept, sent[..kept.len()]);
    assert!(kept.len() > 3 && kept.len() < 90, "{}", kept.len());
}

#[tokio::test]
async fn a_full_page_in_markdown_is_cut_to_the_budget_with_the_warning_in_its_footer() {
    let big: Vec<Value> = (1..=30).map(|id| block(id, 1000, 2)).collect();
    let logseq = mock_logseq(vec![editor_page(), json!(big)]).await;
    let result = get_page::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "detail": "full", "format": "markdown"}))).await.unwrap();
    assert_eq!(methods(&logseq), [PAGE, TREE]);
    let text = text_of(&result, 0);
    assert!(size(&text) <= BUDGET_CHARS, "{}", size(&text));
    assert!(text.starts_with(&format!("# Project Atlas\n\n{STATUS_LINE}\n\n")), "{}", &text[..200]);
    assert!(text.contains("result_size_truncated: Showing "), "{}", &text[text.len().saturating_sub(700)..]);
    // Markdown writes no `childrenTruncated` marker, so its warning names none
    assert!(!text.contains("childrenTruncated"), "{}", &text[text.len().saturating_sub(700)..]);
    assert!(text.contains("may have lost some of their children"));
}

#[tokio::test]
async fn one_block_over_the_budget_is_kept_alone_and_a_page_of_one_is_not_cut() {
    // a single block of 40,000 characters: nothing to cut, so it is returned whole with no warning
    let logseq = mock_logseq(vec![editor_page(), json!([block(1, 40_000, 0)])]).await;
    let result = get_page::call(&client(&logseq), false, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "detail": "full"}))).await.unwrap();
    let page: Value = serde_json::from_str(&text_of(&result, 0)).unwrap();
    assert!(page.get("warnings").is_none());
    assert_eq!(page["children"].as_array().unwrap().len(), 1);

    // the first of three is 40,000 characters: it is kept alone, and the warning says that even it is over
    let logseq = mock_logseq(vec![editor_page(), json!([block(1, 40_000, 0), block(2, 10, 0), block(3, 10, 0)])]).await;
    let result = get_page::call(&client(&logseq), false, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "detail": "full"}))).await.unwrap();
    let page: Value = serde_json::from_str(&text_of(&result, 0)).unwrap();
    assert_eq!(page["children"].as_array().unwrap().len(), 1);
    let message = page["warnings"][0]["message"].as_str().unwrap();
    assert!(message.starts_with("Showing 1 of 3 blocks of the page"), "{message}");
    assert!(message.contains("Even those are over that size"), "{message}");
}

#[tokio::test]
async fn a_page_without_its_blocks_is_never_cut() {
    let mut properties = editor_page();
    properties["properties"] = json!({"notes": "z".repeat(40_000)});
    let logseq = mock_logseq(vec![properties]).await;
    let result = get_page::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas"}))).await.unwrap();
    let page: Value = serde_json::from_str(&text_of(&result, 0)).unwrap();
    assert!(page.get("warnings").is_none());
    assert_eq!(methods(&logseq), [PAGE]);
}

// ---- logseq_check_links

/// 500 page names of `length` characters after their number.
fn link_names(count: usize, length: usize) -> Vec<String> {
    (0..count).map(|n| format!("page {n:04} {}", "n".repeat(length))).collect()
}

#[tokio::test]
async fn a_pass_over_five_hundred_links_is_cut_in_the_refs_that_resolved_and_nothing_else() {
    let names = link_names(499, 40);
    let rows: Vec<Value> = names.iter().enumerate().map(|(n, name)| json!([{"id": n as i64 + 1, "name": name.to_lowercase(), "original-name": name, "file": {"id": 9000 + n as i64}}, "name", name.to_lowercase()])).collect();
    let after = names.iter().map(|name| format!("[[{name}]]")).collect::<Vec<_>>().join(" ");
    let before = names.join(" ");
    // the 500th, the most distinct terms one call takes, is a ref that no page answers to: a failure the cut must keep
    let after = format!("{after} [[no such page]]");
    let before = format!("{before} no such page");
    let logseq = mock_logseq(vec![json!(rows)]).await;
    let result = check_links::call(&client(&logseq), &FileTextReader::new(Vec::new(), Duration::from_secs(5)), true, arguments(json!({"before": before, "after": after}))).await.unwrap();
    assert_eq!(methods(&logseq), [DATALOG], "the cut reads no more than the check does");
    let text = text_of(&result, 0);
    assert!(size(&text) <= BUDGET_CHARS, "{}", size(&text));
    let value: Value = serde_json::from_str(&text).unwrap();
    let kept = value["refs"]["resolved"].as_array().unwrap().len();
    assert!(kept > 100 && kept < 500, "{kept}");
    // the verdict and what failed are as the check made them
    assert_eq!(value["ok"], false);
    assert_eq!(value["refs"]["unresolved"], json!(["no such page"]));
    assert_eq!(value["totals"]["terms"], 500);
    let warnings = value["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0]["code"], "result_size_truncated");
    assert!(warnings[0]["message"].as_str().unwrap().starts_with(&format!("Showing {kept} of 499 resolved refs")), "{}", warnings[0]["message"]);
    assert_eq!(value["hasMore"], false);
}

#[tokio::test]
async fn a_pass_under_the_budget_is_unchanged() {
    let names = link_names(30, 40);
    let rows: Vec<Value> = names.iter().enumerate().map(|(n, name)| json!([{"id": n as i64 + 1, "name": name.to_lowercase(), "original-name": name, "file": {"id": 9000 + n as i64}}, "name", name.to_lowercase()])).collect();
    let after = names.iter().map(|name| format!("[[{name}]]")).collect::<Vec<_>>().join(" ");
    let logseq = mock_logseq(vec![json!(rows)]).await;
    let result = check_links::call(&client(&logseq), &FileTextReader::new(Vec::new(), Duration::from_secs(5)), true, arguments(json!({"before": names.join(" "), "after": after}))).await.unwrap();
    let value: Value = serde_json::from_str(&text_of(&result, 0)).unwrap();
    assert_eq!(value["warnings"], json!([]));
    assert_eq!(value["refs"]["resolved"].as_array().unwrap().len(), 30);
    assert_eq!(value["ok"], true);
}

// ---- logseq_explore_context

const LINKED_REFERENCES: &str = "logseq.Editor.getPageLinkedReferences";

fn explored_page() -> Value {
    json!([[{"id": 10, "uuid": uuid(10), "name": "project atlas", "original-name": "Project Atlas", "file": {"id": 5010}}, "name"]])
}

/// A block row of a page's blocks query: `length` characters.
fn page_block(id: i64, length: usize) -> Value {
    json!([{"id": id, "uuid": uuid(id), "content": format!("block {id} {}", "x".repeat(length)), "page": {"id": 10}, "parent": {"id": 10}, "left": {"id": 10}}])
}

#[tokio::test]
async fn a_page_over_the_budget_is_cut_in_whole_blocks_and_the_text_sent_is_what_is_measured() {
    // 30 blocks of 4,000 characters: ~120,000 characters, under the default cap of 50 blocks
    let blocks: Vec<Value> = (1..=30).map(|id| page_block(100 + id, 4000)).collect();
    let logseq = mock_logseq(vec![explored_page(), json!(blocks), json!([])]).await;
    let result = explore_context::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas"}))).await.unwrap();
    // the cut reads no more than the call does
    assert_eq!(methods(&logseq), [DATALOG, DATALOG, LINKED_REFERENCES]);
    let text = text_of(&result, 0);
    assert!(size(&text) <= BUDGET_CHARS, "{}", size(&text));
    let value: Value = serde_json::from_str(&text).unwrap();
    let kept = value["directBlocks"].as_array().unwrap().len();
    assert!(kept > 3 && kept < 30, "{kept}");
    assert_eq!(value["summary"]["totalBlocks"], kept);
    assert_eq!(value["totals"]["blocks"], 30);
    let warnings = value["warnings"].as_array().unwrap();
    assert_eq!(warnings.iter().map(|w| w["code"].as_str().unwrap()).collect::<Vec<_>>(), ["result_size_truncated"]);
    assert!(warnings[0]["message"].as_str().unwrap().starts_with(&format!("Showing {kept} of 30 entries")), "{}", warnings[0]["message"]);
    // the blocks the cut left out are read on with the cursor
    assert_eq!(value["hasMore"], true);
    assert!(value["nextCursor"].is_string());
}

#[tokio::test]
async fn a_page_in_markdown_and_compact_is_measured_as_sent() {
    let blocks: Vec<Value> = (1..=10).map(|id| page_block(100 + id, 4000)).collect();
    let logseq = mock_logseq(vec![explored_page(), json!(blocks.clone()), json!([])]).await;
    let result = explore_context::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "format": "markdown"}))).await.unwrap();
    let text = text_of(&result, 0);
    assert!(size(&text) <= BUDGET_CHARS, "{}", size(&text));
    assert!(text.starts_with(&format!("# Project Atlas\n\n{STATUS_LINE}\n\n")), "{}", &text[..200]);
    assert!(text.contains("result_size_truncated: Showing "), "{}", &text[text.len().saturating_sub(500)..]);
    // compact blocks are short, so the same page fits whole
    let logseq = mock_logseq(vec![explored_page(), json!(blocks), json!([])]).await;
    let result = explore_context::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "compact": true}))).await.unwrap();
    assert!(!text_of(&result, 0).contains("result_size_truncated"));
}

// ---- logseq_find_pages

const ALL_PAGES: &str = "logseq.Editor.getAllPages";

/// `count` pages with a file, each name `length` characters after its number, and an alias on every third.
fn pages(count: i64, length: usize) -> Value {
    let page = |n: i64| {
        let name = format!("{n:05}{}", "p".repeat(length));
        json!({"id": n + 1, "name": name, "originalName": name, "journal?": false, "file": {"id": 5000 + n}})
    };
    json!((0..count).map(page).collect::<Vec<_>>())
}

async fn find(answer: Value, args: Value) -> (Value, Value) {
    find_in(&Snapshots::new(1), answer, args).await
}

/// A call against the snapshots of one server, answered by `answer` as the one `getAllPages` call.
async fn find_in(snapshots: &Snapshots, answer: Value, args: Value) -> (Value, Value) {
    let logseq = mock_logseq(vec![answer]).await;
    let result = find_pages::call(&client(&logseq), true, snapshots, arguments(args)).await.unwrap();
    assert_eq!(methods(&logseq), [ALL_PAGES], "the cut reads no more than the list does");
    let body: Value = serde_json::from_str(&text_of(&result, 0)).unwrap();
    let tips = serde_json::to_value(&result).unwrap()["content"].as_array().unwrap().get(1).map_or(Value::Null, |block| block["text"].clone());
    assert!(size(&text_of(&result, 0)) + tips.as_str().map_or(0, size) <= BUDGET_CHARS);
    (body, tips)
}

#[tokio::test]
async fn a_thousand_pages_of_long_names_are_cut_to_the_budget_and_the_cursor_reads_on() {
    // 1,000 pages of ~70-character names: ~85,000 characters at the largest limit
    let snapshots = Snapshots::new(1);
    let (body, _) = find_in(&snapshots, pages(1000, 60), json!({"limit": 1000})).await;
    let kept = body["pages"].as_array().unwrap().len();
    assert!(kept > 100 && kept < 1000, "{kept}");
    assert_eq!(body["total"], 1000);
    assert_eq!(body["hasMore"], true);
    let warning = &body["warnings"][0];
    assert_eq!(warning["code"], "result_size_truncated");
    assert_eq!(warning["howToFetchAll"], "Pass nextCursor as cursor, with no other argument, to read the next page.");
    assert_eq!(body["pages"][0]["name"], format!("00000{}", "p".repeat(60)));

    // the cursor reads on from the next page, from the snapshot: no LogSeq call, and the pages of the two reads are every page once
    let logseq = mock_logseq(vec![]).await;
    let result = find_pages::call(&client(&logseq), true, &snapshots, arguments(json!({"cursor": body["nextCursor"]}))).await.unwrap();
    assert!(methods(&logseq).is_empty());
    let next: Value = serde_json::from_str(&text_of(&result, 0)).unwrap();
    assert_eq!(next["pages"][0]["name"], format!("{kept:05}{}", "p".repeat(60)));
    assert!(next["warnings"][0]["message"].as_str().unwrap().starts_with(&format!("Showing {}-", kept + 1)), "{}", next["warnings"][0]["message"]);
    assert!(next["warnings"][0]["message"].as_str().unwrap().contains(" of 1000 pages"));
}

#[tokio::test]
async fn a_short_list_and_a_list_of_short_names_are_left_alone() {
    let (body, _) = find(pages(300, 20), json!({"limit": 1000})).await;
    assert_eq!(body["pages"].as_array().unwrap().len(), 300);
    assert!(body.get("warnings").is_none());
    // the default limit of 200 over a graph of 300: the usual limit warning, which leads with the cursor and says a larger limit gets them all
    let (body, _) = find(pages(300, 20), json!({})).await;
    assert_eq!(body["warnings"][0]["code"], "pages_truncated");
    assert!(body["warnings"][0]["howToFetchAll"].as_str().unwrap().contains("Or set limit to 300 for a larger page"));
}

#[tokio::test]
async fn a_limit_cut_always_offers_the_raise_beside_the_cursor_since_a_larger_page_is_cut_and_paged_again() {
    // 600 pages of ~75 characters: 200 fit, all 600 do not. The raise is still offered: its page is cut to fit and carries a cursor
    let (body, _) = find(pages(600, 60), json!({})).await;
    assert_eq!(body["pages"].as_array().unwrap().len(), 200);
    let warning = &body["warnings"][0];
    assert_eq!(warning["code"], "pages_truncated");
    let how = warning["howToFetchAll"].as_str().unwrap();
    assert!(how.starts_with("Pass nextCursor as cursor, with no other argument, to read the next page. Or set limit to 600 "), "{how}");
    let (body, _) = find(pages(600, 60), json!({"limit": 600})).await;
    assert!(body["pages"].as_array().unwrap().len() < 600);
    assert_eq!(body["warnings"][0]["code"], "result_size_truncated");
    assert_eq!(body["hasMore"], true);
}

#[tokio::test]
async fn a_list_in_toon_is_measured_as_toon() {
    // 1,000 short names are over the budget in JSON and under it in TOON, which writes the key once
    let (json_body, _) = find(pages(1000, 20), json!({"limit": 1000})).await;
    assert!(json_body["pages"].as_array().unwrap().len() < 1000);
    let logseq = mock_logseq(vec![pages(1000, 20)]).await;
    let result = find_pages::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"limit": 1000, "format": "toon"}))).await.unwrap();
    let text = text_of(&result, 0);
    assert!(size(&text) <= BUDGET_CHARS, "{}", size(&text));
    assert!(!text.contains("result_size_truncated"));
    // every one of the 1,000 pages is there
    assert_eq!(text.matches(&"p".repeat(20)).count(), 1000);
}

// ---- logseq_get_block, include_children

#[tokio::test]
async fn a_block_with_children_over_the_budget_is_cut_and_one_without_is_left_alone() {
    let subtree = |children: i64| json!({"id": 5, "uuid": uuid(5), "content": "Parent", "page": {"id": 10}, "children": (1..=children).map(|n| block(500 + n, 1000, 0)).collect::<Vec<_>>()});
    let logseq = mock_logseq(vec![subtree(5)]).await;
    let small = get_block::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"uuid": uuid(5), "include_children": true}))).await.unwrap();
    assert!(!text_of(&small, 0).contains("result_size_truncated"));

    // 60 children of 1,000 characters: ~60,000 characters
    let logseq = mock_logseq(vec![subtree(60)]).await;
    let result = get_block::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"uuid": uuid(5), "include_children": true}))).await.unwrap();
    assert_eq!(methods(&logseq), ["logseq.Editor.getBlock"]);
    let text = text_of(&result, 0);
    assert!(size(&text) <= BUDGET_CHARS, "{}", size(&text));
    let cut: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(cut["childrenTruncated"], true);
    assert_eq!(cut["hasMore"], true);
    assert!(cut["nextCursor"].is_string());
    assert_eq!(cut["warnings"][0]["code"], "result_size_truncated");
    let kept = cut["children"].as_array().unwrap().len();
    assert!(kept > 10 && kept < 60, "{kept}");

    // the same block read without its children is one entity, whatever its size: LogSeq sends the children unfetched
    let mut huge = subtree(0);
    huge["content"] = json!("x".repeat(40_000));
    huge["children"] = json!([["uuid", uuid(501)], ["uuid", uuid(502)]]);
    let logseq = mock_logseq(vec![huge.clone()]).await;
    let result = get_block::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"uuid": uuid(5)}))).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text_of(&result, 0)).unwrap(), huge);
}

#[tokio::test]
async fn a_block_with_children_in_markdown_is_cut_with_the_warning_in_its_footer() {
    let children: Vec<Value> = (1..=60).map(|n| block(500 + n, 1000, 0)).collect();
    let logseq = mock_logseq(vec![json!({"id": 5, "uuid": uuid(5), "content": "Parent", "page": {"id": 10}, "children": children})]).await;
    let result = get_block::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"uuid": uuid(5), "include_children": true, "format": "markdown"}))).await.unwrap();
    let text = text_of(&result, 0);
    assert!(size(&text) <= BUDGET_CHARS, "{}", size(&text));
    assert!(text.starts_with(&format!("# Block (({}))\n\n{STATUS_LINE}\n\n", uuid(5))), "{}", &text[..200]);
    assert!(text.contains("result_size_truncated: Showing "), "{}", &text[text.len().saturating_sub(500)..]);
    // Markdown writes no `childrenTruncated` marker, so its warning names none
    assert!(!text.contains("childrenTruncated"), "{}", &text[text.len().saturating_sub(500)..]);
    assert!(text.contains("may have lost some of their children"));
}

// ---- logseq_get_page, detail outline

const DATALOG: &str = "logseq.DB.datascriptQuery";

/// A top-level block row of the outline query: the first line is `length` characters.
fn outline_row(id: i64, left: i64, length: usize) -> Value {
    json!([{"id": id, "uuid": uuid(id), "content": "w".repeat(length), "left": {"id": left}, "parent": {"id": 10}}])
}

fn outline_answer(count: i64, length: usize) -> Value {
    json!((0..count).map(|n| outline_row(1000 + n, if n == 0 { 10 } else { 999 + n }, length)).collect::<Vec<_>>())
}

fn resolved_root() -> Value {
    json!([[{"id": 10, "uuid": uuid(10), "name": "project atlas", "original-name": "Project Atlas", "file": {"id": 5010}}, "name"]])
}

#[tokio::test]
async fn an_outline_of_two_hundred_full_lines_is_cut_to_the_budget_and_a_short_one_is_not() {
    // 200 blocks of 80-character lines: the cap of 200 alone leaves ~31,000 characters
    let logseq = mock_logseq(vec![resolved_root(), outline_answer(200, 80)]).await;
    let result = get_page::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "detail": "outline"}))).await.unwrap();
    assert_eq!(methods(&logseq), [DATALOG, DATALOG]);
    let (outline, tips) = (text_of(&result, 0), text_of(&result, 1));
    assert!(size(&outline) + size(&tips) <= BUDGET_CHARS, "{}", size(&outline) + size(&tips));
    let outline: Value = serde_json::from_str(&outline).unwrap();
    let kept = outline["blocks"].as_array().unwrap().len();
    assert!(kept > 150 && kept < 200, "{kept}");
    // a cut outline reads on with a cursor (ADR-0038)
    assert_eq!(outline["hasMore"], true);
    assert!(outline["nextCursor"].is_string());
    assert_eq!(outline["totals"], json!({"blocks": 200}));
    let warnings = outline["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0]["code"], "result_size_truncated");
    assert!(warnings[0]["message"].as_str().unwrap().starts_with(&format!("Showing 1-{kept} of 200 top-level blocks")));

    let logseq = mock_logseq(vec![resolved_root(), outline_answer(200, 20)]).await;
    let result = get_page::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "detail": "outline"}))).await.unwrap();
    let outline: Value = serde_json::from_str(&text_of(&result, 0)).unwrap();
    assert_eq!(outline["blocks"].as_array().unwrap().len(), 200);
    assert_eq!(outline["warnings"], json!([]));
}

#[tokio::test]
async fn an_outline_in_toon_is_measured_as_toon() {
    let logseq = mock_logseq(vec![resolved_root(), outline_answer(200, 80)]).await;
    let result = get_page::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"page": "Project Atlas", "detail": "outline", "format": "toon"}))).await.unwrap();
    let (outline, tips) = (text_of(&result, 0), text_of(&result, 1));
    assert!(size(&outline) + size(&tips) <= BUDGET_CHARS);
    // the keys are written once in TOON, so what it sends is judged as TOON and not as the JSON it replaces
    assert!(!outline.contains("result_size_truncated"), "{}", &outline[outline.len().saturating_sub(300)..]);
    assert_eq!(outline.matches("00000000-0000-4000-8000-").count(), 200);
}
