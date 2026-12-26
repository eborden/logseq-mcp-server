//! What the memory tools are built on (#905, ADR-0046, ADR-0047): the path a memory is named by, the namespace
//! it maps into, and what makes a page a memory. Pure: nothing here calls LogSeq.

use std::fmt;

use serde_json::Value;

use crate::config::{ConfigError, NOT_A_STRING, invalid};
use crate::edn::PageName;
use crate::errors::InvalidParameter;
use crate::wire::{Properties, PropertyValue};

/// The namespace when the config sets none (ADR-0046 point 3).
pub const DEFAULT_NAMESPACE: &str = "agent/memories";
/// The longest path, `/memories` included. With [`MAX_NAMESPACE_CHARS`] and [`MAX_SEGMENTS`] it keeps the longest
/// page name within the 255 bytes of a file name, which LogSeq makes from it (`___` for each `/`, then `.md`).
pub const MAX_PATH_CHARS: usize = 128;
/// The longest namespace.
pub const MAX_NAMESPACE_CHARS: usize = 64;
/// The most segments a path has after `/memories`, and the most a namespace has.
pub const MAX_SEGMENTS: usize = 8;

/// The path of the root, the first part of every path.
const ROOT: &str = "/memories";
/// The marker property, as Datalog and the Editor API spell its key.
const MARKER_KEYS: [&str; 2] = ["agent-memory", "agentMemory"];
/// What each field must be, the `<field> <problem>` tail of a [`ConfigError::Validation`] message.
const SECTION_NOT_AN_OBJECT: &str = "must be an object";
const NAMESPACE_INVALID: &str =
    "must be page names separated by /, each lowercase letters and digits joined by single - or _, at most 8 names and 64 characters in all";

/// The namespace memories live in: page names separated by `/`, each a segment of the path grammar, so LogSeq
/// stores it as written. It can only be made by parsing, or as the default.
#[derive(Clone, PartialEq, Eq)]
pub struct Namespace(String);

/// Never prints the name: a custom namespace can be a page of the user's own, and no page name is logged
/// (ADR-0004), so a `{:?}` of this or of a [`crate::config::Config`] in a log line stays safe.
impl fmt::Debug for Namespace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Namespace(<redacted>)")
    }
}

