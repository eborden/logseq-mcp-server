//! What the memory tools are built on (#905, ADR-0046, ADR-0047): the path a memory is named by, the namespace
//! it maps into, what makes a page a memory, how its text reads as lines, and the writes. `create.rs` decides what a
//! new memory gets, `str_replace.rs` edits one block by the checks of `edit.rs`, `insert.rs` adds blocks at a line,
//! `delete.rs` deletes a memory's page, `rename.rs` renames one by the text forms of `relink.rs`, `outcome.rs` and `named.rs` hold what the writing commands share, and only `write.rs` writes to LogSeq.

use serde_json::Value;

use crate::config::{ConfigError, NOT_A_STRING, invalid};
use crate::wire::{Properties, PropertyValue};

// A module of its own, so nothing else here (the write code included) can reach the private fields of
// `MemoryPath` and `Namespace` and build one without parsing (ADR-0046 point 4).
mod path;
pub mod create;
pub mod delete;
pub mod file_text;
pub mod insert;
pub mod lines;
pub mod rename;
pub mod str_replace;
mod edit;
mod named;
mod outcome;
mod relink;
// Private: the write functions and the proofs they take are for this module alone, and the lock is the one thing the
// server holds of it.
mod write;

pub use edit::Edit;
pub use path::{DEFAULT_NAMESPACE, MAX_NAMESPACE_CHARS, MAX_PATH_CHARS, MAX_SEGMENTS, MemoryPath, Namespace, Scope};
pub use write::WriteLock;

/// The marker property, as Datalog and the Editor API spell its key.
const MARKER_KEYS: [&str; 2] = ["agent-memory", "agentMemory"];
/// What each field must be, the `<field> <problem>` tail of a [`ConfigError::Validation`] message.
const SECTION_NOT_AN_OBJECT: &str = "must be an object";
const NAMESPACE_INVALID: &str =
    "must be page names separated by /, each lowercase letters and digits joined by single - or _, at most 8 names and 64 characters in all";

/// The opt-in `memory` section of the config file: its presence turns the memory tools on (ADR-0047 point 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryConfig {
    pub namespace: Namespace,
}

impl MemoryConfig {
    /// The `memory` key of the config object: `None` when it is absent, a [`MemoryConfig`] when it is a valid
    /// section, and an error that names the field when it is anything else (`null` included). Unknown keys are
    /// dropped, as everywhere else in the file.
    pub(crate) fn parse_section(value: Option<&Value>) -> Result<Option<MemoryConfig>, ConfigError> {
        let section = match value {
            None => return Ok(None),
            Some(Value::Object(section)) => section,
            Some(_) => return Err(invalid("memory", SECTION_NOT_AN_OBJECT)),
        };
        let namespace = match section.get("namespace") {
            None => Namespace::default(),
            Some(Value::String(text)) => Namespace::parse(text).ok_or_else(|| invalid("memory.namespace", NAMESPACE_INVALID))?,
            Some(_) => return Err(invalid("memory.namespace", NOT_A_STRING)),
        };
        Ok(Some(MemoryConfig { namespace }))
    }
}

/// Whether a page with these properties is a memory (ADR-0046 point 3): `agent-memory` is true. LogSeq stores the
/// value as the text `true` right after a write and as a boolean after a re-read (`docs/logseq-behaviour.md`, Page
/// properties). No other key, value or kind counts, and a page that says anything else under either key is not one.
pub fn is_memory(properties: Option<&Properties>) -> bool {
    let mut marks = properties
        .into_iter()
        .flat_map(|properties| &properties.0)
        .filter(|(key, _)| MARKER_KEYS.contains(&key.as_str()))
        .map(|(_, value)| matches!(value, PropertyValue::Flag(true)) || matches!(value, PropertyValue::Text(text) if text == "true"));
    marks.next().is_some_and(|first| first && marks.all(|mark| mark))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn the_namespace_error_states_the_limits_the_parser_applies() {
        assert!(NAMESPACE_INVALID.ends_with(&format!("at most {MAX_SEGMENTS} names and {MAX_NAMESPACE_CHARS} characters in all")));
    }

    fn marked(properties: Value) -> bool {
        let properties: Properties = serde_json::from_value(properties).unwrap();
        is_memory(Some(&properties))
    }

    #[test]
    fn a_page_is_a_memory_when_agent_memory_is_true_in_either_key_spelling() {
        // the boolean after a re-read, the string right after a write; `agent-memory` from Datalog, `agentMemory`
        // from the Editor API
        for key in ["agent-memory", "agentMemory"] {
            for value in [json!(true), json!("true")] {
                assert!(marked(json!({ "description": "d", key: value })), "{key}: {value}");
            }
        }
    }

    #[test]
    fn nothing_else_marks_a_memory() {
        assert!(!is_memory(None));
        assert!(!marked(json!({})));
        for key in ["agent-memory", "agentMemory"] {
            for value in [
                json!(false), json!("false"), json!("True"), json!("TRUE"), json!(" true"), json!("true "), json!("yes"), json!(""),
                json!(1), json!(null), json!(["true"]), json!([true]), json!({ "a": true }),
            ] {
                assert!(!marked(json!({ key: value })), "{key}: {value}");
            }
        }
        for key in ["agent_memory", "agentmemory", "Agent-Memory", "AgentMemory", "agent-memory ", "agent", "memory"] {
            assert!(!marked(json!({ key: true })), "{key}");
        }
        // a page that says both is not a memory
        assert!(!marked(json!({ "agent-memory": true, "agentMemory": false })));
        assert!(!marked(json!({ "agent-memory": false, "agentMemory": true })));
    }
}
