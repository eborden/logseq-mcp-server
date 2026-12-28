//! `logseq_memory_str_replace` against the mock LogSeq of `memory_mock`: the calls each case costs, what is refused
//! with no write sent, a write that answers success and changes nothing, a timeout after a write was sent, one write at
//! a time, and no write with the feature off. Every page, name and date here is made up (BR-0001).

mod common;
mod memory_mock;

use std::sync::Arc;

use common::{MockLogseq, client, methods, uuid};
use logseq_mcp_server::client::LogseqClient;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::memory::{MemoryConfig, Namespace, WriteLock};
use logseq_mcp_server::server::LogseqServer;
use logseq_mcp_server::tools::{memory_create, memory_str_replace};
use memory_mock::*;
use serde_json::{Value, json};

const DONE: &str = r#"{"path":"/memories/terse-prs","page":"agent/memories/terse-prs","changed":true}"#;
const SAME: &str = r#"{"path":"/memories/terse-prs","page":"agent/memories/terse-prs","changed":false}"#;
const NAME: &str = "agent/memories/terse-prs";
const FILE: &str = "pages/agent___memories___terse-prs.md";

const TEXT: &str = "description:: Alice wants short notes\nmemory-type:: feedback\n- Keep them short.\n  - Why: a long one stalls.\n- Ask Bob on Mon, Tue, Tue.";

async fn call(client: &LogseqClient, writes: &WriteLock, args: Value) -> Result<String, ToolError> {
    let result = memory_str_replace::call(client, writes, &Namespace::default(), args.as_object().cloned()).await?;
    let content = serde_json::to_value(&result).unwrap()["content"].clone();
    assert_eq!(content.as_array().unwrap().len(), 1, "one block, no tips");
    Ok(content[0]["text"].as_str().unwrap().to_owned())
}

async fn replace(logseq: &MockLogseq, old: &str, new: &str) -> Result<String, ToolError> {
    call(&client(logseq), &WriteLock::default(), args(old, new)).await
}

async fn error(logseq: &MockLogseq, old: &str, new: &str) -> String {
    replace(logseq, old, new).await.unwrap_err().to_string()
}

