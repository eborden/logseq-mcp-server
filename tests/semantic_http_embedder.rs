//! `HttpEmbedder` (#785, plan #781) against a stub HTTP server started inside each test: no Ollama, no model, no LogSeq.
//! Every text here is made up.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use logseq_mcp_server::semantic::config::SemanticConfig;
use logseq_mcp_server::semantic::embedder::{EmbedError, Embedder};
use logseq_mcp_server::semantic::http_embedder::{BatchOutcome, CONCURRENCY, HttpEmbedder, RetryPolicy, ensure_local_http};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ---- the stub server ----

/// What the stub saw of one request.
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    body: Value,
}

/// What the stub answers.
struct Answer {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: String,
    delay: Duration,
    /// Send no `Content-Length`: the body ends when the connection closes.
    no_length: bool,
    /// Hold the answer until the flag is set, however long that takes.
    gate: Option<Arc<AtomicBool>>,
}

fn answer(status: u16, body: &str) -> Answer {
    Answer { status, headers: Vec::new(), body: body.to_owned(), delay: Duration::ZERO, no_length: false, gate: None }
}

impl Answer {
    fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }
    fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
    fn without_length(mut self) -> Self {
        self.no_length = true;
        self
    }
    fn gated(mut self, gate: &Arc<AtomicBool>) -> Self {
        self.gate = Some(gate.clone());
        self
    }
}

struct Stub {
    endpoint: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    max_in_flight: Arc<AtomicUsize>,
    in_flight: Arc<AtomicUsize>,
}

impl Stub {
    /// Requests to `path`, in arrival order.
    fn to(&self, path: &str) -> Vec<Seen> {
        self.seen.lock().unwrap().iter().filter(|s| s.path == path).cloned().collect()
    }
}

