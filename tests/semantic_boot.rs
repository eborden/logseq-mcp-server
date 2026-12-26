//! The server binary at boot with semantic search configured or not (#788, ADR-0040): no config means no task, no file and no call;
//! with config the handshake is answered at once and stdout carries only the protocol; a remote endpoint is refused naming the field and
//! never its value; and the index is kept out of the repository the server was started in. A real process, so `main`'s wiring is what is tested.
//!
//! Every server here is a thread of this test on a free local port (never LogSeq's own), and every name is made up (BR-0001).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

/// A tiny HTTP server: answers each request with `answer(request line, body)` as JSON, and counts the requests.
struct Http {
    url: String,
    requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Http {
    fn start(answer: impl Fn(&str, &str) -> String + Send + 'static) -> Http {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (count, done) = (Arc::clone(&requests), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket.set_nonblocking(false).unwrap();
                        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                        count.fetch_add(1, Ordering::SeqCst);
                        let (line, body) = read_request(&mut socket);
                        let reply = answer(&line, &body);
                        let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        Http { url, requests, stop }
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn read_request(socket: &mut TcpStream) -> (String, String) {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = socket.read(&mut chunk).unwrap_or(0);
        buffer.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buffer).to_string();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ").and_then(|v| v.trim().parse::<usize>().ok()))
                .unwrap_or(0);
            if body.len() >= length || n == 0 {
                return (head.lines().next().unwrap_or("").to_owned(), body.to_owned());
            }
        } else if n == 0 {
            return (String::new(), String::new());
        }
    }
}

struct Run {
    child: Child,
    stdin: Option<std::process::ChildStdin>,
    stdout: BufReader<std::process::ChildStdout>,
    stderr: Arc<Mutex<String>>,
    /// How long the answer to `initialize` took.
    handshake: Duration,
    dir: PathBuf,
}

