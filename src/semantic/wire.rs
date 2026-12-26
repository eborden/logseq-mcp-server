//! What the reconciler reads from LogSeq: the pages and blocks its queries pull, checked at the boundary (#202) into typed
//! values. A shape that is not the one asked for is a [`ResponseError`] (BR-0003), and `null` is a case of its own (BR-0011):
//! every reader returns `Ok(None)` for it and the caller says what that means. An error names the method and where, never a value.

use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use crate::edn::{BlockUuid, PageId};
use crate::semantic::store::PageUuid;
use crate::wire::{DATALOG_METHOD, EntityRef, Id, Properties, ResponseError, items, parse};

/// A page as the reconciler lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedPage {
    pub id: PageId,
    pub uuid: PageUuid,
    /// The page's title for a breadcrumb: its original-case name, else its lowercase name.
    pub title: String,
    /// `:block/name`, lowercase. It is part of the change signal, so that a rename is a change.
    pub name: String,
    pub is_journal: bool,
    /// Its properties, when the query pulled them (with the memory tools on) and it has some.
    pub properties: Option<Properties>,
}

/// A page as a pull gives it. Both spellings of the id, since a pull of `:db/id` is `id` in LogSeq's answers and a test may say either.
#[derive(Deserialize)]
struct PageCell {
    id: Option<Id>,
    #[serde(rename = "db/id")]
    db_id: Option<Id>,
    uuid: Option<String>,
    name: Option<String>,
    #[serde(rename = "original-name")]
    original_name: Option<String>,
    #[serde(rename = "journal?")]
    journal: Option<bool>,
    properties: Option<Properties>,
}

/// The last-modified time of a page's file, when LogSeq sends it as text (an ISO-8601 string); any other kind is `Other`, and the
/// page is then told by its content (`docs/logseq-behaviour.md`: the value may stop being a string after an upgrade).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileTime {
    Text(String),
    Other,
}

impl<'de> Deserialize<'de> for FileTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<FileTime, D::Error> {
        deserializer.deserialize_any(FileTimeVisitor)
    }
}

struct FileTimeVisitor;