/// Starts a stub on a free local port. `handler` gets each request and the count of earlier requests to the same path.
async fn stub(handler: impl Fn(&Seen, usize) -> Answer + Send + Sync + 'static) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::<Seen>::new()));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let in_flight_for_stub = in_flight.clone();
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let (seen_for_task, in_flight_for_task, max_for_task) = (seen.clone(), in_flight.clone(), max_in_flight.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            let (handler, seen, in_flight, max_in_flight) =
                (handler.clone(), seen_for_task.clone(), in_flight_for_task.clone(), max_for_task.clone());
            tokio::spawn(async move {
                let Some(request) = read_request(&mut socket).await else { return };
                let before = {
                    let mut all = seen.lock().unwrap();
                    let before = all.iter().filter(|s| s.path == request.path).count();
                    all.push(request.clone());
                    before
                };
                let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                max_in_flight.fetch_max(now, Ordering::SeqCst);
                let reply = handler(&request, before);
                tokio::time::sleep(reply.delay).await;
                if let Some(gate) = &reply.gate {
                    while !gate.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(2)).await;
                    }
                }
                in_flight.fetch_sub(1, Ordering::SeqCst);
                let length = if reply.no_length { String::new() } else { format!("Content-Length: {}\r\n", reply.body.len()) };
                let mut head = format!("HTTP/1.1 {} X\r\nContent-Type: application/json\r\n{length}Connection: close\r\n", reply.status);
                for (name, value) in &reply.headers {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                head.push_str("\r\n");
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(reply.body.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    Stub { endpoint, seen, max_in_flight, in_flight: in_flight_for_stub }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<Seen> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut first = head.lines().next()?.split_whitespace();
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    let length = head
        .lines()
        .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
        .unwrap_or(0);
    while buf.len() < head_end + length {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = serde_json::from_slice(&buf[head_end..head_end + length]).unwrap_or(Value::Null);
    Some(Seen { method, path, body })
}

// ---- helpers ----

const DIGEST: &str = "sha256-aaaa";

fn tags_ok(model: &str) -> Answer {
    answer(200, &json!({"models": [{"name": format!("{model}:latest"), "model": format!("{model}:latest"), "digest": DIGEST, "size": 1}]}).to_string())
}

/// A vector of `dimension` coordinates for each input, the first coordinate being the input's length so answers differ.
fn vectors_for(input: &Value, dimension: usize) -> Value {
    let rows: Vec<Value> = input
        .as_array()
        .unwrap()
        .iter()
        .map(|text| {
            let mut row = vec![0.0; dimension];
            row[0] = text.as_str().unwrap().len() as f64;
            json!(row)
        })
        .collect();
    json!({"model": "my-model", "embeddings": rows, "total_duration": 5, "load_duration": 1})
}

fn config(endpoint: &str) -> SemanticConfig {
    SemanticConfig {
        endpoint: endpoint.to_owned(),
        model: "my-model".to_owned(),
        dimension: NonZeroUsize::new(4).map(NonZeroUsize::get),
        query_prefix: "query: ".to_owned(),
        document_prefix: "doc: ".to_owned(),
        batch_size: 2,
        request_timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(2),
    }
}

/// A policy that retries fast, so a test does not wait on the production backoff.
fn quick(attempts: u32) -> RetryPolicy {
    RetryPolicy::new(attempts, Duration::from_millis(5), Duration::from_millis(20), Duration::from_secs(2))
}

/// The stub of a healthy endpoint with 4-dimension vectors.
async fn healthy() -> Stub {
    stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
    })
    .await
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

/// The message of a group that failed for good.
fn failed(outcome: &BatchOutcome) -> String {
    match outcome {
        BatchOutcome::Failed(error) => permanent(error.clone()),
        other => panic!("expected a failed group, got {other:?}"),
    }
}

fn permanent(error: EmbedError) -> String {
    match error {
        EmbedError::Permanent(message) => message,
        other => panic!("expected a permanent error, got {other:?}"),
    }
}

// ---- happy path and identity ----

#[tokio::test]
async fn embeds_documents_and_a_query_with_their_prefixes_and_reports_the_identity() {
    let stub = healthy().await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();

    let identity = embedder.identity();
    assert_eq!(identity.name, "my-model");
    assert_eq!(identity.digest, DIGEST);
    assert_eq!(identity.dimension.get(), 4);
    assert_eq!((identity.query_prefix.as_str(), identity.document_prefix.as_str()), ("query: ", "doc: "));

    let vectors = embedder.embed_documents(&texts(&["alice", "bob smith"])).await.unwrap();
    assert_eq!(vectors.len(), 2);
    assert_eq!(vectors[0], vec![10.0, 0.0, 0.0, 0.0]); // "doc: alice"
    assert_eq!(vectors[1], vec![14.0, 0.0, 0.0, 0.0]); // "doc: bob smith"
    let query = embedder.embed_query("project atlas").await.unwrap();
    assert_eq!(query, vec![20.0, 0.0, 0.0, 0.0]); // "query: project atlas"

    let calls = stub.to("/api/embed");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].method, "POST");
    assert_eq!(calls[0].body, json!({"model": "my-model", "input": ["doc: alice", "doc: bob smith"], "truncate": false}));
    assert_eq!(calls[1].body, json!({"model": "my-model", "input": ["query: project atlas"], "truncate": false}));
    // A known dimension needs no probe: only the two calls above embedded anything.
    let tags = stub.to("/api/tags");
    assert_eq!((tags.len(), tags[0].method.as_str()), (1, "GET"));
}

#[tokio::test]
async fn an_empty_list_of_texts_is_an_empty_answer_and_no_request() {
    let stub = healthy().await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    assert_eq!(embedder.embed_documents(&[]).await.unwrap(), Vec::<Vec<f32>>::new());
    assert!(stub.to("/api/embed").is_empty());
}

#[tokio::test]
async fn a_blank_text_is_refused_before_any_request_and_without_its_prefix_making_it_embeddable() {
    let stub = healthy().await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    let message = permanent(embedder.embed_documents(&texts(&["alice", "  \n"])).await.unwrap_err());
    assert_eq!(message, "text 1 is empty");
    assert_eq!(permanent(embedder.embed_query("").await.unwrap_err()), "the query text is empty");
    assert!(stub.to("/api/embed").is_empty());
}

#[tokio::test]
async fn an_unstated_dimension_is_learned_from_one_probe() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(200, &vectors_for(&request.body["input"], 6).to_string()),
    })
    .await;
    let mut cfg = config(&stub.endpoint);
    cfg.dimension = None;
    let embedder = HttpEmbedder::connect(&cfg).await.unwrap();
    assert_eq!(embedder.identity().dimension.get(), 6);
    let probes = stub.to("/api/embed");
    assert_eq!(probes.len(), 1);
    assert_eq!(probes[0].body["input"].as_array().unwrap().len(), 1);
    // The learned dimension is then enforced.
    assert_eq!(embedder.embed_documents(&texts(&["alice"])).await.unwrap()[0].len(), 6);
}

// ---- the digest ----

#[tokio::test]
async fn a_tagged_model_name_matches_itself_and_an_untagged_one_matches_latest() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => answer(
            200,
            &json!({"models": [
                {"name": "other:latest", "digest": "sha256-other"},
                {"name": "my-model:v2", "model": "my-model:v2", "digest": "sha256-v2"},
            ]})
            .to_string(),
        ),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
    })
    .await;
    let mut cfg = config(&stub.endpoint);
    cfg.model = "my-model:v2".to_owned();
    assert_eq!(HttpEmbedder::connect(&cfg).await.unwrap().identity().digest, "sha256-v2");
    cfg.model = "my-model".to_owned(); // only `my-model:v2` is listed, not `my-model:latest`
    assert!(permanent(HttpEmbedder::connect(&cfg).await.unwrap_err()).contains("does not list the configured model"));
}

