//! The memories at and under a path, read from LogSeq. Separate from the MCP tool, which pages and renders them, so
//! another caller can list the memories too (#927).
//!
//! Calls: 1 for the pages whose name starts with the path's page name (the namespace's for `/memories`, and for a list
//! that takes the global memories too, which one prefix covers), and 1 for the first block of every memory listed,
//! whatever their number. None for the second when there is no memory to list.

use std::collections::HashMap;

use super::{queries, wire};
use crate::client::LogseqClient;
use crate::edn::{PageId, PageName};
use crate::errors::ToolError;
use crate::memory::{MemoryPath, Namespace, is_memory, lines};

/// What a `null` answer to one of the reads says: no list is never an empty one (BR-0011).
pub(super) const NO_ANSWER: &str = "LogSeq returned no answer to a memory read (possibly no graph open or a re-index in progress). \
                                    Retry in a moment, or call logseq_get_graph to check which graph is open.";

/// One memory in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Memory {
    /// The path that names it, or `None` for a page adopted under a name no path can spell (a blank, a dot, past the
    /// bounds of a path): it is listed by page name all the same
    pub path: Option<String>,
    /// The page's name as the user wrote it, which the other tools take
    pub page: String,
    pub kind: Option<String>,
    pub description: Option<String>,
    /// The page's `:block/name`, which the list is in the order of
    pub name: String,
}

/// The page a path names, when LogSeq has one by that name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// `None` when LogSeq holds the page without one
    pub uuid: Option<String>,
    pub page: String,
    pub is_memory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// `None` for `/memories`, which names no page, and when there is no page by the path's name
    pub target: Option<Target>,
    /// The memories listed, in page-name order, the path's own page left out: those under the path, and the global
    /// ones when they were asked for
    pub memories: Vec<Memory>,
    /// Some memory listed is not under the path
    pub beyond_path: bool,
}

/// The page `path` names and the memories under it. `with_global` also lists the memories at and under
/// `/memories/global` (ADR-0050 point 5), for a path that is not inside that folder.
pub async fn read(client: &LogseqClient, namespace: &Namespace, path: &MemoryPath, with_global: bool) -> Result<Found, ToolError> {
    let own = path.page_name(namespace);
    let root = format!("{}/", namespace.as_str());
    let below = own.as_ref().map_or_else(|| root.clone(), |own| format!("{}/", own.as_str()));
    let global = with_global.then(|| format!("{root}global"));
    // one query either way: with the global folder, the namespace's prefix covers both
    let prefix = match (&own, &global) {
        (Some(own), None) => own.clone(),
        _ => PageName::new(&root),
    };
    let query = queries::pages_starting_with(&prefix);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let rows = wire::pages(&answer)?.ok_or_else(|| ToolError::Failed(NO_ANSWER.to_owned()))?;

    let mut target = None;
    let mut under = Vec::new();
    let mut beyond_path = false;
    for row in rows {
        let memory = is_memory(row.properties.as_ref());
        let page = row.original.clone().unwrap_or_else(|| row.name.clone());
        if own.as_ref().is_some_and(|own| own.as_str() == row.name) {
            target = Some(Target { uuid: row.uuid, page, is_memory: memory });
        } else if memory {
            let is_below = row.name.starts_with(&below);
            let is_global = global.as_deref().is_some_and(|global| {
                row.name.strip_prefix(global).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            });
            if is_below || is_global {
                beyond_path |= !is_below;
                under.push((row, page));
            }
        }
    }
    under.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));
    if under.is_empty() {
        return Ok(Found { target, memories: Vec::new(), beyond_path });
    }

    let ids = under.iter().map(|(row, _)| PageId::new(row.id.0)).collect::<Result<Vec<_>, _>>()?;
    let query = queries::first_blocks(&ids);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let texts: HashMap<i64, String> =
        wire::first_blocks(&answer)?.ok_or_else(|| ToolError::Failed(NO_ANSWER.to_owned()))?.into_iter().collect();

    let memories = under
        .into_iter()
        .map(|(row, page)| {
            let text = texts.get(&row.id.0).map(String::as_str).unwrap_or_default();
            let property = |key| lines::property(text, key).map(str::to_owned);
            let path = row.name.strip_prefix(&root).and_then(|rest| MemoryPath::parse(&format!("/memories/{rest}"), "path").ok());
            Memory {
                path: path.map(|path| path.as_str().to_owned()),
                page,
                kind: property("memory-type"),
                description: property("description"),
                name: row.name,
            }
        })
        .collect();
    Ok(Found { target, memories, beyond_path })
}
