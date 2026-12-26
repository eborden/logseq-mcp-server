//! `file_text` and `insert_text` (ADR-0047 point 4): text parsed into page properties and blocks that LogSeq stores
//! as written, or refused. Pure: nothing here calls LogSeq.
//!
//! What LogSeq does to text is recorded in the "Writing" section of `docs/logseq-behaviour.md`; where that says
//! nothing, the rules here follow mldoc 1.5.x, the parser LogSeq reads a block with. A rule that is in doubt refuses or
//! splits, since LogSeq drops what it cuts without an error.
//!
//! - **Outline.** A `- ` line starts a block and its indentation nests it (a tab counts as two spaces). A heading line
//!   (`## x`) also starts one, the sibling of the deepest block indented no more than it. Every other line continues
//!   the block before it. Blank lines at either end of a block are not stored.
//! - **Code fences.** LogSeq opens one at a line that starts with three backticks or tildes, and closes it at the next
//!   line that does, of either kind. Nothing inside starts a block or is refused.
//! - **Other markup that spans lines** (`#+BEGIN_`, `$$`, `\begin{`, HTML) takes the fence lines inside it, and in a
//!   file it takes the blocks after it too. So it closes within its block and holds no fence. A definition list
//!   (`: ` under another line) takes the blocks after it as well, so it is refused.
//! - **Lists.** After a `* `, `+ ` or `1. ` line, LogSeq reads a fence of the same block as part of the list item.

use std::fmt;

/// The most characters a text holds. A memory is one fact, and `view` holds 30,000 characters a call.
pub const MAX_TEXT_CHARS: usize = 16_000;
/// The most blocks a text holds, which is also the most one write call carries.
pub const MAX_BLOCKS: usize = 200;
/// The deepest a block nests, a top-level block being at depth 1.
pub const MAX_DEPTH: usize = 8;
/// The most characters a line holds.
pub const MAX_LINE_CHARS: usize = 2_000;

/// The property a memory carries. `create` writes it, so [`FileText::properties`] does not hold it.
const MARKER_KEY: &str = "agent-memory";

/// The property keys LogSeq uses itself, from its source (logseq/og 1.0.0, the same file as logseq/logseq 0.10.15):
/// `hidden-built-in-properties`, `editable-built-in-properties`, `editable-linkable-built-in-properties` and
/// `editable-view-and-table-properties` of `deps/graph-parser/src/logseq/graph_parser/property.cljs`, and the card
/// properties `src/main/frontend/extensions/srs.cljs` registers with them. Some could not pass the key grammar anyway;
/// they are listed so the list reads as the source does.
pub const BUILT_IN_KEYS: [&str; 57] = [
    // editable, and linkable
    "alias", "aliases", "tags",
    // editable
    "title", "icon", "template", "template-including-parent", "public", "filters", "exclude-from-graph-view",
    "logseq.query/nlp-date", "macro", "filetags",
    // views and tables
    "logseq.color", "logseq.table.version", "logseq.table.compact", "logseq.table.headers", "logseq.table.hover",
    "logseq.table.borders", "logseq.table.stripes", "logseq.table.max-width",
    // hidden
    "id", "custom-id", "background-color", "background_color", "heading", "collapsed", "created-at", "updated-at",
    "last-modified-at", "created_at", "last_modified_at", "query-table", "query-properties", "query-sort-by",
    "query-sort-desc", "ls-type", "hl-type", "hl-page", "hl-stamp", "hl-color", "logseq.macro-name",
    "logseq.macro-arguments", "logseq.order-list-type", "logseq.tldraw.page", "logseq.tldraw.shape",
    "todo", "doing", "now", "later", "done",
    // cards
    "card-last-interval", "card-repeats", "card-last-reviewed", "card-next-schedule", "card-ease-factor",
    "card-last-score",
];

/// The words that make a block a task when it starts with one.
const TASK_MARKERS: [&str; 11] =
    ["TODO", "DOING", "DONE", "NOW", "LATER", "WAITING", "WAIT", "CANCELED", "CANCELLED", "STARTED", "IN-PROGRESS"];

/// Why a text was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    TooManyChars,
    TooManyBlocks,
    TooDeep,
    LineTooLong,
    /// A `---` line opens the properties and none closes them
    UnclosedProperties,
    /// A line between the `---` lines is not `key: value`
    NotAProperty,
    PropertyKey,
    BuiltInKey,
    EmptyValue,
    RepeatedKey,
    /// `agent-memory` with a value other than `true`
    MarkerValue,
    /// A property line in the body
    PropertyLine,
    UnclosedFence,
    /// LogSeq closes the fence at a line that is not its own closing line, so it would not stay whole
    FenceClosedByAnother,
    /// A fence line right after a quote or a footnote, which LogSeq reads as part of it
    FenceAfterQuote,
    /// A multi-line block of LogSeq's parser (`#+BEGIN_`, `$$`, `\begin{`, HTML) that does not close in its block or
    /// holds a fence line
    UnclosedMarkup,
    /// More than plain text after a closed `$$`, `\begin{` or HTML block, which LogSeq reads as a new line
    AfterMarkup,
    /// A `- ` line in a code fence that follows a list in its block: LogSeq does not read that fence as one
    FenceAfterList,
    /// A `: ` line under another line, which LogSeq reads as a definition list that takes the blocks after it
    Definition,
    BlockReference,
    Macro,
    Query,
    TaskMarker,
    Schedule,
}

/// A refused text. It holds no part of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    /// The line at fault, counted from 1, or `None` when the text as a whole is
    pub line: Option<usize>,
    pub reason: Reason,
}

impl Refusal {
    fn at(line: usize, reason: Reason) -> Refusal {
        Refusal { line: Some(line), reason }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(line) = self.line {
            write!(f, "line {line}: ")?;
        }
        let message = match self.reason {
            Reason::TooManyChars => return write!(f, "the text has more than {MAX_TEXT_CHARS} characters"),
            Reason::TooManyBlocks => return write!(f, "a text holds at most {MAX_BLOCKS} blocks"),
            Reason::TooDeep => return write!(f, "blocks nest at most {MAX_DEPTH} deep"),
            Reason::LineTooLong => return write!(f, "a line holds at most {MAX_LINE_CHARS} characters"),
            Reason::UnclosedProperties => "the properties that open with --- are not closed by a --- line",
            Reason::NotAProperty => "between the --- lines every line is \"key: value\", on one line",
            Reason::PropertyKey => "a property key is lowercase letters, digits and -, and starts with a letter or digit",
            Reason::BuiltInKey => "LogSeq uses this property key itself; use another key",
            Reason::EmptyValue => "a property needs a value on its own line",
            Reason::RepeatedKey => "the same property key is given twice",
            Reason::MarkerValue => "agent-memory may only be true",
            Reason::PropertyLine => {
                "a property or drawer line (\"key:: value\", \"#+key:\", \":PROPERTIES:\" or \":END:\") is not stored as text here; \
                 properties go at the top of a new memory"
            }
            Reason::UnclosedFence => "this code fence is not closed",
            Reason::FenceClosedByAnother => {
                "LogSeq closes a code fence at any line that starts with ``` or ~~~, and this one is not the fence's \
                 own closing line"
            }
            Reason::FenceAfterQuote => "a code fence right after a quote or footnote line is read as part of it; put a blank line before the fence",
            Reason::UnclosedMarkup => {
                "a #+BEGIN_, $$, \\begin{ or HTML block here does not close within its own block, or holds a code fence, so \
                 LogSeq would not store the text as written; close it, or put it in a code fence"
            }
            Reason::AfterMarkup => {
                "LogSeq reads what follows a closed $$, \\begin{ or HTML block as a new line; put it on a line of its own, \
                 or put the whole in a code fence"
            }
            Reason::FenceAfterList => {
                "after a list line (\"* \", \"+ \", \"1. \") LogSeq does not read a code fence in the same block as one, and \
                 cuts at this line; put the code fence in a block of its own"
            }
            Reason::Definition => {
                "a line that starts with \": \" right under another line makes a definition list, which takes the blocks \
                 after it; put a blank line before it"
            }
            Reason::BlockReference => "a block reference ((uuid)) is not stored as text; leave it out or put it in a code fence",
            Reason::Macro => "a {{...}} macro is not stored as text; leave it out or put it in a code fence",
            Reason::Query => "a #+BEGIN_QUERY block is run, not stored as text; put it in a code fence",
            Reason::TaskMarker => "a block that starts with a task marker (TODO, DONE and so on) becomes a task; start it with another word",
            Reason::Schedule => "SCHEDULED: and DEADLINE: schedule the block; write the date another way or put it in a code fence",
        };
        f.write_str(message)
    }
}