#[tokio::test]
async fn the_current_digest_is_read_again_and_the_identity_keeps_the_one_read_at_connect() {
    // The model is pulled again after the connect, then removed, then the endpoint fails.
    let stub = stub(|request, before| match (request.path.as_str(), before) {
        ("/api/tags", 0) => tags_ok("my-model"),
        ("/api/tags", 1) => answer(200, &json!({"models": [{"name": "my-model:latest", "digest": "sha256-bbbb"}]}).to_string()),
        ("/api/tags", 2) => answer(200, &json!({"models": []}).to_string()),
        ("/api/tags", _) => answer(500, "{}"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
    })
    .await;
    let embedder = HttpEmbedder::connect_with(&config(&stub.endpoint), quick(2)).await.unwrap();
    assert_eq!(embedder.current_digest().await.unwrap(), "sha256-bbbb");
    assert_eq!(embedder.identity().digest, DIGEST);
    assert_eq!(stub.to("/api/tags").len(), 2, "one request a check");
    assert!(stub.to("/api/embed").is_empty(), "a check embeds nothing");
    assert!(permanent(embedder.current_digest().await.unwrap_err()).contains("does not list the configured model"));
    assert_eq!(embedder.current_digest().await.unwrap_err(), EmbedError::Transient("the endpoint answered 500".to_owned()));
    assert_eq!(stub.to("/api/tags").len(), 5, "the failed check took the policy's two attempts");
}

#[tokio::test]
async fn a_reconnect_takes_the_digest_it_is_given_and_probes_the_new_model_for_its_dimension() {
    // The model is replaced by one with longer vectors.
    let dimension = Arc::new(AtomicUsize::new(4));
    let serving = dimension.clone();
    let stub = stub(move |request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(200, &vectors_for(&request.body["input"], serving.load(Ordering::SeqCst)).to_string()),
    })
    .await;
    let mut learned = config(&stub.endpoint);
    learned.dimension = None;
    let first = HttpEmbedder::connect_with(&learned, quick(2)).await.unwrap();
    assert_eq!((first.identity().digest.as_str(), first.identity().dimension.get()), (DIGEST, 4));
    dimension.store(6, Ordering::SeqCst);
    let (tags, embeds) = (stub.to("/api/tags").len(), stub.to("/api/embed").len());
    let second = first.reconnect("sha256-pulled".to_owned()).await.unwrap();
    assert_eq!((second.identity().digest.as_str(), second.identity().dimension.get()), ("sha256-pulled", 6));
    assert_eq!((stub.to("/api/tags").len() - tags, stub.to("/api/embed").len() - embeds), (0, 1), "the digest is not read again; one probe");
    assert_eq!(first.identity().dimension.get(), 4, "the old value is as it was");
    assert_eq!(second.embed_query("made up").await.unwrap().len(), 6);

    let mut stated = config(&stub.endpoint);
    stated.dimension = Some(6);
    let configured = HttpEmbedder::connect_with(&stated, quick(2)).await.unwrap();
    let embeds = stub.to("/api/embed").len();
    let again = configured.reconnect("sha256-pulled".to_owned()).await.unwrap();
    assert_eq!((again.identity().dimension.get(), stub.to("/api/embed").len() - embeds), (6, 1), "a configured dimension is checked too");

    // A new model of another length than the configured one is refused here, before an index is emptied for it.
    dimension.store(8, Ordering::SeqCst);
    let message = permanent(configured.reconnect("sha256-pulled-again".to_owned()).await.unwrap_err());
    assert!(message.contains("length 8, expected 6 (`semantic.dimension`)"), "{message}");
}

#[tokio::test]
async fn a_reconnect_whose_probe_fails_is_an_error_and_an_embedder_made_from_an_identity_asks_nothing() {
    let stub = stub(|request, before| match (request.path.as_str(), before) {
        ("/api/tags", _) => tags_ok("my-model"),
        (_, 0) => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
        _ => answer(500, "{}"),
    })
    .await;
    let mut learned = config(&stub.endpoint);
    learned.dimension = None;
    let first = HttpEmbedder::connect_with(&learned, quick(2)).await.unwrap();
    assert_eq!(first.reconnect("sha256-pulled".to_owned()).await.unwrap_err(), EmbedError::Transient("the endpoint answered 500".to_owned()));

    let seen = stub.seen.lock().unwrap().len();
    let made = HttpEmbedder::with_identity(&learned, quick(2), first.identity()).unwrap();
    assert_eq!((made.identity(), stub.seen.lock().unwrap().len()), (first.identity(), seen));
    assert!(HttpEmbedder::with_identity(&config("https://example.invalid"), quick(2), first.identity()).is_err(), "the endpoint is still checked");
}

#[tokio::test]
async fn a_server_with_no_tags_call_has_no_digest() {
    // 404 (no such route) and 405 (the route does not take GET) both mean the server offers no digest.
    for status in [404u16, 405] {
        let stub = stub(move |request, _| match request.path.as_str() {
            "/api/tags" => answer(status, "{}"),
            _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
        })
        .await;
        let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
        assert_eq!(embedder.identity().digest, "", "{status}");
        assert_eq!(stub.to("/api/tags").len(), 1, "{status}: not retried");
        assert_eq!(embedder.current_digest().await.unwrap(), "", "{status}: still none, so not a change");
    }
    // Any other client error is not "no digest": it fails the connection.
    let refused = stub(|_, _| answer(403, "{}")).await;
    let message = permanent(HttpEmbedder::connect_with(&config(&refused.endpoint), quick(2)).await.unwrap_err());
    assert_eq!(message, "reading the model's digest was refused with status 403");
}

