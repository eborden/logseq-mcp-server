//! `logseq_memory_delete` against the mock LogSeq of `memory_mock`: what is deleted, the calls each case costs, what is
//! refused with no write sent, a repeat, a delete that answers and changes nothing, a timeout after it was sent, one
//! write at a time, and no write with the feature off. Every page, name and date here is made up (BR-0001).

mod common;
mod memory_mock;

use common::{MockLogseq, client, methods};
use logseq_mcp_server::client::LogseqClient;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::memory::{MemoryConfig, Namespace, WriteLock};
use logseq_mcp_server::server::LogseqServer;
use logseq_mcp_server::tools::{memory_create, memory_delete};
use memory_mock::*;
use serde_json::{Value, json};

const DONE: &str = r#"{"path":"/memories/terse-prs","page":"agent/memories/terse-prs","changed":true}"#;
const NAME: &str = "agent/memories/terse-prs";
/// A page of the user's that links to the memory
const LINKING: &str = "project atlas";
const LINK: &str = "See [[agent/memories/terse-prs]] and ((00000000-0000-4000-8000-000000000003))";

async fn call(client: &LogseqClient, writes: &WriteLock, args: Value) -> Result<String, ToolError> {
    let result = memory_delete::call(client, writes, &Namespace::default(), args.as_object().cloned()).await?;
    let content = serde_json::to_value(&result).unwrap()["content"].clone();
    assert_eq!(content.as_array().unwrap().len(), 1, "one block, no tips");
    Ok(content[0]["text"].as_str().unwrap().to_owned())
}

fn args() -> Value {
    json!({"path": "/memories/terse-prs"})
}

async fn delete(logseq: &MockLogseq) -> Result<String, ToolError> {
    call(&client(logseq), &WriteLock::default(), args()).await
}

/// A graph holding a memory made by `create` and a page that links to it, and a mock of it that has seen nothing.
async fn memory() -> (Shared, MockLogseq) {
    let graph = graph();
    let logseq = logseq(&graph).await;
    let args = json!({"path": "/memories/terse-prs", "file_text": "description:: Alice wants short notes\n- Keep them short."});
    memory_create::call(&client(&logseq), &WriteLock::default(), &Namespace::default(), args.as_object().cloned()).await.unwrap();
    {
        let mut graph = graph.lock().unwrap();
        let link = graph.block(LINK);
        graph.add(LINKING).blocks = vec![link];
    }
    forget(&logseq);
    (graph, logseq)
}

fn pages(graph: &Shared) -> Vec<Page> {
    graph.lock().unwrap().pages.clone()
}

/// The call fails saying `why`, sends no write and changes nothing, at the cost of `calls` calls.
async fn refused(graph: &Shared, calls: usize, why: &str) {
    let before = pages(graph);
    let logseq = logseq(graph).await;
    let message = delete(&logseq).await.unwrap_err().to_string();
    assert!(message.contains(why) && message.ends_with("Nothing was changed."), "{why}: {message}");
    assert_eq!(methods(&logseq).len(), calls, "{why}: {:?}", methods(&logseq));
    assert!(writes_of(&logseq).is_empty(), "{why}");
    assert_eq!(pages(graph), before, "{why}");
}

#[tokio::test]
async fn a_memory_is_deleted_by_name_and_what_refers_to_it_keeps_its_text() {
    let (graph, logseq) = memory().await;
    let others: Vec<Page> = pages(&graph).into_iter().filter(|page| page.name != NAME).collect();
    assert_eq!(delete(&logseq).await.unwrap(), DONE);
    // under it, the favorites, the page, its blocks, the delete, the read back
    assert_eq!(methods(&logseq), [QUERY, CONFIGS, QUERY, TREE, DELETE, QUERY]);
    assert_eq!(logseq.seen.lock().unwrap()[4]["args"], json!([NAME]));
    // the one query that asks for the page's file is the read before the delete
    let asks_file = |at: usize| logseq.seen.lock().unwrap()[at]["args"][0].as_str().unwrap().contains(":block/file");
    assert!(asks_file(2) && !asks_file(5));
    assert_eq!(pages(&graph), others);
}

#[tokio::test]
async fn a_repeat_finds_no_memory_and_writes_nothing() {
    let (graph, logseq) = memory().await;
    delete(&logseq).await.unwrap();
    refused(&graph, 3, "there is no memory at this path").await;
}

