//! With the memory tools on, `logseq_find_pages` and `logseq_find_blocks` leave memory pages and their blocks out
//! (ADR-0047 point 8, #916), through their `call_with` and the server, against a mock LogSeq: what is left out and what
//! is still found, the page a call names, the counts and the cursor, the calls each search makes with the feature on and
//! off, and the errors of the one query that says which pages are memories. Every page and block here is made up
//! (BR-0001).

mod common;

use common::{MockLogseq, Reply, client, methods, mock_logseq_answering, mock_logseq_replying, uuid};
use logseq_mcp_server::dates::Clock;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::memory::{MemoryConfig, Namespace};
use logseq_mcp_server::server::LogseqServer;
use logseq_mcp_server::snapshots::Snapshots;
use logseq_mcp_server::tools::{find_blocks, find_pages};
use rmcp::ServiceExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// 2025-03-12T12:00:00Z
const NOW: Clock = Clock::Fixed(1_741_780_800_000);
const QUERY: &str = "logseq.DB.datascriptQuery";
const ALL_PAGES: &str = "logseq.Editor.getAllPages";

// ---- a made-up graph ----

#[derive(Clone)]
struct Page {
    id: i64,
    name: &'static str,
    marked: bool,
    /// The ids in its `alias`
    alias: &'static [i64],
    written: bool,
}

const fn page(id: i64, name: &'static str) -> Page {
    Page { id, name, marked: false, alias: &[], written: true }
}

const fn memory(id: i64, name: &'static str) -> Page {
    Page { id, name, marked: true, alias: &[], written: true }
}

/// The pages: the two memories are 10 and 11 (10 has the alias stub 16). Everything else is an ordinary page, the
/// unmarked one under the namespace (12), the namespace page itself (13), a marked page beside the namespace (14) and a
/// marked page outside it (15) among them.
const PAGES: &[Page] = &[
    page(1, "Project Atlas"),
    page(2, "Alice"),
    Page { alias: &[16], ..memory(10, "agent/memories/terse-prs") },
    memory(11, "agent/memories/projects/quokka"),
    page(12, "agent/memories/scratch"),
    memory(13, "agent/memories"),
    memory(14, "agent/memories-old/quokka"),
    memory(15, "notes/quokka"),
    Page { alias: &[10], written: false, ..page(16, "terse quokka") },
];

/// Every page but the memories and the memory's alias, in name order.
const VISIBLE: [&str; 6] =
    ["agent/memories", "agent/memories-old/quokka", "agent/memories/scratch", "Alice", "notes/quokka", "Project Atlas"];

/// A page as `getAllPages` and a Datalog pull spell its properties: camelCase and kebab-case.
fn properties(marker_key: &str) -> Value {
    let mut properties = serde_json::Map::new();
    properties.insert(marker_key.to_owned(), json!(true));
    properties.insert("status".to_owned(), json!("doing"));
    Value::Object(properties)
}

fn all_pages(pages: &[Page]) -> Value {
    Value::Array(
        pages
            .iter()
            .map(|page| {
                let mut value = json!({"id": page.id, "name": page.name.to_lowercase(), "originalName": page.name});
                if page.written {
                    value["file"] = json!({"id": page.id + 5000});
                }
                if !page.alias.is_empty() {
                    value["alias"] = Value::Array(page.alias.iter().map(|id| json!({"id": id})).collect());
                }
                value["properties"] = if page.marked { properties("agentMemory") } else { json!({"status": "doing"}) };
                value
            })
            .collect(),
    )
}

/// A block, its page and its text.
#[derive(Clone, Copy)]
struct Block {
    id: i64,
    page: i64,
    content: &'static str,
}

/// Newest first: 108 (a memory), 107, 106 (a memory), ... so a cap that counted memory blocks would show fewer hits.
const BLOCKS: &[Block] = &[
    Block { id: 101, page: 1, content: "quokka survey plan" },
    Block { id: 102, page: 10, content: "quokka rule" },
    Block { id: 103, page: 2, content: "Alice counts the quokka" },
    Block { id: 104, page: 11, content: "quokka tally" },
    Block { id: 105, page: 12, content: "quokka rough list" },
    Block { id: 106, page: 11, content: "count the quokka monthly" },
    Block { id: 107, page: 15, content: "quokka notes" },
    Block { id: 108, page: 10, content: "quokka, briefly" },
];

