//! `create` (ADR-0047 point 5, ADR-0046 points 6 and 7): write a new memory, or finish one an earlier call started, and
//! report it done only when a read shows it. Everything that writes is in `write.rs`; this decides what to write.
//!
//! What the page is before the call decides what happens:
//! - no page: `createPage` with the properties, then the blocks;
//! - a page with no blocks and no properties (one only a link made): its first block is appended and then updated to
//!   set the properties, but only when every page the property lines name exists, then the blocks;
//! - a memory that already holds what the text says: nothing;
//! - a memory that holds those properties and no block: the blocks;
//! - anything else: an error. `create` never overwrites.
//!
//! Before the first write, one query asks whether a file of the page's name holds something else, and refuses if so.
//!
//! Calls are bounded whatever the text and the graph hold: 3 when nothing is written, 6 or 9 for a new page (without
//! and with blocks), at most 15 for an empty page.

use serde_json::Value;

use crate::client::LogseqClient;
use crate::edn::{DatalogInput, PageName, Query};
use crate::errors::{InvalidParameter, ToolError};
use crate::memory::file_text::{Block, FileText};
use crate::memory::write::{self, FreeFile, Found, MemoryPage, State, Stored, Target, WriteLock};
use crate::memory::{MemoryPath, Namespace};
use crate::resolve::RETRY_ADVICE;
use crate::wire::{DATALOG_METHOD, parse};

const USER_CONFIGS: &str = "logseq.App.getUserConfigs";
const GRAPH_CONFIGS: &str = "logseq.App.getCurrentGraphConfigs";
/// The config key, as `getCurrentGraphConfigs` spells it, whose properties' values are lists of page names.
const SEPARATED_BY_COMMAS: &str = "property/separated-by-commas";

/// Create the memory `path` names from `text`. `true` when this call changed the graph, `false` when the page already
/// held what `text` says.
pub async fn create(
    client: &LogseqClient,
    writes: &WriteLock,
    namespace: &Namespace,
    path: &MemoryPath,
    text: &FileText,
) -> Result<bool, ToolError> {
    let Some(target) = Target::of(path, namespace) else { return Err(not_a_memory_path(path).into()) };
    let _held = writes.hold().await;
    require_markdown(client).await?;
    let found = write::read(client, &target).await?;
    if found.aliased {
        return Err(refused(&target, "the page is in an alias group, so a write by its name could reach another page"));
    }
    if found.org {
        return Err(refused(&target, "the page is an Org page, and only Markdown pages are written"));
    }
    match found.state {
        State::Absent(page) => {
            let free = require_free_file(client, &target, false).await?;
            sent(&target, async {
                write::create_page(client, &page, &free, text).await?;
                let page = written(client, &target).await?;
                add_blocks(client, &target, &free, page, text).await
            })
            .await?;
            Ok(true)
        }
        State::Empty(page) => {
            let free = require_free_file(client, &target, false).await?;
            require_named_pages(client, &target, text).await?;
            sent(&target, async {
                let appended = write::append_first_block(client, &page, &free, text).await?;
                let block = write::own_block(client, &page, appended).await?.ok_or_else(unseen)?;
                write::set_properties(client, &block, text).await?;
                let page = written(client, &target).await?;
                add_blocks(client, &target, &free, page, text).await
            })
            .await?;
            Ok(true)
        }
        State::Memory(page) => {
            if holds_properties(&page, text) && holds_blocks(page.body(), text.blocks()) {
                return Ok(false);
            }
            if !(holds_properties(&page, text) && page.body().is_empty()) {
                return Err(refused(
                    &target,
                    "the page already holds a memory that differs from file_text, and create never overwrites. Read it with \
                     logseq_memory_view, or choose another path",
                ));
            }
            // an earlier call set the properties and stopped there
            let free = require_free_file(client, &target, true).await?;
            sent(&target, add_blocks(client, &target, &free, page, text)).await?;
            Ok(true)
        }
        State::NotMemory => Err(refused(
            &target,
            "the page already exists and is not a memory (it has no agent-memory:: true property), and create never \
             overwrites. Read it with logseq_get_page, or choose another path",
        )),
    }
}

/// `/memories` names the list, not a page.
pub fn not_a_memory_path(path: &MemoryPath) -> InvalidParameter {
    InvalidParameter {
        param: "path".to_owned(),
        value: Value::from(path.as_str()).to_string(),
        expected: "a memory's path, \"/memories/\" then at least one name: /memories itself is the list and is never written".to_owned(),
        example: Some("path: \"/memories/terse-prs\"".to_owned()),
    }
}

