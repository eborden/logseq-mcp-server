//! With the memory tools on, `logseq_explore_context`, `logseq_explore_network` (with and without `to`) and
//! `logseq_explore_timeline` leave memory pages and their blocks out (ADR-0047 point 8, #917), through their `call_with`
//! and the server, against a mock LogSeq that answers from a made-up graph: what is left out and what is still found, the
//! page a call names, the caps, counts and cursors, the calls each makes with the feature on and off, and the errors of
//! the one query that says which pages are memories. Every page and block here is made up (BR-0001).

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{MockLogseq, Reply, client, methods, mock_logseq_answering, mock_logseq_replying, uuid};
use logseq_mcp_server::dates::Clock;
use logseq_mcp_server::errors::ToolError;
use logseq_mcp_server::memory::{MemoryConfig, Namespace};
use logseq_mcp_server::server::LogseqServer;
use logseq_mcp_server::snapshots::Snapshots;
use logseq_mcp_server::tools::{explore_context, explore_network, explore_timeline};
use rmcp::ServiceExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// 2025-03-12T12:00:00Z
const NOW: Clock = Clock::Fixed(1_741_780_800_000);
const QUERY: &str = "logseq.DB.datascriptQuery";
const LINKED: &str = "logseq.Editor.getPageLinkedReferences";
const DAY: i64 = 20250101;
const JOURNAL: &str = "Jan 1st, 2025";

// ---- a made-up graph ----

#[derive(Clone, Copy)]
struct Page {
    id: i64,
    name: &'static str,
    marked: bool,
    day: Option<i64>,
    /// The ids in its `alias`
    alias: &'static [i64],
    written: bool,
}

const fn page(id: i64, name: &'static str) -> Page {
    Page { id, name, marked: false, day: None, alias: &[], written: true }
}

const fn memory(id: i64, name: &'static str) -> Page {
    Page { id, name, marked: true, day: None, alias: &[], written: true }
}

/// A block, its page and the pages it references.
#[derive(Clone, Copy)]
struct Block {
    id: i64,
    page: i64,
    refs: &'static [i64],
}

const fn block(id: i64, page: i64, refs: &'static [i64]) -> Block {
    Block { id, page, refs }
}

#[derive(Clone, Copy)]
struct Graph {
    pages: &'static [Page],
    blocks: &'static [Block],
}

/// The memories are 10 (with the alias stub 16) and 11. 12 is under the namespace with no marker and 15 is marked outside
/// it, so both are ordinary pages. `Quasar` (5) is linked by a memory block alone.
const PAGES: &[Page] = &[
    page(1, "Project Atlas"),
    page(2, "Alice"),
    page(3, "Bob"),
    Page { day: Some(DAY), ..page(4, JOURNAL) },
    page(5, "Quasar"),
    Page { alias: &[16], ..memory(10, "agent/memories/terse-prs") },
    memory(11, "agent/memories/projects/quokka"),
    page(12, "agent/memories/scratch"),
    memory(15, "notes/quokka"),
    Page { alias: &[10], written: false, ..page(16, "terse quokka") },
];

const BLOCKS: &[Block] = &[
    block(101, 2, &[1, 3]),
    block(102, 10, &[1]),
    block(103, 10, &[1, 5]),
    block(104, 4, &[1, 10]),
    block(105, 12, &[1]),
    block(106, 15, &[1]),
    block(107, 1, &[11]),
    block(108, 11, &[1, 3]),
    block(109, 4, &[16]),
    block(110, 3, &[2]),
    block(111, 11, &[3]),
    block(112, 10, &[4]),
    block(113, 2, &[4]),
    block(114, 2, &[16]),
    block(115, 11, &[3]),
];

const GRAPH: Graph = Graph { pages: PAGES, blocks: BLOCKS };

/// The memory pages and the alias stub one of them has: what a call that names none of them leaves out.
const HIDDEN: &str = "[(ground [10 11 16]) [?block ...]]";

impl Graph {
    fn page(&self, id: i64) -> &Page {
        self.pages.iter().find(|page| page.id == id).unwrap()
    }

    fn named(&self, name: &str) -> Option<&Page> {
        let name = name.to_lowercase();
        self.pages.iter().find(|page| page.name.to_lowercase() == name)
    }

    /// The page as a Datalog pull spells it.
    fn pulled(&self, page: &Page) -> Value {
        let mut value = json!({"id": page.id, "uuid": uuid(page.id), "name": page.name.to_lowercase(), "original-name": page.name});
        if page.written {
            value["file"] = json!({"id": page.id + 5000});
        }
        if !page.alias.is_empty() {
            value["alias"] = Value::Array(page.alias.iter().map(|id| json!({"id": id})).collect());
        }
        if let Some(day) = page.day {
            value["journal?"] = json!(true);
            value["journal-day"] = json!(day);
        }
        value
    }

    /// The page as the Editor API spells it.
    fn editor_page(&self, page: &Page) -> Value {
        let mut value = json!({"id": page.id, "uuid": uuid(page.id), "name": page.name.to_lowercase(), "originalName": page.name});
        if let Some(day) = page.day {
            value["journal?"] = json!(true);
            value["journalDay"] = json!(day);
        }
        value
    }

    fn block_value(block: &Block) -> Value {
        json!({"id": block.id, "uuid": uuid(block.id), "content": format!("block {}", block.id),
               "page": {"id": block.page}, "parent": {"id": block.page}, "left": {"id": block.page},
               "refs": block.refs.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()})
    }

