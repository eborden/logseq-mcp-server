//! The read of the page a memory write names, the types that say what it found, and the only calls in this server that
//! write to a graph (ADR-0046 points 4 to 7). `tests/guards/write-methods.test.ts` holds the names of the write methods
//! to this file.
//!
//! No write function takes a string of the caller's. A page name reaches a write only from a [`Target`], which is built
//! from a [`MemoryPath`]. A block uuid reaches one only inside a [`PageBlock`], whose fields are private to this module
//! and which only a read here builds, from a block it found on that page: a block of a memory, or the one block the same
//! call just put on an empty page. The text written is a parsed [`FileText`], or the [`Edited`] content that the checks
//! of `edit.rs` made from a block's own, and nothing else.
//!
//! What LogSeq does that these calls allow for is in `docs/logseq-behaviour.md`, "Writing".

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, MutexGuard};

use crate::client::LogseqClient;
use crate::edn::{BlockUuid, DatalogInput, PageName, Query};
use crate::errors::ToolError;
use crate::memory::edit::Edited;
use crate::memory::file_text::{Block, FileText, MARKER_KEY};
use crate::memory::{MemoryPath, Namespace, is_memory};
use crate::resolve::RETRY_ADVICE;
use crate::wire::{DATALOG_METHOD, Properties, parse};

const CREATE_PAGE: &str = "logseq.Editor.createPage";
const APPEND_BLOCK: &str = "logseq.Editor.appendBlockInPage";
const INSERT_BLOCKS: &str = "logseq.Editor.insertBatchBlock";
const UPDATE_BLOCK: &str = "logseq.Editor.updateBlock";
const DELETE_PAGE: &str = "logseq.Editor.deletePage";
const PAGE_TREE: &str = "logseq.Editor.getPageBlocksTree";

/// The blanks put in front of every later line of a block sent to `insertBatchBlock`, which takes up to two off each.
const PADDING: &str = "  ";

/// One memory write at a time in a server, held over the read, the write and the read-back (ADR-0046 point 6), so a
/// retry sent while the first call runs waits for it. It keeps nothing between calls.
#[derive(Debug, Default)]
pub struct WriteLock(Mutex<()>);

impl WriteLock {
    pub(super) async fn hold(&self) -> MutexGuard<'_, ()> {
        self.0.lock().await
    }
}

/// The page a write names. It is made only from a memory path, so it is under the namespace, and `/memories`, which
/// names no page, is never one.
pub(super) struct Target {
    path: MemoryPath,
    name: PageName,
}

impl Target {
    pub(super) fn of(path: &MemoryPath, namespace: &Namespace) -> Option<Target> {
        let name = path.page_name(namespace)?;
        Some(Target { path: path.clone(), name })
    }

    pub(super) fn path(&self) -> &str {
        self.path.as_str()
    }

    pub(super) fn page(&self) -> &str {
        self.name.as_str()
    }
}

/// A block found on the page of a memory path by a read of this call.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct PageBlock {
    uuid: BlockUuid,
    /// The path whose page the block was read from (ADR-0046 point 4)
    #[allow(dead_code)] // held as the proof of where the uuid came from
    path: MemoryPath,
}

/// The one block this call put on a page that had none, read back from that page. Only it is ever rewritten.
pub(super) struct OwnBlock(PageBlock);

/// What `appendBlockInPage` answered: a uuid that nothing is written to until a read finds it on the page.
pub(super) struct Appended {
    uuid: BlockUuid,
    content: String,
}

/// A target no page has: what `createPage` may be called for.
pub(super) struct AbsentPage<'a>(&'a Target);

/// A page with no blocks and no properties, such as one only a link made: what a first block may be appended to.
pub(super) struct EmptyPage<'a>(&'a Target);

/// Where `insertBatchBlock` puts blocks, seen from a block of the memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place<'a> {
    /// After the block and what is under it, as its siblings
    After(&'a PageBlock),
    /// Under the block, before the children it has
    Under(&'a PageBlock),
}

/// A block and the blocks under it, as LogSeq holds them.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Stored {
    block: PageBlock,
    pub(super) content: String,
    pub(super) children: Vec<Stored>,
}