#[tokio::test]
async fn an_oversized_tags_answer_is_refused_with_or_without_a_length() {
    let pad = "x".repeat(5 * 1024 * 1024); // the bound is 4 MiB
    let body = format!(r#"{{"models":[],"pad":"{pad}"}}"#);
    for without_length in [false, true] {
        let body = body.clone();
        let stub = stub(move |_, _| {
            let a = answer(200, &body);
            if without_length { a.without_length() } else { a }
        })
        .await;
        let message = permanent(HttpEmbedder::connect_with(&config(&stub.endpoint), quick(1)).await.unwrap_err());
        assert!(message.contains("larger than any valid answer"), "{without_length}: {message}");
    }
}

#[tokio::test]
async fn a_failure_to_read_the_digest_is_an_error_not_an_empty_digest() {
    // A server error, after the retries.
    let broken = stub(|_, _| answer(500, "{}")).await;
    let error = HttpEmbedder::connect_with(&config(&broken.endpoint), quick(2)).await.unwrap_err();
    assert!(matches!(error, EmbedError::Transient(_)), "{error:?}");
    assert_eq!(broken.to("/api/tags").len(), 2);
    // An answer of the wrong shape, and one with a wrong type.
    for body in [r#"{"nope":1}"#, r#"{"models":"x"}"#, r#"{"models":[{"name":"my-model:latest","digest":7}]}"#, "not json"] {
        let odd = stub(move |_, _| answer(200, body)).await;
        let message = permanent(HttpEmbedder::connect_with(&config(&odd.endpoint), quick(1)).await.unwrap_err());
        assert!(message.contains("model list is not the expected JSON"), "{body}: {message}");
    }
    // Nothing listed for this model.
    let empty = stub(|_, _| answer(200, r#"{"models":[]}"#)).await;
    assert!(permanent(HttpEmbedder::connect(&config(&empty.endpoint)).await.unwrap_err()).contains("does not list"));
}

// ---- the answer is typed ----

#[tokio::test]
async fn a_vector_of_the_wrong_dimension_is_a_permanent_error_naming_the_lengths() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(200, &vectors_for(&request.body["input"], 3).to_string()),
    })
    .await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    let message = permanent(embedder.embed_query("alice").await.unwrap_err());
    assert_eq!(message, "the endpoint returned a vector of length 3, expected 4");
    assert_eq!(stub.to("/api/embed").len(), 1, "a permanent error is not retried");
}

#[tokio::test]
async fn a_short_or_long_answer_is_a_permanent_error_naming_the_counts() {
    for returned in [1usize, 3] {
        let stub = stub(move |request, _| match request.path.as_str() {
            "/api/tags" => tags_ok("my-model"),
            _ => {
                let mut v = vectors_for(&request.body["input"], 4);
                let rows = v["embeddings"].as_array_mut().unwrap();
                rows.resize(returned, json!([1.0, 0.0, 0.0, 0.0]));
                answer(200, &v.to_string())
            }
        })
        .await;
        let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
        let message = permanent(embedder.embed_documents(&texts(&["alice", "bob"])).await.unwrap_err());
        assert_eq!(message, format!("the endpoint returned {returned} vectors for 2 texts"));
    }
}

#[tokio::test]
async fn malformed_wrong_typed_or_non_finite_answers_are_permanent_and_unknown_fields_are_ignored() {
    for body in [
        "not json",
        "",
        r#"{"embeddings":"x"}"#,
        r#"{"embeddings":[["a","b","c","d"]]}"#,
        r#"{"embeddings":[[1,2,3,4]],"x":"#,
        r#"{"model":"m"}"#,
        r#"{"embeddings":[[1,2,3,1e999]]}"#,
    ] {
        let stub = stub(move |request, _| match request.path.as_str() {
            "/api/tags" => tags_ok("my-model"),
            _ => answer(200, body),
        })
        .await;
        let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
        let error = embedder.embed_query("alice").await.unwrap_err();
        assert!(matches!(error, EmbedError::Permanent(_)), "{body}: {error:?}");
        assert_eq!(stub.to("/api/embed").len(), 1, "{body}: not retried");
    }
    // Unknown fields are ignored (the helper's answer has `model` and timings).
    let stub = healthy().await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    assert!(embedder.embed_query("alice").await.is_ok());
}

#[tokio::test]
async fn an_answer_far_larger_than_any_valid_one_is_refused() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        // 1 text, 4 coordinates: the bound is about 64 KiB.
        _ => answer(200, &format!(r#"{{"embeddings":[[1,2,3,4]],"pad":"{}"}}"#, "x".repeat(200_000))),
    })
    .await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    assert!(permanent(embedder.embed_query("alice").await.unwrap_err()).contains("larger than any valid answer"));
    assert_eq!(stub.to("/api/embed").len(), 1, "an oversized answer is not retried");
}

#[tokio::test]
async fn an_answer_with_no_length_is_cut_off_at_the_bound_while_it_is_read() {
    // No `Content-Length`, so the precheck cannot refuse it: only the running count in the read loop can.
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(200, &format!(r#"{{"embeddings":[[1,2,3,4]],"pad":"{}"}}"#, "x".repeat(200_000))).without_length(),
    })
    .await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    assert!(permanent(embedder.embed_query("alice").await.unwrap_err()).contains("larger than any valid answer"));
    assert_eq!(stub.to("/api/embed").len(), 1, "not retried");
    // A valid answer without a length is read to its end.
    let fine = stub_without_length_ok().await;
    let embedder = HttpEmbedder::connect(&config(&fine.endpoint)).await.unwrap();
    assert_eq!(embedder.embed_query("alice").await.unwrap(), vec![12.0, 0.0, 0.0, 0.0]);
}