/// Refuse the write when a file it could replace holds something else (see [`FreeFile`]).
async fn require_free_file(client: &LogseqClient, target: &Target, memory: bool) -> Result<FreeFile, ToolError> {
    write::free_file(client, target, memory).await?.ok_or_else(|| {
        refused(
            target,
            "a file of the graph already has the name LogSeq gives this page's file and holds something else (a title:: \
             line can name a file's page differently), so a write could replace it. Rename that file, or choose another \
             path",
        )
    })
}

/// A call refused before any write was sent.
fn refused(target: &Target, why: &str) -> ToolError {
    ToolError::Failed(format!("{} (page {}) is not written: {why}. Nothing was changed.", target.path(), target.page()))
}

/// Run the writes of a call. From the first one on, a failure leaves the graph in a state this call can't name: a
/// timeout, a lost connection, an error from LogSeq or a read that does not show the change.
async fn sent(target: &Target, writes: impl Future<Output = Result<(), ToolError>>) -> Result<(), ToolError> {
    writes.await.map_err(|cause| {
        ToolError::Failed(format!(
            "Unknown outcome: a write for {} (page {}) was sent and could not be confirmed, so it is not reported as done. \
             Call logseq_memory_view to see what is there. Repeating the call overwrites nothing.\n\nCause: {cause}",
            target.path(),
            target.page()
        ))
    })
}

/// A write answered and a read does not show it.
fn unseen() -> ToolError {
    ToolError::Failed("LogSeq answered, but a read does not show the change (a page open in the editor can do this).".to_owned())
}

/// The page after a write that gave it its properties: a memory, or the change is not there.
async fn written(client: &LogseqClient, target: &Target) -> Result<MemoryPage, ToolError> {
    match write::read(client, target).await? {
        Found { state: State::Memory(page), aliased: false, org: false } => Ok(page),
        _ => Err(unseen()),
    }
}

/// `page` holds the properties of `text` and no block: add the blocks and read them back.
async fn add_blocks(
    client: &LogseqClient,
    target: &Target,
    free: &FreeFile,
    page: MemoryPage,
    text: &FileText,
) -> Result<(), ToolError> {
    if !(holds_properties(&page, text) && page.body().is_empty()) {
        return Err(unseen());
    }
    if text.blocks().is_empty() {
        return Ok(());
    }
    let first = page.first_block().ok_or_else(unseen)?;
    write::insert_after(client, free, first, text.blocks()).await?;
    let page = written(client, target).await?;
    if holds_properties(&page, text) && holds_blocks(page.body(), text.blocks()) { Ok(()) } else { Err(unseen()) }
}

/// Whether the text of the page's first block holds exactly the properties of `text`, in any order. Read from the
/// text: `:block/properties` keeps only the link names of a value that holds a `[[link]]` (ADR-0046 point 7).
fn holds_properties(page: &MemoryPage, text: &FileText) -> bool {
    let Some(block) = page.property_text() else { return false };
    let mut held = Vec::new();
    for line in block.lines().filter(|line| !line.trim().is_empty()) {
        let Some((key, value)) = line.split_once("::") else { return false };
        let key = key.trim().to_ascii_lowercase();
        // LogSeq writes `id::` under a block another refers to
        if key != "id" {
            held.push((key, value.trim().to_owned()));
        }
    }
    let mut wanted: Vec<(String, String)> =
        write::properties_of(text).into_iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect();
    held.sort_unstable();
    wanted.sort_unstable();
    held == wanted
}

/// A block's content as it is compared: without the lines LogSeq writes into a block itself (`id::` once another
/// refers to it, `collapsed::` once it is folded), and without the blanks at the ends of its lines.
fn comparable(content: &str) -> String {
    let mut fenced = false;
    let lines: Vec<&str> = content
        .split('\n')
        .filter(|line| {
            let line = line.trim_start();
            if line.starts_with("```") || line.starts_with("~~~") {
                fenced = !fenced;
            }
            fenced || !(line.starts_with("id:: ") || line.starts_with("collapsed:: "))
        })
        .map(str::trim_end)
        .collect();
    lines.join("\n").trim_end().to_owned()
}

/// Whether the page's blocks are the blocks of the text, nested the same way, and no others.
fn holds_blocks(held: &[Stored], wanted: &[Block]) -> bool {
    held.len() == wanted.len()
        && held.iter().zip(wanted).all(|(held, wanted)| {
            comparable(&held.content) == comparable(wanted.content()) && holds_blocks(&held.children, wanted.children())
        })
}

/// `create` is refused on a graph whose preferred format is not Markdown: only Markdown was probed (ADR-0046).
async fn require_markdown(client: &LogseqClient) -> Result<(), ToolError> {
    #[derive(serde::Deserialize)]
    struct UserConfigs {
        #[serde(rename = "preferredFormat")]
        preferred_format: String,
    }
    let answer = client.call_api(USER_CONFIGS, &[]).await?;
    let configs = parse::<Option<UserConfigs>>(USER_CONFIGS, &answer)?.ok_or_else(|| {
        ToolError::Failed(format!("LogSeq returned no answer when asked for the graph's preferred format. {RETRY_ADVICE}"))
    })?;
    if configs.preferred_format.eq_ignore_ascii_case("markdown") {
        return Ok(());
    }
    Err(ToolError::Failed("create is refused: this graph's preferred format is not Markdown. Nothing was changed.".to_owned()))
}

