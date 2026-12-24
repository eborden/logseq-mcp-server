//! A property key, and what it means to match a property by value: shared by the tools that filter by property
//! (`logseq_find_blocks` over blocks, `logseq_find_pages` over pages, #490, #491), so both say the same thing.
//!
//! The rules (the descriptions of `logseq_find_blocks` and `logseq_find_pages` state them to the model):
//! - the key is the one LogSeq stores (`created-at`) or its camelCase spelling (`createdAt`, which is how the
//!   Editor API sends it), whatever the case, with `_` read as `-`;
//! - the value is an exact string, and a number or boolean is the text JavaScript writes for it (`3`, `true`);
//! - a multi-value property (a set) matches when any one of its values equals the value;
//! - `any_of` (in place of `value`) is a list of strings, of which one is enough. An element matches as a `value`
//!   does, or, when the stored value is text, when it equals one of that text's comma items (#836): the text split on
//!   `,` and the full-width `\u{ff0c}`, each item trimmed, blank ones dropped, as LogSeq's `sep-by-comma` does it
//!   (LogSeq itself splits only the keys `config.edn` lists). Item equality is exact and case-sensitive, and a text
//!   in double quotes is never split. A set's elements are never split, since a page name can hold a comma.
//!
//! "Does one element match this stored value" is one function ([`element_matches`], and in `find_blocks`' query one
//! pattern), and "any" is a step over it, so an `all_of` would be another step over the same two.

use std::collections::HashSet;

use crate::args::Scalar;
use crate::errors::InvalidParameter;
use crate::js;
use crate::wire::{Properties, PropertyValue};

/// A property name LogSeq stores a key under: letters and digits, `-` and `_`, starting with a
/// letter or digit, written in kebab-case and lowercase. It can only be made by [`PropertyKey::parse`],
/// which normalizes the key, so a query can't be built from a name that was never checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyKey(String);

