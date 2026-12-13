//! `HttpEmbedder` (#785, plan #781) against a stub HTTP server started inside each test: no Ollama, no model, no LogSeq.
//! Every text here is made up.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use logseq_mcp_server::semantic::config::SemanticConfig;
use logseq_mcp_server::semantic::embedder::{EmbedError, Embedder};
use logseq_mcp_server::semantic::http_embedder::{CONCURRENCY, HttpEmbedder, RetryPolicy, ensure_local_http};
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
}

fn answer(status: u16, body: &str) -> Answer {
    Answer { status, headers: Vec::new(), body: body.to_owned(), delay: Duration::ZERO }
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
}

struct Stub {
    endpoint: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    max_in_flight: Arc<AtomicUsize>,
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
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let (seen_for_task, in_flight_for_task, max_for_task) = (seen.clone(), in_flight, max_in_flight.clone());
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
                in_flight.fetch_sub(1, Ordering::SeqCst);
                let mut head = format!("HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n", reply.status, reply.body.len());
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
    Stub { endpoint, seen, max_in_flight }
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
    assert_eq!(calls[0].body, json!({"model": "my-model", "input": ["doc: alice", "doc: bob smith"]}));
    assert_eq!(calls[1].body, json!({"model": "my-model", "input": ["query: project atlas"]}));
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
async fn a_server_with_no_tags_call_has_no_digest() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => answer(404, "{}"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()),
    })
    .await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    assert_eq!(embedder.identity().digest, "");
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
    assert_eq!(message, "the embedding request was refused with status 400");
    assert_eq!(stub.to("/api/embed").len(), 1);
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
    assert_eq!(answers[0].as_ref().unwrap().len(), 2);
    assert_eq!(permanent(answers[1].clone().unwrap_err()), "the embedding request was refused with status 400");
    assert_eq!(answers[2].as_ref().unwrap().len(), 1);
    // The trait method reports the failure.
    assert!(embedder.embed_documents(&all).await.is_err());
}

#[tokio::test]
async fn a_blank_text_fails_only_its_own_batch() {
    let stub = healthy().await;
    let embedder = HttpEmbedder::connect(&config(&stub.endpoint)).await.unwrap();
    let answers = embedder.embed_batches(&texts(&["a", "b", " ", "d"])).await;
    assert!(answers[0].is_ok());
    assert_eq!(permanent(answers[1].clone().unwrap_err()), "text 0 is empty");
}

#[tokio::test]
async fn at_most_the_fixed_number_of_requests_are_in_flight() {
    let stub = stub(|request, _| match request.path.as_str() {
        "/api/tags" => tags_ok("my-model"),
        _ => answer(200, &vectors_for(&request.body["input"], 4).to_string()).delayed(Duration::from_millis(100)),
    })
    .await;
    let mut cfg = config(&stub.endpoint);
    cfg.batch_size = 1;
    let embedder = HttpEmbedder::connect(&cfg).await.unwrap();
    let many: Vec<String> = (0..7).map(|i| format!("text {i}")).collect();
    assert_eq!(embedder.embed_documents(&many).await.unwrap().len(), 7);
    assert_eq!(stub.to("/api/embed").len(), 7);
    // /api/tags was answered before, with nothing else in flight, so the maximum is the embedding requests'.
    assert_eq!(stub.max_in_flight.load(Ordering::SeqCst), CONCURRENCY);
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