impl Stored {
    pub(super) fn block(&self) -> &PageBlock {
        &self.block
    }
}

/// A page that is a memory.
pub(super) struct MemoryPage {
    /// The name of the page the read found it under: what a delete of it names
    name: PageName,
    /// Whether the read saw that the page has a file: `false` when it did not ask
    saved: bool,
    /// The block that holds the page's properties, and its text. `None` when the page has no such block
    property_block: Option<(PageBlock, String)>,
    /// The other top-level blocks
    body: Vec<Stored>,
}

impl MemoryPage {
    pub(super) fn property_text(&self) -> Option<&str> {
        self.property_block.as_ref().map(|(_, text)| text.as_str())
    }

    /// The top-level blocks but the property block
    pub(super) fn body(&self) -> &[Stored] {
        &self.body
    }

    /// Whether LogSeq has saved the page to a file, as far as a [`Also::File`] read saw.
    pub(super) fn saved(&self) -> bool {
        self.saved
    }

    pub(super) fn first_block(&self) -> Option<&PageBlock> {
        self.property_block.as_ref().map(|(block, _)| block)
    }

    /// Every block of the page in page order, the property block first: each with its content and whether it is that
    /// block.
    pub(super) fn blocks(&self) -> Vec<(&PageBlock, &str, bool)> {
        fn add<'a>(blocks: &'a [Stored], out: &mut Vec<(&'a PageBlock, &'a str, bool)>) {
            for stored in blocks {
                out.push((&stored.block, &stored.content, false));
                add(&stored.children, out);
            }
        }
        let mut out: Vec<_> = self.property_block.iter().map(|(block, text)| (block, text.as_str(), true)).collect();
        add(&self.body, &mut out);
        out
    }
}

pub(super) enum State<'a> {
    Absent(AbsentPage<'a>),
    Empty(EmptyPage<'a>),
    Memory(MemoryPage),
    /// A page with blocks or properties that does not carry the marker
    NotMemory,
}

/// The page a write names, as LogSeq has it now.
pub(super) struct Found<'a> {
    pub(super) state: State<'a>,
    /// Whether the page is in an alias group: a write by its name could reach another page
    pub(super) aliased: bool,
    /// Whether the page or a block of it is written as Org
    pub(super) org: bool,
}

#[derive(Deserialize)]
struct PageRow {
    format: Option<String>,
    properties: Option<Properties>,
    /// The pages this one is an alias of
    alias: Option<Vec<IgnoredAny>>,
    /// The pages that are aliases of this one: an alias made in the editor is stored on the declaring page alone
    #[serde(rename = "_alias")]
    aliased_by: Option<Vec<IgnoredAny>>,
    /// Pulled by an [`Also::File`] read alone. LogSeq gives a page one when it first saves it
    file: Option<IgnoredAny>,
}

/// What a read of the page asks beyond what every write does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Also {
    Nothing,
    /// Whether the page has a file, which a delete asks
    File,
}

#[derive(Deserialize)]
struct TreeBlock {
    uuid: String,
    content: Option<String>,
    #[serde(rename = "preBlock?")]
    pre: Option<bool>,
    format: Option<String>,
    properties: Option<Properties>,
    children: Option<Vec<TreeBlock>>,
}

impl TreeBlock {
    fn is_org(&self) -> bool {
        self.format.as_deref() == Some("org") || self.children.iter().flatten().any(TreeBlock::is_org)
    }

    fn stored(self, target: &Target) -> Result<Stored, ToolError> {
        let block = self.found_on(target)?;
        let content = self.content.unwrap_or_default();
        let children = self.children.unwrap_or_default().into_iter().map(|child| child.stored(target)).collect::<Result<_, _>>()?;
        Ok(Stored { block, content, children })
    }

    /// The block as one a write may name: only a read of `target`'s page calls this.
    fn found_on(&self, target: &Target) -> Result<PageBlock, ToolError> {
        Ok(PageBlock { uuid: BlockUuid::parse(&self.uuid)?, path: target.path.clone() })
    }
}

