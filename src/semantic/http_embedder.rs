//! [`HttpEmbedder`]: the [`Embedder`] for an Ollama-compatible endpoint (`POST /api/embed`), plain HTTP on this machine.
//!
//! What it promises, and where each promise is kept:
//! - **Plain HTTP on this machine only.** `reqwest` is built without TLS and the endpoint receives graph text, so
//!   [`ensure_local_http`] refuses `https` and any host that is not `localhost` or a loopback address, before the
//!   first request (ADR-0040 point 8). No proxy is used, whatever the environment says, and a redirect is never
//!   followed: either could carry the text somewhere else.
//! - **The answer is parsed into typed vectors before any use.** [`EmbedResponse`] ignores unknown fields and
//!   rejects wrong types; the count and every length are then checked against what was asked and the identity's
//!   dimension, and a mismatch is [`EmbedError::Permanent`] naming the counts, never a text.
//! - **Every call is bounded.** A connect timeout and a request timeout on every request, at most
//!   [`RetryPolicy::max_attempts`] attempts, exponential backoff with jitter between them, `Retry-After`
//!   honoured up to [`RetryPolicy::max_retry_after`] (a longer ask is returned as [`EmbedError::RateLimited`] at
//!   once, not slept through), a response body read up to a size bound, and at most [`CONCURRENCY`] requests in flight. A run of batches stops
//!   starting new ones once the endpoint has failed past its retries, so a dead endpoint costs one retry sequence per request in
//!   flight, not one per batch. `truncate` is sent as `false`: an input longer than the model's context is an error, never a silent cut.
//! - **No text, endpoint or credential in an error or a log line.** Errors are fixed text, status codes and
//!   counts. This module writes nothing to stdout or stderr.
//!
//! The model's digest comes from `GET /api/tags` (ADR-0040 point 3). A server that answers `404` or `405` there offers
//! no digest, and the identity's digest is empty (the manifest records none). Any other failure to read it, or an
//! answer that does not list the model, makes [`HttpEmbedder::connect`] fail: the digest is never guessed. The same
//! read, by the same rules, answers [`Embedder::current_digest`] (#831). [`HttpEmbedder::reconnect`] takes the digest so read and probes the
//! new model, so a model that can't answer, or answers with another length than the config states, is an error before anything is given up (#893).

use std::collections::hash_map::RandomState;
use std::fmt;
use std::future::{Future, poll_fn};
use std::hash::{BuildHasher, Hasher};
use std::net::IpAddr;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration;

use reqwest::header::RETRY_AFTER;
use reqwest::{Client, RequestBuilder, StatusCode, Url, redirect};
use serde::Deserialize;
use serde_json::json;

use super::config::{MAX_DIMENSION, SemanticConfig};
use super::embedder::{EmbedError, Embedder, EmbedderIdentity};

/// The most embedding requests in flight at once.
pub const CONCURRENCY: usize = 2;

/// The text sent once, when the config states no dimension, to learn the vector length. It is not from any graph.
const DIMENSION_PROBE_TEXT: &str = "dimension probe";

/// JSON bytes allowed per coordinate of a vector in a response: the longest `f32` or `f64` literal is about 25, plus a comma.
const BYTES_PER_COORDINATE: usize = 32;
/// Room for the rest of an embedding response (the model name, the timings).
const RESPONSE_SLACK_BYTES: usize = 64 * 1024;
/// The most bytes read from a `/api/tags` answer.
const TAGS_RESPONSE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// The attempts, the waits and the longest `Retry-After` this embedder accepts for a request. Every field is bounded:
/// [`RetryPolicy::new`] clamps the attempts to `1..=`[`RetryPolicy::MAX_ATTEMPTS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    max_attempts: u32,
    /// The wait before the second attempt, before jitter; it doubles on each later one.
    pub base_backoff: Duration,
    /// The longest wait the backoff grows to, before jitter.
    pub max_backoff: Duration,
    /// The longest `Retry-After` that is waited out. A longer one ends the retries with [`EmbedError::RateLimited`].
    pub max_retry_after: Duration,
}

impl RetryPolicy {
    /// The most attempts any policy allows, whatever it is built with.
    pub const MAX_ATTEMPTS: u32 = 8;