/// The ids of the blocks that sit on no memory page, newest first.
const VISIBLE_HITS: [i64; 4] = [107, 105, 103, 101];
const EVERY_HIT: [i64; 8] = [108, 107, 106, 105, 104, 103, 102, 101];

fn hit_row(block: &Block) -> Value {
    let page = PAGES.iter().find(|page| page.id == block.page).unwrap();
    json!([{"id": block.id, "uuid": uuid(block.id), "content": block.content,
            "page": {"id": page.id, "name": page.name.to_lowercase(), "original-name": page.name}}])
}

fn pulled(page: &Page) -> Value {
    json!({"id": page.id, "uuid": uuid(page.id), "name": page.name.to_lowercase(), "original-name": page.name})
}

fn query_of(request: &Value) -> &str {
    request["args"][0].as_str().unwrap_or_default()
}

fn is_memory_query(request: &Value) -> bool {
    query_of(request).contains("clojure.string/starts-with?")
}

fn is_search(request: &Value) -> bool {
    query_of(request).starts_with("[:find (pull ?b [* {:block/page")
}

/// What LogSeq answers: the page list, the resolver's first query (exact names), the search (every block, or the blocks
/// of the pages the query grounds), the pages that start with the bound prefix, and the pages of `include_context`.
fn answer(request: &Value) -> Value {
    let query = query_of(request);
    if request["method"] == ALL_PAGES {
        return all_pages(PAGES);
    }
    if query.contains(":in $ ?n :where (or-join [?n ?page ?via]") {
        let name: String = serde_json::from_str(request["args"][1].as_str().unwrap()).unwrap();
        return Value::Array(PAGES.iter().filter(|page| page.name.to_lowercase() == name).map(|page| json!([pulled(page), "name"])).collect());
    }
    if is_memory_query(request) {
        let prefix: String = serde_json::from_str(request["args"][1].as_str().unwrap()).unwrap();
        return Value::Array(
            PAGES
                .iter()
                .filter(|page| page.name.to_lowercase().starts_with(&prefix))
                .map(|page| {
                    let mut row = json!({"id": page.id});
                    if page.marked {
                        row["properties"] = properties("agent-memory");
                    }
                    json!([row])
                })
                .collect(),
        );
    }
    if is_search(request) {
        // `page` grounds `?page`: the blocks of those pages only
        let on: Option<Vec<i64>> = query
            .split("(ground [")
            .nth(1)
            .filter(|_| query.contains("[?page ...]]"))
            .map(|ids| ids.split(']').next().unwrap().split_whitespace().map(|id| id.parse().unwrap()).collect());
        return Value::Array(BLOCKS.iter().filter(|block| on.as_ref().is_none_or(|on| on.contains(&block.page))).map(hit_row).collect());
    }
    if query.starts_with("[:find (pull ?p [*])") {
        return Value::Array(PAGES.iter().map(|page| json!([pulled(page)])).collect());
    }
    panic!("unexpected request: {request}")
}

async fn logseq() -> MockLogseq {
    mock_logseq_answering(answer).await
}

// ---- calls ----

fn namespace() -> Namespace {
    Namespace::default()
}

fn snapshots() -> Snapshots {
    Snapshots::new(1_760_000_000_000)
}

fn arguments(value: Value) -> Option<rmcp::model::JsonObject> {
    value.as_object().cloned()
}

fn content(result: &rmcp::model::CallToolResult, block: usize) -> Value {
    let content = serde_json::to_value(result).unwrap()["content"].clone();
    serde_json::from_str(content[block]["text"].as_str().unwrap()).unwrap()
}

async fn pages_with(logseq: &MockLogseq, snapshots: &Snapshots, memory: Option<&Namespace>, args: Value) -> Value {
    let result = find_pages::call_with(&client(logseq), false, snapshots, memory, arguments(args)).await.unwrap();
    content(&result, 0)
}

/// `find_pages` with the feature on, on a fresh server.
async fn pages(args: Value) -> (Value, Vec<String>) {
    let logseq = logseq().await;
    let body = pages_with(&logseq, &snapshots(), Some(&namespace()), args).await;
    (body, methods(&logseq))
}

fn names(body: &Value) -> Vec<&str> {
    body["pages"].as_array().unwrap().iter().map(|page| page["name"].as_str().unwrap()).collect()
}

