//! The pages a memory write asks the graph about. The pages that property lines name (ADR-0046 point 7): LogSeq makes a
//! missing one without a uuid when a first block is updated, so a command that updates one asks first whether they all
//! exist. It errs towards naming more, since a name too many only refuses. And the pages the user marked as favorites.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use crate::client::LogseqClient;
use crate::edn::{DatalogInput, PageName, Query};
use crate::errors::ToolError;
use crate::memory::file_text::BUILT_IN_KEYS;
use crate::resolve::RETRY_ADVICE;
use crate::wire::{DATALOG_METHOD, parse};

const GRAPH_CONFIGS: &str = "logseq.App.getCurrentGraphConfigs";
/// The config key, as `getCurrentGraphConfigs` spells it, whose properties' values are lists of page names.
const SEPARATED_BY_COMMAS: &str = "property/separated-by-commas";

/// The config key of the pages the user marked as favorites.
const FAVORITES: &str = "favorites";

/// The graph's config, as LogSeq answers it: never `null`.
async fn graph_configs(client: &LogseqClient) -> Result<Value, ToolError> {
    let answer = client.call_api(GRAPH_CONFIGS, &[]).await?;
    let configs = parse::<Option<BTreeMap<String, IgnoredAny>>>(GRAPH_CONFIGS, &answer)?;
    if configs.is_none() {
        return Err(ToolError::Failed(format!("LogSeq returned no answer when asked for the graph's config. {RETRY_ADVICE}")));
    }
    Ok(answer)
}

/// The names of the pages in the graph's favorites. A delete of one also takes it out of that list, in
/// `logseq/config.edn` (`docs/logseq-behaviour.md`, "deletePage").
pub(super) async fn favorites(client: &LogseqClient) -> Result<Vec<PageName>, ToolError> {
    Ok(config_pages(client).await?.0)
}

/// The page the app opens on, which the graph's config can name. A rename of it rewrites the config.
const DEFAULT_HOME: &str = "default-home";

/// The pages `logseq/config.edn` names, which a rename of one rewrites: the favorites, and the page of `:default-home`.
/// 1 call.
pub(super) async fn config_pages(client: &LogseqClient) -> Result<(Vec<PageName>, Option<PageName>), ToolError> {
    #[derive(Deserialize)]
    struct Home {
        page: Option<String>,
    }
    let configs = graph_configs(client).await?;
    let favorites = match configs.get(FAVORITES) {
        None | Some(Value::Null) => Vec::new(),
        Some(names) => parse::<Vec<String>>(GRAPH_CONFIGS, names)?.iter().map(|name| PageName::new(name.trim())).collect(),
    };
    let home = match configs.get(DEFAULT_HOME) {
        None | Some(Value::Null) => None,
        // a shape this can't read names no page LogSeq would open or rewrite
        Some(home) => serde_json::from_value::<Home>(home.clone()).ok().and_then(|home| home.page).map(|name| PageName::new(name.trim())),
    };
    Ok((favorites, home))
}

/// The keys whose values LogSeq splits at commas into page names, as the graph's config lists them.
pub(super) async fn comma_keys(client: &LogseqClient) -> Result<Vec<String>, ToolError> {
    match graph_configs(client).await?.get(SEPARATED_BY_COMMAS) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(keys) => Ok(parse::<Vec<String>>(GRAPH_CONFIGS, keys)?.into_iter().map(|key| key.trim_start_matches(':').to_owned()).collect()),
    }
}

fn existing_query(names: &[PageName]) -> Query {
    let text = "[:find ?name :in $ [?name ...] :where [?p :block/name ?name]]";
    Query { text: text.to_owned(), inputs: vec![DatalogInput::PageNames(names.to_vec())] }
}

/// The pages the lines of `properties` name: each key that is not one of LogSeq's own, each `[[link]]` and `#tag` of a
/// value, and each item of a value
/// whose key splits at commas. `None` when a value holds something this can't tell a page name from: it errs towards
/// naming more, since a name too many only refuses.
pub(super) fn named_pages(properties: &[(&str, &str)], comma_keys: &[String]) -> Option<Vec<PageName>> {
    let mut names = Vec::new();
    for &(key, value) in properties {
        // as LogSeq reads it: it has no page for a key it keeps for itself
        let key = key.to_lowercase().replace('_', "-");
        if !BUILT_IN_KEYS.contains(&key.as_str()) {
            names.push(PageName::new(&key));
        }
        let items: Vec<&str> = if comma_keys.contains(&key) && !value.starts_with('"') {
            value.split([',', '，']).map(str::trim).filter(|item| !item.is_empty()).collect()
        } else {
            Vec::new()
        };
        for item in items {
            if !item.contains(['[', ']', '#']) {
                names.push(plain_name(item)?);
            }
        }
        named_in(value, &mut names)?;
    }
    names.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
    names.dedup();
    Some(names)
}