    /// A block with each ref as the referenced page's map, and its page as `page`.
    fn pulled_block(&self, block: &Block) -> Value {
        let mut value = Self::block_value(block);
        value["page"] = self.pulled(self.page(block.page));
        value["refs"] = Value::Array(
            block
                .refs
                .iter()
                .map(|id| {
                    let page = self.page(*id);
                    let mut map = json!({"id": page.id, "name": page.name.to_lowercase(), "original-name": page.name});
                    if page.day.is_some() {
                        map["journal?"] = json!(true);
                    }
                    map
                })
                .collect(),
        );
        value
    }

    fn linked_references(&self, id: i64) -> Value {
        let mut sources: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
        for block in self.blocks.iter().filter(|block| block.page != id && block.refs.contains(&id)) {
            sources.entry(block.page).or_default().push(Self::block_value(block));
        }
        Value::Array(sources.into_iter().map(|(page, blocks)| json!([self.editor_page(self.page(page)), blocks])).collect())
    }

    /// The pages under `prefix` with their alias links, as the memory query pulls them.
    fn under(&self, prefix: &str) -> Value {
        let link = |id: i64| {
            let page = self.page(id);
            let mut value = json!({"id": id});
            if page.written {
                value["file"] = json!({"id": id + 5000});
            }
            value
        };
        Value::Array(
            self.pages
                .iter()
                .filter(|page| page.name.to_lowercase().starts_with(prefix))
                .map(|page| {
                    let mut row = json!({"id": page.id});
                    if page.marked {
                        row["properties"] = json!({"agent-memory": true});
                    }
                    if !page.alias.is_empty() {
                        row["alias"] = Value::Array(
                            page.alias
                                .iter()
                                .map(|&id| {
                                    let mut alias = link(id);
                                    alias["alias"] = Value::Array(self.page(id).alias.iter().map(|&id| link(id)).collect());
                                    alias
                                })
                                .collect(),
                        );
                    }
                    json!([row])
                })
                .collect(),
        )
    }

    /// The connected-pages query: `[source, connected, name, original-name, journal?, direction, count]` per pair, and a
    /// `degree` row when asked, which leaves out the pages the query says not to count.
    fn connected(&self, query: &str) -> Value {
        let pairs: Vec<(i64, i64)> = if query.contains("[[?source ?group] ...]") {
            let list = query.split("(ground [").nth(1).unwrap().split("]) [[?source ?group]").next().unwrap();
            list.split("] [")
                .map(|pair| {
                    let ids: Vec<i64> = pair.trim_matches(['[', ']']).split(' ').map(|id| id.parse().unwrap()).collect();
                    (ids[0], ids[1])
                })
                .collect()
        } else {
            grounded(query, "?source").into_iter().map(|id| (id, id)).collect()
        };
        // (group, connected, direction) to the blocks that make the link
        let mut links: BTreeMap<(i64, i64, &str), BTreeSet<i64>> = BTreeMap::new();
        for &(source, group) in &pairs {
            for block in self.blocks {
                for &connected in block.refs {
                    if block.page == source && connected != group {
                        links.entry((group, connected, "outbound")).or_default().insert(block.id);
                    }
                    if connected == source && block.page != group {
                        links.entry((group, block.page, "inbound")).or_default().insert(block.id);
                    }
                }
            }
        }
        let row = |group: i64, connected: i64, direction: &str, count: usize| {
            let page = self.page(connected);
            json!([group, connected, page.name.to_lowercase(), page.name, page.day.is_some(), direction, count])
        };
        let mut rows: Vec<Value> = links.iter().map(|(&(group, connected, direction), blocks)| row(group, connected, direction, blocks.len())).collect();
        if query.contains("(ground \"degree\")") {
            let uncounted = if query.contains("(not [(ground [") { grounded(query, "?block") } else { Vec::new() };
            let pairs: BTreeSet<(i64, i64)> = links.keys().map(|&(group, connected, _)| (group, connected)).collect();
            for (group, connected) in pairs {
                if self.page(connected).day.is_some() {
                    continue;
                }
                let linked: BTreeSet<i64> = self
                    .blocks
                    .iter()
                    .filter(|block| block.page == connected)
                    .flat_map(|block| block.refs.iter().copied())
                    .filter(|id| *id != connected && !uncounted.contains(id))
                    .collect();
                if !linked.is_empty() {
                    rows.push(row(group, connected, "degree", linked.len()));
                }
            }
        }
        Value::Array(rows)
    }

