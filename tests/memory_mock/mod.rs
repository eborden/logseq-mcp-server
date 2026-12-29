//! A mock LogSeq that keeps a graph and behaves as the write probes found LogSeq to (`docs/logseq-behaviour.md`,
//! "Writing"), for the call-count tests of the memory tools that write.

#![allow(dead_code)] // each test binary uses its own part

use std::sync::{Arc, Mutex};

use logseq_mcp_server::client::LogseqClient;
use logseq_mcp_server::config::Config;
use logseq_mcp_server::server::LogseqServer;
use rmcp::ServiceExt;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::common::{MockLogseq, Reply, methods, mock_logseq_replying, uuid};

pub const QUERY: &str = "logseq.DB.datascriptQuery";
pub const TREE: &str = "logseq.Editor.getPageBlocksTree";
pub const USER: &str = "logseq.App.getUserConfigs";
pub const CONFIGS: &str = "logseq.App.getCurrentGraphConfigs";
pub const CREATE: &str = "logseq.Editor.createPage";
pub const APPEND: &str = "logseq.Editor.appendBlockInPage";
pub const UPDATE: &str = "logseq.Editor.updateBlock";
pub const INSERT: &str = "logseq.Editor.insertBatchBlock";
pub const DELETE: &str = "logseq.Editor.deletePage";
pub const RENAME: &str = "logseq.Editor.renamePage";
pub const WRITES: [&str; 6] = [CREATE, APPEND, UPDATE, INSERT, DELETE, RENAME];

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub n: i64,
    pub content: String,
    pub pre: bool,
    pub format: &'static str,
    /// The block's own `:block/properties`
    pub properties: Map<String, Value>,
    pub children: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub n: i64,
    pub name: String,
    pub format: Option<&'static str>,
    pub properties: Map<String, Value>,
    pub aliased: bool,
    /// Another page declares this one as its alias, and this one holds no `:block/alias` of its own
    pub declared: bool,
    /// LogSeq has not yet saved the page to a file
    pub unsaved: bool,
    pub blocks: Vec<Block>,
}

/// What the mock does in place of a call.
#[derive(Clone, Copy, PartialEq)]
pub enum Fault {
    /// Answer as if it worked and change nothing, as a write to a block open in the editor does
    Noop,
    /// Take the request and never answer
    Hang,
    /// Answer with LogSeq's error object
    Error,
    Status(u16),
    Null,
}

