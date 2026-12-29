//! `logseq_memory_insert` against the mock LogSeq of `memory_mock`: where the blocks go, the calls each case costs,
//! that a repeat adds nothing, what is refused with no write sent, a write that answers success and changes nothing, a
//! timeout after a write was sent, one write at a time, and no write with the feature off. Every page, name and date
//! here is made up (BR-0001).

mod common;
mod memory_mock;

use common::{MockLogseq, client, methods, uuid};
use logseq_mcp_server::client::LogseqClient;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::memory::{MemoryConfig, Namespace, WriteLock};
use logseq_mcp_server::server::LogseqServer;
use logseq_mcp_server::tools::{memory_create, memory_insert};
use memory_mock::*;
use serde_json::{Value, json};

const DONE: &str = r#"{"path":"/memories/terse-prs","page":"agent/memories/terse-prs","changed":true}"#;
const SAME: &str = r#"{"path":"/memories/terse-prs","page":"agent/memories/terse-prs","changed":false}"#;
const NAME: &str = "agent/memories/terse-prs";
const FILE: &str = "pages/agent___memories___terse-prs.md";

/// Lines of its text: 1 to 3 the properties, then `4 - Keep them short.`, `5   - Why: …`, `6     and more`,
/// `7 - Ask Bob.`
const TEXT: &str = "description:: Alice wants short notes\nmemory-type:: feedback\n- Keep them short.\n  - Why: a long one stalls,\n    and more.\n- Ask Bob.";

const START: [&str; 5] = ["0 properties", "0 Keep them short.", "1 Why: a long one stalls,\nand more.", "0 Ask Bob.", ""];

async fn call(client: &LogseqClient, writes: &WriteLock, args: Value) -> Result<String, ToolError> {
    let result = memory_insert::call(client, writes, &Namespace::default(), args.as_object().cloned()).await?;
    let content = serde_json::to_value(&result).unwrap()["content"].clone();
    assert_eq!(content.as_array().unwrap().len(), 1, "one block, no tips");
    Ok(content[0]["text"].as_str().unwrap().to_owned())
}

fn args(line: u32, text: &str) -> Value {
    json!({"path": "/memories/terse-prs", "insert_line": line, "insert_text": text})
}

async fn insert(logseq: &MockLogseq, line: u32, text: &str) -> Result<String, ToolError> {
    call(&client(logseq), &WriteLock::default(), args(line, text)).await
}

/// A graph holding the memory of [`TEXT`], made by `create`, and a mock of it that has seen nothing.
async fn memory() -> (Shared, MockLogseq) {
    let graph = graph();
    let logseq = logseq(&graph).await;
    let args = json!({"path": "/memories/terse-prs", "file_text": TEXT});
    memory_create::call(&client(&logseq), &WriteLock::default(), &Namespace::default(), args.as_object().cloned()).await.unwrap();
    forget(&logseq);
    (graph, logseq)
}

