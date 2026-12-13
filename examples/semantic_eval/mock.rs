//! A stand-in for LogSeq's HTTP API that serves a made-up graph, as a child process, so the process that runs the reconciler
//! holds nothing of the graph and its memory is the server's share. It answers the five calls a reconciler pass makes (`tests/semantic_reconcile_calls.rs`
//! has the same answers for a small graph) and nothing else. It listens on a free local port, never LogSeq's 12315, and writes the port to a file.

use std::collections::HashMap;
use std::path::Path;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use logseq_mcp_server::semantic::chunker::Block;

use crate::corpus::Corpus;

struct Row {
    id: i64,
    uuid: String,
    content: String,
    parent: i64,
    left: i64,
}

struct MockPage {
    id: i64,
    uuid: String,
    name: String,
    journal: bool,
    rows: Vec<Row>,
}

struct Graph {
    dir: String,
    pages: Vec<MockPage>,
    by_id: HashMap<i64, usize>,
}

impl Graph {
    fn of(corpus: &Corpus, dir: &Path) -> Graph {
        // page ids are 1..=n, block ids start past them
        let mut next = corpus.pages.len() as i64 + 100;
        let mut pages = Vec::new();
        for (index, page) in corpus.pages.iter().enumerate() {
            let id = index as i64 + 1;
            let rows = rows_of(&page.page.blocks, id, id, &mut next);
            pages.push(MockPage { id, uuid: page.uuid.clone(), name: page.page.name.clone(), journal: page.page.is_journal, rows });
        }
        let by_id = pages.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
        Graph { dir: dir.to_string_lossy().into_owned(), pages, by_id }
    }

    fn pull(page: &MockPage) -> Value {
        json!({"id": page.id, "uuid": page.uuid, "name": page.name.to_lowercase(), "original-name": page.name, "journal?": page.journal})
    }

    fn ids_in(query: &str) -> Vec<i64> {
        let start = query.find("[(ground [").expect("a grounded query") + "[(ground [".len();
        let end = query[start..].find(']').unwrap() + start;
        query[start..end].split(' ').map(|n| n.parse().unwrap()).collect()
    }

    fn answer(&self, request: &Value) -> Value {
        match request["method"].as_str().unwrap_or("") {
            "logseq.App.getCurrentGraph" => json!({"name": "semantic eval", "path": self.dir, "url": "logseq_local_semantic_eval"}),
            "logseq.DB.datascriptQuery" => {
                let query = request["args"][0].as_str().unwrap_or("");
                if query.contains("file/last-modified-at") {
                    Value::Array(self.pages.iter().map(|page| json!([Graph::pull(page), "2025-01-01T00:00:00.000Z"])).collect())
                } else if query.starts_with("[:find ?p :where [?b :block/page ?p]") {
                    Value::Array(self.pages.iter().filter(|page| !page.rows.is_empty()).map(|page| json!([page.id])).collect())
                } else if query.contains("(pull ?p [") {
                    Value::Array(Graph::ids_in(query).iter().filter_map(|id| self.by_id.get(id)).map(|&i| json!([Graph::pull(&self.pages[i])])).collect())
                } else if query.contains("(pull ?b [") {
                    let mut rows = Vec::new();
                    for id in Graph::ids_in(query) {
                        let Some(&i) = self.by_id.get(&id) else { continue };
                        let page = &self.pages[i];
                        for row in &page.rows {
                            rows.push(json!([{"id": row.id, "uuid": row.uuid, "content": row.content, "parent": {"id": row.parent}, "left": {"id": row.left}, "page": {"id": page.id}}]));
                        }
                    }
                    Value::Array(rows)
                } else {
                    Value::Null
                }
            }
            _ => Value::Null,
        }
    }
}

/// The rows of a page's blocks: ids in document order, `parent` and `left` as LogSeq has them (the page's id for a top-level block's parent
/// and for the first sibling's left).
fn rows_of(blocks: &[Block], parent: i64, left_of_first: i64, next: &mut i64) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut stack: Vec<(&[Block], usize, i64, i64)> = vec![(blocks, 0, parent, left_of_first)];
    // Iterative pre-order. The entry is (siblings, next index, parent id, id of the previous sibling or the parent).
    while let Some(top) = stack.last_mut() {
        let (siblings, at, parent, left) = (top.0, top.1, top.2, top.3);
        if at >= siblings.len() {
            stack.pop();
            continue;
        }
        let block = &siblings[at];
        *next += 1;
        let id = *next;
        top.1 += 1;
        top.3 = id;
        rows.push(Row { id, uuid: block.uuid.as_str().to_owned(), content: block.content.clone(), parent, left });
        if !block.children.is_empty() {
            stack.push((&block.children, 0, id, id));
        }
    }
    rows
}

/// Serve `corpus` until the process is killed. The port goes to `port_file` once the listener is up.
pub async fn serve(corpus: Corpus, dir: &Path, port_file: &Path) -> Result<(), String> {
    let graph = std::sync::Arc::new(Graph::of(&corpus, dir));
    drop(corpus);
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    if port == 12315 {
        return Err("refusing LogSeq's own port".to_owned());
    }
    std::fs::write(port_file, port.to_string()).map_err(|e| e.to_string())?;
    loop {
        let (mut socket, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let graph = std::sync::Arc::clone(&graph);
        tokio::spawn(async move {
            let mut buffer = Vec::new();
            let body = loop {
                let mut chunk = [0u8; 16384];
                let Ok(n) = socket.read(&mut chunk).await else { return };
                if n == 0 {
                    return;
                }
                buffer.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buffer).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                    if body.len() >= length {
                        break body.to_owned();
                    }
                }
            };
            let reply = match serde_json::from_str::<Value>(&body) {
                Ok(request) => graph.answer(&request).to_string(),
                Err(_) => "null".to_owned(),
            };
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
            let _ = socket.write_all(response.as_bytes()).await;
        });
    }
}