async fn blocks_with(
    logseq: &MockLogseq,
    snapshots: &Snapshots,
    memory: Option<&Namespace>,
    args: Value,
) -> Result<(Vec<Value>, Value), ToolError> {
    let result = find_blocks::call_with(&client(logseq), false, NOW, snapshots, None, memory, arguments(args)).await?;
    Ok((content(&result, 0).as_array().unwrap().clone(), content(&result, 1)["meta"].clone()))
}

/// `find_blocks` with the feature on, on a fresh server.
async fn blocks(args: Value) -> (Vec<Value>, Value, MockLogseq) {
    let logseq = logseq().await;
    let (results, meta) = blocks_with(&logseq, &snapshots(), Some(&namespace()), args).await.unwrap();
    (results, meta, logseq)
}

fn ids(results: &[Value]) -> Vec<i64> {
    results.iter().map(|hit| hit["uuid"].as_str().unwrap().rsplit('-').next().unwrap().parse().unwrap()).collect()
}

fn memory_queries(logseq: &MockLogseq) -> Vec<Value> {
    logseq.seen.lock().unwrap().iter().filter(|request| is_memory_query(request)).cloned().collect()
}

// ---- find_pages ----

#[tokio::test]
async fn with_the_feature_off_every_page_is_listed() {
    let logseq = logseq().await;
    let body = pages_with(&logseq, &snapshots(), None, json!({})).await;
    assert_eq!(body["total"], 8);
    assert!(names(&body).contains(&"agent/memories/terse-prs"));
    assert_eq!(methods(&logseq), [ALL_PAGES]);
}

#[tokio::test]
async fn memory_pages_are_left_out_at_no_extra_call_and_nothing_warns_of_it() {
    let (body, calls) = pages(json!({})).await;
    assert_eq!(names(&body), VISIBLE);
    assert_eq!(body, json!({"total": 6, "pages": VISIBLE.map(|name| json!({"name": name}))}));
    assert_eq!(calls, [ALL_PAGES]);
}

#[tokio::test]
async fn the_name_alias_and_property_filters_find_no_memory_page() {
    // by name, and by a memory's alias
    let (body, _) = pages(json!({"text": "quokka"})).await;
    assert_eq!(names(&body), ["agent/memories-old/quokka", "notes/quokka"]);
    assert_eq!(body["total"], 2);
    let (body, _) = pages(json!({"text": "terse"})).await;
    assert_eq!(body, json!({"total": 0, "pages": []}));
    let (body, _) = pages(json!({"property": "status", "value": "doing"})).await;
    assert_eq!(names(&body), VISIBLE);
}

#[tokio::test]
async fn a_page_the_call_names_is_read_by_its_name_or_its_alias() {
    let (body, _) = pages(json!({"names": ["agent/memories/terse-prs", "Alice", "agent/memories/projects/quokka"]})).await;
    assert_eq!(names(&body), ["agent/memories/projects/quokka", "agent/memories/terse-prs", "Alice"]);
    assert_eq!(body["total"], 3);
    assert_eq!(body["names"][0]["page"], "agent/memories/terse-prs");
    let (body, _) = pages(json!({"names": ["terse quokka"]})).await;
    assert_eq!(body["names"], json!([{"name": "terse quokka", "page": "agent/memories/terse-prs"}]));
    assert_eq!(body["pages"], json!([{"name": "agent/memories/terse-prs", "aliases": ["terse quokka"]}]));
    // the other filters still apply to it
    let (body, _) = pages(json!({"names": ["agent/memories/terse-prs"], "text": "atlas"})).await;
    assert_eq!(body["total"], 0);
}

#[tokio::test]
async fn a_name_that_misses_is_never_answered_with_a_memory_page_as_a_suggestion() {
    let asked = json!({"names": ["agent/memories/terse-pr", "terse quokk"]});
    let logseq = logseq().await;
    let off = pages_with(&logseq, &snapshots(), None, asked.clone()).await;
    assert!(off["names"][0]["suggestions"].as_array().unwrap().contains(&json!("agent/memories/terse-prs")), "{off}");
    let (on, _) = pages(asked).await;
    let suggested: Vec<Value> = on["names"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|answer| answer["suggestions"].as_array().cloned().unwrap_or_default())
        .collect();
    for hidden in ["agent/memories/terse-prs", "agent/memories/projects/quokka", "terse quokka"] {
        assert!(!suggested.contains(&json!(hidden)), "{suggested:?}");
    }
}