impl Namespace {
    pub fn parse(text: &str) -> Option<Namespace> {
        (text.len() <= MAX_NAMESPACE_CHARS && are_segments(text)).then(|| Namespace(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for Namespace {
    fn default() -> Self {
        Namespace(DEFAULT_NAMESPACE.to_owned())
    }
}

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

/// `/memories`, or `/memories/<segment>/...` (ADR-0046 point 4). It can only be made by [`MemoryPath::parse`], which
/// refuses every spelling LogSeq could read as another page. A path is not a page name: it is never resolved through
/// an alias, a date or a namespace leaf (ADR-0047 point 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryPath(String);

impl MemoryPath {
    /// The path, or an `InvalidParameter` for `param` (the parameter the caller sent it in).
    pub fn parse(path: &str, param: &str) -> Result<MemoryPath, InvalidParameter> {
        let valid = path.len() <= MAX_PATH_CHARS
            && path.strip_prefix(ROOT).is_some_and(|rest| rest.is_empty() || rest.strip_prefix('/').is_some_and(are_segments));
        if valid {
            return Ok(MemoryPath(path.to_owned()));
        }
        let value = match path.chars().count() {
            // not echoed: it can be any length
            long if long > MAX_PATH_CHARS => format!("a string of {long} characters"),
            _ => Value::from(path).to_string(),
        };
        Err(InvalidParameter {
            param: param.to_owned(),
            value,
            expected: format!(
                "\"{ROOT}\", or \"{ROOT}/\" then names separated by \"/\": each name is lowercase letters and digits joined by \
                 single \"-\" or \"_\", at most {MAX_SEGMENTS} names and {MAX_PATH_CHARS} characters in all"
            ),
            example: Some(format!("{param}: \"{ROOT}/terse-prs\"")),
        })
    }

    /// The path as it was parsed.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The page this path names under `namespace`: `None` for `/memories` itself, which names no page and so is
    /// never a write target.
    pub fn page_name(&self, namespace: &Namespace) -> Option<PageName> {
        let below_root = self.0.strip_prefix(ROOT).filter(|below| !below.is_empty())?;
        Some(PageName::new(&format!("{}{below_root}", namespace.as_str())))
    }
}

/// Whether `text` is 1 to [`MAX_SEGMENTS`] segments joined by `/`. A segment is lowercase ASCII letters and digits,
/// joined by single `-` or `_`; an empty one (`//`, a `/` at either end) is none.
fn are_segments(text: &str) -> bool {
    let is_segment = |segment: &str| {
        segment.split(['-', '_']).all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    };
    text.split('/').count() <= MAX_SEGMENTS && text.split('/').all(is_segment)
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
    use serde_json::json;

    use super::*;

    fn namespace(text: &str) -> Namespace {
        Namespace::parse(text).unwrap_or_else(|| panic!("namespace {text:?} should parse"))
    }

    fn page(path: &str) -> Option<String> {
        let path = MemoryPath::parse(path, "path").unwrap_or_else(|error| panic!("{path:?} should parse: {error}"));
        path.page_name(&Namespace::default()).map(|name| name.as_str().to_owned())
    }

    #[test]
    fn a_path_maps_to_the_namespace_plus_its_segments() {
        for (path, name) in [
            ("/memories/terse-prs", "agent/memories/terse-prs"),
            ("/memories/a", "agent/memories/a"),
            ("/memories/0", "agent/memories/0"),
            ("/memories/20250101", "agent/memories/20250101"),
            ("/memories/project_atlas/notes", "agent/memories/project_atlas/notes"),
            ("/memories/a-b_c-1/d2", "agent/memories/a-b_c-1/d2"),
            ("/memories/memories", "agent/memories/memories"),
        ] {
            assert_eq!(page(path).as_deref(), Some(name), "{path}");
            assert_eq!(MemoryPath::parse(path, "path").unwrap().as_str(), path);
        }
        let custom = MemoryPath::parse("/memories/a/b", "path").unwrap().page_name(&namespace("notes/claude"));
        assert_eq!(custom, Some(PageName::new("notes/claude/a/b")));
    }

    #[test]
    fn the_root_parses_and_names_no_page_so_it_is_never_a_write_target() {
        let root = MemoryPath::parse("/memories", "path").unwrap();
        assert_eq!(root.as_str(), "/memories");
        assert_eq!(root.page_name(&Namespace::default()), None);
    }

    #[test]
    fn every_spelling_that_could_name_another_page_is_refused() {
        for path in [
            // not under the root
            "", "/", "memories", "memories/a", "/memory/a", "/memoriesa", "/Memories/a", "agent/memories/a", "//memories/a",
            // empty segments: `//` and a trailing `/`
            "/memories/", "/memories//a", "/memories/a//b", "/memories/a/", "/memories/a/b/",
            // dot segments, and dots anywhere (LogSeq keeps `..`)
            "/memories/.", "/memories/..", "/memories/a/..", "/memories/../a", "/memories/a/./b", "/memories/notes.md",
            // LogSeq strips `#` and `[[ ]]`
            "/memories/#a", "/memories/a#", "/memories/[[a]]", "/memories/[[a", "/memories/a]]", "/memories/a[b]",
            // LogSeq folds case
            "/memories/A", "/memories/terse-PRs", "/MEMORIES/a",
            // LogSeq trims blanks
            " /memories/a", "/memories/a ", "/memories/ a", "/memories/a b", "/memories/a\n", "/memories/a\t", "/memories/a /b", "/memories /a",
            // a joiner that joins nothing
            "/memories/-", "/memories/_", "/memories/-a", "/memories/a-", "/memories/_a", "/memories/a_", "/memories/a--b", "/memories/a__b",
            "/memories/a-_b", "/memories/a___b",
            // anything else
            "/memories/café", "/memories/a\u{a0}", "/memories/ａ", "/memories/١", "/memories/a%2Fb", "/memories/a\\b", "/memories/a:b",
            "/memories/a?b", "/memories/a*", "/memories/a\"b", "/memories/a,b", "/memories/a|b", "/memories/a^b", "/memories/a\u{0}",
        ] {
            assert!(MemoryPath::parse(path, "path").is_err(), "{path:?} should be refused");
        }
    }

    #[test]
    fn a_path_is_bounded_in_characters_and_in_segments() {
        let longest = format!("/memories/{}", "a".repeat(MAX_PATH_CHARS - "/memories/".len()));
        assert_eq!(longest.len(), MAX_PATH_CHARS);
        assert!(MemoryPath::parse(&longest, "path").is_ok());
        assert!(MemoryPath::parse(&format!("{longest}a"), "path").is_err());

        let deepest = format!("/memories{}", "/a".repeat(MAX_SEGMENTS));
        assert!(MemoryPath::parse(&deepest, "path").is_ok());
        assert!(MemoryPath::parse(&format!("{deepest}/a"), "path").is_err());
    }

    #[test]
    fn a_refused_path_names_the_parameter_and_the_rule() {
        let error = MemoryPath::parse("/memories/Terse PRs", "old_path").unwrap_err();
        assert_eq!(
            error.to_string(),
            "Invalid parameter 'old_path': \"/memories/Terse PRs\"\n\n\
             Expected: \"/memories\", or \"/memories/\" then names separated by \"/\": each name is lowercase letters and digits \
             joined by single \"-\" or \"_\", at most 8 names and 128 characters in all\n\
             Example: old_path: \"/memories/terse-prs\""
        );
    }

    #[test]
    fn a_refused_path_that_is_too_long_is_not_echoed() {
        let long = format!("/memories/{}", "a".repeat(10_000));
        let error = MemoryPath::parse(&long, "path").unwrap_err();
        assert_eq!(error.value, "a string of 10010 characters");
    }

    #[test]
    fn a_namespace_is_names_separated_by_slashes() {
        for text in ["agent/memories", "memories", "a/b/c", "claude_notes/long-term", "20250101"] {
            assert_eq!(namespace(text).as_str(), text);
        }
        assert_eq!(Namespace::default(), namespace(DEFAULT_NAMESPACE));
        for text in [
            "", "/", "/agent/memories", "agent/memories/", "agent//memories", "agent/../memories", "..", "Agent/memories",
            "agent/memories ", " agent", "agent memories", "#agent", "[[agent]]", "agent.memories", "agent/-", "a__b",
        ] {
            assert_eq!(Namespace::parse(text), None, "{text:?} should be refused");
        }
    }

    #[test]
    fn the_namespace_error_states_the_limits_the_parser_applies() {
        assert!(NAMESPACE_INVALID.ends_with(&format!("at most {MAX_SEGMENTS} names and {MAX_NAMESPACE_CHARS} characters in all")));
    }

    #[test]
    fn a_namespace_is_bounded_in_characters_and_in_segments() {
        let longest = "a".repeat(MAX_NAMESPACE_CHARS);
        assert!(Namespace::parse(&longest).is_some());
        assert!(Namespace::parse(&format!("{longest}a")).is_none());
        let deepest = vec!["a"; MAX_SEGMENTS].join("/");
        assert!(Namespace::parse(&deepest).is_some());
        assert!(Namespace::parse(&format!("{deepest}/a")).is_none());
    }

    #[test]
    fn the_longest_page_name_fits_a_file_name() {
        // LogSeq's `:triple-lowbar` file name writes each `/` of a page name as `___` and adds `.md`; a file name
        // holds at most 255 bytes.
        let namespace_slashes = MAX_SEGMENTS - 1;
        let path_tail_chars = MAX_PATH_CHARS - "/memories".len();
        let slashes = namespace_slashes + MAX_SEGMENTS;
        let file_name = MAX_NAMESPACE_CHARS + path_tail_chars + 2 * slashes + ".md".len();
        assert!(file_name <= 255, "{file_name}");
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
