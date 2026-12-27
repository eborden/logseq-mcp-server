//! With the memory tools on, "did you mean" suggestions, `logseq_check_links`, the namespace leaf of a short page name
//! and `resolve_refs` reach no memory page the call does not name (ADR-0048, #930). Against a mock LogSeq, through the
//! server, with the calls each makes with the feature on and off. Every page and block here is made up (BR-0001).

mod common;

use common::{MockLogseq, Reply, client, methods, mock_logseq_answering, mock_logseq_replying, uuid};
use logseq_mcp_server::memory::{MemoryConfig, Namespace};
use logseq_mcp_server::server::LogseqServer;
use rmcp::ServiceExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const QUERY: &str = "logseq.DB.datascriptQuery";
const ALL_PAGES: &str = "logseq.Editor.getAllPages";
const GET_PAGE: &str = "logseq.Editor.getPage";
const GET_BLOCK: &str = "logseq.Editor.getBlock";
const TREE: &str = "logseq.Editor.getPageBlocksTree";

// ---- a made-up graph ----

struct Page {
    id: i64,
    name: &'static str,
    marked: bool,
    alias: &'static [i64],
    written: bool,
}

const fn page(id: i64, name: &'static str) -> Page {
    Page { id, name, marked: false, alias: &[], written: true }
}

const fn memory(id: i64, name: &'static str) -> Page {
    Page { id, name, marked: true, alias: &[], written: true }
}

const fn stub(id: i64, name: &'static str, alias: &'static [i64]) -> Page {
    Page { id, name, marked: false, alias, written: false }
}

/// `terse-prs` (10) is a memory with three aliases: `pr style` (20) and `notes/tone` (22), a namespaced one, are its
/// alone, `house rules` (21) Alice's too. As LogSeq does, the stubs of a page's aliases link to each other. `atlas` is
/// the leaf of a memory (13) and of a user's page (3), `quokka` of a memory alone (11), `scratch` of an unmarked page
/// under the namespace (12), `lake` of a page with no file and no alias link (23).
const PAGES: &[Page] = &[
    Page { alias: &[21], ..page(1, "Alice") },
    page(3, "projects/atlas"),
    Page { alias: &[20, 21, 22], ..memory(10, "agent/memories/terse-prs") },
    memory(11, "agent/memories/projects/quokka"),
    page(12, "agent/memories/scratch"),
    memory(13, "agent/memories/atlas"),
    stub(20, "pr style", &[10, 21, 22]),
    stub(21, "house rules", &[10, 1, 20, 22]),
    stub(22, "notes/tone", &[10, 20, 21]),
    stub(23, "drafts/lake", &[]),
];

const MEMORY_NAMES: [&str; 3] = ["agent/memories/terse-prs", "agent/memories/projects/quokka", "agent/memories/atlas"];

/// A block, its page and its text.
struct Block {
    id: i64,
    page: i64,
    content: String,
}

/// 101 is Alice's, with a ref into the memory block 102 and one to Alice's own 103; 104 embeds the memory page; 105 is
/// a memory block with a ref into another memory's block 106; 107 refs its own memory's 102; 108 embeds the memory block
/// 102, on a user's page that no other test reads the statuses of.
fn blocks() -> Vec<Block> {
    let block = |id, page, content: String| Block { id, page, content };
    vec![
        block(101, 1, format!("see (({})) and (({}))", uuid(102), uuid(103))),
        block(102, 10, "keep summaries short".to_owned()),
        block(103, 1, "Alice writes notes".to_owned()),
        block(104, 1, "{{embed [[agent/memories/terse-prs]]}}".to_owned()),
        block(105, 11, format!("tally as (({})) says", uuid(106))),
        block(106, 13, "atlas is surveyed monthly".to_owned()),
        block(107, 10, format!("why: (({}))", uuid(102))),
        block(108, 3, format!("{{{{embed (({}))}}}}", uuid(102))),
    ]
}

fn find_page(name: &str) -> Option<&'static Page> {
    PAGES.iter().find(|page| page.name.to_lowercase() == name)
}

fn page_of(id: i64) -> &'static Page {
    PAGES.iter().find(|page| page.id == id).unwrap()
}

