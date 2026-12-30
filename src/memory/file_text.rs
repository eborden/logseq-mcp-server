//! `file_text` and `insert_text` (ADR-0047 point 4): text parsed into page properties and blocks that LogSeq stores
//! as written, or refused. Pure: nothing here calls LogSeq.
//!
//! What is accepted is a narrow subset, and everything else is refused: LogSeq drops what it cuts without an error, so
//! a list of things to refuse is never long enough. Widen it only on evidence from the fixture instance.
//!
//! - **Characters.** Spaces, tabs, newlines and visible characters. No other space or control character, CR included.
//! - **Outline.** A `- ` line starts a block and its indentation nests it (a tab counts as two spaces). A heading line
//!   (`## x`) also starts one, the sibling of the deepest block indented no more than it. Every other line continues
//!   the block before it. Blank lines at either end of a block are not stored.
//! - **A line** is plain text, a heading (on a block's first line), a simple list item (`* `, `+ `, `1. `) or part of a
//!   code fence. Text starts with a letter, digit, non-ASCII character, link, tag, bracket, quote or inline formatting.
//! - **Code fences** hold anything but the lines LogSeq takes out of one (`id::`, `custom_id::`, `:id:`,
//!   `:custom_id:` and a `:PROPERTIES:` to `:END:` drawer). They open with a language word at most, close with their own fence, and do not
//!   follow a list item in their block.
//! - **Refused outside a fence**, wherever it sits: `{{`, `((`, `#+`, `$$`, `\begin`, `\[`, `\(`, `[#`, `[^`, `[:`,
//!   an HTML tag, and a schedule. Also property lines and, at the start of a block, task markers.

use std::fmt;

/// The most characters a text holds. A memory is one fact, and `view` holds 30,000 characters a call.
pub const MAX_TEXT_CHARS: usize = 16_000;
/// The most blocks a text holds, which is also the most one write call carries.
pub const MAX_BLOCKS: usize = 200;
/// The deepest a block nests, a top-level block being at depth 1.
pub const MAX_DEPTH: usize = 8;
/// The most characters a line holds.
pub const MAX_LINE_CHARS: usize = 2_000;
/// The most properties a text gives, `agent-memory` aside: LogSeq makes a page for each new key (ADR-0046 point 2).
pub const MAX_PROPERTIES: usize = 20;

/// The property a memory carries. `create` writes it, so [`FileText::properties`] does not hold it.
pub(super) const MARKER_KEY: &str = "agent-memory";

/// The blanks of a line, which are also all the white space a content may hold besides its newlines.
const BLANKS: [char; 2] = [' ', '\t'];

/// What is trimmed from the ends of a block's content.
pub(super) const PADDING: [char; 3] = [' ', '\t', '\n'];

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

/// What LogSeq reads as more than text wherever it sits in a line.
const MARKUP: [(&str, Reason); 10] = [
    ("{{", Reason::Macro),
    ("((", Reason::BlockReference),
    ("#+", Reason::Directive),
    ("$$", Reason::Latex),
    ("\\begin", Reason::Latex),
    ("\\[", Reason::Latex),
    ("\\(", Reason::Latex),
    ("[#", Reason::Priority),
    ("[^", Reason::Footnote),
    ("[:", Reason::Hiccup),
];