#[tokio::test]
async fn an_alias_that_a_listed_page_declares_too_stays_a_suggestion() {
    // `shared nickname` is an alias of a memory page and of Alice, `private nickname` of the memory page alone
    const SHARED: &[Page] = &[
        Page { alias: &[16], ..page(2, "Alice") },
        Page { alias: &[16, 17], ..memory(10, "agent/memories/terse-prs") },
        Page { alias: &[2, 10], written: false, ..page(16, "shared nickname") },
        Page { alias: &[10], written: false, ..page(17, "private nickname") },
    ];
    let logseq = mock_logseq_answering(|_| all_pages(SHARED)).await;
    let asked = json!({"names": ["shared nicknam", "private nicknam"]});
    let body = pages_with(&logseq, &snapshots(), Some(&namespace()), asked).await;
    let suggested = |at: usize| body["names"][at]["suggestions"].as_array().cloned().unwrap_or_default();
    assert!(suggested(0).contains(&json!("shared nickname")), "{body}");
    for at in 0..2 {
        assert!(!suggested(at).contains(&json!("private nickname")), "{body}");
        assert!(!suggested(at).contains(&json!("agent/memories/terse-prs")), "{body}");
    }
}

#[tokio::test]
async fn a_missed_page_or_link_name_of_find_blocks_can_still_suggest_a_memory_page() {
    // Those suggestions are the shared page resolver's, which this exclusion does not reach (out of scope of #916)
    for (args, suggested) in [
        (json!({"page": "agent/memories/terse-pr"}), "agent/memories/terse-prs"),
        (json!({"links_to": ["terse quokk"]}), "terse quokka"),
    ] {
        let logseq = mock_logseq_answering(|request| if query_of(request).contains("ends-with?") { json!([]) } else { answer(request) }).await;
        let error = blocks_with(&logseq, &snapshots(), Some(&namespace()), args.clone()).await.unwrap_err();
        let ToolError::PageNotFound(missing) = &error else { panic!("{args}: {error}") };
        assert!(missing.suggestions.iter().any(|name| name == suggested), "{args}: {error}");
    }
}

#[tokio::test]
async fn a_configured_namespace_is_the_one_left_out() {
    let logseq = logseq().await;
    let notes = Namespace::parse("notes").unwrap();
    let body = pages_with(&logseq, &snapshots(), Some(&notes), json!({"text": "quokka"})).await;
    assert_eq!(names(&body), ["agent/memories-old/quokka", "agent/memories/projects/quokka", "agent/memories/terse-prs"]);
}

#[tokio::test]
async fn the_total_the_limit_and_the_cursor_count_only_what_is_listed() {
    let logseq = logseq().await;
    let kept = snapshots();
    let mut args = json!({"limit": 2});
    let mut listed = Vec::new();
    let mut rounds = 0;
    loop {
        let body = pages_with(&logseq, &kept, Some(&namespace()), args).await;
        assert_eq!(body["total"], 6);
        listed.extend(names(&body).iter().map(|name| (*name).to_owned()));
        rounds += 1;
        match body.get("nextCursor") {
            Some(cursor) => args = json!({"cursor": cursor}),
            None => break,
        }
    }
    assert_eq!((rounds, listed), (3, VISIBLE.map(str::to_owned).to_vec()));
    // no page is left, so the third page of two says so by having no cursor, and the snapshot served it
    assert_eq!(methods(&logseq), [ALL_PAGES]);
}

#[tokio::test]
async fn a_cursor_whose_snapshot_is_gone_leaves_the_memory_pages_out_again() {
    let logseq = logseq().await;
    let first = pages_with(&logseq, &snapshots(), Some(&namespace()), json!({"limit": 4})).await;
    let rest = pages_with(&logseq, &Snapshots::new(2), Some(&namespace()), json!({"cursor": first["nextCursor"]})).await;
    let listed: Vec<&str> = names(&first).into_iter().chain(names(&rest)).collect();
    assert_eq!(listed, VISIBLE);
    assert_eq!(rest["total"], 6);
    assert_eq!(methods(&logseq), [ALL_PAGES, ALL_PAGES]);
}

// ---- find_blocks ----