async fn stub_without_length_ok() -> Stub {
    stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()).without_length(),
    })
    .await
}

#[tokio::test]
async fn a_client_error_is_permanent_and_never_echoes_the_body_or_the_text() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(400, r#"{"error":"bad input: secret page text"}"#),
    })
    .await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    let message = permanent(embedder.embed_query("secret page text").await.unwrap_err());
    assert_eq!(
        message,
        "the embedding request was refused with status 400 (an input longer than the model's context is refused, not cut; 1 in the request, the longest 23 bytes)"
    );
    assert!(!message.contains("secret"), "{message}");
    assert_eq!(stub.to("/api/embed").len(), 1);
}

#[tokio::test]
async fn an_over_long_input_is_an_error_naming_lengths_never_a_silent_cut() {
    // Ollama answers 400 `the input length exceeds the context length` when `truncate` is false and the input is too long.
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(400, r#"{"error":"the input length exceeds the context length"}"#),
    })
    .await;
    let embedder = HttpEmbedder::connect_with(&config(&stub.endpoint), quick(4)).await.unwrap();
    let long = "x".repeat(5000);
    let message = permanent(embedder.embed_documents(&[long.clone(), "alice".to_owned()]).await.unwrap_err());
    assert_eq!(
        message,
        "the embedding request was refused with status 400 (an input longer than the model's context is refused, not cut; 2 in the request, the longest 5005 bytes)"
    );
    assert!(!message.contains(&long) && !message.contains("context length"), "{message}");
    // The request asked for no truncation, and a permanent error is not retried.
    let calls = stub.to("/api/embed");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].body["truncate"], json!(false));
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let other = healthy().await;
    let target = format!("{}/api/embed", other.endpoint);
    let stub = stub(move |request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(307, "").header("Location", &target),
    })
    .await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    assert_eq!(permanent(embedder.embed_query("alice").await.unwrap_err()), "the embedding request was refused with status 307");
    assert!(other.to("/api/embed").is_empty());
}

// ---- timeouts and retries ----

#[tokio::test]
async fn a_request_that_takes_too_long_times_out_is_retried_within_the_budget_and_is_transient() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(200, "{}").delayed(Duration::from_secs(3)),
    })
    .await;
    let mut cfg = config(&stub.endpoint);
    cfg.request_timeout = Duration::from_millis(150);
    let embedder = HttpEmbedder::connect_with(&cfg, quick(2)).await.unwrap();
    let started = Instant::now();
    let error = embedder.embed_query("alice").await.unwrap_err();
    assert_eq!(error, EmbedError::Transient("the request timed out".to_owned()));
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    assert_eq!(stub.to("/api/embed").len(), 2);
}

#[tokio::test]
async fn a_refused_connection_is_transient() {
    // Port 1 is privileged and never bound.
    let dead = HttpEmbedder::connect_with(&config("http://127.0.0.1:1"), quick(1)).await.unwrap_err();
    assert!(matches!(&dead, EmbedError::Transient(m) if m.contains("connection failed")), "{dead:?}");
}

#[tokio::test]
async fn a_408_is_retried_like_a_timeout() {
    let stub = stub(|request, before| match (request.path.as_str(), before) {
        ("/api/tags", _) => tags_ok("my-model"),
        (_, 0) => answer(408, "{}"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
    })
    .await;
    let embedder = HttpEmbedder::connect_with(&config(&stub.endpoint), quick(3)).await.unwrap();
    assert!(embedder.embed_query("alice").await.is_ok());
    assert_eq!(stub.to("/api/embed").len(), 2);
    // And when it never ends, it is transient after the attempts allowed.
    let stuck = stub_always(408).await;
    let embedder = HttpEmbedder::connect_with(&config(&stuck.endpoint), quick(2)).await.unwrap();
    assert_eq!(embedder.embed_query("alice").await.unwrap_err(), EmbedError::Transient("the endpoint answered 408".to_owned()));
    assert_eq!(stuck.to("/api/embed").len(), 2);
}

/// A stub whose `/api/tags` is fine and whose `/api/embed` always answers `status` with an empty object.
async fn stub_always(status: u16) -> Stub {
    stub(move |request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(status, "{}"),
    })
    .await
}

#[tokio::test]
async fn a_429_with_retry_after_waits_that_long_and_then_succeeds() {
    let stub = stub(|request, before| match (request.path.as_str(), before) {
        ("/api/tags", _) => tags_ok("my-model"),
        (_, 0) => answer(429, "{}").header("Retry-After", "1"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
    })
    .await;
    let embedder = HttpEmbedder::connect_with(&config(&stub.endpoint), quick(3)).await.unwrap();
    let started = Instant::now();
    assert!(embedder.embed_query("alice").await.is_ok());
    assert!(started.elapsed() >= Duration::from_secs(1), "{:?}", started.elapsed());
    assert_eq!(stub.to("/api/embed").len(), 2);
}

#[tokio::test]
async fn a_429_that_never_ends_returns_rate_limited_with_what_the_endpoint_asked() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(429, "{}").header("Retry-After", "0"),
    })
    .await;
    let embedder = HttpEmbedder::connect_with(&config(&stub.endpoint), quick(3)).await.unwrap();
    let error = embedder.embed_query("alice").await.unwrap_err();
    assert_eq!(error, EmbedError::RateLimited { retry_after: Some(Duration::ZERO) });
    assert_eq!(stub.to("/api/embed").len(), 3);
}

