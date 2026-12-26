//! The reader: the only handle a tool call gets. It has no method that writes, and its connection is opened
//! read-only, so SQLite itself refuses a write through it (BR-0002, ADR-0040).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, InterruptHandle, OpenFlags, TransactionBehavior};

use super::schema::{SCHEMA_VERSION, read_manifest, user_version};
use super::read::Candidates;
use super::{Coverage, FileId, IndexPath, Keywords, LeftOutPages, Manifest, PageEntry, PageUuid, StoreError, TopK, leave_wal_alone, read, sql, within};
use crate::edn::BlockUuid;

/// A read-only view of the index, for the manifest it was opened with. Cloning shares one connection.
///
/// Every call reads one snapshot, so a page being replaced is seen whole, old or new. Every call also checks that the file
/// still holds the manifest the reader was opened for, so an index rebuilt for another model or graph in the meantime
/// is refused ([`StoreError::Mismatch`]) and never ranked against the wrong vectors.
#[derive(Clone)]
pub struct IndexReader {
    shared: Arc<Shared>,
    /// The pages this view ranks and counts nothing of ([`IndexReader::leaving_out`]). None, unless asked
    left_out: Arc<LeftOutPages>,
}

struct Shared {
    connection: Mutex<Connection>,
    interrupt: Arc<InterruptHandle>,
    path: IndexPath,
    file: FileId,
    expected: Manifest,
}

