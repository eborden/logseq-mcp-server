//! Which pages are memories, for the reads that leave them out when the memory tools are on (ADR-0047 point 8): the
//! `find` tools now, the `explore` tools (#917) and the semantic index (#918) after them. A memory page is under the
//! configured namespace **and** marked (ADR-0046 point 3). Any other page, the namespace page itself and an unmarked
//! page under it included, is not, and is read as usual.
//!
//! One rule, two ways in: [`is_memory_page`] for a page already read with its name and properties (no call), and
//! [`memory_page_ids`] for a read that holds only page ids (1 call, whatever the number of memories). A caller still
//! reads the page its own call names: that is the caller's to say, not this module's.

use std::collections::HashSet;

use serde::Deserialize;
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

/// Every page under `namespace`, with its properties, the namespace bound with `:in` (ADR-0013).
fn pages_below(namespace: &Namespace) -> Query {
    let text = "[:find (pull ?p [:db/id :block/properties]) \
                :in $ ?prefix \
                :where [?p :block/name ?name] [(clojure.string/starts-with? ?name ?prefix)]]";
    Query { text: text.to_owned(), inputs: vec![DatalogInput::PageName(PageName::new(&below(namespace)))] }
}

#[derive(Deserialize)]
struct PageRow {
    id: Id,
    properties: Option<Properties>,
}

/// The ids of the memory pages in an answer to [`pages_below`], `None` for `null`, which is not an empty list.
fn ids(answer: &Value) -> Result<Option<HashSet<i64>>, ResponseError> {
    let rows = parse::<Option<Vec<(PageRow,)>>>(DATALOG_METHOD, answer)?;
    Ok(rows.map(|rows| rows.into_iter().filter(|(page,)| is_memory(page.properties.as_ref())).map(|(page,)| page.id.0).collect()))
}

/// The `:db/id` of every memory page of `namespace`, in one query. A `null` answer is an error, like a failed call: a
/// caller that can't tell the memories apart has no result to give, never an unfiltered one (BR-0003, BR-0011).
pub async fn memory_page_ids(client: &LogseqClient, namespace: &Namespace) -> Result<HashSet<i64>, ToolError> {
    let query = pages_below(namespace);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    ids(&answer)?.ok_or_else(|| {
        ToolError::Failed(format!(
            "LogSeq returned no answer when asked which pages are memories (possibly no graph open or a re-index in progress), \
             so this search is not answered: memory pages can't be told from the rest. {RETRY_ADVICE}"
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
}