    /// `max_attempts` counts the first try, so 1 means no retry. It is clamped to `1..=`[`Self::MAX_ATTEMPTS`].
    pub fn new(max_attempts: u32, base_backoff: Duration, max_backoff: Duration, max_retry_after: Duration) -> Self {
        RetryPolicy { max_attempts: max_attempts.clamp(1, Self::MAX_ATTEMPTS), base_backoff, max_backoff, max_retry_after }
    }

    /// The attempts allowed, the first included.
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    /// The wait before attempt number `attempt + 1`: `base * 2^(attempt - 1)` up to the maximum, then half of it
    /// plus a random share of the other half, so clients that failed together do not retry together.
    fn backoff(&self, attempt: u32) -> Duration {
        let doubled = self.base_backoff.saturating_mul(1u32.checked_shl(attempt.saturating_sub(1)).unwrap_or(u32::MAX));
        let ceiling = doubled.min(self.max_backoff);
        let half = ceiling / 2;
        half + (ceiling - half).mul_f64(random_unit())
    }
}

impl Default for RetryPolicy {
    /// Four attempts, waits from 250 ms growing to 4 s, and a `Retry-After` of up to 30 s.
    fn default() -> Self {
        RetryPolicy::new(4, Duration::from_millis(250), Duration::from_secs(4), Duration::from_secs(30))
    }
}

/// A number in `[0, 1)` from the standard library's randomly keyed hasher, so no random-number crate is needed for jitter.
fn random_unit() -> f64 {
    let bits = RandomState::new().build_hasher().finish() >> 11;
    bits as f64 / (1u64 << 53) as f64
}

/// The embedding endpoint's answer. Unknown fields (the model name, the timings) are ignored and a wrong type is an error.
#[derive(Deserialize)]
struct EmbedResponse {
    embeddings: Vec<Vec<f32>>,
}

/// `GET /api/tags`: the models the endpoint has.
#[derive(Deserialize)]
struct TagsResponse {
    models: Vec<TagModel>,
}

#[derive(Deserialize)]
struct TagModel {
    name: Option<String>,
    model: Option<String>,
    digest: Option<String>,
}

/// One group's request: a vector per text, or why not.
type GroupAnswer = Result<Vec<Vec<f32>>, EmbedError>;

/// What became of one group of texts in [`HttpEmbedder::embed_batches`].
#[derive(Debug, Clone, PartialEq)]
pub enum BatchOutcome {
    /// One vector per text of the group, in order.
    Embedded(Vec<Vec<f32>>),
    /// The group's request failed, after the retries.
    Failed(EmbedError),
    /// The group was never sent, because an earlier failure stopped the run. It is not a success, and it is not known to fail.
    NotAttempted,
}

/// What one HTTP exchange answered, once it is not a retryable failure.
struct Reply {
    status: StatusCode,
    /// The body, read only for a success.
    body: Vec<u8>,
}

/// An [`Embedder`] over an Ollama-compatible HTTP endpoint. Build it with [`HttpEmbedder::connect`].
///
/// `Debug` never prints the endpoint: it may carry userinfo (ADR-0003).
#[derive(Clone)]
pub struct HttpEmbedder {
    client: Client,
    endpoint: String,
    model: String,
    identity: EmbedderIdentity,
    /// `semantic.dimension`, so [`HttpEmbedder::reconnect`] probes only where the connect did.
    configured_dimension: Option<NonZeroUsize>,
    batch_size: usize,
    request_timeout: Duration,
    retry: RetryPolicy,
}

impl fmt::Debug for HttpEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpEmbedder")
            .field("endpoint", &"<redacted>")
            .field("identity", &self.identity)
            .field("batch_size", &self.batch_size)
            .field("request_timeout", &self.request_timeout)
            .field("retry", &self.retry)
            .finish()
    }
}

impl HttpEmbedder {
    /// Checks the endpoint, reads the model's digest, and (when the config states no dimension) learns the dimension
    /// from one probe request, so [`Embedder::identity`] is complete and makes no request. Uses [`RetryPolicy::default`].
    pub async fn connect(config: &SemanticConfig) -> Result<HttpEmbedder, EmbedError> {
        Self::connect_with(config, RetryPolicy::default()).await
    }