#[tokio::test]
async fn a_retry_after_longer_than_the_policy_allows_is_returned_at_once() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(429, "{}").header("Retry-After", "600"),
    })
    .await;
    let embedder = HttpEmbedder::connect_with(&config(&stub.endpoint), quick(5)).await.unwrap();
    let started = Instant::now();
    let error = embedder.embed_query("alice").await.unwrap_err();
    assert_eq!(error, EmbedError::RateLimited { retry_after: Some(Duration::from_secs(600)) });
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(stub.to("/api/embed").len(), 1);
}

#[tokio::test]
async fn a_429_without_retry_after_backs_off_and_an_unreadable_one_is_ignored() {
    for header in [None, Some("Wed, 21 Oct 2026 07:28:00 GMT")] {
        let stub = stub(move |request, before| match (request.path.as_str(), before) {
            ("/api/tags", _) => tags_ok("my-model"),
            (_, 0) => {
                let a = answer(429, "{}");
                match header {
                    Some(h) => a.header("Retry-After", h),
                    None => a,
                }
            }
            _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
        })
        .await;
        let embedder = HttpEmbedder::connect_with(&config(&stub.endpoint), quick(2)).await.unwrap();
        assert!(embedder.embed_query("alice").await.is_ok());
        assert_eq!(stub.to("/api/embed").len(), 2);
    }
}

#[tokio::test]
async fn a_5xx_is_retried_with_backoff_until_it_succeeds() {
    let stub = stub(|request, before| match (request.path.as_str(), before) {
        ("/api/tags", _) => tags_ok("my-model"),
        (_, 0) => answer(503, "{}"),
        (_, 1) => answer(500, "{}"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
    })
    .await;
    let embedder = HttpEmbedder::connect_with(&config(&stub.endpoint), quick(4)).await.unwrap();
    assert!(embedder.embed_query("alice").await.is_ok());
    assert_eq!(stub.to("/api/embed").len(), 3);
}

#[tokio::test]
async fn a_5xx_that_never_ends_is_transient_after_exactly_the_attempts_allowed() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(502, "{}"),
    })
    .await;
    let embedder = HttpEmbedder::connect_with(&config(&stub.endpoint), quick(3)).await.unwrap();
    assert_eq!(embedder.embed_query("alice").await.unwrap_err(), EmbedError::Transient("the endpoint answered 502".to_owned()));
    assert_eq!(stub.to("/api/embed").len(), 3);
}

#[test]
fn the_retry_policy_is_bounded_and_its_backoff_stays_in_range() {
    assert_eq!(RetryPolicy::new(0, Duration::ZERO, Duration::ZERO, Duration::ZERO).max_attempts(), 1);
    assert_eq!(RetryPolicy::new(1000, Duration::ZERO, Duration::ZERO, Duration::ZERO).max_attempts(), RetryPolicy::MAX_ATTEMPTS);
    assert_eq!(RetryPolicy::default().max_attempts(), 4);
}

// ---- batches and concurrency ----

#[tokio::test]
async fn texts_go_in_batches_of_the_configured_size_in_order() {
    let stub = healthy().await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    let all = texts(&["a", "bb", "ccc", "dddd", "eeeee"]);
    let vectors = embedder.embed_documents(&all).await.unwrap();
    assert_eq!(vectors.iter().map(|v| v[0]).collect::<Vec<_>>(), vec![6.0, 7.0, 8.0, 9.0, 10.0]); // "doc: " is 5 bytes
    let sizes: Vec<usize> = stub.to("/api/embed").iter().map(|s| s.body["input"].as_array().unwrap().len()).collect();
    let mut sorted = sizes.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, vec![1, 2, 2]);
}

#[tokio::test]
async fn a_permanent_failure_in_one_batch_does_not_hide_the_others() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ if request.body["input"].to_string().contains("poison") => answer(400, "{}"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
    })
    .await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    let all = texts(&["a", "b", "poison", "d", "e"]);
    let answers = embedder.embed_batches(&all).await;
    assert_eq!(answers.len(), 3);
    assert!(matches!(&answers[0], BatchOutcome::Embedded(v) if v.len() == 2));
    assert!(failed(&answers[1]).starts_with("the embedding request was refused with status 400"));
    assert!(matches!(&answers[2], BatchOutcome::Embedded(v) if v.len() == 1));
    // The trait method reports the failure.
    assert!(embedder.embed_documents(&all).await.is_err());
}

#[tokio::test]
async fn a_blank_text_fails_only_its_own_batch() {
    let stub = healthy().await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    let answers = embedder.embed_batches(&texts(&["a", "b", " ", "d"])).await;
    assert!(matches!(answers[0], BatchOutcome::Embedded(_)));
    // The index is the position in the caller's list, not in the group.
    assert_eq!(failed(&answers[1]), "text 2 is empty");
    assert!(matches!(answers[1], BatchOutcome::Failed(_)));
}