impl IndexReader {
    /// Open the index at `path` for reading, if it was built for `expected`.
    ///
    /// Fails with [`StoreError::Absent`] when there is no file (nothing is created), [`StoreError::Mismatch`] naming the fields
    /// when it was built for something else, and [`StoreError::SchemaVersion`] or [`StoreError::ManifestUnreadable`] when this
    /// build can't read it. Every one of them is the caller's cue to fall back to a literal search and say why.
    pub fn open(path: &IndexPath, expected: &Manifest, busy_timeout: Duration) -> Result<IndexReader, StoreError> {
        let file = FileId::of(path.as_path())?.ok_or(StoreError::Absent)?;
        let connection = Connection::open_with_flags(path.as_path(), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(sql)?;
        connection.busy_timeout(busy_timeout).map_err(sql)?;
        // A reader never has a log to checkpoint, and closing it must never delete one a writer is using.
        leave_wal_alone(&connection);
        // Belt and braces: the connection is read-only, and this makes a statement that would write fail to prepare.
        connection.pragma_update(None, "query_only", true).map_err(sql)?;
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let shared = Arc::new(Shared { connection: Mutex::new(connection), interrupt, path: path.clone(), file, expected: expected.clone() });
        let reader = IndexReader { shared, left_out: Arc::default() };
        reader.snapshot(|_| Ok(()))?;
        Ok(reader)
    }

    /// The same view without `pages`: no search of it lists a chunk of theirs, by meaning or by words, their chunks take no place
    /// among the `k` or `limit` hits, and [`IndexReader::coverage`] does not count them. [`IndexReader::indexed_pages`] is the
    /// whole index still.
    pub fn leaving_out(&self, pages: LeftOutPages) -> IndexReader {
        IndexReader { shared: Arc::clone(&self.shared), left_out: Arc::new(pages) }
    }

    /// The `k` chunks nearest `query` by cosine similarity, over every page or only `pages`. `query` is the embedding of the
    /// query text, in the index's dimension. A scan of [`super::MAX_SCAN_CHUNKS`] chunks says so in [`TopK::complete`].
    pub fn top_k(&self, query: &[f32], k: usize, pages: Option<&[PageUuid]>) -> Result<TopK, StoreError> {
        let dimension = self.shared.expected.dimension().get();
        self.snapshot(|connection| read::top_k(connection, dimension, query, k, pages.map_or(Candidates::All, Candidates::Pages), &self.left_out))
    }

    /// [`IndexReader::top_k`] over the chunks anchored at `blocks` only (at most [`super::MAX_CANDIDATE_BLOCKS`]): the search of a caller that
    /// has already filtered the graph's blocks, so ranking is over exactly that set and no hit is dropped after the fact. A block with no chunk
    /// is not in the answer, and nothing here says which: a caller that needs to know compares the hits with `blocks`.
    pub fn top_k_in_blocks(&self, query: &[f32], k: usize, blocks: &[BlockUuid]) -> Result<TopK, StoreError> {
        let dimension = self.shared.expected.dimension().get();
        self.snapshot(|connection| read::top_k(connection, dimension, query, k, Candidates::Blocks(blocks), &self.left_out))
    }

    /// A keyword search over the text of the chunks, best match first, at most `limit` (1 to [`super::MAX_FTS_LIMIT`]) hits.
    pub fn keywords(&self, text: &str, limit: usize) -> Result<Keywords, StoreError> {
        self.snapshot(|connection| read::keywords(connection, text, limit, &self.left_out))
    }

    /// A keyword search for the chunks that hold every word of the query, best match first, at most `limit` hits (#790). A query with a word
    /// the search can't use matches nothing, and `words_ignored` says so.
    pub fn keywords_every_word(&self, text: &str, limit: usize) -> Result<Keywords, StoreError> {
        self.snapshot(|connection| read::keywords_every_word(connection, text, limit, &self.left_out))
    }

    /// What the index holds, and when it was last reconciled.
    pub fn coverage(&self) -> Result<Coverage, StoreError> {
        self.snapshot(|connection| read::coverage(connection, &self.left_out))
    }

    /// Every page the index holds, with its signal and hash.
    pub fn indexed_pages(&self) -> Result<Vec<PageEntry>, StoreError> {
        self.snapshot(read::indexed_pages)
    }

    /// [`IndexReader::top_k`] on the blocking pool, interrupted after `timeout`.
    pub async fn top_k_within(&self, timeout: Duration, query: Vec<f32>, k: usize, pages: Option<Vec<PageUuid>>) -> Result<TopK, StoreError> {
        let reader = self.clone();
        within(timeout, self.shared.interrupt.clone(), move || reader.top_k(&query, k, pages.as_deref())).await
    }

    /// [`IndexReader::top_k_in_blocks`] on the blocking pool, interrupted after `timeout`.
    pub async fn top_k_in_blocks_within(&self, timeout: Duration, query: Vec<f32>, k: usize, blocks: Vec<BlockUuid>) -> Result<TopK, StoreError> {
        let reader = self.clone();
        within(timeout, self.shared.interrupt.clone(), move || reader.top_k_in_blocks(&query, k, &blocks)).await
    }

    /// [`IndexReader::keywords`] on the blocking pool, interrupted after `timeout`.
    pub async fn keywords_within(&self, timeout: Duration, text: String, limit: usize) -> Result<Keywords, StoreError> {
        let reader = self.clone();
        within(timeout, self.shared.interrupt.clone(), move || reader.keywords(&text, limit)).await
    }

    /// [`IndexReader::keywords_every_word`] on the blocking pool, interrupted after `timeout`.
    pub async fn keywords_every_word_within(&self, timeout: Duration, text: String, limit: usize) -> Result<Keywords, StoreError> {
        let reader = self.clone();
        within(timeout, self.shared.interrupt.clone(), move || reader.keywords_every_word(&text, limit)).await
    }

    /// [`IndexReader::coverage`] on the blocking pool, interrupted after `timeout`.
    pub async fn coverage_within(&self, timeout: Duration) -> Result<Coverage, StoreError> {
        let reader = self.clone();
        within(timeout, self.shared.interrupt.clone(), move || reader.coverage()).await
    }

    /// Run `read` on one snapshot of a file that is the one this reader opened and still holds its manifest.
    fn snapshot<T>(&self, read: impl FnOnce(&Connection) -> Result<T, StoreError>) -> Result<T, StoreError> {
        let shared = &self.shared;
        shared.file.check(shared.path.as_path())?;
        let mut connection = shared.connection.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = connection.transaction_with_behavior(TransactionBehavior::Deferred).map_err(sql)?;
        if user_version(&tx)? != SCHEMA_VERSION {
            return Err(StoreError::SchemaVersion);
        }
        let stored = read_manifest(&tx)?.ok_or(StoreError::ManifestUnreadable)?;
        let differences = shared.expected.differences(&stored);
        if !differences.is_empty() {
            return Err(StoreError::Mismatch(differences));
        }
        read(&tx)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DEFAULT_BUSY_TIMEOUT, GraphId, IndexWriter, WriterOptions};
    use super::*;
    use crate::semantic::embedder::EmbedderIdentity;
    use std::num::NonZeroUsize;

    #[test]
    fn sqlite_itself_refuses_a_write_through_the_readers_connection() {
        let directory = std::env::temp_dir().join(format!("logseq-mcp-reader-{}", std::process::id()));
        let manifest = Manifest {
            embedder: EmbedderIdentity {
                name: "m".into(),
                digest: String::new(),
                dimension: NonZeroUsize::new(4).unwrap(),
                query_prefix: String::new(),
                document_prefix: String::new(),
            },
            chunker_version: 1,
            graph: GraphId::parse("g").unwrap(),
        };
        let path = IndexPath::parse(&directory.join("semantic-index.sqlite"), &[]).unwrap();
        let (writer, _) = IndexWriter::open(&path, &manifest, &WriterOptions::default()).unwrap();
        let reader = IndexReader::open(&path, &manifest, DEFAULT_BUSY_TIMEOUT).unwrap();
        {
            let connection = reader.shared.connection.lock().unwrap();
            for statement in ["DELETE FROM chunk", "UPDATE meta SET graph_id = 'x'", "INSERT INTO page VALUES ('a', 'n', 'b', 'c', 0, 0)", "DROP TABLE chunk", "UPDATE lease SET holder = 'me'"] {
                let error = connection.execute(statement, []).expect_err(statement);
                assert!(error.to_string().contains("readonly") || error.to_string().contains("read-only") || error.to_string().contains("query_only"), "{statement}: {error}");
            }
            // And the one write a connection can do without a statement, a pragma that changes the file, is refused too.
            assert!(connection.pragma_update(None, "user_version", 7).is_err());
        }
        drop((reader, writer));
        let _ = std::fs::remove_dir_all(&directory);
    }
}