    /// [`HttpEmbedder::connect`] with a given retry policy.
    pub async fn connect_with(config: &SemanticConfig, retry: RetryPolicy) -> Result<HttpEmbedder, EmbedError> {
        let mut embedder = Self::unconnected(config, retry)?;
        embedder.identity.digest = embedder.read_digest().await?.unwrap_or_default();
        embedder.identity.dimension = match embedder.configured_dimension {
            Some(dimension) => dimension,
            None => embedder.probe_dimension().await?,
        };
        Ok(embedder)
    }

    /// An embedder for a model whose identity is already known, with no request (#893): the search makes its own from the identity the
    /// reconciler hands it, with its own retry policy. `identity` must be of `config`'s model and prefixes.
    pub fn with_identity(config: &SemanticConfig, retry: RetryPolicy, identity: EmbedderIdentity) -> Result<HttpEmbedder, EmbedError> {
        let mut embedder = Self::unconnected(config, retry)?;
        embedder.identity = identity;
        Ok(embedder)
    }

    /// The client and the settings, with the endpoint checked. The identity's digest and dimension are still to be filled.
    fn unconnected(config: &SemanticConfig, retry: RetryPolicy) -> Result<HttpEmbedder, EmbedError> {
        ensure_local_http(&config.endpoint)?;
        let client = Client::builder()
            // No proxy, whatever HTTP_PROXY or ALL_PROXY say, and no redirect: either would send graph text elsewhere.
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(config.connect_timeout)
            .build()
            .map_err(|_| EmbedError::Permanent("the HTTP client could not be built".to_owned()))?;
        Ok(HttpEmbedder {
            client,
            endpoint: config.endpoint.clone(),
            model: config.model.clone(),
            identity: EmbedderIdentity {
                name: config.model.clone(),
                digest: String::new(),
                // Replaced before the value is used.
                dimension: NonZeroUsize::MIN,
                query_prefix: config.query_prefix.clone(),
                document_prefix: config.document_prefix.clone(),
            },
            configured_dimension: config.dimension.and_then(NonZeroUsize::new),
            batch_size: config.batch_size.max(1),
            request_timeout: config.request_timeout,
            retry,
        })
    }

    /// The documents in groups of the configured batch size, one request per group, with [`CONCURRENCY`] requests in
    /// flight at a time (a group is started as soon as one finishes, so a slow group does not hold up the next).
    /// The answer has one entry per group in the order of the texts, so a group that failed for good (a bad text, say)
    /// does not hide the vectors of the others. [`Embedder::embed_documents`] is this, flattened, with the first error.
    ///
    /// A failure that says the endpoint is the problem (a [`EmbedError::Transient`] or [`EmbedError::RateLimited`]
    /// that outlasted the retries) stops the run: no further group is started, and each group that was never sent is
    /// [`BatchOutcome::NotAttempted`], not a success and not dropped. Without this a dead endpoint would cost one full
    /// retry sequence for every group.
    pub async fn embed_batches(&self, texts: &[String]) -> Vec<BatchOutcome> {
        self.run_batches(texts, false).await
    }

    /// `stop_on_permanent`: also stop after a [`EmbedError::Permanent`] group, for a caller that wants one answer for
    /// the whole list and gains nothing from the groups after a bad one.
    async fn run_batches(&self, texts: &[String], stop_on_permanent: bool) -> Vec<BatchOutcome> {
        let groups: Vec<&[String]> = texts.chunks(self.batch_size).collect();
        let next = AtomicUsize::new(0);
        let stopped = AtomicBool::new(false);
        let outcomes: Mutex<Vec<Option<GroupAnswer>>> = Mutex::new(groups.iter().map(|_| None).collect());
        // CONCURRENCY workers, each taking the next unstarted group until none is left or the run is stopped.
        let worker = || async {
            while !stopped.load(Ordering::SeqCst) {
                let index = next.fetch_add(1, Ordering::SeqCst);
                let Some(group) = groups.get(index) else { break };
                let answer = self.embed_group(group, index * self.batch_size).await;
                let stop = match &answer {
                    Ok(_) => false,
                    Err(EmbedError::Permanent(_)) => stop_on_permanent,
                    Err(EmbedError::Transient(_) | EmbedError::RateLimited { .. }) => true,
                };
                if stop {
                    stopped.store(true, Ordering::SeqCst);
                }
                outcomes.lock().unwrap_or_else(PoisonError::into_inner)[index] = Some(answer);
            }
        };
        let workers: Vec<Pin<Box<dyn Future<Output = ()> + Send + '_>>> = (0..CONCURRENCY).map(|_| Box::pin(worker()) as _).collect();
        join_all(workers).await;
        outcomes
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .into_iter()
            .map(|answer| match answer {
                Some(Ok(vectors)) => BatchOutcome::Embedded(vectors),
                Some(Err(error)) => BatchOutcome::Failed(error),
                None => BatchOutcome::NotAttempted,
            })
            .collect()
    }