fn page_query(name: &PageName, also: Also) -> Query {
    let file = match also {
        Also::Nothing => "",
        Also::File => " {:block/file [:db/id]}",
    };
    let text = format!(
        "[:find (pull ?p [:db/id :block/format :block/properties {{:block/alias [:db/id]}} {{:block/_alias [:db/id]}}{file}]) \
         :in $ ?name :where [?p :block/name ?name]]"
    );
    Query { text, inputs: vec![DatalogInput::PageName(name.clone())] }
}

/// LogSeq answered `null` where the page or its blocks were asked for: never "no page" (BR-0011).
fn unanswered() -> ToolError {
    ToolError::Failed(format!(
        "LogSeq returned no answer when asked for the memory's page (possibly no graph open or a re-index in progress). {RETRY_ADVICE}"
    ))
}

async fn page_row(client: &LogseqClient, target: &Target, also: Also) -> Result<Option<PageRow>, ToolError> {
    let query = page_query(&target.name, also);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let rows = parse::<Option<Vec<(PageRow,)>>>(DATALOG_METHOD, &answer)?.ok_or_else(unanswered)?;
    Ok(rows.into_iter().next().map(|(row,)| row))
}

async fn tree(client: &LogseqClient, target: &Target) -> Result<Vec<TreeBlock>, ToolError> {
    let answer = client.call_api(PAGE_TREE, &[json!(target.page())]).await?;
    parse::<Option<Vec<TreeBlock>>>(PAGE_TREE, &answer)?.ok_or_else(unanswered)
}

/// The page `target` names: 1 query, and 1 call for its blocks when it exists.
pub(super) async fn read<'a>(client: &LogseqClient, target: &'a Target) -> Result<Found<'a>, ToolError> {
    read_also(client, target, Also::Nothing).await
}

/// [`read`], asking `also` in the same query.
pub(super) async fn read_also<'a>(client: &LogseqClient, target: &'a Target, also: Also) -> Result<Found<'a>, ToolError> {
    let Some(page) = page_row(client, target, also).await? else {
        return Ok(Found { state: State::Absent(AbsentPage(target)), aliased: false, org: false });
    };
    let mut blocks = tree(client, target).await?;
    let aliased = [page.alias, page.aliased_by].into_iter().flatten().any(|group| !group.is_empty());
    let org = page.format.as_deref() == Some("org") || blocks.iter().any(TreeBlock::is_org);
    let state = if is_memory(page.properties.as_ref()) {
        let property_block = match blocks.first() {
            // a property block with blocks under it is read as holding none, so they count as the page's own
            Some(first) if first.pre == Some(true) && first.children.iter().flatten().next().is_none() => {
                let first = blocks.remove(0);
                Some((first.found_on(target)?, first.content.unwrap_or_default()))
            }
            _ => None,
        };
        let body = blocks.into_iter().map(|block| block.stored(target)).collect::<Result<_, _>>()?;
        State::Memory(MemoryPage { name: target.name.clone(), saved: page.file.is_some(), property_block, body })
    } else if blocks.is_empty() && page.properties.is_none_or(|properties| properties.0.is_empty()) {
        State::Empty(EmptyPage(target))
    } else {
        State::NotMemory
    };
    Ok(Found { state, aliased, org })
}

/// Proof that a read found no page under the target's: what a delete also needs, since LogSeq keeps a page with pages
/// under it, emptied (ADR-0046 point 7).
pub(super) struct Childless(());

fn under_query(name: &PageName) -> Query {
    let text = "[:find ?name :in $ ?prefix :where [?p :block/name ?name] [(clojure.string/starts-with? ?name ?prefix)]]";
    let prefix = PageName::new(&format!("{}/", name.as_str()));
    Query { text: text.to_owned(), inputs: vec![DatalogInput::PageName(prefix)] }
}

