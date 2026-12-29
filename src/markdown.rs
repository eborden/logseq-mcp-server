//! The one Markdown renderer (#43). Every tool that takes
//! `format: "markdown"` and the `logseq://page/{name}` resource render through here, so a page
//! looks the same wherever it is read. Never add a second renderer.
//!
//! Layout, the way LogSeq stores a page:
//! - a `#` title and any `(resolved from ...)` note, then page properties as `key:: value` lines;
//! - blocks as `- ` bullets, one tab per nesting level, continuation lines of a multi-line block
//!   indented under the bullet;
//! - `((uuid))` refs stay exactly as written. With `resolve_refs` a block also shows its
//!   `resolvedContent` on a `[resolved]` line below it;
//! - a short footer for warnings, `hasMore` and tips ([`render_footer`]);
//! - when the result has a warning or `hasMore`, or was cut at its length limit, [`STATUS_LINE`] under the title and
//!   notes, so a reader knows before the data (BR-0013). The renderers return a [`Body`], which only [`with_footer`]
//!   turns into text, so no result goes out without the line it should have.
//!
//! `logseq_memory_view` returns its result through [`render_memory`] (ADR-0049): a head, a line of totals, then the
//! memory's numbered lines and one `- ` line per memory listed. Text from the graph sits only on those lines and the
//! `page:` line of the head, and stays on one line of output.
//!
//! The functions are pure: they take the tools' result objects (`serde_json::Value`, as LogSeq
//! sent them), or the typed lines of a memory, and return text. They read tolerantly, because the shapes
//! differ by source (Editor API camelCase, Datalog kebab-case, `children` that are unfetched
//! `["uuid", "<id>"]` tuples rather than blocks).
//!
//! The outline also takes `compact` (titles and ids: a first-line snippet and the block's
//! `((uuid))`), `show_uuid` (the `((uuid))` after a block's text) and `show_page` (`(in [[Page]])`
//! after it). Only the context tools use them (`crate::markdown_context`).
//!
//! Lengths and cuts count characters (code points), never UTF-16 code units, so a cut never lands inside one.

use serde_json::{Map, Value};

use crate::js;
use crate::memory::lines::Line;
use crate::meta::PAGE_BLOCKS_UNAVAILABLE;
use crate::snippet::{Snippet, first_chars};

/// Shown after the start of a first block that alone exceeds the limit.
pub const TRUNCATED_BLOCK_MARKER: &str = "\n[This block is longer than the limit and was truncated here.]";

/// The same, for a first block after property lines: it is over what they left of the limit, which it may be
/// well under on its own (#805).
pub const PARTIAL_BLOCK_MARKER: &str = "\n[This block was truncated here.]";

/// Says under the title of a result that it is not all there or carries a warning (BR-0013). It doesn't say "cut":
/// some warnings report something else, such as a read LogSeq did not answer.
pub const STATUS_LINE: &str = "(this result is partial or qualified: see the end for details)";

/// Stands in place of the blocks of a page LogSeq answered it has none of, and of no other (BR-0005, BR-0011).
pub const NO_BLOCKS_LINE: &str = "(this page has no blocks)";

/// Whether a result carries a warning with `code`.
pub(crate) fn has_warning(result: &Value, code: &str) -> bool {
    let warnings = result.get("warnings").and_then(Value::as_array);
    warnings.is_some_and(|warnings| warnings.iter().any(|warning| warning.get("code").and_then(Value::as_str) == Some(code)))
}

/// What a renderer made: a result's text without its footer, to be sent through [`with_footer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    text: String,
    /// The bytes of the title and the notes under it, after which [`STATUS_LINE`] goes
    head: usize,
    /// True when `max_chars` cut the text
    cut: bool,
    /// True when the blanks at the end of the text are data, which [`with_footer`] must not trim (ADR-0049 point 4)
    keeps_end: bool,
}

impl Body {
    /// `text`, which starts with the `head` lines: the title and the notes under it.
    pub fn new(head: &[String], text: String) -> Self {
        Body { head: js::trim_end(&head.join("\n")).len(), text, cut: false, keeps_end: false }
    }
}

/// A string that isn't blank, as it is.
fn non_empty(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|text| !js::trim(text).is_empty())
}

/// The original-case title of a page entity in any of the shapes the tools return,
/// else its name, else `fallback`, else `""`.
pub fn page_title(page: &Value, fallback: Option<&str>) -> String {
    non_empty(page.get("originalName"))
        .or_else(|| non_empty(page.get("original-name")))
        .or_else(|| non_empty(page.get("name")))
        .or(fallback)
        .unwrap_or("")
        .to_owned()
}

/// Either spelling of the flag, set to `true`.
fn is_pre_block(block: &Map<String, Value>) -> bool {
    block.get("pre-block?") == Some(&Value::Bool(true)) || block.get("preBlock?") == Some(&Value::Bool(true))
}

/// What [`render_outline`] takes.
#[derive(Debug, Clone, Copy, Default)]
pub struct OutlineOptions {
    /// Titles and ids only: each block is its first-line snippet followed by its `((uuid))`
    pub compact: bool,
    /// Stop after this many characters (code points) and report `cut`. Unlimited when `None`.
    pub max_chars: Option<usize>,
    /// Leave out pre-blocks, whose text is the page properties already rendered above
    pub skip_pre_blocks: bool,
    /// Append `((uuid))` to each block. Compact output always has it. Used for search hits, which
    /// would otherwise be a dead end.
    pub show_uuid: bool,
    /// Append `(in [[Page]])` to each block whose page name is known (`context.page`, or a `page`
    /// entity with a name)
    pub show_page: bool,
    /// Property lines have used part of `max_chars`, so a first block cut short is marked with
    /// [`PARTIAL_BLOCK_MARKER`]
    pub after_properties: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outline {
    pub lines: Vec<String>,
    /// True when `max_chars` stopped the outline before the last block
    pub cut: bool,
}

/// The length of a text in characters (code points), which is what the caps count.
fn length(text: &str) -> usize {
    text.chars().count()
}

/// The page a block sits on, as a link, when its name is known: a search hit's
/// `context.page`, or a `page` entity with a name.
fn block_page_link(block: &Map<String, Value>) -> Option<String> {
    let from_context = block.get("context").and_then(|context| context.get("page"));
    [from_context, block.get("page")]
        .into_iter()
        .flatten()
        .find(|page| page.is_object() && !page_title(page, None).is_empty())
        .map(page_link)
}

/// A link to a page, `[[Title]]`, the way a page is linked in LogSeq.
pub fn page_link(page: &Value) -> String {
    format!("[[{}]]", page_title(page, None))
}

/// The lines of a block's text. A line ends at `\n`, and the `\r` before it, when LogSeq stored `\r\n`, is part of the
/// ending and not of the line (#667).
fn lines_of(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line))
}

/// One block as a bullet: `content`, with its continuation lines and `resolvedContent` indented under it.
/// Compact, it is the first-line snippet and the block's `((uuid))` on one line.
fn bullet_text(block: &Map<String, Value>, depth: usize, options: &OutlineOptions) -> String {
    let indent = "\t".repeat(depth);
    let uuid = non_empty(block.get("uuid"));
    let page = if options.show_page { block_page_link(block) } else { None };
    if options.compact {
        let snippet = Snippet::of(block.get("content").and_then(Value::as_str)).as_str().to_owned();
        let parts = [Some(snippet), uuid.map(|uuid| format!("(({uuid}))")), page.map(|page| format!("(in {page})"))];
        let text: Vec<String> = parts.into_iter().flatten().filter(|part| !part.is_empty()).collect();
        return js::trim_end(&format!("{indent}- {}", text.join(" "))).to_owned();
    }
    let handle: Vec<String> = [uuid.filter(|_| options.show_uuid).map(|uuid| format!("(({uuid}))")), page.map(|page| format!("(in {page})"))]
        .into_iter()
        .flatten()
        .collect();
    let handle = handle.join(" ");
    let content = block.get("content").and_then(Value::as_str).unwrap_or("");
    let mut lines = Vec::new();
    for (i, line) in lines_of(content).enumerate() {
        lines.push(match (i, handle.is_empty()) {
            // The handle goes on the first line, so it stays with the bullet however long the block is
            (0, true) => format!("{indent}- {line}"),
            (0, false) => format!("{indent}- {line} {handle}"),
            _ => format!("{indent}  {line}"),
        });
    }
    // `content` is never changed; the resolved text is shown beside it, not in place of it
    if let Some(resolved) = block.get("resolvedContent").and_then(Value::as_str).filter(|resolved| *resolved != content) {
        for (i, line) in lines_of(resolved).enumerate() {
            lines.push(if i == 0 { format!("{indent}  [resolved] {line}") } else { format!("{indent}    {line}") });
        }
    }
    lines.join("\n")
}

