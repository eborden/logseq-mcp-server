//! `logseq_memory_create` against a mock LogSeq that keeps a graph and behaves as the write probes found LogSeq to
//! (`docs/logseq-behaviour.md`, "Writing"): the calls each case costs, what is refused with no write sent, a write
//! that answers success and changes nothing, a timeout after a write was sent, one write at a time, and no write with
//! the feature off. Every page, name and date here is made up (BR-0001).

mod common;
mod memory_mock;

use std::sync::Arc;

use common::{MockLogseq, client, methods, uuid};
use memory_mock::*;
use logseq_mcp_server::client::LogseqClient;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::memory::{MemoryConfig, Namespace, WriteLock};
use logseq_mcp_server::server::LogseqServer;
use logseq_mcp_server::tools::memory_create;
use serde_json::{Value, json};

async fn call(client: &LogseqClient, writes: &WriteLock, args: Value) -> Result<String, ToolError> {
    let result = memory_create::call(client, writes, &Namespace::default(), args.as_object().cloned()).await?;
    let content = serde_json::to_value(&result).unwrap()["content"].clone();
    assert_eq!(content.as_array().unwrap().len(), 1, "one block, no tips");
    Ok(content[0]["text"].as_str().unwrap().to_owned())
}

async fn create(logseq: &MockLogseq, args: Value) -> Result<String, ToolError> {
    call(&client(logseq), &WriteLock::default(), args).await
}

async fn error(logseq: &MockLogseq, args: Value) -> String {
    create(logseq, args).await.unwrap_err().to_string()
}

const TEXT: &str = "description:: Alice wants short notes\nmemory-type:: feedback\n- Keep them short.\n  ```\n    two deep\n  ```\n  - Why: a long one stalls.\n- Ask [[Bob]].";

fn terse() -> Value {
    json!({"path": "/memories/terse-prs", "file_text": TEXT})
}

const DONE: &str = r#"{"path":"/memories/terse-prs","page":"agent/memories/terse-prs","changed":true}"#;
const SAME: &str = r#"{"path":"/memories/terse-prs","page":"agent/memories/terse-prs","changed":false}"#;
const NAME: &str = "agent/memories/terse-prs";