/// Which of `names` no page of the graph has. 1 query.
pub(super) async fn missing_pages(client: &LogseqClient, names: Vec<PageName>) -> Result<Vec<String>, ToolError> {
    let query = existing_query(&names);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let rows = parse::<Option<Vec<(String,)>>>(DATALOG_METHOD, &answer)?.ok_or_else(|| {
        ToolError::Failed(format!("LogSeq returned no answer when asked which pages exist. {RETRY_ADVICE}"))
    })?;
    Ok(names.iter().map(PageName::as_str).filter(|name| !rows.iter().any(|(row,)| row == name)).map(str::to_owned).collect())
}

/// A page name as written in a link, when LogSeq stores it as it stands.
fn plain_name(name: &str) -> Option<PageName> {
    let rewritten = name.is_empty() || name != name.trim() || name.starts_with(['#', '/']) || name.ends_with('/');
    (!rewritten).then(|| PageName::new(name))
}

/// The `[[links]]` and `#tags` of a value.
fn named_in(value: &str, names: &mut Vec<PageName>) -> Option<()> {
    // a markdown link to a file can be a page reference too
    if value.split("](").skip(1).any(|target| !target.starts_with("http://") && !target.starts_with("https://")) {
        return None;
    }
    let mut rest = value;
    let mut outside = String::new();
    while let Some(start) = rest.find("[[") {
        let (before, link) = rest.split_at(start);
        let end = link.find("]]")?;
        let name = &link[2..end];
        if name.contains(['[', ']']) {
            return None;
        }
        names.push(plain_name(name)?);
        outside.push_str(before);
        // `#[[a b]]` is the link's tag, not a tag of its own
        if outside.ends_with('#') {
            outside.pop();
        }
        outside.push(' ');
        rest = &link[end + 2..];
    }
    outside.push_str(rest);
    if outside.contains("]]") {
        return None;
    }
    // a word's tag is all that follows its first `#`, so a second `#` in it is not a tag this can tell
    for (_, after) in outside.split_whitespace().filter_map(|word| word.split_once('#')) {
        let tag = after.trim_end_matches([',', '.', ';', ':', '!', '?', '"', '\'', ')']);
        if tag.is_empty() {
            // `C#`, or a `#` before a space
            continue;
        }
        if !tag.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/')) {
            return None;
        }
        names.push(plain_name(tag)?);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(properties: &[(&str, &str)], comma: &[&str]) -> Option<Vec<String>> {
        let comma: Vec<String> = comma.iter().map(|key| (*key).to_owned()).collect();
        named_pages(properties, &comma).map(|names| names.iter().map(|name| name.as_str().to_owned()).collect())
    }

    fn names(names: &[&str]) -> Option<Vec<String>> {
        Some(names.iter().map(|name| (*name).to_owned()).collect())
    }

    #[test]
    fn keys_links_and_tags_name_pages() {
        assert_eq!(named(&[("agent-memory", "true"), ("description", "Alice wants short notes")], &[]), names(&["agent-memory", "description"]));
        assert_eq!(
            named(&[("description", "see [[Project Atlas]] and [[a/b]], #Short, #[[two words]] #日本 C# 5 # 6")], &[]),
            names(&["a/b", "description", "project atlas", "short", "two words", "日本"])
        );
        assert_eq!(named(&[("learned", "[[Jan 1st, 2025]]")], &[]), names(&["jan 1st, 2025", "learned"]));
        assert_eq!(named(&[("see", "[docs](https://example.com/x)")], &[]), names(&["see"]));
    }

    #[test]
    fn a_key_is_named_as_logseq_reads_it_and_logseq_s_own_keys_are_not() {
        assert_eq!(named(&[("My_Key", "x"), ("id", "12"), ("collapsed", "true"), ("tags", "#a")], &[]), names(&["a", "my-key"]));
    }

    #[test]
    fn a_value_of_a_comma_key_names_a_page_an_item() {
        assert_eq!(named(&[("reviewers", "Alice, [[Bob]]，Carol,")], &["reviewers"]), names(&["alice", "bob", "carol", "reviewers"]));
        assert_eq!(named(&[("reviewers", "\"Alice, Bob\"")], &["reviewers"]), names(&["reviewers"]));
        assert_eq!(named(&[("description", "Alice, Bob")], &["reviewers"]), names(&["description"]));
    }

    #[test]
    fn what_can_t_be_told_is_none() {
        for value in [
            "[[a [[b]] c]]", "[[a", "a]]", "[[a][label]]", "[[ a]]", "[[a ]]", "[[#a]]", "[[a/]]", "[[]]", "#a（b）", "#a,b", "#a#b",
            "#👩", "[file](../pages/x.md)", "[a](http://example.com) [b](../pages/x.md)", "[a](../pages/x.md) [b](https://example.com)",
        ] {
            assert_eq!(named(&[("description", value)], &[]), None, "{value}");
        }
    }

    #[test]
    fn the_names_are_bound_and_never_written_into_the_query() {
        let query = existing_query(&[PageName::new("Alice")]);
        assert!(!query.text.contains("alice"), "{}", query.text);
        assert_eq!(query.inputs, [DatalogInput::PageNames(vec![PageName::new("alice")])]);
    }
}
