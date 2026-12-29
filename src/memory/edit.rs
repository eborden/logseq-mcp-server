//! `str_replace` (ADR-0047 point 5): what a replacement does to the blocks of a memory, or why it is refused. Pure:
//! nothing here calls LogSeq.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

use crate::memory::file_text::{
    BUILT_IN_KEYS, MARKER_KEY, MAX_LINE_CHARS, MAX_TEXT_CHARS, PADDING, Reason, Refusal, fence_run, findings, inline,
    property_line, unusual,
};

/// The characters that can make LogSeq show a macro or block reference of their block as text (probed): a pair of them
/// can open on one line and close on a later one.
const QUOTES: [char; 15] = ['\\', '`', '[', ']', '(', ')', '$', '<', '>', '@', '=', '~', '*', '_', '^'];

/// The `old_str` and `new_str` of a call. It can only be made by parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    old: String,
    new: String,
}

impl Edit {
    /// The two strings, or the parameter at fault and what it must be.
    pub fn parse(old: &str, new: &str) -> Result<Edit, (&'static str, String)> {
        let fits = |text: &str| text.chars().nth(MAX_TEXT_CHARS).is_none();
        if old.is_empty() || !fits(old) {
            return Err(("old_str", format!("1 to {MAX_TEXT_CHARS} characters of a block's text")));
        }
        if !fits(new) {
            return Err(("new_str", format!("at most {MAX_TEXT_CHARS} characters")));
        }
        Ok(Edit { old: old.to_owned(), new: new.to_owned() })
    }
}

/// One block of a memory, as LogSeq holds it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Text<'a> {
    pub(super) content: &'a str,
    /// Whether it is the block that holds the page's properties
    pub(super) holds_properties: bool,
}

/// A block's whole content with the replacement applied. Only [`plan`] makes one, and it is all an update writes.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Edited(String);

impl Edited {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

/// The `key:: value` lines a property block held and holds, for the check of the pages they name.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct PropertyEdit {
    pub(super) before: Vec<(String, String)>,
    pub(super) after: Vec<(String, String)>,
    /// The lines the replacement changed or added
    pub(super) changed: Vec<(String, String)>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Replacement {
    /// The place of the edited block in the blocks given
    pub(super) at: usize,
    pub(super) content: Edited,
    /// `Some` when the block holds the page's properties
    pub(super) properties: Option<PropertyEdit>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Plan {
    /// The text is already there: nothing is written
    Unchanged,
    Replace(Replacement),
}

/// Why a replacement is refused. It holds no part of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refused {
    /// `old_str` is nowhere; `replaced` is whether `new_str` is somewhere
    Missing { replaced: bool },
    /// `old_str` is in more than one place
    Ambiguous { count: usize, replaced: bool },
    /// The same call run on its result would change it again
    Repeats,
    /// The block would start or end with a blank, which LogSeq drops
    Blank,
    /// The block is not in the form an edit is made in
    Held(Reason),
    /// The result would not be in that form
    Adds(Reason),
    /// The block may show a macro or block reference as text, and the change is not all in its code blocks
    Shown,
    /// A code fence line would be added, removed or changed
    Fences,
    /// The replacement touches a property line of a content block
    PropertyLine,
    /// A line of the first block that goes back as it is would not
    KeptProperty,
    /// The first block holds, or would hold, a line that is not a property
    NotProperties,
    NewKey,
    RepeatedKey,
    EmptyValue,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let there = |replaced: &bool| if *replaced { ". new_str is already there, so an earlier call may have made this change" } else { "" };
        match self {
            Refused::Missing { replaced } => write!(
                f,
                "old_str is in no block of the page{} (it is matched against a block's own text, without view's line numbers, \
                 \"- \" bullets and indentation, and can't span two blocks)",
                there(replaced)
            ),
            Refused::Ambiguous { count, replaced } => {
                write!(f, "old_str occurs {count} times in the page and must occur exactly once; give a longer old_str{}", there(replaced))
            }
            Refused::Repeats => f.write_str(
                "the same call run again would replace again, so a retry would change the text twice; give a longer old_str, \
                 with more of the text around it",
            ),
            Refused::Blank => f.write_str(
                "the block would start or end with a space, tab or newline, which LogSeq drops; take the blank or newline into \
                 old_str too",
            ),
            Refused::Held(reason) => write!(
                f,
                "the block holds what this tool can't edit safely, so edit it in LogSeq. A block is edited only when all of it \
                 is what logseq_memory_create writes (text, links, tags and closed code blocks), besides the macros, block \
                 references and property lines it already holds ({})",
                Refusal { line: None, reason: *reason }
            ),
            Refused::Adds(reason) => write!(f, "the result would hold what a memory is not written with: {}", Refusal { line: None, reason: *reason }),
            Refused::Shown => f.write_str(
                "the block holds a macro or block reference, and markup (any of \\ ` [ ] ( ) $ < > @ = ~ * _ ^ besides \
                 [[links]]) or a letter or mark right before one, so LogSeq may show it as text and a change could make it run; \
                 only the lines inside the block's code blocks can be changed, so edit the rest in LogSeq",
            ),
            Refused::Fences => f.write_str(
                "a code fence line (``` or ~~~) would be added, removed or changed; edit the lines around and between the fences \
                 and leave those as they are",
            ),
            Refused::PropertyLine => f.write_str("old_str or new_str touches a property line (key:: value) of the block, which goes back as it is"),
            Refused::KeptProperty => f.write_str(
                "agent-memory:: true and the property lines LogSeq acts on (id, title, alias, tags and the like) go back exactly \
                 as they are",
            ),
            Refused::NotProperties => f.write_str(
                "the first block holds the page's properties, and is edited only when every line of it is, and stays, a \
                 key:: value line",
            ),
            Refused::NewKey => f.write_str("only the value of a property the memory already has can change: no property key can be added or renamed"),
            Refused::RepeatedKey => f.write_str("the same property key would be given twice"),
            Refused::EmptyValue => f.write_str("a property needs a value on its own line"),
        }
    }
}

