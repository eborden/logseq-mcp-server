//! The index store (ADR-0040 point 4, #786): one SQLite file holding chunk text, vectors and a manifest of what built them.
//!
//! It is a derived cache. Delete the file, or the directory it is in, and the server is slower and still right: the
//! reconciler (#788) builds it again, and a search without it is literal.
//!
//! - **Two handles, as two types.** [`IndexWriter`] is the reconciler's: it makes the file, holds the lease and changes it.
//!   [`IndexReader`] is what a tool call gets: a read-only connection with no way to write, so "a tool call never writes the
//!   index" is a fact of the types and of SQLite (`SQLITE_OPEN_READ_ONLY`), not a promise (BR-0002).
//! - **One writer.** A lease row in the file names the process that may write. A second server on the same file gets
//!   [`StoreError::LeaseHeld`] and reads. A lease that is not renewed runs out, so a crashed writer does not hold it for ever.
//!   [`inspect`] answers whether it is held, and for which model the index is built, without writing anything (#893).
//! - **A page is one transaction.** [`IndexWriter::replace_page`] swaps a page's chunks and its row together, so a reader
//!   sees the page old or new, and a failure midway leaves the old page. Doing it twice with the same record leaves the same state.
//! - **A page's name, and a move.** A page row carries the page's lowercase name ([`PageLabel`]) beside its uuid, so the reconciler can tell a page it
//!   holds from the same page under a new uuid (#801). [`IndexWriter::rekey_pages`] moves a page's row and chunks to the new uuid in one transaction and changes
//!   nothing else. The name is graph data: it is in this file only, and its `Debug` prints nothing of it.
//! - **A manifest, and a rebuild.** The file records the embedder, its digest and dimension, the prefixes, the chunker's
//!   version and the graph. [`IndexWriter::open`] empties a file built for anything else, and [`IndexReader::open`] refuses
//!   one, so vectors made two ways are never compared.
//! - **A deleted file stops the writer.** If the file or its directory is gone, or replaced by another, the writer stops
//!   writing (to the unlinked file nobody can read), says so once on stderr and returns [`StoreError::FileGone`]. The next
//!   [`IndexWriter::open`] makes the file again, and it is built from the start.
//! - **Everything is bounded.** Counts, sizes and scans have caps below, and a call that goes over one says so with an error
//!   or in its answer (BR-0006). Calls block, so [`IndexWriter::replace_page_within`] and the other `_within` methods run them
//!   on the blocking pool with a timeout, and interrupt SQLite when it passes.
//!
//! The file and its `-wal` and `-shm` files are the only things this module writes. It never logs a path's content, a
//! graph's name or a chunk's text (ADR-0004), and nothing here touches stdout.
//!
//! Vectors are stored as unit vectors in half precision (see `vector`), so a cosine is a dot product.

mod inspect;
mod path;
mod read;
mod reader;
mod schema;
mod types;
mod vector;
mod writer;

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, InterruptHandle};

pub use inspect::{Inspection, inspect};
pub use path::{INDEX_FILE_NAME, IndexPath, PathRefusal, default_index_path, repository_root};
pub use reader::IndexReader;
pub use schema::SCHEMA_VERSION;
pub use types::{
    Chunk, ContentHash, Coverage, GraphId, Hit, KeywordHit, Keywords, LeftOutPages, MAX_CHUNK_TEXT_BYTES, MAX_CHUNKS_PER_PAGE, MAX_GRAPH_ID_CHARS, MAX_HASH_CHARS, MAX_PAGE_NAME_CHARS,
    MAX_SIGNAL_CHARS, Manifest, ManifestField, MIN_HASH_CHARS, OpenOutcome, PageEntry, PageLabel, PageRecord, PageSignal, PageUuid, RebuildReason, TopK,
};
pub use writer::{IndexWriter, WriterOptions};

