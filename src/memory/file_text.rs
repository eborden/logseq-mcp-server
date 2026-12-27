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
pub(super) const TASK_MARKERS: [&str; 11] =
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
    walk(content).0
}

/// Which lines of `content` are a code block: those of a fence [`findings`] trusts and sees closed, its own lines
/// included. What they hold is only text.
pub(super) fn code_lines(content: &str) -> Vec<bool> {
    walk(content).1
}

/// Whether LogSeq would make more than one block of `content`: a later line it splits off, outside a closed fence.
/// Lines that hold an unusual character are judged as any other, which [`findings`] does not do for them.
pub(super) fn splits(content: &str) -> bool {
    let cuts = |line: &str| {
        let rest = line.trim_start_matches(BLANKS);
        bullet(rest).is_some() || hashed(rest)
    };
    let plain: String = content.chars().map(|c| if unusual(c) { 'x' } else { c }).collect();
    [content, &plain].into_iter().any(|text| {
        findings(text).iter().any(|finding| match finding.reason {
            Reason::Cut => true,
            Reason::UnclosedFence => finding.text.split('\n').skip(1).any(cuts),
            _ => false,
        })
    })
}

fn walk(content: &str) -> (Vec<Finding<'_>>, Vec<bool>) {
    let mut code = vec![false; content.split('\n').count()];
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
        if let (Some((_, opened, _)), None, None) = (fence, now, reason) {
            code[opened - 1..=index].fill(true);
        }
        if now != open {
            fence = now.map(|run| (run, index + 1, at));
        }
        at += line.len() + 1;
    }
    if let Some((_, line, at)) = fence {
        found.push(Finding { line, reason: Reason::UnclosedFence, text: &content[at..] });
    }
    (found, code)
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