fn written(graph: &Shared) -> Vec<String> {
    fn add(blocks: &[Block], depth: usize, out: &mut Vec<String>) {
        for block in blocks {
            out.push(format!("{depth}{}{}", if block.pre { "p " } else { " " }, block.content));
            add(&block.children, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    add(&graph.lock().unwrap().page(NAME).expect("the page").blocks, 0, &mut out);
    out
}

fn expected_blocks() -> Vec<String> {
    [
        "0p agent-memory:: true\ndescription:: Alice wants short notes\nmemory-type:: feedback",
        "0 Keep them short.\n```\n  two deep\n```",
        "1 Why: a long one stalls.",
        "0 Ask [[Bob]].",
    ]
    .map(str::to_owned)
    .to_vec()
}

#[tokio::test]
async fn a_new_page_is_created_with_its_properties_then_given_its_blocks_and_read_back() {
    let graph = graph();
    let logseq = logseq(&graph).await;
    assert_eq!(create(&logseq, terse()).await.unwrap(), DONE);
    assert_eq!(methods(&logseq), [USER, QUERY, QUERY, CREATE, QUERY, TREE, INSERT, QUERY, TREE]);
    assert_eq!(written(&graph), expected_blocks());

    let seen = logseq.seen.lock().unwrap();
    assert_eq!(seen[1]["args"][1], json!("\"agent/memories/terse-prs\""), "the name is bound with :in");
    assert!(!seen[1]["args"][0].as_str().unwrap().contains("terse"));
    assert_eq!(seen[3]["args"][0], json!(NAME));
    let given: Vec<(&String, &Value)> = seen[3]["args"][1].as_object().unwrap().iter().collect();
    assert_eq!(
        given,
        [
            (&"agent-memory".to_owned(), &json!("true")),
            (&"description".to_owned(), &json!("Alice wants short notes")),
            (&"memory-type".to_owned(), &json!("feedback"))
        ]
    );
    // after the property block, as siblings, each later line with two blanks more for LogSeq to take off
    assert_eq!(seen[6]["args"][0], json!(uuid(1)), "the property block of the page");
    assert_eq!(seen[6]["args"][1][0]["content"], json!("Keep them short.\n  ```\n    two deep\n  ```"));
    assert_eq!(seen[6]["args"][1][0]["children"][0]["content"], json!("Why: a long one stalls."));
}

#[tokio::test]
async fn a_text_of_properties_alone_creates_the_page_and_inserts_nothing() {
    let graph = graph();
    let logseq = logseq(&graph).await;
    let args = json!({"path": "/memories/terse-prs", "file_text": "description:: Alice"});
    assert_eq!(create(&logseq, args.clone()).await.unwrap(), DONE);
    assert_eq!(methods(&logseq), [USER, QUERY, QUERY, CREATE, QUERY, TREE]);
    forget(&logseq);
    assert_eq!(create(&logseq, args).await.unwrap(), SAME);
    assert_eq!(methods(&logseq), [USER, QUERY, TREE]);
}

#[tokio::test]
async fn a_repeat_changes_nothing_and_says_so() {
    let graph = graph();
    let logseq = logseq(&graph).await;
    create(&logseq, terse()).await.unwrap();
    let before = graph.lock().unwrap().pages.clone();
    forget(&logseq);
    assert_eq!(create(&logseq, terse()).await.unwrap(), SAME);
    assert_eq!(methods(&logseq), [USER, QUERY, TREE]);
    assert_eq!(graph.lock().unwrap().pages, before);
}

#[tokio::test]
async fn a_repeat_sees_past_what_logseq_writes_into_a_block() {
    let graph = graph();
    let logseq = logseq(&graph).await;
    create(&logseq, terse()).await.unwrap();
    {
        let mut graph = graph.lock().unwrap();
        let page = graph.pages.iter_mut().find(|page| page.name == NAME).unwrap();
        page.blocks[0].content.push_str("\nid:: 00000000-0000-4000-8000-000000000001");
        page.blocks[1].content.push_str("\nid:: 00000000-0000-4000-8000-000000000002");
        page.blocks[2].content.push_str("\ncollapsed:: true\n");
    }
    assert_eq!(create(&logseq, terse()).await.unwrap(), SAME);
}

#[tokio::test]
async fn a_page_with_only_those_properties_gets_the_blocks_an_earlier_call_did_not_add() {
    let graph = graph();
    graph.lock().unwrap().fault = Some((INSERT, Fault::Status(500)));
    let logseq = logseq(&graph).await;
    let message = error(&logseq, terse()).await;
    assert!(message.starts_with("Unknown outcome: a write for /memories/terse-prs (page agent/memories/terse-prs)"), "{message}");
    assert!(message.contains("HTTP 500"), "{message}");
    assert_eq!(written(&graph).len(), 1, "only the properties");

    graph.lock().unwrap().fault = None;
    forget(&logseq);
    assert_eq!(create(&logseq, terse()).await.unwrap(), DONE);
    assert_eq!(methods(&logseq), [USER, QUERY, TREE, QUERY, INSERT, QUERY, TREE]);
    assert_eq!(written(&graph), expected_blocks());
}

/// A page only a link made: no blocks and no properties. The property keys and links exist, as they must.
fn linked_only() -> Shared {
    let shared = graph();
    {
        let mut graph = shared.lock().unwrap();
        for name in ["agent-memory", "description", "memory-type", "project atlas"] {
            graph.add(name);
        }
        graph.add(NAME);
    }
    shared
}

const LINKED: &str = "description:: Alice wants [[Project Atlas]] notes\nmemory-type:: feedback\n- Keep them short.";

fn linked() -> Value {
    json!({"path": "/memories/terse-prs", "file_text": LINKED})
}

#[tokio::test]
async fn an_empty_page_takes_its_first_block_by_append_and_its_properties_by_update() {
    let graph = linked_only();
    let logseq = logseq(&graph).await;
    assert_eq!(create(&logseq, linked()).await.unwrap(), DONE);
    assert_eq!(methods(&logseq), [USER, QUERY, TREE, QUERY, CONFIGS, QUERY, APPEND, QUERY, TREE, UPDATE, QUERY, TREE, INSERT, QUERY, TREE]);
    assert_eq!(
        written(&graph),
        ["0p agent-memory:: true\ndescription:: Alice wants [[Project Atlas]] notes\nmemory-type:: feedback", "0 Keep them short."]
    );
    {
        let seen = logseq.seen.lock().unwrap();
        assert_eq!(seen[5]["args"][1], json!("[\"agent-memory\",\"description\",\"memory-type\",\"project atlas\"]"));
        assert!(seen[6]["args"][1].as_str().unwrap().starts_with("agent-memory::  true\n"), "the first write differs from the second");
        assert!(seen[9]["args"][1].as_str().unwrap().starts_with("agent-memory:: true\n"));
    }
    forget(&logseq);
    assert_eq!(create(&logseq, linked()).await.unwrap(), SAME);
    assert!(writes_of(&logseq).is_empty());
}

#[tokio::test]
async fn an_empty_page_is_refused_until_every_page_the_property_lines_name_exists() {
    let graph = graph();
    graph.lock().unwrap().add(NAME);
    graph.lock().unwrap().add("description");
    let logseq = logseq(&graph).await;
    let message = error(&logseq, linked()).await;
    assert!(message.contains("Missing: agent-memory, memory-type, project atlas."), "{message}");
    assert!(message.ends_with("Nothing was changed."), "{message}");
    assert!(writes_of(&logseq).is_empty());
}

#[tokio::test]
async fn an_item_of_a_comma_separated_property_must_exist_too() {
    let graph = linked_only();
    graph.lock().unwrap().comma_keys = vec!["reviewers"];
    graph.lock().unwrap().add("reviewers");
    let logseq = logseq(&graph).await;
    let args = json!({"path": "/memories/terse-prs", "file_text": "reviewers:: project atlas, Carol"});
    let message = error(&logseq, args).await;
    assert!(message.contains("Missing: carol."), "{message}");
    let args = json!({"path": "/memories/terse-prs", "file_text": "description:: see [[a [[b]] c]]"});
    assert!(error(&logseq, args).await.contains("can't be told"));
    assert!(writes_of(&logseq).is_empty());
}

/// Each refusal, and that no write was sent for it.
async fn refused(graph: &Shared, args: Value, why: &str) {
    let logseq = logseq(graph).await;
    let before = graph.lock().unwrap().pages.clone();
    let message = error(&logseq, args).await;
    assert!(message.contains(why), "{message}");
    assert!(!message.starts_with("Unknown outcome"), "{message}");
    assert!(writes_of(&logseq).is_empty(), "{:?}", methods(&logseq));
    assert_eq!(graph.lock().unwrap().pages, before);
}

fn with_page(change: impl FnOnce(&mut Graph)) -> Shared {
    let shared = graph();
    change(&mut shared.lock().unwrap());
    shared
}

#[tokio::test]
async fn a_page_in_an_alias_group_or_written_as_org_is_refused() {
    let aliased = with_page(|graph| graph.add(NAME).aliased = true);
    refused(&aliased, terse(), "alias group").await;
    let declared = with_page(|graph| graph.add(NAME).declared = true);
    refused(&declared, terse(), "alias group").await;
    let org = with_page(|graph| graph.add(NAME).format = Some("org"));
    refused(&org, terse(), "Org page").await;
    let org_block = with_page(|graph| {
        let mut block = graph.block("x");
        block.format = "org";
        graph.add(NAME).blocks = vec![block];
    });
    refused(&org_block, terse(), "Org page").await;
    let org_graph = with_page(|graph| graph.format = Some("org"));
    refused(&org_graph, terse(), "preferred format is not Markdown").await;
}

const FILE: &str = "pages/agent___memories___terse-prs.md";

/// LogSeq writes a page with no file to one named after it, over whatever a file of that name holds.
#[tokio::test]
async fn a_file_of_the_pages_name_that_holds_something_else_stops_every_write() {
    // another page by its title:: line, no page (a second file with one title), and two pages
    for pages in [vec!["other name"], vec![], vec!["other name", NAME]] {
        let absent = with_page(|graph| graph.files = vec![(FILE, "title:: other name\n- mine", pages.clone())]);
        refused(&absent, terse(), "a file of the graph").await;
        let empty = linked_only();
        empty.lock().unwrap().files = vec![(FILE, "- mine", pages.clone())];
        refused(&empty, linked(), "a file of the graph").await;
    }
    // even a blank one, when it is another page's
    let blank = with_page(|graph| graph.files = vec![(FILE, "", vec!["other name"])]);
    refused(&blank, terse(), "a file of the graph").await;
    // the empty page's own file, holding text its blocks don't show
    let own = linked_only();
    own.lock().unwrap().files = vec![(FILE, "- not read yet", vec![NAME])];
    refused(&own, linked(), "a file of the graph").await;
    // one file that is free does not excuse another
    let two = linked_only();
    two.lock().unwrap().files = vec![(FILE, "", vec![NAME]), ("pages/agent.memories.terse-prs.md", "- mine", vec!["other name"])];
    refused(&two, linked(), "a file of the graph").await;
    // a memory an earlier call left half written, with a file of its name beside its own
    let half = graph();
    half.lock().unwrap().fault = Some((INSERT, Fault::Status(500)));
    error(&logseq(&half).await, terse()).await;
    {
        let mut graph = half.lock().unwrap();
        graph.fault = None;
        graph.files = vec![(FILE, "- mine", vec!["other name"])];
    }
    refused(&half, terse(), "a file of the graph").await;
}

#[tokio::test]
async fn a_file_that_is_the_pages_own_is_no_bar() {
    let empty = linked_only();
    empty.lock().unwrap().files = vec![(FILE, "-\n", vec![NAME])];
    assert_eq!(create(&logseq(&empty).await, linked()).await.unwrap(), DONE);
    let half = graph();
    half.lock().unwrap().fault = Some((INSERT, Fault::Status(500)));
    error(&logseq(&half).await, terse()).await;
    {
        let mut graph = half.lock().unwrap();
        graph.fault = None;
        graph.files = vec![(FILE, "agent-memory:: true", vec![NAME])];
    }
    assert_eq!(create(&logseq(&half).await, terse()).await.unwrap(), DONE);
}

#[tokio::test]
async fn a_page_that_is_not_a_memory_is_never_written() {
    let with_blocks = with_page(|graph| {
        let block = graph.block("A list of my own.");
        graph.add(NAME).blocks = vec![block];
    });
    refused(&with_blocks, terse(), "is not a memory").await;
    let with_an_empty_block = with_page(|graph| {
        let block = graph.block("");
        graph.add(NAME).blocks = vec![block];
    });
    refused(&with_an_empty_block, terse(), "is not a memory").await;
    let with_properties = with_page(|graph| graph.add(NAME).properties = properties_in("status:: draft"));
    refused(&with_properties, terse(), "is not a memory").await;
}

#[tokio::test]
async fn a_memory_that_differs_is_never_overwritten() {
    for other in [
        json!({"path": "/memories/terse-prs", "file_text": "description:: Another\n- Keep them short."}),
        json!({"path": "/memories/terse-prs", "file_text": TEXT.replace("Ask [[Bob]].", "Ask [[Carol]].")}),
        json!({"path": "/memories/terse-prs", "file_text": format!("{TEXT}\n- One more.")}),
        json!({"path": "/memories/terse-prs", "file_text": "description:: Alice wants short notes\nmemory-type:: feedback"}),
    ] {
        let graph = graph();
        create(&logseq(&graph).await, terse()).await.unwrap();
        refused(&graph, other, "differs from file_text").await;
    }
}

#[tokio::test]
async fn a_bad_call_is_refused_before_any_call() {
    let logseq = logseq(&graph()).await;
    for (args, param) in [
        (json!({}), "path"),
        (json!({"path": "/memories/a"}), "file_text"),
        (json!({"path": "/memories", "file_text": "- x"}), "path"),
        (json!({"path": "/memories/A", "file_text": "- x"}), "path"),
        (json!({"path": "/memories/../x", "file_text": "- x"}), "path"),
        (json!({"path": "agent/memories/a", "file_text": "- x"}), "path"),
        (json!({"path": "/memories/a", "file_text": 5}), "file_text"),
        (json!({"path": "/memories/a", "file_text": "- TODO ask Bob"}), "file_text"),
        (json!({"path": "/memories/a", "file_text": "alias:: x\n- y"}), "file_text"),
        (json!({"path": "/memories/a", "file_text": "- a\n```"}), "file_text"),
    ] {
        let message = error(&logseq, args.clone()).await;
        assert!(message.starts_with(&format!("Invalid parameter '{param}': ")), "{args}: {message}");
    }
    let message = error(&logseq, json!({"path": "/memories/a", "file_text": "- a\n- TODO Alice's secret"})).await;
    assert!(message.contains("line 2") && !message.contains("secret"), "{message}");
    assert!(methods(&logseq).is_empty(), "{:?}", methods(&logseq));
}

#[tokio::test]
async fn a_failure_before_the_first_write_is_the_error_itself() {
    for (method, fault, expected) in [
        (USER, Fault::Status(500), "HTTP 500"),
        (USER, Fault::Null, "no answer"),
        (QUERY, Fault::Null, "no answer"),
        (QUERY, Fault::Error, "boom"),
        (TREE, Fault::Null, "no answer"),
        (CONFIGS, Fault::Null, "no answer"),
        (CONFIGS, Fault::Status(401), "rejected the auth token"),
    ] {
        let graph = linked_only();
        graph.lock().unwrap().fault = Some((method, fault));
        refused(&graph, linked(), expected).await;
    }
    let closed = MockLogseq { api_url: "http://127.0.0.1:1".into(), seen: Arc::default() };
    assert!(error(&closed, terse()).await.starts_with("Cannot connect to LogSeq"));
}

/// LogSeq answers a write that did nothing as one that worked, so only the read says it is done.
#[tokio::test]
async fn a_write_that_answers_success_and_changes_nothing_is_not_reported_as_done() {
    for (method, graph, args, sent) in [
        (CREATE, graph(), terse(), vec![CREATE]),
        (INSERT, graph(), terse(), vec![CREATE, INSERT]),
        (APPEND, linked_only(), linked(), vec![APPEND]),
        (UPDATE, linked_only(), linked(), vec![APPEND, UPDATE]),
        (INSERT, linked_only(), linked(), vec![APPEND, UPDATE, INSERT]),
    ] {
        graph.lock().unwrap().fault = Some((method, Fault::Noop));
        let logseq = logseq(&graph).await;
        let message = error(&logseq, args).await;
        assert!(message.starts_with("Unknown outcome: "), "{method}: {message}");
        assert!(message.contains("a read does not show the change"), "{method}: {message}");
        assert_eq!(writes_of(&logseq), sent, "{method}: nothing is written after the write that did not show");
    }
}

#[tokio::test]
async fn a_timeout_after_a_write_was_sent_is_an_unknown_outcome() {
    for (method, graph, args) in [
        (CREATE, graph(), terse()),
        (INSERT, graph(), terse()),
        (APPEND, linked_only(), linked()),
        (UPDATE, linked_only(), linked()),
    ] {
        graph.lock().unwrap().fault = Some((method, Fault::Hang));
        let logseq = logseq(&graph).await;
        let writes = WriteLock::default();
        let message = call(&quick(&logseq), &writes, args.clone()).await.unwrap_err().to_string();
        assert!(message.starts_with("Unknown outcome: "), "{method}: {message}");
        assert!(message.contains("did not respond within 300ms"), "{method}: {message}");
        assert_eq!(methods(&logseq).last().unwrap(), method, "no call after the one that timed out, and no retry");
        // the lock is free again
        graph.lock().unwrap().fault = None;
        tokio::time::timeout(std::time::Duration::from_secs(5), call(&quick(&logseq), &writes, args)).await.expect("not held").ok();
    }
}

#[tokio::test]
async fn a_failed_create_page_is_an_error_and_is_never_sent_again_without_properties() {
    let graph = graph();
    graph.lock().unwrap().fault = Some((CREATE, Fault::Error));
    let logseq = logseq(&graph).await;
    let message = error(&logseq, terse()).await;
    assert!(message.contains("boom"), "{message}");
    assert_eq!(methods(&logseq), [USER, QUERY, QUERY, CREATE]);
}

/// One memory write at a time: without the lock both calls would read before either wrote, and the page would hold the
/// blocks twice.
#[tokio::test]
async fn a_second_call_waits_for_the_first_and_changes_nothing() {
    let graph = graph();
    let logseq = logseq(&graph).await;
    let (client, writes) = (client(&logseq), WriteLock::default());
    let (first, second) = tokio::join!(call(&client, &writes, terse()), call(&client, &writes, terse()));
    let mut results = [first.unwrap(), second.unwrap()];
    results.sort_unstable();
    assert_eq!(results, [SAME, DONE]);
    assert_eq!(methods(&logseq), [USER, QUERY, QUERY, CREATE, QUERY, TREE, INSERT, QUERY, TREE, USER, QUERY, TREE]);
    assert_eq!(written(&graph), expected_blocks());
}

#[tokio::test]
async fn a_server_runs_its_memory_writes_one_at_a_time() {
    let graph = graph();
    let logseq = logseq(&graph).await;
    let server = LogseqServer::new(client(&logseq), false).with_memory(MemoryConfig { namespace: Namespace::default() });
    let calls = [(memory_create::NAME, terse()), (memory_create::NAME, terse())];
    let results = served(server, &calls).await;
    let mut texts: Vec<&str> = results.iter().map(|result| result["content"][0]["text"].as_str().unwrap()).collect();
    texts.sort_unstable();
    assert_eq!(texts, [SAME, DONE]);
    assert_eq!(written(&graph), expected_blocks());
    assert_eq!(writes_of(&logseq), [CREATE, INSERT]);
}

#[tokio::test]
async fn with_the_feature_off_the_tool_is_unknown_and_nothing_is_called() {
    let graph = graph();
    let logseq = logseq(&graph).await;
    let server = LogseqServer::new(client(&logseq), false);
    let results = served(server, &[(memory_create::NAME, terse())]).await;
    assert_eq!(results[0]["isError"], true);
    assert_eq!(results[0]["content"][0]["text"], r#"{"error":"Unknown tool: logseq_memory_create"}"#);
    assert!(methods(&logseq).is_empty(), "{:?}", methods(&logseq));
}