impl std::error::Error for Refusal {}

/// A page property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    key: String,
    value: String,
}

impl Property {
    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn value(&self) -> &str {
        &self.value
    }
}

/// A block and the blocks nested under it. It can only be made by parsing: its content is stored as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    content: String,
    children: Vec<Block>,
}

impl Block {
    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn children(&self) -> &[Block] {
        &self.children
    }
}

/// A parsed `file_text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileText {
    properties: Vec<Property>,
    blocks: Vec<Block>,
}

impl FileText {
    /// The properties and blocks of `text`, or the first thing in it that would not be stored as written.
    pub fn parse(text: &str) -> Result<FileText, Refusal> {
        let lines = bounded_lines(text)?;
        let (properties, body) = read_properties(&lines)?;
        Ok(FileText { properties, blocks: outline(&lines, body)? })
    }

    /// The properties given, without `agent-memory`, in the order given.
    pub fn properties(&self) -> &[Property] {
        &self.properties
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }
}

/// The blocks of a text that holds no page property, as `insert_text` is.
pub fn parse_blocks(text: &str) -> Result<Vec<Block>, Refusal> {
    outline(&bounded_lines(text)?, 0)
}

/// Something in a block that LogSeq acts on instead of storing as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finding<'a> {
    /// The line of the block it is on, counted from 1
    pub line: usize,
    pub reason: Reason,
    /// The part of the block that was found
    pub text: &'a str,
}

/// What LogSeq would act on, or would not read as it looks, in a block's content, in order: what the parser refuses in
/// a block, apart from the size caps, outside its code fences (a fence after a list is not one). An edit compares these
/// before and after, so it refuses only what it adds. A property line is one of them: the first block of a page holds
/// the page's properties there.
pub fn findings(content: &str) -> Vec<Finding<'_>> {
    read_content(content).found
}

/// The first line, counted from 1, at which LogSeq would split a block that holds `content`: a later line that starts
/// with `-` or a run of `#` and then a blank or nothing, outside a closed code fence. LogSeq also splits after closed
/// markup on its line, which [`findings`] reports as [`Reason::AfterMarkup`], so an edit checks both.
pub fn split_line(content: &str) -> Option<usize> {
    let read = read_content(content);
    (1..read.lines.len())
        .find(|&index| {
            let rest = unindented(read.lines[index]);
            match read.read_as[index] {
                Line::Code => false,
                Line::ListedCode => bullet(rest).is_some(),
                Line::Text => bullet(rest).is_some() || heading(rest).is_some(),
            }
        })
        .map(|index| index + 1)
}

/// A block's content, read whole.
struct Content<'a> {
    lines: Vec<&'a str>,
    /// How LogSeq reads each line
    read_as: Vec<Line>,
    found: Vec<Finding<'a>>,
}

fn read_content(content: &str) -> Content<'_> {
    let lines = split_lines(content);
    let mut read_as = vec![Line::Text; lines.len()];
    let mut found = Vec::new();
    let mut open = Open::default();
    for (index, line) in lines.iter().copied().enumerate() {
        match open.read(line, index == 0, index + 1) {
            Ok(how) => {
                read_as[index] = how;
                if how != Line::Code {
                    let acted = acted_on(line, index == 0);
                    found.extend(acted.into_iter().map(|(reason, text)| Finding { line: index + 1, reason, text }));
                }
            }
            Err(reason) => found.push(Finding { line: index + 1, reason, text: line.trim() }),
        }
    }
    let unclosed = [
        open.fence.map(|(_, line)| (line, Reason::UnclosedFence)),
        open.markup.map(|(_, line)| (line, Reason::UnclosedMarkup)),
    ];
    for (line, reason) in unclosed.into_iter().flatten() {
        if reason == Reason::UnclosedFence {
            read_as[line - 1..].fill(Line::Text);
        }
        let at = found.partition_point(|finding| finding.line <= line);
        found.insert(at, Finding { line, reason, text: lines[line - 1].trim() });
    }
    Content { lines, read_as, found }
}

/// The lines of a text, ended where LogSeq's parser ends one: at LF, CRLF or a lone CR.
fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n').flat_map(|line| line.strip_suffix('\r').unwrap_or(line).split('\r')).collect()
}

/// The lines of a text within the size caps.
fn bounded_lines(text: &str) -> Result<Vec<&str>, Refusal> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.chars().nth(MAX_TEXT_CHARS).is_some() {
        return Err(Refusal { line: None, reason: Reason::TooManyChars });
    }
    let lines = split_lines(text);
    match lines.iter().position(|line| line.chars().nth(MAX_LINE_CHARS).is_some()) {
        Some(index) => Err(Refusal::at(index + 1, Reason::LineTooLong)),
        None => Ok(lines),
    }
}

/// A blank that mldoc takes as indentation, and the columns it counts for here.
fn columns(c: char) -> Option<usize> {
    match c {
        '\t' => Some(2),
        ' ' | '\x0c' | '\x1a' => Some(1),
        _ => None,
    }
}

fn unindented(line: &str) -> &str {
    line.trim_start_matches(|c| columns(c).is_some())
}

/// `line` without up to `column` columns of its indentation.
fn dedented(line: &str, column: usize) -> &str {
    let mut width = 0;
    let end = line.char_indices().find(|&(_, c)| {
        columns(c).is_none_or(|columns| {
            width += columns;
            width > column
        })
    });
    end.map_or("", |(at, _)| &line[at..])
}

/// Whether what follows a `-` or a run of `#` makes it a marker: a blank, or nothing.
fn ends_marker(after: &str) -> bool {
    after.chars().next().is_none_or(|c| columns(c).is_some() || c == '\r' || c == '\n')
}

/// What follows the `-` of a bullet line, given the line without its indentation.
fn bullet(rest: &str) -> Option<&str> {
    rest.strip_prefix('-').filter(|after| ends_marker(after))
}

/// What follows the `#`s of a heading line, given the line without its indentation.
fn heading(rest: &str) -> Option<&str> {
    let after = rest.trim_start_matches('#');
    (after.len() < rest.len() && ends_marker(after)).then_some(after)
}

/// What the first line of a block says, past a heading's `#`s.
fn title(line: &str) -> &str {
    let rest = unindented(line);
    heading(rest).map_or(rest, unindented)
}

/// The backticks or tildes a fence line starts with.
fn fence_run(text: &str) -> Option<&str> {
    let fence = text.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = text.len() - text.trim_start_matches(fence).len();
    (length >= 3).then(|| &text[..length])
}

/// Whether the line that ends the fence `run` opened is its own closing line, not only one LogSeq takes as it.
fn closes_own(run: &str, line: &str) -> bool {
    let line = line.trim();
    line.starts_with(run) && line.trim_start_matches(&run[..1]).is_empty()
}

/// The HTML tags mldoc 1.5 reads a block of HTML from (`lib/syntax/raw_html.ml`).
const HTML_TAGS: &str = " a abbr address area article aside audio b base bdi bdo blockquote body br button canvas caption \
    cite code col colgroup data datalist dd del details dfn div dl dt em embed fieldset figcaption figure footer form \
    h1 h2 h3 h4 h5 h6 head header hr html i iframe img input ins kbd keygen label legend li link main map mark meta \
    meter nav noscript object ol optgroup option output p param pre progress q rb rp rt rtc ruby s samp script section \
    select small source span strong style sub summary sup table tbody td template textarea tfoot th thead time title tr \
    track u ul var video wbr ";

/// What ends a multi-line block of markup. The text is matched in ASCII lowercase.
enum Closer {
    /// A later line that starts with this
    LineStart(String),
    Anywhere(String),
    /// The HTML tag's closing tag, once every tag of the name opened since is closed
    Tag { name: String, depth: usize },
    /// The `]` that matches a hiccup form's `[`
    Hiccup { depth: usize },
}