    /// `offset` is the position of the group's first text in the caller's list, so an error names the caller's index.
    async fn embed_group(&self, group: &[String], offset: usize) -> GroupAnswer {
        let inputs = group
            .iter()
            .enumerate()
            .map(|(i, text)| self.prefixed(text, &self.identity.document_prefix, || format!("text {}", offset + i)))
            .collect::<Result<Vec<_>, _>>()?;
        self.embed_inputs(inputs, Some(self.identity.dimension.get())).await
    }

    /// `prefix` then `text`, refusing a text that is blank before the prefix is added. `which` names it in the error, without its content.
    fn prefixed(&self, text: &str, prefix: &str, which: impl FnOnce() -> String) -> Result<String, EmbedError> {
        if text.trim().is_empty() {
            return Err(EmbedError::Permanent(format!("{} is empty", which())));
        }
        Ok(format!("{prefix}{text}"))
    }

    /// One `/api/embed` exchange for `inputs` (already prefixed), checked against `expected` (the dimension, when known).
    async fn embed_inputs(&self, inputs: Vec<String>, expected: Option<usize>) -> Result<Vec<Vec<f32>>, EmbedError> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let count = inputs.len();
        // `truncate: false`: the endpoint's default cuts an input longer than the model's context and embeds only its
        // head, a silent cut (BR-0006). Refused instead, the over-long input fails its request with a 400.
        let longest = inputs.iter().map(String::len).max().unwrap_or(0);
        let body = json!({ "model": self.model, "input": inputs, "truncate": false });
        let url = format!("{}/api/embed", self.endpoint);
        let max_bytes = count.saturating_mul(expected.unwrap_or(MAX_DIMENSION)).saturating_mul(BYTES_PER_COORDINATE).saturating_add(RESPONSE_SLACK_BYTES);
        let reply = self.send(|| self.client.post(&url).json(&body), max_bytes).await?;
        if reply.status == StatusCode::BAD_REQUEST {
            // The usual 400 is an input longer than the model's context. The answer's text is never read (it may echo the
            // input), so say what is known: the lengths of what was sent.
            return Err(EmbedError::Permanent(format!(
                "the embedding request was refused with status 400 (an input longer than the model's context is refused, not cut; \
                 {count} in the request, the longest {longest} bytes)"
            )));
        }
        if !reply.status.is_success() {
            return Err(permanent_status("the embedding request", reply.status));
        }
        let parsed: EmbedResponse = serde_json::from_slice(&reply.body)
            .map_err(|_| EmbedError::Permanent("the embedding response is not the expected JSON (an `embeddings` list of number lists)".to_owned()))?;
        check_vectors(parsed.embeddings, count, expected)
    }

    /// The vector length, from one request. Where the config states one, a model that answers with another is an error.
    async fn probe_dimension(&self) -> Result<NonZeroUsize, EmbedError> {
        let vectors = self.embed_inputs(vec![DIMENSION_PROBE_TEXT.to_owned()], None).await?;
        let answered = vectors
            .first()
            .and_then(|vector| NonZeroUsize::new(vector.len()))
            .ok_or_else(|| EmbedError::Permanent("the endpoint returned an empty vector".to_owned()))?;
        if let Some(stated) = self.configured_dimension.filter(|stated| *stated != answered) {
            return Err(EmbedError::Permanent(format!(
                "the endpoint returned a vector of length {answered}, expected {stated} (`semantic.dimension`): change or remove that setting and restart the server"
            )));
        }
        Ok(answered)
    }

    /// The model's digest from `GET /api/tags`: `None` when the server has no such call (`404` or `405`), an error when
    /// it fails, answers something unexpected, or does not list the model.
    async fn read_digest(&self) -> Result<Option<String>, EmbedError> {
        let url = format!("{}/api/tags", self.endpoint);
        let reply = self.send(|| self.client.get(&url), TAGS_RESPONSE_MAX_BYTES).await?;
        if matches!(reply.status, StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED) {
            return Ok(None);
        }
        if !reply.status.is_success() {
            return Err(permanent_status("reading the model's digest", reply.status));
        }
        let tags: TagsResponse = serde_json::from_slice(&reply.body)
            .map_err(|_| EmbedError::Permanent("the model list is not the expected JSON (a `models` list)".to_owned()))?;
        // An untagged name means the `latest` tag, as the endpoint resolves it.
        let latest = (!self.model.contains(':')).then(|| format!("{}:latest", self.model));
        let listed = |name: &Option<String>| name.as_deref().is_some_and(|n| n == self.model || Some(n) == latest.as_deref());
        match tags.models.iter().find(|m| listed(&m.name) || listed(&m.model)) {
            None => Err(EmbedError::Permanent("the endpoint does not list the configured model".to_owned())),
            Some(found) => Ok(found.digest.clone().filter(|digest| !digest.is_empty())),
        }
    }

    /// One request, retried while the failure is transient or rate-limited, within the policy. Returns the first
    /// answer that is not worth retrying: a success, a redirect, or a client error other than `408` and `429`.
    async fn send(&self, build: impl Fn() -> RequestBuilder, max_body_bytes: usize) -> Result<Reply, EmbedError> {
        let mut attempt = 1;
        loop {
            let failure = match self.send_once(build().timeout(self.request_timeout), max_body_bytes).await {
                Ok((reply, _)) if !is_retryable(reply.status) => return Ok(reply),
                Ok((reply, retry_after)) if reply.status == StatusCode::TOO_MANY_REQUESTS => (EmbedError::RateLimited { retry_after }, retry_after),
                Ok((reply, retry_after)) => (EmbedError::Transient(format!("the endpoint answered {}", reply.status.as_u16())), retry_after),
                // A permanent failure while reading the answer (one over the size bound) will not change on a retry.
                Err(error @ EmbedError::Permanent(_)) => return Err(error),
                Err(error) => (error, None),
            };
            let (error, retry_after) = failure;
            if attempt >= self.retry.max_attempts() {
                return Err(error);
            }
            let wait = match retry_after {
                // The endpoint asked for longer than this embedder waits: hand that back instead of sleeping through it.
                Some(asked) if asked > self.retry.max_retry_after => return Err(error),
                Some(asked) => asked,
                None => self.retry.backoff(attempt),
            };
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }

    /// A single attempt: the status, and the `Retry-After` the endpoint sent, with the body read (to `max_body_bytes`) on a success.
    async fn send_once(&self, request: RequestBuilder, max_body_bytes: usize) -> Result<(Reply, Option<Duration>), EmbedError> {
        let mut response = request.send().await.map_err(transport_error)?;
        let status = response.status();
        let retry_after = response.headers().get(RETRY_AFTER).and_then(|value| value.to_str().ok()).and_then(parse_retry_after);
        let mut body = Vec::new();
        if status.is_success() {
            if response.content_length().is_some_and(|length| length > max_body_bytes as u64) {
                return Err(too_large());
            }
            while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
                if body.len() + chunk.len() > max_body_bytes {
                    return Err(too_large());
                }
                body.extend_from_slice(&chunk);
            }
        }
        Ok((Reply { status, body }, retry_after))
    }
}

