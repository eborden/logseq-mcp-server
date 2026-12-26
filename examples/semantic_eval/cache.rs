//! An embedder that remembers what it was asked, on disk, so a sweep over chunk sizes and a re-run don't embed the same text twice.
//! The cache is keyed by a hash of the text and holds the vector the wrapped embedder made for it, so it is only ever shared by runs of one
//! model with one pair of prefixes (the file name has both). It holds made-up text only (the synthetic graph and the committed fixture).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use logseq_mcp_server::semantic::embedder::{EmbedError, Embedder, EmbedderIdentity};
use logseq_mcp_server::semantic::hash::Hasher;

#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub hits: u64,
    pub misses: u64,
    /// Time spent in the wrapped embedder, and the texts it was given.
    pub embed_time: Duration,
}

pub struct CachedEmbedder<E: Embedder> {
    inner: E,
    kind_tag: String,
    file: Option<PathBuf>,
    cache: Mutex<HashMap<String, Vec<f32>>>,
    stats: Mutex<Stats>,
}

/// The documents are sent in groups so a long run reports progress and a failure keeps what came before it.
const GROUP: usize = 256;

impl<E: Embedder> CachedEmbedder<E> {
    pub fn new(inner: E, cache_dir: Option<&Path>) -> CachedEmbedder<E> {
        let identity = inner.identity();
        let tag = Hasher::new()
            .part(identity.name.as_bytes())
            .part(identity.digest.as_bytes())
            .part(identity.query_prefix.as_bytes())
            .part(identity.document_prefix.as_bytes())
            .finish();
        let file = cache_dir.map(|dir| {
            let _ = std::fs::create_dir_all(dir);
            let safe: String = identity.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
            dir.join(format!("{safe}-{}.vectors", &tag.as_str()[..12]))
        });
        let mut cache = HashMap::new();
        if let Some(file) = &file {
            load(file, &mut cache);
        }
        CachedEmbedder { inner, kind_tag: tag.as_str().to_owned(), file, cache: Mutex::new(cache), stats: Mutex::new(Stats::default()) }
    }

    pub fn stats(&self) -> Stats {
        *self.stats.lock().unwrap()
    }

    fn key(&self, kind: &str, text: &str) -> String {
        Hasher::new().part(self.kind_tag.as_bytes()).part(kind.as_bytes()).part(text.as_bytes()).finish().as_str().to_owned()
    }

    fn remember(&self, entries: &[(String, Vec<f32>)]) {
        let mut cache = self.cache.lock().unwrap();
        for (key, vector) in entries {
            cache.insert(key.clone(), vector.clone());
        }
        drop(cache);
        let Some(file) = &self.file else { return };
        let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(file) else { return };
        let mut buffer = Vec::new();
        for (key, vector) in entries {
            buffer.extend_from_slice(key.as_bytes());
            buffer.extend_from_slice(&(vector.len() as u32).to_le_bytes());
            for x in vector {
                buffer.extend_from_slice(&x.to_le_bytes());
            }
        }
        let _ = out.write_all(&buffer);
    }
}

fn load(file: &Path, cache: &mut HashMap<String, Vec<f32>>) {
    let Ok(mut handle) = std::fs::File::open(file) else { return };
    let mut bytes = Vec::new();
    if handle.read_to_end(&mut bytes).is_err() {
        return;
    }
    let mut at = 0;
    while at + 36 <= bytes.len() {
        let key = String::from_utf8_lossy(&bytes[at..at + 32]).into_owned();
        let dim = u32::from_le_bytes(bytes[at + 32..at + 36].try_into().unwrap()) as usize;
        let end = at + 36 + dim * 4;
        if end > bytes.len() {
            break;
        }
        let vector = bytes[at + 36..end].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        cache.insert(key, vector);
        at = end;
    }
}

impl<E: Embedder + Sync> Embedder for CachedEmbedder<E> {
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, EmbedError> {
        let keys: Vec<String> = texts.iter().map(|text| self.key("doc", text)).collect();
        let missing: Vec<usize> = {
            let cache = self.cache.lock().unwrap();
            let mut seen = std::collections::HashSet::new();
            (0..texts.len()).filter(|&i| !cache.contains_key(&keys[i]) && seen.insert(keys[i].clone())).collect()
        };
        {
            let mut stats = self.stats.lock().unwrap();
            stats.hits += (texts.len() - missing.len()) as u64;
            stats.misses += missing.len() as u64;
        }
        for (n, group) in missing.chunks(GROUP).enumerate() {
            let batch: Vec<String> = group.iter().map(|&i| texts[i].clone()).collect();
            let started = Instant::now();
            let vectors = self.inner.embed_documents(&batch).await?;
            self.stats.lock().unwrap().embed_time += started.elapsed();
            let entries: Vec<(String, Vec<f32>)> = group.iter().zip(vectors).map(|(&i, v)| (keys[i].clone(), v)).collect();
            self.remember(&entries);
            if missing.len() > GROUP {
                eprintln!("  embedded {} of {} new texts", ((n + 1) * GROUP).min(missing.len()), missing.len());
            }
        }
        let cache = self.cache.lock().unwrap();
        Ok(keys.iter().map(|key| cache[key].clone()).collect())
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        let key = self.key("query", text);
        if let Some(vector) = self.cache.lock().unwrap().get(&key) {
            return Ok(vector.clone());
        }
        let started = Instant::now();
        let vector = self.inner.embed_query(text).await?;
        self.stats.lock().unwrap().embed_time += started.elapsed();
        self.remember(&[(key, vector.clone())]);
        Ok(vector)
    }

    fn identity(&self) -> EmbedderIdentity {
        self.inner.identity()
    }

    async fn current_digest(&self) -> Result<String, EmbedError> {
        self.inner.current_digest().await
    }

    async fn reconnect(&self, digest: String) -> Result<CachedEmbedder<E>, EmbedError> {
        // Its own cache key and file, since the key holds the digest.
        let directory = self.file.as_deref().and_then(Path::parent);
        Ok(CachedEmbedder::new(self.inner.reconnect(digest).await?, directory))
    }
}