impl Closer {
    /// The markup a line starting with `start` opens, with what follows its opening on that line, in ASCII lowercase.
    fn opened(start: &str) -> Option<(Closer, String)> {
        let mut lower = start.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("#+begin_") {
            let name = rest.split(char::is_whitespace).next().filter(|name| !name.is_empty())?;
            return Some((Closer::LineStart(format!("#+end_{name}")), String::new()));
        }
        let anywhere = |end: &str| Closer::Anywhere(end.to_owned());
        let (closer, opening) = if lower.starts_with("$$") {
            (anywhere("$$"), 2)
        } else if let Some(rest) = lower.strip_prefix("\\begin{") {
            let (name, after) = rest.split_once('}')?;
            (Closer::Anywhere(format!("\\end{{{name}}}")), lower.len() - after.len())
        } else if lower.starts_with("<!--") {
            (anywhere("-->"), 4)
        } else if lower.starts_with("<![cdata[") {
            (anywhere("]]"), 9)
        } else if lower.starts_with("<?") {
            (anywhere("?>"), 2)
        } else if lower.starts_with("<!") {
            (anywhere(">"), 2)
        } else if lower.starts_with("[:") {
            (Closer::Hiccup { depth: 0 }, 0)
        } else {
            let rest = lower.strip_prefix('<')?;
            let name = &rest[..rest.find(|c: char| c == '>' || columns(c).is_some()).unwrap_or(rest.len())];
            // `<br/>` and `<br />` close themselves, at their first `>`
            let bare = name.trim_end_matches('/');
            let closes_itself = rest.split_once('>').is_some_and(|(tag, _)| tag.ends_with('/'));
            if bare.is_empty() || !HTML_TAGS.split_whitespace().any(|tag| tag == bare) {
                return None;
            }
            if closes_itself {
                (anywhere(">"), 1)
            } else {
                // the opening tag counts itself
                (Closer::Tag { name: name.to_owned(), depth: 0 }, 0)
            }
        };
        Some((closer, lower.split_off(opening)))
    }

    /// Reads a lowercased line, or what follows the opening of the markup on its own line. When the markup ends on it,
    /// what follows the end.
    fn closed_by<'a>(&mut self, line: &'a str) -> Option<&'a str> {
        let after = |end: &str| line.find(end).map(|at| &line[at + end.len()..]);
        match self {
            // LogSeq takes the whole closing line
            Closer::LineStart(end) => line.trim_start().starts_with(end.as_str()).then_some(""),
            Closer::Anywhere(end) => after(end),
            Closer::Tag { name, depth } => {
                *depth += line.matches(&format!("<{name}>")).count() + line.matches(&format!("<{name} ")).count();
                let end = format!("</{name}>");
                let closed = line.matches(&end).count();
                let done = closed > 0 && closed >= *depth;
                *depth = depth.saturating_sub(closed);
                line.rfind(&end).filter(|_| done).map(|at| &line[at + end.len()..])
            }
            Closer::Hiccup { depth } => line.char_indices().find_map(|(at, c)| {
                match c {
                    '[' => *depth += 1,
                    ']' => *depth = depth.saturating_sub(1),
                    _ => return None,
                }
                (*depth == 0).then(|| &line[at + 1..])
            }),
        }
    }
}

/// Whether what follows closed markup on its line is safe: LogSeq reads it as a new line, so nothing, or text that
/// can't start a block.
fn plain(after: &str) -> bool {
    let first = after.trim_start().chars().next();
    first.is_none_or(|c| c.is_alphabetic() || ",.;!?)'\"".contains(c))
}

/// Whether the line opens a footnote definition, `[^name]:`.
fn opens_footnote(start: &str) -> bool {
    let name = start.strip_prefix("[^").and_then(|rest| rest.split_once("]:"));
    name.is_some_and(|(name, _)| !name.is_empty() && !name.contains(|c| columns(c).is_some()))
}

/// Whether the line starts a list item: `* `, `+ ` or `1. `.
fn list_item(rest: &str) -> bool {
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let after = if digits > 0 { rest[digits..].strip_prefix('.') } else { rest.strip_prefix(['*', '+']) };
    after.is_some_and(|after| after.starts_with(|c| columns(c).is_some()))
}

/// How LogSeq reads a line of a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Text,
    /// Part of a code fence: nothing in it is cut or acted on
    Code,
    /// Part of a fence that follows a list in its block, which LogSeq reads as more of the list item: it acts on what is
    /// there, and cuts at a `- ` line
    ListedCode,
}

/// What the lines of a block read so far leave open, as mldoc reads them.
#[derive(Default)]
struct Open<'a> {
    /// The run of the open code fence and the line it opened on
    fence: Option<(&'a str, usize)>,
    /// What closes the open markup and the line it opened on
    markup: Option<(Closer, usize)>,
    /// A quote or a footnote definition takes the lines after it, to the next blank one
    quoting: bool,
    /// The line before is not blank
    after_text: bool,
    /// A list item has started on a line after the first
    listed: bool,
}

impl<'a> Open<'a> {
    /// Reads one line of a block, `first` being the block's first and `number` its number. An error is a line that
    /// LogSeq would not read as it looks.
    fn read(&mut self, line: &'a str, first: bool, number: usize) -> Result<Line, Reason> {
        let rest = unindented(line);
        let after_text = std::mem::replace(&mut self.after_text, !rest.trim().is_empty());
        if let Some((run, _)) = self.fence {
            // LogSeq ends the fence at any fence line
            if fence_run(rest).is_some() {
                self.fence = None;
                if !closes_own(run, line) {
                    return Err(Reason::FenceClosedByAnother);
                }
            }
            if !self.listed {
                return Ok(Line::Code);
            }
            return match bullet(rest) {
                Some(_) => Err(Reason::FenceAfterList),
                None => Ok(Line::ListedCode),
            };
        }
        if rest.trim().is_empty() {
            self.quoting = false;
        }
        if let Some((closer, _)) = &mut self.markup {
            if let Some(after) = closer.closed_by(&line.to_ascii_lowercase()) {
                self.markup = None;
                if !plain(after) {
                    return Err(Reason::AfterMarkup);
                }
            } else if fence_run(rest).is_some() {
                return Err(Reason::UnclosedMarkup);
            }
            return Ok(Line::Text);
        }
        // the first line of a block may open one after a heading's `#`s and a `[#A]` priority too
        let mut start = if first { title(line) } else { rest };
        if let Some((_, after)) = start.strip_prefix("[#").filter(|_| first).and_then(|rest| rest.split_once(']')) {
            start = unindented(after);
        }
        if let Some(run) = fence_run(start) {
            if self.quoting {
                return Err(Reason::FenceAfterQuote);
            }
            self.fence = Some((run, number));
            return Ok(if self.listed { Line::ListedCode } else { Line::Code });
        }
        self.listed |= !first && list_item(rest);
        if after_text && start.strip_prefix(':').is_some_and(|after| after.starts_with(|c| columns(c).is_some())) {
            return Err(Reason::Definition);
        }
        if let Some((mut closer, after)) = Closer::opened(start) {
            match closer.closed_by(&after) {
                Some(after) if !plain(after) => return Err(Reason::AfterMarkup),
                Some(_) => {}
                None => self.markup = Some((closer, number)),
            }
        }
        self.quoting |= start.starts_with('>') || opens_footnote(start);
        Ok(Line::Text)
    }
}

/// The key and the trimmed value of a line mldoc reads as a property: a key with no blank and no colon, `::`, then a
/// blank or nothing.
fn property_line(line: &str) -> Option<(&str, &str)> {
    let rest = unindented(line);
    let (key, after) = rest.split_at(rest.find(|c| c == ':' || columns(c).is_some())?);
    let value = after.strip_prefix("::").filter(|value| value.chars().next().is_none_or(char::is_whitespace))?;
    (!key.is_empty()).then(|| (key, value.trim()))
}

/// Whether LogSeq reads properties from the line, or hides it: a property line, an org `#+key:` line, or a line of a
/// drawer. No drawer closes without its `:END:`.
fn holds_property(line: &str) -> bool {
    let directive = line.strip_prefix("#+").is_some_and(|rest| {
        rest.find(|c| c == ':' || columns(c).is_some()).is_some_and(|end| end > 0 && rest[end..].starts_with(':'))
    });
    let drawer = [":PROPERTIES:", ":END:"].iter().any(|mark| line.trim_end().eq_ignore_ascii_case(mark));
    directive || drawer || property_line(line).is_some()
}

