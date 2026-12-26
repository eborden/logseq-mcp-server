//! The writer: the one handle that can change the index, held by the reconciler (ADR-0040 point 4).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, InterruptHandle, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::dates::Clock;
use crate::edn::BlockUuid;

use super::schema::{self, ensure_lease_table};
use super::vector::pack_unit;
use super::{
    ContentHash, Coverage, DEFAULT_BUSY_TIMEOUT, DEFAULT_LEASE_TTL, FileId, IndexPath, LeftOutPages, Manifest, OpenOutcome, PageEntry, PageRecord, PageUuid, StoreError, leave_wal_alone, read, sql, within,
};

/// How a writer is opened. The default is what the server uses; tests change the clock and the lease.
#[derive(Debug, Clone, Copy)]
pub struct WriterOptions {
    /// How long SQLite waits on a lock another connection holds.
    pub busy_timeout: Duration,
    /// How long the lease runs after each write.
    pub lease_ttl: Duration,
    /// Where the lease's times come from.
    pub clock: Clock,
}

impl Default for WriterOptions {
    fn default() -> Self {
        WriterOptions { busy_timeout: DEFAULT_BUSY_TIMEOUT, lease_ttl: DEFAULT_LEASE_TTL, clock: Clock::System }
    }
}

const RUNNING: u8 = 0;
const STOPPED_FILE_GONE: u8 = 1;
const STOPPED_LEASE_LOST: u8 = 2;

/// The handle that writes the index. Cloning shares the one connection, so clones are one writer; a call from any of them
/// waits for the others. Dropping the last clone gives the lease up.
#[derive(Clone)]
pub struct IndexWriter {
    core: Arc<Core>,
}

struct Core {
    connection: Mutex<Connection>,
    interrupt: Arc<InterruptHandle>,
    path: IndexPath,
    file: FileId,
    holder: String,
    manifest: Manifest,
    clock: Clock,
    lease_ttl: Duration,
    state: AtomicU8,
}

