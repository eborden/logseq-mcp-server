//! The memories at and under a path, read from LogSeq. Separate from the MCP tool, which pages and renders them, so
//! another caller can list the memories too (#927).
//!
//! Calls: 1 for the pages whose name starts with the path's page name (the namespace's for `/memories`), and 1 for the
//! first block of every memory listed, whatever their number. None for the second when there is no memory to list.

use std::collections::HashMap;

use serde::Serialize;

use super::{queries, wire};
use crate::client::LogseqClient;
use crate::edn::{PageId, PageName};
use crate::errors::ToolError;
use crate::memory::{MemoryPath, Namespace, is_memory, lines};

/// What a `null` answer to one of the reads says: no list is never an empty one (BR-0011).
pub(super) const NO_ANSWER: &str = "LogSeq returned no answer to a memory read (possibly no graph open or a re-index in progress). \
                                    Retry in a moment, or call logseq_get_graph to check which graph is open.";

/// One memory in a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Memory {
    /// The path that names it, or `None` for a page adopted under a name no path can spell (a blank, a dot, past the
    /// bounds of a path): it is listed by page name all the same
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The page's name as the user wrote it, which the other tools take
    pub page: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The page's `:block/name`, which the list is in the order of
    #[serde(skip)]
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
    /// The memories under the path, in page-name order, the path's own page left out
    pub memories: Vec<Memory>,
}

/// The page `path` names and the memories under it.
pub async fn read(client: &LogseqClient, namespace: &Namespace, path: &MemoryPath) -> Result<Found, ToolError> {
    let own = path.page_name(namespace);
    let below = format!("{}/", own.as_ref().map_or(namespace.as_str(), PageName::as_str));
    let prefix = own.clone().unwrap_or_else(|| PageName::new(&below));
    let query = queries::pages_starting_with(&prefix);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let rows = wire::pages(&answer)?.ok_or_else(|| ToolError::Failed(NO_ANSWER.to_owned()))?;

    let mut target = None;
    let mut under = Vec::new();
    for row in rows {
        let memory = is_memory(row.properties.as_ref());
        let page = row.original.clone().unwrap_or_else(|| row.name.clone());
        if own.as_ref().is_some_and(|own| own.as_str() == row.name) {
            target = Some(Target { uuid: row.uuid, page, is_memory: memory });
        } else if memory && row.name.starts_with(&below) {
            under.push((row, page));
        }
    }
    under.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));
    if under.is_empty() {
        return Ok(Found { target, memories: Vec::new() });
    }

    let ids = under.iter().map(|(row, _)| PageId::new(row.id.0)).collect::<Result<Vec<_>, _>>()?;
    let query = queries::first_blocks(&ids);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let texts: HashMap<i64, String> =
        wire::first_blocks(&answer)?.ok_or_else(|| ToolError::Failed(NO_ANSWER.to_owned()))?.into_iter().collect();

    let root = format!("{}/", namespace.as_str());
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
    Ok(Found { target, memories })
}