impl PropertyKey {
    /// The property key: `createdAt`, `created_at` and `created-at` are the key LogSeq
    /// stores as `created-at`. A name with any other character is an `InvalidParameter` for `param` (the
    /// parameter the caller sent it in), raised before any LogSeq call.
    pub fn parse(name: &str, param: &str) -> Result<Self, InvalidParameter> {
        // `/^[a-z0-9][a-z0-9_-]*$/i`: ASCII only, whatever the case
        let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !valid {
            return Err(InvalidParameter {
                param: param.to_owned(),
                value: name.to_owned(),
                expected: "a property name made of letters, digits, \"-\" and \"_\", starting with a letter or digit".to_owned(),
                example: Some("status".to_owned()),
            });
        }
        Ok(PropertyKey(stored_spelling(name)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `key`, a property name as the Editor API spells it (camelCase), is this key. Both ways of
    /// spelling the key LogSeq stores are tried, since LogSeq's camelCase of a name with a digit
    /// part (`due-2-go`) is not the reverse of ours.
    pub(crate) fn names(&self, key: &str) -> bool {
        key == self.camel() || stored_spelling(key) == self.0
    }

    /// The key as the Editor API writes it: the parts after a `-` start with a capital (`created-by` is `createdBy`).
    fn camel(&self) -> String {
        let mut out = String::with_capacity(self.0.len());
        for (index, part) in self.0.split('-').enumerate() {
            let mut letters = part.chars();
            match (index, letters.next()) {
                (0, Some(first)) => out.push(first),
                (_, Some(first)) => out.push(first.to_ascii_uppercase()),
                (_, None) => {}
            }
            out.push_str(letters.as_str());
        }
        out
    }
}

/// The most strings `any_of` takes, as `names` takes names.
pub const MAX_ANY_OF: usize = 50;

/// The two characters that separate the items of a comma list: the comma and the full-width comma.
pub(crate) const COMMAS: [char; 2] = [',', '\u{ff0c}'];

/// What the property must hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    /// `value`: the text it is matched by
    Value(String),
    /// `any_of`: the strings as the caller sent them, at least one
    AnyOf(Vec<String>),
}

/// The property filter, checked: a key LogSeq can store and what it must hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyFilter {
    pub key: PropertyKey,
    pub wanted: Wanted,
}

impl PropertyFilter {
    /// Whether `properties`, those of one page as the Editor API sends them, pass the filter. `None` when they don't.
    /// When they do, the elements of `any_of` that match, as sent, in request order and each distinct string once;
    /// for a `value` filter the list is empty.
    pub(crate) fn matched(&self, properties: Option<&Properties>) -> Option<Vec<String>> {
        let holds = |test: &dyn Fn(&PropertyValue) -> bool| {
            properties.is_some_and(|properties| properties.0.iter().any(|(name, value)| self.key.names(name) && test(value)))
        };
        match &self.wanted {
            Wanted::Value(wanted) => holds(&|value| value_matches(value, wanted)).then(Vec::new),
            Wanted::AnyOf(elements) => {
                let mut seen = HashSet::new();
                let matched: Vec<String> = elements
                    .iter()
                    .filter(|element| seen.insert(element.as_str()) && holds(&|value| element_matches(value, element)))
                    .cloned()
                    .collect();
                (!matched.is_empty()).then_some(matched)
            }
        }
    }
}

/// `property` takes exactly one of `value` and `any_of`, and neither goes without it. Anything else is refused before
/// any LogSeq call, naming the parameter at fault. A key LogSeq can't store is refused the same way, ahead of the
/// pairing (the arguments are checked in the order the schema lists them).
pub fn property_filter(property: Option<&str>, value: Option<&Scalar>, any_of: Option<&[String]>) -> Result<Option<PropertyFilter>, InvalidParameter> {
    let refuse = |param: &str, sent: &str, expected: &str, example: &str| InvalidParameter {
        param: param.to_owned(),
        value: sent.to_owned(),
        expected: expected.to_owned(),
        example: Some(example.to_owned()),
    };
    let Some(property) = property else {
        let expected = match (value, any_of) {
            (None, None) => return Ok(None),
            (_, Some(_)) => "the property to match any_of against",
            (Some(_), None) => "the property to match value against (property and value go together)",
        };
        return Err(refuse("property", "missing", expected, "property: \"status\""));
    };
    let key = PropertyKey::parse(property, "property")?;
    let wanted = match (value, any_of) {
        (Some(value), None) => Wanted::Value(value.to_js_string()),
        (None, Some(elements)) => Wanted::AnyOf(elements.to_vec()),
        (Some(_), Some(_)) => return Err(refuse("any_of", "sent with value", "value or any_of, not both", "any_of: [\"Alice\", \"Bob\"]")),
        (None, None) => {
            return Err(refuse("value", "missing", "the value to match: value or any_of (property takes exactly one of them)", "value: \"active\""));
        }
    };
    Ok(Some(PropertyFilter { key, wanted }))
}

/// White space as JavaScript's `\s` has it, which is what the query's pattern and LogSeq's own trim of an item use:
/// Rust's set with the byte-order mark (U+FEFF) added and NEL (U+0085) left out.
fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// Whether `element` could be a comma item at all: it holds neither comma and has no white space at either end.
/// Any other element can only match a whole value.
pub(crate) fn can_be_an_item(element: &str) -> bool {
    !element.is_empty() && !element.contains(COMMAS) && element.trim_matches(is_js_space) == element
}

/// A text in double quotes is stored as written and never split.
fn is_quoted(text: &str) -> bool {
    text.len() >= 2 && text.starts_with('"') && text.ends_with('"')
}

/// Whether one element of `any_of` matches a stored value: as a `value` does, or as a comma item of a text.
pub(crate) fn element_matches(value: &PropertyValue, element: &str) -> bool {
    value_matches(value, element)
        || match value {
            PropertyValue::Text(text) => {
                !is_quoted(text) && can_be_an_item(element) && text.split(COMMAS).any(|item| item.trim_matches(is_js_space) == element)
            }
            PropertyValue::Number(_) | PropertyValue::Flag(_) | PropertyValue::Set(_) | PropertyValue::Other => false,
        }
}

/// The key as LogSeq stores it: kebab-case, lowercase, `_` as `-`.
fn stored_spelling(name: &str) -> String {
    kebab_case(name).replace('_', "-").to_ascii_lowercase()
}

/// `.replace(/([a-z0-9])([A-Z])/g, '$1-$2')`: a hyphen between a lowercase letter or digit and a
/// capital. Matches don't overlap, so the capital that ends one match can't start the next:
/// `aBC` becomes `a-BC`, not `a-B-C`.
fn kebab_case(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    let mut at = 0;
    while at < chars.len() {
        if at + 1 < chars.len() && (chars[at].is_ascii_lowercase() || chars[at].is_ascii_digit()) && chars[at + 1].is_ascii_uppercase() {
            out.push(chars[at]);
            out.push('-');
            out.push(chars[at + 1]);
            at += 2;
        } else {
            out.push(chars[at]);
            at += 1;
        }
    }
    out
}

/// Whether a stored property value matches `wanted`, as the Datalog of `find_blocks` decides it: a scalar when its
/// text is `wanted` (a number as JavaScript writes it), a set when one of its strings is.
pub(crate) fn value_matches(value: &PropertyValue, wanted: &str) -> bool {
    match value {
        PropertyValue::Text(text) => text == wanted,
        PropertyValue::Number(number) => js::number_to_string(*number) == wanted,
        PropertyValue::Flag(flag) => flag.to_string() == wanted,
        PropertyValue::Set(items) => items.iter().any(|item| item == wanted),
        PropertyValue::Other => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> String {
        PropertyKey::parse(name, "property_key").unwrap().as_str().to_owned()
    }

    #[test]
    fn a_key_is_written_as_logseq_stores_it() {
        assert_eq!(key("status"), "status");
        assert_eq!(key("created-at"), "created-at");
        assert_eq!(key("createdAt"), "created-at");
        assert_eq!(key("created_at"), "created-at");
        assert_eq!(key("Status"), "status");
        assert_eq!(key("x1Y"), "x1-y");
        assert_eq!(key("7"), "7");
        // matches don't overlap: the capital that ends one hyphen doesn't start the next
        assert_eq!(key("aBC"), "a-bc");
        assert_eq!(key("aBcD"), "a-bc-d");
        assert_eq!(key("ABC"), "abc");
        assert_eq!(key("a_Bc"), "a-bc");
    }

    #[test]
    fn a_name_with_other_characters_is_refused_with_the_name_as_sent_and_the_parameter_it_came_in() {
        for name in ["", "-a", "_a", "a b", "a:b", "a.b", "a\n", "\u{e9}t\u{e9}", "a\u{212a}", "[x]"] {
            for param in ["property_key", "property"] {
                let error = PropertyKey::parse(name, param).unwrap_err();
                assert_eq!(
                    error.to_string(),
                    format!(
                        "Invalid parameter '{param}': {name}\n\nExpected: a property name made of letters, digits, \"-\" and \"_\", starting with a letter or digit\nExample: status"
                    ),
                    "{name:?}"
                );
            }
        }
    }

    #[test]
    fn the_editor_spelling_of_a_key_is_camel_case_and_either_spelling_names_it() {
        let named = |asked: &str, stored: &str| PropertyKey::parse(asked, "property").unwrap().names(stored);
        assert!(named("created-by", "createdBy"));
        assert!(named("createdBy", "createdBy"));
        assert!(named("CREATED_BY", "createdBy"));
        assert!(named("status", "status"));
        assert!(named("Status", "status"));
        // LogSeq spells a digit part its own way, and a key is found whichever way it is asked for
        assert!(named("due-2-go", "due2Go"));
        assert!(named("due2Go", "due2Go"));
        // a different key is not the key, and nothing is matched loosely
        assert!(!named("created-by", "createdAt"));
        assert!(!named("createdby", "createdBy"));
        assert!(!named("status", "statuses"));
        assert!(!named("status", ""));
    }

    #[test]
    fn a_value_matches_as_the_property_query_matches_it() {
        let text = |text: &str| PropertyValue::Text(text.to_owned());
        let set = |items: &[&str]| PropertyValue::Set(items.iter().map(|item| (*item).to_owned()).collect());
        assert!(value_matches(&text("active"), "active"));
        assert!(!value_matches(&text("active"), "Active"), "exact, case included");
        assert!(!value_matches(&text("active"), "act"));
        assert!(value_matches(&PropertyValue::Number(3.0), "3"));
        assert!(value_matches(&PropertyValue::Number(0.75), "0.75"));
        assert!(!value_matches(&PropertyValue::Number(3.0), "3.0"));
        assert!(value_matches(&PropertyValue::Flag(true), "true"));
        assert!(value_matches(&PropertyValue::Flag(false), "false"));
        assert!(!value_matches(&PropertyValue::Flag(true), "false"));
        // a set matches on any one of its strings, and a text never matches by being part of one
        assert!(value_matches(&set(&["Alice", "Bob"]), "Bob"));
        assert!(!value_matches(&set(&["Alice", "Bob"]), "Alice, Bob"));
        assert!(!value_matches(&set(&[]), ""));
        assert!(!value_matches(&PropertyValue::Other, "null"));
        assert!(!value_matches(&PropertyValue::Other, ""));
    }

    fn filter(property: &str, value: Option<&str>, any_of: Option<&[&str]>) -> Result<Option<PropertyFilter>, InvalidParameter> {
        let any_of: Option<Vec<String>> = any_of.map(|elements| elements.iter().map(|element| (*element).to_owned()).collect());
        property_filter(Some(property), value.map(|value| Scalar::Text(value.to_owned())).as_ref(), any_of.as_deref())
    }

    fn matched(stored: PropertyValue, any_of: &[&str]) -> Option<Vec<String>> {
        let filter = filter("nicknames", None, Some(any_of)).unwrap().unwrap();
        filter.matched(Some(&Properties(vec![("nicknames".to_owned(), stored)])))
    }

    fn text(text: &str) -> PropertyValue {
        PropertyValue::Text(text.to_owned())
    }

    #[test]
    fn a_page_has_a_property_when_one_of_its_keys_names_it_and_the_value_matches() {
        let properties = Properties(vec![
            ("type".to_owned(), text("project")),
            ("createdBy".to_owned(), PropertyValue::Set(vec!["Alice".to_owned()])),
        ]);
        let has = |name: &str, value: &str| filter(name, Some(value), None).unwrap().unwrap().matched(Some(&properties));
        assert_eq!(has("type", "project"), Some(vec![]), "a value filter lists no elements");
        assert_eq!(has("created-by", "Alice"), Some(vec![]));
        assert_eq!(has("created-by", "Bob"), None);
        assert_eq!(has("status", "project"), None);
        assert_eq!(filter("type", Some("project"), None).unwrap().unwrap().matched(None), None);
    }

    #[test]
    fn an_element_matches_a_whole_value_or_one_comma_item_of_a_text() {
        let yes = |stored: &str, element: &str| element_matches(&text(stored), element);
        assert!(yes("Bobby, Rob", "Rob") && yes("Bobby, Rob", "Bobby") && yes("Bobby, Rob", "Bobby, Rob"));
        assert!(!yes("Rob, Bobby", "Bobby, Rob"), "a comma element never matches items");
        assert!(!yes("Al, Bobby, Rob", "Bobby, Rob"), "nor a run of them");
        assert!(yes("Bobby\u{ff0c} Rob", "Rob"), "the full-width comma separates too");
        assert!(!yes("Bobby, Rob", "rob") && !yes("Bobby, Rob", "Ro"), "exact, case included");
        assert!(!yes("\"Bobby, Rob\"", "Rob"), "a quoted value is not split");
        assert!(yes("\"Bobby, Rob\"", "\"Bobby, Rob\""), "but it matches whole");
        // the end items of a quoted text carry the quote marks, so only a middle one shows the text is left whole
        assert!(!yes("\"Al, Bobby, Rob\"", "Bobby"), "not split in the middle either");
        assert!(yes("\"open, Rob", "Rob") && yes("Rob, shut\"", "Rob"), "one quote does not quote a value");
        // blank items are dropped, and no element is blank
        assert!(yes("a,,b,", "a") && yes("a,,b,", "b") && !yes("a,,b,", "") && !yes("a, ,b", " "));
        // an element with white space at an end can only be a whole value
        assert!(!yes("Bobby,  Rob", " Rob") && yes(" Rob", " Rob"));
        // the white space is JavaScript's: a byte-order mark is trimmed, NEL is not
        assert!(yes("a,\u{feff}b\u{feff}", "b") && !yes("a,\u{85}b", "b") && yes("a,\u{85}b", "\u{85}b"));
        assert!(yes("1,000", "1") && yes("1,000", "000"));
        // a set's elements are never split, and numbers and booleans match as text only
        let set = PropertyValue::Set(vec!["Jan 15th, 2025".to_owned()]);
        assert!(!element_matches(&set, "2025") && element_matches(&set, "Jan 15th, 2025"));
        assert!(element_matches(&PropertyValue::Number(1.0), "1") && element_matches(&PropertyValue::Flag(true), "true"));
        assert!(!element_matches(&PropertyValue::Other, "x"));
    }

    #[test]
    fn matched_lists_the_elements_as_sent_in_request_order_each_distinct_string_once() {
        let owned = |elements: &[&str]| Some(elements.iter().map(|element| (*element).to_owned()).collect::<Vec<_>>());
        assert_eq!(matched(text("Bobby, Rob"), &["Rob", "Al", "Bobby, Rob", "Rob", "Bobby"]), owned(&["Rob", "Bobby, Rob", "Bobby"]));
        assert_eq!(matched(text("Al, Bobby"), &["Bobby", "Rob"]), owned(&["Bobby"]));
        assert_eq!(matched(text("Rob, Bobby"), &["Bobby", "Rob"]), owned(&["Bobby", "Rob"]));
        assert_eq!(matched(text("Bobby, Rob"), &["rob", "Ro"]), None);
        let set = PropertyValue::Set(vec!["Alice".to_owned(), "Bob".to_owned()]);
        assert_eq!(matched(set, &["Carol", "Bob"]), owned(&["Bob"]));
    }

    #[test]
    fn property_takes_exactly_one_of_value_and_any_of_and_each_refusal_names_the_parameter() {
        let param = |property: Option<&str>, value: Option<&str>, any_of: Option<&[String]>| {
            property_filter(property, value.map(|value| Scalar::Text(value.to_owned())).as_ref(), any_of).unwrap_err().param
        };
        let elements = vec!["a".to_owned()];
        assert_eq!(param(Some("status"), None, None), "value");
        assert_eq!(param(Some("status"), Some("x"), Some(&elements)), "any_of");
        assert_eq!(param(None, None, Some(&elements)), "property");
        assert_eq!(param(None, Some("x"), Some(&elements)), "property");
        assert_eq!(param(None, Some("x"), None), "property");
        // a bad key is reported ahead of the pairing
        assert_eq!(param(Some("a b"), Some("x"), Some(&elements)), "property");
        assert!(property_filter(None, None, None).unwrap().is_none());
    }
}