#[tokio::test]
async fn at_most_the_fixed_number_of_requests_are_in_flight() {
    // Every embedding answer is held until the test opens the gate, so the count is read while requests are held, not
    // inferred from timing: the test waits for the second request to arrive, never for a delay to overlap.
    let gate = Arc::new(AtomicBool::new(false));
    let held = gate.clone();
    let stub = stub(move |request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()).gated(&held),
    })
    .await;
    let mut cfg = config(&stub.endpoint);
    cfg.batch_size = 1;
    let embedder = HttpEmbedder::connect(&cfg).await.unwrap();
    let many: Vec<String> = (0..7).map(|i| format!("text {i}")).collect();
    let watch = async {
        assert!(wait_until(|| stub.in_flight.load(Ordering::SeqCst) == CONCURRENCY).await, "{CONCURRENCY} requests never arrived");
        // Both are held. A third would arrive within this pause if the embedder allowed it (a miss here can only hide a bug, never fail).
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(stub.in_flight.load(Ordering::SeqCst), CONCURRENCY);
        assert_eq!(stub.to("/api/embed").len(), CONCURRENCY);
        gate.store(true, Ordering::SeqCst);
    };
    let (vectors, ()) = tokio::join!(embedder.embed_documents(&many), watch);
    assert_eq!(vectors.unwrap().len(), 7);
    assert_eq!(stub.to("/api/embed").len(), 7);
    // /api/tags was answered before, with nothing else in flight, so the maximum is the embedding requests'.
    assert_eq!(stub.max_in_flight.load(Ordering::SeqCst), CONCURRENCY);
}

/// Polls `condition` for up to 10 s.
async fn wait_until(condition: impl Fn() -> bool) -> bool {
    for _ in 0..2000 {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

#[tokio::test]
async fn a_slow_group_does_not_hold_up_the_groups_after_it() {
    // A sliding window: with a fixed window of 2, groups 2 and 3 would wait for the held group 0.
    let gate = Arc::new(AtomicBool::new(false));
    let held = gate.clone();
    let stub = stub(move |request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ if request.body["input"].to_string().contains("slow") => answer(200, &vectors_for(&request.body["input"], 4).to_string()).gated(&held),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
    })
    .await;
    let mut cfg = config(&stub.endpoint);
    cfg.batch_size = 1;
    let embedder = HttpEmbedder::connect(&cfg).await.unwrap();
    let watch = async {
        let reached = wait_until(|| stub.to("/api/embed").len() == 4).await;
        gate.store(true, Ordering::SeqCst); // open it either way, so a failure is an assertion, not a hang
        assert!(reached, "the groups behind the held one were not started");
    };
    let all = texts(&["slow", "b", "c", "d"]);
    let (vectors, ()) = tokio::join!(embedder.embed_documents(&all), watch);
    assert_eq!(vectors.unwrap().iter().map(|v| v[0]).collect::<Vec<_>>(), vec![9.0, 6.0, 6.0, 6.0]); // in the order of the texts
}

// ---- a dead endpoint costs one retry sequence per request in flight, not one per batch ----

fn many_texts(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("text {i}")).collect()
}

#[tokio::test]
async fn a_dead_endpoint_stops_the_run_after_the_first_retry_sequences() {
    let stub = stub_always(503).await;
    let mut cfg = config(&stub.endpoint);
    cfg.batch_size = 1;
    let embedder = HttpEmbedder::connect_with(&cfg, quick(3)).await.unwrap();

    let error = embedder.embed_documents(&many_texts(10)).await.unwrap_err();
    assert_eq!(error, EmbedError::Transient("the endpoint answered 503".to_owned()));
    // 10 batches would be 30 requests. Only the CONCURRENCY batches in flight when it failed made their 3 attempts.
    assert_eq!(stub.to("/api/embed").len(), CONCURRENCY * 3);

    // embed_batches says which batches were sent and failed, and which were never sent. None is a success.
    let before = stub.to("/api/embed").len();
    let outcomes = embedder.embed_batches(&many_texts(10)).await;
    assert_eq!(outcomes.len(), 10);
    for outcome in &outcomes[..CONCURRENCY] {
        assert_eq!(outcome, &BatchOutcome::Failed(EmbedError::Transient("the endpoint answered 503".to_owned())));
    }
    assert!(outcomes[CONCURRENCY..].iter().all(|outcome| *outcome == BatchOutcome::NotAttempted), "{outcomes:?}");
    assert_eq!(stub.to("/api/embed").len() - before, CONCURRENCY * 3);
}

#[tokio::test]
async fn a_rate_limit_that_outlasts_the_retries_stops_the_run_too() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(429, "{}").header("Retry-After", "0"),
    })
    .await;
    let mut cfg = config(&stub.endpoint);
    cfg.batch_size = 1;
    let embedder = HttpEmbedder::connect_with(&cfg, quick(2)).await.unwrap();
    let error = embedder.embed_documents(&many_texts(10)).await.unwrap_err();
    assert_eq!(error, EmbedError::RateLimited { retry_after: Some(Duration::ZERO) });
    assert_eq!(stub.to("/api/embed").len(), CONCURRENCY * 2);
}