/// Whether no page is under the target's, a memory or not, one only a link made included. `None` when one is. 1 query.
pub(super) async fn childless(client: &LogseqClient, target: &Target) -> Result<Option<Childless>, ToolError> {
    let query = under_query(&target.name);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let under = parse::<Option<Vec<(IgnoredAny,)>>>(DATALOG_METHOD, &answer)?.ok_or_else(unanswered)?;
    Ok(under.is_empty().then_some(Childless(())))
}

/// Delete the page of a memory: LogSeq removes its blocks and moves its file to `logseq/.recycle/`, and leaves the text
/// of what refers to it as it is. LogSeq answers `null` whether or not it did anything: the caller asks [`gone`].
pub(super) async fn delete_page(client: &LogseqClient, page: MemoryPage, _: Childless) -> Result<(), ToolError> {
    client.call_api(DELETE_PAGE, &[json!(page.name.as_str())]).await?;
    Ok(())
}

/// Whether no page has the target's name. 1 query.
pub(super) async fn gone(client: &LogseqClient, target: &Target) -> Result<bool, ToolError> {
    Ok(page_row(client, target, Also::Nothing).await?.is_none())
}

/// Proof that no file of the graph holds anything a write could replace under the name LogSeq gives the target's
/// page. LogSeq writes a page that has no file to one named after it, whatever that file holds: a `title::` line, or
/// a second file with one title, makes a file's name another than its page's, and the write would replace it with no
/// copy kept. Every call that can start a file or add to one takes this.
pub(super) struct FreeFile(());

/// The files LogSeq could write the page `name` to: each way the `/` of a namespaced name is written (`___` of
/// `:triple-lowbar`, `%2F` and `.` of the older format), in either format and any folder, and in any case, since a
/// filesystem may fold it. A memory's page name holds letters, digits, `-`, `_` and `/` alone, so none of it means
/// anything to the pattern.
fn file_pattern(name: &PageName) -> String {
    let stem = name.as_str().split('/').collect::<Vec<_>>().join(r"(___|%2F|\.)");
    format!(r"(?i)(^|/){stem}\.(md|markdown|org)$")
}

fn file_query(name: &PageName) -> Query {
    let text = "[:find (pull ?f [:file/content {:block/_file [:block/name]}]) \
                :in $ ?pattern :where [?f :file/path ?path] [(re-pattern ?pattern) ?re] [(re-find ?re ?path)]]";
    Query { text: text.to_owned(), inputs: vec![DatalogInput::Str(file_pattern(name))] }
}

#[derive(Deserialize)]
struct FileRow {
    content: Option<String>,
    /// The pages LogSeq keeps in this file: none for a second file with one title
    #[serde(rename = "_file")]
    pages: Option<Vec<FilePage>>,
}

#[derive(Deserialize)]
struct FilePage {
    name: String,
}

/// Whether a write to the target may go ahead as far as files go: every file of its name is the target's alone, and,
/// unless the target is a memory (`memory`), holds no text. `None` when one is not. 1 query.
pub(super) async fn free_file(client: &LogseqClient, target: &Target, memory: bool) -> Result<Option<FreeFile>, ToolError> {
    let query = file_query(&target.name);
    let answer = client.execute_datalog_query(&query.text, &query.inputs).await?;
    let files = parse::<Option<Vec<(FileRow,)>>>(DATALOG_METHOD, &answer)?.ok_or_else(unanswered)?;
    let free = files.iter().all(|(file,)| {
        let own = matches!(file.pages.as_deref(), Some([page]) if page.name == target.page());
        // LogSeq leaves a `-` in the file of a page whose last block was removed
        let blank = file.content.as_deref().is_some_and(|content| matches!(content.trim(), "" | "-"));
        own && (memory || blank)
    });
    Ok(free.then_some(FreeFile(())))
}

/// The page properties a memory made from `text` has: the marker, then the ones given.
pub(super) fn properties_of(text: &FileText) -> Vec<(&str, &str)> {
    let given = text.properties().iter().map(|property| (property.key(), property.value()));
    std::iter::once((MARKER_KEY, "true")).chain(given).collect()
}

/// The `key:: value` lines of a property block that holds `properties`.
fn property_lines(properties: &[(&str, &str)]) -> String {
    properties.iter().map(|(key, value)| format!("{key}:: {value}")).collect::<Vec<_>>().join("\n")
}