    fn answer(&self, request: &Value) -> Value {
        let method = request["method"].as_str().unwrap();
        let first = request["args"][0].as_str().unwrap_or_default();
        let by_name = || self.named(first).unwrap_or_else(|| panic!("no page {request}"));
        match method {
            LINKED => return self.linked_references(by_name().id),
            "logseq.Editor.getPage" => return self.editor_page(by_name()),
            "logseq.Editor.getPageBlocksTree" => {
                let id = by_name().id;
                return Value::Array(self.blocks.iter().filter(|block| block.page == id).map(Self::block_value).collect());
            }
            QUERY => {}
            other => panic!("unexpected method: {other}"),
        }
        let query = first;
        let input = || -> String { serde_json::from_str(request["args"][1].as_str().unwrap()).unwrap() };
        let number = |at: usize| -> i64 { request["args"][at].as_str().unwrap().parse().unwrap() };
        if query.contains(":in $ ?n ") || query.contains(":in $ ?n ?day ") {
            let name = input();
            let Some(page) = self.named(&name) else { return json!([]) };
            if page.written {
                return json!([[self.pulled(page), "name"]]);
            }
            let declaring = self.pages.iter().find(|other| other.written && other.alias.contains(&page.id)).unwrap();
            return json!([[self.pulled(page), "name"], [self.pulled(declaring), "alias"]]);
        }
        if query.contains(":in $ ?prefix ") {
            return self.under(&input());
        }
        if query.contains("(pull ?m [:db/id :block/name :block/original-name])") {
            let rows = grounded(query, "?start").into_iter().flat_map(|start| {
                let members: BTreeSet<i64> = self.page(start).alias.iter().copied().flat_map(|alias| [alias, start]).collect();
                members.into_iter().map(move |member| json!([start, self.pulled(self.page(member))]))
            });
            return Value::Array(rows.collect());
        }
        if query.contains("(or-join [?source ?connected ?block ?rel-type]") {
            return self.connected(query);
        }
        if query.contains(":block/path-refs") {
            let group = grounded(query, "?p");
            let blocks = self.blocks.iter().filter(|block| !group.contains(&block.page) && block.refs.iter().any(|id| group.contains(id)));
            return Value::Array(blocks.map(|block| json!([self.pulled_block(block)])).collect());
        }
        if query.ends_with("[?page :block/name ?page-name] [?block :block/page ?page]]") {
            let id = self.named(&input()).unwrap().id;
            return Value::Array(self.blocks.iter().filter(|block| block.page == id).map(|block| json!([Self::block_value(block)])).collect());
        }
        if query.ends_with("[?page :block/name ?page-name] [?block :block/refs ?page]]") {
            let id = self.named(&input()).unwrap().id;
            return Value::Array(self.blocks.iter().filter(|block| block.refs.contains(&id)).map(|block| json!([self.pulled_block(block)])).collect());
        }
        if query.starts_with("[:find (pull ?page [*]) :in $ ?start ?end") {
            let within = |page: &&Page| page.day.is_some_and(|day| (number(1)..=number(2)).contains(&day));
            return Value::Array(self.pages.iter().filter(within).map(|page| json!([self.pulled(page)])).collect());
        }
        if query.starts_with("[:find (pull ?block [* {:block/refs") {
            let within = |block: &&Block| self.page(block.page).day.is_some_and(|day| (number(1)..=number(2)).contains(&day));
            let blocks = self.blocks.iter().filter(within).map(|block| {
                let mut value = self.pulled_block(block);
                value["page"] = json!({"id": block.page});
                json!([value])
            });
            return Value::Array(blocks.collect());
        }
        // the alias group forms: the blocks on its pages, and the blocks that mention one of its names
        if query.starts_with("[:find (pull ?block [*]) :where [(ground [") {
            let group = grounded(query, "?page");
            return Value::Array(self.blocks.iter().filter(|block| group.contains(&block.page)).map(|block| json!([Self::block_value(block)])).collect());
        }
        if query.contains("(or-join [?block] ") {
            let (group, own) = (grounded(query, "?ref"), grounded(query, "?own"));
            let blocks = self.blocks.iter().filter(|block| own.contains(&block.page) || block.refs.iter().any(|id| group.contains(id)));
            return Value::Array(blocks.map(|block| json!([self.pulled_block(block)])).collect());
        }
        panic!("unexpected query: {query}")
    }
}

/// The ids a query grounds to `variable`.
fn grounded(query: &str, variable: &str) -> Vec<i64> {
    let end = query.find(&format!("]) [{variable} ...]]")).unwrap_or_else(|| panic!("nothing grounds {variable}: {query}"));
    let start = query[..end].rfind("(ground [").unwrap() + "(ground [".len();
    query[start..end].split_whitespace().map(|id| id.parse().unwrap()).collect()
}

async fn logseq_of(graph: Graph) -> MockLogseq {
    mock_logseq_answering(move |request| graph.answer(request)).await
}

async fn logseq() -> MockLogseq {
    logseq_of(GRAPH).await
}

// ---- calls ----

#[derive(Clone, Copy, Debug)]
enum Tool {
    Context,
    Network,
    Timeline,
}

async fn call(tool: Tool, logseq: &MockLogseq, snapshots: &Snapshots, memory: Option<&Namespace>, args: Value) -> Result<Value, ToolError> {
    let client = client(logseq);
    let args = args.as_object().cloned();
    let result = match tool {
        Tool::Context => explore_context::call_with(&client, false, snapshots, memory, args).await?,
        Tool::Network => explore_network::call_with(&client, false, snapshots, memory, args).await?,
        Tool::Timeline => explore_timeline::call_with(&client, false, NOW, snapshots, memory, args).await?,
    };
    let content = serde_json::to_value(&result).unwrap()["content"].clone();
    Ok(serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap())
}

fn snapshots() -> Snapshots {
    Snapshots::new(1_760_000_000_000)
}

/// One call with the memory tools on or off, on a fresh server, and what it asked LogSeq.
async fn run(tool: Tool, memory: bool, args: Value) -> (Value, MockLogseq) {
    let logseq = logseq().await;
    let namespace = Namespace::default();
    let body = call(tool, &logseq, &snapshots(), memory.then_some(&namespace), args).await.unwrap();
    (body, logseq)
}

async fn on(tool: Tool, args: Value) -> (Value, MockLogseq) {
    run(tool, true, args).await
}

async fn off(tool: Tool, args: Value) -> (Value, MockLogseq) {
    run(tool, false, args).await
}

fn requests(logseq: &MockLogseq) -> Vec<Value> {
    logseq.seen.lock().unwrap().clone()
}

fn is_memory_query(request: &Value) -> bool {
    request["args"][0].as_str().unwrap_or_default().contains(":in $ ?prefix ")
}

fn memory_queries(logseq: &MockLogseq) -> Vec<Value> {
    requests(logseq).into_iter().filter(is_memory_query).collect()
}