struct Walk {
    out: Vec<String>,
    left: usize,
    cut: bool,
    options: OutlineOptions,
    /// The `[under: ...]` line of the last block that had one, so a run of blocks under the same ones says it once
    last_under: Option<String>,
}

/// The blocks a block of a page that starts inside a subtree sits under (`ancestors`, `crate::block_budget::slice_blocks`),
/// as `A > B` with their first lines, outermost first, a blank one left out. None for a block that sits at the top
/// or under blocks that are all blank.
fn under_of(block: &Map<String, Value>) -> Option<String> {
    // An ancestor whose content is blank has an empty snippet and names nothing, so it is left out (#667)
    let names: Vec<&str> =
        block.get("ancestors")?.as_array()?.iter().filter_map(|ancestor| ancestor.get("snippet")?.as_str()).filter(|snippet| !snippet.is_empty()).collect();
    (!names.is_empty()).then(|| names.join(" > "))
}

impl Walk {
    fn walk(&mut self, siblings: &[Value], depth: usize) {
        for block in siblings {
            if self.cut {
                return;
            }
            // Not a block object (an unfetched `["uuid", "<id>"]` tuple, say): skipped
            let Some(block) = block.as_object() else { continue };
            if self.options.skip_pre_blocks && is_pre_block(block) {
                continue;
            }
            let mut text = bullet_text(block, depth, &self.options);
            // A block that starts a page inside a subtree says where it sits, before its bullet, once for a run of them
            match under_of(block) {
                Some(under) if self.last_under.as_ref() != Some(&under) => {
                    text = format!("{}[under: {under}]\n{text}", "\t".repeat(depth));
                    self.last_under = Some(under);
                }
                Some(_) => {}
                None if depth == 0 => self.last_under = None,
                None => {}
            }
            let size = length(&text) + 1;
            if size > self.left {
                self.cut = true;
                // A first block over the cap would otherwise render as an empty page.
                // Keep its start, with a marker, so the reader sees real content.
                if self.out.is_empty() {
                    let marker = if self.options.after_properties { PARTIAL_BLOCK_MARKER } else { TRUNCATED_BLOCK_MARKER };
                    let keep = self.left.saturating_sub(length(marker) + 1);
                    self.out.push(format!("{}{marker}", first_chars(&text, keep)));
                }
                return;
            }
            self.out.push(text);
            self.left -= size;
            if let Some(children) = block.get("children").and_then(Value::as_array) {
                self.walk(children, depth + 1);
            }
        }
    }
}

/// A block tree as an outline. Stops at `max_chars` when given, and says so
/// through `cut`; the caller owns the notice. Children that are not block objects (unfetched
/// `["uuid", "<id>"]` tuples) are skipped.
pub fn render_outline(blocks: &[Value], options: OutlineOptions) -> Outline {
    let mut walk = Walk { out: Vec::new(), left: options.max_chars.unwrap_or(usize::MAX), cut: false, options, last_under: None };
    walk.walk(blocks, 0);
    Outline { lines: walk.out, cut: walk.cut }
}

/// A property key in kebab-case: `fooBar` back to `foo-bar`. The Editor API camelCases property keys, LogSeq files
/// write them kebab-case. `/([a-z0-9])([A-Z])/g`: matches don't overlap, so in `aBC` only `aB` matches.
fn kebab_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let mut out = String::with_capacity(key.len() + 2);
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len() && (chars[i].is_ascii_lowercase() || chars[i].is_ascii_digit()) && chars[i + 1].is_ascii_uppercase() {
            out.push(chars[i]);
            out.push('-');
            out.push(chars[i + 1]);
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out.to_lowercase()
}

fn as_link(value: &str) -> String {
    if value.contains("[[") { value.to_owned() } else { format!("[[{value}]]") }
}

