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
//! - An error message never contains a text it was asked to embed, since that is graph data (ADR-0004).

use std::fmt;
use std::future::Future;
use std::num::NonZeroUsize;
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedderIdentity {
    /// The model's name.
    pub name: String,
    /// A digest of the model's weights, as the endpoint reports it. Empty when the endpoint reports none.
    pub digest: String,
    /// The length of every vector.
    pub dimension: NonZeroUsize,
}

/// Turns text into vectors of one fixed dimension. Futures are `Send`, so an implementation can be used from a spawned task.
///
/// Native `async fn` in a trait is not object safe: callers take a generic `E: Embedder`.
pub trait Embedder {
    /// One vector per document text, in order. Callers send at most the configured batch size.
    fn embed_documents(&self, texts: &[String]) -> impl Future<Output = Result<Vec<Vec<f32>>, EmbedError>> + Send;

    /// The vector of one query text.
    fn embed_query(&self, text: &str) -> impl Future<Output = Result<Vec<f32>, EmbedError>> + Send;

    /// The model's name, digest and dimension. Cheap, and it makes no request.
    fn identity(&self) -> EmbedderIdentity;
}

/// The name a [`FakeEmbedder`] reports.
pub const FAKE_NAME: &str = "fake";
/// The digest a [`FakeEmbedder`] reports. It names the algorithm, so a change to the vectors is a change of identity.
pub const FAKE_DIGEST: &str = "fnv1a-bag-of-words-v1";

/// A deterministic embedder for tests. A text becomes a bag of its lowercase words, each word hashed (FNV-1a, which
/// is fixed, unlike the standard library's hasher) onto one coordinate with a sign, and the sum is scaled to unit length.
/// So equal text gives equal vectors on every run and every machine, and texts that share words are near each other.
#[derive(Debug, Clone)]
pub struct FakeEmbedder {
    dimension: NonZeroUsize,
}

impl FakeEmbedder {
    pub fn new(dimension: NonZeroUsize) -> Self {
        FakeEmbedder { dimension }
    }

    fn embed(&self, text: &str, position: Option<usize>) -> Result<Vec<f32>, EmbedError> {
        if text.trim().is_empty() {
            let which = position.map_or_else(|| "the query text".to_owned(), |i| format!("text {i}"));
            return Err(EmbedError::Permanent(format!("{which} is empty")));
        }
        Ok(vector(text, self.dimension.get()))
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
        EmbedderIdentity { name: FAKE_NAME.to_owned(), digest: FAKE_DIGEST.to_owned(), dimension: self.dimension }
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
