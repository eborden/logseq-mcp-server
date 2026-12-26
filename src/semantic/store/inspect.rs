//! What a server that holds no writer can learn of the index file without writing it or asking anyone (#893): whether another process holds
//! the lease, which model the index was built with, and when a pass last finished on it. A takeover looks here before it asks the embedder
//! anything, so a server that only waits asks nothing.

use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use super::schema::{self, SCHEMA_VERSION, read_manifest, user_version};
use super::{FileId, IndexPath, StoreError, leave_wal_alone, sql};

/// What the file says now. The default is what a file that is not there says: nothing is held and nothing is built.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inspection {
    /// A writer's lease has not run out at the time asked about.
    pub lease_held: bool,
    /// The model digest of the manifest (empty when the endpoint reported none). `None` when there is no manifest this build reads.
    pub digest: Option<String>,
    /// When a pass last finished on the index, in milliseconds since the epoch.
    pub last_reconciled_ms: Option<i64>,
}

/// Read the lease and the manifest of the index at `path`, as of `now_ms`. The connection is read-only and nothing is made: no file is
/// [`Inspection::default`]. A database that is not this index is [`StoreError::NotAnIndex`].
pub fn inspect(path: &IndexPath, now_ms: i64, busy_timeout: Duration) -> Result<Inspection, StoreError> {
    if FileId::of(path.as_path())?.is_none() {
        return Ok(Inspection::default());
    }
    let mut connection = Connection::open_with_flags(path.as_path(), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(sql)?;
    connection.busy_timeout(busy_timeout).map_err(sql)?;
    // As a reader's: closing this must never delete a log a writer is using.
    leave_wal_alone(&connection);
    connection.pragma_update(None, "query_only", true).map_err(sql)?;
    schema::check_ours(&connection)?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Deferred).map_err(sql)?;
    let has = |table: &str| -> Result<bool, StoreError> {
        tx.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)", [table], |row| row.get(0)).map_err(sql)
    };
    let mut seen = Inspection::default();
    if has("lease")? {
        let expires: Option<i64> = tx.query_row("SELECT expires_at_ms FROM lease WHERE id = 1", [], |row| row.get(0)).optional().map_err(sql)?;
        seen.lease_held = expires.is_some_and(|expires| expires > now_ms);
    }
    if user_version(&tx)? == SCHEMA_VERSION && has("meta")? {
        seen.digest = read_manifest(&tx)?.map(|manifest| manifest.embedder.digest);
        seen.last_reconciled_ms = tx.query_row("SELECT last_reconciled_ms FROM meta WHERE id = 1", [], |row| row.get(0)).optional().map_err(sql)?.flatten();
    }
    Ok(seen)
}