/// The first of the two writes that give an existing empty page its properties. LogSeq sets no page property for a
/// block that is appended, only for one that is updated, and an update to the same text does nothing: so the marker
/// line is written here with a second blank, which a property's value never keeps.
fn first_write(properties: &[(&str, &str)]) -> String {
    property_lines(properties).replacen(":: ", "::  ", 1)
}

/// Make the page with its properties. LogSeq ignores them when the page exists, and answers as if it had not, so the
/// answer says nothing and the caller reads the page.
pub(super) async fn create_page(client: &LogseqClient, page: &AbsentPage<'_>, _: &FreeFile, text: &FileText) -> Result<(), ToolError> {
    let properties: Map<String, Value> = properties_of(text).into_iter().map(|(key, value)| (key.to_owned(), json!(value))).collect();
    let options = json!({ "redirect": false, "createFirstBlock": false });
    client.call_api(CREATE_PAGE, &[json!(page.0.page()), Value::Object(properties), options]).await?;
    Ok(())
}

#[derive(Deserialize)]
struct AnsweredBlock {
    uuid: String,
}

/// Put the first block on an empty page. Never `insertBatchBlock`, which stores a `* ` in front of it on such a page.
pub(super) async fn append_first_block(client: &LogseqClient, page: &EmptyPage<'_>, _: &FreeFile, text: &FileText) -> Result<Appended, ToolError> {
    let content = first_write(&properties_of(text));
    let answer = client.call_api(APPEND_BLOCK, &[json!(page.0.page()), json!(content), json!({ "focus": false })]).await?;
    let block = parse::<Option<AnsweredBlock>>(APPEND_BLOCK, &answer)?.ok_or_else(unanswered)?;
    Ok(Appended { uuid: BlockUuid::parse(&block.uuid)?, content })
}

/// The appended block, when a read of the page finds it as the only block there, holding what was sent and carrying the
/// marker, and the page still has no properties of its own. Anything else is `None`: something changed the page.
pub(super) async fn own_block(client: &LogseqClient, page: &EmptyPage<'_>, appended: Appended) -> Result<Option<OwnBlock>, ToolError> {
    let target = page.0;
    let Some(row) = page_row(client, target, Also::Nothing).await? else { return Ok(None) };
    let blocks = tree(client, target).await?;
    let [block] = blocks.as_slice() else { return Ok(None) };
    let found = block.found_on(target)?;
    let ours = found.uuid == appended.uuid
        && block.content.as_deref().map(str::trim_end) == Some(appended.content.as_str())
        && block.children.iter().flatten().next().is_none()
        && is_memory(block.properties.as_ref())
        && row.properties.is_none_or(|properties| properties.0.is_empty());
    Ok(ours.then_some(OwnBlock(found)))
}

/// Rewrite the appended block as the property lines, which sets the page's properties. The caller has seen that every
/// page the lines name exists: LogSeq would otherwise make it without a uuid (ADR-0046 point 7).
pub(super) async fn set_properties(client: &LogseqClient, block: &OwnBlock, text: &FileText) -> Result<(), ToolError> {
    let content = property_lines(&properties_of(text));
    client.call_api(UPDATE_BLOCK, &[json!(block.0.uuid.as_str()), json!(content), json!({ "focus": false })]).await?;
    Ok(())
}

/// A block as `insertBatchBlock` takes it, its later lines padded.
fn batch(block: &Block) -> Value {
    let content = block.content().replace('\n', &format!("\n{PADDING}"));
    json!({ "content": content, "children": block.children().iter().map(batch).collect::<Vec<_>>() })
}

/// Add `blocks` at `place`. `sibling` is always passed: without it LogSeq's choice depends on the target. No insert is
/// idempotent: the caller has read that the page lacks them there.
pub(super) async fn insert_blocks(client: &LogseqClient, _: &FreeFile, place: Place<'_>, blocks: &[Block]) -> Result<(), ToolError> {
    let (at, sibling) = match place {
        Place::After(block) => (block, true),
        Place::Under(block) => (block, false),
    };
    let blocks: Vec<Value> = blocks.iter().map(batch).collect();
    client.call_api(INSERT_BLOCKS, &[json!(at.uuid.as_str()), Value::Array(blocks), json!({ "sibling": sibling })]).await?;
    Ok(())
}

