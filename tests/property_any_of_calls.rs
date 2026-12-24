//! `any_of` and `matched` (#836) through the `call` of `logseq_find_pages` and `logseq_find_blocks`, against a mock
//! LogSeq: what is refused before any call, what `matched` holds on a first page, on a cursor page read from the
//! snapshot and on one read after it is gone, under `text`, `names`, the size budget and `toon`, and what a failed
//! search gives. The match rule itself is unit-tested in `src/property.rs`, and against a live LogSeq in
//! `tests/integration/property-any-of.test.ts`. Every page, name and property here is made up (BR-0001).

mod common;

use common::{args_of, client, methods, mock_logseq};
use logseq_mcp_server::budget::{BUDGET_CHARS, size};
use logseq_mcp_server::dates::Clock;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::snapshots::Snapshots;
use logseq_mcp_server::tools::{find_blocks, find_pages};
use rmcp::model::{CallToolResult, JsonObject};
use serde_json::{Value, json};

fn page(id: usize, name: &str, nicknames: Value) -> Value {
    json!({"id": id, "name": name.to_lowercase(), "originalName": name, "journal?": false, "file": {"id": 9000 + id}, "properties": {"nicknames": nicknames}})
}

fn graph() -> Value {
    json!([
        page(1, "Page A", json!("Bobby, Rob")),
        page(2, "Page B", json!("Al, Bobby")),
        page(3, "Page C", json!("\"Bobby, Rob\"")),
        page(4, "Page D", json!(["Carol", "Bob"])),
        page(5, "Page E", json!("a,,Rob,")),
    ])
}

fn arguments(value: Value) -> Option<JsonObject> {
    value.as_object().cloned()
}

fn texts(result: &CallToolResult) -> Vec<String> {
    serde_json::to_value(result).unwrap()["content"].as_array().unwrap().iter().map(|block| block["text"].as_str().unwrap().to_owned()).collect()
}

fn body(result: &CallToolResult) -> Value {
    serde_json::from_str(&texts(result)[0]).unwrap()
}

/// Each listed page's name and `matched`.
fn matched(body: &Value) -> Vec<(String, Value)> {
    body["pages"].as_array().unwrap().iter().map(|page| (page["name"].as_str().unwrap().to_owned(), page["matched"].clone())).collect()
}

const NOW: Clock = Clock::Fixed(1_736_942_400_000);

#[tokio::test]
async fn every_bad_call_is_refused_naming_its_parameter_before_any_call_by_both_tools() {
    let many: Vec<String> = (0..51).map(|n| format!("n{n}")).collect();
    for (args, param) in [
        (json!({"property": "nicknames"}), "value"),
        (json!({"property": "nicknames", "value": "x", "any_of": ["y"]}), "any_of"),
        (json!({"any_of": ["y"]}), "property"),
        (json!({"value": "x"}), "property"),
        (json!({"value": "x", "any_of": ["y"]}), "property"),
        (json!({"property": "nicknames", "any_of": []}), "any_of"),
        (json!({"property": "nicknames", "any_of": many}), "any_of"),
        (json!({"property": "nicknames", "any_of": ["a", ""]}), "any_of"),
        (json!({"property": "nicknames", "any_of": ["a", 1]}), "any_of"),
        (json!({"property": "nicknames", "any_of": "a"}), "any_of"),
        // a wrongly shaped any_of and a bad name are reported ahead of the pairing
        (json!({"value": "x", "any_of": []}), "any_of"),
        (json!({"property": "a b", "value": "x", "any_of": ["y"]}), "property"),
    ] {
        let logseq = mock_logseq(vec![]).await;
        let pages = find_pages::call(&client(&logseq), true, &Snapshots::new(1), arguments(args.clone())).await.unwrap_err();
        let blocks = find_blocks::call(&client(&logseq), true, NOW, &Snapshots::new(1), arguments(args.clone())).await.unwrap_err();
        for error in [pages, blocks] {
            let ToolError::InvalidParameter(invalid) = &error else { panic!("{args}: {error}") };
            assert_eq!(invalid.param, param, "{args}: {error}");
        }
        assert!(methods(&logseq).is_empty(), "{args}");
    }
}

#[tokio::test]
async fn one_and_fifty_elements_are_taken_and_a_null_any_of_is_not_sent() {
    let fifty: Vec<String> = (0..50).map(|n| format!("n{n}")).collect();
    for args in [
        json!({"property": "nicknames", "any_of": ["Rob"]}),
        json!({"property": "nicknames", "any_of": fifty}),
        json!({"property": "nicknames", "value": "x", "any_of": null}),
    ] {
        let logseq = mock_logseq(vec![graph()]).await;
        find_pages::call(&client(&logseq), true, &Snapshots::new(1), arguments(args.clone())).await.unwrap_or_else(|error| panic!("{args}: {error}"));

        let logseq = mock_logseq(vec![json!([])]).await;
        find_blocks::call(&client(&logseq), true, NOW, &Snapshots::new(1), arguments(args.clone())).await.unwrap_or_else(|error| panic!("{args}: {error}"));
        assert!(!methods(&logseq).is_empty(), "{args}");
    }
}

