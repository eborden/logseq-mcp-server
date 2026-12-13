//! The file's layout, and what opening it decides: create, keep, or empty and start over.
//!
//! The index is a derived cache, so a layout this build doesn't write is dropped and rebuilt, not migrated. That is
//! only done to a file that is ours: a SQLite file with any table this schema doesn't name is somebody else's data,
//! and the store refuses it ([`StoreError::NotAnIndex`]) rather than empty it.

use std::num::NonZeroUsize;

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::semantic::embedder::EmbedderIdentity;

use super::{GraphId, Manifest, OpenOutcome, RebuildReason, StoreError, sql};

/// The layout this build writes (`PRAGMA user_version`). Any other value is emptied and built again.
/// 2 (#801): `page.page_name`, so the reconciler can tell a page it holds from the same page under a new uuid; the layout of 1 has no such column.
pub const SCHEMA_VERSION: i64 = 2;

/// Every table the schema makes, with the shadow tables FTS5 keeps for `chunk_fts`. A table not in this list means the file isn't ours.
const OWN_TABLES: [&str; 9] = ["lease", "meta", "page", "chunk", "chunk_fts", "chunk_fts_data", "chunk_fts_idx", "chunk_fts_docsize", "chunk_fts_config"];
/// The tables a file needs to be this schema.
const REQUIRED_TABLES: [&str; 5] = ["lease", "meta", "page", "chunk", "chunk_fts"];

/// The lease is its own table, outside the versioned layout, so that a build with another layout can still find
/// out that a writer is alive before it empties the file.
const CREATE_LEASE: &str = "CREATE TABLE IF NOT EXISTS lease (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    holder TEXT NOT NULL,
    expires_at_ms INTEGER NOT NULL
)";

const CREATE_SCHEMA: &str = "
CREATE TABLE meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    embedder_name TEXT NOT NULL,
    model_digest TEXT NOT NULL,
    dimension INTEGER NOT NULL CHECK (dimension > 0),
    query_prefix TEXT NOT NULL,
    document_prefix TEXT NOT NULL,
    chunker_version INTEGER NOT NULL,
    graph_id TEXT NOT NULL,
    last_reconciled_ms INTEGER
);
CREATE TABLE page (
    page_uuid TEXT PRIMARY KEY,
    -- The lowercase page name, as the listing gave it (#801). Graph data: it never leaves this file, and a log or an error never carries it.
    page_name TEXT NOT NULL,
    signal TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    chunk_count INTEGER NOT NULL,
    -- When the page was written, or last found unchanged by the sweep (#802): the sweep reads the smallest first.
    indexed_at_ms INTEGER NOT NULL
) WITHOUT ROWID;
-- id is the rowid FTS5 points at, and unlike an implicit rowid it is kept when the file is vacuumed.
CREATE TABLE chunk (
    id INTEGER PRIMARY KEY,
    block_uuid TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    page_uuid TEXT NOT NULL,
    text TEXT NOT NULL,
    vector BLOB NOT NULL,
    UNIQUE (block_uuid, content_hash)
);
CREATE INDEX chunk_page ON chunk (page_uuid);
CREATE VIRTUAL TABLE chunk_fts USING fts5(text, content = 'chunk', content_rowid = 'id');
CREATE TRIGGER chunk_after_insert AFTER INSERT ON chunk BEGIN
    INSERT INTO chunk_fts (rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER chunk_after_delete AFTER DELETE ON chunk BEGIN
    INSERT INTO chunk_fts (chunk_fts, rowid, text) VALUES ('delete', old.id, old.text);
END;
-- Only a change to the text touches the full-text index: moving a chunk to another page (a page that came back under a new uuid, #801) does not.
CREATE TRIGGER chunk_after_update AFTER UPDATE OF text ON chunk BEGIN
    INSERT INTO chunk_fts (chunk_fts, rowid, text) VALUES ('delete', old.id, old.text);
    INSERT INTO chunk_fts (rowid, text) VALUES (new.id, new.text);
END;
";

const DROP_SCHEMA: &str = "
DROP TABLE IF EXISTS chunk_fts;
DROP TABLE IF EXISTS chunk;
DROP TABLE IF EXISTS page;
DROP TABLE IF EXISTS meta;
";

/// Inside the writer's open transaction, with the lease already taken: make the layout, or keep it, or empty it, for `manifest`.
pub(super) fn prepare(tx: &Transaction, manifest: &Manifest) -> Result<OpenOutcome, StoreError> {
    let names = table_names(tx)?;
    if names.iter().any(|name| !OWN_TABLES.contains(&name.as_str())) {
        return Err(StoreError::NotAnIndex);
    }
    if names.iter().all(|name| name == "lease") {
        create(tx, manifest)?;
        return Ok(OpenOutcome::Created);
    }
    let rebuild = |reason: RebuildReason| -> Result<OpenOutcome, StoreError> {
        tx.execute_batch(DROP_SCHEMA).map_err(sql)?;
        create(tx, manifest)?;
        Ok(OpenOutcome::Rebuilt(reason))
    };
    if user_version(tx)? != SCHEMA_VERSION {
        return rebuild(RebuildReason::SchemaVersion);
    }
    if !REQUIRED_TABLES.iter().all(|required| names.iter().any(|name| name == required)) {
        return rebuild(RebuildReason::ManifestUnreadable);
    }
    match read_manifest(tx)? {
        None => rebuild(RebuildReason::ManifestUnreadable),
        Some(stored) => match manifest.differences(&stored) {
            changed if changed.is_empty() => Ok(OpenOutcome::Reused),
            changed => rebuild(RebuildReason::Changed(changed)),
        },
    }
}

fn create(tx: &Transaction, manifest: &Manifest) -> Result<(), StoreError> {
    tx.execute_batch(CREATE_SCHEMA).map_err(sql)?;
    let embedder = &manifest.embedder;
    tx.execute(
        "INSERT INTO meta (id, embedder_name, model_digest, dimension, query_prefix, document_prefix, chunker_version, graph_id, last_reconciled_ms)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
        params![
            embedder.name,
            embedder.digest,
            embedder.dimension.get() as i64,
            embedder.query_prefix,
            embedder.document_prefix,
            i64::from(manifest.chunker_version),
            manifest.graph.as_str()
        ],
    )
    .map_err(sql)?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION).map_err(sql)?;
    Ok(())
}

pub(super) fn ensure_lease_table(tx: &Transaction) -> Result<(), StoreError> {
    tx.execute_batch(CREATE_LEASE).map_err(sql)
}

pub(super) fn user_version(conn: &Connection) -> Result<i64, StoreError> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0)).map_err(sql)
}