impl IndexWriter {
    /// Open the index at `path` for `manifest`: make it if there is none, keep it if it was built for `manifest`, empty it
    /// otherwise, and take the lease. The outcome says which. Fails with [`StoreError::LeaseHeld`], and touches nothing
    /// in the file, when another process holds the lease: open an [`super::IndexReader`] then.
    ///
    /// The directory is made if it is not there (mode 0700 on Unix) and so is the file (0600): it holds text from the graph.
    pub fn open(path: &IndexPath, manifest: &Manifest, options: &WriterOptions) -> Result<(IndexWriter, OpenOutcome), StoreError> {
        make_private_file(path.as_path())?;
        let mut connection = Connection::open_with_flags(path.as_path(), OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(sql)?;
        connection.busy_timeout(options.busy_timeout).map_err(sql)?;
        // Before the first write of any kind, so a database that isn't ours is left as it was found.
        schema::check_ours(&connection)?;
        let mode: String = connection.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0)).map_err(sql)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::Internal("the file system does not support the write-ahead log the index needs"));
        }
        connection.pragma_update(None, "synchronous", "NORMAL").map_err(sql)?;

        let holder = new_holder();
        let now = options.clock.now_ms();
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql)?;
        ensure_lease_table(&tx)?;
        take_lease(&tx, &holder, now, options.lease_ttl)?;
        let outcome = schema::prepare(&tx, manifest)?;
        tx.commit().map_err(sql)?;

        let file = FileId::of(path.as_path())?.ok_or(StoreError::FileGone)?;
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let core = Core {
            connection: Mutex::new(connection),
            interrupt,
            path: path.clone(),
            file,
            holder,
            manifest: manifest.clone(),
            clock: options.clock,
            lease_ttl: options.lease_ttl,
            state: AtomicU8::new(RUNNING),
        };
        Ok((IndexWriter { core: Arc::new(core) }, outcome))
    }

    /// What this index was opened for.
    pub fn manifest(&self) -> &Manifest {
        &self.core.manifest
    }

    /// Replace everything the index holds of `record`'s page, in one transaction: the page's chunks that are not in `record` go, the
    /// ones in it are written (a chunk that is already there is updated in place), and the page's row is written. A failure
    /// anywhere leaves the page as it was. The same record twice leaves the same state.
    ///
    /// A vector of another length than the manifest's dimension, or one that can't be a direction, refuses the whole page
    /// before anything is written. Stops the writer with [`StoreError::LeaseLost`] if another process took the lease.
    pub fn replace_page(&self, record: &PageRecord) -> Result<(), StoreError> {
        let dimension = self.core.manifest.dimension().get();
        let mut packed = Vec::with_capacity(record.chunks.len());
        for chunk in &record.chunks {
            if chunk.vector.len() != dimension {
                return Err(StoreError::Invalid("a chunk's vector is not the index's dimension"));
            }
            packed.push(pack_unit(&chunk.vector)?);
        }
        self.core.write(|tx, now| replace(tx, record, &packed, now))
    }

    /// Forget a page and its chunks, in one transaction. True if the index held it.
    pub fn remove_page(&self, page: &PageUuid) -> Result<bool, StoreError> {
        self.core.write(|tx, _| {
            tx.execute("DELETE FROM chunk WHERE page_uuid = ?1", [page.as_str()]).map_err(sql)?;
            Ok(tx.execute("DELETE FROM page WHERE page_uuid = ?1", [page.as_str()]).map_err(sql)? > 0)
        })
    }

    /// Move pages to the uuid LogSeq gives them now (#801): each `(old, new)` is the page the index holds under `old`, seen again under `new`. The page's
    /// row and its chunks change their key and nothing else: the signal, the content hash, the vectors, the text and the time it was last checked stay, and
    /// nothing is embedded. All the moves are one transaction. The answer is one flag per pair, in order: true when the page is under `new` after the call
    /// (moved now, or already there and `old` gone, so a repeat after a [`StoreError::Timeout`] reads the same), false when it is left as it was
    /// (`old` is not held, or `new` is held as well as `old`: two pages, which is not a move). At most [`super::MAX_REKEYED_PAGES`] pairs.
    pub fn rekey_pages(&self, moves: &[(PageUuid, PageUuid)]) -> Result<Vec<bool>, StoreError> {
        if moves.len() > super::MAX_REKEYED_PAGES {
            return Err(StoreError::TooLarge("more than 1000 pages were re-keyed at once"));
        }
        self.core.write(|tx, _| {
            let held = |uuid: &PageUuid| -> Result<bool, StoreError> {
                tx.query_row("SELECT EXISTS (SELECT 1 FROM page WHERE page_uuid = ?1)", [uuid.as_str()], |row| row.get(0)).map_err(sql)
            };
            let mut moved = Vec::with_capacity(moves.len());
            for (old, new) in moves {
                moved.push(match (old == new, held(old)?, held(new)?) {
                    (false, true, false) => {
                        tx.execute("UPDATE chunk SET page_uuid = ?1 WHERE page_uuid = ?2", [new.as_str(), old.as_str()]).map_err(sql)?;
                        tx.execute("UPDATE page SET page_uuid = ?1 WHERE page_uuid = ?2", [new.as_str(), old.as_str()]).map_err(sql)?;
                        true
                    }
                    (false, false, true) => true,
                    _ => false,
                });
            }
            Ok(moved)
        })
    }

    /// Mark pages as checked now without changing what the index holds of them: their `checked_at_ms` moves to the time of the call, or to one
    /// millisecond past the latest any page has when the clock is behind it (a clock set back must not leave the pages just checked the
    /// oldest ones, or the sweep would read them again and never reach the rest). A page the index does not hold is skipped. Returns the
    /// pages marked. At most [`super::MAX_TOUCHED_PAGES`], in one transaction.
    pub fn touch_pages(&self, pages: &[PageUuid]) -> Result<u64, StoreError> {
        if pages.len() > super::MAX_TOUCHED_PAGES {
            return Err(StoreError::TooLarge("more than 1000 pages were marked as checked at once"));
        }
        self.core.write(|tx, now| {
            let stamp: i64 = tx
                .query_row("SELECT MAX(?1, COALESCE(MAX(indexed_at_ms), 0) + 1) FROM page", [now], |row| row.get(0))
                .map_err(sql)?;
            let mut update = tx.prepare("UPDATE page SET indexed_at_ms = ?1 WHERE page_uuid = ?2").map_err(sql)?;
            let mut marked = 0;
            for page in pages {
                marked += update.execute(params![stamp, page.as_str()]).map_err(sql)? as u64;
            }
            Ok(marked)
        })
    }

    /// Record that a reconciliation pass has finished now (the "last reconciled" time of [`Coverage`]).
    pub fn mark_reconciled(&self) -> Result<(), StoreError> {
        self.core.write(|tx, now| tx.execute("UPDATE meta SET last_reconciled_ms = ?1 WHERE id = 1", [now]).map(|_| ()).map_err(sql))
    }

    /// Renew the lease without writing anything else, for a writer that has nothing to write for a while.
    pub fn heartbeat(&self) -> Result<(), StoreError> {
        self.core.write(|_, _| Ok(()))
    }

    /// Every page the index holds with the signal and hash it was built from, by page uuid. Over [`super::MAX_INDEXED_PAGES`] is an error.
    pub fn indexed_pages(&self) -> Result<Vec<PageEntry>, StoreError> {
        let connection = self.core.live()?;
        read::indexed_pages(&connection)
    }

    /// The vector the index already holds for each of `keys` (a block and the hash of its chunk's text), as the unit vector it stores, so
    /// the reconciler embeds only the chunks that are new. A key the index does not hold has no entry. The same block and hash is the same
    /// text, so a stored vector is as good as a new one, wherever in the index it is (a block moved to another page keeps it).
    /// At most [`super::MAX_CHUNKS_PER_PAGE`] keys.
    pub fn stored_vectors(&self, keys: &[(BlockUuid, ContentHash)]) -> Result<HashMap<(BlockUuid, ContentHash), Vec<f32>>, StoreError> {
        let connection = self.core.live()?;
        read::stored_vectors(&connection, self.core.manifest.dimension().get(), keys)
    }

    /// What the index holds.
    pub fn coverage(&self) -> Result<Coverage, StoreError> {
        let connection = self.core.live()?;
        read::coverage(&connection, &LeftOutPages::default())
    }

    /// [`IndexWriter::replace_page`] on the blocking pool, given up after `timeout`. [`StoreError::Timeout`] means the page **may or may not have been written**: SQLite stops a statement that is running when the interrupt arrives and rolls the transaction back, but one that arrives between two statements, or during the commit, is lost, and the write then lands. The page is whole either way (old or new), and replacing it is idempotent, so repeat the call.
    pub async fn replace_page_within(&self, timeout: Duration, record: PageRecord) -> Result<(), StoreError> {
        let writer = self.clone();
        within(timeout, self.core.interrupt.clone(), move || writer.replace_page(&record)).await
    }

    /// [`IndexWriter::remove_page`] on the blocking pool, given up after `timeout`.
    pub async fn remove_page_within(&self, timeout: Duration, page: PageUuid) -> Result<bool, StoreError> {
        let writer = self.clone();
        within(timeout, self.core.interrupt.clone(), move || writer.remove_page(&page)).await
    }

    /// [`IndexWriter::touch_pages`] on the blocking pool, given up after `timeout`. Marking is idempotent: repeat it after a [`StoreError::Timeout`].
    pub async fn touch_pages_within(&self, timeout: Duration, pages: Vec<PageUuid>) -> Result<u64, StoreError> {
        let writer = self.clone();
        within(timeout, self.core.interrupt.clone(), move || writer.touch_pages(&pages)).await
    }

    /// [`IndexWriter::rekey_pages`] on the blocking pool, given up after `timeout`. Repeat it after a [`StoreError::Timeout`]: a move that landed reads as done.
    pub async fn rekey_pages_within(&self, timeout: Duration, moves: Vec<(PageUuid, PageUuid)>) -> Result<Vec<bool>, StoreError> {
        let writer = self.clone();
        within(timeout, self.core.interrupt.clone(), move || writer.rekey_pages(&moves)).await
    }

    /// [`IndexWriter::mark_reconciled`] on the blocking pool, given up after `timeout`.
    pub async fn mark_reconciled_within(&self, timeout: Duration) -> Result<(), StoreError> {
        let writer = self.clone();
        within(timeout, self.core.interrupt.clone(), move || writer.mark_reconciled()).await
    }

    /// [`IndexWriter::heartbeat`] on the blocking pool, given up after `timeout`.
    pub async fn heartbeat_within(&self, timeout: Duration) -> Result<(), StoreError> {
        let writer = self.clone();
        within(timeout, self.core.interrupt.clone(), move || writer.heartbeat()).await
    }

    /// [`IndexWriter::stored_vectors`] on the blocking pool, given up after `timeout`.
    pub async fn stored_vectors_within(&self, timeout: Duration, keys: Vec<(BlockUuid, ContentHash)>) -> Result<HashMap<(BlockUuid, ContentHash), Vec<f32>>, StoreError> {
        let writer = self.clone();
        within(timeout, self.core.interrupt.clone(), move || writer.stored_vectors(&keys)).await
    }

    /// [`IndexWriter::coverage`] on the blocking pool, given up after `timeout`.
    pub async fn coverage_within(&self, timeout: Duration) -> Result<Coverage, StoreError> {
        let writer = self.clone();
        within(timeout, self.core.interrupt.clone(), move || writer.coverage()).await
    }

    /// [`IndexWriter::indexed_pages`] on the blocking pool, given up after `timeout`.
    pub async fn indexed_pages_within(&self, timeout: Duration) -> Result<Vec<PageEntry>, StoreError> {
        let writer = self.clone();
        within(timeout, self.core.interrupt.clone(), move || writer.indexed_pages()).await
    }
}

