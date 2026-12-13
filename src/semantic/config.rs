//! The `semantic` section of the config file: where the embedding endpoint is and how to talk to it.
//!
//! Opt-in: a file with no `semantic` key parses to `None`, and nothing else in the server changes.
//! A present section is parsed as a whole, so half a config is not a state: `endpoint` and `model`
//! are required, and every other field has a default. A malformed section is a startup error that
//! names the field (`semantic.endpoint`), never its value (ADR-0003). The checks run in a fixed
//! order, so the first problem found is always the same error. Unknown keys are dropped, as
//! everywhere else in the file, and nothing is coerced: `"32"` is not a batch size.

use std::fmt;
use std::time::Duration;

use serde_json::{Map, Value};

use crate::config::{API_URL_INVALID, ConfigError, NOT_A_STRING, TIMEOUT_MS, api_url, invalid, timeout_ms};

/// Texts per embedding request when the file sets no `batchSize`.
pub const DEFAULT_BATCH_SIZE: usize = 32;
/// The largest `batchSize`: it bounds the memory and the time of one request.
pub const MAX_BATCH_SIZE: usize = 256;
/// The largest `dimension` the file may state. Bounds what a vector can cost; real models are far below.
pub const MAX_DIMENSION: usize = 65_536;
/// The longest `queryPrefix` or `documentPrefix`, in characters.
pub const MAX_PREFIX_CHARS: usize = 256;
/// A request's total time when the file sets no `requestTimeoutMs`. A first batch can load the model, so it is long.
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 60_000;
/// The time to open the connection when the file sets no `connectTimeoutMs`. The endpoint is on this machine, so it is short.
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 2_000;

/// What each field must be, the `<field> <problem>` tail of a [`ConfigError::Validation`] message.
const SECTION_NOT_AN_OBJECT: &str = "must be an object";
const REQUIRED: &str = "is required";
const MODEL_INVALID: &str = "must be a non-empty string without control characters";
const DIMENSION_INVALID: &str = "must be a whole number from 1 to 65536";
const PREFIX_INVALID: &str = "must be a string of at most 256 characters";
const BATCH_SIZE_INVALID: &str = "must be a whole number from 1 to 256";

/// The parsed `semantic` section. Everything the HTTP embedder, the store's manifest and the
/// reconciler read from the config, with defaults filled in.
#[derive(Clone, PartialEq, Eq)]
pub struct SemanticConfig {
    /// The base URL of the Ollama-compatible endpoint, as [`api_url`] checks it: absolute `http` or `https`, no trailing slash.
    pub endpoint: String,
    /// The embedding model's name, as the endpoint knows it. The server hard-codes none.
    pub model: String,
    /// The vector length the model returns, when the file states it; `None` means learn it from the first answer.
    pub dimension: Option<usize>,
    /// Text put before a query when embedding it. Empty is none.
    pub query_prefix: String,
    /// Text put before a document when embedding it. Empty is none.
    pub document_prefix: String,
    /// The most texts sent in one embedding request, from 1 to [`MAX_BATCH_SIZE`].
    pub batch_size: usize,
    /// How long one embedding request may take in all.
    pub request_timeout: Duration,
    /// How long opening the connection may take.
    pub connect_timeout: Duration,
}

/// Never prints the endpoint (ADR-0003): [`api_url`] accepts userinfo (`http://user:pass@host`), the usual way
/// to put basic auth on a self-run endpoint, so a `{:?}` of this or of a [`crate::config::Config`] in a log line stays safe.
impl fmt::Debug for SemanticConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SemanticConfig")
            .field("endpoint", &"<redacted>")
            .field("model", &self.model)
            .field("dimension", &self.dimension)
            .field("query_prefix", &self.query_prefix)
            .field("document_prefix", &self.document_prefix)
            .field("batch_size", &self.batch_size)
            .field("request_timeout", &self.request_timeout)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