/// Why a text was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    TooManyChars,
    TooManyBlocks,
    TooDeep,
    LineTooLong,
    TooManyProperties,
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
    /// A space or control character other than a space, a tab and a newline
    Character,
    /// A content that starts or ends with a blank, which LogSeq drops
    Padded,
    /// A later line of a block that LogSeq would split off into its own
    Cut,
    /// A line that starts with something outside the subset
    LineStart,
    /// A property line in the body
    PropertyLine,
    TaskMarker,
    Schedule,
    /// A fence line that would not open or close a fence as it looks
    Fence,
    UnclosedFence,
    /// A line LogSeq takes out of a code fence when it stores the block
    DroppedFromFence,
    Macro,
    BlockReference,
    Directive,
    Latex,
    Priority,
    Footnote,
    Hiccup,
    Html,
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
            Reason::TooManyProperties => return write!(f, "a memory holds at most {MAX_PROPERTIES} properties"),
            Reason::UnclosedProperties => "the properties that open with --- are not closed by a --- line",
            Reason::NotAProperty => "between the --- lines every line is \"key: value\", on one line",
            Reason::PropertyKey => "a property key is lowercase letters, digits and -, and starts with a letter or digit",
            Reason::BuiltInKey => "LogSeq uses this property key itself; use another key",
            Reason::EmptyValue => "a property needs a value on its own line",
            Reason::RepeatedKey => "the same property key is given twice",
            Reason::MarkerValue => "agent-memory may only be true",
            Reason::Character => {
                "only spaces, tabs, newlines and visible characters are stored; remove the control character (a CR too) \
                 or unusual space"
            }
            Reason::Padded => "a block does not start or end with a space, tab or newline",
            Reason::Cut => "LogSeq splits a block at a later line that starts with - or #",
            Reason::LineStart => {
                "a line starts with text, a link, a tag, inline formatting, a list mark (* + 1.) or, on a block's first \
                 line, a heading; put anything else in a code fence"
            }
            Reason::PropertyLine => "a key:: value line is a property; properties go at the top of a new memory",
            Reason::TaskMarker => "a block that starts with a task marker (TODO, DONE and so on) becomes a task",
            Reason::Schedule => "SCHEDULED: and DEADLINE: schedule the block; write the date another way",
            Reason::Fence => {
                "a code fence opens with ``` or ~~~ and at most a language word, closes with its own fence line, and \
                 does not follow a list item in the same block"
            }
            Reason::UnclosedFence => "this code fence is not closed",
            Reason::DroppedFromFence => {
                "LogSeq removes an id::, custom_id::, :id: or :custom_id: line, or a :PROPERTIES: to :END: drawer, from a \
                 code fence; write it another way"
            }
            Reason::Macro => "{{ starts a macro; put it in a code fence",
            Reason::BlockReference => "(( starts a block reference; put it in a code fence",
            Reason::Directive => "#+ starts a directive or a query; put it in a code fence",
            Reason::Latex => "LaTeX ($$, \\begin, \\[, \\() is not accepted; put it in a code fence",
            Reason::Priority => "[# starts a priority; put it in a code fence",
            Reason::Footnote => "footnotes ([^) are not accepted; put it in a code fence",
            Reason::Hiccup => "[: starts a hiccup form; put it in a code fence",
            Reason::Html => "HTML is not accepted (< before a letter, /, ! or ?); put it in a code fence",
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

/// Why a block's content would not be stored as it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finding<'a> {
    /// The line of the content it is on, counted from 1
    pub line: usize,
    pub reason: Reason,
    /// That line, or all from it on for an unclosed fence, so that an edit's change there shows as a new finding
    pub text: &'a str,
}

/// Everything in `content`, the exact string that would be sent, that LogSeq would not store as written, including where
/// it would split the block ([`Reason::Cut`]). The parser refuses any of it. An edit compares these before and after,
/// so it refuses only what it adds. A property line is one of them: the first block of a page holds the page's
/// properties there.
///
/// After the first line that has a finding, no fence is taken to protect its lines, so that a fence added after markup
/// a block already holds cannot hide a split. A line LogSeq takes out of a fence ([`Reason::DroppedFromFence`]) is not
/// such a line: the fence stands without it.
pub fn findings(content: &str) -> Vec<Finding<'_>> {
    let mut found = Vec::new();
    if content.trim_matches(PADDING) != content {
        found.push(Finding { line: 1, reason: Reason::Padded, text: content });
    }
    // the open fence: its run, its line and where that line starts
    let mut fence: Option<(&str, usize, usize)> = None;
    // a later fence protects nothing: after a list item LogSeq does not read one, and after a finding it may not
    let mut spoiled = false;
    let mut at = 0;
    // the last line that closes a drawer
    let drawer_end = content.split('\n').enumerate().filter(|(_, line)| line.trim_matches(BLANKS).eq_ignore_ascii_case(":end:")).last();
    for (index, line) in content.split('\n').enumerate() {
        let open = fence.map(|(run, ..)| run);
        let mut now = open;
        let reason = if line.chars().any(unusual) {
            Some(Reason::Character)
        } else {
            judge(line, index == 0, &mut now, &mut spoiled, drawer_end.is_some_and(|(end, _)| end > index))
        };
        if reason.is_some_and(|reason| reason != Reason::DroppedFromFence) {
            (now, spoiled) = (None, true);
        }
        found.extend(reason.map(|reason| Finding { line: index + 1, reason, text: line }));
        if now != open {
            fence = now.map(|run| (run, index + 1, at));
        }
        at += line.len() + 1;
    }
    if let Some((_, line, at)) = fence {
        found.push(Finding { line, reason: Reason::UnclosedFence, text: &content[at..] });
    }
    found
}