/// The calls made with the feature on are the calls made with it off, and the one memory query.
#[track_caller]
fn one_call_more(with: &MockLogseq, without: &MockLogseq) {
    assert_eq!(memory_queries(with).len(), 1);
    assert_eq!(methods(with).len(), methods(without).len() + 1);
    assert!(memory_queries(without).is_empty());
}

fn id_of_block(block: &Value) -> i64 {
    block["uuid"].as_str().unwrap().rsplit('-').next().unwrap().parse().unwrap()
}

// ---- explore_context ----

fn reference_blocks(body: &Value) -> Vec<i64> {
    body["references"].as_array().unwrap().iter().map(|reference| id_of_block(&reference["block"])).collect()
}

fn related(body: &Value) -> Vec<i64> {
    body["relatedPages"].as_array().unwrap().iter().map(|page| page["page"]["id"].as_i64().unwrap()).collect()
}

#[tokio::test]
async fn context_leaves_memory_blocks_and_pages_out_of_the_references_related_pages_and_counts_at_one_more_call() {
    let (before, without) = off(Tool::Context, json!({"page": "Project Atlas"})).await;
    let (after, with) = on(Tool::Context, json!({"page": "Project Atlas"})).await;

    assert_eq!(before["totals"], json!({"blocks": 1, "relatedPages": 6, "references": 7}));
    assert_eq!(after["totals"], json!({"blocks": 1, "relatedPages": 4, "references": 4}));
    assert_eq!(reference_blocks(&after), [105, 101, 104, 106]);
    assert_eq!(related(&after), [2, 4, 12, 15]);
    assert_eq!(after["summary"]["totalReferences"], 4);
    assert_eq!(after["summary"]["totalRelatedPages"], 4);
    // it narrows what is searched: no warning, nothing more to read
    assert_eq!((&after["warnings"], &after["hasMore"]), (&json!([]), &json!(false)));
    // the page's own block keeps its link to a memory page: it is the user's text
    assert_eq!(after["directBlocks"], before["directBlocks"]);
    assert_eq!(after["mainPage"], before["mainPage"]);
    one_call_more(&with, &without);
}

#[tokio::test]
async fn context_with_the_feature_off_makes_the_same_calls_as_before() {
    let (_, without) = off(Tool::Context, json!({"page": "Project Atlas"})).await;
    assert_eq!(methods(&without), [QUERY, QUERY, LINKED]);
}

#[tokio::test]
async fn context_caps_and_the_cursor_count_only_what_is_left() {
    let logseq = logseq().await;
    let kept = snapshots();
    let namespace = Namespace::default();
    let mut args = json!({"page": "Project Atlas", "max_references": 3, "max_related_pages": 3});
    let (mut references, mut pages) = (Vec::new(), Vec::new());
    for round in 0.. {
        let body = call(Tool::Context, &logseq, &kept, Some(&namespace), args).await.unwrap();
        assert_eq!(body["totals"], json!({"blocks": 1, "relatedPages": 4, "references": 4}));
        if round == 0 {
            assert_eq!(body["warnings"][0]["message"], "Showing 1-3 of 4 references.");
        }
        references.extend(reference_blocks(&body));
        pages.extend(related(&body));
        match body.get("nextCursor") {
            Some(cursor) => args = json!({"cursor": cursor}),
            None => break,
        }
    }
    assert_eq!((references, pages), (vec![105, 101, 104, 106], vec![2, 4, 12, 15]));
    assert_eq!(memory_queries(&logseq).len(), 1, "a later page is read from the snapshot");
    // a snapshot that is gone is built again, with the memory pages left out again
    let first = call(Tool::Context, &logseq, &snapshots(), Some(&namespace), json!({"page": "Project Atlas", "max_references": 3})).await.unwrap();
    let rest = call(Tool::Context, &logseq, &Snapshots::new(2), Some(&namespace), json!({"cursor": first["nextCursor"]})).await.unwrap();
    assert_eq!(reference_blocks(&rest), [106]);
    assert_eq!(memory_queries(&logseq).len(), 3);
}

#[tokio::test]
async fn context_reads_the_memory_page_the_call_names_and_leaves_the_other_memories_out() {
    let (after, with) = on(Tool::Context, json!({"page": "agent/memories/terse-prs"})).await;
    let (before, without) = off(Tool::Context, json!({"page": "agent/memories/terse-prs"})).await;
    // its own blocks, and the blocks that link to it under either of its names
    assert_eq!(after["directBlocks"], before["directBlocks"]);
    assert_eq!(after["totals"]["blocks"], 3);
    assert_eq!(reference_blocks(&after), [104, 109, 114]);
    assert_eq!(after["references"], before["references"]);
    one_call_more(&with, &without);

    // the memory that links to the journal is not the one named: it is left out
    let (after, _) = on(Tool::Context, json!({"page": "agent/memories/projects/quokka"})).await;
    assert_eq!(reference_blocks(&after), [107]);
    let (after, _) = on(Tool::Context, json!({"page": "Bob"})).await;
    let (before, _) = off(Tool::Context, json!({"page": "Bob"})).await;
    assert_eq!((before["totals"]["references"].as_i64(), after["totals"]["references"].as_i64()), (Some(4), Some(1)));
    assert_eq!(reference_blocks(&after), [101]);
}

#[tokio::test]
async fn context_of_a_journal_day_keeps_its_temporal_context_and_leaves_the_linking_memory_out() {
    let (before, _) = off(Tool::Context, json!({"page": JOURNAL})).await;
    let (after, _) = on(Tool::Context, json!({"page": JOURNAL})).await;
    assert_eq!(reference_blocks(&before), [112, 113]);
    assert_eq!(reference_blocks(&after), [113]);
    assert_eq!(related(&after), [2]);
    assert_eq!(after["temporalContext"], json!({"isJournal": true, "date": DAY}));
}

