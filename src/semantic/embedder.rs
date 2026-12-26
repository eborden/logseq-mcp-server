//! The seam to an embedding model: the [`Embedder`] trait, its typed [`EmbedError`], and a
//! deterministic [`FakeEmbedder`] that needs no network and no model.
//!
//! The HTTP embedder (a later sub-issue of #781) implements the trait; the reconciler and the
//! search call it. Tests use the fake, so none of them needs Ollama.
//!
//! Contract of every implementation:
//! - Every vector has [`Embedder::identity`]'s dimension, and its length never changes for the life of the value.
//! - A text that is empty, or only white space, is refused with [`EmbedError::Permanent`]: the caller
//!   (the chunker) never has a reason to send one, and a vector for nothing would be a degenerate point
//!   that every query is as near to as to anything else.
//! - [`Embedder::embed_documents`] answers one vector per text, in the order of the texts. An empty list of texts is an empty answer and no request.
//! - The implementation applies the configured `queryPrefix` and `documentPrefix`, never the caller: callers pass
//!   the raw text, and the method they call (`embed_query` or `embed_documents`) says which prefix goes before it.
//!   The prefixes are part of [`Embedder::identity`], so changing one changes the identity and rebuilds the index,
//!   instead of leaving vectors made with the old prefix under an unchanged identity. A text is checked for
//!   emptiness before its prefix is added: a prefix does not make an empty text embeddable.
//! - An error message never contains a text it was asked to embed, since that is graph data (ADR-0004).
//! - [`Embedder::identity`] is what the model was when the value was made and never changes. [`Embedder::current_digest`] asks what it is
//!   now, so the reconciler can tell a model replaced under the same name while the server runs (#831), and [`Embedder::reconnect`] makes
//!   the value for the replaced model (#893).

use std::fmt;
use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Why an embedding request failed, by what the caller should do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbedError {
    /// Might work if tried again soon: a timeout, a refused connection, a 5xx. The message is fixed text, with no graph data.
    Transient(String),
    /// The endpoint asked for fewer requests (a 429). `retry_after` is how long it said to wait, when it said.
    RateLimited { retry_after: Option<Duration> },
    /// Will not work if tried again as it is: a bad request, an unknown model, an answer of the wrong shape or length, an empty text.
    Permanent(String),
}

impl fmt::Display for EmbedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EmbedError::Transient(message) => write!(f, "the embedding endpoint failed, and may work again: {message}"),
            EmbedError::RateLimited { retry_after: Some(wait) } => {
                write!(f, "the embedding endpoint is rate-limiting requests; it asked to wait {} ms", wait.as_millis())
            }
            EmbedError::RateLimited { retry_after: None } => write!(f, "the embedding endpoint is rate-limiting requests"),
            EmbedError::Permanent(message) => write!(f, "the embedding request cannot succeed as it is: {message}"),
        }
    }
}

impl std::error::Error for EmbedError {}

/// What produced a set of vectors. The index manifest records it, and any change rebuilds the index.
/// A prefix changes every vector it is put before, so the two prefixes are part of the identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedderIdentity {
    /// The model's name.
    pub name: String,
    /// A digest of the model's weights, as the endpoint reports it. Empty when the endpoint reports none.
    pub digest: String,
    /// The length of every vector.
    pub dimension: NonZeroUsize,
    /// The text the implementation puts before a query. Empty is none.
    pub query_prefix: String,
    /// The text the implementation puts before a document. Empty is none.
    pub document_prefix: String,
}

/// Turns text into vectors of one fixed dimension. Futures are `Send`, so an implementation can be used from a spawned task.
///
/// Native `async fn` in a trait is not object safe: callers take a generic `E: Embedder`.
pub trait Embedder {
    /// One vector per document text, in order. Callers send at most the configured batch size.
    fn embed_documents(&self, texts: &[String]) -> impl Future<Output = Result<Vec<Vec<f32>>, EmbedError>> + Send;

    /// The vector of one query text.
    fn embed_query(&self, text: &str) -> impl Future<Output = Result<Vec<f32>, EmbedError>> + Send;

    /// The model's name, digest, dimension and prefixes. Cheap, and it makes no request.
    fn identity(&self) -> EmbedderIdentity;

    /// The model's digest as it is now, in the form [`EmbedderIdentity::digest`] takes (empty when none is reported). It asks one thing and
    /// embeds nothing; an implementation's own bounded retries apply. A failure to ask is an error, never the old digest or an empty one.
    fn current_digest(&self) -> impl Future<Output = Result<String, EmbedError>> + Send;

    /// A new value for the model as it is now, under `digest`, which the caller has just read with [`Embedder::current_digest`] (#893): the
    /// same settings, that digest, and the model's vector length, learned again. Learning it may send one request with a fixed text, never a
    /// caller's. It does not read the digest again, and a failure (a model that can't answer, or not at a configured length) is an error,
    /// never `self` unchanged.
    fn reconnect(&self, digest: String) -> impl Future<Output = Result<Self, EmbedError>> + Send
    where
        Self: Sized;
}

/// The name a [`FakeEmbedder`] reports.
pub const FAKE_NAME: &str = "fake";
/// The digest a [`FakeEmbedder`] reports. It names the algorithm, so a change to the vectors is a change of identity.
pub const FAKE_DIGEST: &str = "fnv1a-bag-of-words-v1";