/// Why one line of a block is refused, `fence` being the one the lines before it leave open, `spoiled` whether they
/// leave a later fence protecting nothing and `drawer_ends` whether an `:END:` line follows.
fn judge<'a>(line: &'a str, first: bool, fence: &mut Option<&'a str>, spoiled: &mut bool, drawer_ends: bool) -> Option<Reason> {
    let rest = line.trim_start_matches(BLANKS);
    if let Some(run) = *fence {
        if dropped_from_fence(rest, drawer_ends) {
            return Some(Reason::DroppedFromFence);
        }
        // LogSeq closes a fence at any fence line, so another than its own would not keep it whole
        fence_run(rest)?;
        *fence = None;
        let own = rest.trim_end_matches(BLANKS);
        let closes = own.starts_with(run) && own.trim_start_matches(&run[..1]).is_empty();
        return (!closes).then_some(Reason::Fence);
    }
    if rest.is_empty() {
        return None;
    }
    if !first && (bullet(rest).is_some() || hashed(rest)) {
        return Some(Reason::Cut);
    }
    if let Some(run) = fence_run(rest) {
        let language = rest[run.len()..].trim_matches(BLANKS);
        if *spoiled || !language.chars().all(|c| c.is_ascii_alphanumeric() || "+-_.#".contains(c)) {
            return Some(Reason::Fence);
        }
        *fence = Some(run);
        return None;
    }
    // one mark may come before the text: a heading's on the first line, or a list item's
    let text = match heading(rest).filter(|_| first) {
        Some(title) => title,
        None => match list_item(rest) {
            Some(item) => {
                *spoiled = true;
                item
            }
            None => rest,
        },
    };
    let word = text.split(BLANKS).next().unwrap_or(text);
    if fence_run(text).is_some() {
        Some(Reason::Fence)
    } else if !starts_text(text) {
        Some(Reason::LineStart)
    } else if word.ends_with("::") {
        Some(Reason::PropertyLine)
    } else if first && TASK_MARKERS.contains(&word) {
        Some(Reason::TaskMarker)
    } else {
        inline(line)
    }
}

/// Whether LogSeq takes a line of a code fence, given without its indentation, out of the block it stores, in any case:
/// an `id::` or `custom_id::` line, their drawer forms, and the opening of a `:PROPERTIES:` drawer that an `:END:` line
/// closes (`drawer_ends`), which it rewrites as property lines (probed on the fixture, #935).
fn dropped_from_fence(rest: &str, drawer_ends: bool) -> bool {
    let lower = rest.trim_end_matches(BLANKS).to_ascii_lowercase();
    ["id::", "custom_id::", ":id:", ":custom_id:"].iter().any(|start| lower.starts_with(start))
        || (drawer_ends && lower == ":properties:")
}

/// Why something in a line or a property value is refused wherever it sits.
pub(super) fn inline(line: &str) -> Option<Reason> {
    if let Some((_, reason)) = MARKUP.iter().find(|(mark, _)| line.contains(mark)) {
        return Some(*reason);
    }
    let tag = |after: &str| after.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'));
    if line.split('<').skip(1).any(tag) {
        return Some(Reason::Html);
    }
    // LogSeq schedules on a line that starts with the word, or mid-line, in any case, when a date follows
    let start = line.trim_start_matches(BLANKS);
    let lower = line.to_ascii_lowercase();
    let date = |after: &str| {
        let date = after.trim_start_matches(BLANKS).strip_prefix(['<', '[']);
        date.is_some_and(|date| date.starts_with(|c: char| c.is_ascii_digit()))
    };
    let dated = |word| lower.split(word).skip(1).any(date);
    (start.starts_with("SCHEDULED:") || start.starts_with("DEADLINE:") || dated("scheduled:") || dated("deadline:"))
        .then_some(Reason::Schedule)
}