#[tokio::test]
async fn a_permanent_failure_stops_embed_documents_but_not_embed_batches() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(404, "{}"), // an unknown model: every batch would fail the same way
    })
    .await;
    let mut cfg = config(&stub.endpoint);
    cfg.batch_size = 1;
    let embedder = HttpEmbedder::connect_with(&cfg, quick(3)).await.unwrap();

    let message = permanent(embedder.embed_documents(&many_texts(10)).await.unwrap_err());
    assert_eq!(message, "the embedding request was refused with status 404");
    // Not retried, and not repeated for the other 8 batches.
    assert_eq!(stub.to("/api/embed").len(), CONCURRENCY);

    // embed_batches keeps going past a permanent failure: it may be that batch's text alone (see the poison test).
    let before = stub.to("/api/embed").len();
    let outcomes = embedder.embed_batches(&many_texts(10)).await;
    assert!(outcomes.iter().all(|outcome| matches!(outcome, BatchOutcome::Failed(EmbedError::Permanent(_)))), "{outcomes:?}");
    assert_eq!(stub.to("/api/embed").len() - before, 10);
}

// ---- the endpoint ----

#[test]
fn only_plain_http_on_this_machine_is_accepted() {
    for ok in ["http://localhost:11434", "http://LOCALHOST", "http://127.0.0.1:11434", "http://127.9.9.9", "http://[::1]:11434", "http://user:pw@localhost:1"] {
        assert!(ensure_local_http(ok).is_ok(), "{ok}");
    }
    for refused in [
        "https://localhost:11434",
        "http://example.com:11434",
        "http://192.168.1.20:11434",
        "http://0.0.0.0:11434",
        "http://localhost.example.com",
        "http://[2001:db8::1]",
        "ftp://localhost",
        "localhost:11434",
        "",
    ] {
        let message = permanent(ensure_local_http(refused).unwrap_err());
        assert!(message.contains("plain http on this machine"), "{refused}: {message}");
        assert!(refused.is_empty() || !message.contains(refused), "the message must not repeat the endpoint: {message}");
    }
}

#[test]
fn host_tricks_that_look_local_are_refused() {
    for refused in [
        // An IPv4-mapped IPv6 address: refused because `Ipv6Addr::is_loopback` is `::1` only. That is the intent: only the
        // two plain loopback spellings are accepted for IPv6.
        "http://[::ffff:127.0.0.1]:11434",
        // A name that starts like an address, and an address that is only userinfo of another host.
        "http://127.0.0.1.evil.example",
        "http://127.0.0.1@evil.example",
        "http://127.0.0.1:11434@evil.example",
        // A name that merely contains or ends in localhost. `localhost.` (the root-dot form) is refused too, as a
        // different name than `localhost`.
        "http://localhost.",
        "http://foo.localhost",
        "http://localhost.evil.example",
        "http://localhost%2eevil.com",
        "http://localhost%2e",
    ] {
        let message = permanent(ensure_local_http(refused).unwrap_err());
        assert!(message.contains("plain http on this machine"), "{refused}: {message}");
    }
}

#[test]
fn loopback_addresses_in_other_spellings_are_accepted_because_the_url_parser_makes_them_127_0_0_1() {
    // The host is checked as parsed: the URL parser rewrites each of these to the address that the connection then uses
    // (the test below connects through one), so none reaches a remote machine.
    for ok in [
        "http://evil.example@127.0.0.1:11434", // `evil.example` is userinfo; the host is loopback
        "http://2130706433:11434",             // 127.0.0.1 as one integer
        "http://0x7f.0.0.1:11434",             // hexadecimal
        "http://127.1:11434",                  // short form
        "http://[::1]:11434",
        "http://[0:0:0:0:0:0:0:1]:11434",
    ] {
        assert!(ensure_local_http(ok).is_ok(), "{ok}");
    }
}

#[tokio::test]
async fn an_accepted_alternative_spelling_connects_to_loopback() {
    let stub = healthy().await;
    let port = stub.endpoint.rsplit(':').next().unwrap();
    for spelling in ["127.1", "2130706433", "0x7f.0.0.1"] {
        let embedder = HttpEmbedder::connect(&config(&format!("http://{spelling}:{port}"))).await.unwrap();
        assert_eq!(embedder.embed_query("alice").await.unwrap().len(), 4, "{spelling}");
    }
}

#[tokio::test]
async fn a_remote_endpoint_is_refused_before_any_request() {
    let message = permanent(HttpEmbedder::connect(&config("http://192.0.2.1:11434")).await.unwrap_err());
    assert!(message.contains("plain http on this machine"), "{message}");
}

#[tokio::test]
async fn debug_never_shows_the_endpoint_or_its_userinfo() {
    let stub = healthy().await;
    let with_userinfo = stub.endpoint.replace("http://", "http://alice:hunter2@");
    let embedder = HttpEmbedder::connect(&config(&with_userinfo)).await.unwrap();
    let shown = format!("{embedder:?}");
    assert!(!shown.contains("hunter2") && !shown.contains("alice") && !shown.contains("127.0.0.1"), "{shown}");
}

#[tokio::test]
async fn an_error_never_contains_the_endpoint_userinfo_or_text() {
    let with_userinfo = "http://alice:hunter2@127.0.0.1:1";
    let error = HttpEmbedder::connect_with(&config(with_userinfo), quick(1)).await.unwrap_err();
    let shown = error.to_string();
    assert!(!shown.contains("hunter2") && !shown.contains("127.0.0.1"), "{shown}");
}