/// The page's blocks as `depth content` lines, the property block's content left out.
fn outline(graph: &Shared) -> Vec<String> {
    fn add(blocks: &[Block], depth: usize, out: &mut Vec<String>) {
        for block in blocks {
            out.push(format!("{depth} {}", if block.pre { "properties" } else { &block.content }));
            add(&block.children, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    add(&graph.lock().unwrap().page(NAME).expect("the page").blocks, 0, &mut out);
    out
}

/// [`START`] with `added` put before its entry `at`.
fn with(at: usize, added: &[&str]) -> Vec<String> {
    let mut outline: Vec<String> = START[..4].iter().map(|line| (*line).to_owned()).collect();
    outline.splice(at..at, added.iter().map(|line| (*line).to_owned()));
    outline
}

/// Where `insert_line` puts `- New` with a child, run twice: once it is added, and the repeat adds nothing.
#[tokio::test]
async fn the_blocks_go_right_after_the_line_and_a_repeat_adds_nothing() {
    let added = |depth: usize| [format!("{depth} New"), format!("{} Under it", depth + 1)];
    for (line, at, depth, sibling, why) in [
        (3, 1, 0, true, "at the top, after the properties"),
        (4, 2, 1, false, "first under a block with children"),
        (6, 3, 1, true, "after a nested block with none"),
        (7, 4, 0, true, "at the end"),
    ] {
        let (graph, logseq) = memory().await;
        assert_eq!(insert(&logseq, line, "- New\n  - Under it").await.unwrap(), DONE, "{why}");
        assert_eq!(methods(&logseq), [QUERY, TREE, QUERY, INSERT, QUERY, TREE], "{why}");
        let added = added(depth);
        let wanted = with(at, &added.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(outline(&graph), wanted, "{why}");
        assert_eq!(logseq.seen.lock().unwrap()[3]["args"][2], json!({"sibling": sibling}), "{why}");

        forget(&logseq);
        assert_eq!(insert(&logseq, line, "- New\n  - Under it").await.unwrap(), SAME, "{why}");
        assert_eq!(methods(&logseq), [QUERY, TREE], "{why}");
        assert_eq!(outline(&graph), wanted, "{why}");
    }
}

#[tokio::test]
async fn between_siblings_and_several_blocks_at_once() {
    let (graph, logseq) = memory().await;
    // the last line of `Why` ends it, and `Why` is the last under `Keep`: `Ask Bob` stays after what is added
    assert_eq!(insert(&logseq, 6, "- one\n- two").await.unwrap(), DONE);
    assert_eq!(outline(&graph), with(3, &["1 one", "1 two"]));
    // between `Why` and `one`
    assert_eq!(insert(&logseq, 6, "- half").await.unwrap(), DONE);
    assert_eq!(outline(&graph), with(3, &["1 half", "1 one", "1 two"]));
    // what already follows the line, from its first block on, is there already
    assert_eq!(insert(&logseq, 6, "- half\n- one").await.unwrap(), SAME);
    // another order, or a child it does not have, is another block
    assert_eq!(insert(&logseq, 6, "- one\n- half").await.unwrap(), DONE);
    assert_eq!(insert(&logseq, 6, "- one\n  - two").await.unwrap(), DONE);
    assert_eq!(outline(&graph), with(3, &["1 one", "2 two", "1 one", "1 half", "1 half", "1 one", "1 two"]));
}

#[tokio::test]
async fn blocks_go_first_into_a_memory_that_holds_only_its_properties() {
    let graph = graph();
    let logseq = logseq(&graph).await;
    let args = json!({"path": "/memories/terse-prs", "file_text": "description:: Alice"});
    memory_create::call(&client(&logseq), &WriteLock::default(), &Namespace::default(), args.as_object().cloned()).await.unwrap();
    forget(&logseq);
    assert_eq!(insert(&logseq, 2, "Keep them short.").await.unwrap(), DONE);
    assert_eq!(outline(&graph), ["0 properties", "0 Keep them short."]);
    assert_eq!(insert(&logseq, 2, "Keep them short.").await.unwrap(), SAME);
}

/// Each refusal, and that no write was sent for it.
async fn refused(graph: &Shared, line: u32, text: &str, why: &str) {
    let logseq = logseq(graph).await;
    let before = graph.lock().unwrap().pages.clone();
    let message = insert(&logseq, line, text).await.unwrap_err().to_string();
    assert!(message.contains(why), "{message}");
    assert!(message.ends_with("Nothing was changed."), "{message}");
    assert!(writes_of(&logseq).is_empty(), "{:?}", methods(&logseq));
    assert_eq!(graph.lock().unwrap().pages, before);
}

#[tokio::test]
async fn a_line_inside_a_block_or_out_of_range_is_refused() {
    let (graph, _) = memory().await;
    refused(&graph, 1, "x", "the earliest place is after line 3").await;
    refused(&graph, 2, "x", "the earliest place is after line 3").await;
    refused(&graph, 5, "x", "in the middle of a block, which ends at line 6").await;
    refused(&graph, 8, "x", "past the end of the page, which has 7 lines").await;
    refused(&graph, 4_000_000_000, "x", "past the end").await;

    // a page whose first block is no property block has no known earliest place
    let (graph, _) = memory().await;
    graph.lock().unwrap().pages.iter_mut().find(|page| page.name == NAME).unwrap().blocks[0].pre = false;
    refused(&graph, 3, "x", "does not start with a block of property lines").await;
}

#[tokio::test]
async fn a_page_with_a_block_that_could_take_the_new_ones_in_is_not_added_to() {
    for (content, why) in [
        ("<br>", "line 7 holds"),
        ("#+BEGIN_QUOTE\nx", "line 7 holds"),
        ("$$\nx", "line 7 holds"),
        ("```\nopen", "line 7 holds"),
        ("term\n: definition", "line 7 holds"),
        ("TODO call Bob", "task marker"),
    ] {
        let (graph, _) = memory().await;
        let block = |graph: &mut Graph| graph.pages.iter_mut().find(|page| page.name == NAME).unwrap().blocks[2].content = content.to_owned();
        block(&mut graph.lock().unwrap());
        // wherever the line is, before the block too
        refused(&graph, 3, "x", why).await;
    }
    let (graph, _) = memory().await;
    graph.lock().unwrap().pages.iter_mut().find(|page| page.name == NAME).unwrap().blocks[0].content.push_str("\nplain text");
    refused(&graph, 4, "x", "not a key:: value line").await;
}

/// What a block already holds and `create` would not write is no bar when `str_replace` would edit that block.
#[tokio::test]
async fn a_page_that_holds_macros_references_and_id_lines_is_added_to() {
    let (graph, logseq) = memory().await;
    let content = "Ask {{query (todo now)}} and ((12345678-9abc-4def-8123-456789abcdef))\nid:: 00000000-0000-4000-8000-0000000000ff";
    graph.lock().unwrap().pages.iter_mut().find(|page| page.name == NAME).unwrap().blocks[2].content = content.to_owned();
    assert_eq!(insert(&logseq, 8, "- more").await.unwrap(), DONE);
}

/// Give the block whose text starts with `start` the line of a numbered list item.
fn make_numbered(graph: &mut Graph, start: &str) {
    fn visit(blocks: &mut [Block], start: &str) {
        for block in blocks {
            if block.content.starts_with(start) {
                block.content = format!("{}\n{NUMBERED}", block.content);
            }
            visit(&mut block.children, start);
        }
    }
    visit(&mut graph.pages.iter_mut().find(|page| page.name == NAME).unwrap().blocks, start);
}

/// LogSeq numbers what it inserts next to a numbered item, so no repeat would find it: the place is refused.
#[tokio::test]
async fn a_place_next_to_a_numbered_item_is_refused_and_a_repeat_too() {
    for (numbered, line) in [
        // after the item, with its numbering line now one of its lines
        ("Ask Bob", 8),
        // under `Keep`, before its numbered first child
        ("Why", 4),
        // after a nested item
        ("Why", 7),
        // the property block as the block inserted after
        ("agent-memory", 4),
    ] {
        let (graph, _) = memory().await;
        make_numbered(&mut graph.lock().unwrap(), numbered);
        refused(&graph, line, "- new", "item of a numbered list").await;
        refused(&graph, line, "- new", "item of a numbered list").await;
    }
}

/// Only the block before the place, or the first child, gives its numbering: a numbered parent or next sibling does not.
#[tokio::test]
async fn a_numbered_item_elsewhere_is_no_bar() {
    for (numbered, line) in [("Keep", 5), ("Keep", 3), ("Ask Bob", 6)] {
        let (graph, logseq) = memory().await;
        make_numbered(&mut graph.lock().unwrap(), numbered);
        assert_eq!(insert(&logseq, line, "- new").await.unwrap(), DONE, "{numbered} {line}");
        assert_eq!(insert(&logseq, line, "- new").await.unwrap(), SAME, "{numbered} {line}");
    }
}

/// What is already there is found before the place is judged, numbered since or not.
#[tokio::test]
async fn blocks_already_there_beside_an_item_numbered_since_are_not_added_again() {
    let (graph, logseq) = memory().await;
    assert_eq!(insert(&logseq, 7, "- new").await.unwrap(), DONE);
    make_numbered(&mut graph.lock().unwrap(), "Ask Bob");
    assert_eq!(insert(&logseq, 8, "- new").await.unwrap(), SAME);
}

/// The block is numbered between the read and the write: the outcome is unknown, and the repeat adds nothing.
#[tokio::test]
async fn an_item_numbered_while_the_call_runs_is_not_added_twice() {
    for (numbered, line) in [("Ask Bob", 7), ("Why", 4)] {
        let (graph, _) = memory().await;
        let changing = std::sync::Arc::clone(&graph);
        let logseq = common::mock_logseq_replying(move |request| {
            let mut graph = changing.lock().unwrap();
            if request["method"] == INSERT {
                make_numbered(&mut graph, numbered);
            }
            answer(&mut graph, request)
        })
        .await;
        let message = insert(&logseq, line, "- new").await.unwrap_err().to_string();
        assert!(message.starts_with("Unknown outcome: "), "{message}");
        let blocks = outline(&graph).len();
        // the numbered item is a line longer only when it is before the place
        let message = insert(&logseq, if numbered == "Ask Bob" { 8 } else { line }, "- new").await.unwrap_err().to_string();
        assert!(message.contains("item of a numbered list"), "{message}");
        assert_eq!(writes_of(&logseq), [INSERT], "{numbered}");
        assert_eq!(outline(&graph).len(), blocks);
    }
}

#[tokio::test]
async fn only_a_memory_is_added_to() {
    let absent = graph();
    refused(&absent, 1, "x", "there is no memory at this path").await;
    let linked = with_page(|graph| {
        graph.add(NAME);
    });
    refused(&linked, 1, "x", "there is no memory at this path").await;
    let theirs = with_page(|graph| {
        let block = graph.block("A list of my own.");
        graph.add(NAME).blocks = vec![block];
    });
    refused(&theirs, 1, "x", "is not a memory").await;
    for (change, why) in [
        (Box::new(|page: &mut Page| page.aliased = true) as Box<dyn Fn(&mut Page)>, "alias group"),
        (Box::new(|page: &mut Page| page.declared = true), "alias group"),
        (Box::new(|page: &mut Page| page.format = Some("org")), "Org page"),
        (Box::new(|page: &mut Page| page.blocks[1].format = "org"), "Org page"),
    ] {
        let (graph, _) = memory().await;
        change(graph.lock().unwrap().pages.iter_mut().find(|page| page.name == NAME).unwrap());
        refused(&graph, 7, "x", why).await;
    }
}

#[tokio::test]
async fn a_file_of_the_pages_name_that_holds_something_else_stops_the_insert() {
    for pages in [vec!["other name"], vec![], vec!["other name", NAME]] {
        let (graph, _) = memory().await;
        graph.lock().unwrap().files = vec![(FILE, "- mine", pages)];
        refused(&graph, 7, "x", "a file of the graph").await;
    }
    let (graph, logseq) = memory().await;
    graph.lock().unwrap().files = vec![(FILE, "agent-memory:: true", vec![NAME])];
    assert_eq!(insert(&logseq, 7, "x").await.unwrap(), DONE);
}

#[tokio::test]
async fn a_bad_call_is_refused_before_any_call() {
    let logseq = logseq(&graph()).await;
    let long = "a".repeat(20_000);
    for (arguments, param) in [
        (json!({}), "path"),
        (json!({"path": "/memories/a", "insert_text": "x"}), "insert_line"),
        (json!({"path": "/memories/a", "insert_line": 1}), "insert_text"),
        (json!({"path": "/memories", "insert_line": 1, "insert_text": "x"}), "path"),
        (json!({"path": "/memories/A", "insert_line": 1, "insert_text": "x"}), "path"),
        (json!({"path": "/memories/a", "insert_line": 0, "insert_text": "x"}), "insert_line"),
        (json!({"path": "/memories/a", "insert_line": -1, "insert_text": "x"}), "insert_line"),
        (json!({"path": "/memories/a", "insert_line": 1.5, "insert_text": "x"}), "insert_line"),
        (json!({"path": "/memories/a", "insert_line": 1, "insert_text": ""}), "insert_text"),
        (json!({"path": "/memories/a", "insert_line": 1, "insert_text": " \n "}), "insert_text"),
        (json!({"path": "/memories/a", "insert_line": 1, "insert_text": "description:: Alice"}), "insert_text"),
        (json!({"path": "/memories/a", "insert_line": 1, "insert_text": "- a\n  agent-memory:: false"}), "insert_text"),
        (json!({"path": "/memories/a", "insert_line": 1, "insert_text": "{{query Bob}}"}), "insert_text"),
        (json!({"path": "/memories/a", "insert_line": 1, "insert_text": "```\nopen"}), "insert_text"),
        (json!({"path": "/memories/a", "insert_line": 1, "insert_text": "TODO ask"}), "insert_text"),
        (json!({"path": "/memories/a", "insert_line": 1, "insert_text": long}), "insert_text"),
    ] {
        let message = call(&client(&logseq), &WriteLock::default(), arguments.clone()).await.unwrap_err().to_string();
        assert!(message.starts_with(&format!("Invalid parameter '{param}': ")), "{message}");
        assert!(message.len() < 500, "the text is not echoed: {message}");
    }
    assert!(methods(&logseq).is_empty(), "{:?}", methods(&logseq));
}

#[tokio::test]
async fn a_failure_before_the_write_is_the_error_itself() {
    for (method, fault, expected) in
        [(QUERY, Fault::Null, "no answer"), (QUERY, Fault::Error, "boom"), (TREE, Fault::Null, "no answer"), (TREE, Fault::Status(500), "HTTP 500")]
    {
        let (graph, _) = memory().await;
        graph.lock().unwrap().fault = Some((method, fault));
        let logseq = logseq(&graph).await;
        let message = insert(&logseq, 7, "x").await.unwrap_err().to_string();
        assert!(message.contains(expected) && !message.starts_with("Unknown outcome"), "{method}: {message}");
        assert!(writes_of(&logseq).is_empty());
    }
    let closed = MockLogseq { api_url: "http://127.0.0.1:1".into(), seen: Default::default() };
    assert!(insert(&closed, 1, "x").await.unwrap_err().to_string().starts_with("Cannot connect to LogSeq"));
}

/// `insertBatchBlock` answers `null` whether or not it wrote: only the read says it is done.
#[tokio::test]
async fn a_write_that_answers_and_changes_nothing_is_an_unknown_outcome() {
    for fault in [Fault::Noop, Fault::Null, Fault::Error, Fault::Status(500)] {
        let (graph, _) = memory().await;
        graph.lock().unwrap().fault = Some((INSERT, fault));
        let logseq = logseq(&graph).await;
        let message = insert(&logseq, 7, "x").await.unwrap_err().to_string();
        assert!(message.starts_with("Unknown outcome: a write for /memories/terse-prs"), "{message}");
        assert!(message.contains("Repeating the call does not add the blocks twice."), "{message}");
        assert_eq!(writes_of(&logseq), [INSERT], "sent once");
        assert_eq!(outline(&graph), with(4, &[]));
    }
}

#[tokio::test]
async fn a_timeout_after_the_write_was_sent_is_an_unknown_outcome() {
    let (graph, _) = memory().await;
    graph.lock().unwrap().fault = Some((INSERT, Fault::Hang));
    let logseq = logseq(&graph).await;
    let writes = WriteLock::default();
    let message = call(&quick(&logseq), &writes, args(7, "x")).await.unwrap_err().to_string();
    assert!(message.starts_with("Unknown outcome: "), "{message}");
    assert_eq!(methods(&logseq).last().unwrap(), INSERT, "no call after the one that timed out, and no retry");
    graph.lock().unwrap().fault = None;
    let again = tokio::time::timeout(std::time::Duration::from_secs(5), call(&quick(&logseq), &writes, args(7, "x"))).await;
    assert_eq!(again.expect("not held").unwrap(), DONE);
}

/// One memory write at a time: without the lock both calls would read the old page, and both would insert.
#[tokio::test]
async fn a_second_call_waits_for_the_first_and_adds_nothing() {
    let (graph, logseq) = memory().await;
    let (client, writes) = (client(&logseq), WriteLock::default());
    let (first, second) = tokio::join!(call(&client, &writes, args(4, "- x")), call(&client, &writes, args(4, "- x")));
    let mut outcomes = [first.unwrap(), second.unwrap()];
    outcomes.sort();
    assert_eq!(outcomes, [SAME, DONE]);
    assert_eq!(writes_of(&logseq), [INSERT]);
    assert_eq!(outline(&graph), with(2, &["1 x"]));
}

#[tokio::test]
async fn a_server_inserts_through_the_tool_and_with_the_feature_off_it_is_unknown() {
    let (graph, logseq) = memory().await;
    let top = uuid(graph.lock().unwrap().page(NAME).unwrap().blocks[0].n);
    let server = LogseqServer::new(client(&logseq), false).with_memory(MemoryConfig { namespace: Namespace::default() });
    let results = served(server, &[(memory_insert::NAME, args(3, "x"))]).await;
    assert_eq!(results[0]["content"][0]["text"], DONE);
    assert_eq!(logseq.seen.lock().unwrap()[3]["args"][0], json!(top), "after the property block");

    forget(&logseq);
    let before = outline(&graph);
    let results = served(LogseqServer::new(client(&logseq), false), &[(memory_insert::NAME, args(3, "y"))]).await;
    assert_eq!(results[0]["isError"], true);
    assert_eq!(results[0]["content"][0]["text"], r#"{"error":"Unknown tool: logseq_memory_insert"}"#);
    assert!(methods(&logseq).is_empty(), "{:?}", methods(&logseq));
    assert_eq!(outline(&graph), before);
}