/// What LogSeq would act on in a line outside a code fence, by where it starts. `first` is the first line of a block.
fn acted_on(line: &str, first: bool) -> Vec<(Reason, &str)> {
    let start = if first { title(line) } else { unindented(line) };
    let mut found = Vec::new();
    if holds_property(start) {
        found.push((Reason::PropertyLine, start.trim_end()));
    }
    let marker = TASK_MARKERS.iter().find(|marker| {
        start.strip_prefix(**marker).is_some_and(|after| after.chars().next().is_none_or(char::is_whitespace))
    });
    if let Some(marker) = marker.filter(|_| first) {
        found.push((Reason::TaskMarker, &start[..marker.len()]));
    }
    found.extend(acted_on_inline(line));
    found.sort_by_key(|(_, text)| text.as_ptr());
    found
}

/// What LogSeq would act on wherever it sits, in a line or a property value: block references, macros, queries and
/// schedules.
fn acted_on_inline(line: &str) -> Vec<(Reason, &str)> {
    let mut found = Vec::new();

    for (at, _) in line.char_indices().filter(|&(at, _)| line[at..].starts_with("((")) {
        let id = line[at + 2..].trim_start();
        let is_uuid = id.len() >= 36
            && id.bytes().take(36).enumerate().all(|(index, b)| match index {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            });
        if let Some(after) = is_uuid.then(|| id[36..].trim_start()).and_then(|rest| rest.strip_prefix("))")) {
            found.push((Reason::BlockReference, &line[at..line.len() - after.len()]));
        }
    }

    let mut from = 0;
    while let Some(open) = line[from..].find("{{").map(|at| from + at) {
        let Some(close) = line[open + 2..].find("}}") else { break };
        from = open + 2 + close + 2;
        found.push((Reason::Macro, &line[open..from]));
    }

    // ASCII lowercasing keeps every byte where it was
    let lower = line.to_ascii_lowercase();
    found.extend(lower.match_indices("#+begin_query").map(|(at, word)| (Reason::Query, &line[at..at + word.len()])));

    let rest = unindented(line);
    if rest.starts_with("SCHEDULED:") || rest.starts_with("DEADLINE:") {
        found.push((Reason::Schedule, rest.trim_end()));
    } else {
        // mid-line, LogSeq schedules the block when a date follows, in any case
        for word in ["scheduled:", "deadline:"] {
            for (at, _) in lower.match_indices(word) {
                let date = unindented(&lower[at + word.len()..]);
                if date.strip_prefix(['<', '[']).is_some_and(|date| date.starts_with(|c: char| c.is_ascii_digit())) {
                    let end = line[at..].find(['>', ']']).map_or(line.len(), |end| at + end + 1);
                    found.push((Reason::Schedule, &line[at..end]));
                }
            }
        }
    }
    found
}

/// The properties a text opens with, in either form, and the index of the line the body starts at.
fn read_properties(lines: &[&str]) -> Result<(Vec<Property>, usize), Refusal> {
    let mut properties = Properties::default();
    let Some(first) = lines.iter().position(|line| !line.trim().is_empty()) else {
        return Ok((Vec::new(), lines.len()));
    };
    let is_rule = |line: &str| line.trim_end() == "---";

    let body = if is_rule(lines[first]) {
        let close = lines[first + 1..].iter().position(|line| is_rule(line)).map(|at| first + 1 + at);
        let close = close.ok_or(Refusal::at(first + 1, Reason::UnclosedProperties))?;
        for (index, line) in lines.iter().enumerate().take(close).skip(first + 1) {
            if line.trim().is_empty() {
                continue;
            }
            // an indented line is more of a YAML value, which is one line here
            let (key, value) = line
                .split_once(':')
                .filter(|_| unindented(line).len() == line.len())
                .ok_or(Refusal::at(index + 1, Reason::NotAProperty))?;
            // `key:: value` between the rules says the same
            let value = value.strip_prefix(':').unwrap_or(value);
            properties.add(key.trim_end(), value.trim(), index + 1)?;
        }
        close + 1
    } else {
        let mut index = first;
        while let Some(line) = lines.get(index) {
            if let Some((key, value)) = property_line(line) {
                properties.add(key, value, index + 1)?;
            } else if !line.trim().is_empty() {
                break;
            }
            index += 1;
        }
        index
    };
    Ok((properties.list, body))
}

/// The properties read so far.
#[derive(Default)]
struct Properties {
    list: Vec<Property>,
    marked: bool,
}

impl Properties {
    fn add(&mut self, key: &str, value: &str, line: usize) -> Result<(), Refusal> {
        let refused = |reason| Err(Refusal::at(line, reason));
        let grammatical = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        if BUILT_IN_KEYS.contains(&key) {
            return refused(Reason::BuiltInKey);
        }
        if key.is_empty() || key.starts_with('-') || !key.bytes().all(grammatical) {
            return refused(Reason::PropertyKey);
        }
        if value.is_empty() {
            return refused(Reason::EmptyValue);
        }
        if let Some((reason, _)) = acted_on_inline(value).first() {
            return refused(*reason);
        }
        if key == MARKER_KEY {
            if value != "true" {
                return refused(Reason::MarkerValue);
            }
            if std::mem::replace(&mut self.marked, true) {
                return refused(Reason::RepeatedKey);
            }
        } else if self.list.iter().any(|property| property.key == key) {
            return refused(Reason::RepeatedKey);
        } else {
            self.list.push(Property { key: key.to_owned(), value: value.to_owned() });
        }
        Ok(())
    }
}

/// A block being read.
struct Draft<'a> {
    depth: usize,
    /// The columns of indentation its later lines lose
    column: usize,
    lines: Vec<&'a str>,
}

/// The blocks of the lines from `start` on.
fn outline(lines: &[&str], start: usize) -> Result<Vec<Block>, Refusal> {
    let mut drafts: Vec<Draft> = Vec::new();
    // the indentation of the open blocks, outermost first
    let mut open: Vec<usize> = Vec::new();
    // what the block being read leaves open
    let mut reading = Open::default();

    for (index, &line) in lines.iter().enumerate().skip(start) {
        let number = index + 1;
        let rest = unindented(line);
        // inside a fence no line starts a block
        if let (Some(_), Some(draft)) = (reading.fence, drafts.last_mut()) {
            let text = dedented(line, draft.column);
            draft.lines.push(text);
            let how = reading.read(text, false, number).map_err(|reason| Refusal::at(number, reason))?;
            if let Some((reason, _)) = acted_on(text, false).first().filter(|_| how != Line::Code) {
                return Err(Refusal::at(number, *reason));
            }
            continue;
        }

        let indent = line[..line.len() - rest.len()].chars().filter_map(columns).sum();
        // the column of the block this line starts, and the line without the outline's marks
        let started = if rest.trim().is_empty() {
            if let Some(draft) = drafts.last_mut() {
                draft.lines.push(dedented(line, draft.column));
                reading.read(line, false, number).map_err(|reason| Refusal::at(number, reason))?;
            }
            continue;
        } else if let Some(after) = bullet(rest) {
            while open.last().is_some_and(|&top| top >= indent) {
                open.pop();
            }
            open.push(indent);
            Some((indent + 2, after.trim_start()))
        } else if heading(rest).is_some() {
            while open.last().is_some_and(|&top| top > indent) {
                open.pop();
            }
            // in the place of the block it follows
            let place = open.pop().unwrap_or(indent);
            open.push(place);
            Some((indent, rest))
        } else if drafts.is_empty() {
            open.push(indent);
            Some((indent, rest))
        } else {
            None
        };

        let text = match started {
            Some((column, text)) => {
                // markup does not reach past its block
                if let Some((_, opened)) = std::mem::take(&mut reading).markup {
                    return Err(Refusal::at(opened, Reason::UnclosedMarkup));
                }
                if drafts.len() == MAX_BLOCKS {
                    return Err(Refusal::at(number, Reason::TooManyBlocks));
                }
                if open.len() > MAX_DEPTH {
                    return Err(Refusal::at(number, Reason::TooDeep));
                }
                drafts.push(Draft { depth: open.len(), column, lines: Vec::new() });
                text
            }
            None => dedented(line, drafts.last().map_or(0, |draft| draft.column)),
        };
        let Some(draft) = drafts.last_mut() else { continue };
        // blank lines before it are not stored, so this can be the block's first line
        let first = draft.lines.iter().all(|line| line.trim().is_empty());
        draft.lines.push(text);
        let how = reading.read(text, first, number).map_err(|reason| Refusal::at(number, reason))?;
        if let Some((reason, _)) = acted_on(text, first).first().filter(|_| how != Line::Code) {
            return Err(Refusal::at(number, *reason));
        }
    }

    if let Some((_, opened)) = reading.fence {
        return Err(Refusal::at(opened, Reason::UnclosedFence));
    }
    if let Some((_, opened)) = reading.markup {
        return Err(Refusal::at(opened, Reason::UnclosedMarkup));
    }
    let mut blocks = drafts.into_iter().map(|draft| (draft.depth, draft.lines.join("\n").trim().to_owned())).peekable();
    Ok(nested(&mut blocks, 1))
}