impl Core {
    /// The connection, if this handle may still use the file: it has not been stopped, and the file at the path is still the one it opened.
    fn live(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        match self.state.load(Ordering::SeqCst) {
            STOPPED_FILE_GONE => return Err(StoreError::FileGone),
            STOPPED_LEASE_LOST => return Err(StoreError::LeaseLost),
            _ => {}
        }
        if let Err(error) = self.file.check(self.path.as_path()) {
            if error == StoreError::FileGone {
                self.stop(STOPPED_FILE_GONE);
            }
            return Err(error);
        }
        // A panic in an earlier call left the lock poisoned. The connection is still sound: its open transaction was rolled back as it unwound.
        Ok(self.connection.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Stop writing for good. The first stop of a file that is gone is said once on stderr, in fixed words (ADR-0004: no path, no graph data).
    fn stop(&self, reason: u8) {
        if self.state.compare_exchange(RUNNING, reason, Ordering::SeqCst, Ordering::SeqCst).is_ok() && reason == STOPPED_FILE_GONE {
            eprintln!("semantic index: the index file is gone or was replaced, so writing to it has stopped; it is built again on the next pass");
            // This connection's `-wal` file may be the one a new index at the same path is using by now: never let closing it delete that.
            leave_wal_alone(&self.connection.lock().unwrap_or_else(PoisonError::into_inner));
        }
    }

    /// Run `work` in one immediate transaction that begins by checking and renewing the lease, and commit it.
    fn write<T>(&self, work: impl FnOnce(&Transaction, i64) -> Result<T, StoreError>) -> Result<T, StoreError> {
        let mut connection = self.live()?;
        let now = self.clock.now_ms();
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(sql)?;
        if let Err(error) = renew_lease(&tx, &self.holder, now, self.lease_ttl) {
            if error == StoreError::LeaseLost {
                self.stop(STOPPED_LEASE_LOST);
            }
            return Err(error);
        }
        let value = work(&tx, now)?;
        tx.commit().map_err(sql)?;
        Ok(value)
    }
}

impl Drop for Core {
    /// Give the lease up so the next writer need not wait for it to run out. If this fails, it runs out.
    fn drop(&mut self) {
        let still_ours = self.file.check(self.path.as_path()).is_ok();
        let connection = self.connection.get_mut().unwrap_or_else(PoisonError::into_inner);
        if !still_ours {
            // Deleted since the last call, and nothing has noticed yet: the same care as in `stop`.
            leave_wal_alone(connection);
        } else if self.state.load(Ordering::SeqCst) == RUNNING {
            let _ = connection.execute("UPDATE lease SET expires_at_ms = 0 WHERE id = 1 AND holder = ?1", [&self.holder]);
        }
    }
}

fn replace(tx: &Transaction, record: &PageRecord, packed: &[Vec<u8>], now: i64) -> Result<(), StoreError> {
    let page = record.page.as_str();
    // Step 1: the page's chunks that the new record no longer has.
    let stored: Vec<(i64, String, String)> = {
        let mut statement = tx.prepare("SELECT id, block_uuid, content_hash FROM chunk WHERE page_uuid = ?1").map_err(sql)?;
        statement.query_map([page], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).map_err(sql)?.collect::<Result<_, _>>().map_err(sql)?
    };
    let keep: std::collections::HashSet<(&str, &str)> = record.chunks.iter().map(|chunk| (chunk.block.as_str(), chunk.hash.as_str())).collect();
    {
        let mut delete = tx.prepare("DELETE FROM chunk WHERE id = ?1").map_err(sql)?;
        for (id, block, hash) in &stored {
            if !keep.contains(&(block.as_str(), hash.as_str())) {
                delete.execute([id]).map_err(sql)?;
            }
        }
    }
    // Step 2: the new chunks. A chunk already stored under the same block and hash is updated in place, even when it was another page's.
    {
        let mut upsert = tx
            .prepare(
                "INSERT INTO chunk (block_uuid, content_hash, page_uuid, text, vector) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (block_uuid, content_hash) DO UPDATE SET page_uuid = excluded.page_uuid, text = excluded.text, vector = excluded.vector",
            )
            .map_err(sql)?;
        for (chunk, vector) in record.chunks.iter().zip(packed) {
            upsert.execute(params![chunk.block.as_str(), chunk.hash.as_str(), page, chunk.text, vector]).map_err(sql)?;
        }
    }
    // Step 3: the row that says what the page was built from.
    tx.execute(
        "INSERT INTO page (page_uuid, page_name, signal, content_hash, chunk_count, indexed_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (page_uuid) DO UPDATE SET page_name = excluded.page_name, signal = excluded.signal, content_hash = excluded.content_hash,
             chunk_count = excluded.chunk_count, indexed_at_ms = excluded.indexed_at_ms",
        params![page, record.label.as_str(), record.signal.as_str(), record.content_hash.as_str(), record.chunks.len() as i64, now],
    )
    .map_err(sql)?;
    Ok(())
}

/// Take the lease for `holder`: it is free, has run out, or is already `holder`'s.
fn take_lease(tx: &Transaction, holder: &str, now: i64, ttl: Duration) -> Result<(), StoreError> {
    if let Some((current, expires)) = current_lease(tx)? {
        if current != holder && expires > now {
            return Err(StoreError::LeaseHeld);
        }
    }
    tx.execute(
        "INSERT INTO lease (id, holder, expires_at_ms) VALUES (1, ?1, ?2)
         ON CONFLICT (id) DO UPDATE SET holder = excluded.holder, expires_at_ms = excluded.expires_at_ms",
        params![holder, expiry(now, ttl)],
    )
    .map_err(sql)?;
    Ok(())
}

/// Extend the lease, if it is still `holder`'s. One that ran out but was not taken by anyone is still `holder`'s.
fn renew_lease(tx: &Transaction, holder: &str, now: i64, ttl: Duration) -> Result<(), StoreError> {
    match current_lease(tx)? {
        Some((current, _)) if current == holder => {
            tx.execute("UPDATE lease SET expires_at_ms = ?1 WHERE id = 1", [expiry(now, ttl)]).map_err(sql)?;
            Ok(())
        }
        _ => Err(StoreError::LeaseLost),
    }
}

fn current_lease(tx: &Transaction) -> Result<Option<(String, i64)>, StoreError> {
    tx.query_row("SELECT holder, expires_at_ms FROM lease WHERE id = 1", [], |row| Ok((row.get(0)?, row.get(1)?))).optional().map_err(sql)
}

fn expiry(now: i64, ttl: Duration) -> i64 {
    now.saturating_add(i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX))
}

/// A name for this writer that no other writer has: the process, the moment and a count within the process.
fn new_holder() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_nanos());
    format!("{}-{nanos:x}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::SeqCst))
}