/// A file of the graph: its path, its text and the pages LogSeq keeps in it.
#[derive(Default)]
pub struct Graph {
    pub files: Vec<(&'static str, &'static str, Vec<&'static str>)>,
    pub pages: Vec<Page>,
    pub next: i64,
    pub format: Option<&'static str>,
    pub comma_keys: Vec<&'static str>,
    pub favorites: Vec<&'static str>,
    /// The page of `:default-home`
    pub home: Option<&'static str>,
    /// A fault every query after a `deletePage` or a `renamePage` meets, so the read back fails
    pub after_delete: Option<Fault>,
    pub fault: Option<(&'static str, Fault)>,
}

impl Graph {
    pub fn id(&mut self) -> i64 {
        self.next += 1;
        self.next
    }

    pub fn page(&self, name: &str) -> Option<&Page> {
        self.pages.iter().find(|page| page.name == name)
    }

    pub fn add(&mut self, name: &str) -> &mut Page {
        let n = self.id();
        self.pages.push(Page { n, name: name.to_owned(), format: None, properties: Map::new(), aliased: false, declared: false, unsaved: false, blocks: vec![] });
        self.pages.last_mut().unwrap()
    }

    pub fn block(&mut self, content: &str) -> Block {
        Block { n: self.id(), content: content.to_owned(), pre: false, format: "markdown", properties: properties_in(content), children: vec![] }
    }
}

/// The `key:: value` lines of a block's text, as LogSeq reads them into the block's properties.
pub fn properties_in(content: &str) -> Map<String, Value> {
    content.lines().filter_map(|line| line.split_once("::")).map(|(key, value)| (key.trim().to_owned(), json!(value.trim()))).collect()
}

pub fn only_properties(content: &str) -> bool {
    !content.is_empty() && content.lines().all(|line| line.contains("::"))
}

/// `insertBatchBlock` takes up to two blanks off every line after the first.
pub fn dedented(content: &str) -> String {
    content
        .split('\n')
        .enumerate()
        .map(|(at, line)| {
            if at == 0 {
                return line;
            }
            let mut line = line;
            for _ in 0..2 {
                line = line.strip_prefix([' ', '\t']).unwrap_or(line);
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn tree(blocks: &[Block]) -> Value {
    Value::Array(
        blocks
            .iter()
            .map(|block| {
                let mut value = json!({"id": block.n, "uuid": uuid(block.n), "content": block.content, "format": block.format,
                    "properties": block.properties, "children": tree(&block.children)});
                if block.pre {
                    value["preBlock?"] = json!(true);
                }
                value
            })
            .collect(),
    )
}

pub fn find<'a>(blocks: &'a mut [Block], target: &str) -> Option<&'a mut Block> {
    for block in blocks {
        if uuid(block.n) == target {
            return Some(block);
        }
        if let Some(found) = find(&mut block.children, target) {
            return Some(found);
        }
    }
    None
}

/// Put `new` after the block with `target`, as its siblings.
pub fn insert_after(blocks: &mut Vec<Block>, target: &str, new: &mut Vec<Block>) -> bool {
    if let Some(at) = blocks.iter().position(|block| uuid(block.n) == target) {
        let rest = blocks.split_off(at + 1);
        blocks.append(new);
        blocks.extend(rest);
        return true;
    }
    blocks.iter_mut().any(|block| insert_after(&mut block.children, target, new))
}

/// Put `new` under the block with `target`, before the children it has.
pub fn insert_under(blocks: &mut [Block], target: &str, new: &mut Vec<Block>) -> bool {
    let Some(block) = find(blocks, target) else { return false };
    let children = std::mem::take(&mut block.children);
    block.children = std::mem::take(new);
    block.children.extend(children);
    true
}

/// The line LogSeq copies onto every block it inserts next to an item of a numbered list.
pub const NUMBERED: &str = "logseq.order-list-type:: number";

/// Whether the block `insertBatchBlock` copies numbering from is numbered: the target for siblings, its first child
/// otherwise.
pub fn copies_numbering(blocks: &mut [Block], target: &str, sibling: bool) -> bool {
    let Some(block) = find(blocks, target) else { return false };
    let from = if sibling { Some(&*block) } else { block.children.first() };
    from.is_some_and(|block| block.content.lines().any(|line| line == NUMBERED))
}

fn number(blocks: &mut [Block]) {
    for block in blocks {
        block.content = format!("{}\n{NUMBERED}", block.content);
        number(&mut block.children);
    }
}

pub fn batch(graph: &mut Graph, sent: &Value) -> Vec<Block> {
    sent.as_array()
        .unwrap()
        .iter()
        .map(|one| {
            let mut block = graph.block(&dedented(one["content"].as_str().unwrap()));
            block.children = batch(graph, &one["children"]);
            block
        })
        .collect()
}

/// The blocks under `blocks` whose text holds `name`, as the referrers query pulls them.
fn referring(page: &Page, blocks: &[Block], name: &str, rows: &mut Vec<Value>) {
    for block in blocks {
        if block.content.to_lowercase().contains(name) {
            let mut of = json!({"name": page.name, "properties": page.properties});
            if let Some(format) = page.format {
                of["format"] = json!(format);
            }
            if page.aliased {
                of["alias"] = json!([{"id": 999}]);
            }
            if page.declared {
                of["_alias"] = json!([{"id": 998}]);
            }
            rows.push(json!([{"uuid": uuid(block.n), "content": block.content, "format": block.format, "page": of}]));
        }
        referring(page, &block.children, name, rows);
    }
}

/// The links and tags `renamePage` rewrites, as far as the tests write them.
fn rewrite(blocks: &mut [Block], from: &str, to: &str) {
    for block in blocks {
        block.content = block.content.replace(&format!("[[{from}]]"), &format!("[[{to}]]")).replace(&format!("#{from}"), &format!("#{to}"));
        rewrite(&mut block.children, from, to);
    }
}

pub fn answer(graph: &mut Graph, request: &Value) -> Reply {
    let method = request["method"].as_str().unwrap();
    let args = request["args"].as_array().unwrap();
    let mut noop = false;
    if let Some((faulty, fault)) = graph.fault {
        if faulty == method {
            match fault {
                Fault::Noop => noop = true,
                Fault::Hang => return Reply::Hang,
                Fault::Error => return Reply::Answer(json!({"error": "boom"})),
                Fault::Status(code) => return Reply::Status(code),
                Fault::Null => return Reply::Answer(Value::Null),
            }
        }
    }
    let text = |n: usize| args[n].as_str().unwrap().to_owned();
    Reply::Answer(match method {
        USER => json!({"preferredFormat": graph.format.unwrap_or("markdown")}),
        CONFIGS => {
            let mut configs = json!({"preferred-format": "markdown", "property/separated-by-commas": graph.comma_keys, "favorites": graph.favorites});
            if let Some(home) = graph.home {
                configs["default-home"] = json!({"page": home});
            }
            configs
        }
        // the pages whose names hold one (every title here is the name)
        QUERY if text(0).contains("includes?") => {
            let part: String = serde_json::from_str(&text(1)).unwrap();
            json!(graph.pages.iter().filter(|page| page.name.contains(&part)).map(|page| json!([page.name, page.name])).collect::<Vec<_>>())
        }
        // the blocks that refer to a page: here, those whose text holds its name
        QUERY if text(0).contains(":block/refs") => {
            // the referring page's alias group comes with the block, in the one query
            assert!(text(0).contains("{:block/page [:block/name :block/format :block/properties {:block/alias [:db/id]} {:block/_alias [:db/id]}]}"), "{}", text(0));
            let name: String = serde_json::from_str(&text(1)).unwrap();
            let mut rows = Vec::new();
            for page in &graph.pages {
                referring(page, &page.blocks, &name, &mut rows);
            }
            json!(rows)
        }
        QUERY if text(0).contains(":block/pre-block?") => {
            let asked: Vec<String> = serde_json::from_str(&text(1)).unwrap();
            json!(asked
                .iter()
                .filter_map(|name| graph.page(name))
                .flat_map(|page| page.blocks.iter().filter(|block| block.pre).map(|block| json!([page.name, block.content])))
                .collect::<Vec<_>>())
        }
        // the files of the names a rename writes
        QUERY if text(0).contains(":file/path {") => json!(graph
            .files
            .iter()
            .map(|(path, _, pages)| {
                let mut file = json!({"path": path});
                if !pages.is_empty() {
                    file["_file"] = json!(pages.iter().map(|page| json!({"name": page})).collect::<Vec<_>>());
                }
                json!([file])
            })
            .collect::<Vec<_>>()),
        QUERY if text(0).contains("starts-with?") => {
            let prefix: String = serde_json::from_str(&text(1)).unwrap();
            json!(graph.pages.iter().filter(|page| page.name.starts_with(&prefix)).map(|page| json!([page.name])).collect::<Vec<_>>())
        }
        QUERY if text(0).contains(":file/content") => {
            let pattern: String = serde_json::from_str(&text(1)).unwrap();
            assert_eq!(pattern, r"(?i)(^|/)agent(___|%2F|\.)memories(___|%2F|\.)terse-prs\.(md|markdown|org)$");
            json!(graph
                .files
                .iter()
                .map(|(_, content, pages)| {
                    let mut file = json!({"content": content});
                    if !pages.is_empty() {
                        file["_file"] = json!(pages.iter().map(|page| json!({"name": page})).collect::<Vec<_>>());
                    }
                    json!([file])
                })
                .collect::<Vec<_>>())
        }
        QUERY if text(0).contains("[?name ...]") => {
            let asked: Vec<String> = serde_json::from_str(&text(1)).unwrap();
            json!(asked.iter().filter(|name| graph.page(name).is_some()).map(|name| json!([name])).collect::<Vec<_>>())
        }
        QUERY => {
            assert!(text(0).contains(":block/alias"), "{}", text(0));
            let name: String = serde_json::from_str(&text(1)).unwrap();
            json!(graph
                .page(&name)
                .into_iter()
                .map(|page| {
                    let mut pulled = json!({"id": page.n});
                    if let Some(format) = page.format {
                        pulled["format"] = json!(format);
                    }
                    if !page.properties.is_empty() {
                        pulled["properties"] = json!(page.properties);
                    }
                    if page.aliased {
                        pulled["alias"] = json!([{"id": 999}]);
                    }
                    if page.declared {
                        pulled["_alias"] = json!([{"id": 998}]);
                    }
                    if text(0).contains(":block/file") && !page.unsaved {
                        pulled["file"] = json!({"id": 997});
                    }
                    json!([pulled])
                })
                .collect::<Vec<_>>())
        }
        TREE => graph.page(&text(0)).map_or(Value::Null, |page| tree(&page.blocks)),
        CREATE => {
            assert_eq!(args[2], json!({"redirect": false, "createFirstBlock": false}));
            let name = text(0);
            if graph.page(&name).is_none() && !noop {
                let given = args[1].as_object().unwrap().clone();
                let lines: Vec<String> = given.iter().map(|(key, value)| format!("{key}:: {}", value.as_str().unwrap())).collect();
                let mut block = graph.block(&lines.join("\n"));
                block.pre = true;
                let page = graph.add(&name);
                page.format = Some("markdown");
                page.properties = given;
                page.blocks = vec![block];
            }
            json!({"name": name})
        }
        APPEND => {
            assert_eq!(args[2], json!({"focus": false}));
            let block = graph.block(&text(1));
            let answered = json!({"uuid": uuid(block.n), "content": block.content});
            let name = text(0);
            if !noop {
                let page = graph.pages.iter_mut().find(|page| page.name == name).expect("an append to a page that exists");
                page.blocks.push(block);
            }
            answered
        }
        UPDATE => {
            assert_eq!(args[2], json!({"focus": false}));
            let (target, content) = (text(0), text(1));
            if !noop {
                let (page, block) = graph
                    .pages
                    .iter_mut()
                    .find_map(|page| find(&mut page.blocks, &target).map(|block| (&mut page.properties, block)))
                    .expect("the block");
                // the same text changes nothing, so it sets no page property
                if block.content != content {
                    block.content = content.clone();
                    block.properties = properties_in(&content);
                    if only_properties(&content) {
                        block.pre = true;
                        *page = properties_in(&content);
                    }
                }
            }
            Value::Null
        }
        INSERT => {
            // always passed: with none LogSeq's choice depends on the target
            let sibling = args[2]["sibling"].as_bool().expect("sibling");
            assert_eq!(args[2], json!({"sibling": sibling}));
            let target = text(0);
            if !noop {
                let mut new = batch(graph, &args[1]);
                if graph.pages.iter_mut().any(|page| copies_numbering(&mut page.blocks, &target, sibling)) {
                    number(&mut new);
                }
                let put = if sibling { insert_after } else { |blocks: &mut Vec<Block>, target: &str, new: &mut Vec<Block>| insert_under(blocks, target, new) };
                assert!(graph.pages.iter_mut().any(|page| put(&mut page.blocks, &target, &mut new)), "no block {target}");
            }
            Value::Null
        }
        // LogSeq answers `null` whether or not it deleted anything
        DELETE => {
            assert_eq!(args.len(), 1);
            if !noop {
                let name = text(0);
                graph.pages.retain(|page| page.name != name);
            }
            graph.fault = graph.after_delete.map(|fault| (QUERY, fault)).or(graph.fault);
            Value::Null
        }
        // LogSeq answers `null` whether or not it renamed anything
        RENAME => {
            assert_eq!(args.len(), 2);
            if !noop {
                let (from, to) = (text(0), text(1));
                for page in &mut graph.pages {
                    if page.name == from {
                        page.name = to.clone();
                    }
                    rewrite(&mut page.blocks, &from, &to);
                }
            }
            graph.fault = graph.after_delete.map(|fault| (QUERY, fault)).or(graph.fault);
            Value::Null
        }
        other => panic!("a memory tool called {other}"),
    })
}

pub type Shared = Arc<Mutex<Graph>>;

pub fn graph() -> Shared {
    Arc::new(Mutex::new(Graph { next: 0, ..Graph::default() }))
}

/// A graph as `change` leaves an empty one.
pub fn with_page(change: impl FnOnce(&mut Graph)) -> Shared {
    let shared = graph();
    change(&mut shared.lock().unwrap());
    shared
}

pub async fn logseq(graph: &Shared) -> MockLogseq {
    let graph = Arc::clone(graph);
    mock_logseq_replying(move |request| answer(&mut graph.lock().unwrap(), request)).await
}

pub fn quick(logseq: &MockLogseq) -> LogseqClient {
    LogseqClient::new(&Config { api_url: logseq.api_url.clone(), auth_token: "t".into(), timeout_ms: Some(300), tips: None, semantic: None, memory: None })
}

pub fn writes_of(logseq: &MockLogseq) -> Vec<String> {
    methods(logseq).into_iter().filter(|method| WRITES.contains(&method.as_str())).collect()
}

pub fn forget(logseq: &MockLogseq) {
    logseq.seen.lock().unwrap().clear();
}

/// Send `calls` to a server at once, and give the results in the order of the calls.
pub async fn served(server: LogseqServer, calls: &[(&str, Value)]) -> Vec<Value> {
    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    let running = tokio::spawn(async move {
        let service = server.serve(tokio::io::split(server_io)).await.unwrap();
        let _ = service.waiting().await;
    });
    let (read, mut write) = tokio::io::split(client_io);
    let mut lines = BufReader::new(read).lines();
    let initialize = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}});
    write.write_all(format!("{initialize}\n").as_bytes()).await.unwrap();
    lines.next_line().await.unwrap().expect("a response line");
    let mut requests = format!("{}\n", json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    for (at, (name, arguments)) in calls.iter().enumerate() {
        requests.push_str(&format!("{}\n", json!({"jsonrpc": "2.0", "id": at + 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}})));
    }
    write.write_all(requests.as_bytes()).await.unwrap();
    let mut results = vec![Value::Null; calls.len()];
    for _ in calls {
        let answer: Value = serde_json::from_str(&lines.next_line().await.unwrap().expect("a response line")).unwrap();
        results[answer["id"].as_u64().unwrap() as usize - 1] = answer["result"].clone();
    }
    running.abort();
    results
}