/// What `edit` does to `blocks`, the blocks of a memory in page order.
pub(super) fn plan(blocks: &[Text<'_>], edit: &Edit) -> Result<Plan, Refused> {
    let mut contents: Vec<&str> = blocks.iter().map(|block| block.content.trim_matches(PADDING)).collect();
    let (at, start) = match places(&contents, &edit.old)[..] {
        [] => return Err(Refused::Missing { replaced: replaced(&contents, &edit.new) }),
        [place] => place,
        ref several => return Err(Refused::Ambiguous { count: several.len(), replaced: replaced(&contents, &edit.new) }),
    };
    let held = contents[at];
    if inside(held, start, edit) {
        return Ok(Plan::Unchanged);
    }
    let result = format!("{}{}{}", &held[..start], edit.new, &held[start + edit.old.len()..]);
    let properties = if blocks[at].holds_properties {
        Some(judge_properties(held, &result)?)
    } else {
        judge_content(held, &result, start..start + edit.old.len())?;
        None
    };
    // the same call on the page as LogSeq would then hold it: the result has no blank at an end for it to drop
    contents[at] = &result;
    if let [(block, again)] = places(&contents, &edit.old)[..]
        && !inside(contents[block], again, edit)
    {
        return Err(Refused::Repeats);
    }
    Ok(Plan::Replace(Replacement { at, content: Edited(result), properties }))
}

/// Every place `needle` starts in, overlapping ones included: (block, byte).
fn places(contents: &[&str], needle: &str) -> Vec<(usize, usize)> {
    contents.iter().enumerate().flat_map(|(block, content)| starts(content, needle).map(move |at| (block, at))).collect()
}

fn starts<'a>(content: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    content.char_indices().map(|(at, _)| at).filter(move |&at| content[at..].starts_with(needle))
}

/// Whether the occurrence of `old_str` at `start` sits inside an occurrence of `new_str`.
fn inside(content: &str, start: usize, edit: &Edit) -> bool {
    let end = start + edit.old.len();
    edit.new.len() >= edit.old.len() && starts(content, &edit.new).any(|new| new <= start && end <= new + edit.new.len())
}

fn replaced(contents: &[&str], new: &str) -> bool {
    !new.is_empty() && contents.iter().any(|content| content.contains(new))
}

/// The entries `after` holds more often than `before`.
fn more<K: Ord>(before: impl IntoIterator<Item = K>, after: impl IntoIterator<Item = K>) -> Vec<K> {
    let mut counts: BTreeMap<K, usize> = BTreeMap::new();
    for key in before {
        *counts.entry(key).or_default() += 1;
    }
    let mut added = Vec::new();
    for key in after {
        match counts.get_mut(&key) {
            Some(count) if *count > 0 => *count -= 1,
            _ => added.push(key),
        }
    }
    added
}

/// The size of a text `create` takes, which a block keeps within.
fn too_long(content: &str) -> Option<Reason> {
    if content.chars().nth(MAX_TEXT_CHARS).is_some() {
        return Some(Reason::TooManyChars);
    }
    content.split('\n').any(|line| line.chars().nth(MAX_LINE_CHARS).is_some()).then_some(Reason::LineTooLong)
}

/// The lines of `content`, each with whether it belongs to a code block, its fence lines included.
fn lines(content: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut open = false;
    content.split('\n').map(move |line| {
        let fence = fence_run(line.trim_start_matches([' ', '\t'])).is_some();
        let code = open || fence;
        open ^= fence;
        (line, code)
    })
}

/// The lines that open or close a code block.
fn fences(content: &str) -> Vec<&str> {
    content.split('\n').filter(|line| fence_run(line.trim_start_matches([' ', '\t'])).is_some()).collect()
}

/// The length of the block reference `text` starts with.
fn reference(text: &str) -> Option<usize> {
    let (id, after) = text.strip_prefix("((")?.split_at_checked(36)?;
    (id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') && after.starts_with("))")).then_some(40)
}

/// The length of the macro `text` starts with, when it holds only what stays within its line: no brace, and nothing
/// refused of a line's text besides a block reference, as `{{embed ((uuid))}}` holds.
fn macro_call(text: &str) -> Option<usize> {
    let rest = text.strip_prefix("{{")?;
    let inner = &rest[..rest.find("}}")?];
    let mut plain = inner.to_owned();
    while let Some((at, length)) = plain.match_indices("((").find_map(|(at, _)| reference(&plain[at..]).map(|length| (at, length))) {
        plain.replace_range(at..at + length, "x");
    }
    let stays = !inner.contains(['{', '}'])
        && !inner.contains("```")
        && !inner.contains("~~~")
        && !inner.chars().any(unusual)
        && inline(&plain).is_none();
    stays.then_some(inner.len() + 4)
}

/// Where the macros and block references of a line are. What only looks like one is left to be judged as text.
fn constructs(line: &str) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    for (at, _) in line.char_indices() {
        if found.last().is_some_and(|last| at < last.end) {
            continue;
        }
        let text = &line[at..];
        // `\((` opens LaTeX
        let length = macro_call(text).or_else(|| reference(text).filter(|_| !line[..at].ends_with('\\')));
        found.extend(length.map(|length| at..at + length));
    }
    found
}

/// A line with each of its macros and block references replaced by a letter.
fn masked(line: &str) -> String {
    let mut line = line.to_owned();
    for at in constructs(&line).into_iter().rev() {
        line.replace_range(at, "x");
    }
    line
}

/// Whether a line outside code could make LogSeq show a macro or block reference as text, its own or one on another
/// line: it holds a character that could pair with another, or has one right after a letter or mark. Block references,
/// `[[links]]` and macros that hold no such character are read whole, and are not counted.
fn may_show_as_text(line: &str) -> bool {
    let pairs = |text: &str| text.contains(|c| QUOTES.contains(&c) && !matches!(c, '(' | ')'));
    let after_text = constructs(line).iter().any(|at| !matches!(line[..at.start].chars().next_back(), None | Some(' ' | '\t')));
    // references first: a macro may hold one
    let mut rest = line.to_owned();
    for at in constructs(&rest).into_iter().rev() {
        if rest[at.clone()].starts_with("((") {
            rest.replace_range(at, "x");
        }
    }
    let mut from = 0;
    while let Some(start) = rest[from..].find("[[").map(|start| from + start) {
        let Some(end) = rest[start + 2..].find("]]").map(|end| start + 2 + end) else { break };
        let name = &rest[start + 2..end];
        if pairs(name) || name.contains(['{', '}', '(', ')']) {
            from = start + 1;
        } else {
            rest.replace_range(start..end + 2, "x");
        }
    }
    for at in constructs(&rest).into_iter().rev() {
        if !pairs(&rest[at.clone()]) {
            rest.replace_range(at, "x");
        }
    }
    after_text || rest.contains(QUOTES)
}