/// The blocks at `depth` from the front of `blocks`, each with those under it.
fn nested(blocks: &mut std::iter::Peekable<impl Iterator<Item = (usize, String)>>, depth: usize) -> Vec<Block> {
    let mut siblings = Vec::new();
    while let Some((_, content)) = blocks.next_if(|(at, _)| *at == depth) {
        siblings.push(Block { content, children: nested(blocks, depth + 1) });
    }
    siblings
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The blocks as `depth: content`, in page order.
    fn outline(blocks: &[Block]) -> Vec<(usize, String)> {
        fn add(blocks: &[Block], depth: usize, out: &mut Vec<(usize, String)>) {
            for block in blocks {
                out.push((depth, block.content().to_owned()));
                add(block.children(), depth + 1, out);
            }
        }
        let mut out = Vec::new();
        add(blocks, 1, &mut out);
        out
    }

    fn parsed(text: &str) -> FileText {
        FileText::parse(text).unwrap_or_else(|refusal| panic!("{text:?} should parse: {refusal}"))
    }

    fn blocks(text: &str) -> Vec<(usize, String)> {
        outline(parsed(text).blocks())
    }

    fn expected(blocks: &[(usize, &str)]) -> Vec<(usize, String)> {
        blocks.iter().map(|(depth, content)| (*depth, (*content).to_owned())).collect()
    }

    fn properties(text: &str) -> Vec<(String, String)> {
        parsed(text).properties().iter().map(|p| (p.key().to_owned(), p.value().to_owned())).collect()
    }

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    fn refused(text: &str) -> (Option<usize>, Reason) {
        match FileText::parse(text) {
            Ok(parsed) => panic!("{text:?} should be refused, but parsed to {parsed:?}"),
            Err(refusal) => (refusal.line, refusal.reason),
        }
    }

    const UUID: &str = "12345678-9abc-4def-8123-456789abcdef";

    #[test]
    fn both_property_forms_give_the_same_properties() {
        let want = pairs(&[("description", "Alice wants [[project atlas]] notes, #short"), ("memory-type", "feedback")]);
        for text in [
            "description:: Alice wants [[project atlas]] notes, #short\nmemory-type::   feedback  \n\n- body",
            "---\ndescription: Alice wants [[project atlas]] notes, #short\nmemory-type:   feedback  \n---\n\n- body",
            "\n\n---\ndescription: Alice wants [[project atlas]] notes, #short\n\nmemory-type: feedback\n---  \n- body",
            "---\ndescription:: Alice wants [[project atlas]] notes, #short\nmemory-type::feedback\n---\n- body",
            "  description:: Alice wants [[project atlas]] notes, #short\n\nmemory-type:: feedback\n- body",
        ] {
            assert_eq!(properties(text), want, "{text:?}");
            assert_eq!(blocks(text), expected(&[(1, "body")]), "{text:?}");
        }
    }

    #[test]
    fn a_value_is_kept_as_written() {
        for (text, value) in [
            ("learned:: [[Jan 1st, 2025]]", "[[Jan 1st, 2025]]"),
            ("learned:: a :: b", "a :: b"),
            ("---\nlearned: a: b\n---", "a: b"),
            ("---\nlearned: \"Alice\"\n---", "\"Alice\""),
            ("learned:: #project", "#project"),
            ("learned:: ```", "```"),
        ] {
            assert_eq!(properties(text), pairs(&[("learned", value)]), "{text:?}");
        }
    }

    #[test]
    fn the_marker_may_be_repeated_as_true_and_is_not_kept() {
        assert_eq!(properties("agent-memory:: true\ndescription:: d"), pairs(&[("description", "d")]));
        assert_eq!(properties("---\nagent-memory: true\n---"), pairs(&[]));
        for value in ["false", "True", "\"true\"", "yes"] {
            assert_eq!(refused(&format!("agent-memory:: {value}")), (Some(1), Reason::MarkerValue), "{value}");
        }
    }

    #[test]
    fn a_text_of_properties_alone_has_no_block_and_an_empty_text_has_neither() {
        assert_eq!(blocks("description:: d\n\n"), expected(&[]));
        for text in ["", "\n\n", "   "] {
            assert_eq!(parsed(text), FileText { properties: vec![], blocks: vec![] });
        }
    }

    #[test]
    fn every_built_in_key_of_logseq_is_refused_and_the_list_is_pinned() {
        // logseq/og 1.0.0: property.cljs `hidden-built-in-properties`, `editable-built-in-properties`,
        // `editable-linkable-built-in-properties`, `editable-view-and-table-properties`, and srs.cljs's cards
        let source = "alias aliases tags title icon template template-including-parent public filters \
            exclude-from-graph-view logseq.query/nlp-date macro filetags logseq.color logseq.table.version \
            logseq.table.compact logseq.table.headers logseq.table.hover logseq.table.borders logseq.table.stripes \
            logseq.table.max-width id custom-id background-color background_color heading collapsed created-at \
            updated-at last-modified-at created_at last_modified_at query-table query-properties query-sort-by \
            query-sort-desc ls-type hl-type hl-page hl-stamp hl-color logseq.macro-name logseq.macro-arguments \
            logseq.order-list-type logseq.tldraw.page logseq.tldraw.shape todo doing now later done \
            card-last-interval card-repeats card-last-reviewed card-next-schedule card-ease-factor card-last-score";
        let mut source: Vec<&str> = source.split_whitespace().collect();
        let mut listed = BUILT_IN_KEYS.to_vec();
        source.sort_unstable();
        listed.sort_unstable();
        assert_eq!(listed, source);
        for key in ["alias", "title", "id", "template", "tags", "collapsed", "todo", "card-repeats"] {
            assert_eq!(refused(&format!("{key}:: x")), (Some(1), Reason::BuiltInKey), "{key}");
            assert_eq!(refused(&format!("---\n{key}: x\n---")), (Some(2), Reason::BuiltInKey), "{key}");
        }
    }

    #[test]
    fn a_property_block_is_refused_naming_the_line() {
        for (text, line, reason) in [
            ("description:: d\nDescription:: d", 2, Reason::PropertyKey),
            ("my_key:: v", 1, Reason::PropertyKey),
            ("a.b:: v", 1, Reason::PropertyKey),
            ("-key:: v", 1, Reason::PropertyKey),
            ("---\nmy key: v\n---", 2, Reason::PropertyKey),
            ("---\ndescription: d\n  more of it\n---", 3, Reason::NotAProperty),
            ("---\nlist:\n- a\n---", 2, Reason::EmptyValue),
            ("---\nlist: a\n- a\n---", 3, Reason::NotAProperty),
            ("---\njust text\n---", 2, Reason::NotAProperty),
            ("---\ndescription: d\n- body", 1, Reason::UnclosedProperties),
            ("---", 1, Reason::UnclosedProperties),
            ("description::", 1, Reason::EmptyValue),
            ("description::   \n- body", 1, Reason::EmptyValue),
            ("memory-type:: user\nmemory-type:: project", 2, Reason::RepeatedKey),
            ("agent-memory:: true\nagent-memory:: true", 2, Reason::RepeatedKey),
            ("---\nmemory-type: user\nmemory-type: user\n---", 3, Reason::RepeatedKey),
        ] {
            assert_eq!(refused(text), (Some(line), reason), "{text:?}");
        }
    }

    #[test]
    fn a_property_line_in_the_body_is_refused_in_every_place_logseq_reads_one() {
        for (text, line) in [
            ("- body\ndescription:: d", 2),
            ("body\n  description:: d", 2),
            ("- body\n- description:: d", 2),
            ("- ## description:: d", 1),
            ("## description:: d", 1),
            ("description:: d\ntext\nmore:: m", 3),
            ("---\ndescription: d\n---\nmemory-type:: user", 4),
            ("- a\n  id:: 12345678-9abc-4def-8123-456789abcdef", 2),
            ("- a\n  Note:: x", 2),
            ("- a\n  a.b:: x", 2),
            ("- a\n  key::", 2),
            ("- a\n  key::\tvalue", 2),
            ("- a\n  :PROPERTIES:", 2),
            ("- a\n  :properties:", 2),
            ("- a\n  #+title: x", 2),
            ("- a\n  :END:", 2),
            ("- #+title: x", 1),
        ] {
            assert_eq!(refused(text), (Some(line), Reason::PropertyLine), "{text:?}");
        }
    }

    #[test]
    fn what_only_looks_like_a_property_is_body_text() {
        for text in ["std::fmt is used", "a :: b", "see note:: here", "`a::` b", ":: x", "- uses std::fmt", "#+BEGIN alone"] {
            assert_eq!(properties(text), pairs(&[]), "{text:?}");
            assert_eq!(blocks(text).len(), 1, "{text:?}");
        }
    }

    #[test]
    fn a_bullet_starts_a_block_and_indentation_nests_it() {
        let text = "- a\n  - b\n    - c\n  - d\n- e\n      - f\n  - g";
        assert_eq!(blocks(text), expected(&[(1, "a"), (2, "b"), (3, "c"), (2, "d"), (1, "e"), (2, "f"), (2, "g")]));
        // tabs nest as LogSeq's own files write them
        assert_eq!(blocks("- a\n\t- b\n\t  more\n\t\t- c\n- d"), expected(&[(1, "a"), (2, "b\nmore"), (3, "c"), (1, "d")]));
        assert_eq!(blocks("  - a\n- b"), expected(&[(1, "a"), (1, "b")]));
        assert_eq!(blocks("Intro:\n- a\n- b"), expected(&[(1, "Intro:"), (1, "a"), (1, "b")]));
        assert_eq!(blocks("Intro:\n  - a"), expected(&[(1, "Intro:"), (2, "a")]));
        assert_eq!(blocks("-\n- \n-\ta\n-    b"), expected(&[(1, ""), (1, ""), (1, "a"), (1, "b")]));
        assert_eq!(blocks("- - a"), expected(&[(1, "- a")]));
    }

    #[test]
    fn other_lines_continue_a_block() {
        assert_eq!(blocks("- a\n  b\nc\n      d"), expected(&[(1, "a\nb\nc\n    d")]));
        assert_eq!(blocks("- a\n  - b\n  c"), expected(&[(1, "a"), (2, "b\nc")]));
        assert_eq!(blocks("Why: x\n\nHow: y"), expected(&[(1, "Why: x\n\nHow: y")]));
        // blank lines at the ends of a block are not stored, so they separate blocks and are not lines of one
        assert_eq!(blocks("\n- a\n\n- b\n\n\n"), expected(&[(1, "a"), (1, "b")]));
        assert_eq!(blocks("-\n  text"), expected(&[(1, "text")]));
        assert_eq!(blocks("- a  \n  b  "), expected(&[(1, "a  \nb")]));
        // lines that are not cut-shaped stay
        for line in ["-b", "#tag", "* b", "+ b", "1. b", "> - b", "---", "#!x", "-- b", "\u{a0}- b"] {
            assert_eq!(blocks(&format!("- a\n  {line}")), expected(&[(1, &format!("a\n{line}"))]), "{line:?}");
        }
    }

    #[test]
    fn a_line_logseq_would_cut_at_starts_a_new_block() {
        // every cut shape of the probe: `-` or a run of `#`, indented or not, before a space, a tab or the end
        for marker in ["#", "##", "###", "######", "#######"] {
            for line in [format!("{marker} h"), marker.to_owned(), format!("{marker}\th")] {
                for indent in ["", "  ", "\t"] {
                    let text = format!("a\n{indent}{line}\nafter");
                    let want = line.trim_end();
                    assert_eq!(blocks(&text), expected(&[(1, "a"), (1, &format!("{want}\nafter"))]), "{text:?}");
                }
            }
        }
        for line in ["- b", "-", "-\tb"] {
            let content = line[1..].trim();
            assert_eq!(blocks(&format!("a\n{line}")), expected(&[(1, "a"), (1, content)]), "{line:?}");
            assert_eq!(blocks(&format!("a\n    {line}")), expected(&[(1, "a"), (2, content)]), "{line:?}");
        }
        // line endings: LogSeq's parser ends a line at CR too
        for text in ["a\r\n- b", "a\r- b"] {
            assert_eq!(blocks(text), expected(&[(1, "a"), (1, "b")]), "{text:?}");
        }
        assert_eq!(blocks("a\r\nb\r\n"), expected(&[(1, "a\nb")]));
    }

    #[test]
    fn a_heading_is_the_sibling_of_the_deepest_block_indented_no_more_than_it() {
        assert_eq!(blocks("- a\n  ## h\n  more"), expected(&[(1, "a"), (1, "## h\nmore")]));
        assert_eq!(blocks("- a\n  - b\n## h"), expected(&[(1, "a"), (2, "b"), (1, "## h")]));
        assert_eq!(blocks("- a\n  - b\n    ## h"), expected(&[(1, "a"), (2, "b"), (2, "## h")]));
        assert_eq!(blocks("- a\n  ## h\n  - b"), expected(&[(1, "a"), (1, "## h"), (2, "b")]));
        assert_eq!(blocks("## h\ntext\n- a"), expected(&[(1, "## h\ntext"), (1, "a")]));
        assert_eq!(blocks("- ## h"), expected(&[(1, "## h")]));
    }

    #[test]
    fn a_code_fence_stays_whole() {
        for fence in ["```", "~~~", "````"] {
            let text = format!("- a\n  {fence}rust\n  - not a block\n  # nor this\n\n  key:: v\n  {{{{x}}}} (({UUID}))\n  SCHEDULED: <2025-01-01 Wed>\n  {fence}\n- b");
            let code = format!("a\n{fence}rust\n- not a block\n# nor this\n\nkey:: v\n{{{{x}}}} (({UUID}))\nSCHEDULED: <2025-01-01 Wed>\n{fence}");
            assert_eq!(blocks(&text), expected(&[(1, &code), (1, "b")]), "{text:?}");
        }
        // the fence may open on the bullet line, after a heading marker, and hold code indented further than the block
        assert_eq!(blocks("- ```\n  - x\n      y\n  ```"), expected(&[(1, "```\n- x\n    y\n```")]));
        assert_eq!(blocks("- ## ```\n  - x\n  ```"), expected(&[(1, "## ```\n- x\n```")]));
        // a line indented less than the block stays in the fence
        assert_eq!(blocks("- a\n  ```\n- x\n  ```"), expected(&[(1, "a\n```\n- x\n```")]));
        // a longer closing fence closes a shorter one
        assert_eq!(blocks("```\n- x\n````\n- b"), expected(&[(1, "```\n- x\n````"), (1, "b")]));
    }

    #[test]
    fn an_unclosed_fence_is_refused_naming_the_line_that_opens_it() {
        for (text, line) in [("```", 1), ("a\n```\n- b", 2), ("- a\n- ~~~\n  code", 2), ("```\n```\n```", 3), ("## ```", 1)] {
            assert_eq!(refused(text), (Some(line), Reason::UnclosedFence), "{text:?}");
        }
    }

    #[test]
    fn a_fence_that_logseq_closes_at_another_fence_line_is_refused() {
        // LogSeq's parser closes a fence at any line that starts with ``` or ~~~, so these would not stay whole
        for (text, line) in [("```\n~~~\n```", 2), ("~~~\n```\n~~~", 2), ("````\n```\n````", 2), ("```\n```rust\n```", 2)] {
            assert_eq!(refused(text), (Some(line), Reason::FenceClosedByAnother), "{text:?}");
        }
    }

    #[test]
    fn markup_that_takes_lines_closes_within_its_block_and_holds_no_fence() {
        // each of these, unrefused, lost the `- x` below the fence on the fixture instance, or merged two blocks on re-read
        for (text, line) in [
            ("$$\n```\n$$\n- x\n```", 2),
            ("<div>\n```\n</div>\n- x\n```", 2),
            ("#+BEGIN_SRC\n```\n#+END_SRC\n- x\n```", 2),
            ("#+BEGIN_EXAMPLE\n```\n#+END_EXAMPLE\n- x\n```", 2),
            ("<!--\n```\n-->\n- x\n```", 2),
            ("\\begin{equation}\n```\n\\end{equation}\n- x\n```", 2),
            ("- a\n  $$\n  - b\n  $$", 2),
            ("- a\n  #+BEGIN_QUOTE\n  - q\n  #+END_QUOTE", 2),
            ("#+begin_quote\nq\n- b", 1),
            ("- ## <div>\n  text", 1),
            ("<div><div>\n</div>", 1),
            ("<br>", 1),
            ("<img src=x>\n- b", 1),
            ("a\n<!DOCTYPE html", 2),
        ] {
            assert_eq!(refused(text), (Some(line), Reason::UnclosedMarkup), "{text:?}");
        }
        for text in [
            "#+BEGIN_QUOTE\nq\n#+END_QUOTE",
            "$$x^2$$",
            "$$\nx^2\n$$",
            "\\begin{equation}\nx\n\\end{equation}",
            "<!-- a note -->",
            "<div>a <div>b</div></div>",
            "<br />",
            "<br/>",
            "<kbd>x</kbd> to quit",
            "<https://example.com>",
            "<T> is the type",
            "a <div> mid-line, and $$ mid-line",
            "```\n$$\n<div>\n```",
        ] {
            assert_eq!(blocks(text), expected(&[(1, text)]), "{text:?}");
        }
    }

    #[test]
    fn what_follows_closed_markup_on_its_line_is_plain_text_or_nothing() {
        // LogSeq reads the rest of the line as a new line: each of these lost the `- x` on the fixture instance
        for (text, line) in [
            ("<br /> - x", 1),
            ("<img/> - x", 1),
            ("$$a$$ - x", 1),
            ("$$a$$- x", 1),
            ("$$\na\n$$ - x", 3),
            ("<!-- a --> - x", 1),
            ("<!--\n--> # x", 2),
            ("<!x\n  > ```", 2),
            ("<? a ?> - x", 1),
            ("<span>a</span> - x", 1),
            ("<div>\n</div> - x", 2),
            ("\\begin{a}x\\end{a} - x", 1),
            ("[:div] - x", 1),
            ("t\n[:div x] ## x", 2),
            ("## <br /> - x", 1),
            ("[#A] <br /> - x", 1),
        ] {
            assert_eq!(refused(text), (Some(line), Reason::AfterMarkup), "{text:?}");
        }
        for text in ["<kbd>x</kbd> to quit", "$$a$$, then", "<!-- a -->  ", "<br />\ntext", "[:div \"a\" [:b]]", "* <br /> - x", "`a` <br /> - x"] {
            assert_eq!(blocks(text), expected(&[(1, text.trim_end())]), "{text:?}");
        }
        assert_eq!(refused("[:div\nx"), (Some(1), Reason::UnclosedMarkup));
    }

    #[test]
    fn a_fence_right_after_a_quote_or_a_footnote_is_refused() {
        // LogSeq takes the lines after `>` or `[^1]:` as theirs, and cut the `- x` inside such a fence
        for (text, line) in [("> q\n```\n- x\n```", 2), ("[^1]: foot\n```\n- x\n```", 2), ("a\n> q\nmore\n```\n```", 4)] {
            assert_eq!(refused(text), (Some(line), Reason::FenceAfterQuote), "{text:?}");
        }
        for text in ["> q\n\n```\n- x\n```", "[^1]: foot\n\n```\n- x\n```", "```\n> q\n```\n```\nx\n```"] {
            assert_eq!(blocks(text), expected(&[(1, text)]), "{text:?}");
        }
    }

    #[test]
    fn a_fence_after_a_list_in_one_block_protects_nothing_that_logseq_cuts() {
        // LogSeq reads the fence as part of the list item: each of these lost the `- y` on the fixture instance
        for (text, line) in [
            ("x\n+ p\n```\n- y\n```", 4),
            ("x\n* p\n\nz\n\n```\n- y\n```", 7),
            ("x\n10. p\n~~~\n  -\n~~~", 4),
            ("- ## h\n  * [x] p\n  ```\n  - y\n  ```", 4),
        ] {
            assert_eq!(refused(text), (Some(line), Reason::FenceAfterList), "{text:?}");
        }
        // what LogSeq acts on is no safer there
        assert_eq!(refused("x\n+ p\n```\n{{y}}\n```"), (Some(4), Reason::Macro));
        // a fence with none of that, a list in the title or in a fence, and lines that only look like list items are fine
        for text in [
            "Steps:\n1. build\n2. test\n```\n# a comment\ncargo test\n```",
            "+ p\n```\n- y\n```",
            "x\n```\n* p\n```\n```\n- y\n```",
            "x\n+p\n1) p\n```\n- y\n```",
        ] {
            let text_in_a_block = text.replace('\n', "\n  ");
            assert_eq!(blocks(&format!("- {text_in_a_block}")), expected(&[(1, text)]), "{text:?}");
        }
        assert_eq!(split_line("x\n+ p\n```\n- y\n```"), Some(4));
        assert_eq!(split_line("x\n+ p\n```\n# y\n```"), None);
    }

    #[test]
    fn a_definition_line_under_another_line_is_refused() {
        // LogSeq reads it as a definition list, and on re-read took the blocks after it into this one
        for (text, line) in [("a\nx\n: def", 3), ("a\n: def", 2), ("- a\n  x\n   :\tdef", 3), ("a\n```\n```\n: def", 4), ("term\n: def\n- b", 2)] {
            assert_eq!(refused(text), (Some(line), Reason::Definition), "{text:?}");
        }
        for text in [": x", "a\n\n: def", "a\nx\n:def", "a\nx\n::def", "```\nx\n: def\n```", "- : x"] {
            assert_eq!(blocks(text).len(), 1, "{text:?}");
        }
    }

    #[test]
    fn what_the_app_acts_on_is_refused_outside_a_fence_naming_the_line() {
        let reference = format!("(({UUID}))");
        let upper = format!("(({}))", UUID.to_uppercase());
        for (line, reason) in [
            (reference.as_str(), Reason::BlockReference),
            (upper.as_str(), Reason::BlockReference),
            (&format!("see [this](({reference})) "), Reason::BlockReference),
            (&format!("`{reference}`"), Reason::BlockReference),
            (&format!("(( {UUID} ))"), Reason::BlockReference),
            ("{{embed [[project atlas]]}}", Reason::Macro),
            ("x {{query (todo now)}} y", Reason::Macro),
            ("{{renderer :linkpreview}}", Reason::Macro),
            ("{{{macro}}}", Reason::Macro),
            ("`{{x}}`", Reason::Macro),
            ("#+BEGIN_QUERY", Reason::Query),
            ("> #+begin_query", Reason::Query),
            ("SCHEDULED: <2025-01-01 Wed>", Reason::Schedule),
            ("DEADLINE: <2025-01-01 Wed>", Reason::Schedule),
            ("SCHEDULED:", Reason::Schedule),
            ("due deadline: <2025-01-01 Wed>", Reason::Schedule),
            ("x Scheduled: [2025-01-01 Wed]", Reason::Schedule),
        ] {
            assert_eq!(refused(&format!("- a\n  {line}")), (Some(2), reason), "continuation {line:?}");
            assert_eq!(refused(&format!("- {line}")), (Some(1), reason), "bullet {line:?}");
            assert_eq!(refused(&format!("```\n```\n{line}")), (Some(3), reason), "after a fence {line:?}");
            assert_eq!(parsed(&format!("```\n{line}\n```")).blocks().len(), 1, "fenced {line:?}");
        }
        for reason_and_value in [(&reference[..], Reason::BlockReference), ("{{x}}", Reason::Macro)] {
            let (value, reason) = reason_and_value;
            assert_eq!(refused(&format!("description:: {value}")), (Some(1), reason), "{value}");
            assert_eq!(refused(&format!("---\ndescription: {value}\n---")), (Some(2), reason), "{value}");
        }
    }

    #[test]
    fn what_only_resembles_those_is_text() {
        for line in [
            "((not a uuid))", "f((x))", "(( ))", "{x}", "{{ unclosed", "}} {{", "Scheduled: Friday", "Deadline: [[Jan 1st, 2025]]",
            "the SCHEDULED: keyword", "#+BEGIN_ alone", "TODOs are tracked", "todo: x", "Now what", "a TODO later",
        ] {
            assert_eq!(blocks(&format!("- {line}")), expected(&[(1, line)]), "{line:?}");
        }
    }

    #[test]
    fn a_task_marker_at_the_start_of_a_block_is_refused() {
        for marker in ["TODO", "DOING", "DONE", "NOW", "LATER", "WAITING", "WAIT", "CANCELED", "CANCELLED", "STARTED", "IN-PROGRESS"] {
            for (text, line) in [
                (format!("- {marker} call Bob"), 1),
                (format!("- {marker}"), 1),
                (format!("{marker} call Bob"), 1),
                (format!("- a\n## {marker} call Bob"), 2),
                (format!("- ## {marker} x"), 1),
                (format!("-\n\n  {marker} x"), 3),
            ] {
                assert_eq!(refused(&text), (Some(line), Reason::TaskMarker), "{text:?}");
            }
            // only the start of a block makes a task
            assert_eq!(blocks(&format!("- a\n  {marker} x")), expected(&[(1, &format!("a\n{marker} x"))]));
        }
    }

    #[test]
    fn the_size_caps_are_exact() {
        let line = "a".repeat(MAX_LINE_CHARS);
        assert_eq!(blocks(&line).len(), 1);
        assert_eq!(refused(&format!("x\n{line}a")), (Some(2), Reason::LineTooLong));

        // characters, not bytes
        let full = format!("{}\n", "é".repeat(999)).repeat(MAX_TEXT_CHARS / 1_000);
        assert_eq!(full.chars().count(), MAX_TEXT_CHARS);
        assert!(FileText::parse(&full).is_ok());
        assert_eq!(refused(&format!("{full}a")), (None, Reason::TooManyChars));

        let most = "- a\n".repeat(MAX_BLOCKS);
        assert_eq!(blocks(&most).len(), MAX_BLOCKS);
        assert_eq!(refused(&format!("{most}- b")), (Some(MAX_BLOCKS + 1), Reason::TooManyBlocks));

        let nest = |depth: usize| (0..depth).map(|level| format!("{}- a\n", "  ".repeat(level))).collect::<String>();
        assert_eq!(blocks(&nest(MAX_DEPTH)).last(), Some(&(MAX_DEPTH, "a".to_owned())));
        assert_eq!(refused(&nest(MAX_DEPTH + 1)), (Some(MAX_DEPTH + 1), Reason::TooDeep));
    }

    #[test]
    fn no_line_of_an_accepted_text_is_lost() {
        let text = "description:: d\n\nIntro of the note\nsecond line\n- alpha\n    - beta\n      gamma\n  ## Delta\n  epsilon\n\n\
            \t- zeta\n```\n- eta\n# theta\n\n  iota\n```\n-\n- kappa\n-b lambda\n#mu\n* nu\n1. xi\n> - omicron\n---\npi";
        let body: Vec<&str> = text.lines().skip(1).filter(|line| !line.trim().is_empty()).collect();
        let stored: Vec<String> = blocks(text).iter().flat_map(|(_, content)| content.lines().map(str::to_owned).collect::<Vec<_>>()).collect();
        let mut rest = stored.iter();
        for line in body {
            // a stored line lacks only its indentation and, when it starts a block, the `-`
            let whole = line.trim();
            let unmarked = whole.strip_prefix('-').filter(|after| after.is_empty() || after.starts_with(' ')).map(str::trim);
            if unmarked != Some("") {
                assert!(rest.any(|kept| kept.trim() == whole || Some(kept.trim()) == unmarked), "{line:?} is in no block, in order: {stored:?}");
            }
        }
        for (_, content) in blocks(text) {
            assert_eq!(split_line(&content), None, "{content:?}");
            assert_eq!(findings(&content), vec![], "{content:?}");
        }
    }

    #[test]
    fn a_refusal_says_the_line_and_the_reason_and_none_of_the_text() {
        let refusal = FileText::parse("- a\n- TODO Alice's secret").unwrap_err();
        assert_eq!(
            refusal.to_string(),
            "line 2: a block that starts with a task marker (TODO, DONE and so on) becomes a task; start it with another word"
        );
        let refusal = FileText::parse(&"a ".repeat(MAX_TEXT_CHARS)).unwrap_err();
        assert_eq!(refusal.to_string(), "the text has more than 16000 characters");
    }

    #[test]
    fn the_limits_in_the_messages_are_the_limits_applied() {
        for (reason, limit) in [
            (Reason::TooManyChars, MAX_TEXT_CHARS),
            (Reason::TooManyBlocks, MAX_BLOCKS),
            (Reason::TooDeep, MAX_DEPTH),
            (Reason::LineTooLong, MAX_LINE_CHARS),
        ] {
            let message = Refusal { line: None, reason }.to_string();
            assert!(message.contains(&limit.to_string()), "{message}");
        }
    }

    #[test]
    fn added_blocks_hold_no_property() {
        assert_eq!(outline(&parse_blocks("- a\n  - b").unwrap()), expected(&[(1, "a"), (2, "b")]));
        for text in ["description:: d\n- a", "agent-memory:: true"] {
            let refusal = parse_blocks(text).unwrap_err();
            assert_eq!(refusal.reason, Reason::PropertyLine, "{text:?}");
        }
        // a rule at the top is text, not the start of a property block
        assert_eq!(outline(&parse_blocks("---\nafter").unwrap()), expected(&[(1, "---\nafter")]));
    }

    #[test]
    fn findings_name_each_thing_a_block_holds_that_logseq_acts_on() {
        let content = format!("TODO x {{{{a}}}} (({UUID}))\nkey:: v\n```\n{{{{fenced}}}}\n```\n{{{{b}}}} {{{{c}}}}");
        let found: Vec<(usize, Reason, &str)> = findings(&content).iter().map(|f| (f.line, f.reason, f.text)).collect();
        assert_eq!(
            found,
            [
                (1, Reason::TaskMarker, "TODO"),
                (1, Reason::Macro, "{{a}}"),
                (1, Reason::BlockReference, &format!("(({UUID}))")[..]),
                (2, Reason::PropertyLine, "key:: v"),
                (6, Reason::Macro, "{{b}}"),
                (6, Reason::Macro, "{{c}}"),
            ]
        );
        assert_eq!(findings("a\n```\nb"), vec![Finding { line: 2, reason: Reason::UnclosedFence, text: "```" }]);
        assert_eq!(findings("plain\n\ntext"), vec![]);
        assert_eq!(findings("a\n$$\nb"), vec![Finding { line: 2, reason: Reason::UnclosedMarkup, text: "$$" }]);
        assert_eq!(findings("> q\n```"), vec![Finding { line: 2, reason: Reason::FenceAfterQuote, text: "```" }]);
    }

    #[test]
    fn a_block_would_split_at_a_later_cut_shaped_line_outside_a_closed_fence() {
        assert_eq!(split_line("a\nb\n- c"), Some(3));
        assert_eq!(split_line("a\r\n  ## c"), Some(2));
        assert_eq!(split_line("a\n```\n- c"), Some(3));
        assert_eq!(split_line("a\n```\nx\n~~~\n- c"), Some(5));
        assert_eq!(split_line("$$\n```\n$$\n- c\n```"), Some(4));
        assert_eq!(split_line("> q\n```\n- c\n```"), Some(3));
        for content in ["- first", "## first\ntext", "a\n```\n- c\n```", "a\n~~~\n# c\n~~~", "```\n- c\n```", "a\n-b\n#tag\n> - d", ""] {
            assert_eq!(split_line(content), None, "{content:?}");
        }
    }
}