/// A property's value as text, or `None` when it has nothing to show.
fn property_value(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Array(items) => {
            // A multi-value property (a set in Datalog, an array from the Editor API) holds page refs
            let parts: Vec<String> = items
                .iter()
                .filter_map(|item| match item {
                    Value::String(text) if !js::trim(text).is_empty() => Some(as_link(text)),
                    other => property_value(other),
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        Value::Object(_) => Some(value.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::String(text) => (!js::trim(text).is_empty()).then(|| text.clone()),
    }
}

/// Properties as LogSeq writes them, `key:: value`, rebuilt from a `properties`
/// map. Keys are shown kebab-case, multi-value properties as `[[a]], [[b]]`. Empty values are left
/// out. This is the fallback for a page whose pre-block was not fetched: the pre-block's own text
/// ([`pre_block_lines`]) is the faithful form, and is preferred.
pub fn render_properties(properties: Option<&Value>) -> Vec<String> {
    let Some(Value::Object(map)) = properties else { return Vec::new() };
    map.iter()
        .filter_map(|(key, value)| property_value(value).map(|text| format!("{}:: {text}", kebab_key(key))))
        .collect()
}

/// The text of a page's pre-block (its property block) as lines, exactly as
/// LogSeq stores it, or `None` when the tree has none or it is empty. No key or value mapping
/// happens, so nothing is lost.
pub fn pre_block_lines(blocks: &[Value]) -> Option<Vec<String>> {
    let pre = blocks.iter().find(|block| block.as_object().is_some_and(is_pre_block) && non_empty(block.get("content")).is_some())?;
    let content = pre.get("content").and_then(Value::as_str).expect("checked above");
    Some(js::trim_end(content).split('\n').map(str::to_owned).collect())
}

/// The page-properties section, and whether it came from the pre-block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyLines {
    pub lines: Vec<String>,
    /// So the caller knows whether the outline must skip the pre-block
    pub from_pre_block: bool,
}

/// The pre-block's own text when the tree has one, else [`render_properties`] on
/// the `properties` map.
pub fn property_lines(properties: Option<&Value>, blocks: Option<&[Value]>) -> PropertyLines {
    match blocks.and_then(pre_block_lines) {
        Some(lines) => PropertyLines { lines, from_pre_block: true },
        None => PropertyLines { lines: render_properties(properties), from_pre_block: false },
    }
}

/// What [`render_page`] takes.
#[derive(Debug, Clone, Copy, Default)]
pub struct PageRenderOptions<'a> {
    /// Whether the blocks were asked for. A page fetched without them gets a title and properties
    /// only; a fetched page LogSeq answered has no blocks says so instead of looking empty ([`NO_BLOCKS_LINE`]).
    pub blocks_fetched: bool,
    /// Cut the page here and append `cut_notice`: the property lines count first, then the outline.
    /// Unlimited when `None`.
    pub max_chars: Option<usize>,
    /// Text appended on its own paragraph when the page was cut
    pub cut_notice: Option<&'a str>,
    /// Title when the page entity has no name
    pub fallback_title: Option<&'a str>,
}

/// Whether LogSeq answered that a page of `get_page` has no blocks. Such a page has no `children` key, and neither has
/// one whose block tree LogSeq did not answer, which carries a warning. An empty `children` list is neither: it is a
/// later page of a cursor read with nothing left of a tree that had blocks (`crate::tree_paging`).
fn answered_no_blocks(page: &Value) -> bool {
    !matches!(page.get("children"), Some(Value::Array(_))) && !has_warning(page, PAGE_BLOCKS_UNAVAILABLE)
}

/// The property lines that fit a budget, and what they leave of it.
struct FittedProperties {
    lines: Vec<String>,
    /// Characters left for the outline
    left: usize,
    /// True when a line was left out or cut short
    cut: bool,
}

/// The property lines within `max_chars`, each costing its length and a newline as a bullet does (#805). As with a
/// first block over the cap, a first line over it keeps its start and a marker.
fn fit_properties(lines: Vec<String>, max_chars: usize) -> FittedProperties {
    let mut fitted = FittedProperties { lines: Vec::new(), left: max_chars, cut: false };
    for line in lines {
        let size = length(&line) + 1;
        if size > fitted.left {
            fitted.cut = true;
            if fitted.lines.is_empty() {
                let keep = fitted.left.saturating_sub(length(TRUNCATED_BLOCK_MARKER) + 1);
                fitted.lines.push(format!("{}{TRUNCATED_BLOCK_MARKER}", first_chars(&line, keep)));
            }
            break;
        }
        fitted.left -= size;
        fitted.lines.push(line);
    }
    fitted
}

/// The `(resolved from "x", matched by alias)` note for a page reached through
/// an alias, date or namespace leaf.
pub fn resolved_from_line(resolved_from: Option<&Value>) -> Option<String> {
    let map = resolved_from?.as_object()?;
    // The server sets both fields, so a map without them has no note to write.
    let name = map.get("name")?.to_string();
    let matched_by = match map.get("matchedBy")? {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    Some(format!("(resolved from {name}, matched by {matched_by})"))
}

/// One page as Markdown: title, resolved-from note, page properties, then the block
/// outline (children of the page entity). No footer; add one with [`with_footer`].
///
/// With `max_chars`, a page that will carry [`STATUS_LINE`] is laid out again with that much less room, so the line
/// counts against the cap like the data does.
pub fn render_page(page: &Value, options: PageRenderOptions<'_>) -> Body {
    let body = lay_out_page(page, options);
    match options.max_chars {
        Some(max_chars) if body.cut || FooterMeta::of_result(page, &[]).qualifies() => {
            // the line and the blank line after it
            let left = max_chars.saturating_sub(length(STATUS_LINE) + 2);
            lay_out_page(page, PageRenderOptions { max_chars: Some(left), ..options })
        }
        _ => body,
    }
}

/// [`render_page`] within exactly `max_chars`, the status line not yet allowed for.
fn lay_out_page(page: &Value, options: PageRenderOptions<'_>) -> Body {
    let mut lines = vec![format!("# {}", page_title(page, options.fallback_title)), String::new()];
    if let Some(note) = resolved_from_line(page.get("resolvedFrom")) {
        lines.push(note);
        lines.push(String::new());
    }
    let head_lines = lines.clone();

    let blocks: &[Value] = page.get("children").and_then(Value::as_array).map_or(&[], Vec::as_slice);
    let props = property_lines(page.get("properties"), options.blocks_fetched.then_some(blocks));
    let max_chars = options.max_chars.unwrap_or(usize::MAX);
    // The properties come first in the budget, then the outline
    let properties = fit_properties(props.lines, max_chars);
    if !properties.lines.is_empty() {
        lines.extend(properties.lines.iter().cloned());
        lines.push(String::new());
    }

    // Properties that were cut leave nothing for the blocks: the page is cut from the tail
    let mut outline = Outline { lines: Vec::new(), cut: false };
    if options.blocks_fetched && !properties.cut {
        // The pre-block is the page properties, which are rendered above from its own text
        let after_properties = properties.left < max_chars;
        outline = render_outline(
            blocks,
            OutlineOptions { max_chars: Some(properties.left), skip_pre_blocks: props.from_pre_block, after_properties, ..Default::default() },
        );
        // A bare marker after properties means no character of the first block fit: the notice alone says so
        if after_properties && outline.lines == [PARTIAL_BLOCK_MARKER] {
            outline.lines.clear();
        }
    }
    let cut = properties.cut || outline.cut;

    let head = lines.join("\n");
    let body_of = |text: String| Body { cut, ..Body::new(&head_lines, text) };
    let notice = match options.cut_notice {
        Some(notice) if cut => format!("\n\n{notice}"),
        _ => String::new(),
    };
    let body = match outline.lines.is_empty() {
        false => outline.lines.join("\n"),
        true if options.blocks_fetched && !cut && answered_no_blocks(page) => NO_BLOCKS_LINE.to_owned(),
        // No bullet to show, which by itself does not mean the page has no blocks: the title and properties stand alone
        true => return body_of(format!("{}{notice}\n", js::trim_end(&head))),
    };
    body_of(format!("{head}\n{body}{notice}\n"))
}

/// One block with its children (as many as were fetched), under a `Block ((uuid))`
/// heading. A block's own text is what it holds; its page is not rendered, because the Editor API
/// returns only a page id for it.
pub fn render_block(block: &Value) -> Body {
    let heading = match non_empty(block.get("uuid")) {
        Some(uuid) => format!("# Block (({uuid}))"),
        None => "# Block".to_owned(),
    };
    // A page of a block after the first (`continued: true`, #552) holds only blocks below it: they are the outline, with
    // no bullet for the block, whose body the first page sent
    if block.get("continued") == Some(&Value::Bool(true)) {
        let children: &[Value] = block.get("children").and_then(Value::as_array).map_or(&[], Vec::as_slice);
        let outline = render_outline(children, OutlineOptions::default());
        let heading = format!("{heading} (continued)");
        let text = format!("{heading}\n\n{}\n", outline.lines.join("\n"));
        return Body::new(&[heading], text);
    }
    let outline = render_outline(std::slice::from_ref(block), OutlineOptions::default());
    let text = format!("{heading}\n\n{}\n", outline.lines.join("\n"));
    Body::new(&[heading], text)
}

/// One memory in the list of a [`MemoryView`].
#[derive(Debug, Clone, Copy)]
pub struct MemoryEntry<'a> {
    /// `None` for a page no memory path can spell, which is listed as `[[page name]]`
    pub path: Option<&'a str>,
    pub page: &'a str,
    pub kind: Option<&'a str>,
    pub description: Option<&'a str>,
}

/// What [`render_memory`] takes: one page of a `logseq_memory_view` result (ADR-0049).
#[derive(Debug, Clone, Copy)]
pub struct MemoryView<'a> {
    /// The memory path asked for, the title
    pub path: &'a str,
    /// What `/memories` stands for in an entry's path. Shown when `total_memories` is not 0
    pub namespace: &'a str,
    /// The page of the memory the path names, or `None` when the path only lists
    pub page: Option<&'a str>,
    /// The lines of the whole page, whatever `lines` holds
    pub total_lines: usize,
    /// The memories listed, whatever `entries` holds
    pub total_memories: usize,
    /// Some memory counted is not under the path (a global one in a project folder's view, ADR-0050 point 5), so a
    /// memory's counts line does not say `under it`
    pub beyond_path: bool,
    /// The number of the first of `lines`
    pub first_number: usize,
    pub lines: &'a [Line],
    pub entries: &'a [MemoryEntry<'a>],
}

/// Graph text on one line of output: `\n` and every other character a reader may take for a line break is written as
/// `<U+XXXX>`, so no text from the graph starts a line of its own (ADR-0049 point 3).
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                out.push_str(&format!("<U+{:04X}>", u32::from(c)));
            }
            _ => out.push(c),
        }
    }
    out
}

/// `1 line`, `2 lines`.
fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// `- <path or [[page]]> (type): description`, the type and the description each left out when there is none.
fn memory_entry(entry: &MemoryEntry<'_>) -> String {
    let name = match entry.path {
        Some(path) => one_line(path),
        None => format!("[[{}]]", one_line(entry.page)),
    };
    let kind = entry.kind.map(|kind| format!(" ({})", one_line(kind))).unwrap_or_default();
    let description = entry.description.map(|description| format!(": {}", one_line(description))).unwrap_or_default();
    format!("- {name}{kind}{description}")
}

/// A memory result as Markdown: the title, the `namespace:` and `page:` lines, the totals, the numbered lines and the
/// list. A numbered line is `N<TAB>line`, kept as stored to its last blank; a `\r` at its end is part of the line
/// ending and is not shown. No footer; add one with [`with_footer`].
pub fn render_memory(view: &MemoryView<'_>) -> Body {
    let mut head = vec![format!("# {}", one_line(view.path))];
    if view.total_memories > 0 {
        head.push(format!("namespace: {}", one_line(view.namespace)));
    }
    head.extend(view.page.map(|page| format!("page: {}", one_line(page))));
    let head = head.join("\n");

    let memories = counted(view.total_memories, "memory", "memories");
    let totals = match view.page {
        Some(_) => {
            let under = if view.beyond_path { "" } else { " under it" };
            format!("{}, {memories}{under}", counted(view.total_lines, "line", "lines"))
        }
        None => memories,
    };
    let mut sections = vec![totals];
    let lines: Vec<String> = view
        .lines
        .iter()
        .enumerate()
        .map(|(at, line)| {
            let text = line.text.strip_suffix('\r').unwrap_or(&line.text);
            format!("{}\t{}", view.first_number + at, one_line(text))
        })
        .collect();
    let entries: Vec<String> = view.entries.iter().map(memory_entry).collect();
    sections.extend([lines, entries].into_iter().filter(|section| !section.is_empty()).map(|section| section.join("\n")));

    let text = format!("{head}\n\n{}\n", sections.join("\n\n"));
    Body { head: head.len(), text, cut: false, keeps_end: true }
}

/// A warning as the tools report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FooterWarning {
    pub code: Option<String>,
    pub message: String,
    pub how_to_fetch_all: Option<String>,
}

