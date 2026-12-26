//! Which pages are memories, for the reads that leave them out when the memory tools are on (ADR-0047 point 8): the
//! `find` and `explore` tools now, the semantic index (#918) after them. A memory page is under the configured
//! namespace **and** marked (ADR-0046 point 3). Any other page, the namespace page itself and an unmarked page under it
//! included, is not, and is read as usual.
//!
//! One rule, two ways in: [`is_memory_page`] for a page already read with its name and properties (no call), and
//! [`memory_page_ids`] for a read that holds only page ids (1 call, whatever the number of memories). A caller still
//! reads the page its own call names: that is the caller's to say, not this module's ([`hidden_page_ids`] takes it).

use std::collections::HashSet;

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use crate::client::LogseqClient;
use crate::edn::{DatalogInput, PageName, Query};
use crate::errors::ToolError;
use crate::memory::{Namespace, is_memory};
use crate::resolve::RETRY_ADVICE;
use crate::wire::{DATALOG_METHOD, Id, Properties, ResponseError, parse};

/// The start of the name of every page under `namespace`: the namespace itself is not under it.
fn below(namespace: &Namespace) -> String {
    format!("{}/", namespace.as_str())
}

/// Whether the page with this `:block/name` and these properties is a memory of `namespace`.
pub fn is_memory_page(namespace: &Namespace, name: &str, properties: Option<&Properties>) -> bool {
    name.starts_with(&below(namespace)) && is_memory(properties)
}

/// Every page under `namespace`, with its properties and the pages its alias links lead to, two links deep: an alias
/// name, and the pages that declare it. The namespace is bound with `:in` (ADR-0013).
fn pages_below(namespace: &Namespace) -> Query {
    let text = "[:find (pull ?p [:db/id :block/properties {:block/alias [:db/id :block/file {:block/alias [:db/id :block/file]}]}]) \
                :in $ ?prefix \
                :where [?p :block/name ?name] [(clojure.string/starts-with? ?name ?prefix)]]";
    Query { text: text.to_owned(), inputs: vec![DatalogInput::PageName(PageName::new(&below(namespace)))] }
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
    ids(&answer)?.ok_or_else(|| {
        ToolError::Failed(format!(
            "LogSeq returned no answer when asked which pages are memories (possibly no graph open or a re-index in progress), \
             so this call is not answered: memory pages can't be told from the rest. {RETRY_ADVICE}"
        ))
    })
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