#[tokio::test]
async fn a_path_with_any_page_under_it_is_refused() {
    let child = "agent/memories/terse-prs/atlas";
    // a memory, a page of the user's, and one only a link made
    for make in [
        (|graph: &mut Graph, name: &str| {
            let block = graph.block("agent-memory:: true");
            let page = graph.add(name);
            page.properties = json!({"agent-memory": "true"}).as_object().unwrap().clone();
            page.blocks = vec![block];
        }) as fn(&mut Graph, &str),
        |graph, name| {
            let block = graph.block("A list of my own.");
            graph.add(name).blocks = vec![block];
        },
        |graph, name| {
            graph.add(name);
        },
    ] {
        let (graph, _) = memory().await;
        make(&mut graph.lock().unwrap(), child);
        refused(&graph, 1, "there are pages under this path").await;
    }
    // with no page of its own, the answer is the same
    let under = with_page(|graph| {
        graph.add(child);
    });
    refused(&under, 1, "there are pages under this path").await;
    // a longer name that only starts the same is not under it
    let (graph, logseq) = memory().await;
    graph.lock().unwrap().add("agent/memories/terse-prs-old");
    assert_eq!(delete(&logseq).await.unwrap(), DONE);
}

#[tokio::test]
async fn a_favorite_page_is_refused() {
    for spelling in ["agent/memories/terse-prs", "Agent/Memories/Terse-PRs"] {
        let (graph, _) = memory().await;
        graph.lock().unwrap().favorites = vec!["project atlas", spelling];
        refused(&graph, 2, "favorites").await;
    }
    let (graph, logseq) = memory().await;
    graph.lock().unwrap().favorites = vec!["project atlas", "agent/memories", "agent/memories/terse-prs-old"];
    assert_eq!(delete(&logseq).await.unwrap(), DONE);
}

#[tokio::test]
async fn only_a_memory_is_deleted() {
    refused(&graph(), 3, "there is no memory at this path").await;
    let linked = with_page(|graph| {
        graph.add(NAME);
    });
    refused(&linked, 4, "there is no memory at this path").await;
    let theirs = with_page(|graph| {
        let block = graph.block("A list of my own.");
        graph.add(NAME).blocks = vec![block];
    });
    refused(&theirs, 4, "is not a memory").await;
    for (change, why) in [
        (Box::new(|page: &mut Page| page.aliased = true) as Box<dyn Fn(&mut Page)>, "alias group"),
        (Box::new(|page: &mut Page| page.declared = true), "alias group"),
        (Box::new(|page: &mut Page| page.format = Some("org")), "Org page"),
        (Box::new(|page: &mut Page| page.blocks[1].format = "org"), "Org page"),
    ] {
        let (graph, _) = memory().await;
        change(graph.lock().unwrap().pages.iter_mut().find(|page| page.name == NAME).unwrap());
        refused(&graph, 4, why).await;
    }
}

/// LogSeq gives a page its file a second or two after making it, and a delete before that leaves no copy of it.
#[tokio::test]
async fn a_page_with_no_file_yet_is_refused_and_the_same_call_deletes_it_once_it_has_one() {
    let (graph, _) = memory().await;
    let saved = |graph: &Shared, unsaved| graph.lock().unwrap().pages.iter_mut().find(|page| page.name == NAME).unwrap().unsaved = unsaved;
    saved(&graph, true);
    refused(&graph, 4, "has not saved the page to a file yet").await;
    saved(&graph, false);
    let logseq = logseq(&graph).await;
    assert_eq!(delete(&logseq).await.unwrap(), DONE);
}

/// LogSeq's page property can outlast the line: a page whose first block no longer says it is a memory is not deleted.
#[tokio::test]
async fn a_page_whose_text_has_lost_the_marker_is_refused() {
    for change in [
        (|page: &mut Page| page.blocks[0].content = "description:: Alice wants short notes".to_owned()) as fn(&mut Page),
        |page| page.blocks[0].content = "agent-memory:: false".to_owned(),
        |page| page.blocks[0].pre = false,
        |page| {
            page.blocks.remove(0);
        },
    ] {
        let (graph, _) = memory().await;
        change(graph.lock().unwrap().pages.iter_mut().find(|page| page.name == NAME).unwrap());
        refused(&graph, 4, "does not hold the agent-memory:: true line").await;
    }
}

#[tokio::test]
async fn a_bad_call_is_refused_before_any_call() {
    let logseq = logseq(&graph()).await;
    for arguments in [json!({}), json!({"path": "/memories"}), json!({"path": "/memories/"}), json!({"path": "/memories/A"}), json!({"path": "/memories/a/.."}), json!({"path": "agent/memories/a"}), json!({"path": 1})] {
        let message = call(&client(&logseq), &WriteLock::default(), arguments.clone()).await.unwrap_err().to_string();
        assert!(message.starts_with("Invalid parameter 'path': "), "{arguments}: {message}");
    }
    assert!(methods(&logseq).is_empty(), "{:?}", methods(&logseq));
}