/// The parts of `ResultMeta` the footer shows, plus tips.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FooterMeta {
    pub warnings: Vec<FooterWarning>,
    pub has_more: bool,
    /// The cursor that reads the next page (ADR-0038), shown right after `hasMore`
    pub next_cursor: Option<String>,
    pub tips: Vec<String>,
}

impl FooterMeta {
    /// Whether the reader must know before the data that the result is partial or qualified (BR-0013). Tips are
    /// advisory and never do (BR-0009).
    fn qualifies(&self) -> bool {
        !self.warnings.is_empty() || self.has_more
    }

    /// The meta a tool's result carries in its own fields (`warnings`, `hasMore`): a tool passes the
    /// result itself, with the tips it made.
    pub fn of_result(result: &Value, tips: &[String]) -> Self {
        let text = |value: Option<&Value>| value.and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
        let warnings = result
            .get("warnings")
            .and_then(Value::as_array)
            .map(|warnings| {
                warnings
                    .iter()
                    .map(|warning| FooterWarning {
                        code: text(warning.get("code")),
                        // the server gives every warning a message
                        message: warning.get("message").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        how_to_fetch_all: text(warning.get("howToFetchAll")),
                    })
                    .collect()
            })
            .unwrap_or_default();
        FooterMeta {
            warnings,
            has_more: result.get("hasMore") == Some(&Value::Bool(true)),
            next_cursor: text(result.get("nextCursor")),
            tips: tips.to_vec(),
        }
    }
}

/// Warnings, `hasMore` and tips as a short footer after a `---` rule, or `""` when
/// there is nothing to say. The same information the JSON `meta` carries:
///
/// ```text
/// ---
/// Warnings:
/// - blocks_truncated: Showing 50 of 80 blocks. Set max_blocks to 80 (or higher) to get all 80.
/// hasMore: true
/// nextCursor: eyJ2IjoxLCJ0b29sIjoi...
/// Tips:
/// - logseq_explore_context {"page":"Alice"}
/// ```
pub fn render_footer(meta: &FooterMeta) -> String {
    let mut lines: Vec<String> = Vec::new();
    if !meta.warnings.is_empty() {
        lines.push("Warnings:".to_owned());
        for warning in &meta.warnings {
            let label = warning.code.as_ref().map(|code| format!("{code}: ")).unwrap_or_default();
            let how = warning.how_to_fetch_all.as_ref().map(|how| format!(" {how}")).unwrap_or_default();
            lines.push(format!("- {label}{}{how}", warning.message));
        }
    }
    if meta.has_more {
        lines.push("hasMore: true".to_owned());
    }
    if let Some(cursor) = &meta.next_cursor {
        lines.push(format!("nextCursor: {cursor}"));
    }
    if !meta.tips.is_empty() {
        lines.push("Tips:".to_owned());
        lines.extend(meta.tips.iter().map(|tip| format!("- {tip}")));
    }
    if lines.is_empty() { String::new() } else { format!("---\n{}", lines.join("\n")) }
}