impl Embedder for HttpEmbedder {
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        let mut vectors = Vec::with_capacity(texts.len());
        for outcome in self.run_batches(texts, true).await {
            match outcome {
                BatchOutcome::Embedded(batch) => vectors.extend(batch),
                BatchOutcome::Failed(error) => return Err(error),
                // Groups are only left unsent after a failed one, which is returned first. Never a success if it is not.
                BatchOutcome::NotAttempted => return Err(EmbedError::Transient("a batch was not sent after an earlier one failed".to_owned())),
            }
        }
        Ok(vectors)
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        let input = self.prefixed(text, &self.identity.query_prefix, || "the query text".to_owned())?;
        let mut vectors = self.embed_inputs(vec![input], Some(self.identity.dimension.get())).await?;
        vectors.pop().ok_or_else(|| EmbedError::Permanent("the endpoint returned no vector".to_owned()))
    }

    fn identity(&self) -> EmbedderIdentity {
        self.identity.clone()
    }

    async fn current_digest(&self) -> Result<String, EmbedError> {
        Ok(self.read_digest().await?.unwrap_or_default())
    }

    async fn reconnect(&self, digest: String) -> Result<HttpEmbedder, EmbedError> {
        let mut embedder = self.clone();
        embedder.identity.digest = digest;
        // Probed even where the config states a length: the index is emptied for the new identity, so the new model has to answer, at that
        // length, before anything of the old one is given up.
        embedder.identity.dimension = embedder.probe_dimension().await?;
        Ok(embedder)
    }
}