impl<'de> Visitor<'de> for FileTimeVisitor {
    type Value = FileTime;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a file time")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<FileTime, E> {
        Ok(FileTime::Text(text.to_owned()))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<FileTime, E> {
        Ok(FileTime::Other)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<FileTime, E> {
        Ok(FileTime::Other)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<FileTime, E> {
        Ok(FileTime::Other)
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<FileTime, E> {
        Ok(FileTime::Other)
    }

    fn visit_unit<E: de::Error>(self) -> Result<FileTime, E> {
        Ok(FileTime::Other)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<FileTime, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(FileTime::Other)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<FileTime, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(FileTime::Other)
    }
}

fn refuse(path: String, problem: &str) -> ResponseError {
    ResponseError { method: DATALOG_METHOD.to_owned(), path, problem: problem.to_owned() }
}

fn listed(cell: PageCell, at: &str) -> Result<ListedPage, ResponseError> {
    let id = cell.id.or(cell.db_id).ok_or_else(|| refuse(format!("{at}.id"), "required, but missing"))?;
    let id = PageId::new(id.0).map_err(|_| refuse(format!("{at}.id"), "expected a positive whole number"))?;
    let uuid = cell.uuid.ok_or_else(|| refuse(format!("{at}.uuid"), "required, but missing"))?;
    let uuid = PageUuid::parse(&uuid).map_err(|_| refuse(format!("{at}.uuid"), "expected a uuid"))?;
    let name = cell.name.ok_or_else(|| refuse(format!("{at}.name"), "required, but missing"))?;
    let title = cell.original_name.filter(|title| !title.trim().is_empty()).unwrap_or_else(|| name.clone());
    Ok(ListedPage { id, uuid, title, name, is_journal: cell.journal.unwrap_or(false), properties: cell.properties })
}

/// Rows of `[page, time]` (the listing of the pages that have a file), or `None` for a `null` answer.
pub fn pages_with_times(answer: &Value) -> Result<Option<Vec<(ListedPage, FileTime)>>, ResponseError> {
    let Some(rows) = parse::<Option<Vec<(PageCell, FileTime)>>>(DATALOG_METHOD, answer)? else { return Ok(None) };
    rows.into_iter().enumerate().map(|(i, (cell, time))| Ok((listed(cell, &format!("answer[{i}][0]"))?, time))).collect::<Result<Vec<_>, _>>().map(Some)
}

/// Rows of `[page]`, or `None` for a `null` answer.
pub fn pages(answer: &Value) -> Result<Option<Vec<ListedPage>>, ResponseError> {
    let Some(rows) = parse::<Option<Vec<(PageCell,)>>>(DATALOG_METHOD, answer)? else { return Ok(None) };
    rows.into_iter().enumerate().map(|(i, (cell,))| listed(cell, &format!("answer[{i}][0]"))).collect::<Result<Vec<_>, _>>().map(Some)
}

/// Rows of `[id]`, or `None` for a `null` answer.
pub fn page_ids(answer: &Value) -> Result<Option<Vec<PageId>>, ResponseError> {
    let Some(rows) = parse::<Option<Vec<(Id,)>>>(DATALOG_METHOD, answer)? else { return Ok(None) };
    rows.into_iter()
        .enumerate()
        .map(|(i, (id,))| PageId::new(id.0).map_err(|_| refuse(format!("answer[{i}][0]"), "expected a positive whole number")))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

#[derive(Deserialize)]
struct BlockCell {
    id: Option<Id>,
    #[serde(rename = "db/id")]
    db_id: Option<Id>,
    uuid: String,
    content: Option<String>,
    left: Option<EntityRef>,
    parent: Option<EntityRef>,
    page: Option<EntityRef>,
}

/// A block as the tree is made from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockRow {
    pub id: i64,
    pub uuid: BlockUuid,
    /// The text, empty for a block with none.
    pub content: String,
    pub parent: Option<i64>,
    pub left: Option<i64>,
    pub page: i64,
}

/// Rows of `[block]`, or `None` for a `null` answer. A block with no `page` is an error: it could not be put on one.
pub fn blocks(answer: &Value) -> Result<Option<Vec<BlockRow>>, ResponseError> {
    let Some(rows) = parse::<Option<Vec<(BlockCell,)>>>(DATALOG_METHOD, answer)? else { return Ok(None) };
    debug_assert_eq!(rows.len(), items(answer).len());
    let mut blocks = Vec::with_capacity(rows.len());
    for (i, (cell,)) in rows.into_iter().enumerate() {
        let at = format!("answer[{i}][0]");
        let id = cell.id.or(cell.db_id).ok_or_else(|| refuse(format!("{at}.id"), "required, but missing"))?.0;
        let uuid = BlockUuid::parse(&cell.uuid).map_err(|_| refuse(format!("{at}.uuid"), "expected a uuid"))?;
        let page = cell.page.and_then(|page| page.entity_id()).ok_or_else(|| refuse(format!("{at}.page"), "required, but missing"))?;
        blocks.push(BlockRow {
            id,
            uuid,
            content: cell.content.unwrap_or_default(),
            parent: cell.parent.and_then(|parent| parent.entity_id()),
            left: cell.left.and_then(|left| left.entity_id()),
            page,
        });
    }
    Ok(Some(blocks))
}

/// What `logseq.App.getCurrentGraph` says of the open graph, in the fields the reconciler reads.
#[derive(Deserialize, Debug)]
pub struct GraphInfo {
    path: Option<String>,
}

impl GraphInfo {
    /// The graph's directory, when LogSeq says where it is: the index is kept out of it, and it names the graph the index belongs to
    /// (a path is more of an identity than a name, which two graphs may share).
    pub fn directory(&self) -> Option<&str> {
        self.path.as_deref().filter(|path| !path.trim().is_empty())
    }

    /// The identifier the index's manifest holds: the graph's directory.
    pub fn id(&self) -> Option<&str> {
        self.directory()
    }
}

/// The open graph, or `None` for the `null` LogSeq answers when none is open (which is not a graph with nothing in it, BR-0011).
pub fn current_graph(answer: &Value) -> Result<Option<GraphInfo>, ResponseError> {
    parse::<Option<GraphInfo>>("logseq.App.getCurrentGraph", answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PAGE_UUID: &str = "00000000-0000-4000-8000-000000000101";

    fn page(id: i64) -> Value {
        json!({"id": id, "uuid": PAGE_UUID, "name": "my page", "original-name": "My Page"})
    }

    fn problem<T: fmt::Debug>(result: Result<T, ResponseError>) -> String {
        let error = result.unwrap_err();
        format!("{}: {}", error.path, error.problem)
    }

    #[test]
    fn null_is_its_own_case_for_every_reader() {
        assert_eq!(pages_with_times(&json!(null)).unwrap(), None);
        assert_eq!(pages(&json!(null)).unwrap(), None);
        assert_eq!(page_ids(&json!(null)).unwrap(), None);
        assert_eq!(blocks(&json!(null)).unwrap(), None);
        assert_eq!(pages_with_times(&json!([])).unwrap(), Some(vec![]));
    }

    #[test]
    fn a_page_with_its_file_time_is_read_and_a_time_that_is_not_text_is_other() {
        let rows = pages_with_times(&json!([[page(7), "2026-01-01T00:00:00.000Z"], [page(8), 1_700_000_000_000_i64]])).unwrap().unwrap();
        assert_eq!(rows[0].0.id.get(), 7);
        assert_eq!(rows[0].0.title, "My Page");
        assert_eq!(rows[0].0.name, "my page");
        assert_eq!(rows[0].1, FileTime::Text("2026-01-01T00:00:00.000Z".to_owned()));
        assert_eq!(rows[1].1, FileTime::Other);
    }

    #[test]
    fn a_page_without_an_original_name_is_titled_by_its_name() {
        let bare = json!({"id": 3, "uuid": PAGE_UUID, "name": "my page"});
        assert_eq!(pages(&json!([[bare]])).unwrap().unwrap()[0].title, "my page");
    }

    #[test]
    fn a_page_missing_what_the_index_keys_it_by_is_an_error_naming_the_path_and_no_value() {
        assert_eq!(problem(pages(&json!([[{"uuid": PAGE_UUID, "name": "x"}]]))), "answer[0][0].id: required, but missing");
        assert_eq!(problem(pages(&json!([[{"id": 1, "name": "x"}]]))), "answer[0][0].uuid: required, but missing");
        assert_eq!(problem(pages(&json!([[{"id": 1, "uuid": "not a uuid", "name": "x"}]]))), "answer[0][0].uuid: expected a uuid");
        assert_eq!(problem(pages(&json!([[{"id": 0, "uuid": PAGE_UUID, "name": "x"}]]))), "answer[0][0].id: expected a positive whole number");
        assert_eq!(problem(pages(&json!([[page(1), page(2)]]))), "answer[0]: the row has more cells than this server reads");
        assert_eq!(problem(pages(&json!({}))), "answer: expected a list, got an object");
    }

    #[test]
    fn ids_and_blocks_are_read_with_their_links() {
        assert_eq!(page_ids(&json!([[5], [6.0]])).unwrap().unwrap().iter().map(|id| id.get()).collect::<Vec<_>>(), vec![5, 6]);
        assert_eq!(problem(page_ids(&json!([["x"]]))), "answer[0][0]: expected a whole number, got a string");
        let block = json!({"id": 11, "uuid": PAGE_UUID, "content": "hello", "parent": {"id": 5}, "left": {"id": 5}, "page": {"id": 5}});
        let read = blocks(&json!([[block]])).unwrap().unwrap();
        assert_eq!((read[0].id, read[0].content.as_str(), read[0].parent, read[0].left, read[0].page), (11, "hello", Some(5), Some(5), 5));
        let bare = json!({"id": 12, "uuid": PAGE_UUID, "page": {"id": 5}});
        let read = blocks(&json!([[bare]])).unwrap().unwrap();
        assert_eq!((read[0].content.as_str(), read[0].parent, read[0].left), ("", None, None));
    }

    #[test]
    fn the_open_graph_is_its_directory_and_null_is_no_graph() {
        assert!(current_graph(&json!(null)).unwrap().is_none());
        let graph = current_graph(&json!({"name": "my graph", "path": "/home/alice/graph", "url": "logseq_local_/home/alice/graph"})).unwrap().unwrap();
        assert_eq!(graph.id(), Some("/home/alice/graph"));
        assert_eq!(current_graph(&json!({"name": "x"})).unwrap().unwrap().directory(), None);
        assert_eq!(current_graph(&json!({"path": "  "})).unwrap().unwrap().directory(), None);
        assert_eq!(problem(current_graph(&json!([]))), "answer: expected an object, got a list");
    }

    #[test]
    fn a_block_without_a_page_or_with_a_bad_uuid_is_an_error() {
        assert_eq!(problem(blocks(&json!([[{"id": 1, "uuid": PAGE_UUID}]]))), "answer[0][0].page: required, but missing");
        assert_eq!(problem(blocks(&json!([[{"id": 1, "uuid": "x", "page": {"id": 5}}]]))), "answer[0][0].uuid: expected a uuid");
        assert_eq!(problem(blocks(&json!([[{"uuid": PAGE_UUID, "page": {"id": 5}}]]))), "answer[0][0].id: required, but missing");
    }
}