/// The page as a Datalog pull or (`editor`) the Editor API sends it, properties spelled as each does.
fn page_json(page: &Page, editor: bool) -> Value {
    let (original, marker) = if editor { ("originalName", "agentMemory") } else { ("original-name", "agent-memory") };
    let mut value = json!({"id": page.id, "uuid": uuid(page.id), "name": page.name.to_lowercase()});
    value[original] = json!(page.name);
    if page.written {
        value["file"] = json!({"id": page.id + 5000});
    }
    if !page.alias.is_empty() {
        value["alias"] = Value::Array(page.alias.iter().map(|id| json!({"id": id})).collect());
    }
    if page.name.contains('/') {
        value["namespace"] = json!({"id": 900});
    }
    if page.marked {
        value["properties"] = json!({marker: true});
    }
    value
}

/// A block or page as the ref lookup pulls it, with properties only when the query asks for them.
fn target_row(block: &Block, marked: bool) -> Value {
    let page = page_of(block.page);
    let mut on = json!({"id": page.id, "name": page.name.to_lowercase(), "original-name": page.name});
    if marked && page.marked {
        on["properties"] = json!({"agent-memory": true});
    }
    json!([{"id": block.id, "uuid": uuid(block.id), "content": block.content,
            "left": {"id": block.page}, "parent": {"id": block.page}, "page": on}])
}

fn editor_block(block: &Block) -> Value {
    json!({"id": block.id, "uuid": uuid(block.id), "content": block.content, "page": {"id": block.page}})
}

fn argument(request: &Value, at: usize) -> Value {
    serde_json::from_str(request["args"][at].as_str().unwrap()).unwrap()
}

/// The rows of the name and alias routes for one name: `[page, via]`.
fn route_rows(name: &str) -> Vec<(&'static Page, &'static str)> {
    let exact = find_page(name);
    let named = exact.into_iter().map(|page| (page, "name"));
    let aliased = PAGES.iter().filter(move |page| exact.is_some_and(|exact| page.alias.contains(&exact.id))).map(|page| (page, "alias"));
    named.chain(aliased).collect()
}

