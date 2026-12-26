//! The values that go into and come out of the store. Each is parsed once, where it is made (foundations 4.2),
//! so the code that writes SQL never meets a blank uuid, a vector of the wrong length or a text too big to keep.

use std::collections::HashSet;
use std::num::NonZeroUsize;

use crate::edn::{BlockUuid, PageName};
use crate::semantic::embedder::EmbedderIdentity;

use super::StoreError;

/// The longest graph identifier, in characters. It is a name or a path, never content.
pub const MAX_GRAPH_ID_CHARS: usize = 1024;
/// The longest change signal, in characters.
pub const MAX_SIGNAL_CHARS: usize = 128;
/// The longest content hash, in characters (a SHA-512 in hex).
pub const MAX_HASH_CHARS: usize = 128;
/// The shortest content hash, in characters. A hash this short is no more than a checksum, and is still kept as given.
pub const MIN_HASH_CHARS: usize = 8;
/// The longest page name the index keeps, in characters.
pub const MAX_PAGE_NAME_CHARS: usize = 1024;
/// The most chunks one page may hold. A chunker that goes over this has a bug, and the page is refused rather than cut.
pub const MAX_CHUNKS_PER_PAGE: usize = 2_000;
/// The most bytes of text one chunk may hold.
pub const MAX_CHUNK_TEXT_BYTES: usize = 32 * 1024;

/// The stable identifier of the graph an index belongs to (ADR-0040 point 4): its name or path, never any of its content.
#[derive(Clone, PartialEq, Eq)]
pub struct GraphId(String);

impl GraphId {
    /// A non-blank string of at most [`MAX_GRAPH_ID_CHARS`] characters without control characters.
    pub fn parse(value: &str) -> Result<GraphId, StoreError> {
        let well_formed = !value.trim().is_empty() && value.chars().count() <= MAX_GRAPH_ID_CHARS && !value.chars().any(char::is_control);
        if well_formed { Ok(GraphId(value.to_owned())) } else { Err(StoreError::Invalid("the graph identifier must be a non-blank string without control characters, of at most 1024 characters")) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A graph's name can be a path with a user name in it: never print it (ADR-0004).
impl std::fmt::Debug for GraphId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GraphId(<redacted>)")
    }
}

/// What an index was built for (ADR-0040 point 3 and 4): the embedder's identity (model name, digest, dimension and the two
/// prefixes), the chunker's version, and the graph. A change to any of them rebuilds the index, since vectors made another way
/// can't be compared with vectors made this way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub embedder: EmbedderIdentity,
    /// The version of the chunking rules. The chunker (a later sub-issue) raises it when it changes what a chunk is.
    pub chunker_version: u32,
    pub graph: GraphId,
}

/// One field of a [`Manifest`]. Names the field, never its value (a graph's name may be a path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestField {
    Model,
    Digest,
    Dimension,
    QueryPrefix,
    DocumentPrefix,
    ChunkerVersion,
    Graph,
}

impl ManifestField {
    pub fn name(self) -> &'static str {
        match self {
            ManifestField::Model => "model",
            ManifestField::Digest => "model digest",
            ManifestField::Dimension => "dimension",
            ManifestField::QueryPrefix => "query prefix",
            ManifestField::DocumentPrefix => "document prefix",
            ManifestField::ChunkerVersion => "chunker version",
            ManifestField::Graph => "graph",
        }
    }
}

impl Manifest {
    /// The fields that differ between `self` and `other`, in a fixed order; empty when the two are the same. A digest that one
    /// has and the other lacks differs: the store compares what the embedder reports exactly, and what to report when an
    /// endpoint gives no digest is for the embedder.
    pub fn differences(&self, other: &Manifest) -> Vec<ManifestField> {
        let (a, b) = (&self.embedder, &other.embedder);
        [
            (ManifestField::Model, a.name != b.name),
            (ManifestField::Digest, a.digest != b.digest),
            (ManifestField::Dimension, a.dimension != b.dimension),
            (ManifestField::QueryPrefix, a.query_prefix != b.query_prefix),
            (ManifestField::DocumentPrefix, a.document_prefix != b.document_prefix),
            (ManifestField::ChunkerVersion, self.chunker_version != other.chunker_version),
            (ManifestField::Graph, self.graph != other.graph),
        ]
        .into_iter()
        .filter_map(|(field, differs)| differs.then_some(field))
        .collect()
    }

    pub fn dimension(&self) -> NonZeroUsize {
        self.embedder.dimension
    }
}

/// A page's uuid.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PageUuid(BlockUuid);