#[tokio::test]
async fn each_page_lists_what_matched_it_and_a_value_call_lists_nothing() {
    let logseq = mock_logseq(vec![graph()]).await;
    let result = find_pages::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"property": "nicknames", "any_of": ["Rob", "Bob", "Bobby", "Rob"]}))).await.unwrap();
    assert_eq!(
        matched(&body(&result)),
        [("Page A".into(), json!(["Rob", "Bobby"])), ("Page B".into(), json!(["Bobby"])), ("Page D".into(), json!(["Bob"])), ("Page E".into(), json!(["Rob"]))]
    );
    assert_eq!(methods(&logseq), ["logseq.Editor.getAllPages"]);

    let logseq = mock_logseq(vec![graph()]).await;
    let result = find_pages::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"property": "nicknames", "value": "Bobby, Rob"}))).await.unwrap();
    assert_eq!(body(&result)["pages"], json!([{"name": "Page A"}]));

    let logseq = mock_logseq(vec![graph()]).await;
    let result = find_pages::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"property": "nicknames", "any_of": ["rob"]}))).await.unwrap();
    assert_eq!(body(&result), json!({"total": 0, "pages": []}), "nothing matched");
}

#[tokio::test]
async fn text_names_and_toon_leave_matched_as_it_is() {
    let asked = json!({"property": "nicknames", "any_of": ["Rob", "Bobby"], "text": "page b", "names": ["Page B", "Page C"]});
    let logseq = mock_logseq(vec![graph()]).await;
    let result = find_pages::call(&client(&logseq), true, &Snapshots::new(1), arguments(asked)).await.unwrap();
    let body = body(&result);
    assert_eq!(matched(&body), [("Page B".into(), json!(["Bobby"]))]);
    // the name answers are unchanged: a name can resolve to a page `any_of` leaves out
    assert_eq!(body["names"], json!([{"name": "Page B", "page": "Page B"}, {"name": "Page C", "page": "Page C"}]));

    let logseq = mock_logseq(vec![graph()]).await;
    let result = find_pages::call(&client(&logseq), true, &Snapshots::new(1), arguments(json!({"property": "nicknames", "any_of": ["Bob"], "format": "toon"}))).await.unwrap();
    let text = &texts(&result)[0];
    assert!(text.contains("matched") && text.contains("Page D") && text.contains("Bob"), "{text}");
}

#[tokio::test]
async fn a_cursor_page_carries_matched_from_the_snapshot_and_after_it_is_gone() {
    let logseq = mock_logseq(vec![graph(), graph()]).await;
    let snapshots = Snapshots::new(1);
    let asked = json!({"property": "nicknames", "any_of": ["Rob", "Bobby"], "limit": 1});
    let first = body(&find_pages::call(&client(&logseq), true, &snapshots, arguments(asked)).await.unwrap());
    assert_eq!(matched(&first), [("Page A".into(), json!(["Rob", "Bobby"]))]);
    let cursor = json!({"cursor": first["nextCursor"]});

    let kept = body(&find_pages::call(&client(&logseq), true, &snapshots, arguments(cursor.clone())).await.unwrap());
    assert_eq!(matched(&kept), [("Page B".into(), json!(["Bobby"]))]);
    assert_eq!(methods(&logseq).len(), 1, "read from the snapshot");

    let rebuilt = body(&find_pages::call(&client(&logseq), true, &Snapshots::new(2), arguments(cursor)).await.unwrap());
    assert_eq!(matched(&rebuilt), [("Page B".into(), json!(["Bobby"]))]);
    assert_eq!(methods(&logseq).len(), 2);
}

#[tokio::test]
async fn a_page_cut_for_size_keeps_each_matched_whole_and_the_cursor_reads_on() {
    let element = "n".repeat(2_000);
    let pages: Vec<Value> = (0..40).map(|n| page(n + 1, &format!("Page {n:02}"), json!(format!("x, {element}")))).collect();
    let logseq = mock_logseq(vec![Value::Array(pages)]).await;
    let snapshots = Snapshots::new(1);
    let mut args = json!({"property": "nicknames", "any_of": [element]});
    let mut seen = 0;
    loop {
        let result = find_pages::call(&client(&logseq), false, &snapshots, arguments(args)).await.unwrap();
        assert!(size(&texts(&result)[0]) <= BUDGET_CHARS);
        let body = body(&result);
        for (name, list) in matched(&body) {
            assert_eq!(list, json!([element]), "{name}");
            seen += 1;
        }
        let Some(cursor) = body["nextCursor"].as_str() else { break };
        assert_eq!(body["warnings"][0]["code"], "result_size_truncated");
        args = json!({"cursor": cursor});
    }
    assert_eq!(seen, 40);
}

#[tokio::test]
async fn find_blocks_sends_the_elements_as_one_input_and_adds_no_field() {
    let hit = json!([[{"id": 7, "uuid": "00000000-0000-4000-8000-000000000007", "content": "nicknames:: Bobby, Rob", "page": {"id": 1, "name": "page a", "original-name": "Page A"}}]]);
    let logseq = mock_logseq(vec![hit]).await;
    let result = find_blocks::call(&client(&logseq), false, NOW, &Snapshots::new(1), arguments(json!({"property": "nicknames", "any_of": ["Rob", "1"]}))).await.unwrap();
    let inputs = args_of(&logseq, 0);
    assert_eq!(inputs[1], "\"nicknames\"");
    assert_eq!(inputs[2], "[\"Rob\",\"1\"]");
    assert_eq!(methods(&logseq), ["logseq.DB.datascriptQuery"]);
    assert!(!texts(&result)[0].contains("matched"));
}

#[tokio::test]
async fn a_failed_search_reaches_the_caller_and_is_no_empty_answer() {
    let logseq = mock_logseq(vec![]).await;
    let args = json!({"property": "nicknames", "any_of": ["Rob"]});
    let pages = find_pages::call(&client(&logseq), true, &Snapshots::new(1), arguments(args.clone())).await.unwrap_err();
    let blocks = find_blocks::call(&client(&logseq), true, NOW, &Snapshots::new(1), arguments(args)).await.unwrap_err();
    assert!(matches!(pages, ToolError::Logseq(_)), "{pages}");
    assert!(matches!(blocks, ToolError::Logseq(_)), "{blocks}");
}