#[tokio::test]
async fn with_the_feature_off_every_block_is_found_by_the_one_call() {
    let logseq = logseq().await;
    let (results, meta) = blocks_with(&logseq, &snapshots(), None, json!({"text": "quokka"})).await.unwrap();
    assert_eq!(ids(&results), EVERY_HIT);
    assert_eq!(meta["totals"], json!({"matches": 8}));
    assert_eq!(methods(&logseq), [QUERY]);
}

#[tokio::test]
async fn blocks_on_memory_pages_are_left_out_of_the_hits_and_the_count_at_one_more_call() {
    let (results, meta, logseq) = blocks(json!({"text": "quokka"})).await;
    assert_eq!(ids(&results), VISIBLE_HITS);
    assert_eq!(meta, json!({"hasMore": false, "warnings": [], "totals": {"matches": 4}}));
    assert_eq!(methods(&logseq), [QUERY, QUERY]);
    // the namespace is bound as an input, and it is not part of the query text
    let asked = &memory_queries(&logseq)[0]["args"];
    assert_eq!(asked[1], "\"agent/memories/\"");
    assert!(!asked[0].as_str().unwrap().contains("agent"), "{asked}");
}

#[tokio::test]
async fn every_filter_that_is_not_a_page_leaves_memory_blocks_out() {
    for args in [
        json!({"property": "status", "value": "doing"}),
        json!({"property": "status", "any_of": ["doing"]}),
        json!({"preset": "yesterday"}),
        json!({"links_to": ["Alice"]}),
        // the memory page is the link's target: the call names it as that, and its blocks that link there stay out
        json!({"links_to": ["agent/memories/terse-prs"]}),
        // `query` with no semantic search is the literal search
        json!({"query": "quokka"}),
    ] {
        let (results, meta, logseq) = blocks(args.clone()).await;
        assert_eq!(ids(&results), VISIBLE_HITS, "{args}");
        assert_eq!(meta["totals"], json!({"matches": 4}), "{args}");
        assert_eq!(memory_queries(&logseq).len(), 1, "{args}");
    }
}

#[tokio::test]
async fn the_blocks_of_the_page_the_call_names_are_read_and_nothing_asks_which_pages_are_memories() {
    for args in [
        json!({"page": "agent/memories/terse-prs"}),
        json!({"page": "agent/memories/terse-prs", "text": "quokka", "links_to": ["Alice"]}),
    ] {
        let (results, meta, logseq) = blocks(args.clone()).await;
        assert_eq!(ids(&results), [108, 102], "{args}");
        assert_eq!(meta["totals"], json!({"matches": 2}), "{args}");
        assert!(memory_queries(&logseq).is_empty(), "{args}");
    }
}

#[tokio::test]
async fn a_search_that_matches_no_block_asks_nothing_more() {
    let logseq = mock_logseq_answering(|_| json!([])).await;
    let (results, _) = blocks_with(&logseq, &snapshots(), Some(&namespace()), json!({"text": "quokka"})).await.unwrap();
    assert!(results.is_empty());
    assert_eq!(methods(&logseq), [QUERY]);
}

#[tokio::test]
async fn a_search_logseq_does_not_answer_is_said_to_be_unanswered_as_before() {
    let logseq = mock_logseq_answering(|_| Value::Null).await;
    let (results, meta) = blocks_with(&logseq, &snapshots(), Some(&namespace()), json!({"text": "quokka"})).await.unwrap();
    assert!(results.is_empty());
    assert_eq!(meta["warnings"][0]["code"], "search_unavailable");
    assert_eq!(methods(&logseq), [QUERY]);
}

#[tokio::test]
async fn a_memory_query_that_fails_is_an_error_and_never_an_unfiltered_result() {
    let search = |request: &Value| is_search(request).then(|| answer(request));
    for (reply, says) in [(Reply::Status(500), "500"), (Reply::Answer(Value::Null), "which pages are memories"), (Reply::Answer(json!({})), "answer")] {
        let reply = std::sync::Mutex::new(Some(reply));
        let logseq = mock_logseq_replying(move |request| match search(request) {
            Some(hits) => Reply::Answer(hits),
            None => reply.lock().unwrap().take().expect("one memory query"),
        })
        .await;
        let error = blocks_with(&logseq, &snapshots(), Some(&namespace()), json!({"text": "quokka"})).await.unwrap_err();
        assert!(error.to_string().contains(says), "{says}: {error}");
    }
}