impl PageUuid {
    /// A uuid in 8-4-4-4-12 form, as [`BlockUuid::parse`] reads one.
    pub fn parse(value: &str) -> Result<PageUuid, StoreError> {
        BlockUuid::parse(value).map(PageUuid).map_err(|_| StoreError::Invalid("a page uuid must be a uuid"))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// A page's name as the index keeps it (#801): lowercase, as [`PageName`] makes it, beside the page's uuid. It is how the reconciler
/// knows a page it sees under a new uuid is a page it holds. It is graph data, like a chunk's text, so it lives in the index file
/// and nowhere else: `Debug` prints nothing of it, no error carries it and nothing logs it (ADR-0004, BR-0001).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PageLabel(PageName);

impl PageLabel {
    /// `name` lowercased, when it is not blank and at most [`MAX_PAGE_NAME_CHARS`] characters.
    pub fn new(name: &str) -> Result<PageLabel, StoreError> {
        if name.trim().is_empty() {
            return Err(StoreError::Invalid("a page's name must not be blank"));
        }
        if name.chars().count() > MAX_PAGE_NAME_CHARS {
            return Err(StoreError::TooLarge("a page's name is over 1024 characters"));
        }
        Ok(PageLabel(PageName::new(name)))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for PageLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PageLabel(<redacted>)")
    }
}

/// Pages a reader leaves out of what it ranks and counts ([`IndexReader::leaving_out`](super::IndexReader::leaving_out)): the memory
/// pages (ADR-0047 point 8). A page is named by its uuid or by its name, and either is enough: the name holds for a page LogSeq gave a
/// new uuid since it was indexed (#801), the uuid for one renamed since. `Debug` prints the count only, since names are graph data.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct LeftOutPages {
    uuids: Vec<PageUuid>,
    names: Vec<PageLabel>,
}

impl LeftOutPages {
    pub fn new(uuids: &[PageUuid], names: &[PageLabel]) -> LeftOutPages {
        LeftOutPages { uuids: uuids.to_vec(), names: names.to_vec() }
    }

    /// The uuids and the names as two JSON lists, for a query to bind, or `None` when there is no page to leave out.
    pub(super) fn as_json(&self) -> Result<Option<[String; 2]>, StoreError> {
        if self.uuids.is_empty() && self.names.is_empty() {
            return Ok(None);
        }
        let list = |values: Vec<&str>| serde_json::to_string(&values).map_err(|_| StoreError::Internal("the pages to leave out could not be written as JSON"));
        Ok(Some([list(self.uuids.iter().map(PageUuid::as_str).collect())?, list(self.names.iter().map(PageLabel::as_str).collect())?]))
    }
}

impl std::fmt::Debug for LeftOutPages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LeftOutPages({} uuids, {} names)", self.uuids.len(), self.names.len())
    }
}

/// A hash of some content, as lowercase hex of [`MIN_HASH_CHARS`] to [`MAX_HASH_CHARS`] characters. Which hash is the chunker's choice.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ContentHash(String);

