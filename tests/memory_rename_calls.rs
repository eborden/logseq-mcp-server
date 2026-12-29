//! `logseq_memory_rename` against the mock LogSeq of `memory_mock`: what is renamed, the calls each case costs, what is
//! refused with nothing changed, and what a failed write says.

mod common;
mod memory_mock;

use common::{MockLogseq, client, methods};
use logseq_mcp_server::client::LogseqClient;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::memory::{Namespace, WriteLock};
use logseq_mcp_server::server::LogseqServer;
use logseq_mcp_server::tools::memory_rename;
use memory_mock::*;
use serde_json::{Map, Value, json};

const OLD: &str = "agent/memories/terse-prs";
const NEW: &str = "agent/memories/short-prs";
const DONE: &str = r#"{"path":"/memories/short-prs","page":"agent/memories/short-prs","oldPath":"/memories/terse-prs","changed":true}"#;
const OTHER: &str = "agent/memories/reviews";

async fn call(client: &LogseqClient, writes: &WriteLock, args: Value) -> Result<String, ToolError> {
    let result = memory_rename::call(client, writes, &Namespace::default(), args.as_object().cloned()).await?;
    let content = serde_json::to_value(&result.content[0]).unwrap();
    Ok(content["text"].as_str().unwrap().to_owned())
}

fn args() -> Value {
    json!({"old_path": "/memories/terse-prs", "new_path": "/memories/short-prs"})
}

async fn rename(logseq: &MockLogseq) -> Result<String, ToolError> {
    call(&client(logseq), &WriteLock::default(), args()).await
}

/// A page with the marker, its property block and one block of `content`.
fn add_memory(graph: &mut Graph, name: &str, content: &str) {
    let mut property = graph.block("agent-memory:: true");
    property.pre = true;
    let body = graph.block(content);
    let page = graph.add(name);
    page.properties = json!({"agent-memory": "true"}).as_object().unwrap().clone();
    page.blocks = vec![property, body];
}

/// A page of the user's with one block of `content`.
fn add_page(graph: &mut Graph, name: &str, content: &str) {
    let block = graph.block(content);
    graph.add(name).blocks = vec![block];
}

/// A graph holding the memory `terse-prs`, as `change` leaves it, and a mock of it that has seen nothing.
async fn memory(change: impl FnOnce(&mut Graph)) -> (Shared, MockLogseq) {
    let graph = with_page(|graph| {
        add_memory(graph, OLD, "Keep them short.");
        change(graph);
    });
    let logseq = logseq(&graph).await;
    (graph, logseq)
}

fn pages(graph: &Shared) -> Vec<Page> {
    graph.lock().unwrap().pages.clone()
}

fn contents(graph: &Shared, name: &str) -> Vec<String> {
    graph.lock().unwrap().page(name).unwrap().blocks.iter().map(|block| block.content.clone()).collect()
}

/// The call fails saying `why`, sends no write and changes nothing, at the cost of `calls` calls.
async fn refused(change: impl FnOnce(&mut Graph), calls: usize, why: &str) {
    let (graph, logseq) = memory(change).await;
    let before = pages(&graph);
    let message = rename(&logseq).await.unwrap_err().to_string();
    assert!(message.contains(why) && message.ends_with("Nothing was changed."), "{why}: {message}");
    assert_eq!(methods(&logseq).len(), calls, "{why}: {:?}", methods(&logseq));
    assert!(writes_of(&logseq).is_empty(), "{why}");
    assert_eq!(pages(&graph), before, "{why}");
}

#[tokio::test]
async fn a_memory_is_renamed_and_the_rename_is_read_back() {
    let (graph, logseq) = memory(|_| {}).await;
    let blocks = graph.lock().unwrap().page(OLD).unwrap().blocks.clone();
    assert_eq!(rename(&logseq).await.unwrap(), DONE);
    // the memory, its blocks, the new name, the names that hold the old one, the config, what refers to it, the files,
    // the rename, then the old name, the new page and its blocks
    assert_eq!(methods(&logseq), [QUERY, TREE, QUERY, QUERY, CONFIGS, QUERY, QUERY, RENAME, QUERY, QUERY, TREE]);
    assert_eq!(logseq.seen.lock().unwrap()[7]["args"], json!([OLD, NEW]));
    let graph = graph.lock().unwrap();
    assert!(graph.page(OLD).is_none());
    assert_eq!(graph.page(NEW).unwrap().blocks, blocks);
}