/// Refuses a database that has tables this schema doesn't name, before anything is written to it (not even its journal mode).
pub(super) fn check_ours(conn: &Connection) -> Result<(), StoreError> {
    if table_names(conn)?.iter().any(|name| !OWN_TABLES.contains(&name.as_str())) { Err(StoreError::NotAnIndex) } else { Ok(()) }
}

fn table_names(conn: &Connection) -> Result<Vec<String>, StoreError> {
    let mut statement = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'").map_err(sql)?;
    let names = statement.query_map([], |row| row.get::<_, String>(0)).map_err(sql)?.collect::<Result<Vec<_>, _>>().map_err(sql)?;
    Ok(names)
}

/// The manifest the file was built for. `None` when there is no row, or it holds a value no manifest can (a zero dimension,
/// a blank graph): a derived cache with a damaged manifest is not trusted, and the caller decides what that means.
pub(super) fn read_manifest(conn: &Connection) -> Result<Option<Manifest>, StoreError> {
    type Row = (String, String, i64, String, String, i64, String);
    let row: Option<Row> = conn
        .query_row(
            "SELECT embedder_name, model_digest, dimension, query_prefix, document_prefix, chunker_version, graph_id FROM meta WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
        .optional()
        .map_err(sql)?;
    let Some((name, digest, dimension, query_prefix, document_prefix, chunker_version, graph)) = row else { return Ok(None) };
    let (Some(dimension), Ok(chunker_version), Ok(graph)) =
        (usize::try_from(dimension).ok().and_then(NonZeroUsize::new), u32::try_from(chunker_version), GraphId::parse(&graph))
    else {
        return Ok(None);
    };
    Ok(Some(Manifest { embedder: EmbedderIdentity { name, digest, dimension, query_prefix, document_prefix }, chunker_version, graph }))
}
