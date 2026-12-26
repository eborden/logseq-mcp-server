//! Which pages are memories, for the reads that leave them out when the memory tools are on (ADR-0047 point 8, and
//! ADR-0048 for name resolution, suggestions, `logseq_check_links` and `resolve_refs`): the `find` and `explore` tools,
//! and the semantic index and `query` (#918). A memory page is under the configured
//! namespace **and** marked (ADR-0046 point 3). Any other page, the namespace page itself and an unmarked page under it
//! included, is not, and is read as usual.
//!
//! One rule, two ways in: [`is_memory_page`] (or [`is_marked_memory`]) for a page already read with its name and
//! properties (no call), and [`memory_page_ids`] for a read that holds only page ids (1 call, whatever the number of
//! memories). [`hidden_name_ids`] takes a list of every page and adds the names only memory pages go by. A caller still
//! reads the page its own call names: that is the caller's to say, not this module's ([`hidden_page_ids`] takes it).

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use crate::client::LogseqClient;
use crate::edn::{DatalogInput, PageName, Query};
use crate::errors::ToolError;
use crate::memory::{Namespace, is_memory};
use crate::resolve::RETRY_ADVICE;
use crate::semantic::store::{LeftOutPages, PageLabel, PageUuid};
use crate::wire::{DATALOG_METHOD, Id, Properties, ResponseError, parse};

/// The start of the name of every page under `namespace`: the namespace itself is not under it.
fn below(namespace: &Namespace) -> String {
    format!("{}/", namespace.as_str())
}

/// Whether the page with this `:block/name` and these properties is a memory of `namespace`.
pub fn is_memory_page(namespace: &Namespace, name: &str, properties: Option<&Properties>) -> bool {
    is_marked_memory(namespace, name, is_memory(properties))
}

/// [`is_memory_page`] for a page whose properties are already judged: `marked` says it carries the marker.
pub fn is_marked_memory(namespace: &Namespace, name: &str, marked: bool) -> bool {
    marked && name.starts_with(&below(namespace))
}

/// A page of a list of every page, as [`hidden_name_ids`] reads it.
#[derive(Debug, Clone, Copy)]
pub struct ListedName<'a> {
    pub id: i64,
    /// The page is backed by a file. One that is not is a name other pages declare, or only link.
    pub written: bool,
    /// The page is a memory page ([`is_memory_page`])
    pub memory: bool,
    /// The ids in its `alias`
    pub alias_ids: &'a [i64],
}