fn answer(request: &Value) -> Value {
    let method = request["method"].as_str().unwrap();
    let first = request["args"][0].as_str().unwrap_or_default();
    match method {
        ALL_PAGES => return Value::Array(PAGES.iter().map(|page| page_json(page, true)).collect()),
        GET_PAGE => return find_page(&first.to_lowercase()).map_or(Value::Null, |page| page_json(page, true)),
        GET_BLOCK => {
            return blocks().iter().find(|block| uuid(block.id) == first).map_or(Value::Null, editor_block);
        }
        TREE => {
            let page = find_page(&first.to_lowercase()).map(|page| page.id);
            return Value::Array(blocks().iter().filter(|block| Some(block.page) == page).map(editor_block).collect());
        }
        _ => {}
    }
    let query = first;
    if query.contains("clojure.string/starts-with?") {
        let prefix = argument(request, 1);
        let under = PAGES.iter().filter(|page| page.name.to_lowercase().starts_with(prefix.as_str().unwrap()));
        return Value::Array(
            under
                .map(|page| {
                    let alias: Vec<Value> = page
                        .alias
                        .iter()
                        .map(|&id| {
                            let linked = page_of(id);
                            let back: Vec<Value> = linked
                                .alias
                                .iter()
                                .map(|&id| if page_of(id).written { json!({"id": id, "file": {"id": 1}}) } else { json!({"id": id}) })
                                .collect();
                            let mut value = json!({"id": id, "alias": back});
                            if linked.written {
                                value["file"] = json!({"id": 1});
                            }
                            value
                        })
                        .collect();
                    let mut row = json!({"id": page.id, "alias": alias});
                    if page.marked {
                        row["properties"] = json!({"agent-memory": true});
                    }
                    json!([row])
                })
                .collect(),
        );
    }
    if query.contains("clojure.string/ends-with?") {
        let suffix = argument(request, 1);
        let leaves = PAGES.iter().filter(|page| page.name.to_lowercase().ends_with(suffix.as_str().unwrap()));
        return Value::Array(leaves.map(|page| json!([page_json(page, false)])).collect());
    }
    if query.contains(":in $ ?n :where (or-join [?n ?page ?via]") {
        let name = argument(request, 1);
        return Value::Array(route_rows(name.as_str().unwrap()).into_iter().map(|(page, via)| json!([page_json(page, false), via])).collect());
    }
    if query.contains(":in $ [?n ...] :where (or-join [?n ?page ?via]") {
        let marked = query.contains(":block/properties");
        let mut rows = Vec::new();
        for name in argument(request, 1).as_array().unwrap() {
            for (page, via) in route_rows(name.as_str().unwrap()) {
                let mut value = page_json(page, false);
                if !marked {
                    value.as_object_mut().unwrap().remove("properties");
                }
                rows.push(json!([value, via, name]));
            }
        }
        return Value::Array(rows);
    }
    if query.contains(":block/uuid") {
        let marked = query.contains(":block/properties");
        let wanted = blocks();
        let mut rows: Vec<Value> = wanted.iter().filter(|block| query.contains(&uuid(block.id))).map(|block| target_row(block, marked)).collect();
        // `{{embed [[page]]}}`: the page entity and its top-level blocks
        if query.contains("[?e :block/name ?n]") {
            for name in argument(request, 1).as_array().unwrap() {
                let Some(page) = find_page(name.as_str().unwrap()) else { continue };
                let mut entity = page_json(page, false);
                if !marked {
                    entity.as_object_mut().unwrap().remove("properties");
                }
                rows.push(json!([entity, name]));
                rows.extend(wanted.iter().filter(|block| block.page == page.id).map(|block| target_row(block, marked)));
            }
        }
        // a row is one cell
        return Value::Array(rows.into_iter().map(|row| json!([row[0]])).collect());
    }
    // a period: one journal day, with one block that refs the memory block 102 and Alice's 103
    if query.contains(":in $ ?start ?end") {
        return match query.starts_with("[:find (pull ?page") {
            true => json!([[{"id": 40, "uuid": uuid(40), "name": "jan 1st, 2025", "original-name": "Jan 1st, 2025", "journal-day": 20250101}]]),
            false => json!([[{"id": 109, "uuid": uuid(109), "content": format!("today (({})) and (({}))", uuid(102), uuid(103)),
                              "page": {"id": 40}, "parent": {"id": 40}, "left": {"id": 40}}]]),
        };
    }
    // the blocks of a page, as `explore_context` reads them
    if query.contains(":in $ ?page-name :where [?page :block/name ?page-name] [?block :block/page ?page]") {
        let page = find_page(argument(request, 1).as_str().unwrap()).map(|page| page.id);
        return Value::Array(blocks().iter().filter(|block| Some(block.page) == page).map(|block| json!([editor_block(block)])).collect());
    }
    // what else the tools read once a page is resolved (its links, its references): this graph has none
    if query.starts_with("[:find") || method == "logseq.Editor.getPageLinkedReferences" {
        return json!([]);
    }
    panic!("unexpected request: {request}")
}

async fn logseq() -> MockLogseq {
    mock_logseq_answering(answer).await
}

// ---- through the server ----

/// What a call answered: whether it is an error, the text of each content block, and the methods it called.
struct Served {
    error: bool,
    texts: Vec<String>,
    calls: Vec<String>,
    queries: Vec<String>,
}

impl Served {
    fn json(&self) -> Value {
        assert!(!self.error, "{:?}", self.texts);
        serde_json::from_str(&self.texts[0]).unwrap()
    }

    /// The message of an error.
    fn message(&self) -> String {
        assert!(self.error, "{:?}", self.texts);
        let body: Value = serde_json::from_str(&self.texts[0]).unwrap();
        body["error"].as_str().unwrap().to_owned()
    }

    /// The error says there is no page of that name.
    fn missed(&self, name: &str) -> bool {
        self.error && self.message().starts_with(&format!("No page \"{name}\""))
    }
}

/// One JSON-RPC request to a server with the memory tools on or off.
async fn request(logseq: &MockLogseq, memory: bool, method: &str, params: Value) -> Value {
    let server = LogseqServer::new(client(logseq), false);
    let server = if memory { server.with_memory(MemoryConfig { namespace: Namespace::default() }) } else { server };
    let (server_io, client_io) = tokio::io::duplex(1 << 18);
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
    let call = json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params});
    write.write_all(format!("{initialized}\n{call}\n").as_bytes()).await.unwrap();
    let response: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    running.abort();
    response
}