#[tokio::test]
async fn a_failure_before_the_write_is_the_error_itself() {
    for (method, fault, expected) in [
        (QUERY, Fault::Null, "no answer"),
        (QUERY, Fault::Error, "boom"),
        (CONFIGS, Fault::Null, "no answer"),
        (CONFIGS, Fault::Status(500), "HTTP 500"),
        (TREE, Fault::Null, "no answer"),
        (TREE, Fault::Status(500), "HTTP 500"),
    ] {
        let (graph, _) = memory().await;
        graph.lock().unwrap().fault = Some((method, fault));
        let logseq = logseq(&graph).await;
        let message = delete(&logseq).await.unwrap_err().to_string();
        assert!(message.contains(expected) && !message.starts_with("Unknown outcome"), "{method}: {message}");
        assert!(writes_of(&logseq).is_empty());
    }
}

/// `deletePage` answers `null` whether or not it deleted: only the read says it is done.
#[tokio::test]
async fn a_delete_that_answers_and_changes_nothing_is_an_unknown_outcome() {
    for fault in [Fault::Noop, Fault::Null, Fault::Error, Fault::Status(500)] {
        let (graph, _) = memory().await;
        graph.lock().unwrap().fault = Some((DELETE, fault));
        let before = pages(&graph);
        let logseq = logseq(&graph).await;
        let message = delete(&logseq).await.unwrap_err().to_string();
        assert!(message.starts_with("Unknown outcome: a write for /memories/terse-prs"), "{message}");
        assert!(message.contains("Repeating the call deletes nothing more"), "{message}");
        assert_eq!(writes_of(&logseq), [DELETE], "sent once");
        assert_eq!(pages(&graph), before);
    }
}

#[tokio::test]
async fn a_read_back_that_fails_is_an_unknown_outcome() {
    for fault in [Fault::Null, Fault::Error, Fault::Status(500)] {
        let (graph, logseq) = memory().await;
        graph.lock().unwrap().after_delete = Some(fault);
        let message = delete(&logseq).await.unwrap_err().to_string();
        assert!(message.starts_with("Unknown outcome: "), "{message}");
    }
}

#[tokio::test]
async fn a_timeout_after_the_delete_was_sent_is_an_unknown_outcome() {
    let (graph, _) = memory().await;
    graph.lock().unwrap().fault = Some((DELETE, Fault::Hang));
    let logseq = logseq(&graph).await;
    let writes = WriteLock::default();
    let message = call(&quick(&logseq), &writes, args()).await.unwrap_err().to_string();
    assert!(message.starts_with("Unknown outcome: "), "{message}");
    assert_eq!(methods(&logseq).last().unwrap(), DELETE, "no call after the one that timed out, and no retry");
    graph.lock().unwrap().fault = None;
    let again = tokio::time::timeout(std::time::Duration::from_secs(5), call(&quick(&logseq), &writes, args())).await;
    assert_eq!(again.expect("not held").unwrap(), DONE);
}

/// One memory write at a time: without the lock both calls would read the page and both would delete.
#[tokio::test]
async fn a_second_call_waits_for_the_first_and_deletes_nothing() {
    let (_, logseq) = memory().await;
    let (client, writes) = (client(&logseq), WriteLock::default());
    let (first, second) = tokio::join!(call(&client, &writes, args()), call(&client, &writes, args()));
    let (done, failed): (Vec<_>, Vec<_>) = [first, second].into_iter().partition(Result::is_ok);
    assert_eq!(done.into_iter().map(Result::unwrap).collect::<Vec<_>>(), [DONE]);
    assert!(failed[0].as_ref().unwrap_err().to_string().contains("there is no memory"));
    assert_eq!(writes_of(&logseq), [DELETE]);
}

#[tokio::test]
async fn a_server_deletes_through_the_tool_and_with_the_feature_off_it_is_unknown() {
    let (graph, logseq) = memory().await;
    let before = pages(&graph);
    let results = served(LogseqServer::new(client(&logseq), false), &[(memory_delete::NAME, args())]).await;
    assert_eq!(results[0]["isError"], true);
    assert_eq!(results[0]["content"][0]["text"], r#"{"error":"Unknown tool: logseq_memory_delete"}"#);
    assert!(methods(&logseq).is_empty(), "{:?}", methods(&logseq));
    assert_eq!(pages(&graph), before);

    let server = LogseqServer::new(client(&logseq), false).with_memory(MemoryConfig { namespace: Namespace::default() });
    let results = served(server, &[(memory_delete::NAME, args())]).await;
    assert_eq!(results[0]["content"][0]["text"], DONE);
}