/// The lines of `content` outside its code blocks.
fn outside_code(content: &str) -> impl Iterator<Item = &str> {
    lines(content).filter(|&(_, code)| !code).map(|(line, _)| line)
}

/// `content` without the lines inside its code blocks: its fence lines stay, so that each block stays where it is.
fn without_code(content: &str) -> Vec<&str> {
    lines(content)
        .filter(|&(line, code)| !code || fence_run(line.trim_start_matches([' ', '\t'])).is_some())
        .map(|(line, _)| line)
        .collect()
}

/// None of the macros and block references outside code is added, and where LogSeq may show one as text nothing outside
/// code changes, so that none it shows is made to run. The whole block is judged: what shows one as text can be lines
/// away (probed).
fn judge_constructs(held: &[&str], result: &[&str]) -> Result<(), Refused> {
    let texts = |line: &&str| constructs(line).into_iter().map(|at| line[at].to_owned()).collect::<Vec<_>>();
    let before: Vec<String> = held.iter().flat_map(texts).collect();
    let shown = !before.is_empty() && held.iter().any(|line| may_show_as_text(line));
    if let Some(added) = more(before, result.iter().flat_map(texts)).first() {
        let reason = if added.starts_with("{{") { Reason::Macro } else { Reason::BlockReference };
        return Err(Refused::Adds(reason));
    }
    if shown && held != result {
        return Err(Refused::Shown);
    }
    Ok(())
}

/// Why a content block is not in the form an edit is made in. The form, judged on the block as held and as it would be
/// written, is what `create` writes as a block (see `file_text`), besides the macros, block references and property
/// lines a block holds. Anything else LogSeq might read as more than its lines, and a change to it could make LogSeq take
/// the blocks that follow into this one. Which changes would is not guessed at: the form is all that is edited.
fn unsafe_content(content: &str) -> Option<Reason> {
    if let Some(reason) = too_long(content) {
        return Some(reason);
    }
    let masked: Vec<(String, bool)> = lines(content)
        .map(|(line, code)| if code { (line.to_owned(), false) } else { (masked(line), property_line(line).is_some()) })
        .collect();
    let value_reason = |line: &str| {
        let value = property_line(line)?.1;
        let fenced = value.contains("```") || value.contains("~~~");
        if line.chars().any(unusual) { Some(Reason::Character) } else { inline(line).or(fenced.then_some(Reason::Fence)) }
    };
    if let Some(reason) = masked.iter().filter(|(_, property)| *property).find_map(|(line, _)| value_reason(line)) {
        return Some(reason);
    }
    // a property line is judged both as a line of text, so that every other line is judged where it stands, and as gone,
    // so that the line LogSeq reads first is judged as a first line
    let stood_in = masked.iter().map(|(line, property)| if *property { "x" } else { line.as_str() }).collect::<Vec<_>>();
    let without = masked.iter().filter(|(_, property)| !property).map(|(line, _)| line.as_str()).collect::<Vec<_>>();
    [stood_in, without].iter().find_map(|text| findings(&text.join("\n")).first().map(|finding| finding.reason))
}

fn judge_content(held: &str, result: &str, matched: Range<usize>) -> Result<(), Refused> {
    if let Some(reason) = unsafe_content(held) {
        return Err(Refused::Held(reason));
    }
    let mut at = 0;
    let mut properties = Vec::new();
    for (line, code) in lines(held) {
        if !code && property_line(line).is_some() {
            if matched.start < at + line.len() && at < matched.end {
                return Err(Refused::PropertyLine);
            }
            properties.push(line);
        }
        at += line.len() + 1;
    }
    let now: Vec<&str> = outside_code(result).filter(|line| property_line(line).is_some()).collect();
    if now != properties {
        return Err(if now.len() > properties.len() { Refused::Adds(Reason::PropertyLine) } else { Refused::PropertyLine });
    }
    if result.trim_matches(PADDING) != result {
        return Err(Refused::Blank);
    }
    if fences(held) != fences(result) {
        return Err(Refused::Fences);
    }
    judge_constructs(&without_code(held), &without_code(result))?;
    unsafe_content(result).map_or(Ok(()), |reason| Err(Refused::Adds(reason)))
}

/// Whether a block, as held, is in the form an edit is made in, for `insert`, which adds blocks only to a page whose
/// blocks all are: markup outside it can take the lines that follow into its block. `Err(None)` when the block that
/// holds the page's properties has a line that is not one.
pub(super) fn held_form(block: Text<'_>) -> Result<(), Option<Reason>> {
    let content = block.content.trim_matches(PADDING);
    if !block.holds_properties {
        return unsafe_content(content).map_or(Ok(()), |reason| Err(Some(reason)));
    }
    properties_form(content, Refused::Held).map_err(|refused| match refused {
        Refused::Held(reason) => Some(reason),
        _ => None,
    })
}

/// The property that makes a block an item of a numbered list.
const ORDER_LIST_TYPE: &str = "logseq.order-list-type";

/// Whether a block is an item of a numbered list. LogSeq gives its property to the blocks `insertBatchBlock` puts next
/// to it.
pub(super) fn is_numbered(content: &str) -> bool {
    outside_code(content).filter_map(property_line).any(|(key, _)| normalized(key) == ORDER_LIST_TYPE)
}

/// A property key as LogSeq reads it.
fn normalized(key: &str) -> String {
    key.to_lowercase().replace('_', "-")
}

/// Whether a line of the first block goes back exactly as it is.
fn is_kept(line: &str) -> bool {
    property_line(line).is_some_and(|(key, _)| {
        let key = normalized(key);
        key == MARKER_KEY || BUILT_IN_KEYS.iter().any(|built_in| normalized(built_in) == key)
    })
}

/// A first block is in the form an edit is made in when every line of it is a `key:: value` line of plain text.
fn properties_form(content: &str, refused: fn(Reason) -> Refused) -> Result<(), Refused> {
    if let Some(reason) = too_long(content) {
        return Err(refused(reason));
    }
    for line in content.split('\n') {
        if property_line(line).is_none() {
            return Err(Refused::NotProperties);
        }
        let reason = if line.chars().any(unusual) { Some(Reason::Character) } else { inline(&masked(line)) };
        if let Some(reason) = reason {
            return Err(refused(reason));
        }
    }
    Ok(())
}