#[tokio::test]
async fn the_cap_and_the_cursor_count_only_the_blocks_that_are_listed() {
    let logseq = logseq().await;
    let kept = snapshots();
    let (first, meta) = blocks_with(&logseq, &kept, Some(&namespace()), json!({"text": "quokka", "limit": 3})).await.unwrap();
    assert_eq!(ids(&first), VISIBLE_HITS[..3]);
    assert_eq!((&meta["totals"]["matches"], &meta["hasMore"]), (&json!(4), &json!(true)));
    assert_eq!(meta["warnings"][0]["message"], "Showing 1-3 of 4 matching blocks.");

    let (rest, meta) = blocks_with(&logseq, &kept, Some(&namespace()), json!({"cursor": meta["nextCursor"]})).await.unwrap();
    assert_eq!(ids(&rest), VISIBLE_HITS[3..]);
    assert_eq!((&meta["totals"]["matches"], &meta["hasMore"]), (&json!(4), &json!(false)));
    assert_eq!(methods(&logseq), [QUERY, QUERY], "the second page is read from the snapshot");
}

#[tokio::test]
async fn a_cursor_whose_snapshot_is_gone_leaves_the_memory_blocks_out_again_and_loses_nothing() {
    let logseq = logseq().await;
    let mut args = json!({"text": "quokka", "limit": 1});
    let mut listed = Vec::new();
    for server in 1..10 {
        // a fresh snapshot store each time, as after a restart: every page is rebuilt
        let (results, meta) = blocks_with(&logseq, &Snapshots::new(server), Some(&namespace()), args).await.unwrap();
        listed.extend(ids(&results));
        assert_eq!(meta["totals"]["matches"], 4);
        match meta.get("nextCursor") {
            Some(cursor) => args = json!({"cursor": cursor}),
            None => break,
        }
    }
    assert_eq!(listed, VISIBLE_HITS);
    assert_eq!(memory_queries(&logseq).len(), 4);
}

#[tokio::test]
async fn include_context_reads_the_pages_of_the_listed_blocks_only() {
    let (results, _, logseq) = blocks(json!({"text": "quokka", "include_context": true})).await;
    assert_eq!(ids(&results), VISIBLE_HITS);
    assert_eq!(methods(&logseq), [QUERY, QUERY, QUERY]);
    let lookup = query_of(&logseq.seen.lock().unwrap()[2]).to_owned();
    assert!(lookup.contains("(ground [15 12 2 1])"), "{lookup}");
}

// ---- the server ----

/// What the server answers a `tools/call`, with the memory tools on or off.
async fn served(memory: bool, tool: &str, args: Value) -> (Value, Vec<String>) {
    let logseq = logseq().await;
    let server = LogseqServer::new(client(&logseq), false);
    let server = if memory { server.with_memory(MemoryConfig { namespace: namespace() }) } else { server };
    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    let running = tokio::spawn(async move {
        let service = server.serve(tokio::io::split(server_io)).await.unwrap();
        let _ = service.waiting().await;
    });
    let (read, mut write) = tokio::io::split(client_io);
    let mut lines = BufReader::new(read).lines();
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    write.write_all(format!("{initialize}\n").as_bytes()).await.unwrap();
    lines.next_line().await.unwrap().unwrap();
    let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": args}});
    write.write_all(format!("{initialized}\n{call}\n").as_bytes()).await.unwrap();
    let response: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    running.abort();
    (serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap(), methods(&logseq))
}

#[tokio::test]
async fn the_server_leaves_memory_out_only_when_its_config_turns_the_feature_on() {
    let (off, _) = served(false, "logseq_find_pages", json!({})).await;
    let (on, _) = served(true, "logseq_find_pages", json!({})).await;
    assert_eq!((&off["total"], &on["total"]), (&json!(8), &json!(6)));

    let (off, off_calls) = served(false, "logseq_find_blocks", json!({"text": "quokka"})).await;
    let (on, on_calls) = served(true, "logseq_find_blocks", json!({"text": "quokka"})).await;
    assert_eq!((off.as_array().unwrap().len(), on.as_array().unwrap().len()), (8, 4));
    assert_eq!((off_calls.len(), on_calls.len()), (1, 2));
}