async fn served_by(logseq: &MockLogseq, memory: bool, tool: &str, args: Value) -> Served {
    let response = request(logseq, memory, "tools/call", json!({"name": tool, "arguments": args})).await;
    let result = &response["result"];
    Served {
        error: result["isError"] == true,
        texts: result["content"].as_array().unwrap().iter().map(|content| content["text"].as_str().unwrap().to_owned()).collect(),
        calls: methods(logseq),
        queries: logseq
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request["method"] == QUERY)
            .map(|request| request["args"][0].as_str().unwrap().to_owned())
            .collect(),
    }
}

async fn served(memory: bool, tool: &str, args: Value) -> Served {
    served_by(&logseq().await, memory, tool, args).await
}

fn memory_queries(served: &Served) -> usize {
    served.queries.iter().filter(|query| query.contains("starts-with?")).count()
}

/// The names a "No page" error suggests.
fn suggestions(served: &Served) -> Vec<String> {
    let text = served.message();
    assert!(text.starts_with("No page "), "{text}");
    text.split_once("Closest: ").map_or_else(Vec::new, |(_, rest)| {
        rest.split(". Try ").next().unwrap().split(", ").map(str::to_owned).collect()
    })
}

// ---- suggestions ----

/// Every tool that takes a page name, with `name` as the page.
fn page_calls(name: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("logseq_get_page", json!({"page": name})),
        ("logseq_get_page", json!({"page": name, "detail": "full"})),
        ("logseq_get_page", json!({"page": name, "detail": "outline"})),
        ("logseq_explore_context", json!({"page": name})),
        ("logseq_explore_timeline", json!({"page": name})),
        ("logseq_explore_network", json!({"page": name})),
        ("logseq_explore_network", json!({"page": "Alice", "to": name})),
        ("logseq_find_blocks", json!({"page": name})),
        ("logseq_find_blocks", json!({"links_to": [name]})),
    ]
}

#[tokio::test]
async fn no_missed_name_is_answered_with_a_memory_page_or_a_name_only_it_goes_by() {
    for (typo, hidden) in [("agent/memories/terse-pr", "agent/memories/terse-prs"), ("pr styl", "pr style")] {
        for (tool, args) in page_calls(typo) {
            let off = served(false, tool, args.clone()).await;
            assert!(suggestions(&off).contains(&hidden.to_owned()), "{tool} {args}: {:?}", off.texts);
            let on = served(true, tool, args.clone()).await;
            let suggested = suggestions(&on);
            for name in MEMORY_NAMES.iter().chain(["pr style", "notes/tone"].iter()) {
                assert!(!suggested.contains(&(*name).to_owned()), "{tool} {args}: {suggested:?}");
            }
            // the same calls: the page list says which pages are memories
            assert_eq!(on.calls, off.calls, "{tool} {args}");
        }
    }
}

#[tokio::test]
async fn an_alias_another_page_declares_too_and_an_unmarked_page_stay_suggestions() {
    for (typo, kept) in [("house rule", "house rules"), ("agent/memories/scratc", "agent/memories/scratch")] {
        let on = served(true, "logseq_get_page", json!({"page": typo})).await;
        assert!(suggestions(&on).contains(&kept.to_owned()), "{typo}: {:?}", on.texts);
    }
}

#[tokio::test]
async fn a_page_list_this_server_cannot_read_is_an_error_and_never_an_unfiltered_suggestion() {
    for broken in [json!({}), json!([{"name": "agent/memories/terse-prs"}])] {
        let answered = broken.clone();
        let logseq = mock_logseq_answering(move |request| if request["method"] == ALL_PAGES { answered.clone() } else { answer(request) }).await;
        let on = served_by(&logseq, true, "logseq_get_page", json!({"page": "terse-pr"})).await;
        assert!(on.error && on.texts[0].contains("in a shape this server can't read"), "{broken}: {:?}", on.texts);
    }
}

#[tokio::test]
async fn a_failed_page_list_is_an_error() {
    let logseq = mock_logseq_replying(|request| {
        if request["method"] == ALL_PAGES { Reply::Status(500) } else { Reply::Answer(answer(request)) }
    })
    .await;
    let on = served_by(&logseq, true, "logseq_get_page", json!({"page": "terse-pr"})).await;
    assert!(on.error && on.texts[0].contains("500"), "{:?}", on.texts);
}