/// The first block holds the page's properties (ADR-0047 point 5): a line the replacement changes or adds gives a new
/// value to a key the block has.
fn judge_properties(held: &str, result: &str) -> Result<PropertyEdit, Refused> {
    properties_form(held, Refused::Held)?;
    if result.trim_matches(PADDING) != result {
        return Err(Refused::Blank);
    }
    // every line of this block is a property line, so none is code, whatever it starts with
    let all = |content| str::split(content, '\n').collect::<Vec<_>>();
    judge_constructs(&all(held), &all(result))?;
    if !more(result.split('\n'), held.split('\n').filter(|line| is_kept(line))).is_empty() {
        return Err(Refused::KeptProperty);
    }
    // the block's text is all an update leaves of the page's properties
    let marks = |line: &str| property_line(line).is_some_and(|(key, value)| normalized(key) == MARKER_KEY && value == "true");
    if !result.split('\n').any(marks) {
        return Err(Refused::KeptProperty);
    }
    let pairs = |lines: &[&str]| -> Vec<(String, String)> {
        lines.iter().filter_map(|line| property_line(line)).map(|(key, value)| (key.to_owned(), value.to_owned())).collect()
    };
    let before: Vec<&str> = held.split('\n').collect();
    let after: Vec<&str> = result.split('\n').collect();
    let changed = more(before.iter().copied(), after.iter().copied());
    let (old, new) = (pairs(&before), pairs(&after));
    for line in &changed {
        let Some((key, value)) = property_line(line) else { return Err(Refused::NotProperties) };
        if is_kept(line) {
            return Err(Refused::KeptProperty);
        }
        if !old.iter().any(|(held, _)| held == key) {
            return Err(Refused::NewKey);
        }
        let count = |pairs: &[(String, String)]| pairs.iter().filter(|(other, _)| normalized(other) == normalized(key)).count();
        if count(&new) > count(&old).max(1) {
            return Err(Refused::RepeatedKey);
        }
        if value.is_empty() {
            return Err(Refused::EmptyValue);
        }
    }
    properties_form(result, Refused::Adds)?;
    Ok(PropertyEdit { changed: pairs(&changed), before: old, after: new })
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "12345678-9abc-4def-8123-456789abcdef";
    const PROPERTIES: &str = "agent-memory:: true\ndescription:: Alice wants short notes\nmemory-type:: feedback";

    fn body(content: &str) -> Text<'_> {
        Text { content, holds_properties: false }
    }

    fn property_block(content: &str) -> Text<'_> {
        Text { content, holds_properties: true }
    }

    fn edit(old: &str, new: &str) -> Edit {
        Edit::parse(old, new).unwrap()
    }

    /// The new content of the one block `content`, or why not.
    fn on(content: &str, old: &str, new: &str) -> Result<String, Refused> {
        applied(plan(&[body(content)], &edit(old, new)))
    }

    fn on_properties(content: &str, old: &str, new: &str) -> Result<String, Refused> {
        applied(plan(&[property_block(content)], &edit(old, new)))
    }

    fn applied(planned: Result<Plan, Refused>) -> Result<String, Refused> {
        planned.map(|plan| match plan {
            Plan::Unchanged => panic!("nothing to write"),
            Plan::Replace(replacement) => replacement.content.as_str().to_owned(),
        })
    }

    #[test]
    fn the_arguments_are_bounded_and_old_str_is_not_empty() {
        assert_eq!(Edit::parse("", "x").unwrap_err().0, "old_str");
        let long = "a".repeat(MAX_TEXT_CHARS + 1);
        assert_eq!(Edit::parse(&long, "x").unwrap_err().0, "old_str");
        assert_eq!(Edit::parse("x", &long).unwrap_err().0, "new_str");
        assert!(Edit::parse("x", "").is_ok());
        assert!(Edit::parse(&long[1..], &long[1..]).is_ok());
    }

    #[test]
    fn the_one_occurrence_is_replaced_in_its_block() {
        let blocks = [property_block(PROPERTIES), body("Keep them short."), body("Ask Bob.\nThen wait.")];
        let Ok(Plan::Replace(replacement)) = plan(&blocks, &edit("Bob", "Carol")) else { panic!() };
        assert_eq!((replacement.at, replacement.content.as_str(), replacement.properties), (2, "Ask Carol.\nThen wait.", None));
        // the blanks LogSeq drops from the ends are no part of a block
        assert_eq!(on("one two\n\n", "two", "three").unwrap(), "one three");
    }

    #[test]
    fn a_missing_or_repeated_old_str_is_refused_saying_when_new_str_is_there() {
        assert_eq!(on("abc", "x", "y"), Err(Refused::Missing { replaced: false }));
        assert_eq!(on("abc", "x", "b"), Err(Refused::Missing { replaced: true }));
        assert_eq!(on("abc", "x", ""), Err(Refused::Missing { replaced: false }));
        assert_eq!(on("ab ab", "ab", "c"), Err(Refused::Ambiguous { count: 2, replaced: false }));
        assert_eq!(on("ab ab c", "ab", "c"), Err(Refused::Ambiguous { count: 2, replaced: true }));
        // overlapping occurrences are two places it could mean
        assert_eq!(on("aaa", "aa", "b"), Err(Refused::Ambiguous { count: 2, replaced: false }));
        let two = [body("Ask Bob."), body("Bob waits.")];
        assert_eq!(plan(&two, &edit("Bob", "Carol")), Err(Refused::Ambiguous { count: 2, replaced: false }));
        // a match can't span two blocks
        assert_eq!(plan(&[body("one"), body("two")], &edit("one\ntwo", "x")), Err(Refused::Missing { replaced: false }));
    }

    #[test]
    fn an_old_str_already_inside_new_str_changes_nothing() {
        for (content, old, new) in [
            ("Keep it very short.", "short", "very short"),
            ("Keep it short, please.", "short", "short, please"),
            ("abc", "b", "b"),
            // whatever new_str or the block holds: nothing is written
            ("a {{x}} b", "a", "a {{x}}"),
        ] {
            assert_eq!(plan(&[body(content)], &edit(old, new)), Ok(Plan::Unchanged), "{content:?} {old:?} {new:?}");
        }
    }

    #[test]
    fn a_replacement_a_repeat_would_apply_again_is_refused() {
        // ADR-0047: replacing again would cut again
        assert_eq!(on("Mon, Tue, Tue", "Mon, Tue", "Mon"), Err(Refused::Repeats));
        assert_eq!(on("Mon, Tue, Tue", "Mon, Tue, Tue", "Mon, Tue").unwrap(), "Mon, Tue");
        assert_eq!(on("aab", "ab", "b"), Err(Refused::Repeats));
        // formed with the text around it
        assert_eq!(on("xaabb", "ab", ""), Err(Refused::Repeats));
        // a copy in another block: a repeat finds old_str gone
        let blocks = [body("a-1"), body("tail")];
        assert_eq!(plan(&blocks, &edit("tail", "a-1")).map(|_| ()), Ok(()));
        // two occurrences afterwards make the repeat an error, which changes nothing
        assert_eq!(on("12 123", "123", "12").unwrap(), "12 12");
    }

    #[test]
    fn every_accepted_replacement_changes_nothing_when_run_on_its_result() {
        let parts = ["", "a", "b", "ab", " ", "\n", "aa", "ba"];
        let mut applied = 0;
        for (i, first) in parts.iter().enumerate() {
            for second in &parts[i..] {
                for third in parts {
                    let content = format!("x{first}{second}{third}y");
                    for old in &parts[1..] {
                        for new in parts {
                            let Ok(Plan::Replace(replacement)) = plan(&[body(&content)], &edit(old, new)) else { continue };
                            applied += 1;
                            let after = replacement.content.as_str().to_owned();
                            let again = plan(&[body(&after)], &edit(old, new));
                            assert!(!matches!(again, Ok(Plan::Replace(_))), "{content:?} {old:?} {new:?} -> {after:?} -> {again:?}");
                        }
                    }
                }
            }
        }
        assert!(applied > 1_000, "{applied}");
    }

    #[test]
    fn a_result_with_a_blank_at_an_end_is_refused_and_an_empty_block_is_not() {
        assert_eq!(on("a\nb", "b", ""), Err(Refused::Blank));
        assert_eq!(on("a b", "a", ""), Err(Refused::Blank));
        assert_eq!(on("a", "a", "a2 "), Err(Refused::Blank));
        assert_eq!(on("a\nb", "\nb", "").unwrap(), "a");
        assert_eq!(on("gone", "gone", "").unwrap(), "");
    }

    /// What `create` writes as a block is edited: text, links, tags, inline formatting, list items and closed code blocks.
    #[test]
    fn a_block_in_the_form_create_writes_is_edited() {
        for content in [
            "Ask [[Bob]] about #notes, **soon**, see `a < b` and x.",
            "## Heading\nThen text.\n* one item\n1. another",
            "Text\n```\n<div>\n{{q}} and ((x))\n- not a block\n#+not\n```\nafter",
            "~~~sh\necho $$\n~~~",
            "soon\n\n  indented",
        ] {
            let edited = on(&format!("{content}\nsoon?"), "soon?", "now?");
            assert_eq!(edited, Ok(format!("{content}\nnow?")), "{content:?}");
        }
        assert_eq!(on("Text\n```\nVec<u8>\n```", "u8", "u16").unwrap(), "Text\n```\nVec<u16>\n```");
    }

    /// ADR-0047 point 5: what the block already holds goes back byte for byte, and `new_str` may carry it over.
    #[test]
    fn the_macros_references_and_property_lines_a_block_holds_are_sent_back() {
        let block = format!(
            "Run {{{{query (and [[a]] [[b]])}}}} daily\nsee (({UUID})) here\n{{{{embed (({UUID}))}}}}\nsource:: Bob\nlast"
        );
        for (old, new) in [
            ("daily", "weekly"),
            (" daily", ""),
            ("last", "end"),
            (" here", " for details"),
            // carried over, and moved
            ("daily\nsee ((", "weekly\nsee (("),
            (" {{query (and [[a]] [[b]])}} daily", " daily {{query (and [[a]] [[b]])}}"),
            // one that ran is dropped
            ("Run {{query (and [[a]] [[b]])}} ", "Run "),
        ] {
            assert_eq!(on(&block, old, new), Ok(block.replacen(old, new, 1)), "{old:?} -> {new:?}");
        }
        // a link, a reference and a plain macro beside one do not show it as text
        let line = format!("see (({UUID})) on [[project atlas]] {{{{query [[a]]}}}} {{{{q}}}} (({UUID})) daily");
        assert_eq!(on(&line, "daily", "weekly"), Ok(line.replace("daily", "weekly")));
        let held = format!("see (({UUID})) here");
        let moved = format!("here, see (({UUID}))");
        assert_eq!(on(&held, &held, &moved), Ok(moved));
        assert_eq!(on(&block, "Bob", "Carol"), Err(Refused::PropertyLine));
        assert_eq!(on(&block, "\nsource:: Bob", ""), Err(Refused::PropertyLine));
        assert_eq!(on(&block, "last", "last\nmore:: x"), Err(Refused::Adds(Reason::PropertyLine)));
        // a second copy is an added one
        assert_eq!(on(&block, "last", "{{query (and [[a]] [[b]])}}"), Err(Refused::Adds(Reason::Macro)));
        assert_eq!(on(&block, "last", &format!("(({UUID}))")), Err(Refused::Adds(Reason::BlockReference)));
        // property lines of the block's own, first or alone
        assert_eq!(on("source:: Bob\nlast", "last", "end").unwrap(), "source:: Bob\nend");
        assert_eq!(on("source:: Bob\nTOxDO", "x", ""), Err(Refused::Adds(Reason::TaskMarker)));
        for held in ["run\nsource:: <b>x</b>", "run\nsource:: ```"] {
            assert!(matches!(on(held, "run", "walk"), Err(Refused::Held(_))), "{held:?}");
        }

        let first = format!("agent-memory:: true\ndescription:: uses {{{{q}}}} daily\nsource:: (({UUID}))\nmemory-type:: feedback");
        for (old, new) in [("daily", "weekly"), ("feedback", "user"), ("uses {{q}} daily", "daily: {{q}}")] {
            assert_eq!(on_properties(&first, old, new), Ok(first.replacen(old, new, 1)), "{old:?} -> {new:?}");
        }
        assert_eq!(on_properties(&first, "feedback", "{{q}}"), Err(Refused::Adds(Reason::Macro)));
        // no line of this block is code, whatever its key starts with
        let odd = "agent-memory:: true\n```:: a";
        assert_eq!(on_properties(odd, ":: a", ":: {{q}}"), Err(Refused::Adds(Reason::Macro)));
    }

    /// Where LogSeq may show a macro as text, nothing outside code blocks changes, however far from it.
    #[test]
    fn a_macro_that_may_be_shown_as_text_is_not_made_to_run() {
        for (held, old, new) in [
            ("shown \\{{video x}}", "\\{{", "{{"),
            ("[see {{video z}}](https://example.com)", "[see {{video z}}](https://example.com)", "{{video z}}"),
            ("`` ` {{video y}} ``", "`` ` {{video y}} ``", "{{video y}}"),
            ("a{{video x}}b", "a{", "a {"),
            ("x.{{video x}}", ".", ". "),
            // the mark stays, and no longer opens or closes
            ("_a {{video x}} b_", "_a", "_ a"),
            ("*a {{video x}} b*", "*a", "* a"),
            ("$a {{video x}} b$", "b$", "b $"),
            ("`{{q}}`", "`{", "{"),
            ("say `{{q}}` now", "now", "later"),
            ("a `x` and {{q}}", "`x` ", ""),
            ("[see [[a]] {{q}}](u)", "](u)", "] (u)"),
            ("[[a`]] {{q}} [[`b]]", "[[a`]] ", ""),
            ("say \\{{a `}} {{q}} `", "\\{{a `}} ", ""),
            // the marks open on one line and close on a later one, and only the opening line changes
            ("k1\na **b\n{{video x}}\nc** d", "a **b", "a b"),
            ("k2\n``\n{{video x}}\n``", "k2\n``", "k2"),
            ("k3\n~~b\n{{video x}}\nc~~", "k3\n~~b", "k3\nb"),
            ("k4\n==b\n{{video x}}\nc==", "k4\n==b", "k4\nb"),
            ("k3\n_b\n{{video x}}\nc_", "k3\n_b", "k3\nb"),
            // a blank line added or removed between them
            ("k1\na **b\n{{video x}}\nc** d", "**b\n", "**b\n\n"),
            ("k1\na **b\n\n{{video x}}\n\nc** d", "**b\n\n", "**b\n"),
            // and a text that holds no mark at all, beside a block that does
            ("k1\na **b\n{{video x}}\nc** d", "k1", "k0"),
        ] {
            let content = format!("{held}\nend\n```\ncode\n```");
            assert_eq!(on(&content, old, new), Err(Refused::Shown), "{held:?}: {old:?} -> {new:?}");
            assert_eq!(on(&content, "end", "done"), Err(Refused::Shown), "{held:?}");
            // the lines of a code block still change
            assert_eq!(on(&content, "code", "text"), Ok(content.replace("code", "text")), "{held:?}");
        }
        // moved off its line beside a copy that LogSeq showed
        assert_eq!(on("`{{q}}`\nend", "end", "{{q}}"), Err(Refused::Adds(Reason::Macro)));
        // a code block stays where it is between the lines
        let fenced = "a **b\n```\nx\n```\n{{q}}";
        assert_eq!(on(fenced, "a **b\n```\nx\n```", "```\nx\n```\na **b"), Err(Refused::Shown));
        let property = "agent-memory:: true\ndescription:: `{{q}}` now\nmemory-type:: feedback";
        for (old, new) in [("now", "later"), ("feedback", "user")] {
            assert_eq!(on_properties(property, old, new), Err(Refused::Shown), "{old:?}");
        }
    }

    /// Anything else in the block stops every edit of it, however far from the change.
    #[test]
    fn a_block_that_holds_anything_else_is_not_edited() {
        let latex = format!("see \\(({UUID}))");
        for (held, reason) in [
            // not a macro or a block reference that stays within its line
            ("run {{q", Reason::Macro),
            ("run {{q {x} }}", Reason::Macro),
            ("run {{q\n}}", Reason::Macro),
            ("run {{embed <b>}}", Reason::Macro),
            ("run {{q $$x}}", Reason::Macro),
            ("see ((not an id))", Reason::BlockReference),
            (latex.as_str(), Reason::BlockReference),
            ("<div>\ntext\n</div>", Reason::LineStart),
            ("<?xml\nfoo\n?>", Reason::LineStart),
            ("<![CDATA[\nfoo\n]]>", Reason::LineStart),
            ("a <div>", Reason::Html),
            ("#+BEGIN_SRC\ncode\n#+END_SRC", Reason::LineStart),
            ("a $$x$$", Reason::Latex),
            ("[:div \"x\"\n]", Reason::Hiccup),
            ("TODO call", Reason::TaskMarker),
            ("> q", Reason::LineStart),
            ("term\n: def", Reason::LineStart),
            ("- x", Reason::LineStart),
            ("| a |", Reason::LineStart),
            ("a\n:LOGBOOK:\n:END:", Reason::LineStart),
            ("a\n## b", Reason::Cut),
            ("a\u{a0}b", Reason::Character),
            ("a\n```\nb", Reason::UnclosedFence),
            // a fence LogSeq may read and the parser does not trust
            ("* step\n```\ncode\n```", Reason::Fence),
            ("```\nid:: x\n```", Reason::DroppedFromFence),
            // in a fence it is code, not the block's own line
            ("```\nid:: 12345678-9abc-4def-8123-456789abcdef\n```", Reason::DroppedFromFence),
        ] {
            let content = format!("{held}\nend word");
            assert_eq!(on(&content, "word", "term"), Err(Refused::Held(reason)), "{held:?}");
        }
    }

    #[test]
    fn a_result_that_is_not_in_that_form_is_refused() {
        let reference = format!("see (({UUID}))");
        for (content, old, new, reason) in [
            ("a x", "x", "{{embed [[p]]}}", Reason::Macro),
            ("a x", "x", reference.as_str(), Reason::BlockReference),
            ("a x", "x", "<br>", Reason::Html),
            ("a x", "x", "#+BEGIN_QUERY", Reason::Directive),
            ("a x", "x", "$$y$$", Reason::Latex),
            ("a x", "x", "[#A]", Reason::Priority),
            ("a x", "x", "SCHEDULED: <2025-01-01 Wed>", Reason::Schedule),
            ("a x", "a x", "TODO x", Reason::TaskMarker),
            ("a x", "x", "\r", Reason::Character),
            ("a x", "x", "\u{a0}y", Reason::Character),
            ("a x", "x", "y\nkey:: v", Reason::PropertyLine),
            ("a x", "a x", "> x", Reason::LineStart),
            // LogSeq would make more than one block
            ("a x", " x", "\n- y", Reason::Cut),
            ("a x", " x", "\n  ## y", Reason::Cut),
            ("a\nx- b", "x", "", Reason::Cut),
            // formed by the substitution
            ("a { {x", "{ ", "{", Reason::Macro),
            ("TOxDO call", "x", "", Reason::TaskMarker),
            ("key x:: v", " x", "", Reason::PropertyLine),
            ("a < div>", "< ", "<", Reason::Html),
        ] {
            assert_eq!(on(content, old, new), Err(Refused::Adds(reason)), "{content:?}: {old:?} -> {new:?}");
        }
    }

    #[test]
    fn the_lines_of_a_code_fence_stay_as_they_are() {
        let reference = format!("```\n(({UUID}))\n```");
        for (content, old, new) in [
            // the closing fence removed: after an id:: or a collapsed:: line, which LogSeq writes, too
            (format!("Snippet\nid:: {UUID}\n```\ncode\n```"), "code\n```", "code"),
            ("Snippet\ncollapsed:: true\n```\ncode\n```".to_owned(), "code\n```", "code"),
            // a fence added, moved apart or changed
            ("a".to_owned(), "a", "a\n```\nb\n```"),
            ("```\nx\n```".to_owned(), "```\nx", "```sh\nx"),
            ("```\nx\n```".to_owned(), "x", "x\n~~~"),
            // code made live
            (reference.clone(), reference.as_str(), &reference[4..reference.len() - 4]),
            ("`a`\n```\n{{q}}\n```".to_owned(), "\n```\n{{q}}\n```", "\n{{q}}"),
        ] {
            assert_eq!(on(&content, old, new), Err(Refused::Fences), "{content:?}: {old:?} -> {new:?}");
        }
        // after a list item or a quote the fence itself is not trusted, and nothing in the block is edited
        assert_eq!(on("* step\n```\ncode\n```", "code\n```", "code"), Err(Refused::Held(Reason::Fence)));
        assert_eq!(on("> q\n\n```\ncode\n```", "code\n```", "code"), Err(Refused::Held(Reason::LineStart)));
    }

    #[test]
    fn the_lines_logseq_writes_go_back_as_they_are() {
        let block = format!("note one\nid:: {UUID}\ncollapsed:: true\nlast");
        for (old, new) in [
            ("12345678", "0"),
            ("note one\nid", "note one\nkey"),
            ("collapsed:: true\n", ""),
            ("true\nlast", "x"),
            // the newline that keeps the line apart
            ("one\n", "one "),
            ("\nlast", " last"),
            // one more of them
        ] {
            assert_eq!(on(&block, old, new), Err(Refused::PropertyLine), "{old:?} -> {new:?}");
        }
        assert_eq!(on(&block, "last", "last\ncollapsed:: false"), Err(Refused::Adds(Reason::PropertyLine)));
        assert_eq!(on(&block, "one", "two").unwrap(), block.replace("one", "two"));
        assert_eq!(on(&block, "note one\n", "note two\n").unwrap(), block.replace("one", "two"));
        assert_eq!(on(&block, "last", "first").unwrap(), block.replace("last", "first"));
        // one of them first leaves the next line to be judged as the first, and as a later one
        let first = format!("id:: {UUID}\nTOxDO");
        assert_eq!(on(&first, "x", ""), Err(Refused::Adds(Reason::TaskMarker)));
        assert_eq!(on(&format!("id:: {UUID}\nx h"), "x", "##"), Err(Refused::Adds(Reason::Cut)));
    }

    #[test]
    fn a_block_over_the_sizes_a_memory_is_written_in_is_not_edited_or_made() {
        let line = "a".repeat(MAX_LINE_CHARS);
        assert_eq!(on("x", "x", &format!("{line}a")), Err(Refused::Adds(Reason::LineTooLong)));
        // as many characters as a text may hold
        let lines = format!("{}{}", format!("{}\n", "b".repeat(999)).repeat(MAX_TEXT_CHARS / 1_000 - 1), "c".repeat(999));
        let content = format!("{lines}x");
        assert_eq!(on(&content, "x", "y").map(|_| ()), Ok(()));
        assert_eq!(on(&content, "x", "xy"), Err(Refused::Adds(Reason::TooManyChars)));
        // counted in characters
        assert_eq!(on(&content, "x", "\u{e9}").map(|_| ()), Ok(()));
        assert_eq!(on(&format!("{lines}xy"), "xy", "x"), Err(Refused::Held(Reason::TooManyChars)));
    }

    #[test]
    fn a_value_of_the_first_block_changes_and_the_lines_are_reported_for_the_page_check() {
        let blocks = [property_block(PROPERTIES), body("Keep them short.")];
        let Ok(Plan::Replace(replacement)) = plan(&blocks, &edit("short notes", "[[Bob]] to know")) else { panic!() };
        assert_eq!(replacement.at, 0);
        assert_eq!(replacement.content.as_str(), PROPERTIES.replace("short notes", "[[Bob]] to know"));
        let pairs = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<Vec<_>>();
        let kept = [("agent-memory", "true"), ("memory-type", "feedback")];
        let properties = replacement.properties.unwrap();
        assert_eq!(properties.changed, pairs(&[("description", "Alice wants [[Bob]] to know")]));
        assert_eq!(properties.before, pairs(&[kept[0], ("description", "Alice wants short notes"), kept[1]]));
        assert_eq!(properties.after, pairs(&[kept[0], ("description", "Alice wants [[Bob]] to know"), kept[1]]));
        // a property can be dropped, and the lines can move
        assert_eq!(on_properties(PROPERTIES, "\nmemory-type:: feedback", "").unwrap(), PROPERTIES.replace("\nmemory-type:: feedback", ""));
        assert!(on_properties(PROPERTIES, "agent-memory:: true\n", "").is_err());
    }

    #[test]
    fn the_first_block_keeps_the_marker_and_stays_properties_with_no_new_key() {
        for (old, new, refusal) in [
            ("agent-memory:: true\n", "", Refused::KeptProperty),
            ("true", "false", Refused::KeptProperty),
            ("agent-memory", "agent-memories", Refused::KeptProperty),
            ("agent-memory:: true", "agent-memory:: true\nagent-memory:: true", Refused::KeptProperty),
            ("agent-memory:: true\n", "agent-memory:: true\nagent_memory:: false\n", Refused::KeptProperty),
            ("memory-type", "kind", Refused::NewKey),
            ("memory-type", "Memory-Type", Refused::NewKey),
            ("feedback", "feedback\nlearned:: today", Refused::NewKey),
            ("feedback", "feedback\ntitle:: other", Refused::KeptProperty),
            ("feedback", "feedback\nalias:: other", Refused::KeptProperty),
            ("feedback", "feedback\nid:: 1", Refused::KeptProperty),
            ("feedback", "feedback\ndescription:: again", Refused::RepeatedKey),
            ("feedback", "feedback\nplain text", Refused::NotProperties),
            ("feedback", "feedback\n\nmemory-type:: user", Refused::NotProperties),
            ("feedback", "feedback\n- a block", Refused::NotProperties),
            ("memory-type:: ", "memory-type: ", Refused::NotProperties),
            ("feedback", "", Refused::Blank),
            ("memory-type:: feedback", "memory-type::", Refused::EmptyValue),
            ("feedback", "{{x}}", Refused::Adds(Reason::Macro)),
            ("feedback", "a <br>", Refused::Adds(Reason::Html)),
            ("feedback", "a\u{a0}b", Refused::Adds(Reason::Character)),
        ] {
            assert_eq!(on_properties(PROPERTIES, old, new), Err(refusal), "{old:?} -> {new:?}");
        }
        // the lines LogSeq keeps for itself, and the keys it acts on, go back byte for byte
        let held = format!("agent-memory:: true\ntags:: a, b\nid:: {UUID}\ndescription:: d");
        assert_eq!(on_properties(&held, "a, b", "a"), Err(Refused::KeptProperty));
        assert_eq!(on_properties(&held, "12345678", "0"), Err(Refused::KeptProperty));
        assert_eq!(on_properties(&held, ":: d", ":: e").unwrap(), held.replace(":: d", ":: e"));
        // a key the person wrote their own way stays theirs
        assert_eq!(on_properties("agent-memory:: true\nMy_Key:: a", ":: a", ":: b").unwrap(), "agent-memory:: true\nMy_Key:: b");
        assert_eq!(on_properties("description:: d", ":: d", ":: e"), Err(Refused::KeptProperty));
    }

    /// Every edit a review of #920 found that merged the following blocks into the edited one, or made shown text run.
    #[test]
    fn no_edit_a_review_found_is_made() {
        let later_id = format!("Snippet\nid:: {UUID}\n```\ncode\n```");
        for (content, old, new) in [
            ("<div>\ntext\n</div>", "<div>\ntext\n</div>", "</div>\ntext\n<div>"),
            ("#+BEGIN_SRC\ncode\n#+END_SRC", "#+BEGIN_SRC\ncode\n#+END_SRC", "#+END_SRC\ncode\n#+BEGIN_SRC"),
            ("```\nfoo\n```\n<div>\ntext\n</div>", "foo\n```\n<div>\ntext\n</div>", "foo\n</div>\n```\n<div>\ntext"),
            ("<?xml\nfoo\n?>", "foo\n?>", "foo"),
            ("<![CDATA[\nfoo\n]]>", "foo\n]]>", "foo"),
            ("x <?xml\nfoo\n?>", "foo\n?>", "foo"),
            ("[:div \"x\"\n]", "\n]", ""),
            (later_id.as_str(), "code\n```", "code"),
            ("Snippet\ncollapsed:: true\n```\ncode\n```", "code\n```", "code"),
            ("* step\n```\ncode\n```", "code\n```", "code"),
            ("> q\n\n```\ncode\n```", "code\n```", "code"),
            ("shown \\{{video x}}", "\\{{", "{{"),
            ("[see {{video z}}](https://example.com)", "[see {{video z}}](https://example.com)", "{{video z}}"),
            ("`` ` {{video y}} ``", "`` ` {{video y}} ``", "{{video y}}"),
            ("a{{video x}}b", "a{", "a {"),
        ] {
            assert!(on(content, old, new).is_err(), "{content:?}: {old:?} -> {new:?}");
            // with a macro or a block reference in the block too
            for beside in ["run {{q}}".to_owned(), format!("see (({UUID}))"), "`{{q}}`".to_owned()] {
                for content in [format!("{beside}\n{content}"), format!("{content}\n{beside}")] {
                    assert!(on(&content, old, new).is_err(), "{content:?}: {old:?} -> {new:?}");
                }
            }
        }
        let held = "agent-memory:: true\n<div>\ntext\n</div>";
        for (old, new) in [("text\n</div>", "text"), ("<div>\ntext\n</div>", "</div>\ntext\n<div>")] {
            assert_eq!(on_properties(held, old, new), Err(Refused::NotProperties), "{old:?} -> {new:?}");
        }
    }

    /// A first block written by hand can hold more than properties: then none of it is edited.
    #[test]
    fn a_first_block_that_holds_anything_else_is_not_edited() {
        let held = "agent-memory:: true\n<div>\ntext\n</div>";
        for (old, new) in [("\n</div>", ""), ("<div>\ntext\n</div>", "</div>\ntext\n<div>"), ("text", "more")] {
            assert_eq!(on_properties(held, old, new), Err(Refused::NotProperties), "{old:?} -> {new:?}");
        }
        for (line, refusal) in [
            ("description:: {{q {x}}}", Refused::Held(Reason::Macro)),
            ("description:: <b>a</b>", Refused::Held(Reason::Html)),
            ("", Refused::NotProperties),
            (":LOGBOOK:", Refused::NotProperties),
        ] {
            let held = format!("agent-memory:: true\n{line}\nmemory-type:: feedback");
            assert_eq!(on_properties(&held, "feedback", "user"), Err(refusal), "{line:?}");
        }
    }
}