/// Whether the character is a space or control character that is not stored as it looks. The newline is stored.
pub(super) fn unusual(c: char) -> bool {
    let invisible = matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    c != '\n' && !BLANKS.contains(&c) && (c.is_whitespace() || c.is_control() || invisible)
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
fn fence_run(text: &str) -> Option<&str> {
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
    fn a_value_is_one_line_kept_as_written() {
        for (text, value) in [
            ("learned:: [[Jan 1st, 2025]]", "[[Jan 1st, 2025]]"),
            ("learned:: a :: b", "a :: b"),
            ("---\nlearned: a: b\n---", "a: b"),
            ("---\nlearned: \"Alice\"\n---", "\"Alice\""),
            ("learned:: #project", "#project"),
        ] {
            assert_eq!(properties(text), pairs(&[("learned", value)]), "{text:?}");
        }
        for (value, reason) in [
            (format!("(({UUID}))"), Reason::BlockReference),
            ("{{x}}".to_owned(), Reason::Macro),
            ("<br>".to_owned(), Reason::Html),
            ("a\u{a0}b".to_owned(), Reason::Character),
            ("x\r".to_owned(), Reason::Character),
        ] {
            assert_eq!(refused(&format!("description:: {value}")), (Some(1), reason), "{value:?}");
            assert_eq!(refused(&format!("---\ndescription: {value}\n---")), (Some(2), reason), "{value:?}");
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
    fn the_number_of_properties_is_capped() {
        let most: String = (0..MAX_PROPERTIES).map(|n| format!("k{n}:: v\n")).collect();
        assert_eq!(parsed(&format!("agent-memory:: true\n{most}")).properties().len(), MAX_PROPERTIES);
        assert_eq!(refused(&format!("{most}one-more:: v")), (Some(MAX_PROPERTIES + 1), Reason::TooManyProperties));
    }

    #[test]
    fn a_property_line_in_the_body_is_refused() {
        for (text, line) in [
            ("- body\ndescription:: d", 2),
            ("body\n  description:: d", 2),
            ("- body\n- description:: d", 2),
            ("## description:: d", 1),
            ("description:: d\ntext\nmore:: m", 3),
            ("---\ndescription: d\n---\nmemory-type:: user", 4),
            ("- a\n  id:: 12345678-9abc-4def-8123-456789abcdef", 2),
            ("- a\n  * Note:: x", 2),
            ("- a\n  a.b:: x", 2),
            ("- a\n  key::", 2),
            ("- a\n  key::\tvalue", 2),
        ] {
            assert_eq!(refused(text), (Some(line), Reason::PropertyLine), "{text:?}");
        }
        assert_eq!(parse_blocks("agent-memory:: true").unwrap_err().reason, Reason::PropertyLine);
    }

    #[test]
    fn plain_text_links_tags_lists_and_inline_formatting_are_stored_as_written() {
        for line in [
            "Alice likes short notes.",
            "Ünïcode: naïve café, 日本語, “quotes” — and emoji 👩‍💻",
            "「かぎ括弧」",
            "[[project atlas]] and [a link](https://example.com/a_(b)) and ![an image](u.png)",
            "#tag #[[two words]] C# a|b a > b, a < b, x <= y, 5 < 6",
            "**bold** *italic* _also_ __strong__ ~~struck~~ ^^marked^^ ==marked== `code`",
            "(an aside) \"said\" 'said' .env /etc/hosts @alice $5 ~/notes",
            "2025 was fine, 1) one, 1.5 hours, $x^2$",
            "std::fmt is used, a :: b, see note:: here",
            "TODOs are tracked, a TODO later",
            "Scheduled: Friday, Deadline: [[Jan 1st, 2025]]",
        ] {
            assert_eq!(blocks(&format!("- {line}")), expected(&[(1, line)]), "{line:?}");
        }
        for text in ["Steps:\n1. build\n2. test", "* [ ] a\n* [x] b\n+ c", "Why: x\n\nHow: y", "a\n  b\n#tag\n* c"] {
            assert_eq!(blocks(text), expected(&[(1, text)]), "{text:?}");
        }
    }

    #[test]
    fn a_line_outside_the_subset_is_refused_with_its_reason() {
        let reference = format!("(({UUID}))");
        for (line, reason) in [
            // where a line starts
            ("> quoted", Reason::LineStart),
            ("| a | b |", Reason::LineStart),
            (": definition", Reason::LineStart),
            (":PROPERTIES:", Reason::LineStart),
            (":END:", Reason::LineStart),
            ("---", Reason::LineStart),
            ("***", Reason::LineStart),
            ("___", Reason::LineStart),
            ("===", Reason::LineStart),
            ("-b", Reason::LineStart),
            ("\\alpha", Reason::LineStart),
            ("<T> is the type", Reason::LineStart),
            ("{x}", Reason::LineStart),
            ("] a", Reason::LineStart),
            ("* - x", Reason::LineStart),
            ("1. > x", Reason::LineStart),
            // wherever it sits
            ("x {{embed [[project atlas]]}}", Reason::Macro),
            ("`{{x}}`", Reason::Macro),
            (&reference, Reason::BlockReference),
            ("f((x))", Reason::BlockReference),
            ("x #+BEGIN_QUERY", Reason::Directive),
            ("x $$y$$", Reason::Latex),
            ("x \\begin{equation}", Reason::Latex),
            ("x \\(y\\)", Reason::Latex),
            ("x [#A]", Reason::Priority),
            ("x[^1]", Reason::Footnote),
            ("x [:div]", Reason::Hiccup),
            ("a <br> b", Reason::Html),
            ("a <br/> b", Reason::Html),
            ("<!-- a note -->x", Reason::LineStart),
            ("x <!-- a note -->", Reason::Html),
            ("see <https://example.com>", Reason::Html),
            ("x <<target>>", Reason::Html),
            // schedules
            ("SCHEDULED: <2025-01-01 Wed>", Reason::Schedule),
            ("DEADLINE:", Reason::Schedule),
            ("due deadline: <2025-01-01 Wed>", Reason::Schedule),
            ("x Scheduled: [2025-01-01 Wed]", Reason::Schedule),
        ] {
            assert_eq!(refused(&format!("- a\n  {line}")), (Some(2), reason), "continuation {line:?}");
            assert_eq!(refused(&format!("- {line}")), (Some(1), reason), "bullet {line:?}");
            assert_eq!(parsed(&format!("```\n{line}\n```")).blocks().len(), 1, "fenced {line:?}");
        }
    }

    #[test]
    fn a_space_or_control_character_that_is_not_plain_is_refused_even_in_a_fence() {
        for c in ['\r', '\u{b}', '\u{c}', '\u{1a}', '\0', '\u{85}', '\u{a0}', '\u{2003}', '\u{2028}', '\u{3000}', '\u{200b}', '\u{202e}', '\u{feff}'] {
            for text in [format!("a{c}b"), format!("{c}a"), format!("a\n{c}"), format!("```\n{c}\n```")] {
                assert_eq!(refused(&text).1, Reason::Character, "{text:?}");
            }
        }
        assert_eq!(refused("a\r\nb"), (Some(1), Reason::Character));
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
    }

    #[test]
    fn other_lines_continue_a_block() {
        assert_eq!(blocks("- a\n  b\nc\n      d"), expected(&[(1, "a\nb\nc\n    d")]));
        assert_eq!(blocks("- a\n  - b\n  c"), expected(&[(1, "a"), (2, "b\nc")]));
        // blank lines and blanks at the ends of a block are not stored
        assert_eq!(blocks("\n- a  \n\n- b\n\n\n"), expected(&[(1, "a"), (1, "b")]));
        assert_eq!(blocks("-\n  text"), expected(&[(1, "text")]));
        assert_eq!(blocks("-\n      text"), expected(&[(1, "text")]));
        assert_eq!(blocks("- a  \n  b  "), expected(&[(1, "a  \nb")]));
    }

    #[test]
    fn a_line_logseq_would_cut_at_starts_a_new_block() {
        // every cut shape of the probe: `-` or a run of `#`, indented or not, before a space, a tab or the end
        for marker in ["#", "##", "###", "######"] {
            for line in [format!("{marker} h"), format!("{marker}\th")] {
                for indent in ["", "  ", "\t"] {
                    let text = format!("a\n{indent}{line}\nafter");
                    assert_eq!(blocks(&text), expected(&[(1, "a"), (1, &format!("{line}\nafter"))]), "{text:?}");
                }
            }
        }
        for line in ["- b", "-\tb"] {
            assert_eq!(blocks(&format!("a\n{line}")), expected(&[(1, "a"), (1, "b")]), "{line:?}");
            assert_eq!(blocks(&format!("a\n    {line}")), expected(&[(1, "a"), (2, "b")]), "{line:?}");
        }
        assert_eq!(blocks("a\n-"), expected(&[(1, "a"), (1, "")]));
        // a heading with no title, or of more than six, is outside the subset
        for text in ["a\n##", "a\n####### h"] {
            assert_eq!(refused(text), (Some(2), Reason::LineStart), "{text:?}");
        }
    }

    #[test]
    fn a_heading_is_the_sibling_of_the_deepest_block_indented_no_more_than_it() {
        assert_eq!(blocks("- a\n  ## h\n  more"), expected(&[(1, "a"), (1, "## h\nmore")]));
        assert_eq!(blocks("- a\n  - b\n## h"), expected(&[(1, "a"), (2, "b"), (1, "## h")]));
        assert_eq!(blocks("- a\n  - b\n    ## h"), expected(&[(1, "a"), (2, "b"), (2, "## h")]));
        assert_eq!(blocks("- a\n  ## h\n  - b"), expected(&[(1, "a"), (1, "## h"), (2, "b")]));
        assert_eq!(blocks("## h\ntext\n- a"), expected(&[(1, "## h\ntext"), (1, "a")]));
        assert_eq!(blocks("- ## 1. Intro"), expected(&[(1, "## 1. Intro")]));
    }

    #[test]
    fn a_code_fence_stays_whole() {
        for fence in ["```", "~~~", "````"] {
            let text = format!("- a\n  {fence}rust\n  - not a block\n  # nor this\n\n  key:: v\n  {{{{x}}}} (({UUID})) <div>\n  {fence}\n- b");
            let code = format!("a\n{fence}rust\n- not a block\n# nor this\n\nkey:: v\n{{{{x}}}} (({UUID})) <div>\n{fence}");
            assert_eq!(blocks(&text), expected(&[(1, &code), (1, "b")]), "{text:?}");
        }
        assert_eq!(blocks("- ``` c++\n  - x\n      y\n  ```"), expected(&[(1, "``` c++\n- x\n    y\n```")]));
        // a line indented less than the block stays in the fence
        assert_eq!(blocks("- a\n  ```\n- x\n  ```"), expected(&[(1, "a\n```\n- x\n```")]));
        // a longer closing fence closes a shorter one
        assert_eq!(blocks("```\n- x\n````\n- b"), expected(&[(1, "```\n- x\n````"), (1, "b")]));
    }

    #[test]
    fn a_fence_that_would_not_stay_whole_is_refused() {
        for (text, line, reason) in [
            ("```", 1, Reason::UnclosedFence),
            ("a\n```\n- b", 2, Reason::UnclosedFence),
            ("- a\n- ~~~\n  code", 2, Reason::UnclosedFence),
            ("```\n```\n```", 3, Reason::UnclosedFence),
            // LogSeq closes a fence at any line that starts with ``` or ~~~
            ("```\n~~~\n```", 2, Reason::Fence),
            ("~~~\n```\n~~~", 2, Reason::Fence),
            ("````\n```\n````", 2, Reason::Fence),
            ("```\n```rust\n```", 2, Reason::Fence),
            // only a language word opens one, and only at the start of a line
            ("```x``` is code", 1, Reason::Fence),
            ("``` {.a}\n```", 1, Reason::Fence),
            ("## ```\n```", 1, Reason::Fence),
            ("* ```\n```", 1, Reason::Fence),
            // after a list item LogSeq does not read it as a fence
            ("x\n+ p\n```\n- y\n```", 3, Reason::Fence),
            ("* p\n\nz\n\n```\n- y\n```", 5, Reason::Fence),
            ("x\n10. p\n~~~\n~~~", 3, Reason::Fence),
        ] {
            assert_eq!(refused(text), (Some(line), reason), "{text:?}");
        }
    }

    #[test]
    fn a_task_marker_at_the_start_of_a_block_is_refused() {
        for marker in TASK_MARKERS {
            for (text, line) in [
                (format!("- {marker} call Bob"), 1),
                (format!("- {marker}"), 1),
                (format!("{marker} call Bob"), 1),
                (format!("- a\n## {marker} call Bob"), 2),
                (format!("- * {marker} x"), 1),
                (format!("-\n\n  {marker} x"), 3),
            ] {
                assert_eq!(refused(&text), (Some(line), Reason::TaskMarker), "{text:?}");
            }
            // only the start of a block makes a task
            assert_eq!(blocks(&format!("- a\n  {marker} x")), expected(&[(1, &format!("a\n{marker} x"))]));
        }
    }

    /// Each was accepted by the parser that listed what to refuse, and cut, merged or made a task by LogSeq (PR #931).
    #[test]
    fn what_logseq_was_seen_to_cut_merge_or_act_on_is_refused() {
        let mut texts: Vec<String> = [
            // blanks that were trimmed away after the checks, and a BOM that LogSeq drops
            "\u{a0}TODO x",
            "\u{3000}TODO x",
            "\u{b}TODO x",
            "\u{a0}SCHEDULED:",
            "a\n-\u{a0}",
            "a\n-\u{b}",
            "a\n##\u{3000}",
            "\u{a0}```\nfoo",
            "- a\n- \u{feff}TODO x",
            // a priority of more than one byte opens no fence
            "[#abc] ```\n- x\n```",
            "[#AB] ```\n- x\n```",
            "## [#abc] ```\n- x\n```",
            "[#] ```\n- x\n```",
            "[#é] ```\n- x\n```",
            // a marker right after a priority
            "[#A]- lost",
            "[#A]# lost",
            "## [#A]- lost",
            "- [#A]-\nnext line",
            // a line of blanks that are not LogSeq's ends no quote or paragraph
            "> q\n\u{a0}\n```\n- x\n```",
            "a\n\u{a0}\n: def",
            // a hiccup form that LogSeq does not read as one
            "[:div\n* p\n]\n```\n- y\n```",
            "[:x\n> q\n]\n```\n- y\n```",
            "<div />\n- middle\n- </div>",
            "<br />\n- middle\n- </br>",
            "x Scheduled: [2025-01-01 Wed]",
        ]
        .map(str::to_owned)
        .to_vec();
        // tags that only look as if they close themselves
        for (tag, name) in [
            ("<br />", "br"),
            ("<img />", "img"),
            ("<div />", "div"),
            ("<img src=x />", "img"),
            ("<img src=\"https://example.com/a.png\" />", "img"),
            ("<br a />", "br"),
            ("<a href=https://example.com/>", "a"),
        ] {
            texts.push(format!("{tag}\n```\n</{name}>\n- x\n```"));
        }
        for text in texts {
            assert!(FileText::parse(&text).is_err(), "{text:?}");
            assert_ne!(findings(&text), vec![], "{text:?}");
        }
        // the content an edit would send is judged as it is, not as trimmed
        assert_ne!(findings("\nTODO y"), vec![]);
        assert_ne!(findings("\u{a0}TODO y"), vec![]);
    }

    #[test]
    fn every_block_of_an_accepted_text_has_no_finding() {
        let fragments = ["a", "- a", "  - b", "\t", "", "## h", "* c", "```", "~~~", "-", "- x  ", "  TODO", "[#A]", "\u{a0}", "> q", "#t"];
        let mut accepted = 0;
        for a in fragments {
            for b in fragments {
                for c in fragments {
                    for d in fragments {
                        if let Ok(parsed) = FileText::parse(&[a, b, c, d].join("\n")) {
                            accepted += 1;
                            for (_, content) in self::outline(parsed.blocks()) {
                                assert_eq!(findings(&content), vec![], "{content:?} from {:?}", [a, b, c, d]);
                            }
                        }
                    }
                }
            }
        }
        assert!(accepted > 1_000, "{accepted}");
    }

    /// An edit refuses what it adds to a block's findings. A block edited in LogSeq may hold markup already, and a fence
    /// added after it protects nothing: each of these split on the fixture instance (PR #931).
    #[test]
    fn a_line_logseq_takes_out_of_a_fence_is_refused_there() {
        let lines = [
            "id:: x", "ID:: x", "  iD:: x", "\tid:: x", "id::", ":id: x", ":ID:x", ":id:", "custom_id:: x", "CUSTOM_ID:: x",
            ":custom_id: x",
        ];
        for line in lines {
            for fence in ["```", "~~~"] {
                let text = format!("- intro\n  {fence}\n  {line}\n  keep\n  {fence}");
                assert_eq!(
                    FileText::parse(&text).unwrap_err(),
                    Refusal::at(3, Reason::DroppedFromFence),
                    "{text:?}"
                );
            }
        }
        // a drawer is rewritten as property lines; its opening or its end alone is stored
        for text in ["- ```\n  :PROPERTIES:\n  :a: b\n  :END:\n  ```", "- ```\n  :properties:  \n  :end:\n  ```"] {
            assert_eq!(FileText::parse(text).unwrap_err(), Refusal::at(2, Reason::DroppedFromFence), "{text:?}");
        }
        assert!(FileText::parse("- ```\n  :END:\n  :PROPERTIES:\n  :a: b\n  ```").is_ok());
        // the fence stays open, so an edit sees that one finding and no other
        let found = findings("a\n```\nid:: x\n- b\n```");
        assert_eq!(found.iter().map(|f| (f.line, f.reason)).collect::<Vec<_>>(), [(3, Reason::DroppedFromFence)]);
        // the other property-like lines are stored in a fence
        let kept = "x id:: a\nids:: a\nuuid:: a\ncustom-id:: a\ncollapsed:: true\nheading:: true\nalias:: a\n:key: a\n:END:\n:LOGBOOK:";
        assert!(FileText::parse(&format!("- ```\n{}\n  ```", kept.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n"))).is_ok());
    }

    #[test]
    fn a_fence_added_after_markup_a_block_holds_shows_as_new_findings() {
        for (before, after) in [
            ("> q", "> q\n```\n- y\n```"),
            ("<div>", "<div>\n```\n</div>\n- y\n```"),
            ("$$", "$$\n```\n$$\n- y\n```"),
            // a character that is not stored counts too, inside a fence as before one
            ("a\u{a0}b", "a\u{a0}b\n```\n- y\n```"),
            ("```\n\u{a0}", "```\n\u{a0}\n- y\n```"),
        ] {
            let had = findings(before);
            let added = findings(after).into_iter().filter(|new| !had.iter().any(|old| old.text == new.text));
            assert!(added.map(|finding| finding.reason).any(|reason| reason == Reason::Cut), "{after:?}");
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
            \t- zeta\n```\n- eta\n# theta\n\n  iota\n```\n-\n- kappa\nlambda\n#mu\n* nu\n1. xi\npi";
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
    }

    #[test]
    fn a_refusal_says_the_line_and_the_reason_and_none_of_the_text() {
        let refusal = FileText::parse("- a\n- TODO Alice's secret").unwrap_err();
        assert_eq!(refusal.to_string(), "line 2: a block that starts with a task marker (TODO, DONE and so on) becomes a task");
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
            (Reason::TooManyProperties, MAX_PROPERTIES),
        ] {
            let message = Refusal { line: None, reason }.to_string();
            assert!(message.contains(&limit.to_string()), "{message}");
        }
    }

    #[test]
    fn added_blocks_are_parsed_as_the_body_is() {
        assert_eq!(outline(&parse_blocks("- a\n  - b").unwrap()), expected(&[(1, "a"), (2, "b")]));
        assert_eq!(parse_blocks("description:: d\n- a").unwrap_err().reason, Reason::PropertyLine);
    }

    #[test]
    fn findings_say_everything_a_content_holds_that_would_not_be_stored() {
        let found = |content| findings(content).iter().map(|f| (f.line, f.reason, f.text.to_owned())).collect::<Vec<_>>();
        let want = |found: &[(usize, Reason, &str)]| found.iter().map(|(l, r, t)| (*l, *r, (*t).to_owned())).collect::<Vec<_>>();
        assert_eq!(
            found("a\n```\n{{fenced}}\n```\nb {{c}}\nkey:: v\n- d\n  ## e"),
            want(&[
                (5, Reason::Macro, "b {{c}}"),
                (6, Reason::PropertyLine, "key:: v"),
                (7, Reason::Cut, "- d"),
                (8, Reason::Cut, "  ## e"),
            ])
        );
        // all of an unclosed fence, so that a change anywhere after it shows
        assert_eq!(found("a\n```\nb\n- c"), want(&[(2, Reason::UnclosedFence, "```\nb\n- c")]));
        // LogSeq drops the blanks at the ends, so what it would read is not this
        assert_eq!(found("a\n"), want(&[(1, Reason::Padded, "a\n")]));
        assert_eq!(found(" a"), want(&[(1, Reason::Padded, " a")]));
        for content in ["", "- ", "## first\ntext", "a\n```\n- c\n```", "a\n#tag"] {
            assert_eq!(findings(content).iter().filter(|f| f.reason == Reason::Cut).count(), 0, "{content:?}");
        }
    }
}