/// The most pages [`IndexWriter::indexed_pages`] lists. More is an error: a short list taken for the whole would be worse.
pub const MAX_INDEXED_PAGES: usize = 200_000;
/// The most pages one [`IndexWriter::touch_pages`] call marks as checked.
pub const MAX_TOUCHED_PAGES: usize = 1_000;
/// The most pages one [`IndexWriter::rekey_pages`] call moves, in one transaction.
pub const MAX_REKEYED_PAGES: usize = 1_000;
/// The most chunks one vector search compares with the query. A search that stops here says so ([`TopK::complete`]).
pub const MAX_SCAN_CHUNKS: usize = 500_000;
/// The most hits one vector search returns.
pub const MAX_TOP_K: usize = 200;
/// The most hits one keyword search returns.
pub const MAX_FTS_LIMIT: usize = 200;
/// The most words of a keyword query that are searched for. The rest are counted in [`Keywords::words_ignored`].
pub const MAX_KEYWORDS: usize = 32;
/// The most pages one vector search may be limited to.
pub const MAX_CANDIDATE_PAGES: usize = 1_000;
/// The most blocks one vector search may be limited to ([`IndexReader::top_k_in_blocks`]).
pub const MAX_CANDIDATE_BLOCKS: usize = 20_000;
/// How long SQLite waits on a lock another connection holds, before a call fails with [`StoreError::Busy`].
pub const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a writer's lease runs after its last write or heartbeat.
pub const DEFAULT_LEASE_TTL: Duration = Duration::from_secs(30);
/// How long a call made through a `_within` method may take. Over it, the call is interrupted and fails with [`StoreError::Timeout`].
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a store call failed, by what the caller should do about it. No variant carries a path, a graph's name or text from a chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// The path is not one the index may be at.
    Path(PathRefusal),
    /// There is no index file: nothing has built one, or it was deleted.
    Absent,
    /// The file is SQLite's, and has tables that are not this index's. It is left alone: it is not ours to empty. Choose another path.
    NotAnIndex,
    /// Another process holds the lease. Read the index, and try to write again later.
    LeaseHeld,
    /// This writer's lease ran out and another process has it. This handle writes no more; open a new one.
    LeaseLost,
    /// The file this handle was opened on is gone or has been replaced. Writes stop; open again to make a new index.
    FileGone,
    /// The index was built for another manifest, in these fields. Its vectors are not used.
    Mismatch(Vec<ManifestField>),
    /// The index has a layout this build doesn't read.
    SchemaVersion,
    /// The index's manifest can't be read.
    ManifestUnreadable,
    /// The input was refused. The message names what is wrong, never a value.
    Invalid(&'static str),
    /// The input or the index is over a bound.
    TooLarge(&'static str),
    /// A lock held by another connection did not clear in [`DEFAULT_BUSY_TIMEOUT`]. May work again soon.
    Busy,
    /// A `_within` call took too long and was interrupted.
    Timeout,
    /// The file system refused.
    Io(io::ErrorKind),
    /// SQLite failed. The text is SQLite's own message, which names a table or a constraint and no value.
    Sqlite(String),
    /// Something that can't be: a bug, or a file changed by something else.
    Internal(&'static str),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Path(refusal) => write!(f, "{refusal}"),
            StoreError::Absent => f.write_str("there is no semantic index file"),
            StoreError::NotAnIndex => f.write_str("the file at the index path is a database with other tables; choose another path for the index"),
            StoreError::LeaseHeld => f.write_str("another process is writing the semantic index"),
            StoreError::LeaseLost => f.write_str("this process is no longer the writer of the semantic index"),
            StoreError::FileGone => f.write_str("the semantic index file is gone or was replaced"),
            StoreError::Mismatch(fields) => {
                let names: Vec<&str> = fields.iter().map(|field| field.name()).collect();
                write!(f, "the semantic index was built for another {}", names.join(", "))
            }
            StoreError::SchemaVersion => f.write_str("the semantic index has a layout this version does not read"),
            StoreError::ManifestUnreadable => f.write_str("the semantic index's manifest can't be read"),
            StoreError::Invalid(message) | StoreError::TooLarge(message) | StoreError::Internal(message) => f.write_str(message),
            StoreError::Busy => f.write_str("the semantic index is locked by another connection"),
            StoreError::Timeout => f.write_str("a semantic index call took too long and was stopped"),
            StoreError::Io(kind) => write!(f, "the file system refused a semantic index operation ({kind})"),
            StoreError::Sqlite(message) => write!(f, "the semantic index database failed: {message}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<PathRefusal> for StoreError {
    fn from(refusal: PathRefusal) -> Self {
        StoreError::Path(refusal)
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        StoreError::Io(error.kind())
    }
}

/// SQLite's failure as a [`StoreError`]. A lock that outlasted the busy timeout is [`StoreError::Busy`], which may clear.
pub(crate) fn sql(error: rusqlite::Error) -> StoreError {
    match &error {
        rusqlite::Error::SqliteFailure(failure, _) if matches!(failure.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => StoreError::Busy,
        rusqlite::Error::SqliteFailure(failure, _) if failure.code == ErrorCode::NotADatabase => StoreError::NotAnIndex,
        _ => StoreError::Sqlite(error.to_string()),
    }
}

/// Make closing this connection leave the `-wal` and `-shm` files alone. SQLite deletes them by *name* when the last connection
/// to a database closes, and a connection whose file was deleted and made again would then delete the new index's. A connection
/// that is done with a file it no longer shares with the path (a stopped writer) calls this before it is dropped, and a reader,
/// which has nothing to checkpoint, calls it always.
pub(crate) fn leave_wal_alone(connection: &Connection) {
    // Failing to set it leaves the default, which is only a problem in the rare case above, and there is nowhere to report it.
    let _ = connection.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true);
}

/// Which file a handle was opened on: the device and inode on Unix, nothing elsewhere (where only "is it there" is checked).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileId(Option<(u64, u64)>);

impl FileId {
    /// The file at `path` now, or `Ok(None)` when there is none.
    pub(crate) fn of(path: &Path) -> Result<Option<FileId>, StoreError> {
        match std::fs::metadata(path) {
            Ok(metadata) => Ok(Some(FileId::from_metadata(&metadata))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(unix)]
    fn from_metadata(metadata: &std::fs::Metadata) -> FileId {
        use std::os::unix::fs::MetadataExt;
        FileId(Some((metadata.dev(), metadata.ino())))
    }

    #[cfg(not(unix))]
    fn from_metadata(_: &std::fs::Metadata) -> FileId {
        FileId(None)
    }

    /// Ok if the file at `path` is the one this id was taken from.
    pub(crate) fn check(self, path: &Path) -> Result<(), StoreError> {
        match FileId::of(path)? {
            Some(now) if now == self => Ok(()),
            _ => Err(StoreError::FileGone),
        }
    }
}

/// Run `work` on the blocking pool, and give up on it after `timeout`: the caller gets [`StoreError::Timeout`], SQLite is told to
/// stop the statement it is running (a scan, or a write, which is then rolled back), and work that has not started by then never starts. An interrupt that arrives between two statements, or during a commit, is lost, so after a [`StoreError::Timeout`] a write may or may not have landed: it is whole either way, and a caller repeats it. A call
/// that is only queued, because the pool is busy, would otherwise run to its end after nobody is waiting for it, and SQLite
/// forgets an interrupt that arrives before a statement has begun.
pub(crate) async fn within<T: Send + 'static>(
    timeout: Duration,
    interrupt: Arc<InterruptHandle>,
    work: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    let given_up = Arc::new(AtomicBool::new(false));
    let seen_by_work = Arc::clone(&given_up);
    let task = tokio::task::spawn_blocking(move || if seen_by_work.load(Ordering::SeqCst) { Err(StoreError::Timeout) } else { work() });
    match tokio::time::timeout(timeout, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(StoreError::Internal("a semantic index call panicked")),
        Err(_) => {
            given_up.store(true, Ordering::SeqCst);
            interrupt.interrupt();
            Err(StoreError::Timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// A statement that never ends by itself.
    const FOR_EVER: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c";

    #[tokio::test]
    async fn a_call_over_its_time_is_given_up_on_and_sqlite_is_told_to_stop() {
        let connection = Connection::open_in_memory().unwrap();
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let (started, has_started) = mpsc::channel();
        let (finished, has_finished) = mpsc::channel();
        let result = within(Duration::from_millis(500), interrupt, move || {
            started.send(()).unwrap();
            finished.send(connection.query_row(FOR_EVER, [], |row| row.get::<_, i64>(0)).is_err()).unwrap();
            Ok(())
        })
        .await;
        assert_eq!(result, Err(StoreError::Timeout));
        // If the pool was too slow to start the call in half a second, the call was never run, which is the other path (below).
        if has_started.try_recv().is_ok() {
            assert_eq!(has_finished.recv_timeout(Duration::from_secs(10)), Ok(true), "the interrupt made the statement fail, so the thread did not keep spinning");
        }
    }

    #[test]
    fn a_call_that_was_only_queued_when_it_timed_out_never_runs() {
        // One blocking thread, busy for longer than the timeout: the second call is queued behind it.
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        let ran = Arc::new(AtomicBool::new(false));
        let result = runtime.block_on(async {
            let _busy = tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(400)));
            let connection = Connection::open_in_memory().unwrap();
            let seen = Arc::clone(&ran);
            within(Duration::from_millis(50), Arc::new(connection.get_interrupt_handle()), move || {
                seen.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
        });
        assert_eq!(result, Err(StoreError::Timeout));
        runtime.shutdown_timeout(Duration::from_secs(5));
        assert!(!ran.load(Ordering::SeqCst), "work that nobody is waiting for must not start");
    }

    #[tokio::test]
    async fn a_call_that_panics_is_an_error_and_not_a_hang() {
        let connection = Connection::open_in_memory().unwrap();
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let result: Result<(), StoreError> = within(Duration::from_secs(5), interrupt, || panic!("simulated")).await;
        assert_eq!(result, Err(StoreError::Internal("a semantic index call panicked")));
    }
}