#[tokio::test]
async fn context_of_a_page_with_no_linked_reference_asks_nothing_more() {
    let (after, with) = on(Tool::Context, json!({"page": "agent/memories/scratch"})).await;
    assert_eq!(after["totals"]["references"], 0);
    assert_eq!(methods(&with), [QUERY, QUERY, LINKED]);
}

// ---- explore_network ----

fn nodes(body: &Value) -> Vec<i64> {
    let mut ids: Vec<i64> = body["nodes"].as_array().unwrap().iter().map(|node| node["id"].as_i64().unwrap()).collect();
    ids.sort_unstable();
    ids
}

fn edges(body: &Value) -> Vec<(i64, i64)> {
    body["edges"].as_array().unwrap().iter().map(|edge| (edge["from"].as_i64().unwrap(), edge["to"].as_i64().unwrap())).collect()
}

fn link_queries(logseq: &MockLogseq) -> Vec<String> {
    requests(logseq)
        .iter()
        .map(|request| request["args"][0].as_str().unwrap_or_default().to_owned())
        .filter(|query| query.contains("?rel-type"))
        .collect()
}

#[tokio::test]
async fn network_neither_shows_nor_passes_through_a_memory_page_at_one_more_call() {
    let (before, without) = off(Tool::Network, json!({"page": "Project Atlas"})).await;
    let (after, with) = on(Tool::Network, json!({"page": "Project Atlas"})).await;

    assert_eq!(nodes(&before), [1, 2, 3, 4, 5, 10, 11, 12, 15, 16]);
    // Quasar is linked by a memory block alone, so nothing leads to it
    assert_eq!(nodes(&after), [1, 2, 3, 4, 12, 15]);
    assert_eq!(edges(&after), [(1, 2), (1, 4), (1, 12), (1, 15), (2, 3), (2, 4)]);
    assert_eq!((&after["truncated"], &after["warnings"]), (&json!(false), &json!([])));
    one_call_more(&with, &without);
}

#[tokio::test]
async fn network_asks_the_same_of_logseq_but_that_memory_pages_are_not_counted_as_a_page_s_links() {
    let (_, without) = off(Tool::Network, json!({"page": "Project Atlas", "max_depth": 1})).await;
    let (_, with) = on(Tool::Network, json!({"page": "Project Atlas", "max_depth": 1})).await;
    let [plain] = &link_queries(&without)[..] else { panic!("one depth") };
    let [narrowed] = &link_queries(&with)[..] else { panic!("one depth") };
    assert!(!plain.contains("(not [(ground"));
    let clause = format!(" (not {HIDDEN})");
    assert_eq!(narrowed.matches(&clause).count(), 2, "{narrowed}");
    assert_eq!(&narrowed.replace(&clause, ""), plain);
    // the namespace is bound as an input, and it is not part of the query text
    let asked = &memory_queries(&with)[0]["args"];
    assert_eq!(asked[1], "\"agent/memories/\"");
    assert!(!asked[0].as_str().unwrap().contains("agent"), "{asked}");
}

#[tokio::test]
async fn network_caps_and_the_cursor_count_only_the_pages_that_are_shown() {
    // with the memories counted, the one slot of a fanout of 1 goes to the page with the most references, a memory
    let (before, _) = off(Tool::Network, json!({"page": "Project Atlas", "max_depth": 1, "max_fanout": 1})).await;
    assert_eq!(nodes(&before), [1, 10]);
    let (after, _) = on(Tool::Network, json!({"page": "Project Atlas", "max_depth": 1, "max_fanout": 1})).await;
    assert_eq!(nodes(&after), [1, 2]);
    assert_eq!(after["warnings"][0]["code"], "network_truncated");
    assert!(after["warnings"][0]["message"].as_str().unwrap().starts_with("The walk holds 2 pages; at least 3 more"), "{after}");

    let logseq = logseq().await;
    let kept = snapshots();
    let namespace = Namespace::default();
    let mut args = json!({"page": "Project Atlas", "max_nodes": 4});
    let mut listed = Vec::new();
    loop {
        let body = call(Tool::Network, &logseq, &kept, Some(&namespace), args).await.unwrap();
        listed.extend(nodes(&body));
        if listed.len() == 4 {
            assert_eq!(body["warnings"][0]["message"], "Showing 1-4 of 6 pages.");
        }
        match body.get("nextCursor") {
            Some(cursor) => args = json!({"cursor": cursor}),
            None => break,
        }
    }
    listed.sort_unstable();
    assert_eq!(listed, [1, 2, 3, 4, 12, 15]);
    assert_eq!(memory_queries(&logseq).len(), 1, "a later page is read from the snapshot");
}

#[tokio::test]
async fn network_reads_the_memory_page_the_call_names() {
    let (after, _) = on(Tool::Network, json!({"page": "agent/memories/terse-prs", "max_depth": 1})).await;
    // Atlas, Quasar and the journal, by its own blocks and theirs: no other memory page
    assert_eq!(nodes(&after), [1, 2, 4, 5, 10]);
    let (after, with) = on(Tool::Network, json!({"page": "agent/memories/projects/quokka"})).await;
    assert!(nodes(&after).contains(&11), "{after}");
    assert!(!nodes(&after).contains(&10) && !nodes(&after).contains(&16), "{after}");
    // the page named is counted as a page another links; the others are not
    assert!(link_queries(&with).iter().all(|query| query.contains("(not [(ground [10 16]) [?block ...]])")), "{:?}", link_queries(&with));
}