#[tokio::test]
async fn memory_pages_that_refer_to_it_are_rewritten_at_no_cost_per_page() {
    for referring in [1, 5] {
        let names: Vec<String> = (0..referring).map(|n| format!("{OTHER}-{n}")).collect();
        let (graph, logseq) = memory(|graph| {
            graph.pages[0].blocks[1].content = format!("Keep [[{OLD}]] short.");
            for name in &names {
                add_memory(graph, name, &format!("See [[{OLD}]] and #{OLD}."));
            }
        })
        .await;
        assert_eq!(rename(&logseq).await.unwrap(), DONE);
        // one query more for the property blocks, one more to read the links back
        assert_eq!(
            methods(&logseq),
            [QUERY, TREE, QUERY, QUERY, CONFIGS, QUERY, QUERY, QUERY, RENAME, QUERY, QUERY, TREE, QUERY],
            "{referring}"
        );
        assert_eq!(contents(&graph, NEW)[1], format!("Keep [[{NEW}]] short."));
        for name in &names {
            assert_eq!(contents(&graph, name)[1], format!("See [[{NEW}]] and #{NEW}."));
        }
    }
}

#[tokio::test]
async fn a_repeat_fails_says_the_new_path_has_a_page_and_changes_nothing() {
    let (graph, logseq) = memory(|_| {}).await;
    rename(&logseq).await.unwrap();
    let (before, logseq) = (pages(&graph), memory_mock::logseq(&graph).await);
    let message = rename(&logseq).await.unwrap_err().to_string();
    assert!(message.contains("there is no memory at this path"), "{message}");
    assert!(message.contains("A page is at new_path /memories/short-prs (page agent/memories/short-prs)"), "{message}");
    assert_eq!(methods(&logseq), [QUERY, QUERY]);
    assert_eq!(pages(&graph), before);
}

#[tokio::test]
async fn a_missing_old_path_says_whether_new_path_exists() {
    let empty = graph();
    let logseq = logseq(&empty).await;
    let message = rename(&logseq).await.unwrap_err().to_string();
    assert!(message.contains("there is no memory at this path") && message.contains("No page is at new_path"), "{message}");
    assert_eq!(methods(&logseq).len(), 2);
}

#[tokio::test]
async fn only_a_memory_is_renamed() {
    // a stub, a page of the user's, an alias group either way, an Org page, and a released memory
    for (change, calls, why) in [
        (Box::new(|graph: &mut Graph| graph.pages[0] = Page { blocks: vec![], properties: Map::new(), ..graph.pages[0].clone() }) as Box<dyn Fn(&mut Graph)>, 3, "there is no memory"),
        (Box::new(|graph| graph.pages[0].properties = Map::new()), 3, "is not a memory"),
        (Box::new(|graph| graph.pages[0].aliased = true), 3, "alias group"),
        (Box::new(|graph| graph.pages[0].declared = true), 3, "alias group"),
        (Box::new(|graph| graph.pages[0].format = Some("org")), 3, "Org page"),
        (Box::new(|graph| graph.pages[0].blocks[0].content = "description:: Alice".to_owned()), 2, "does not hold the agent-memory:: true line"),
    ] {
        refused(change, calls, why).await;
    }
}

#[tokio::test]
async fn a_page_at_the_new_path_is_never_merged_onto() {
    for change in [
        (|graph: &mut Graph| add_memory(graph, NEW, "Another.")) as fn(&mut Graph),
        |graph| add_page(graph, NEW, "A list of my own."),
        |graph| {
            graph.add(NEW);
        },
    ] {
        refused(change, 3, "a page exists at new_path").await;
    }
    // the same path both ways
    let (graph, logseq) = memory(|_| {}).await;
    let same = json!({"old_path": "/memories/terse-prs", "new_path": "/memories/terse-prs"});
    let message = call(&client(&logseq), &WriteLock::default(), same).await.unwrap_err().to_string();
    assert!(message.contains("a page exists at new_path"), "{message}");
    assert_eq!(pages(&graph).len(), 1);
}

#[tokio::test]
async fn a_new_path_under_the_old_one_is_refused_before_any_call() {
    let (_, logseq) = memory(|_| {}).await;
    let under = json!({"old_path": "/memories/terse-prs", "new_path": "/memories/terse-prs/old"});
    let message = call(&client(&logseq), &WriteLock::default(), under).await.unwrap_err().to_string();
    assert!(message.contains("new_path is under old_path") && message.ends_with("Nothing was changed."), "{message}");
    assert!(methods(&logseq).is_empty());
}