// ---- the namespace leaf ----

#[tokio::test]
async fn a_short_name_finds_no_memory_page_in_any_tool() {
    for (tool, args) in page_calls("quokka") {
        let off = served(false, tool, args.clone()).await;
        assert!(!off.error, "{tool} {args}: {:?}", off.texts);
        assert!(off.texts.join("\n").contains("agent/memories/projects/quokka"), "{tool} {args}: {:?}", off.texts);
        let on = served(true, tool, args.clone()).await;
        assert!(on.missed("quokka"), "{tool} {args}: {:?}", on.texts);
        assert_eq!(memory_queries(&on), 0, "{tool} {args}");
    }
}

#[tokio::test]
async fn a_leaf_shared_with_a_users_page_finds_that_page_alone_at_no_extra_call() {
    let off = served(false, "logseq_get_page", json!({"page": "atlas"})).await;
    assert_eq!(off.json()["ambiguous"], true);
    assert_eq!(off.json()["totalCandidates"], 2);
    let on = served(true, "logseq_get_page", json!({"page": "atlas"})).await;
    assert_eq!(on.json()["originalName"], "projects/atlas");
    assert_eq!(on.json()["resolvedFrom"], json!({"name": "atlas", "matchedBy": "namespace-leaf", "resolvedTo": "projects/atlas"}));
    assert_eq!(on.calls, [GET_PAGE, QUERY, QUERY, GET_PAGE]);
}

#[tokio::test]
async fn a_leaf_match_with_no_file_and_no_alias_link_asks_nothing_about_memories() {
    // a page nobody wrote and no page declares, as a namespace's own page is: it can be no memory's name
    let off = served(false, "logseq_get_page", json!({"page": "lake"})).await;
    let on = served(true, "logseq_get_page", json!({"page": "lake"})).await;
    assert_eq!(on.json()["originalName"], "drafts/lake");
    assert_eq!(on.json()["resolvedFrom"]["matchedBy"], "namespace-leaf");
    assert_eq!(memory_queries(&on), 0);
    assert_eq!(on.calls, off.calls);
}

#[tokio::test]
async fn an_unmarked_page_under_the_namespace_is_still_found_by_its_leaf() {
    let on = served(true, "logseq_get_page", json!({"page": "scratch"})).await;
    assert_eq!(on.json()["originalName"], "agent/memories/scratch");
}

#[tokio::test]
async fn a_memory_page_named_in_full_or_by_an_alias_is_read() {
    for name in ["agent/memories/terse-prs", "Agent/Memories/Terse-PRs", "pr style"] {
        let on = served(true, "logseq_get_page", json!({"page": name, "detail": "full"})).await;
        assert_eq!(on.json()["name"], "agent/memories/terse-prs", "{name}");
        assert_eq!(on.json()["children"][0]["content"], "keep summaries short", "{name}");
        assert_eq!(memory_queries(&on), 0, "{name}");
    }
}

#[tokio::test]
async fn a_stub_found_by_its_leaf_asks_which_pages_are_memories_and_gives_way() {
    // `notes/tone` is an alias of a memory page alone: its leaf would read the memory through the alias group
    let off = served(false, "logseq_get_page", json!({"page": "tone"})).await;
    assert_eq!(off.json()["originalName"], "notes/tone");
    let on = served(true, "logseq_get_page", json!({"page": "tone"})).await;
    assert!(on.missed("tone"), "{:?}", on.texts);
    assert_eq!(memory_queries(&on), 1);
    assert_eq!(on.calls, [GET_PAGE, QUERY, QUERY, QUERY, ALL_PAGES]);
}

#[tokio::test]
async fn a_memory_query_that_fails_or_is_not_answered_is_an_error() {
    for (reply, says) in [(Reply::Status(500), "500"), (Reply::Answer(Value::Null), "which pages are memories")] {
        let reply = std::sync::Mutex::new(Some(reply));
        let logseq = mock_logseq_replying(move |request| {
            if request["args"][0].as_str().unwrap_or_default().contains("starts-with?") {
                reply.lock().unwrap().take().expect("one memory query")
            } else {
                Reply::Answer(answer(request))
            }
        })
        .await;
        let on = served_by(&logseq, true, "logseq_get_page", json!({"page": "tone"})).await;
        assert!(on.error && on.texts[0].contains(says), "{says}: {:?}", on.texts);
    }
}