#[tokio::test]
async fn network_of_depth_zero_reads_no_link_and_asks_nothing_more() {
    let (after, with) = on(Tool::Network, json!({"page": "Project Atlas", "max_depth": 0})).await;
    assert_eq!(nodes(&after), [1]);
    assert_eq!(methods(&with), [QUERY]);
}

/// A hub links 31 pages, two of them memory pages: without them it links 29, which is no roll-up.
const HUB_PAGES: &[Page] = &{
    let mut pages = [page(0, "filler"); 33];
    pages[0] = page(1, "Project Atlas");
    pages[1] = page(2, "Hub");
    pages[2] = memory(10, "agent/memories/a");
    pages[3] = memory(11, "agent/memories/b");
    let mut at = 4;
    while at < 33 {
        pages[at] = page(100 + at as i64, "leaf");
        at += 1;
    }
    pages
};

const HUB_BLOCKS: &[Block] = &[
    block(201, 1, &[2]),
    block(202, 2, &[10, 11, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132]),
];

#[tokio::test]
async fn network_does_not_count_memory_pages_toward_a_roll_up() {
    let graph = Graph { pages: HUB_PAGES, blocks: HUB_BLOCKS };
    let namespace = Namespace::default();
    let args = json!({"page": "Project Atlas", "max_fanout": 100});
    let before = call(Tool::Network, &logseq_of(graph).await, &snapshots(), None, args.clone()).await.unwrap();
    assert_eq!(before["warnings"][0]["code"], "hub_pages_not_expanded", "{before}");
    let after = call(Tool::Network, &logseq_of(graph).await, &snapshots(), Some(&namespace), args).await.unwrap();
    assert_eq!(after["warnings"], json!([]));
    assert_eq!(nodes(&after).len(), 31, "Atlas, the hub and its 29 pages");
}

// ---- explore_network with `to` ----

fn path_ids(body: &Value) -> Vec<i64> {
    body["nodes"].as_array().unwrap().iter().map(|node| node["id"].as_i64().unwrap()).collect()
}

#[tokio::test]
async fn a_path_does_not_pass_through_a_memory_page() {
    let args = json!({"page": "Project Atlas", "to": "Bob"});
    let (before, without) = off(Tool::Network, args.clone()).await;
    assert_eq!(path_ids(&before), [1, 11, 3]);
    let (after, with) = on(Tool::Network, args).await;
    assert_eq!(path_ids(&after), [1, 2, 3]);
    one_call_more(&with, &without);

    // the only way to Quasar is through a memory page
    let args = json!({"page": "Project Atlas", "to": "Quasar"});
    let (before, _) = off(Tool::Network, args.clone()).await;
    assert_eq!(path_ids(&before), [1, 10, 5]);
    let (after, _) = on(Tool::Network, args).await;
    assert_eq!(path_ids(&after), Vec::<i64>::new());
    assert_eq!(after["warnings"][0]["code"], "no_path_within");
}

#[tokio::test]
async fn a_path_to_or_from_a_memory_page_the_call_names_is_found() {
    let (after, _) = on(Tool::Network, json!({"page": "Project Atlas", "to": "agent/memories/terse-prs"})).await;
    assert_eq!(path_ids(&after), [1, 10]);
    let (after, _) = on(Tool::Network, json!({"page": "agent/memories/terse-prs", "to": "Quasar"})).await;
    assert_eq!(path_ids(&after), [10, 5]);
    // named by its alias, the memory is read, and the link Alice makes to the alias is its link
    let (after, _) = on(Tool::Network, json!({"page": "terse quokka", "to": "Bob"})).await;
    assert_eq!(path_ids(&after), [10, 2, 3]);
    // one memory named does not let the path through another
    let args = json!({"page": "agent/memories/projects/quokka", "to": "Quasar", "max_depth": 3});
    let (before, _) = off(Tool::Network, args.clone()).await;
    assert_eq!(path_ids(&before), [11, 1, 10, 5]);
    let (after, _) = on(Tool::Network, args).await;
    assert_eq!(path_ids(&after), Vec::<i64>::new());
}

#[tokio::test]
async fn a_path_that_makes_no_hop_asks_nothing_more() {
    let (_, with) = on(Tool::Network, json!({"page": "Project Atlas", "to": "Project Atlas"})).await;
    assert!(memory_queries(&with).is_empty());
    let (_, with) = on(Tool::Network, json!({"page": "Project Atlas", "to": "Bob", "max_depth": 0})).await;
    assert!(memory_queries(&with).is_empty());
}

// ---- explore_timeline ----

/// The blocks of each entry, by its date.
fn days(body: &Value) -> Vec<(Option<i64>, Vec<i64>)> {
    body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["date"].as_i64(), entry["blocks"].as_array().unwrap().iter().map(id_of_block).collect()))
        .collect()
}