/// Whether the character is a space or control character that is not stored as it looks.
pub(super) fn unusual(c: char) -> bool {
    let invisible = matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    !BLANKS.contains(&c) && (c.is_whitespace() || c.is_control() || invisible)
}

/// Whether the text of a line starts in a way that is only text.
fn starts_text(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else { return false };
    let second = chars.next();
    let followed = second.is_some_and(|c| !BLANKS.contains(&c));
    match first {
        '(' | '"' | '\'' | '[' | '`' | '.' | '/' | '@' | '$' => true,
        // a tag
        '#' => second.is_some_and(|c| c.is_alphanumeric() || !c.is_ascii() || c == '['),
        '*' => followed && !text.starts_with("***"),
        '_' => followed && !text.starts_with("___"),
        '~' => followed,
        '!' => second == Some('['),
        '^' => second == Some('^'),
        '=' => second == Some('=') && !text.starts_with("==="),
        _ => first.is_alphanumeric() || !first.is_ascii(),
    }
}

/// Whether what follows a `-` or a run of `#` makes it a marker: a blank, or nothing.
fn ends_marker(after: &str) -> bool {
    after.is_empty() || after.starts_with(BLANKS)
}

/// What follows the `-` of a bullet line, given the line without its indentation.
fn bullet(rest: &str) -> Option<&str> {
    rest.strip_prefix('-').filter(|after| ends_marker(after))
}

/// Whether the line, without its indentation, starts with a run of `#` that LogSeq splits a block at.
fn hashed(rest: &str) -> bool {
    let after = rest.trim_start_matches('#');
    after.len() < rest.len() && ends_marker(after)
}

/// The title of a heading line, `#` to `######`.
fn heading(rest: &str) -> Option<&str> {
    let after = rest.trim_start_matches('#');
    let level = rest.len() - after.len();
    ((1..=6).contains(&level) && after.starts_with(BLANKS)).then(|| after.trim_start_matches(BLANKS))
}

/// The text of a `* `, `+ ` or `1. ` list item.
fn list_item(rest: &str) -> Option<&str> {
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let after = if digits > 0 { rest[digits..].strip_prefix('.') } else { rest.strip_prefix(['*', '+']) }?;
    after.starts_with(BLANKS).then(|| after.trim_start_matches(BLANKS))
}

/// The backticks or tildes a fence line starts with.
pub(super) fn fence_run(text: &str) -> Option<&str> {
    let fence = text.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = text.len() - text.trim_start_matches(fence).len();
    (length >= 3).then(|| &text[..length])
}

/// The lines of a text within the size caps.
fn bounded_lines(text: &str) -> Result<Vec<&str>, Refusal> {
    if text.chars().nth(MAX_TEXT_CHARS).is_some() {
        return Err(Refusal { line: None, reason: Reason::TooManyChars });
    }
    let lines: Vec<&str> = text.split('\n').collect();
    match lines.iter().position(|line| line.chars().nth(MAX_LINE_CHARS).is_some()) {
        Some(index) => Err(Refusal::at(index + 1, Reason::LineTooLong)),
        None => Ok(lines),
    }
}

/// The columns a blank counts for.
fn columns(blank: char) -> usize {
    if blank == '\t' { 2 } else { 1 }
}

/// `line` without up to `column` columns of its indentation.
fn dedented(line: &str, column: usize) -> &str {
    let mut width = 0;
    let end = line.char_indices().find(|&(_, c)| {
        width += columns(c);
        !BLANKS.contains(&c) || width > column
    });
    end.map_or("", |(at, _)| &line[at..])
}

/// The key and the value of a `key:: value` line: a key with no blank and no colon, `::`, then a blank or nothing.
pub(super) fn property_line(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim_start_matches(BLANKS);
    let (key, after) = rest.split_at(rest.find([':', ' ', '\t'])?);
    let value = after.strip_prefix("::").filter(|value| ends_marker(value))?;
    (!key.is_empty()).then(|| (key, value.trim_matches(BLANKS)))
}

