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