/// Refuses an endpoint that is not plain `http` to `localhost` or a loopback address. The message names the rule, never the endpoint.
pub fn ensure_local_http(endpoint: &str) -> Result<(), EmbedError> {
    let refuse = |why: &str| {
        EmbedError::Permanent(format!(
            "the embedding endpoint must be plain http on this machine (localhost, 127.0.0.1 or [::1]), because this build has no TLS \
             and the endpoint receives your text: {why}"
        ))
    };
    let url = Url::parse(endpoint).map_err(|_| refuse("it is not a valid URL"))?;
    if url.scheme() != "http" {
        return Err(refuse("its scheme is not http"));
    }
    // `host_str` keeps the brackets of an IPv6 address.
    let local = url.host_str().is_some_and(|host| {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    });
    if local { Ok(()) } else { Err(refuse("its host is not on this machine")) }
}

/// `count` vectors of `expected` coordinates (every one the same length when `expected` is unknown), all finite.
fn check_vectors(vectors: Vec<Vec<f32>>, count: usize, expected: Option<usize>) -> Result<Vec<Vec<f32>>, EmbedError> {
    if vectors.len() != count {
        return Err(EmbedError::Permanent(format!("the endpoint returned {} vectors for {count} texts", vectors.len())));
    }
    let dimension = expected.or_else(|| vectors.first().map(Vec::len)).unwrap_or(0);
    if dimension == 0 || dimension > MAX_DIMENSION {
        return Err(EmbedError::Permanent(format!("the endpoint returned vectors of length {dimension}, outside 1 to {MAX_DIMENSION}")));
    }
    if let Some(bad) = vectors.iter().find(|vector| vector.len() != dimension) {
        return Err(EmbedError::Permanent(format!("the endpoint returned a vector of length {}, expected {dimension}", bad.len())));
    }
    if vectors.iter().flatten().any(|x| !x.is_finite()) {
        return Err(EmbedError::Permanent("the endpoint returned a vector with a value that is not finite".to_owned()));
    }
    Ok(vectors)
}

/// `408` and `429` ask for another try, and so does any `5xx`.
fn is_retryable(status: StatusCode) -> bool {
    status == StatusCode::REQUEST_TIMEOUT || status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn permanent_status(what: &str, status: StatusCode) -> EmbedError {
    EmbedError::Permanent(format!("{what} was refused with status {}", status.as_u16()))
}

fn too_large() -> EmbedError {
    EmbedError::Permanent("the endpoint's response is larger than any valid answer".to_owned())
}

/// A transport failure as fixed text: reqwest's own message carries the URL, and with it any userinfo.
fn transport_error(error: reqwest::Error) -> EmbedError {
    EmbedError::Transient(
        if error.is_timeout() {
            "the request timed out"
        } else if error.is_connect() {
            "the connection failed (is the embedding endpoint running?)"
        } else {
            "the request failed"
        }
        .to_owned(),
    )
}

/// `Retry-After` as whole seconds. The HTTP-date form is not read: the caller falls back to its backoff.
fn parse_retry_after(value: &str) -> Option<Duration> {
    value.trim().parse::<u64>().ok().map(Duration::from_secs)
}

/// Runs the futures together and returns their outputs in order. Each is polled only until it is done.
async fn join_all<'a, T>(mut futures: Vec<Pin<Box<dyn Future<Output = T> + Send + 'a>>>) -> Vec<T> {
    let mut outputs: Vec<Option<T>> = futures.iter().map(|_| None).collect();
    poll_fn(|cx| {
        let mut pending = false;
        for (future, output) in futures.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => pending = true,
                }
            }
        }
        if pending { Poll::Pending } else { Poll::Ready(()) }
    })
    .await;
    outputs.into_iter().flatten().collect()
}