impl SemanticConfig {
    /// The `semantic` key of the config object: `None` when it is absent, a [`SemanticConfig`] when it is
    /// a valid section, and an error that names the field when it is anything else (`null` included).
    pub(crate) fn parse_section(value: Option<&Value>) -> Result<Option<SemanticConfig>, ConfigError> {
        match value {
            None => Ok(None),
            Some(Value::Object(section)) => parse(section).map(Some),
            Some(_) => Err(invalid("semantic", SECTION_NOT_AN_OBJECT)),
        }
    }
}

fn parse(section: &Map<String, Value>) -> Result<SemanticConfig, ConfigError> {
    let endpoint = match section.get("endpoint") {
        None => return Err(invalid("semantic.endpoint", REQUIRED)),
        Some(Value::String(url)) if url.is_empty() => return Err(invalid("semantic.endpoint", API_URL_INVALID)),
        Some(Value::String(url)) => api_url(url).ok_or_else(|| invalid("semantic.endpoint", API_URL_INVALID))?,
        Some(_) => return Err(invalid("semantic.endpoint", NOT_A_STRING)),
    };
    let model = match section.get("model") {
        None => return Err(invalid("semantic.model", REQUIRED)),
        Some(Value::String(name)) if name.trim().is_empty() || name.chars().any(char::is_control) => {
            return Err(invalid("semantic.model", MODEL_INVALID));
        }
        Some(Value::String(name)) => name.clone(),
        Some(_) => return Err(invalid("semantic.model", NOT_A_STRING)),
    };
    let dimension = match section.get("dimension") {
        None => None,
        Some(value) => Some(whole(value, MAX_DIMENSION).ok_or_else(|| invalid("semantic.dimension", DIMENSION_INVALID))?),
    };
    let query_prefix = prefix(section, "queryPrefix")?;
    let document_prefix = prefix(section, "documentPrefix")?;
    let batch_size = match section.get("batchSize") {
        None => DEFAULT_BATCH_SIZE,
        Some(value) => whole(value, MAX_BATCH_SIZE).ok_or_else(|| invalid("semantic.batchSize", BATCH_SIZE_INVALID))?,
    };
    let request_timeout = timeout(section, "requestTimeoutMs", DEFAULT_REQUEST_TIMEOUT_MS)?;
    let connect_timeout = timeout(section, "connectTimeoutMs", DEFAULT_CONNECT_TIMEOUT_MS)?;
    Ok(SemanticConfig { endpoint, model, dimension, query_prefix, document_prefix, batch_size, request_timeout, connect_timeout })
}

/// A whole number from 1 to `max`. JSON has one number type, so `32.0` and `3.2e1` are whole numbers like `32`; a fraction is not.
fn whole(value: &Value, max: usize) -> Option<usize> {
    let Value::Number(n) = value else { return None };
    let n = match n.as_u64() {
        Some(n) => n,
        None => n.as_f64().filter(|f| f.fract() == 0.0 && *f >= 1.0)? as u64,
    };
    usize::try_from(n).ok().filter(|n| (1..=max).contains(n))
}

/// An optional prefix: absent is empty. Any string is allowed (a trailing space or newline is the point of one), within the length bound.
fn prefix(section: &Map<String, Value>, key: &str) -> Result<String, ConfigError> {
    match section.get(key) {
        None => Ok(String::new()),
        Some(Value::String(text)) if text.chars().count() <= MAX_PREFIX_CHARS => Ok(text.clone()),
        Some(_) => Err(invalid(&format!("semantic.{key}"), PREFIX_INVALID)),
    }
}

/// An optional timeout in whole milliseconds, checked as `timeoutMs` is, with `default` when absent.
fn timeout(section: &Map<String, Value>, key: &str, default: u64) -> Result<Duration, ConfigError> {
    match section.get(key) {
        None => Ok(Duration::from_millis(default)),
        Some(Value::Number(n)) => timeout_ms(n).map(Duration::from_millis).map_err(|problem| invalid(&format!("semantic.{key}"), problem)),
        Some(_) => Err(invalid(&format!("semantic.{key}"), TIMEOUT_MS)),
    }
}