/// The body followed by the footer for `meta`, one paragraph apart, with [`STATUS_LINE`] under the title when the
/// body was cut or `meta` qualifies it. Just the body when neither applies and the footer is empty.
pub fn with_footer(body: Body, meta: &FooterMeta) -> String {
    let Body { mut text, head, cut, keeps_end } = body;
    if cut || meta.qualifies() {
        text.insert_str(head, &format!("\n\n{STATUS_LINE}"));
    }
    let footer = render_footer(meta);
    if footer.is_empty() {
        return text;
    }
    // A body whose end is data gives up its final newline only: an empty last line keeps the tab after its number
    let data = if keeps_end { text.strip_suffix('\n').unwrap_or(&text) } else { js::trim_end(&text) };
    format!("{data}\n\n{footer}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const UUID_A: &str = "11111111-1111-4111-8111-111111111111";

    fn outline(blocks: Value) -> Vec<String> {
        render_outline(blocks.as_array().unwrap(), OutlineOptions::default()).lines
    }

    /// The text of a body with no footer to add.
    fn text(body: Body) -> String {
        with_footer(body, &FooterMeta::default())
    }

    fn page(page: Value, blocks_fetched: bool) -> String {
        text(render_page(&page, PageRenderOptions { blocks_fetched, ..Default::default() }))
    }

    fn memory_line(text: &str) -> Line {
        Line { block: 1, offset: 0, text: text.to_owned() }
    }

    fn memory_view<'a>(lines: &'a [Line], entries: &'a [MemoryEntry<'a>]) -> MemoryView<'a> {
        MemoryView {
            path: "/memories/atlas",
            namespace: "agent/memories",
            page: Some("agent/memories/atlas"),
            total_lines: lines.len(),
            total_memories: entries.len(),
            beyond_path: false,
            first_number: 1,
            lines,
            entries,
        }
    }

    #[test]
    fn a_memory_is_a_head_a_line_of_totals_numbered_lines_and_a_list() {
        let lines = [memory_line("agent-memory:: true"), memory_line("- Alice owns the rollout")];
        let entries = [
            MemoryEntry { path: Some("/memories/atlas/risks"), page: "x", kind: Some("project"), description: Some("Open risks") },
            MemoryEntry { path: None, page: "agent/memories/atlas/Old Notes", kind: None, description: None },
            MemoryEntry { path: Some("/memories/atlas/a"), page: "x", kind: Some("user"), description: None },
            MemoryEntry { path: Some("/memories/atlas/b"), page: "x", kind: None, description: Some("d") },
        ];
        assert_eq!(
            text(render_memory(&memory_view(&lines, &entries))),
            "# /memories/atlas\nnamespace: agent/memories\npage: agent/memories/atlas\n\n2 lines, 4 memories under it\n\n1\tagent-memory:: true\n2\t- Alice owns the rollout\n\n- /memories/atlas/risks (project): Open risks\n- [[agent/memories/atlas/Old Notes]]\n- /memories/atlas/a (user)\n- /memories/atlas/b: d\n"
        );
    }

    #[test]
    fn a_count_of_one_is_singular_and_a_list_with_no_page_counts_memories_alone() {
        let lines = [memory_line("x")];
        let entries = [MemoryEntry { path: Some("/memories/a"), page: "a", kind: None, description: None }];
        assert!(text(render_memory(&memory_view(&lines, &entries))).contains("\n1 line, 1 memory under it\n"));
        assert!(text(render_memory(&memory_view(&lines, &[]))).contains("page: agent/memories/atlas\n\n1 line, 0 memories under it\n"));
        let beyond = MemoryView { beyond_path: true, ..memory_view(&lines, &entries) };
        assert!(text(render_memory(&beyond)).contains("\n1 line, 1 memory\n"), "a global memory is not under the path");
        let list = MemoryView { path: "/memories", page: None, ..memory_view(&[], &entries) };
        assert_eq!(text(render_memory(&list)), "# /memories\nnamespace: agent/memories\n\n1 memory\n\n- /memories/a\n");
        let empty = MemoryView { path: "/memories", page: None, ..memory_view(&[], &[]) };
        assert_eq!(text(render_memory(&empty)), "# /memories\n\n0 memories\n");
    }

    #[test]
    fn graph_text_stays_on_its_line_and_imitates_no_part_of_the_result() {
        let breaks = ['\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}'];
        for c in breaks {
            let shown = format!("<U+{:04X}>", u32::from(c));
            let forged = format!("a{c}---{c}b");
            let lines = [memory_line(&forged)];
            let entries = [MemoryEntry { path: None, page: &forged, kind: Some(&forged), description: Some(&forged) }];
            let view = MemoryView { page: Some(&forged), ..memory_view(&lines, &entries) };
            let out = text(render_memory(&view));
            let one = format!("a{shown}---{shown}b");
            assert_eq!(
                out,
                format!("# /memories/atlas\nnamespace: agent/memories\npage: {one}\n\n1 line, 1 memory under it\n\n1\t{one}\n\n- [[{one}]] ({one}): {one}\n"),
                "{shown}"
            );
        }
        // a `\n` in a description, a type or a page name is written out too: they are not split
        let entries = [MemoryEntry { path: None, page: "p\n---", kind: Some("t\n- x"), description: Some("Warnings:\n---") }];
        let out = text(render_memory(&MemoryView { page: Some("p\n1\tforged"), ..memory_view(&[], &entries) }));
        assert!(out.contains("\npage: p<U+000A>1\tforged\n"), "{out}");
        assert!(out.ends_with("- [[p<U+000A>---]] (t<U+000A>- x): Warnings:<U+000A>---\n"), "{out}");
    }

    #[test]
    fn a_numbered_line_keeps_its_blanks_and_loses_only_the_carriage_return_of_its_ending() {
        let lines = [memory_line("a \t\r"), memory_line("b\r\r"), memory_line("")];
        let out = text(render_memory(&memory_view(&lines, &[])));
        assert!(out.ends_with("\n\n1\ta \t\n2\tb<U+000D>\n3\t\n"), "{out:?}");
        // the empty last line keeps its tab above a footer
        let meta = FooterMeta { has_more: true, next_cursor: Some("abc".to_owned()), ..Default::default() };
        let out = with_footer(render_memory(&memory_view(&lines, &[])), &meta);
        assert!(out.ends_with("\n3\t\n\n---\nhasMore: true\nnextCursor: abc\n"), "{out:?}");
        assert!(out.starts_with(&format!("# /memories/atlas\npage: agent/memories/atlas\n\n{STATUS_LINE}\n\n3 lines, 0 memories under it\n")), "{out:?}");
    }

    #[test]
    fn nested_blocks_are_indented_with_one_tab_per_level() {
        let blocks = json!([
            {"content": "top", "children": [{"content": "child", "children": [{"content": "grandchild"}]}]},
            {"content": "sibling"},
        ]);
        assert_eq!(outline(blocks).join("\n"), "- top\n\t- child\n\t\t- grandchild\n- sibling");
    }

    #[test]
    fn continuation_lines_are_indented_under_their_bullet() {
        let lines = outline(json!([{"content": "one\ntwo", "children": [{"content": "a\nb"}]}]));
        assert_eq!(lines.join("\n"), "- one\n  two\n\t- a\n\t  b");
    }

    #[test]
    fn refs_stay_as_written_and_resolved_text_goes_beside_the_content() {
        assert_eq!(outline(json!([{"content": format!("see (({UUID_A})) for more")}])), [format!("- see (({UUID_A})) for more")]);
        let block = json!({"content": format!("see (({UUID_A}))"), "resolvedContent": "see the cited text\nover two lines"});
        assert_eq!(outline(json!([block])).join("\n"), format!("- see (({UUID_A}))\n  [resolved] see the cited text\n    over two lines"));
        assert_eq!(outline(json!([{"content": "plain", "resolvedContent": "plain"}])), ["- plain"]);
    }

    #[test]
    fn unfetched_children_and_other_non_blocks_are_skipped_and_an_empty_block_is_a_bare_bullet() {
        assert_eq!(outline(json!([{"content": "parent", "children": [["uuid", "123"], 5, null]}, "text", ["x"]])), ["- parent"]);
        assert_eq!(outline(json!([{"content": ""}, {}, {"content": 5}])), ["- ", "- ", "- "]);
    }

    #[test]
    fn pre_blocks_are_skipped_only_when_asked_to_in_either_spelling() {
        let blocks = json!([{"content": "alias:: x", "pre-block?": true}, {"content": "y", "preBlock?": true}, {"content": "real"}, {"content": "z", "pre-block?": "true"}]);
        assert_eq!(outline(blocks.clone()), ["- alias:: x", "- y", "- real", "- z"]);
        let skipped = render_outline(blocks.as_array().unwrap(), OutlineOptions { skip_pre_blocks: true, ..Default::default() });
        assert_eq!(skipped.lines, ["- real", "- z"]);
    }

    #[test]
    fn the_outline_stops_at_the_cap_and_says_so() {
        let blocks: Vec<Value> = (0..10).map(|i| json!({"content": format!("block {i} {}", "x".repeat(20))})).collect();
        let cut = render_outline(&blocks, OutlineOptions { max_chars: Some(100), ..Default::default() });
        assert!(cut.cut);
        assert!(!cut.lines.is_empty() && cut.lines.len() < 10);
        // each line costs its length and a newline: `- block 0 xxxxxxxxxxxxxxxxxxxx` is 30 + 1
        assert_eq!(cut.lines.len(), 3);
        let whole = render_outline(&blocks[..1], OutlineOptions { max_chars: Some(31), ..Default::default() });
        assert!(!whole.cut, "a block that fits exactly is not cut");
        assert!(render_outline(&blocks[..1], OutlineOptions { max_chars: Some(30), ..Default::default() }).cut);
    }

    #[test]
    fn a_first_block_over_the_cap_keeps_its_start_and_a_marker() {
        let blocks = [json!({"content": format!("START {}", "y".repeat(500))})];
        let cut = render_outline(&blocks, OutlineOptions { max_chars: Some(100), ..Default::default() });
        assert!(cut.cut);
        assert_eq!(cut.lines.len(), 1);
        assert!(cut.lines[0].contains("- START yyy"));
        assert!(cut.lines[0].ends_with(TRUNCATED_BLOCK_MARKER));
        assert_eq!(length(&cut.lines[0]), 100 - 1);
    }

    #[test]
    fn the_cut_counts_characters_and_never_splits_one() {
        let rockets = [json!({"content": "\u{1F680}\u{1F680}\u{1F680}"})];
        let long_rockets = [json!({"content": "\u{1F680}".repeat(100)})];
        // a bullet of 3 rockets is 2 + 3 = 5 characters and a newline: 6; with 5 left it is over the cap
        let cut = render_outline(&rockets, OutlineOptions { max_chars: Some(5), ..Default::default() });
        assert!(cut.cut);
        assert_eq!(cut.lines, [TRUNCATED_BLOCK_MARKER]);
        assert!(!render_outline(&rockets, OutlineOptions { max_chars: Some(6), ..Default::default() }).cut);
        // `- ` and a rocket fill 3 of the characters left for text after the marker: a rocket is one character
        let marker = length(TRUNCATED_BLOCK_MARKER);
        let cut = render_outline(&long_rockets, OutlineOptions { max_chars: Some(marker + 1 + 3), ..Default::default() });
        assert_eq!(cut.lines, [format!("- \u{1F680}{TRUNCATED_BLOCK_MARKER}")]);
        // a ZWJ emoji is several code points, and the cut can fall between them, never inside one
        let family = [json!({"content": format!("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}{}", "y".repeat(100))})];
        let cut = render_outline(&family, OutlineOptions { max_chars: Some(marker + 1 + 4), ..Default::default() });
        assert_eq!(cut.lines, [format!("- \u{1F468}\u{200D}{TRUNCATED_BLOCK_MARKER}")]);
        // a combining mark stays with its letter when the cut falls after both
        let accent = [json!({"content": format!("e\u{301}e\u{301}{}", "y".repeat(100))})];
        let cut = render_outline(&accent, OutlineOptions { max_chars: Some(marker + 1 + 4), ..Default::default() });
        assert_eq!(cut.lines, [format!("- e\u{301}{TRUNCATED_BLOCK_MARKER}")]);
        assert!(cut.lines.iter().all(|line| !line.contains('\u{FFFD}')));
        assert_eq!(first_chars("abc", 0), "");
    }

    #[test]
    fn properties_are_key_value_lines_with_lists_joined_and_empty_values_left_out() {
        let props = json!({"type": "project", "tags": ["a", "b"], "empty": "", "none": null, "count": 3, "flag": false});
        assert_eq!(render_properties(Some(&props)), ["type:: project", "tags:: [[a]], [[b]]", "count:: 3", "flag:: false"]);
    }

    #[test]
    fn property_keys_are_kebab_case_as_logseq_stores_them() {
        let props = json!({"projectStatus": "active", "due-date": "2025-01-01", "logseq.orderListType": "number"});
        assert_eq!(
            render_properties(Some(&props)),
            ["project-status:: active", "due-date:: 2025-01-01", "logseq.order-list-type:: number"]
        );
        // matches don't overlap: only `aB` of `aBC` is a match
        assert_eq!(kebab_key("aBC"), "a-bc");
        assert_eq!(kebab_key("a1B"), "a1-b");
        assert_eq!(kebab_key("ABc"), "abc");
        assert_eq!(kebab_key("fooBarBaz"), "foo-bar-baz");
    }

    #[test]
    fn page_refs_keep_their_brackets_and_other_values_are_written_by_serde() {
        let props = json!({
            "see-also": ["[[Project Atlas]]", "Carol", " ", 4, null, ["x"]],
            "owner": "[[Alice]]",
            "ratings": [1, 2.5],
            "nested": {"b": 1, "2": [true]},
            "big": 1e21,
            "blank": "  ",
            "none": [null, ""],
        });
        // a number is written as serde_json 1.0.151 writes it (`1e+21` for 1e21). The literal is pinned on purpose:
        // a change to serde's spelling should fail here, not pass because the test uses the same writer.
        assert_eq!(
            render_properties(Some(&props)),
            [
                "see-also:: [[Project Atlas]], [[Carol]], 4, [[x]]",
                "owner:: [[Alice]]",
                "ratings:: 1, 2.5",
                r#"nested:: {"b":1,"2":[true]}"#,
                "big:: 1e+21",
            ]
        );
    }

    #[test]
    fn properties_come_out_in_the_order_they_are_stored() {
        // a numeric-looking key is a key like any other: no key is moved ahead of the rest
        let props = json!({"b": "x", "10": "ten", "2": "two", "a": "y"});
        assert_eq!(render_properties(Some(&props)), ["b:: x", "10:: ten", "2:: two", "a:: y"]);
    }

    #[test]
    fn a_missing_or_non_object_properties_value_gives_nothing() {
        assert!(render_properties(None).is_empty());
        assert!(render_properties(Some(&json!("x"))).is_empty());
        assert!(render_properties(Some(&json!(["a"]))).is_empty());
        assert!(render_properties(Some(&json!({}))).is_empty());
    }

    #[test]
    fn a_page_is_its_title_then_properties_then_blocks() {
        let alice = json!({"originalName": "Alice", "name": "alice", "properties": {"type": "person"}, "children": [{"content": "first"}]});
        assert_eq!(page(alice, true), "# Alice\n\ntype:: person\n\n- first\n");
        assert_eq!(page(json!({"originalName": "Alice", "properties": {}, "children": [{"content": "first"}]}), true), "# Alice\n\n- first\n");
    }

    #[test]
    fn the_pre_block_is_the_properties_verbatim_and_is_not_repeated_in_the_outline() {
        let pre = "project-status:: active\nrelated-to:: [[Alice]], [[Bob]]\nrating:: 3\narchived:: false\n";
        let alice = json!({
            "originalName": "Alice",
            // the map the Editor API would hand back: camelCased keys, refs without brackets
            "properties": {"projectStatus": "active", "relatedTo": ["Alice", "Bob"], "rating": 3, "archived": false},
            "children": [{"content": pre, "pre-block?": true}, {"content": "real"}],
        });
        assert_eq!(page(alice, true), format!("# Alice\n\n{}\n\n- real\n", pre.trim_end()));
        // without a properties map, and in the Editor API's spelling of the flag
        let bare = json!({"originalName": "Alice", "children": [{"content": "alias:: x", "preBlock?": true}]});
        // the one block is shown as the properties: the page has a block, so it is not said to have none (#908)
        assert_eq!(page(bare, true), "# Alice\n\nalias:: x\n");
        // a blank pre-block is no pre-block: the map is the fallback and the blank block is listed
        let blank = json!({"originalName": "Alice", "properties": {"a": "b"}, "children": [{"content": " \n", "pre-block?": true}]});
        // shown as it is: a bullet, and the second (empty) line indented under it
        assert_eq!(page(blank, true), "# Alice\n\na:: b\n\n-  \n  \n");
    }

    #[test]
    fn the_properties_map_is_the_fallback_and_a_page_without_blocks_says_so() {
        let alice = json!({"originalName": "Alice", "properties": {"projectStatus": "active", "related": ["Alice"]}, "children": [{"content": "real"}]});
        assert_eq!(page(alice, true), "# Alice\n\nproject-status:: active\nrelated:: [[Alice]]\n\n- real\n");
        assert_eq!(page(json!({"originalName": "Alice"}), true), "# Alice\n\n(this page has no blocks)\n");
        // `children` that isn't a list is no blocks
        assert_eq!(page(json!({"originalName": "Alice", "children": {}}), true), "# Alice\n\n(this page has no blocks)\n");
    }

    #[test]
    fn a_page_is_said_to_have_no_blocks_only_when_logseq_answered_with_none_908() {
        let none = format!("# Alice\n\n{NO_BLOCKS_LINE}\n");
        // `get_page` writes no `children` for a page with none, warned of something else or not
        assert_eq!(page(json!({"originalName": "Alice"}), true), none);
        assert!(page(json!({"originalName": "Alice", "warnings": [{"code": "other"}]}), true).ends_with(&none[9..]));
        // no answer is not none
        let unanswered = json!({"originalName": "Alice", "warnings": [{"code": "other"}, {"code": PAGE_BLOCKS_UNAVAILABLE}]});
        assert_eq!(page(unanswered, true), "# Alice\n");
        // a later page of a cursor read with nothing left of the tree
        assert_eq!(page(json!({"originalName": "Alice", "children": []}), true), "# Alice\n");
    }

    #[test]
    fn a_page_fetched_without_blocks_is_its_title_and_properties_only() {
        assert_eq!(page(json!({"originalName": "Alice", "properties": {"type": "person"}, "children": [{"content": "x"}]}), false), "# Alice\n\ntype:: person\n");
        assert_eq!(page(json!({"originalName": "Alice"}), false), "# Alice\n");
    }

    #[test]
    fn the_title_is_read_in_either_spelling_and_falls_back_to_the_given_one() {
        assert_eq!(page(json!({"original-name": "Bob"}), false), "# Bob\n");
        assert_eq!(page(json!({"originalName": " ", "name": "bob"}), false), "# bob\n");
        assert_eq!(text(render_page(&json!({}), PageRenderOptions { fallback_title: Some("x y"), ..Default::default() })), "# x y\n");
        // the title line is trimmed with the rest of a page that has nothing after it
        assert_eq!(page(json!({}), false), "#\n");
    }

    #[test]
    fn a_page_reached_another_way_says_where_it_came_from() {
        let alice = json!({"originalName": "Alice", "resolvedFrom": {"name": "Al \"x\"", "matchedBy": "alias", "resolvedTo": "Alice"}});
        assert_eq!(page(alice, false), "# Alice\n\n(resolved from \"Al \\\"x\\\"\", matched by alias)\n");
        assert_eq!(resolved_from_line(Some(&json!("x"))), None);
        assert_eq!(resolved_from_line(Some(&json!({}))), None);
        assert_eq!(resolved_from_line(Some(&json!({"name": "x"}))), None);
    }

    #[test]
    fn a_cut_outline_gets_the_notice() {
        let blocks: Vec<Value> = (0..50).map(|i| json!({"content": format!("{i} {}", "x".repeat(30))})).collect();
        let alice = json!({"originalName": "Alice", "children": blocks});
        let cut = text(render_page(&alice, PageRenderOptions { blocks_fetched: true, max_chars: Some(200), cut_notice: Some("[Cut here.]"), ..Default::default() }));
        assert!(cut.starts_with(&format!("# Alice\n\n{LINE}\n\n- 0 ")), "{cut}");
        assert!(cut.ends_with("\n\n[Cut here.]\n"), "{cut}");
        let uncut = text(render_page(&json!({"originalName": "A", "children": [{"content": "x"}]}), PageRenderOptions { blocks_fetched: true, max_chars: Some(200), cut_notice: Some("[Cut here.]"), ..Default::default() }));
        assert_eq!(uncut, "# A\n\n- x\n");
    }

    #[test]
    fn the_properties_count_against_the_cap_and_are_cut_in_whole_lines_805() {
        // the layout within the cap, before `render_page` makes room for the status line
        let cut_at = |page: &Value, max_chars: usize| {
            lay_out_page(page, PageRenderOptions { blocks_fetched: true, max_chars: Some(max_chars), cut_notice: Some("[Cut here.]"), ..Default::default() }).text
        };
        // `aa:: 1` and `bb:: 2` cost 7 each with their newline, `- x` costs 4
        let pre = json!({"originalName": "A", "children": [{"content": "aa:: 1\nbb:: 2", "pre-block?": true}, {"content": "x"}]});
        assert_eq!(cut_at(&pre, 18), "# A\n\naa:: 1\nbb:: 2\n\n- x\n", "exactly at the cap is not cut");
        // properties that fit and leave no room for any of the first block: the notice alone says so
        assert_eq!(cut_at(&pre, 14), "# A\n\naa:: 1\nbb:: 2\n\n[Cut here.]\n");
        // a first block over what the properties left is kept in part, and its marker doesn't call it over the limit
        let long = json!({"originalName": "A", "properties": {"aa": "1"}, "children": [{"content": "y".repeat(100)}]});
        let room = 7 + length(PARTIAL_BLOCK_MARKER) + 1 + 3;
        assert_eq!(cut_at(&long, room), format!("# A\n\naa:: 1\n\n- y{PARTIAL_BLOCK_MARKER}\n\n[Cut here.]\n"));
        // a line that doesn't fit is left out whole, and the blocks after it too
        assert_eq!(cut_at(&pre, 13), "# A\n\naa:: 1\n\n[Cut here.]\n");
        // the map is the fallback without a pre-block, and counts the same way
        let map = json!({"originalName": "A", "properties": {"aa": "1", "bb": "2"}});
        assert_eq!(cut_at(&map, 13), "# A\n\naa:: 1\n\n[Cut here.]\n");
        assert_eq!(cut_at(&map, 14), "# A\n\naa:: 1\nbb:: 2\n\n(this page has no blocks)\n");
    }

    #[test]
    fn a_first_property_line_over_the_cap_keeps_its_start_and_a_marker_805() {
        let long = json!({"originalName": "A", "properties": {"note": "y".repeat(500)}, "children": [{"content": "x"}]});
        let text = lay_out_page(&long, PageRenderOptions { blocks_fetched: true, max_chars: Some(100), cut_notice: Some("[Cut here.]"), ..Default::default() }).text;
        let line = format!("note:: {}", "y".repeat(500));
        let kept = first_chars(&line, 100 - length(TRUNCATED_BLOCK_MARKER) - 1);
        assert_eq!(text, format!("# A\n\n{kept}{TRUNCATED_BLOCK_MARKER}\n\n[Cut here.]\n"));
    }

    #[test]
    fn a_block_is_titled_by_its_uuid_and_shows_the_children_fetched() {
        let block = json!({"uuid": UUID_A, "content": "parent", "children": [{"content": "kid"}]});
        assert_eq!(text(render_block(&block)), format!("# Block (({UUID_A}))\n\n- parent\n\t- kid\n"));
        assert_eq!(text(render_block(&json!({"content": "x"}))), "# Block\n\n- x\n");
        assert_eq!(text(render_block(&json!({"uuid": " ", "content": "x"}))), "# Block\n\n- x\n");
    }

    #[test]
    fn a_block_that_starts_a_page_inside_a_subtree_says_what_it_sits_under_before_its_bullet_and_once_for_a_run() {
        let under_a_c = json!([{"uuid": "ua", "snippet": "a first"}, {"uuid": "uc", "snippet": "c first"}]);
        let blocks = json!([
            {"content": "d", "ancestors": under_a_c},
            {"content": "e\nmore", "ancestors": under_a_c, "children": [{"content": "f"}]},
            {"content": "g", "ancestors": [{"snippet": "a first"}]},
            {"content": "h"},
            {"content": "i", "ancestors": [{"snippet": "a first"}]},
        ]);
        assert_eq!(
            outline(blocks),
            [
                "[under: a first > c first]\n- d",
                "- e\n  more",
                "\t- f",
                "[under: a first]\n- g",
                "- h",
                // the run was broken by a block at the top level, so it is said again
                "[under: a first]\n- i",
            ]
        );
        // a block with no snippets to name is under nothing worth saying
        assert_eq!(outline(json!([{"content": "x", "ancestors": []}, {"content": "y", "ancestors": [{"uuid": "u"}]}])), ["- x", "- y"]);
    }

    #[test]
    fn a_blocks_content_with_windows_line_endings_leaves_no_carriage_return_on_its_lines_667() {
        // `\r\n` ends a line, in the content and in the resolved text; a lone `\r` inside a line is kept
        let lines = outline(json!([{"content": "one\r\ntwo\r\nthree", "resolvedContent": "uno\r\ndos", "children": [{"content": "a\r\nb"}]}]));
        assert_eq!(lines, ["- one\n  two\n  three\n  [resolved] uno\n    dos", "\t- a\n\t  b"]);
        assert_eq!(outline(json!([{"content": "a\rb\r\n\r\nc"}])), ["- a\rb\n  \n  c"]);
    }

    #[test]
    fn an_ancestor_whose_content_is_blank_is_left_out_of_the_under_line_667() {
        // A real path: a blank block with children, and a page that starts in its subtree
        let blank_parent = json!([{"uuid": "u-blank", "content": "  \n ", "children": [{"content": "x"}, {"content": "y"}]}]);
        let kept = crate::block_budget::slice_blocks(blank_parent.as_array().unwrap(), 2, 1);
        assert_eq!(kept[0]["ancestors"], json!([{"uuid": "u-blank", "snippet": ""}]));
        // it names nothing, so there is no line
        assert_eq!(outline(Value::Array(kept)), ["- y"]);
        let deeper = json!([{"content": "d", "ancestors": [{"snippet": "a first"}, {"snippet": ""}, {"snippet": "c first"}]}]);
        assert_eq!(outline(deeper), ["[under: a first > c first]\n- d"]);
    }

    #[test]
    fn the_under_line_counts_against_the_characters_a_cut_outline_keeps() {
        let blocks = json!([{"content": "d", "ancestors": [{"snippet": "a first"}]}, {"content": "e"}]);
        let all = render_outline(blocks.as_array().unwrap(), OutlineOptions::default());
        assert_eq!(all.lines.join("\n").chars().count(), "[under: a first]\n- d\n- e".chars().count());
        // a cap of 22 holds the first bullet with its line (21 with the line break) and not the second: without the line
        // counted, both bullets (8 characters) would fit
        let cut = render_outline(blocks.as_array().unwrap(), OutlineOptions { max_chars: Some(22), ..Default::default() });
        assert!(cut.cut, "{:?}", cut.lines);
        assert_eq!(cut.lines, ["[under: a first]\n- d"]);
    }

    #[test]
    fn a_later_page_of_a_block_is_its_blocks_alone_under_a_continued_heading() {
        let block = json!({"uuid": UUID_A, "continued": true, "children": [{"content": "kid", "children": [{"content": "grandkid"}]}, {"content": "next", "ancestors": [{"snippet": "kid"}]}]});
        assert_eq!(text(render_block(&block)), format!("# Block (({UUID_A})) (continued)\n\n- kid\n\t- grandkid\n[under: kid]\n- next\n"));
        // `continued` that is not true is no continuation
        let not = json!({"uuid": UUID_A, "continued": false, "content": "parent"});
        assert_eq!(text(render_block(&not)), format!("# Block (({UUID_A}))\n\n- parent\n"));
    }

    fn warning(code: Option<&str>, message: &str, how: Option<&str>) -> FooterWarning {
        FooterWarning { code: code.map(str::to_owned), message: message.to_owned(), how_to_fetch_all: how.map(str::to_owned) }
    }

    #[test]
    fn the_footer_is_empty_when_there_is_nothing_to_say() {
        assert_eq!(render_footer(&FooterMeta::default()), "");
        assert_eq!(text(Body::new(&["# A".to_owned()], "# A\n".to_owned())), "# A\n");
    }

    #[test]
    fn the_footer_lists_warnings_hasmore_and_tips_in_that_order() {
        let meta = FooterMeta {
            warnings: vec![warning(Some("blocks_truncated"), "Showing 5 of 9 blocks.", Some("Set max_blocks to 9.")), warning(None, "w", None)],
            has_more: true,
            next_cursor: Some("eyJ2IjoxfQ".to_owned()),
            tips: vec!["t".to_owned()],
        };
        assert_eq!(
            render_footer(&meta).split('\n').collect::<Vec<_>>(),
            ["---", "Warnings:", "- blocks_truncated: Showing 5 of 9 blocks. Set max_blocks to 9.", "- w", "hasMore: true", "nextCursor: eyJ2IjoxfQ", "Tips:", "- t"]
        );
        let tips = FooterMeta { tips: vec![r#"logseq_explore_context {"page":"Alice"}"#.to_owned()], ..Default::default() };
        assert_eq!(render_footer(&tips), "---\nTips:\n- logseq_explore_context {\"page\":\"Alice\"}");
    }

    #[test]
    fn the_footer_goes_one_paragraph_after_the_body() {
        let tips = FooterMeta { tips: vec!["t".to_owned()], ..Default::default() };
        assert_eq!(with_footer(Body::new(&["# A".to_owned()], "# A\n".to_owned()), &tips), "# A\n\n---\nTips:\n- t\n");
    }

    #[test]
    fn a_result_carries_its_own_footer_fields() {
        let result = json!({
            "id": 1,
            "hasMore": true,
            "warnings": [{"code": "refs_truncated", "message": "m", "howToFetchAll": "do it"}, {"code": "", "message": "n"}],
        });
        let meta = FooterMeta::of_result(&result, &["t".to_owned()]);
        assert_eq!(meta.warnings, [warning(Some("refs_truncated"), "m", Some("do it")), warning(None, "n", None)]);
        assert!(meta.has_more);
        assert_eq!(meta.next_cursor, None);
        assert_eq!(FooterMeta::of_result(&json!({"hasMore": "true", "warnings": {}}), &[]), FooterMeta::default());
        // the cursor that reads on is the result's own `nextCursor`; an empty one or one that is no text is none
        let paged = json!({"hasMore": true, "nextCursor": "eyJ2IjoxfQ", "warnings": []});
        assert_eq!(FooterMeta::of_result(&paged, &[]).next_cursor.as_deref(), Some("eyJ2IjoxfQ"));
        assert_eq!(FooterMeta::of_result(&json!({"nextCursor": ""}), &[]).next_cursor, None);
        assert_eq!(FooterMeta::of_result(&json!({"nextCursor": 5}), &[]).next_cursor, None);
    }

    /// The line, written out so a change to its wording is seen.
    const LINE: &str = "(this result is partial or qualified: see the end for details)";

    fn footed(body: &str, warnings: Vec<FooterWarning>, has_more: bool, tips: &[&str]) -> String {
        let meta = FooterMeta { warnings, has_more, next_cursor: None, tips: tips.iter().map(|tip| (*tip).to_owned()).collect() };
        let result = json!({"originalName": "Alice", "resolvedFrom": {"name": "al", "matchedBy": "alias"}, "properties": {"type": "person"}, "children": [{"content": body}]});
        with_footer(render_page(&result, PageRenderOptions { blocks_fetched: true, ..Default::default() }), &meta)
    }

    #[test]
    fn a_warning_is_announced_after_the_title_and_the_resolved_from_note_and_before_the_data_380() {
        assert_eq!(
            footed("x", vec![warning(Some("w"), "m", None)], false, &[]),
            format!("# Alice\n\n(resolved from \"al\", matched by alias)\n\n{LINE}\n\ntype:: person\n\n- x\n\n---\nWarnings:\n- w: m\n")
        );
    }

    #[test]
    fn a_result_with_more_to_read_is_announced_the_same_way_380() {
        assert_eq!(footed("x", Vec::new(), true, &[]), format!("# Alice\n\n(resolved from \"al\", matched by alias)\n\n{LINE}\n\ntype:: person\n\n- x\n\n---\nhasMore: true\n"));
    }

    #[test]
    fn a_complete_result_and_tips_alone_get_no_line_380() {
        let whole = "# Alice\n\n(resolved from \"al\", matched by alias)\n\ntype:: person\n\n- x\n";
        assert_eq!(footed("x", Vec::new(), false, &[]), whole);
        assert_eq!(footed("x", Vec::new(), false, &["t"]), format!("{whole}\n---\nTips:\n- t\n"));
    }

    #[test]
    fn the_line_follows_the_title_of_a_block_and_of_a_page_with_nothing_else_380() {
        let more = FooterMeta { has_more: true, ..Default::default() };
        let block = json!({"uuid": UUID_A, "content": "x"});
        assert_eq!(with_footer(render_block(&block), &more), format!("# Block (({UUID_A}))\n\n{LINE}\n\n- x\n\n---\nhasMore: true\n"));
        let later = json!({"uuid": UUID_A, "continued": true, "children": [{"content": "y"}]});
        assert_eq!(with_footer(render_block(&later), &more), format!("# Block (({UUID_A})) (continued)\n\n{LINE}\n\n- y\n\n---\nhasMore: true\n"));
        let bare = render_page(&json!({"originalName": "Alice"}), PageRenderOptions::default());
        assert_eq!(with_footer(bare, &more), format!("# Alice\n\n{LINE}\n\n---\nhasMore: true\n"));
    }

    #[test]
    fn a_warned_page_that_fits_its_cap_exactly_is_cut_to_make_room_for_the_line_380() {
        // ten bullets of 33 characters with the line break: 330, which fits the cap until the warning brings the line
        let bullet = format!("- {}", "x".repeat(30));
        let blocks: Vec<Value> = (0..10).map(|_| json!({"content": "x".repeat(30)})).collect();
        let alice = json!({"originalName": "Alice", "children": blocks, "warnings": [{"message": "m"}]});
        let options = PageRenderOptions { blocks_fetched: true, max_chars: Some(330), cut_notice: Some("[Cut here.]"), ..Default::default() };
        let text = with_footer(render_page(&alice, options), &FooterMeta::of_result(&alice, &[]));
        assert_eq!(text, format!("# Alice\n\n{LINE}\n\n{}\n\n[Cut here.]\n\n---\nWarnings:\n- m\n", vec![bullet; 8].join("\n")));
    }

    #[test]
    fn a_page_cut_at_its_cap_says_so_after_its_title_and_the_line_counts_against_the_cap_380() {
        // ten bullets of 32 characters, 33 with the line break: 330 in all
        let bullet = format!("- {}", "x".repeat(30));
        let blocks: Vec<Value> = (0..10).map(|_| json!({"content": "x".repeat(30)})).collect();
        let alice = json!({"originalName": "Alice", "children": blocks});
        let sent = |max_chars: usize| {
            let options = PageRenderOptions { blocks_fetched: true, max_chars: Some(max_chars), cut_notice: Some("[Cut here.]"), ..Default::default() };
            with_footer(render_page(&alice, options), &FooterMeta::default())
        };
        assert_eq!(sent(330), format!("# Alice\n\n{}\n", vec![bullet.clone(); 10].join("\n")), "a page that fits has no line and loses nothing to it");
        // the line and the blank line after it take 64 of the 329: 265 are left, which hold 8 bullets and not 9
        assert_eq!(sent(329), format!("# Alice\n\n{LINE}\n\n{}\n\n[Cut here.]\n", vec![bullet; 8].join("\n")));
    }

    fn outline_with(blocks: Value, options: OutlineOptions) -> Vec<String> {
        render_outline(blocks.as_array().unwrap(), options).lines
    }

    #[test]
    fn compact_is_the_first_line_and_the_uuid_on_one_line_with_children_below() {
        let blocks = json!([
            {"uuid": UUID_A, "content": "  \n  First line  \nsecond", "children": [{"uuid": "u2", "content": "child"}]},
            {"uuid": UUID_A, "content": ""},
            {"content": "no uuid"},
            {"content": "", "resolvedContent": "not shown"},
        ]);
        let compact = OutlineOptions { compact: true, ..Default::default() };
        // the bullet of a block with nothing to show is a bare dash, as trimming the end of a line leaves it
        assert_eq!(
            outline_with(blocks, compact),
            [format!("- First line (({UUID_A}))"), "\t- child ((u2))".to_owned(), format!("- (({UUID_A}))"), "- no uuid".to_owned(), "-".to_owned()]
        );
        let long = json!([{"uuid": "u", "content": "x".repeat(100)}]);
        assert_eq!(outline_with(long, compact), [format!("- {}... ((u))", "x".repeat(77))]);
    }

    #[test]
    fn a_uuid_goes_on_the_first_line_of_a_block_and_a_page_after_it() {
        let hit = json!({"uuid": UUID_A, "content": "a hit\nover two lines", "context": {"page": {"originalName": "Alice"}}, "page": {"id": 5, "name": "bob"}});
        let both = OutlineOptions { show_uuid: true, show_page: true, ..Default::default() };
        assert_eq!(outline_with(json!([hit.clone()]), both), [format!("- a hit (({UUID_A})) (in [[Alice]])\n  over two lines")]);
        // the search hit's own page wins over the block's, and the block's is used when there is none
        let on_page = json!({"uuid": "u", "content": "x", "page": {"id": 5, "name": "bob", "original-name": "Bob"}});
        assert_eq!(outline_with(json!([on_page.clone()]), OutlineOptions { show_page: true, ..Default::default() }), ["- x (in [[Bob]])"]);
        assert_eq!(outline_with(json!([on_page]), OutlineOptions { show_uuid: true, ..Default::default() }), ["- x ((u))"]);
        // a page with no name is no page to name, and a block with no uuid has none to show
        let nameless = json!({"content": "x", "page": {"id": 5}, "context": {"page": {}}});
        assert_eq!(outline_with(json!([nameless]), both), ["- x"]);
        // both are off by default
        assert_eq!(outline_with(json!([hit]), OutlineOptions::default()), ["- a hit\n  over two lines"]);
    }

    #[test]
    fn compact_names_the_page_only_when_asked_to() {
        let block = json!({"uuid": "u", "content": "x", "context": {"page": {"originalName": "Alice"}}});
        assert_eq!(outline_with(json!([block.clone()]), OutlineOptions { compact: true, ..Default::default() }), ["- x ((u))"]);
        assert_eq!(outline_with(json!([block]), OutlineOptions { compact: true, show_page: true, ..Default::default() }), ["- x ((u)) (in [[Alice]])"]);
    }
}