/// A deterministic embedder for tests. A text becomes a bag of its lowercase words, each word hashed (FNV-1a, which
/// is fixed, unlike the standard library's hasher) onto one coordinate with a sign, and the sum is scaled to unit length.
/// So equal text gives equal vectors on every run and every machine, and texts that share words are near each other.
/// Like a real embedder it puts its prefix (none by default, see [`FakeEmbedder::with_prefixes`]) before the text.
#[derive(Debug, Clone)]
pub struct FakeEmbedder {
    dimension: NonZeroUsize,
    query_prefix: String,
    document_prefix: String,
    /// The digest of [`Embedder::identity`]: what the model was when this value was made.
    digest: String,
    /// The model the pretend endpoint has now: its digest and vector length. Shared by clones, so a test can change it under a reconciler that
    /// holds one.
    current: Arc<Mutex<(String, NonZeroUsize)>>,
}

impl FakeEmbedder {
    /// A fake with no prefixes.
    pub fn new(dimension: NonZeroUsize) -> Self {
        FakeEmbedder {
            dimension,
            query_prefix: String::new(),
            document_prefix: String::new(),
            digest: FAKE_DIGEST.to_owned(),
            current: Arc::new(Mutex::new((FAKE_DIGEST.to_owned(), dimension))),
        }
    }

    /// The model replaced under the same name, as `ollama pull` does: [`Embedder::current_digest`] answers `digest` from now on, and
    /// [`Embedder::identity`] stays as it was.
    pub fn change_digest(&self, digest: &str) {
        self.current.lock().unwrap_or_else(PoisonError::into_inner).0 = digest.to_owned();
    }

    /// [`FakeEmbedder::change_digest`] to a model whose vectors have another length, which [`Embedder::reconnect`] learns.
    pub fn change_model(&self, digest: &str, dimension: NonZeroUsize) {
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = (digest.to_owned(), dimension);
    }

    /// The same fake made for the model of `identity`: its digest and vector length. What a search does with the identity the reconciler
    /// hands it after a change.
    pub fn with_identity(&self, identity: EmbedderIdentity) -> FakeEmbedder {
        FakeEmbedder { dimension: identity.dimension, digest: identity.digest, ..self.clone() }
    }

    /// The same fake with the prefixes it puts before a query and before a document.
    pub fn with_prefixes(mut self, query_prefix: &str, document_prefix: &str) -> Self {
        self.query_prefix = query_prefix.to_owned();
        self.document_prefix = document_prefix.to_owned();
        self
    }

    fn embed(&self, text: &str, position: Option<usize>) -> Result<Vec<f32>, EmbedError> {
        if text.trim().is_empty() {
            let which = position.map_or_else(|| "the query text".to_owned(), |i| format!("text {i}"));
            return Err(EmbedError::Permanent(format!("{which} is empty")));
        }
        let prefix = if position.is_some() { &self.document_prefix } else { &self.query_prefix };
        Ok(vector(&format!("{prefix}{text}"), self.dimension.get()))
    }
}

impl Embedder for FakeEmbedder {
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        texts.iter().enumerate().map(|(i, text)| self.embed(text, Some(i))).collect()
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        self.embed(text, None)
    }

    fn identity(&self) -> EmbedderIdentity {
        EmbedderIdentity {
            name: FAKE_NAME.to_owned(),
            digest: self.digest.clone(),
            dimension: self.dimension,
            query_prefix: self.query_prefix.clone(),
            document_prefix: self.document_prefix.clone(),
        }
    }

    async fn current_digest(&self) -> Result<String, EmbedError> {
        Ok(self.current.lock().unwrap_or_else(PoisonError::into_inner).0.clone())
    }

    async fn reconnect(&self, digest: String) -> Result<FakeEmbedder, EmbedError> {
        let dimension = self.current.lock().unwrap_or_else(PoisonError::into_inner).1;
        Ok(FakeEmbedder { dimension, digest, ..self.clone() })
    }
}

/// 64-bit FNV-1a.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// The unit vector of `text` (not blank) in `dimension` coordinates.
fn vector(text: &str, dimension: usize) -> Vec<f32> {
    let lowered = text.to_lowercase();
    let mut sum = vec![0.0_f32; dimension];
    let mut words = lowered.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).peekable();
    if words.peek().is_none() {
        // Only punctuation or symbols: the whole text is the one "word".
        add(&mut sum, lowered.trim());
    }
    for word in words {
        add(&mut sum, word);
    }
    let norm = sum.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm == 0.0 {
        // Signs cancelled out exactly: fall back to one coordinate, so a vector is never the zero vector.
        sum[(fnv1a(lowered.as_bytes()) % dimension as u64) as usize] = 1.0;
        return sum;
    }
    sum.iter().map(|x| x / norm).collect()
}

fn add(sum: &mut [f32], word: &str) {
    let hash = fnv1a(word.as_bytes());
    let index = (hash % sum.len() as u64) as usize;
    // The top bit is not in the low bits the index used for a small dimension, so it is nearly independent of it.
    sum[index] += if hash >> 63 == 0 { 1.0 } else { -1.0 };
}