/// The ids of the pages of a full list that a listing or a suggestion leaves out: the memory pages, and the names only
/// they go by. A page with no file goes with its declarers, the pages with a file it has an alias link with (in either
/// direction): it is left out when they are all memory pages, and kept when one of them is not, since it is that page's
/// name too.
pub fn hidden_name_ids(pages: &[ListedName<'_>]) -> HashSet<i64> {
    let by_id: HashMap<i64, ListedName<'_>> = pages.iter().map(|page| (page.id, *page)).collect();
    // for each page with no file, whether each page that declares it is a memory page
    let mut declarers: HashMap<i64, Vec<bool>> = HashMap::new();
    for page in pages {
        for other in page.alias_ids.iter().filter_map(|id| by_id.get(id)) {
            for (name, declarer) in [(page, other), (other, page)] {
                if !name.written && declarer.written {
                    declarers.entry(name.id).or_default().push(declarer.memory);
                }
            }
        }
    }
    pages
        .iter()
        .filter(|page| match declarers.get(&page.id) {
            Some(declarers) if !page.written => declarers.iter().all(|&memory| memory),
            _ => page.memory,
        })
        .map(|page| page.id)
        .collect()
}

/// Every page under `namespace`, with its properties and the pages its alias links lead to, two links deep: an alias
/// name, and the pages that declare it. The namespace is bound with `:in` (ADR-0013).
fn pages_below(namespace: &Namespace) -> Query {
    pages_below_pulling(namespace, "")
}

/// [`pages_below`] with each page's uuid and name too, which is what the semantic index holds a page under.
fn pages_below_as_indexed(namespace: &Namespace) -> Query {
    pages_below_pulling(namespace, " :block/uuid :block/name")
}

/// `more` is written into the pull and so is only ever one of this module's own literals.
fn pages_below_pulling(namespace: &Namespace, more: &'static str) -> Query {
    let text = format!(
        "[:find (pull ?p [:db/id{more} :block/properties {{:block/alias [:db/id :block/file {{:block/alias [:db/id :block/file]}}]}}]) \
         :in $ ?prefix \
         :where [?p :block/name ?name] [(clojure.string/starts-with? ?name ?prefix)]]"
    );
    Query { text, inputs: vec![DatalogInput::PageName(PageName::new(&below(namespace)))] }
}

#[derive(Deserialize)]
struct PageRow {
    id: Id,
    properties: Option<Properties>,
    #[serde(default)]
    alias: Vec<Linked>,
}

/// A page an alias link leads to. One with no file is an alias name LogSeq made a page for.
#[derive(Deserialize)]
struct Linked {
    id: Id,
    file: Option<IgnoredAny>,
    #[serde(default)]
    alias: Vec<Linked>,
}

/// The ids of the memory pages in an answer to [`pages_below`], and of their alias names, `None` for `null`, which is
/// not an empty list. An alias name goes with the memory page unless a page that is no memory declares it too, since it
/// is that page's name as well (the rule `logseq_find_pages` follows).
fn ids(answer: &Value) -> Result<Option<HashSet<i64>>, ResponseError> {
    let Some(rows) = parse::<Option<Vec<(PageRow,)>>>(DATALOG_METHOD, answer)? else { return Ok(None) };
    let memories: Vec<PageRow> = rows.into_iter().map(|(page,)| page).filter(|page| is_memory(page.properties.as_ref())).collect();
    let pages: HashSet<i64> = memories.iter().map(|page| page.id.0).collect();
    let names = memories
        .iter()
        .flat_map(|page| &page.alias)
        .filter(|name| name.file.is_none())
        .filter(|name| name.alias.iter().filter(|declarer| declarer.file.is_some()).all(|declarer| pages.contains(&declarer.id.0)))
        .map(|name| name.id.0);
    Ok(Some(pages.iter().copied().chain(names).collect()))
}

/// The memory pages as a search over the semantic index needs them (#918).
pub struct MemoryPages {
    /// As [`memory_page_ids`] gives them: what a block's page is told by
    pub ids: HashSet<i64>,
    /// The uuid and the name of each memory page: what the index holds a page under
    pub indexed: LeftOutPages,
}

/// What the index keys a memory page by, read with [`pages_below_as_indexed`]. Every page under the namespace has a row,
/// and LogSeq can hold a page with no uuid (docs/logseq-behaviour.md, "Pages without a uuid"), so only a memory's row has
/// to have these.
#[derive(Deserialize)]
struct IndexedRow {
    uuid: Option<String>,
    name: Option<String>,
    properties: Option<Properties>,
}

/// The uuids and names of the memory pages in an answer to [`pages_below_as_indexed`]. A name the index could not hold
/// (blank, or over its length) is in no index, so it is not listed.
fn indexed(answer: &Value) -> Result<Option<LeftOutPages>, ResponseError> {
    let Some(rows) = parse::<Option<Vec<(IndexedRow,)>>>(DATALOG_METHOD, answer)? else { return Ok(None) };
    let (mut uuids, mut names) = (Vec::new(), Vec::new());
    for (at, (page,)) in rows.into_iter().enumerate() {
        if !is_memory(page.properties.as_ref()) {
            continue;
        }
        let refuse = |field: &str, problem: &str| ResponseError { method: DATALOG_METHOD.to_owned(), path: format!("answer[{at}][0].{field}"), problem: problem.to_owned() };
        let uuid = page.uuid.ok_or_else(|| refuse("uuid", "required, but missing"))?;
        uuids.push(PageUuid::parse(&uuid).map_err(|_| refuse("uuid", "expected a uuid"))?);
        let name = page.name.ok_or_else(|| refuse("name", "required, but missing"))?;
        names.extend(PageLabel::new(&name).ok());
    }
    Ok(Some(LeftOutPages::new(&uuids, &names)))
}

/// [`memory_page_ids`] and what the semantic index keys the same pages by, in one query.
pub async fn memory_pages(client: &LogseqClient, namespace: &Namespace) -> Result<MemoryPages, ToolError> {
    let query = pages_below_as_indexed(namespace);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let (Some(ids), Some(indexed)) = (ids(&answer)?, indexed(&answer)?) else { return Err(unanswered()) };
    Ok(MemoryPages { ids, indexed })
}

/// LogSeq answered `null` when asked which pages are memories.
fn unanswered() -> ToolError {
    ToolError::Failed(format!(
        "LogSeq returned no answer when asked which pages are memories (possibly no graph open or a re-index in progress), \
         so this call is not answered: memory pages can't be told from the rest. {RETRY_ADVICE}"
    ))
}

/// [`memory_page_ids`] without `named`, the ids of the pages the call names and of their alias groups: a page a call
/// names is read, memory or not (ADR-0047 point 8).
pub async fn hidden_page_ids(client: &LogseqClient, namespace: &Namespace, named: impl IntoIterator<Item = i64>) -> Result<HashSet<i64>, ToolError> {
    let mut hidden = memory_page_ids(client, namespace).await?;
    for id in named {
        hidden.remove(&id);
    }
    Ok(hidden)
}

/// The `:db/id` of every memory page of `namespace` and of each alias name of theirs, in one query. A `null` answer is
/// an error, like a failed call: a caller that can't tell the memories apart has no result to give, never an unfiltered
/// one (BR-0003, BR-0011).
pub async fn memory_page_ids(client: &LogseqClient, namespace: &Namespace) -> Result<HashSet<i64>, ToolError> {
    let query = pages_below(namespace);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    ids(&answer)?.ok_or_else(unanswered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn properties(value: Value) -> Properties {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_memory_page_is_under_the_namespace_and_marked() {
        let namespace = Namespace::default();
        let marked = properties(json!({"agent-memory": true}));
        for name in ["agent/memories/terse-prs", "agent/memories/projects/quokka", "agent/memories/field notes"] {
            assert!(is_memory_page(&namespace, name, Some(&marked)), "{name}");
            assert!(!is_memory_page(&namespace, name, None), "{name}");
            assert!(!is_memory_page(&namespace, name, Some(&properties(json!({"status": "done"})))), "{name}");
        }
        for name in ["agent/memories", "agent/memories-old/a", "agent/memoriesa", "agent", "notes/agent/memories/a", "alice", ""] {
            assert!(!is_memory_page(&namespace, name, Some(&marked)), "{name}");
        }
        let custom = Namespace::parse("notes/claude").unwrap();
        assert!(is_memory_page(&custom, "notes/claude/a", Some(&marked)));
        assert!(!is_memory_page(&custom, "agent/memories/a", Some(&marked)));
    }

    #[test]
    fn a_name_is_hidden_with_its_memory_pages_and_kept_when_another_page_declares_it() {
        let page = |id, written, memory, alias_ids| ListedName { id, written, memory, alias_ids };
        let pages = [
            page(1, true, true, &[10, 11, 12][..]),
            page(2, true, true, &[12]),
            page(3, true, false, &[11]),
            // 10 a memory's alone, 11 with an ordinary page, 12 both memory pages'
            page(10, false, false, &[1]),
            page(11, false, false, &[1, 3]),
            page(12, false, false, &[1, 2, 13]),
            // 13 links only other names, 14 is linked from the memory's side only
            page(13, false, false, &[12]),
            page(14, false, false, &[]),
            page(4, true, true, &[14]),
            // a page with a file is its own page, whatever links it
            page(5, true, false, &[1]),
        ];
        assert_eq!(hidden_name_ids(&pages), HashSet::from([1, 2, 4, 10, 12, 14]));
    }

    #[test]
    fn the_namespace_is_bound_and_never_written_into_the_query() {
        let query = pages_below(&Namespace::parse("notes/claude").unwrap());
        assert!(!query.text.contains("notes"), "{}", query.text);
        assert_eq!(query.inputs, [DatalogInput::PageName(PageName::new("notes/claude/"))]);
    }

    #[test]
    fn only_the_marked_pages_of_the_answer_are_ids_and_null_is_not_an_empty_answer() {
        let answer = json!([
            [{"id": 3, "properties": {"agent-memory": true}}],
            [{"id": 4}],
            [{"id": 5, "properties": {"agent-memory": "true"}}],
            [{"id": 6, "properties": {"agent-memory": false}}]
        ]);
        assert_eq!(ids(&answer).unwrap(), Some(HashSet::from([3, 5])));
        assert_eq!(ids(&json!([])).unwrap(), Some(HashSet::new()));
        assert_eq!(ids(&json!(null)).unwrap(), None);
        assert_eq!(ids(&json!([[{"properties": {}}]])).unwrap_err().path, "answer[0][0].id");
    }

    #[test]
    fn the_index_keys_of_the_marked_pages_are_read_with_the_ids_in_one_query() {
        let query = pages_below_as_indexed(&Namespace::default());
        assert!(query.text.starts_with("[:find (pull ?p [:db/id :block/uuid :block/name :block/properties "), "{}", query.text);
        assert_eq!(query.inputs, pages_below(&Namespace::default()).inputs);
        let uuid = "00000000-0000-4000-8000-000000000001";
        let answer = json!([[{"id": 1, "uuid": uuid, "name": "agent/memories/a", "properties": {"agent-memory": true}}], [{"id": 2, "uuid": "x", "name": "agent/memories/b"}]]);
        assert_eq!(indexed(&answer).unwrap(), Some(LeftOutPages::new(&[PageUuid::parse(uuid).unwrap()], &[PageLabel::new("agent/memories/a").unwrap()])));
        assert_eq!(indexed(&json!(null)).unwrap(), None);
        let bad = json!([[{"id": 1, "uuid": "x", "name": "agent/memories/a", "properties": {"agent-memory": true}}]]);
        assert_eq!(indexed(&bad).unwrap_err().path, "answer[0][0].uuid");
        assert_eq!(indexed(&json!([[{"id": 1, "uuid": uuid, "properties": {"agent-memory": true}}]])).unwrap_err().path, "answer[0][0].name");
        let without_a_uuid = json!([[{"id": 1, "name": "agent/memories/a", "properties": {"agent-memory": true}}]]);
        assert_eq!(indexed(&without_a_uuid).unwrap_err().path, "answer[0][0].uuid");
        // a page that is no memory needs neither
        assert_eq!(indexed(&json!([[{"id": 1, "name": "agent/memories/stub"}], [{"id": 2}]])).unwrap(), Some(LeftOutPages::default()));
    }

    #[test]
    fn an_alias_name_goes_with_its_memory_page_unless_another_page_declares_it_too() {
        let written = |id: i64| json!({"id": id, "file": {"id": 1}});
        let name = |id: i64, declarers: &[i64]| json!({"id": id, "alias": declarers.iter().map(|&id| written(id)).collect::<Vec<_>>()});
        let marked = |id: i64, alias: Value| json!([{"id": id, "properties": {"agent-memory": true}, "alias": alias}]);
        let answer = json!([
            // 10 alone, 11 with an ordinary page (99), 12 with the other memory page
            marked(1, json!([name(10, &[1]), name(11, &[1, 99]), name(12, &[1, 2])])),
            marked(2, json!([name(12, &[1, 2])])),
            // a written page an alias leads to is a page of its own, and an unmarked page's names are its own
            marked(3, json!([written(20)])),
            [{"id": 4, "alias": [name(30, &[4])]}],
        ]);
        assert_eq!(ids(&answer).unwrap(), Some(HashSet::from([1, 2, 3, 10, 12])));
    }
}