#[tokio::test]
async fn a_path_with_pages_under_it_or_a_title_that_holds_it_is_refused() {
    refused(|graph| {
        graph.add(&format!("{OLD}/atlas"));
    }, 4, "there are pages under old_path").await;
    for title in [format!("about [[{OLD}]]"), format!("note #{OLD}"), format!("agent/memories/about [[{OLD}]]"), format!("about [[ {OLD} ]]")] {
        refused(|graph| add_memory(graph, &title, "x"), 4, "the title of another page holds this page's name").await;
    }
    // a longer name that only starts the same holds nothing
    let (_, logseq) = memory(|graph| {
        graph.add(&format!("{OLD}-old"));
        graph.add(&format!("notes on {OLD}"));
    })
    .await;
    assert_eq!(rename(&logseq).await.unwrap(), DONE);
}

#[tokio::test]
async fn a_page_the_config_names_is_refused() {
    refused(|graph| graph.favorites = vec!["project atlas", "Agent/Memories/Terse-PRs"], 5, "favorites").await;
    refused(|graph| graph.home = Some("Agent/Memories/Terse-PRs"), 5, ":default-home").await;
    let (_, logseq) = memory(|graph| {
        graph.favorites = vec!["project atlas"];
        graph.home = Some("Contents");
    })
    .await;
    assert_eq!(rename(&logseq).await.unwrap(), DONE);
}

#[tokio::test]
async fn a_block_of_a_page_that_is_not_a_memory_naming_it_is_refused_wherever_it_is() {
    for name in ["project atlas", "agent/memories/unmarked", "agent/memories", "agent/memories-old/a", "jan 1st, 2025"] {
        for text in [format!("[[{OLD}]]"), format!("#{OLD}"), format!("tags:: {OLD}")] {
            refused(|graph| add_page(graph, name, &text), 6, "a block on a page that is not a memory names it").await;
        }
    }
    // a memory someone released by removing its line, while LogSeq still holds the property
    refused(
        |graph| {
            add_memory(graph, OTHER, &format!("[[{OLD}]]"));
            graph.pages[1].blocks.remove(0);
        },
        7,
        "a block on a page that is not a memory names it",
    )
    .await;
}

#[tokio::test]
async fn a_memory_that_cannot_be_rewritten_refuses_the_rename_and_is_named() {
    for text in [format!("reviewers:: {OLD}"), format!("[[{}]]", OLD.to_uppercase()), format!("[[{OLD}]] (#{OLD})")] {
        refused(|graph| add_memory(graph, OTHER, &text), 7, "the memory /memories/reviews refers to it").await;
    }
    // the source's own blocks are held to the same
    refused(|graph| graph.pages[0].blocks[1].content = format!("tags:: {OLD}"), 6, "the memory /memories/terse-prs refers to it").await;
    refused(
        |graph| {
            add_memory(graph, OTHER, &format!("[[{OLD}]]"));
            graph.pages[1].blocks[1].format = "org";
        },
        6,
        "it is an Org page",
    )
    .await;
    // a page a person marked under a name no path gives
    refused(|graph| add_memory(graph, "agent/memories/field notes", &format!("[[{OLD}]]")), 6, "its name is not one a memory path can give").await;
    refused(|graph| add_memory(graph, "agent/memories", &format!("[[{OLD}]]")), 6, "its name is not one a memory path can give").await;
}

#[tokio::test]
async fn a_referring_memory_page_in_an_alias_group_is_not_rewritten() {
    for declared in [false, true] {
        refused(
            |graph| {
                add_memory(graph, OTHER, &format!("[[{OLD}]]"));
                graph.pages[1].aliased = !declared;
                graph.pages[1].declared = declared;
            },
            6,
            "the memory /memories/reviews refers to it and can't be rewritten: it is in an alias group",
        )
        .await;
    }
}

#[tokio::test]
async fn a_first_block_that_holds_the_name_refuses_the_rename_which_would_add_a_title_line() {
    let values = [format!("about {OLD} only"), format!("about [[{OLD}]]"), format!("see {OLD}-2"), format!("see {}", OLD.to_uppercase())];
    for value in values {
        refused(
            |graph| graph.pages[0].blocks[0].content = format!("agent-memory:: true\ndescription:: {value}"),
            2,
            "LogSeq would add a title:: line to it",
        )
        .await;
    }
}