/// Give a block of a memory new content, which keeps its uuid. It is the whole content, so the lines LogSeq keeps in a
/// block go back with it. LogSeq answers `null` whether or not it changed anything: the caller reads the page.
pub(super) async fn update_block(client: &LogseqClient, _: &FreeFile, block: &PageBlock, content: &Edited) -> Result<(), ToolError> {
    client.call_api(UPDATE_BLOCK, &[json!(block.uuid.as_str()), json!(content.as_str()), json!({ "focus": false })]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_pattern_takes_each_spelling_of_the_namespace_in_any_folder_and_case() {
        let pattern = file_pattern(&PageName::new("agent/memories/projects/a_b-c"));
        assert_eq!(pattern, r"(?i)(^|/)agent(___|%2F|\.)memories(___|%2F|\.)projects(___|%2F|\.)a_b-c\.(md|markdown|org)$");
    }

    /// With the `/`, so that a longer name that only starts the same is not taken for a page under it.
    #[test]
    fn the_pages_under_a_page_are_asked_for_by_its_bound_name_and_a_slash() {
        let query = under_query(&PageName::new("Agent/Memories/terse-prs"));
        assert!(!query.text.contains("terse"), "{}", query.text);
        assert_eq!(query.inputs, [DatalogInput::PageName(PageName::new("agent/memories/terse-prs/"))]);
    }

    #[test]
    fn the_name_is_bound_and_never_written_into_the_query() {
        for also in [Also::Nothing, Also::File] {
            let query = page_query(&PageName::new("Agent/Memories/terse-prs"), also);
            assert!(!query.text.contains("terse"), "{}", query.text);
            assert_eq!(query.text.contains(":block/file"), also == Also::File, "{}", query.text);
            assert_eq!(query.inputs, [DatalogInput::PageName(PageName::new("agent/memories/terse-prs"))]);
        }
    }

    #[test]
    fn the_root_is_no_target() {
        let namespace = Namespace::default();
        let root = MemoryPath::parse("/memories", "path").unwrap();
        assert!(Target::of(&root, &namespace).is_none());
        let path = MemoryPath::parse("/memories/terse-prs", "path").unwrap();
        let target = Target::of(&path, &namespace).unwrap();
        assert_eq!((target.path(), target.page()), ("/memories/terse-prs", "agent/memories/terse-prs"));
    }

    #[test]
    fn the_marker_is_first_and_the_first_write_differs_from_the_second_in_one_blank() {
        for source in ["", "description:: Alice\nmemory-type:: user\n- body", "agent-memory:: true"] {
            let text = FileText::parse(source).unwrap();
            let properties = properties_of(&text);
            assert_eq!(properties[0], ("agent-memory", "true"), "{source:?}");
            let (first, second) = (first_write(&properties), property_lines(&properties));
            assert_ne!(first, second);
            assert_eq!(first.replacen("::  ", ":: ", 1), second);
            assert!(first.starts_with("agent-memory::  true"), "{first:?}");
        }
        let text = FileText::parse("---\ndescription: a :: b\n---").unwrap();
        assert_eq!(property_lines(&properties_of(&text)), "agent-memory:: true\ndescription:: a :: b");
    }

    /// LogSeq takes up to two blanks off every line of a block after the first, so each gets two more.
    #[test]
    fn every_later_line_of_every_block_is_padded() {
        let text = FileText::parse("- a\n  ```\n      deep\n\n  ```\n  - b\n    c").unwrap();
        let sent: Vec<Value> = text.blocks().iter().map(batch).collect();
        assert_eq!(
            json!(sent),
            json!([{"content": "a\n  ```\n      deep\n  \n  ```", "children": [{"content": "b\n  c", "children": []}]}])
        );
    }
}