fn concepts(body: &Value) -> Vec<(String, i64)> {
    body["summary"]["topConcepts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|concept| (concept["name"].as_str().unwrap().to_owned(), concept["count"].as_i64().unwrap()))
        .collect()
}

fn named(concepts: &[(&str, i64)]) -> Vec<(String, i64)> {
    concepts.iter().map(|(name, count)| ((*name).to_owned(), *count)).collect()
}

#[tokio::test]
async fn timeline_of_a_page_leaves_memory_blocks_out_of_the_entries_counts_and_concepts_at_one_more_call() {
    let (before, without) = off(Tool::Timeline, json!({"page": "Project Atlas"})).await;
    let (after, with) = on(Tool::Timeline, json!({"page": "Project Atlas"})).await;

    assert_eq!(days(&before), [(Some(DAY), vec![104]), (None, vec![107, 101, 102, 103, 105, 106, 108])]);
    assert_eq!(days(&after), [(Some(DAY), vec![104]), (None, vec![107, 101, 105, 106])]);
    assert_eq!(after["summary"]["totalBlocks"], 5);
    assert_eq!(after["summary"]["totalDays"], 1);
    assert_eq!(concepts(&before), named(&[("Bob", 2), ("agent/memories/terse-prs", 1), ("Quasar", 1)]));
    assert_eq!(concepts(&after), named(&[("Bob", 1)]));
    one_call_more(&with, &without);
}

#[tokio::test]
async fn timeline_of_a_page_in_a_period_and_of_a_journal_day_leaves_memory_pages_out() {
    let args = json!({"page": "Project Atlas", "start_date": DAY, "end_date": DAY});
    let (before, _) = off(Tool::Timeline, args.clone()).await;
    let (after, _) = on(Tool::Timeline, args).await;
    assert_eq!(days(&after), [(Some(DAY), vec![104])]);
    assert_eq!(after["dateRange"], before["dateRange"]);
    assert_eq!(concepts(&before), named(&[("agent/memories/terse-prs", 1)]));
    assert_eq!(concepts(&after), named(&[]));

    let (before, _) = off(Tool::Timeline, json!({"page": JOURNAL})).await;
    let (after, _) = on(Tool::Timeline, json!({"page": JOURNAL})).await;
    assert_eq!(days(&before), [(Some(DAY), vec![104, 109]), (None, vec![112, 113])]);
    assert_eq!(days(&after), [(Some(DAY), vec![104, 109]), (None, vec![113])]);
}

#[tokio::test]
async fn timeline_of_a_memory_page_the_call_names_reads_it_and_leaves_the_other_memories_out() {
    let (after, _) = on(Tool::Timeline, json!({"page": "agent/memories/projects/quokka"})).await;
    assert_eq!(days(&after), [(None, vec![108, 111, 115, 107])]);
    let (after, _) = on(Tool::Timeline, json!({"page": "agent/memories/terse-prs"})).await;
    assert_eq!(days(&after)[1], (None, vec![102, 103, 112, 114]));
}

#[tokio::test]
async fn timeline_of_a_period_leaves_memory_pages_out_of_the_top_concepts_at_one_more_call() {
    let args = json!({"start_date": DAY, "end_date": DAY});
    let (before, without) = off(Tool::Timeline, args.clone()).await;
    let (after, with) = on(Tool::Timeline, args).await;
    assert_eq!(concepts(&before), named(&[("agent/memories/terse-prs", 1), ("Project Atlas", 1), ("terse quokka", 1)]));
    assert_eq!(concepts(&after), named(&[("Project Atlas", 1)]));
    // the user's own blocks are all there, links to a memory page and all
    assert_eq!(after["entries"], before["entries"]);
    one_call_more(&with, &without);
}

#[tokio::test]
async fn timeline_with_nothing_to_filter_asks_nothing_more() {
    for args in [
        // no roll-up, so no page is named that could be a memory
        json!({"start_date": DAY, "end_date": DAY, "top_concepts_limit": 0}),
        // no journal day, so no block
        json!({"start_date": 20240101, "end_date": 20240102}),
    ] {
        let (_, with) = on(Tool::Timeline, args.clone()).await;
        assert!(memory_queries(&with).is_empty(), "{args}");
    }
    // nothing mentions the unmarked page under the namespace
    let (_, with) = on(Tool::Timeline, json!({"page": "agent/memories/scratch"})).await;
    assert!(memory_queries(&with).is_empty());
}

#[tokio::test]
async fn timeline_caps_and_the_cursor_count_only_the_blocks_that_are_left() {
    let logseq = logseq().await;
    let kept = snapshots();
    let namespace = Namespace::default();
    let mut args = json!({"page": "Project Atlas", "max_blocks": 3});
    let mut listed = Vec::new();
    loop {
        let body = call(Tool::Timeline, &logseq, &kept, Some(&namespace), args).await.unwrap();
        listed.extend(days(&body).into_iter().flat_map(|(_, blocks)| blocks));
        if let Some(totals) = body.get("totals") {
            assert_eq!(totals, &json!({"blocks": 5, "days": 1}));
        }
        match body.get("nextCursor") {
            Some(cursor) => args = json!({"cursor": cursor}),
            None => break,
        }
    }
    assert_eq!(listed, [104, 107, 101, 105, 106]);
    assert_eq!(memory_queries(&logseq).len(), 1, "a later page is read from the snapshot");
}

// ---- an ordinary page with aliases ----

/// `Project Zephyr` is the user's page and goes by `zephyr` too, so its links are read by the queries over the alias
/// group, not the ones for a single page. A memory block links it under each name, and `Quasar` is linked by one of
/// those alone.
const ALIASED_PAGES: &[Page] = &[
    page(2, "Alice"),
    page(3, "Bob"),
    page(5, "Quasar"),
    Page { alias: &[17], ..page(6, "Project Zephyr") },
    memory(10, "agent/memories/terse-prs"),
    Page { alias: &[6], written: false, ..page(17, "zephyr") },
];

const ALIASED_BLOCKS: &[Block] = &[
    block(301, 2, &[6, 3]),
    block(302, 10, &[6, 5]),
    block(303, 10, &[17]),
    block(304, 3, &[17]),
    block(305, 6, &[10]),
];

const ALIASED: Graph = Graph { pages: ALIASED_PAGES, blocks: ALIASED_BLOCKS };

/// One call about `Project Zephyr` with the memory tools off and on, each on a fresh server, and what each asked.
async fn off_and_on_aliased(tool: Tool) -> [(Value, MockLogseq); 2] {
    let namespace = Namespace::default();
    let run = |memory| async move {
        let logseq = logseq_of(ALIASED).await;
        let body = call(tool, &logseq, &snapshots(), memory, json!({"page": "Project Zephyr"})).await.unwrap();
        (body, logseq)
    };
    [run(None).await, run(Some(&namespace)).await]
}

#[tokio::test]
async fn context_of_a_page_with_aliases_leaves_memory_blocks_out_of_its_references_and_totals() {
    let [(before, without), (after, with)] = off_and_on_aliased(Tool::Context).await;

    assert_eq!(after["resolvedAliases"], json!(["Project Zephyr", "zephyr"]));
    assert!(!methods(&with).contains(&LINKED.to_owned()), "the references of an alias group are a query");
    assert_eq!(reference_blocks(&before), [302, 303, 301, 304]);
    assert_eq!(reference_blocks(&after), [301, 304]);
    assert_eq!(related(&after), [2, 3]);
    assert_eq!(before["totals"], json!({"blocks": 1, "relatedPages": 3, "references": 4}));
    assert_eq!(after["totals"], json!({"blocks": 1, "relatedPages": 2, "references": 2}));
    assert_eq!(after["directBlocks"], before["directBlocks"]);
    one_call_more(&with, &without);
}

#[tokio::test]
async fn timeline_of_a_page_with_aliases_leaves_memory_blocks_out_of_its_mentions_counts_and_concepts() {
    let [(before, without), (after, with)] = off_and_on_aliased(Tool::Timeline).await;

    assert_eq!(after["resolvedAliases"], json!(["Project Zephyr", "zephyr"]));
    assert_eq!(days(&before), [(None, vec![305, 301, 302, 303, 304])]);
    assert_eq!(days(&after), [(None, vec![305, 301, 304])]);
    assert_eq!((before["summary"]["totalBlocks"].as_i64(), after["summary"]["totalBlocks"].as_i64()), (Some(5), Some(3)));
    assert_eq!(concepts(&before), named(&[("Bob", 1), ("Quasar", 1)]));
    assert_eq!(concepts(&after), named(&[("Bob", 1)]));
    one_call_more(&with, &without);
}

// ---- errors and the namespace ----

#[tokio::test]
async fn a_memory_query_that_fails_or_is_not_answered_is_an_error_and_never_an_unfiltered_result() {
    for (tool, args) in [
        (Tool::Context, json!({"page": "Project Atlas"})),
        (Tool::Network, json!({"page": "Project Atlas"})),
        (Tool::Network, json!({"page": "Project Atlas", "to": "Bob"})),
        (Tool::Timeline, json!({"page": "Project Atlas"})),
        (Tool::Timeline, json!({"start_date": DAY, "end_date": DAY})),
    ] {
        for (status, answer, says) in [
            (Some(500), Value::Null, "500"),
            (None, Value::Null, "which pages are memories"),
            (None, json!({}), "answer"),
        ] {
            let logseq = mock_logseq_replying(move |request| match (is_memory_query(request), status) {
                (true, Some(code)) => Reply::Status(code),
                (true, None) => Reply::Answer(answer.clone()),
                (false, _) => Reply::Answer(GRAPH.answer(request)),
            })
            .await;
            let namespace = Namespace::default();
            let error = call(tool, &logseq, &snapshots(), Some(&namespace), args.clone()).await.unwrap_err();
            assert!(error.to_string().contains(says), "{tool:?} {args} {says}: {error}");
        }
    }
}

#[tokio::test]
async fn a_configured_namespace_is_the_one_left_out() {
    let logseq = logseq().await;
    let notes = Namespace::parse("notes").unwrap();
    let body = call(Tool::Context, &logseq, &snapshots(), Some(&notes), json!({"page": "Project Atlas"})).await.unwrap();
    assert_eq!(related(&body), [2, 4, 10, 11, 12]);
}

// ---- the server ----

/// What the server answers a `tools/call`, with the memory tools on or off.
async fn served(memory: bool, tool: &str, args: Value) -> Value {
    let logseq = logseq().await;
    let server = LogseqServer::new(client(&logseq), false);
    let server = if memory { server.with_memory(MemoryConfig { namespace: Namespace::default() }) } else { server };
    let (near, far) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = server.serve(tokio::io::split(far)).await.unwrap();
        running.waiting().await.unwrap();
    });
    let (read, mut write) = tokio::io::split(near);
    let mut lines = BufReader::new(read).lines();
    let mut answered = Value::Null;
    for (id, message) in [
        (1, json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}})),
        (0, json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
        (2, json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": args}})),
    ] {
        write.write_all(format!("{message}\n").as_bytes()).await.unwrap();
        if id > 0 {
            answered = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        }
    }
    serde_json::from_str(answered["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn the_server_leaves_memory_pages_out_of_the_explore_tools_only_with_the_memory_tools_on() {
    let args = json!({"page": "Project Atlas"});
    let off = served(false, explore_context::NAME, args.clone()).await;
    let on = served(true, explore_context::NAME, args.clone()).await;
    assert_eq!((off["totals"]["references"].as_i64(), on["totals"]["references"].as_i64()), (Some(7), Some(4)));
    let off = served(false, explore_network::NAME, args.clone()).await;
    let on = served(true, explore_network::NAME, args.clone()).await;
    assert_eq!((nodes(&off).len(), nodes(&on).len()), (10, 6));
    let off = served(false, explore_timeline::NAME, args.clone()).await;
    let on = served(true, explore_timeline::NAME, args).await;
    assert_eq!((off["summary"]["totalBlocks"].as_i64(), on["summary"]["totalBlocks"].as_i64()), (Some(8), Some(5)));
}