#[tokio::test]
async fn the_page_resource_resolves_a_name_as_get_page_does() {
    let read = |memory, uri: &'static str| async move {
        let logseq = logseq().await;
        request(&logseq, memory, "resources/read", json!({"uri": uri})).await
    };
    let off = read(false, "logseq://page/quokka").await;
    assert!(off["result"]["contents"][0]["text"].as_str().unwrap().contains("tally as"), "{off}");
    let on = read(true, "logseq://page/quokka").await;
    assert!(on["error"]["message"].as_str().unwrap().starts_with("No page \"quokka\""), "{on}");
    let named = read(true, "logseq://page/agent%2Fmemories%2Fprojects%2Fquokka").await;
    assert!(named["result"]["contents"][0]["text"].as_str().unwrap().contains("tally as"), "{named}");
}

// ---- check_links ----

async fn links(memory: bool, after: &str) -> Served {
    let before = after.replace("[[", "").replace("]]", "");
    served(memory, "logseq_check_links", json!({"before": before, "after": after})).await
}

#[tokio::test]
async fn a_link_reaches_a_memory_page_by_its_full_name_alone() {
    let after = "[[agent/memories/terse-prs]] and [[pr style]] and [[notes/tone]] and [[Alice]]";
    let off = links(false, after).await;
    assert_eq!(off.json()["ok"], true, "{:?}", off.texts);
    assert_eq!(off.json()["refs"]["resolved"][3], json!({"term": "pr style", "page": "agent/memories/terse-prs", "matchedBy": "alias"}));

    let on = links(true, after).await;
    let refs = &on.json()["refs"];
    assert_eq!(refs["unresolved"], json!(["notes/tone", "pr style"]));
    assert_eq!(
        refs["resolved"],
        json!([
            {"term": "Alice", "page": "Alice", "matchedBy": "name"},
            {"term": "agent/memories/terse-prs", "page": "agent/memories/terse-prs", "matchedBy": "name"}
        ])
    );
    assert_eq!(on.json()["ok"], false);
    // the same one query, which pulls the properties too
    assert_eq!((on.calls.len(), off.calls.len()), (1, 1));
    assert!(on.queries[0].contains(":block/properties") && !off.queries[0].contains(":block/properties"));
}

#[tokio::test]
async fn an_alias_a_users_page_declares_too_is_that_page_and_offers_no_memory() {
    let off = links(false, "[[house rules]]").await;
    assert_eq!(off.json()["refs"]["ambiguous"][0]["candidates"], json!(["agent/memories/terse-prs", "Alice"]));
    let on = links(true, "[[house rules]]").await;
    assert_eq!(on.json()["refs"]["resolved"], json!([{"term": "house rules", "page": "Alice", "matchedBy": "alias"}]));
    assert_eq!(on.json()["refs"]["ambiguous"], json!([]));
    assert_eq!(on.json()["ok"], true);
}

#[tokio::test]
async fn a_link_to_a_memory_leaf_is_unresolved_with_the_feature_on_and_off() {
    for memory in [false, true] {
        assert_eq!(links(memory, "[[quokka]]").await.json()["refs"]["unresolved"], json!(["quokka"]), "{memory}");
    }
}

// ---- resolve_refs ----

fn ref_to(id: i64, page: Value, content: Value, status: &str) -> Value {
    json!({"uuid": uuid(id), "content": content, "page": page, "status": status})
}