/// The keys whose values LogSeq splits at commas into page names, as the graph's config lists them.
async fn comma_keys(client: &LogseqClient) -> Result<Vec<String>, ToolError> {
    let answer = client.call_api(GRAPH_CONFIGS, &[]).await?;
    let configs = parse::<Option<std::collections::BTreeMap<String, serde::de::IgnoredAny>>>(GRAPH_CONFIGS, &answer)?;
    if configs.is_none() {
        return Err(ToolError::Failed(format!("LogSeq returned no answer when asked for the graph's config. {RETRY_ADVICE}")));
    }
    match answer.get(SEPARATED_BY_COMMAS) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(keys) => Ok(parse::<Vec<String>>(GRAPH_CONFIGS, keys)?.into_iter().map(|key| key.trim_start_matches(':').to_owned()).collect()),
    }
}

fn existing_query(names: &[PageName]) -> Query {
    let text = "[:find ?name :in $ [?name ...] :where [?p :block/name ?name]]";
    Query { text: text.to_owned(), inputs: vec![DatalogInput::PageNames(names.to_vec())] }
}

/// Refuse to write property lines into an existing block unless every page they name exists: LogSeq would make a
/// missing one without a uuid, and a later `createPage` naming it would fail (ADR-0046 point 7). 2 calls.
async fn require_named_pages(client: &LogseqClient, target: &Target, text: &FileText) -> Result<(), ToolError> {
    let comma = comma_keys(client).await?;
    let Some(mut names) = named_pages(&write::properties_of(text), &comma) else {
        return Err(refused(
            target,
            "the page exists with no content, and a property value holds a link or tag whose page name can't be told. Write \
             plain [[page]] links and #tags, or choose another path",
        ));
    };
    names.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
    names.dedup();
    let query = existing_query(&names);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let rows = parse::<Option<Vec<(String,)>>>(DATALOG_METHOD, &answer)?.ok_or_else(|| {
        ToolError::Failed(format!("LogSeq returned no answer when asked which pages exist. {RETRY_ADVICE}"))
    })?;
    let missing: Vec<&str> = names.iter().map(PageName::as_str).filter(|name| !rows.iter().any(|(row,)| row == name)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(refused(
        target,
        &format!(
            "the page exists with no content, and properties can be added to it only when every page they name already exists. \
             Missing: {}. Choose another path, or leave those properties and links out",
            missing.join(", ")
        ),
    ))
}

/// The pages the lines of `properties` name: each key, each `[[link]]` and `#tag` of a value, and each item of a value
/// whose key splits at commas. `None` when a value holds something this can't tell a page name from: it errs towards
/// naming more, since a name too many only refuses.
fn named_pages(properties: &[(&str, &str)], comma_keys: &[String]) -> Option<Vec<PageName>> {
    let mut names = Vec::new();
    for &(key, value) in properties {
        names.push(PageName::new(key));
        let items: Vec<&str> = if comma_keys.iter().any(|comma| comma == key) && !value.starts_with('"') {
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
    Some(names)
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
            names(&["description", "project atlas", "a/b", "two words", "short", "日本"])
        );
        assert_eq!(named(&[("learned", "[[Jan 1st, 2025]]")], &[]), names(&["learned", "jan 1st, 2025"]));
        assert_eq!(named(&[("see", "[docs](https://example.com/x)")], &[]), names(&["see"]));
    }

    #[test]
    fn a_value_of_a_comma_key_names_a_page_an_item() {
        assert_eq!(named(&[("reviewers", "Alice, [[Bob]]，Carol,")], &["reviewers"]), names(&["reviewers", "alice", "carol", "bob"]));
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
    fn what_logseq_writes_into_a_block_is_not_compared() {
        assert_eq!(comparable("a  \nid:: 0\ncollapsed:: true\nb"), "a\nb");
        assert_eq!(comparable("a\n```\nid:: 0\n```\nid:: 1"), "a\n```\nid:: 0\n```");
        assert_eq!(comparable("a\n\n"), "a");
        assert_ne!(comparable("a\n  b"), comparable("a\nb"));
    }

    #[test]
    fn the_names_are_bound_and_never_written_into_the_query() {
        let query = existing_query(&[PageName::new("Alice")]);
        assert!(!query.text.contains("alice"), "{}", query.text);
        assert_eq!(query.inputs, [DatalogInput::PageNames(vec![PageName::new("alice")])]);
    }
}