#[tokio::test]
async fn a_file_the_rename_could_replace_refuses_it() {
    for (path, pages, changed) in [
        // something is at the new name's file already
        ("pages/agent___memories___short-prs.md", vec!["project atlas"], false),
        ("pages/agent___memories___short-prs.md", vec![], false),
        // the source's own file holds another page
        ("pages/agent___memories___terse-prs.md", vec!["project atlas"], false),
        // its own file is what it should be
        ("pages/agent___memories___terse-prs.md", vec![OLD], true),
    ] {
        let (graph, logseq) = memory(|graph| graph.files = vec![(path, "text", pages.clone())]).await;
        let result = rename(&logseq).await;
        if changed {
            assert_eq!(result.unwrap(), DONE);
        } else {
            assert!(result.unwrap_err().to_string().contains("a file of the graph already has the name"), "{path} {pages:?}");
            assert!(writes_of(&logseq).is_empty());
            assert!(graph.lock().unwrap().page(OLD).is_some());
        }
    }
}

#[tokio::test]
async fn a_bad_call_is_refused_before_any_call() {
    let logseq = logseq(&graph()).await;
    for (arguments, param) in [
        (json!({}), "old_path"),
        (json!({"old_path": "/memories/a"}), "new_path"),
        (json!({"old_path": "/memories", "new_path": "/memories/a"}), "old_path"),
        (json!({"old_path": "/memories/a", "new_path": "/memories"}), "new_path"),
        (json!({"old_path": "/memories/A", "new_path": "/memories/b"}), "old_path"),
        (json!({"old_path": "/memories/a", "new_path": "/memories/b/.."}), "new_path"),
        (json!({"old_path": 1, "new_path": "/memories/b"}), "old_path"),
    ] {
        let message = call(&client(&logseq), &WriteLock::default(), arguments.clone()).await.unwrap_err().to_string();
        assert!(message.starts_with(&format!("Invalid parameter '{param}': ")), "{arguments}: {message}");
    }
    assert!(methods(&logseq).is_empty(), "{:?}", methods(&logseq));
}

#[tokio::test]
async fn a_failure_before_the_write_is_the_error_itself() {
    for (method, fault) in [(QUERY, Fault::Error), (QUERY, Fault::Null), (TREE, Fault::Status(500)), (CONFIGS, Fault::Null)] {
        let (graph, logseq) = memory(|graph| graph.fault = Some((method, fault))).await;
        let message = rename(&logseq).await.unwrap_err().to_string();
        assert!(!message.contains("Unknown outcome") && !message.contains("not renamed"), "{method}: {message}");
        assert!(writes_of(&logseq).is_empty(), "{method}");
        assert!(graph.lock().unwrap().page(OLD).is_some());
    }
}

#[tokio::test]
async fn a_rename_that_does_not_show_is_an_unknown_outcome() {
    for change in [
        // LogSeq did nothing and answered as if it had
        (|graph: &mut Graph| graph.fault = Some((RENAME, Fault::Noop))) as fn(&mut Graph),
        |graph| graph.fault = Some((RENAME, Fault::Hang)),
        |graph| graph.fault = Some((RENAME, Fault::Error)),
        |graph| graph.after_delete = Some(Fault::Status(500)),
    ] {
        let graph = with_page(|graph| {
            add_memory(graph, OLD, "Keep them short.");
            change(graph);
        });
        let logseq = logseq(&graph).await;
        let message = call(&quick(&logseq), &WriteLock::default(), args()).await.unwrap_err().to_string();
        assert!(message.starts_with("Unknown outcome: ") && message.contains("renames nothing more"), "{message}");
    }
}

#[tokio::test]
async fn a_retry_sent_while_the_first_call_runs_waits_and_renames_nothing() {
    let (graph, logseq) = memory(|_| {}).await;
    let (client, writes) = (client(&logseq), WriteLock::default());
    let (first, second) = tokio::join!(call(&client, &writes, args()), call(&client, &writes, args()));
    assert_eq!(first.unwrap(), DONE);
    assert!(second.unwrap_err().to_string().contains("there is no memory at this path"));
    assert_eq!(writes_of(&logseq), [RENAME]);
    assert!(graph.lock().unwrap().page(NEW).is_some());
}

#[tokio::test]
async fn with_the_feature_off_the_tool_is_unknown_and_nothing_is_called() {
    let (_, logseq) = memory(|_| {}).await;
    let results = served(LogseqServer::new(client(&logseq), false), &[(memory_rename::NAME, args())]).await;
    assert_eq!(results[0]["content"][0]["text"], r#"{"error":"Unknown tool: logseq_memory_rename"}"#);
    assert!(methods(&logseq).is_empty());
    let server = LogseqServer::new(client(&logseq), false).with_memory(logseq_mcp_server::memory::MemoryConfig { namespace: Namespace::default() });
    let results = served(server, &[(memory_rename::NAME, args())]).await;
    assert_eq!(results[0]["content"][0]["text"], DONE);
}