#[tokio::test]
async fn a_ref_into_a_memory_block_stays_as_written_and_shows_nothing_of_it() {
    let off = served(false, "logseq_get_block", json!({"uuid": uuid(101), "resolve_refs": true})).await;
    assert_eq!(off.json()["resolvedContent"], "see keep summaries short and Alice writes notes");
    assert!(!off.queries[0].contains(":block/properties"));

    let on = served(true, "logseq_get_block", json!({"uuid": uuid(101), "resolve_refs": true})).await;
    let block = on.json();
    assert_eq!(block["content"], off.json()["content"]);
    assert_eq!(block["resolvedContent"], format!("see (({})) and Alice writes notes", uuid(102)));
    assert_eq!(
        block["resolvedRefs"],
        json!([
            ref_to(102, Value::Null, Value::Null, "memory"),
            ref_to(103, json!("Alice"), json!("Alice writes notes"), "ok")
        ])
    );
    // nothing to fetch and nothing to warn of: the status says it
    assert_eq!((&block["hasMore"], &block["warnings"]), (&json!(false), &json!([])));
    for hidden in ["keep summaries short", "terse-prs"] {
        assert!(!on.texts[0].contains(hidden), "{}", on.texts[0]);
    }
    assert_eq!(on.calls, off.calls);
}

#[tokio::test]
async fn an_embed_of_a_memory_page_shows_nothing_of_it() {
    let on = served(true, "logseq_get_block", json!({"uuid": uuid(104), "resolve_refs": true})).await;
    let block = on.json();
    assert_eq!(block["resolvedContent"], "{{embed [[agent/memories/terse-prs]]}}");
    assert_eq!(block["resolvedRefs"], json!([{"embed": "page", "content": null, "page": "agent/memories/terse-prs", "status": "memory"}]));
    assert!(!on.texts[0].contains("keep summaries short"), "{}", on.texts[0]);
    let off = served(false, "logseq_get_block", json!({"uuid": uuid(104), "resolve_refs": true})).await;
    assert!(off.json()["resolvedContent"].as_str().unwrap().contains("keep summaries short"), "{:?}", off.texts);
}

#[tokio::test]
async fn an_embed_of_a_memory_block_shows_nothing_of_it() {
    let off = served(false, "logseq_get_block", json!({"uuid": uuid(108), "resolve_refs": true})).await;
    assert_eq!(off.json()["resolvedContent"], "keep summaries short");

    let on = served(true, "logseq_get_block", json!({"uuid": uuid(108), "resolve_refs": true})).await;
    let block = on.json();
    assert_eq!(block["resolvedContent"], format!("{{{{embed (({}))}}}}", uuid(102)));
    assert_eq!(block["resolvedRefs"], json!([{"uuid": uuid(102), "embed": "block", "content": null, "page": null, "status": "memory"}]));
    for hidden in ["keep summaries short", "terse-prs"] {
        assert!(!on.texts[0].contains(hidden), "{}", on.texts[0]);
    }
    assert_eq!(on.calls, off.calls);
}

#[tokio::test]
async fn the_refs_of_the_page_the_call_names_are_followed_and_no_other_memorys() {
    // get_block on a memory block names its page
    let own = served(true, "logseq_get_block", json!({"uuid": uuid(107), "resolve_refs": true})).await;
    assert_eq!(own.json()["resolvedContent"], "why: keep summaries short");
    let other = served(true, "logseq_get_block", json!({"uuid": uuid(105), "resolve_refs": true})).await;
    assert_eq!(other.json()["resolvedRefs"], json!([ref_to(106, Value::Null, Value::Null, "memory")]));

    // get_page on a memory page follows its own refs
    for name in ["agent/memories/terse-prs", "pr style"] {
        let page = served(true, "logseq_get_page", json!({"page": name, "detail": "full", "resolve_refs": true})).await;
        assert_eq!(page.json()["children"][1]["resolvedContent"], "why: keep summaries short", "{name}");
    }
    let page = served(true, "logseq_get_page", json!({"page": "agent/memories/projects/quokka", "detail": "full", "resolve_refs": true})).await;
    assert_eq!(page.json()["children"][0]["resolvedRefs"][0]["status"], "memory");

    // a user's page follows none into a memory
    let page = served(true, "logseq_get_page", json!({"page": "Alice", "detail": "full", "resolve_refs": true})).await;
    assert_eq!(page.json()["children"][0]["resolvedRefs"][0]["status"], "memory");
    assert_eq!(page.json()["children"][2]["resolvedRefs"][0]["status"], "memory");
    assert!(!page.texts[0].contains("keep summaries short"), "{}", page.texts[0]);
}