/// Make the directory and an empty file, readable by this user only, if they are not there. The file is made empty and SQLite
/// fills it; `-wal` and `-shm` files take the mode of the main file. A directory that exists is left as it is (it may be the
/// user's own config directory). A file that exists with a mode that lets group or others in is tightened to `0600`, with its `-wal`
/// and `-shm`, when this user owns it (Unix): the file holds the text of the user's blocks. Not owning it, SQLite will most likely
/// fail to open it for writing, and the error says so.
fn make_private_file(path: &Path) -> Result<(), StoreError> {
    use std::fs::{DirBuilder, OpenOptions};
    if let Some(directory) = path.parent() {
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(directory)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Ok(_) => {
            // A new file at a path that had one: leftovers of the old database's write-ahead log must not be applied to it.
            for suffix in ["-wal", "-shm"] {
                let mut name = path.as_os_str().to_owned();
                name.push(suffix);
                match std::fs::remove_file(&name) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            #[cfg(unix)]
            for suffix in ["", "-wal", "-shm"] {
                let mut name = path.as_os_str().to_owned();
                name.push(suffix);
                tighten(Path::new(&name))?;
            }
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Take group and other access off a file this user owns. A file that is missing, or not this user's, is left alone.
#[cfg(unix)]
fn tighten(path: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    // SAFETY: geteuid has no arguments and cannot fail.
    let owned_by_this_user = metadata.uid() == unsafe { libc::geteuid() };
    if metadata.is_file() && owned_by_this_user && metadata.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}