impl ContentHash {
    pub fn parse(value: &str) -> Result<ContentHash, StoreError> {
        let well_formed = (MIN_HASH_CHARS..=MAX_HASH_CHARS).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit());
        if well_formed { Ok(ContentHash(value.to_ascii_lowercase())) } else { Err(StoreError::Invalid("a content hash must be 8 to 128 hexadecimal digits")) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What the reconciler compares to learn that a page changed: opaque to the store, and which signal LogSeq offers is for the
/// reconciler to decide (#783, #788). A string of at most [`MAX_SIGNAL_CHARS`] characters without control characters; empty is a
/// page with no signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSignal(String);

impl PageSignal {
    pub fn parse(value: &str) -> Result<PageSignal, StoreError> {
        let well_formed = value.chars().count() <= MAX_SIGNAL_CHARS && !value.chars().any(char::is_control);
        if well_formed { Ok(PageSignal(value.to_owned())) } else { Err(StoreError::Invalid("a page's change signal must be at most 128 characters without control characters")) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One piece of a page's text and its vector. `Debug` prints the block, the hash and the lengths, never the text or the vector,
/// so `{:?}` of a chunk (in a log line or a failing assertion) puts none of the user's block text on a stream (ADR-0004).
#[derive(Clone, PartialEq)]
pub struct Chunk {
    pub(super) block: BlockUuid,
    pub(super) hash: ContentHash,
    pub(super) text: String,
    pub(super) vector: Vec<f32>,
}

impl std::fmt::Debug for Chunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chunk").field("block", &self.block).field("hash", &self.hash).field("text", &format_args!("<redacted, {} bytes>", self.text.len())).field("vector", &format_args!("<{} coordinates>", self.vector.len())).finish()
    }
}

impl Chunk {
    /// A chunk of `block` with `text` (not blank, at most [`MAX_CHUNK_TEXT_BYTES`]) and its `vector`. The vector is checked against
    /// the index's dimension when the page is written, since the chunk doesn't know it.
    pub fn new(block: BlockUuid, hash: ContentHash, text: &str, vector: Vec<f32>) -> Result<Chunk, StoreError> {
        if text.trim().is_empty() {
            return Err(StoreError::Invalid("a chunk's text must not be blank"));
        }
        if text.len() > MAX_CHUNK_TEXT_BYTES {
            return Err(StoreError::TooLarge("a chunk's text is over 32 KiB"));
        }
        Ok(Chunk { block, hash, text: text.to_owned(), vector })
    }
}

/// Everything the index keeps of one page: the row that says what it was built from, and its chunks. Replaces the page whole.
/// `Debug` prints the chunks redacted (see [`Chunk`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PageRecord {
    pub(super) page: PageUuid,
    pub(super) label: PageLabel,
    pub(super) signal: PageSignal,
    pub(super) content_hash: ContentHash,
    pub(super) chunks: Vec<Chunk>,
}

impl PageRecord {
    /// A page with at most [`MAX_CHUNKS_PER_PAGE`] chunks. A chunk that repeats an earlier one's block and hash is dropped: same block and
    /// same hash is the same text, so nothing is lost, and the index could not hold both. A page with no chunks is valid: it records
    /// that the page was looked at and has nothing to search.
    pub fn new(page: PageUuid, label: PageLabel, signal: PageSignal, content_hash: ContentHash, chunks: Vec<Chunk>) -> Result<PageRecord, StoreError> {
        if chunks.len() > MAX_CHUNKS_PER_PAGE {
            return Err(StoreError::TooLarge("a page has more than 2000 chunks"));
        }
        let mut seen = HashSet::new();
        let chunks = chunks.into_iter().filter(|chunk| seen.insert((chunk.block.clone(), chunk.hash.clone()))).collect();
        Ok(PageRecord { page, label, signal, content_hash, chunks })
    }

    pub fn page(&self) -> &PageUuid {
        &self.page
    }
}

/// A page the index holds, with what it was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageEntry {
    pub page: PageUuid,
    /// The page's name when it was written (#801), to tell the same page under another uuid. Never printed.
    pub label: PageLabel,
    pub signal: PageSignal,
    pub content_hash: ContentHash,
    /// When the page was last written or last found unchanged by the reconciler's content-hash sweep (#802), in milliseconds. The sweep reads
    /// the pages with the smallest value first. It is the `indexed_at_ms` column: a write sets it, and so does [`super::IndexWriter::touch_pages`].
    pub checked_at_ms: i64,
}

/// How an index was opened for writing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenOutcome {
    /// There was no index (no file, or an empty one): a new one was made.
    Created,
    /// The index matched the manifest and is kept as it was.
    Reused,
    /// The index was built for something else, and was emptied for this manifest. Its pages are to be built again.
    Rebuilt(RebuildReason),
}

/// Why an index was emptied. Never carries a value from the old index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebuildReason {
    /// The manifest differs in these fields (never empty).
    Changed(Vec<ManifestField>),
    /// The file has another schema version than this build writes.
    SchemaVersion,
    /// The file has this schema's tables but its manifest can't be read.
    ManifestUnreadable,
}

/// What the index holds. `last_reconciled_ms` is when the reconciler last finished a pass (#788 sets it), or `None` before the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coverage {
    pub pages: u64,
    pub chunks: u64,
    pub last_reconciled_ms: Option<i64>,
}

/// A chunk ranked by cosine similarity to a query. `Debug` leaves the text out, as [`Chunk`]'s does.
#[derive(Clone, PartialEq)]
pub struct Hit {
    pub block: BlockUuid,
    pub page: PageUuid,
    pub hash: ContentHash,
    pub text: String,
    /// The cosine similarity, from -1 to 1 (within half-precision error of it). Higher is nearer.
    pub score: f32,
}

impl std::fmt::Debug for Hit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hit")
            .field("block", &self.block)
            .field("page", &self.page)
            .field("hash", &self.hash)
            .field("text", &format_args!("<redacted, {} bytes>", self.text.len()))
            .field("score", &self.score)
            .finish()
    }
}

/// The answer of a vector search, and whether it looked at everything it could have (BR-0006).
#[derive(Debug, Clone, PartialEq)]
pub struct TopK {
    /// At most `k` hits, nearest first. Equal scores come in the order the chunks were first stored.
    pub hits: Vec<Hit>,
    /// The chunks compared with the query.
    pub scanned: usize,
    /// False when the scan stopped at [`super::MAX_SCAN_CHUNKS`], so a nearer chunk may exist past it.
    pub complete: bool,
}

/// A chunk that matched a keyword search.
#[derive(Debug, Clone, PartialEq)]
pub struct KeywordHit {
    pub block: BlockUuid,
    pub page: PageUuid,
    pub hash: ContentHash,
    /// SQLite's `bm25` rank: lower, and negative, is a better match.
    pub rank: f64,
}

/// The answer of a keyword search.
#[derive(Debug, Clone, PartialEq)]
pub struct Keywords {
    /// At most `limit` hits, best first.
    pub hits: Vec<KeywordHit>,
    /// Words of the query left out because it had more than [`super::MAX_KEYWORDS`] or because a word was over 64 characters (it could match no token); nonzero means the search was narrower than asked.
    pub words_ignored: usize,
}