/// The status of each ref of each block of a list that holds one.
fn statuses(blocks: &[Value]) -> Vec<&str> {
    blocks.iter().filter_map(|block| block["resolvedRefs"].as_array()).flatten().map(|entry| entry["status"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn explore_context_follows_the_refs_of_the_page_it_names_on_every_page_of_the_list() {
    // Alice's blocks hold a ref into the memory, a ref to her own block and an embed of the memory page
    let on = served(true, "logseq_explore_context", json!({"page": "Alice", "resolve_refs": true})).await;
    assert_eq!(statuses(on.json()["directBlocks"].as_array().unwrap()), ["memory", "ok", "memory"]);
    assert!(!on.texts[0].contains("keep summaries short"), "{}", on.texts[0]);
    let off = served(false, "logseq_explore_context", json!({"page": "Alice", "resolve_refs": true})).await;
    // with the feature off all are followed, the ref inside the embedded memory page too
    assert_eq!(statuses(off.json()["directBlocks"].as_array().unwrap()), ["ok", "ok", "ok", "ok"]);

    // the memory page named: its own ref is followed, on the first page and on the one a cursor reads
    let logseq = logseq().await;
    let args = json!({"page": "agent/memories/terse-prs", "resolve_refs": true, "max_blocks": 1});
    let server = LogseqServer::new(client(&logseq), false).with_memory(MemoryConfig { namespace: Namespace::default() });
    let (first, second) = both_pages(server, args).await;
    assert_eq!(first["directBlocks"][0]["content"], "keep summaries short");
    assert_eq!(second["directBlocks"][0]["resolvedContent"], "why: keep summaries short");
}

/// Two calls of `explore_context` on one server: the first page, then the page its cursor names.
async fn both_pages(server: LogseqServer, args: Value) -> (Value, Value) {
    let (server_io, client_io) = tokio::io::duplex(1 << 18);
    let running = tokio::spawn(async move {
        let service = server.serve(tokio::io::split(server_io)).await.unwrap();
        let _ = service.waiting().await;
    });
    let (read, mut write) = tokio::io::split(client_io);
    let mut lines = BufReader::new(read).lines();
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    write.write_all(format!("{initialize}\n").as_bytes()).await.unwrap();
    lines.next_line().await.unwrap().unwrap();
    write.write_all(format!("{}\n", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).as_bytes()).await.unwrap();
    let mut pages = Vec::new();
    let mut arguments = args;
    for id in [2, 3] {
        let call = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "logseq_explore_context", "arguments": arguments}});
        write.write_all(format!("{call}\n").as_bytes()).await.unwrap();
        let response: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let body: Value = serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        arguments = json!({"cursor": body["nextCursor"]});
        pages.push(body);
    }
    running.abort();
    let second = pages.pop().unwrap();
    (pages.pop().unwrap(), second)
}

#[tokio::test]
async fn explore_timeline_follows_the_refs_of_the_page_it_names_and_no_other_memorys() {
    let timeline = |page: &'static str| async move {
        let on = served(true, "logseq_explore_timeline", json!({"page": page, "resolve_refs": true, "include_content": true})).await;
        let body = on.json();
        let blocks: Vec<Value> = body["entries"].as_array().unwrap().iter().flat_map(|entry| entry["blocks"].as_array().unwrap().clone()).collect();
        statuses(&blocks).into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(timeline("Alice").await, ["memory", "ok", "memory"]);
    assert_eq!(timeline("agent/memories/terse-prs").await, ["ok"]);
    assert_eq!(timeline("agent/memories/projects/quokka").await, ["memory"]);
}

#[tokio::test]
async fn a_period_with_no_page_names_none_and_follows_no_ref_into_a_memory() {
    let args = json!({"start_date": 20250101, "end_date": 20250101, "resolve_refs": true, "include_content": true});
    let statuses_of = |body: &Value| {
        let blocks: Vec<Value> = body["entries"].as_array().unwrap().iter().flat_map(|entry| entry["blocks"].as_array().unwrap().clone()).collect();
        statuses(&blocks).into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    let off = served(false, "logseq_explore_timeline", args.clone()).await;
    assert_eq!(statuses_of(&off.json()), ["ok", "ok"]);
    let on = served(true, "logseq_explore_timeline", args).await;
    assert_eq!(statuses_of(&on.json()), ["memory", "ok"]);
    assert!(!on.texts[0].contains("keep summaries short"), "{}", on.texts[0]);
    assert_eq!(on.calls, off.calls);
}