/// The properties a text opens with, in either form, and the index of the line the body starts at.
fn read_properties(lines: &[&str]) -> Result<(Vec<Property>, usize), Refusal> {
    let mut properties = Properties::default();
    let blank = |line: &str| line.trim_matches(BLANKS).is_empty();
    let Some(first) = lines.iter().position(|line| !blank(line)) else {
        return Ok((Vec::new(), lines.len()));
    };
    let is_rule = |line: &str| line.trim_end_matches(BLANKS) == "---";

    let body = if is_rule(lines[first]) {
        let close = lines[first + 1..].iter().position(|line| is_rule(line)).map(|at| first + 1 + at);
        let close = close.ok_or(Refusal::at(first + 1, Reason::UnclosedProperties))?;
        for (index, line) in lines.iter().enumerate().take(close).skip(first + 1) {
            if blank(line) {
                continue;
            }
            // an indented line is more of a YAML value, which is one line here
            let (key, value) = line
                .split_once(':')
                .filter(|_| !line.starts_with(BLANKS))
                .ok_or(Refusal::at(index + 1, Reason::NotAProperty))?;
            // `key:: value` between the rules says the same
            let value = value.strip_prefix(':').unwrap_or(value);
            properties.add(key.trim_end_matches(BLANKS), value.trim_matches(BLANKS), index + 1)?;
        }
        close + 1
    } else {
        let mut index = first;
        while let Some(line) = lines.get(index) {
            if let Some((key, value)) = property_line(line) {
                properties.add(key, value, index + 1)?;
            } else if !blank(line) {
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
        if value.chars().any(unusual) {
            return refused(Reason::Character);
        }
        if let Some(reason) = inline(value) {
            return refused(reason);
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
        } else if self.list.len() == MAX_PROPERTIES {
            return refused(Reason::TooManyProperties);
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
    /// The index in the text of its first line
    start: usize,
    lines: Vec<&'a str>,
}

/// The blocks of the lines from `start` on. Where a block starts is decided here; whether its content is stored as it
/// stands is for [`findings`], on the exact string that is kept.
fn outline(lines: &[&str], start: usize) -> Result<Vec<Block>, Refusal> {
    let mut drafts: Vec<Draft> = Vec::new();
    // the indentation of the open blocks, outermost first
    let mut open: Vec<usize> = Vec::new();
    // inside a fence no line starts a block
    let mut fenced = false;

    for (index, &line) in lines.iter().enumerate().skip(start) {
        let rest = line.trim_start_matches(BLANKS);
        let indent = line[..line.len() - rest.len()].chars().map(columns).sum();
        // the column of the block this line starts, and the line without the outline's marks
        let started = match bullet(rest) {
            Some(after) if !fenced => {
                while open.last().is_some_and(|&top| top >= indent) {
                    open.pop();
                }
                open.push(indent);
                Some((indent + 2, after.trim_start_matches(BLANKS)))
            }
            _ if !fenced && hashed(rest) => {
                while open.last().is_some_and(|&top| top > indent) {
                    open.pop();
                }
                // in the place of the block it follows
                let place = open.pop().unwrap_or(indent);
                open.push(place);
                Some((indent, rest))
            }
            _ if drafts.is_empty() && !rest.is_empty() => {
                open.push(indent);
                Some((indent, rest))
            }
            _ => None,
        };

        let text = match started {
            Some((column, text)) => {
                if drafts.len() == MAX_BLOCKS {
                    return Err(Refusal::at(index + 1, Reason::TooManyBlocks));
                }
                if open.len() > MAX_DEPTH {
                    return Err(Refusal::at(index + 1, Reason::TooDeep));
                }
                drafts.push(Draft { depth: open.len(), column, start: index, lines: Vec::new() });
                text
            }
            None => dedented(line, drafts.last().map_or(0, |draft| draft.column)),
        };
        // only blank lines come before the first block
        let Some(draft) = drafts.last_mut() else { continue };
        draft.lines.push(text);
        fenced ^= fence_run(text.trim_start_matches(BLANKS)).is_some();
    }

    let mut blocks = Vec::new();
    for draft in drafts {
        let joined = draft.lines.join("\n");
        let content = joined.trim_matches(PADDING);
        if let Some(finding) = findings(content).first() {
            let skipped = joined[..joined.len() - joined.trim_start_matches(PADDING).len()].matches('\n').count();
            return Err(Refusal::at(draft.start + skipped + finding.line, finding.reason));
        }
        blocks.push((draft.depth, content.to_owned()));
    }
    Ok(nested(&mut blocks.into_iter().peekable(), 1))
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
mod tests;