impl Run {
    /// Start the server with `config` (a JSON text) in `dir/config/config.json`, from `cwd`, and do the handshake.
    fn start(dir: &Path, config: &str, cwd: &Path) -> Run {
        let config_path = dir.join("config").join("config.json");
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        std::fs::write(&config_path, config).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_logseq-mcp-server"))
            .env("LOGSEQ_MCP_CONFIG", &config_path)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the server");
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = Arc::new(Mutex::new(String::new()));
        let (sink, mut from) = (Arc::clone(&stderr), child.stderr.take().unwrap());
        std::thread::spawn(move || {
            let mut chunk = [0u8; 1024];
            while let Ok(n) = from.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                sink.lock().unwrap().push_str(&String::from_utf8_lossy(&chunk[..n]));
            }
        });
        let started = Instant::now();
        writeln!(stdin, "{INITIALIZE}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let handshake = started.elapsed();
        assert!(line.contains(r#""id":1"#) && line.contains("serverInfo"), "the answer to initialize: {line}");
        writeln!(stdin, "{INITIALIZED}").unwrap();
        stdin.flush().unwrap();
        Run { child, stdin: Some(stdin), stdout, stderr, handshake, dir: dir.to_path_buf() }
    }

    fn stderr(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    /// Wait for `needle` on stderr, up to `limit`.
    fn wait_for_stderr(&self, needle: &str, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if self.stderr().contains(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    /// Close stdin, wait for the exit, and return everything the server wrote to stdout after the handshake.
    fn finish(mut self) -> String {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the server did not exit when its input ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut rest = String::new();
        self.stdout.read_to_string(&mut rest).unwrap();
        let _ = std::fs::remove_dir_all(&self.dir);
        rest
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("logseq-mcp-boot-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn config(api_url: &str, semantic: Option<&str>) -> String {
    match semantic {
        Some(endpoint) => format!(r#"{{"apiUrl": "{api_url}", "authToken": "t", "semantic": {{"endpoint": "{endpoint}", "model": "made-up-model", "dimension": 8}}}}"#),
        None => format!(r#"{{"apiUrl": "{api_url}", "authToken": "t"}}"#),
    }
}

/// Every line a server wrote to stdout is a JSON-RPC message.
fn assert_only_protocol(stdout: &str) {
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let value: serde_json::Value = serde_json::from_str(line).unwrap_or_else(|_| panic!("a line on stdout that is not JSON: {line}"));
        assert_eq!(value["jsonrpc"], "2.0", "{line}");
    }
}

/// How long the handshake takes with no `semantic` section, on this machine now: what the handshake with one is held against. A reconciler
/// that waited on a dead LogSeq or endpoint before answering would add its retry backoff (seconds), far over the margin.
const HANDSHAKE_MARGIN: Duration = Duration::from_millis(750);

fn baseline_handshake() -> Duration {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = scratch(&format!("baseline-{}", N.fetch_add(1, Ordering::SeqCst)));
    let logseq = Http::start(|_, _| "null".to_owned());
    let run = Run::start(&dir, &config(&logseq.url, None), &dir);
    let handshake = run.handshake;
    assert_only_protocol(&run.finish());
    handshake
}

#[test]
fn with_no_semantic_config_boot_starts_no_task_makes_no_call_and_writes_no_file() {
    let dir = scratch("off");
    let logseq = Http::start(|_, _| "null".to_owned());
    let run = Run::start(&dir, &config(&logseq.url, None), &dir);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(logseq.requests(), 0, "no call to LogSeq at boot");
    assert!(!dir.join("config").join("semantic-index.sqlite").exists());
    assert!(!run.stderr().contains("semantic"), "{}", run.stderr());
    assert_only_protocol(&run.finish());
}

#[test]
fn an_endpoint_off_this_machine_is_refused_at_boot_naming_the_field_and_not_its_value() {
    let dir = scratch("remote");
    let logseq = Http::start(|_, _| "null".to_owned());
    let run = Run::start(&dir, &config(&logseq.url, Some("http://user:secret@203.0.113.9:11434")), &dir);
    assert!(run.wait_for_stderr("`semantic.endpoint`", Duration::from_secs(10)), "stderr: {}", run.stderr());
    let stderr = run.stderr();
    assert!(!stderr.contains("203.0.113.9") && !stderr.contains("secret") && !stderr.contains("user:"), "the value is never printed: {stderr}");
    assert!(run.handshake < baseline_handshake() + HANDSHAKE_MARGIN, "{:?}", run.handshake);
    assert_eq!(logseq.requests(), 0, "refused before any request, to LogSeq or the endpoint");
    assert!(!dir.join("config").join("semantic-index.sqlite").exists());
    assert_only_protocol(&run.finish());
}

#[test]
fn the_index_is_not_made_inside_the_repository_the_server_was_started_in() {
    let dir = scratch("repo");
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let graph = dir.join("graph");
    std::fs::create_dir_all(&graph).unwrap();
    let graph_text = graph.to_string_lossy().into_owned();
    // LogSeq says where the graph is; the embedder lists its one model and has a stated dimension, so no embedding request is made.
    let logseq = Http::start(move |_, body| if body.contains("getCurrentGraph") { format!(r#"{{"name":"made up","path":{},"url":"x"}}"#, serde_json::json!(graph_text)) } else { "null".to_owned() });
    let embedder = Http::start(|line, _| if line.contains("/api/tags") { r#"{"models":[{"name":"made-up-model","model":"made-up-model","digest":"abc123"}]}"#.to_owned() } else { r#"{"embeddings":[]}"#.to_owned() });
    // The config file, and with it the index, is inside the repository the server starts in.
    let run = Run::start(&repo, &config(&logseq.url, Some(&embedder.url)), &repo);
    assert!(run.wait_for_stderr("the index must not be inside the repository or the graph directory", Duration::from_secs(10)), "stderr: {}", run.stderr());
    assert!(!repo.join("config").join("semantic-index.sqlite").exists(), "nothing was written in the repository");
    assert!(run.handshake < baseline_handshake() + HANDSHAKE_MARGIN, "the handshake was not delayed: {:?}", run.handshake);
    assert_only_protocol(&run.finish());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreachable_logseq_and_endpoint_never_delay_the_handshake_or_touch_stdout() {
    let dir = scratch("down");
    // Nothing listens on either port.
    let (dead_logseq, dead_endpoint) = {
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let b = TcpListener::bind("127.0.0.1:0").unwrap();
        (format!("http://{}", a.local_addr().unwrap()), format!("http://{}", b.local_addr().unwrap()))
    };
    let mut run = Run::start(&dir, &config(&dead_logseq, Some(&dead_endpoint)), &dir);
    assert!(run.handshake < baseline_handshake() + HANDSHAKE_MARGIN, "{:?}", run.handshake);
    std::thread::sleep(Duration::from_millis(500));
    assert!(run.child.try_wait().unwrap().is_none(), "the server keeps running while the reconciler waits for its services");
    assert_only_protocol(&run.finish());
}


// ---- a page that comes back under a new uuid (#801), in a real process ----

/// A made-up graph that answers as LogSeq does, for two pages whose names are on nobody's disk. `shift` is added to the pages' uuids: the same pages, with the
/// same names, file times and blocks, under other uuids.
fn two_pages_logseq(graph_dir: &str, shift: Arc<AtomicUsize>) -> impl Fn(&str, &str) -> String + Send + 'static {
    let graph_dir = graph_dir.to_owned();
    move |_, body| {
        let request: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
        let page_uuid = |id: usize| format!("00000000-0000-4000-8000-{:012}", id + shift.load(Ordering::SeqCst));
        let block_uuid = |id: usize| format!("00000000-0000-4000-8000-{:012}", 900 + id);
        let pull = |id: usize, name: &str| serde_json::json!({"id": id, "uuid": page_uuid(id), "name": name.to_lowercase(), "original-name": name, "journal?": false});
        let names = [(1usize, "Zebra Quasar Notes"), (2usize, "Orchid Harbor Notes")];
        if request["method"] == "logseq.App.getCurrentGraph" {
            return serde_json::json!({"name": "made up", "path": graph_dir, "url": "logseq_local_made_up"}).to_string();
        }
        let query = request["args"][0].as_str().unwrap_or("");
        if query.contains("file/last-modified-at") {
            serde_json::Value::Array(names.iter().map(|(id, name)| serde_json::json!([pull(*id, name), "2025-01-01T00:00:00.000Z"])).collect()).to_string()
        } else if query.starts_with("[:find ?p :where [?b :block/page ?p]") {
            serde_json::json!([[1], [2]]).to_string()
        } else if query.contains("(pull ?p [") {
            "[]".to_owned()
        } else if query.contains("(pull ?b [") {
            let rows: Vec<serde_json::Value> = names
                .iter()
                .map(|(id, _)| serde_json::json!([{"id": 10 + id, "uuid": block_uuid(*id), "content": format!("a sentence of page {id} about nothing in particular"), "parent": {"id": id}, "left": {"id": id}, "page": {"id": id}}]))
                .collect();
            serde_json::Value::Array(rows).to_string()
        } else {
            "null".to_owned()
        }
    }
}

#[test]
fn pages_that_come_back_under_new_uuids_are_moved_in_the_index_and_no_name_reaches_stderr() {
    let dir = scratch("rekey");
    let graph = dir.join("graph");
    std::fs::create_dir_all(&graph).unwrap();
    let shift = Arc::new(AtomicUsize::new(0));
    let logseq = Http::start(two_pages_logseq(&graph.to_string_lossy(), Arc::clone(&shift)));
    let embeds = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&embeds);
    let embedder = Http::start(move |line, body| {
        if line.contains("/api/tags") {
            return r#"{"models":[{"name":"made-up-model","model":"made-up-model","digest":"abc123"}]}"#.to_owned();
        }
        counted.fetch_add(1, Ordering::SeqCst);
        let request: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
        let n = request["input"].as_array().map_or(0, Vec::len);
        let vectors: Vec<Vec<f32>> = (0..n).map(|i| (0..8).map(|k| 1.0 + ((i + k) % 3) as f32).collect()).collect();
        serde_json::json!({"embeddings": vectors}).to_string()
    });
    let text = config(&logseq.url, Some(&embedder.url));

    // The first boot indexes the two pages.
    let mut first = Run::start(&dir, &text, &dir);
    assert!(first.wait_for_stderr("pass finished", Duration::from_secs(20)), "stderr: {}", first.stderr());
    let first_stderr = first.stderr();
    drop(first.stdin.take());
    first.child.wait().unwrap();
    assert!(embeds.load(Ordering::SeqCst) >= 1, "the first boot embedded the chunks");
    let embedded_by_first = embeds.load(Ordering::SeqCst);

    // The same pages come back under other uuids, as one edit elsewhere makes LogSeq do. The second boot moves them and embeds nothing.
    shift.store(500, Ordering::SeqCst);
    let second = Run::start(&dir, &text, &dir);
    assert!(second.wait_for_stderr("pass finished", Duration::from_secs(20)), "stderr: {}", second.stderr());
    let second_stderr = second.stderr();
    assert!(second_stderr.contains("2 page(s) came back under a new uuid"), "{second_stderr}");
    assert!(second_stderr.contains("2 unchanged (2 of them under a new uuid), 0 written, 0 removed"), "{second_stderr}");
    assert_eq!(embeds.load(Ordering::SeqCst), embedded_by_first, "the second boot embedded nothing");

    // The index holds the pages once each, under the new uuids, and keeps their names in the file only.
    let rows: Vec<(String, String)> = {
        let connection = rusqlite::Connection::open(dir.join("config").join("semantic-index.sqlite")).unwrap();
        connection.prepare("SELECT page_uuid, page_name FROM page ORDER BY page_uuid").unwrap().query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap()
    };
    assert_eq!(
        rows,
        vec![("00000000-0000-4000-8000-000000000501".to_owned(), "zebra quasar notes".to_owned()), ("00000000-0000-4000-8000-000000000502".to_owned(), "orchid harbor notes".to_owned())]
    );

    // Neither process said a page name: uuids and counts only (BR-0001, ADR-0004).
    for stderr in [first_stderr, second_stderr, second.stderr()] {
        let lower = stderr.to_lowercase();
        for word in ["zebra", "quasar", "orchid", "harbor"] {
            assert!(!lower.contains(word), "a page name reached stderr: {stderr}");
        }
    }
    assert_only_protocol(&second.finish());
}

// ---- memory pages are not embedded (#918), in a real process ----

#[test]
fn with_a_memory_section_the_index_the_server_builds_holds_no_memory_page() {
    let dir = scratch("memory");
    let graph = dir.join("graph");
    std::fs::create_dir_all(&graph).unwrap();
    let plain = two_pages_logseq(&graph.to_string_lossy(), Arc::default());
    // The first of the two made-up pages is a memory: under the namespace, and marked when the listing asks for properties
    let logseq = Http::start(move |line, body| {
        let answer = plain(line, body);
        if !body.contains("file/last-modified-at") {
            return answer;
        }
        let mut rows: serde_json::Value = serde_json::from_str(&answer).unwrap();
        rows[0][0]["name"] = serde_json::json!("agent/memories/zebra");
        if body.contains(":block/properties") {
            rows[0][0]["properties"] = serde_json::json!({"agent-memory": true});
        }
        rows.to_string()
    });
    let embedder = Http::start(|line, body| {
        if line.contains("/api/tags") {
            return r#"{"models":[{"name":"made-up-model","model":"made-up-model","digest":"abc123"}]}"#.to_owned();
        }
        let request: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
        let n = request["input"].as_array().map_or(0, Vec::len);
        serde_json::json!({"embeddings": vec![vec![1.0_f32; 8]; n]}).to_string()
    });
    let text = config(&logseq.url, Some(&embedder.url)).replacen('{', r#"{"memory": {}, "#, 1);

    let run = Run::start(&dir, &text, &dir);
    assert!(run.wait_for_stderr("pass finished", Duration::from_secs(20)), "stderr: {}", run.stderr());
    let names: Vec<String> = {
        let connection = rusqlite::Connection::open(dir.join("config").join("semantic-index.sqlite")).unwrap();
        connection.prepare("SELECT page_name FROM page ORDER BY page_name").unwrap().query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    };
    assert_eq!(names, ["orchid harbor notes"]);
    assert_only_protocol(&run.finish());
}