fn args(old: &str, new: &str) -> Value {
    json!({"path": "/memories/terse-prs", "old_str": old, "new_str": new})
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

fn blocks(graph: &Shared) -> Vec<Block> {
    graph.lock().unwrap().page(NAME).expect("the page").blocks.clone()
}

/// Every block as `uuid number: content`, in page order.
fn written(graph: &Shared) -> Vec<(i64, String)> {
    fn add(blocks: &[Block], out: &mut Vec<(i64, String)>) {
        for block in blocks {
            out.push((block.n, block.content.clone()));
            add(&block.children, out);
        }
    }
    let mut out = Vec::new();
    add(&blocks(graph), &mut out);
    out
}

/// `before` with `old` replaced by `new` in the one block that holds it.
fn replaced(before: &[(i64, String)], old: &str, new: &str) -> Vec<(i64, String)> {
    before.iter().map(|(n, content)| (*n, content.replace(old, new))).collect()
}

#[tokio::test]
async fn a_block_is_updated_in_place_and_read_back() {
    let (graph, logseq) = memory().await;
    let before = written(&graph);
    assert_eq!(replace(&logseq, "a long one stalls", "long ones stall").await.unwrap(), DONE);
    assert_eq!(methods(&logseq), [QUERY, TREE, QUERY, UPDATE, QUERY, TREE]);
    // the same uuids, and no other block touched
    assert_eq!(written(&graph), replaced(&before, "a long one stalls", "long ones stall"));
    let nested = before.iter().find(|(_, content)| content.starts_with("Why")).unwrap().0;
    let seen = logseq.seen.lock().unwrap();
    assert_eq!(seen[3]["args"], json!([uuid(nested), "Why: long ones stall.", {"focus": false}]));
    assert_eq!(seen[0]["args"][1], json!("\"agent/memories/terse-prs\""), "the name is bound with :in");
}

#[tokio::test]
async fn a_value_of_the_first_block_is_updated_after_the_pages_it_names_are_checked() {
    let (graph, logseq) = memory().await;
    graph.lock().unwrap().add("description");
    graph.lock().unwrap().add("memory-type");
    graph.lock().unwrap().add("agent-memory");
    let before = written(&graph);
    assert_eq!(replace(&logseq, "short notes", "brief notes").await.unwrap(), DONE);
    assert_eq!(methods(&logseq), [QUERY, TREE, QUERY, CONFIGS, QUERY, UPDATE, QUERY, TREE]);
    assert_eq!(written(&graph), replaced(&before, "short notes", "brief notes"));
    let graph = graph.lock().unwrap();
    let page = graph.page(NAME).unwrap();
    assert_eq!(page.properties["agent-memory"], json!("true"), "still a memory");
    assert_eq!(page.properties["description"], json!("Alice wants brief notes"));
    let seen = logseq.seen.lock().unwrap();
    assert_eq!(seen[4]["args"][1], json!("[\"agent-memory\",\"description\",\"memory-type\"]"));
}

#[tokio::test]
async fn text_already_there_writes_nothing_and_says_so() {
    let (graph, logseq) = memory().await;
    let before = blocks(&graph);
    assert_eq!(replace(&logseq, "short.", "short.").await.unwrap(), SAME);
    assert_eq!(replace(&logseq, "them short", "Keep them short").await.unwrap(), SAME);
    assert_eq!(methods(&logseq), [QUERY, TREE, QUERY, TREE]);
    assert_eq!(blocks(&graph), before);
}

/// Each refusal, and that no write was sent for it.
async fn refused(graph: &Shared, old: &str, new: &str, why: &str) {
    let logseq = logseq(graph).await;
    let before = graph.lock().unwrap().pages.clone();
    let message = error(&logseq, old, new).await;
    assert!(message.contains(why), "{message}");
    assert!(message.ends_with("Nothing was changed."), "{message}");
    assert!(writes_of(&logseq).is_empty(), "{:?}", methods(&logseq));
    assert_eq!(graph.lock().unwrap().pages, before);
}

#[tokio::test]
async fn a_replacement_that_can_not_be_made_is_refused_with_no_write() {
    let (graph, logseq) = memory().await;
    refused(&graph, "no such text", "x", "old_str is in no block").await;
    refused(&graph, "no such text", "Ask Bob", "new_str is already there").await;
    refused(&graph, "short", "brief", "old_str occurs 2 times").await;
    refused(&graph, "Keep them short.\nWhy", "x", "can't span two blocks").await;
    // ADR-0047: a repeat would cut again
    refused(&graph, "Mon, Tue", "Mon", "would replace again").await;
    refused(&graph, "on Mon", "on\n- Mon", "LogSeq splits a block").await;
    refused(&graph, "Bob", "{{query Bob}}", "{{ starts a macro").await;
    refused(&graph, "Ask", "TODO Ask", "task marker").await;
    refused(&graph, "agent-memory:: true\n", "", "agent-memory:: true and the property lines").await;
    refused(&graph, "memory-type", "kind", "no property key can be added").await;
    refused(&graph, "short notes", "notes for [[project atlas]]", "names a page the page's properties do not name").await;
    // only the reads of the page
    assert!(methods(&logseq).iter().all(|method| method == QUERY || method == TREE));
}

#[tokio::test]
async fn properties_that_name_a_missing_page_are_not_rewritten() {
    let (graph, _) = memory().await;
    // the mock made no page for the keys, as when a person removed them
    refused(&graph, "short notes", "brief notes", "Missing: agent-memory, description, memory-type.").await;
}

#[tokio::test]
async fn a_longer_old_str_makes_the_edit_the_shorter_one_was_refused_for() {
    let (graph, logseq) = memory().await;
    let before = written(&graph);
    assert_eq!(replace(&logseq, "Mon, Tue, Tue", "Mon, Tue").await.unwrap(), DONE);
    assert_eq!(written(&graph), replaced(&before, "Mon, Tue, Tue", "Mon, Tue"));
    // and again: the text is gone, so nothing changes
    refused(&graph, "Mon, Tue, Tue", "Mon, Tue", "new_str is already there").await;
}

#[tokio::test]
async fn only_a_memory_is_edited() {
    let absent = graph();
    refused(&absent, "a", "b", "there is no memory at this path").await;
    let linked = with_page(|graph| {
        graph.add(NAME);
    });
    refused(&linked, "a", "b", "there is no memory at this path").await;
    let theirs = with_page(|graph| {
        let block = graph.block("A list of my own.");
        graph.add(NAME).blocks = vec![block];
    });
    refused(&theirs, "my own", "yours", "is not a memory").await;
    for (change, why) in [
        (Box::new(|page: &mut Page| page.aliased = true) as Box<dyn Fn(&mut Page)>, "alias group"),
        (Box::new(|page: &mut Page| page.declared = true), "alias group"),
        (Box::new(|page: &mut Page| page.format = Some("org")), "Org page"),
        (Box::new(|page: &mut Page| page.blocks[1].format = "org"), "Org page"),
    ] {
        let (graph, _) = memory().await;
        change(graph.lock().unwrap().pages.iter_mut().find(|page| page.name == NAME).unwrap());
        refused(&graph, "Ask Bob", "Ask Carol", why).await;
    }
}

#[tokio::test]
async fn a_file_of_the_pages_name_that_holds_something_else_stops_the_edit() {
    for pages in [vec!["other name"], vec![], vec!["other name", NAME]] {
        let (graph, _) = memory().await;
        graph.lock().unwrap().files = vec![(FILE, "- mine", pages)];
        refused(&graph, "Ask Bob", "Ask Carol", "a file of the graph").await;
    }
    // the memory's own file holds its text, and is no bar
    let (graph, logseq) = memory().await;
    graph.lock().unwrap().files = vec![(FILE, "agent-memory:: true", vec![NAME])];
    assert_eq!(replace(&logseq, "Ask Bob", "Ask Carol").await.unwrap(), DONE);
}

#[tokio::test]
async fn a_bad_call_is_refused_before_any_call() {
    let logseq = logseq(&graph()).await;
    let long = "a".repeat(20_000);
    for (arguments, param) in [
        (json!({}), "path"),
        (json!({"path": "/memories/a", "new_str": "x"}), "old_str"),
        (json!({"path": "/memories/a", "old_str": "x"}), "new_str"),
        (json!({"path": "/memories", "old_str": "x", "new_str": "y"}), "path"),
        (json!({"path": "/memories/A", "old_str": "x", "new_str": "y"}), "path"),
        (json!({"path": "agent/memories/a", "old_str": "x", "new_str": "y"}), "path"),
        (json!({"path": "/memories/a", "old_str": "", "new_str": "y"}), "old_str"),
        (json!({"path": "/memories/a", "old_str": 5, "new_str": "y"}), "old_str"),
        (json!({"path": "/memories/a", "old_str": long, "new_str": "y"}), "old_str"),
        (json!({"path": "/memories/a", "old_str": "x", "new_str": long}), "new_str"),
    ] {
        let message = call(&client(&logseq), &WriteLock::default(), arguments.clone()).await.unwrap_err().to_string();
        assert!(message.starts_with(&format!("Invalid parameter '{param}': ")), "{message}");
        assert!(message.len() < 500, "the text is not echoed: {message}");
    }
    assert!(methods(&logseq).is_empty(), "{:?}", methods(&logseq));
}

#[tokio::test]
async fn a_failure_before_the_write_is_the_error_itself() {
    for (method, fault, expected) in [
        (QUERY, Fault::Null, "no answer"),
        (QUERY, Fault::Error, "boom"),
        (TREE, Fault::Null, "no answer"),
        (TREE, Fault::Status(500), "HTTP 500"),
        (CONFIGS, Fault::Null, "no answer"),
        (CONFIGS, Fault::Status(401), "rejected the auth token"),
    ] {
        let (graph, _) = memory().await;
        graph.lock().unwrap().fault = Some((method, fault));
        let logseq = logseq(&graph).await;
        let message = error(&logseq, "short notes", "brief notes").await;
        assert!(message.contains(expected) && !message.starts_with("Unknown outcome"), "{method}: {message}");
        assert!(writes_of(&logseq).is_empty());
    }
    let closed = MockLogseq { api_url: "http://127.0.0.1:1".into(), seen: Arc::default() };
    assert!(error(&closed, "a", "b").await.starts_with("Cannot connect to LogSeq"));
}

/// A block open in the editor answers the update and keeps its old text for a few seconds: only the read says it is done.
#[tokio::test]
async fn a_write_that_answers_and_changes_nothing_is_an_unknown_outcome() {
    for fault in [Fault::Noop, Fault::Null, Fault::Error, Fault::Status(500)] {
        let (graph, _) = memory().await;
        let before = written(&graph);
        graph.lock().unwrap().fault = Some((UPDATE, fault));
        let logseq = logseq(&graph).await;
        let outcome = replace(&logseq, "Ask Bob", "Ask Carol").await;
        // `null` is what LogSeq answers to an update that worked, so only the read tells; the mock changes nothing
        let message = outcome.unwrap_err().to_string();
        assert!(message.starts_with("Unknown outcome: a write for /memories/terse-prs"), "{message}");
        assert!(message.contains("Repeating the call does not replace twice."), "{message}");
        assert_eq!(writes_of(&logseq), [UPDATE], "sent once");
        assert_eq!(written(&graph), before);
    }
}

#[tokio::test]
async fn a_timeout_after_the_write_was_sent_is_an_unknown_outcome() {
    let (graph, _) = memory().await;
    graph.lock().unwrap().fault = Some((UPDATE, Fault::Hang));
    let logseq = logseq(&graph).await;
    let writes = WriteLock::default();
    let message = call(&quick(&logseq), &writes, args("Ask Bob", "Ask Carol")).await.unwrap_err().to_string();
    assert!(message.starts_with("Unknown outcome: "), "{message}");
    assert!(message.contains("did not respond within 300ms"), "{message}");
    assert_eq!(methods(&logseq).last().unwrap(), UPDATE, "no call after the one that timed out, and no retry");
    // the lock is free again
    graph.lock().unwrap().fault = None;
    let again = tokio::time::timeout(std::time::Duration::from_secs(5), call(&quick(&logseq), &writes, args("Ask Bob", "Ask Carol"))).await;
    assert_eq!(again.expect("not held").unwrap(), DONE);
}

/// LogSeq writes `id::` into a block another refers to, so the read back may hold a line the write did not.
#[tokio::test]
async fn a_read_back_that_holds_an_id_line_logseq_added_is_the_change() {
    let (graph, _) = memory().await;
    let graph_after = Arc::clone(&graph);
    let logseq = common::mock_logseq_replying(move |request| {
        let mut graph = graph_after.lock().unwrap();
        let reply = answer(&mut graph, request);
        if request["method"] == UPDATE {
            let target = request["args"][0].as_str().unwrap().to_owned();
            let page = graph.pages.iter_mut().find(|page| page.name == NAME).unwrap();
            let block = find(&mut page.blocks, &target).unwrap();
            if !block.content.contains("\nid:: ") {
                block.content.push_str("\nid:: 00000000-0000-4000-8000-0000000000ff");
            }
        }
        reply
    })
    .await;
    assert_eq!(replace(&logseq, "Ask Bob", "Ask Carol").await.unwrap(), DONE);
    // and the next edit of that block sends the line back
    let graph_block = written(&graph);
    assert!(graph_block.iter().any(|(_, content)| content.contains("Carol") && content.ends_with("0000000000ff")));
    forget(&logseq);
    assert_eq!(replace(&logseq, "Ask Carol", "Ask Dan").await.unwrap(), DONE);
    let seen = logseq.seen.lock().unwrap();
    assert!(seen[3]["args"][1].as_str().unwrap().ends_with("\nid:: 00000000-0000-4000-8000-0000000000ff"));
}

/// One memory write at a time: without the lock both calls would read the old text, and both would report the change.
#[tokio::test]
async fn a_second_call_waits_for_the_first_and_does_not_replace_twice() {
    let (graph, logseq) = memory().await;
    let (client, writes) = (client(&logseq), WriteLock::default());
    let (first, second) = tokio::join!(
        call(&client, &writes, args("Ask Bob", "Ask Carol")),
        call(&client, &writes, args("Ask Bob", "Ask Carol"))
    );
    let outcomes = [first, second];
    assert_eq!(outcomes.iter().filter(|outcome| outcome.as_ref().is_ok_and(|done| done == DONE)).count(), 1, "{outcomes:?}");
    assert!(outcomes.iter().any(|outcome| outcome.as_ref().is_err_and(|error| error.to_string().contains("new_str is already there"))));
    assert_eq!(writes_of(&logseq), [UPDATE]);
    assert!(written(&graph).iter().any(|(_, content)| content.starts_with("Ask Carol")));
}

#[tokio::test]
async fn a_server_edits_through_the_tool_and_with_the_feature_off_it_is_unknown() {
    let (graph, logseq) = memory().await;
    let server = LogseqServer::new(client(&logseq), false).with_memory(MemoryConfig { namespace: Namespace::default() });
    let results = served(server, &[(memory_str_replace::NAME, args("Ask Bob", "Ask Carol"))]).await;
    assert_eq!(results[0]["content"][0]["text"], DONE);

    forget(&logseq);
    let before = blocks(&graph);
    let results = served(LogseqServer::new(client(&logseq), false), &[(memory_str_replace::NAME, args("Ask Carol", "Ask Dan"))]).await;
    assert_eq!(results[0]["isError"], true);
    assert_eq!(results[0]["content"][0]["text"], r#"{"error":"Unknown tool: logseq_memory_str_replace"}"#);
    assert!(methods(&logseq).is_empty(), "{:?}", methods(&logseq));
    assert_eq!(blocks(&graph), before);
}
