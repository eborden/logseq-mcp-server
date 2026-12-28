//! `str_replace` (ADR-0047 point 5): what a replacement does to the blocks of a memory, or why it is refused. Pure:
//! nothing here calls LogSeq.

use std::collections::BTreeMap;
use std::fmt;

use crate::memory::file_text::{
    BUILT_IN_KEYS, MARKER_KEY, MAX_LINE_CHARS, MAX_TEXT_CHARS, PADDING, Reason, Refusal, TASK_MARKERS, code_lines,
    findings, inline, property_line, splits, unusual,
};

/// What takes the lines after it until its end (`docs/logseq-behaviour.md`, "Writing"): with fewer of these in a block,
/// one may have lost its end, and LogSeq would then merge the blocks that follow into it.
const SPANS: [&str; 9] = ["#+", "$$", "\\begin", "\\end", "\\[", "\\]", "\\(", "\\)", "[:"];

/// What, around a macro or a reference, can make LogSeq read it as text: an escape, code, a link, math, HTML, emphasis
/// and the like. LogSeq also shows one as text when a letter or a mark stands right before it (probed on the fixture,
/// #920).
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
    /// LogSeq would make more than one block of the result
    Splits,
    /// The match touches a property line of a content block
    PropertyLine,
    /// The result holds something a memory is not written with, which the block did not hold
    Adds(Reason),
    /// What stands around a macro or a reference the block holds would change
    Requoted,
    /// A line of markup that runs over lines, such as its end, would be removed, changed or moved
    Markup,
    /// A line of the first block that goes back as it is would not
    KeptProperty,
    /// The first block would hold a line that is not a property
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
            Refused::Splits => f.write_str(
                "the block would be split: LogSeq makes a new block of a later line that starts with - or #, outside a closed \
                 code fence",
            ),
            Refused::PropertyLine => f.write_str("old_str touches a property line (key:: value) of the block, which goes back as it is"),
            Refused::Adds(reason) => write!(f, "the result would hold what a memory is not written with: {}", Refusal { line: None, reason: *reason }),
            Refused::Requoted => f.write_str(
                "the block holds a macro or block reference, and the replacement changes what stands around it, which could turn \
                 text into one that runs; leave the character right before it, and the block's \\ ` [ ] ( ) $ < > @ = ~ * _ ^ \
                 characters, as they are",
            ),
            Refused::Markup => f.write_str(
                "the replacement removes, changes or moves a line of markup that runs over lines (#+, $$, \\begin, [:, HTML or a \
                 : line), which could make LogSeq merge the blocks that follow into this one; edit only the lines between",
            ),
            Refused::KeptProperty => f.write_str(
                "agent-memory:: true and the property lines LogSeq acts on (id, title, alias, tags and the like) go back exactly \
                 as they are",
            ),
            Refused::NotProperties => f.write_str("the first block holds the page's properties, so every line of it stays a key:: value line"),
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
    judge_text(held, &result)?;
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

/// What any block's result must be.
fn judge_text(held: &str, result: &str) -> Result<(), Refused> {
    if result.chars().nth(MAX_TEXT_CHARS).is_some() && result.chars().count() > held.chars().count() {
        return Err(Refused::Adds(Reason::TooManyChars));
    }
    if more(held.split('\n'), result.split('\n')).iter().any(|line| line.chars().nth(MAX_LINE_CHARS).is_some()) {
        return Err(Refused::Adds(Reason::LineTooLong));
    }
    if !more(held.chars().filter(|&c| unusual(c)), result.chars().filter(|&c| unusual(c))).is_empty() {
        return Err(Refused::Adds(Reason::Character));
    }
    // LogSeq drops the blanks at the ends, and may take more for a blank than the outline does: none is moved there
    let bare = |text: &str| text.trim() == text && !text.starts_with('\u{feff}');
    if result.trim_matches(PADDING) != result || (bare(held) && !bare(result)) {
        return Err(Refused::Blank);
    }
    if splits(result) {
        return Err(Refused::Splits);
    }
    Ok(())
}

/// A `key:: value` line, or a `:key:` line of a drawer.
fn is_property(line: &str) -> bool {
    let drawer = line.trim_start().strip_prefix(':').and_then(|rest| rest.split_once(':'));
    property_line(line).is_some() || drawer.is_some_and(|(key, _)| !key.is_empty() && !key.contains(char::is_whitespace))
}

/// The property lines of a content block, each with the bytes it takes.
fn property_lines(content: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    let mut at = 0;
    let mut found = Vec::new();
    for (line, code) in content.split('\n').zip(code_lines(content)) {
        if !code && is_property(line) {
            found.push((at..at + line.len(), line));
        }
        at += line.len() + 1;
    }
    found
}

fn judge_content(held: &str, result: &str, matched: std::ops::Range<usize>) -> Result<(), Refused> {
    let properties = property_lines(held);
    let touched = properties.iter().any(|(line, _)| matched.start < line.end && line.start < matched.end);
    let kept = property_lines(result);
    // every one goes back as a whole line, and as a property still
    if touched || !more(kept.iter().map(|(_, line)| *line), properties.iter().map(|(_, line)| *line)).is_empty() {
        return Err(Refused::PropertyLine);
    }
    let (held, result) = masked(held, result)?;
    let new = more(judged(&held), judged(&result));
    if let Some((reason, _)) = new.first() {
        return Err(Refused::Adds(*reason));
    }
    keeps_markup(&held, &result)
}

/// The lines that hold a part of markup that runs over lines, in order, each with whether it is in a code block.
/// `comment` and `hiccup` are whether the block holds what an arrow or a bracket would end.
fn markup_lines(content: &str, comment: bool, hiccup: bool) -> Vec<(bool, &str)> {
    let tag = |after: &str| after.starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c));
    let marks = |line: &str| {
        SPANS.iter().any(|mark| line.contains(mark))
            || line.split('<').skip(1).any(tag)
            || (comment && line.contains("-->"))
            || (hiccup && line.contains(']'))
            // a drawer's own lines, and a definition
            || (line.trim_start().starts_with(':') && (is_property(line) || is_definition(line)))
    };
    content.split('\n').zip(code_lines(content)).filter(|(line, _)| marks(line)).map(|(line, code)| (code, line)).collect()
}

/// Markup that runs over lines ends where its end stands, so with that line gone, changed or moved LogSeq may read the
/// blocks that follow into this one. Its lines go back as they are and in their order, those shown as code included,
/// unless the block holds none outside code.
fn keeps_markup(held: &str, result: &str) -> Result<(), Refused> {
    let (comment, hiccup) = (held.contains("<!--"), held.contains("[:"));
    let (before, after) = (markup_lines(held, comment, hiccup), markup_lines(result, comment, hiccup));
    let live = before.iter().chain(&after).any(|&(code, _)| !code);
    if live && before != after {
        return Err(Refused::Markup);
    }
    // a definition takes what follows it, so from the first one on the block stays as it is
    let from_first = |content: &str| content.split('\n').skip_while(|line| !is_definition(line)).map(str::to_owned).collect::<Vec<_>>();
    if definitions(result) > definitions(held) || (definitions(result) > 0 && from_first(held) != from_first(result)) {
        return Err(Refused::Markup);
    }
    Ok(())
}

fn is_definition(line: &str) -> bool {
    line.trim_start().strip_prefix(':').is_some_and(|rest| rest.starts_with([' ', '\t']))
}

/// The `: ` lines that stand right under another line: LogSeq reads a definition list there, which takes the blocks that
/// follow in the file.
fn definitions(content: &str) -> usize {
    let lines: Vec<&str> = content.split('\n').collect();
    lines.windows(2).filter(|pair| !pair[0].trim().is_empty() && is_definition(pair[1])).count()
}

/// Everything in a content that a memory is not written with, each under what makes it the same one after an edit
/// elsewhere in its line. The markup of a line is judged apart from where the line starts, since a finding about its
/// start says nothing of the rest.
fn judged(content: &str) -> Vec<(Reason, &str)> {
    let found = findings(content).into_iter().map(|finding| {
        let key = match finding.reason {
            // the text of a task or a quote is not what makes it one
            Reason::TaskMarker => finding.text.split_whitespace().find(|word| TASK_MARKERS.contains(word)),
            Reason::LineStart => finding.text.split_whitespace().next(),
            _ => None,
        };
        (finding.reason, key.unwrap_or(finding.text))
    });
    let marked = content.split('\n').zip(code_lines(content)).filter(|(_, code)| !code);
    let marked = marked.filter_map(|(line, _)| inline(line).map(|reason| (reason, line)));
    // a line with markup is found both ways, and counts as often in each content
    found.chain(marked).collect()
}

/// A `{{...}}` macro or a `((...))` reference outside a code block.
#[derive(Debug)]
struct Construct<'a> {
    at: std::ops::Range<usize>,
    text: &'a str,
    reason: Reason,
}

/// The macros and references of `content` that are not in a code block, one inside another counted with it. An opening
/// that nothing closes is none, and hides none inside it.
fn constructs(content: &str) -> Vec<Construct<'_>> {
    let mut pairs = Vec::new();
    for (open, close, reason) in [(b"{{", b"}}", Reason::Macro), (b"((", b"))", Reason::BlockReference)] {
        let (mut opened, mut at) = (Vec::new(), 0);
        let bytes = content.as_bytes();
        while at + 1 < bytes.len() {
            if &bytes[at..at + 2] == open {
                opened.push(at);
                at += 2;
            } else if &bytes[at..at + 2] == close {
                pairs.extend(opened.pop().map(|from| (from, at + 2, reason)));
                at += 2;
            } else {
                at += 1;
            }
        }
    }
    pairs.sort_unstable_by_key(|&(from, ..)| from);
    let code = code_lines(content);
    let mut found: Vec<Construct<'_>> = Vec::new();
    let (mut line, mut seen) = (0, 0);
    for (from, end, reason) in pairs {
        if found.last().is_some_and(|last| from < last.at.end) {
            continue;
        }
        line += content[seen..from].matches('\n').count();
        seen = from;
        if !code[line] {
            found.push(Construct { at: from..end, text: &content[from..end], reason });
        }
    }
    found
}

/// A [`QUOTES`] character, and after a `\` the character it may escape.
type Quote = (char, Option<char>);

/// A construct, the number of quoting characters before it and the character right before it (`None` for a space or the
/// start of a line).
type Placed<'a> = (&'a str, usize, Option<char>);

/// The quoting characters of `content` outside its code blocks and `found`, and where each construct stands.
fn surroundings<'a>(content: &str, found: &[Construct<'a>]) -> (Vec<Quote>, Vec<Placed<'a>>) {
    let (mut quotes, mut placed) = (Vec::new(), Vec::new());
    let mut next = found.iter().peekable();
    let (mut at, mut inside_to) = (0, 0);
    for (line, code) in content.split('\n').zip(code_lines(content)) {
        for (offset, c) in line.char_indices() {
            let here = at + offset;
            if let Some(construct) = next.next_if(|construct| construct.at.start == here) {
                let before = content[..here].chars().next_back().filter(|c| !matches!(c, ' ' | '\t' | '\n'));
                placed.push((construct.text, quotes.len(), before));
                inside_to = construct.at.end;
            }
            if !code && here >= inside_to && QUOTES.contains(&c) {
                quotes.push((c, content[here + c.len_utf8()..].chars().next().filter(|_| c == '\\')));
            }
        }
        at += line.len() + 1;
    }
    (quotes, placed)
}

/// Both contents with their macros, references and unusual characters replaced by a letter, so that editing the text
/// around one that the block holds is not read as adding it. Refused when the result holds one the block did not (another
/// text, or one more of the same), or when what could make one of them read as text is no longer as it was around it:
/// whether LogSeq runs it is not guessed at.
fn masked(held: &str, result: &str) -> Result<(String, String), Refused> {
    let (before, after) = (constructs(held), constructs(result));
    let texts = |found: &[Construct<'_>]| found.iter().map(|c| c.text.to_owned()).collect::<Vec<_>>();
    let added = more(texts(&before), texts(&after));
    if let Some(added) = added.first() {
        let reason = after.iter().find(|construct| construct.text == added).map_or(Reason::Macro, |construct| construct.reason);
        return Err(Refused::Adds(reason));
    }
    if !after.is_empty() {
        let ((quotes, placed), (quotes_now, placed_now)) = (surroundings(held, &before), surroundings(result, &after));
        if quotes != quotes_now || !more(placed, placed_now).is_empty() {
            return Err(Refused::Requoted);
        }
    }
    let mask = |content: &str, found: &[Construct<'_>]| -> String {
        let mut out = String::new();
        let mut from = 0;
        for construct in found {
            out.push_str(&content[from..construct.at.start]);
            out.push('x');
            from = construct.at.end;
        }
        out.push_str(&content[from..]);
        // [`judge_text`] has seen that the result holds no more of them than the block did
        out.chars().map(|c| if unusual(c) { 'x' } else { c }).collect()
    };
    Ok((mask(held, &before), mask(result, &after)))
}

/// A property key as LogSeq reads it.
fn normalized(key: &str) -> String {
    key.to_lowercase().replace('_', "-")
}

/// Whether a line of the first block goes back exactly as it is.
fn is_kept(line: &str) -> bool {
    match property_line(line) {
        Some((key, _)) => {
            let key = normalized(key);
            key == MARKER_KEY || BUILT_IN_KEYS.iter().any(|built_in| normalized(built_in) == key)
        }
        None => is_property(line),
    }
}

/// The first block holds the page's properties (ADR-0047 point 5): a line the replacement changes or adds gives a new
/// value to a key the block has.
fn judge_properties(held: &str, result: &str) -> Result<PropertyEdit, Refused> {
    if !more(result.split('\n'), held.split('\n').filter(|line| is_kept(line))).is_empty() {
        return Err(Refused::KeptProperty);
    }
    let pairs = |lines: &[&str]| -> Vec<(String, String)> {
        lines.iter().filter_map(|line| property_line(line)).map(|(key, value)| (key.to_owned(), value.to_owned())).collect()
    };
    let lines = |content: &'_ str| content.split('\n').map(str::to_owned).collect::<Vec<_>>();
    let (before, after) = (lines(held), lines(result));
    let before: Vec<&str> = before.iter().map(String::as_str).collect();
    let after: Vec<&str> = after.iter().map(String::as_str).collect();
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
    let (masked_held, masked_result) = masked(held, result)?;
    // the block's text is all an update leaves of the page's properties
    let marks = |line: &str| property_line(line).is_some_and(|(key, value)| normalized(key) == MARKER_KEY && value == "true");
    if !result.split('\n').any(marks) {
        return Err(Refused::KeptProperty);
    }
    let marked = |content: &str| content.split('\n').filter_map(|line| inline(line).map(|reason| (reason, line.to_owned()))).collect::<Vec<_>>();
    if let Some((reason, _)) = more(marked(&masked_held), marked(&masked_result)).first() {
        return Err(Refused::Adds(*reason));
    }
    Ok(PropertyEdit { changed: pairs(&changed), before: old, after: new })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::file_text::Reason;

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
            // whatever new_str holds: nothing is written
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

    #[test]
    fn a_match_that_touches_a_property_line_of_a_content_block_is_refused() {
        let block = "note one\nid:: 12345678-9abc-4def-8123-456789abcdef\ncollapsed:: true\nlast";
        for (old, new) in [
            ("12345678", "0"),
            ("note one\nid", "note one\nkey"),
            ("collapsed:: true\n", ""),
            ("true\nlast", "x"),
            // the newline that keeps the line apart
            ("one\n", "one "),
            ("\nlast", " last"),
        ] {
            assert_eq!(on(block, old, new), Err(Refused::PropertyLine), "{old:?} -> {new:?}");
        }
        // the property lines go back byte for byte
        assert_eq!(on(block, "one", "two").unwrap(), block.replace("one", "two"));
        assert_eq!(on(block, "note one\n", "note two\n").unwrap(), block.replace("one", "two"));
        assert_eq!(on(block, "last", "first").unwrap(), block.replace("last", "first"));
        // a drawer line is one too
        assert_eq!(on("a\n:LOGBOOK:\nCLOCK: x\n:END:", ":LOGBOOK:", "x"), Err(Refused::PropertyLine));
        // a line of a code block is no property
        assert_eq!(on("a\n```\nkey:: v\n```", "key:: v", "key:: w").unwrap(), "a\n```\nkey:: w\n```");
        // and a fence opened around one makes it code, which changes it
        assert_eq!(on("a\nb\nid:: x\n```\n```", "b\n", "```\n"), Err(Refused::PropertyLine));
    }

    #[test]
    fn a_block_stays_one_block() {
        for (content, old, new) in [
            ("a x", " x", "\n- y"),
            ("a x", " x", "\n  ## y"),
            ("a x", " x", "\n\t-"),
            ("a\nx- b", "x", ""),
            ("a\n-b", "-b", "- b"),
            // the closing fence removed, or the opening one
            ("a\n```\n- b\n```\nc", "\n```\nc", "\nc"),
            ("a\n```\n- b\n```", "a\n```", "a"),
            // a cut the block already has a finding for does not excuse the one in the result
            ("{{q}}\n```\n- a\n```", "\n- a\n```", "\n- a"),
            ("a {{q}}\n```\n- b\n```", "a", "c"),
            ("a\n```\n- b", "a", "c"),
            // the line LogSeq would not judge because it holds an unusual character
            ("a\n```\n- b\u{a0}\nc\n```", "\nc\n```", "\nc"),
        ] {
            assert_eq!(on(content, old, new), Err(Refused::Splits), "{content:?}: {old:?} -> {new:?}");
        }
        assert_eq!(on("a\n```\n- b\n```", "- b", "- c").unwrap(), "a\n```\n- c\n```");
        assert_eq!(on("a b", " b", "\n#tag").unwrap(), "a\n#tag");
        assert_eq!(on("x", "x", "## h").unwrap(), "## h");
    }

    #[test]
    fn what_a_memory_does_not_store_is_refused_when_the_call_adds_it() {
        let reference = format!("see (({UUID}))");
        for (content, old, new, reason) in [
            ("a x", "x", "{{embed [[p]]}}", Reason::Macro),
            ("a x", "x", &reference, Reason::BlockReference),
            ("a x", "x", "<br>", Reason::Html),
            ("a x", "x", "#+BEGIN_QUERY", Reason::Directive),
            ("a x", "x", "$$y$$", Reason::Latex),
            ("a x", "x", "[#A]", Reason::Priority),
            ("a x", "x", "SCHEDULED: <2025-01-01 Wed>", Reason::Schedule),
            ("a x", "a x", "TODO x", Reason::TaskMarker),
            ("a x", "x", "\r", Reason::Character),
            ("a x", "x", "\u{a0}y", Reason::Character),
            ("a x", "x", "y\n```", Reason::UnclosedFence),
            ("a x", "x", "y\nkey:: v", Reason::PropertyLine),
            ("a x", "a x", "> x", Reason::LineStart),
            ("```\nx\n```", "x", "id:: y", Reason::DroppedFromFence),
            // formed by the substitution
            ("a { {x}}", "{ ", "{", Reason::Macro),
            ("TOxDO call", "x", "", Reason::TaskMarker),
            ("key x:: v", " x", "", Reason::PropertyLine),
            ("a < div>", "< ", "<", Reason::Html),
            // a second identical line counts as added
            ("> q\nend", "end", "> q", Reason::LineStart),
            ("x <br>\nend", "end", "x <br>", Reason::Html),
            // a macro's own text changed, or copied
            ("run {{query a}} now", "query a", "query b", Reason::Macro),
            ("run {{query\nalpha}} now", "alpha", "beta", Reason::Macro),
            ("run {{q}} now", "now", "{{q}}", Reason::Macro),
            // a priority block stays one, but DONE is not the TODO it was
            ("TODO call", "TODO", "DONE", Reason::TaskMarker),
            // a quote carries no right to what a line of text could not hold
            ("> q", "q", "<br>", Reason::Html),
        ] {
            assert_eq!(on(content, old, new), Err(Refused::Adds(reason)), "{content:?}: {old:?} -> {new:?}");
        }
    }

    /// Markup that takes the lines after it until its end: with the end gone, LogSeq would merge the blocks that follow.
    #[test]
    fn the_end_of_markup_that_takes_the_lines_after_it_is_not_removed() {
        for (content, old, new) in [
            ("#+BEGIN_SRC\ncode\n#+END_SRC", "\n#+END_SRC", ""),
            ("<div>\ntext\n</div>", "\n</div>", ""),
            ("$$\nx\n$$", "\n$$", ""),
        ] {
            assert_eq!(on(content, old, new), Err(Refused::Markup), "{content:?}");
        }
        assert_eq!(on("#+BEGIN_SRC\ncode\n#+END_SRC", "code", "more code").unwrap(), "#+BEGIN_SRC\nmore code\n#+END_SRC");
    }

    #[test]
    fn markup_that_runs_over_lines_is_not_reordered_or_moved_into_code() {
        for (content, old, new) in [
            ("<div>\ntext\n</div>", "<div>\ntext\n</div>", "</div>\ntext\n<div>"),
            ("#+BEGIN_SRC\ncode\n#+END_SRC", "#+BEGIN_SRC\ncode\n#+END_SRC", "#+END_SRC\ncode\n#+BEGIN_SRC"),
            // the end moved up into a code block the block holds above its start
            ("```\nfoo\n```\n<div>\ntext\n</div>", "foo\n```\n<div>\ntext\n</div>", "foo\n</div>\n```\n<div>\ntext"),
            // the end of hiccup is a bracket alone
            ("[:div \"x\"\n]\nmore", "\n]", ""),
            // a definition list keeps what follows it
            ("a\n: def\nend", "\nend", ""),
        ] {
            assert_eq!(on(content, old, new), Err(Refused::Markup), "{content:?}: {old:?} -> {new:?}");
        }
        assert_eq!(on("term\n\n:\tdef", "term\n\n", "term\n"), Err(Refused::Markup));
        assert_eq!(on("<div>\ntext\n</div>", "text", "more").unwrap(), "<div>\nmore\n</div>");
        assert_eq!(on("a\n: def", "a", "b").unwrap(), "b\n: def");
        // code in a block with no markup outside code is only text
        assert_eq!(on("```\nVec<u8>\n```", "u8", "u16").unwrap(), "```\nVec<u16>\n```");
    }

    #[test]
    fn a_macro_written_as_text_is_not_made_to_run() {
        let reference = format!("(({UUID}))");
        let swapped = |content: String, old: &str, new: &str| (content, old.to_owned(), new.to_owned());
        for (content, old, new) in [
            swapped("shown \\{{video x}}".to_owned(), "\\{{", "{{"),
            swapped("[see {{video z}}](https://example.com)".to_owned(), "[see {{video z}}](https://example.com)", "{{video z}}"),
            swapped("`` ` {{video y}} ``".to_owned(), "`` ` {{video y}} ``", "{{video y}}"),
            swapped("`{{q}}`".to_owned(), "`{{q}}`", "{{q}}"),
            swapped("`{{q}}`".to_owned(), "}}`", "}}"),
            swapped("``{{q}}``".to_owned(), "``{{q}}``", "{{q}}"),
            // the escape moved off the braces
            swapped("a \\{{video x}}".to_owned(), "a \\", "\\a "),
            // the quoting is on another line
            swapped("a `\n{{q}}\n` b".to_owned(), "a `", "a"),
            // emphasis and math show one as text, at any distance
            swapped("a *{{video x}}* b".to_owned(), "*{{video x}}*", "{{video x}}"),
            swapped("_a {{video x}} b_".to_owned(), "_a", "a"),
            swapped("2*3 {{video x}} 4*5".to_owned(), "2*3", "6"),
            swapped("$a {{video x}} b$".to_owned(), "$a", "a"),
            // and so does a letter or a mark right before it
            swapped("a{{video x}}b".to_owned(), "a{", "a {"),
            swapped("x.{{video x}}".to_owned(), "x.", "x "),
            swapped("a,{{video x}}".to_owned(), ",", " "),
            swapped(format!("shown \\{reference}"), "shown \\", "shown "),
            swapped(format!("`` ` {reference} ``"), "`` ` ", ""),
            // a block's own code block removed
            swapped(format!("``` {{.x}}\n{reference}\n```"), "``` {.x}\n", ""),
        ] {
            let refused = on(&content, &old, &new);
            assert!(matches!(refused, Err(Refused::Requoted | Refused::Adds(_))), "{content:?}: {old:?} -> {new:?}: {refused:?}");
        }
        // the words around one are edited, and one is removed with its quoting
        assert_eq!(on("(see {{q}}) today", "today", "now").unwrap(), "(see {{q}}) now");
        assert_eq!(on("use `{{q}}` here", "`{{q}}` ", "").unwrap(), "use here");
        assert_eq!(on("`{{q}}` x", "x", "y").unwrap(), "`{{q}}` y");
    }

    #[test]
    fn what_the_block_already_holds_goes_back_and_new_str_may_carry_it_over() {
        let reference = format!("(({UUID}))");
        for (content, old, new) in [
            (format!("see {reference} here"), format!("see {reference} here"), format!("look at {reference} now")),
            ("run {{q}} now".to_owned(), "now".to_owned(), "today".to_owned()),
            ("run {{q}} now".to_owned(), "run {{q}} now".to_owned(), "{{q}} runs".to_owned()),
            ("drop {{q}} this".to_owned(), "{{q}} ".to_owned(), String::new()),
            ("TODO buy milk".to_owned(), "milk".to_owned(), "bread".to_owned()),
            ("> quoted words".to_owned(), "words".to_owned(), "text".to_owned()),
            ("a\u{a0}b and c".to_owned(), "c".to_owned(), "d".to_owned()),
            ("x <br>\ny".to_owned(), "y".to_owned(), "z".to_owned()),
            ("key:: v\nand x".to_owned(), "x".to_owned(), "y".to_owned()),
        ] {
            assert_eq!(on(&content, &old, &new).unwrap(), content.replacen(&old, &new, 1), "{content:?}");
        }
    }

    #[test]
    fn a_block_and_a_line_stay_within_the_sizes_a_memory_is_written_in() {
        let line = "a".repeat(MAX_LINE_CHARS);
        assert_eq!(on("x", "x", &format!("{line}a")), Err(Refused::Adds(Reason::LineTooLong)));
        let lines = format!("{}\n", "b".repeat(999)).repeat(MAX_TEXT_CHARS / 1_000);
        let content = format!("{lines}x");
        assert_eq!(on(&content, "x", "y").map(|_| ()), Ok(()));
        assert_eq!(on(&content, "x", "xy"), Err(Refused::Adds(Reason::TooManyChars)));
        // a block that was already over may still shrink
        let big = format!("{lines}{lines}x");
        assert_eq!(on(&big, "x", "").map(|_| ()), Err(Refused::Blank));
        assert_eq!(on(&big, "\nx", "").map(|_| ()), Ok(()));
        // counted in characters: as many bytes, and one character more
        let over = format!("{lines}\u{e9}x");
        assert_eq!(on(&over, "\u{e9}", "ab"), Err(Refused::Adds(Reason::TooManyChars)));
    }

    /// The first block's text is all an update leaves of the page's properties.
    #[test]
    fn a_first_block_that_would_not_hold_the_marker_is_not_rewritten() {
        assert_eq!(on_properties("description:: d", ":: d", ":: e"), Err(Refused::KeptProperty));
        assert_eq!(on_properties("agent-memory:: false\ndescription:: d", ":: d", ":: e"), Err(Refused::KeptProperty));
    }

    #[test]
    fn a_blank_logseq_might_trim_is_not_moved_to_an_end() {
        for (content, old, new) in [("a\u{a0}b", "a", ""), ("a\u{a0}b", "b", ""), ("x\u{feff}b", "x", "")] {
            assert_eq!(on(content, old, new), Err(Refused::Blank), "{content:?}");
        }
        // one that was at the end already stays there
        assert_eq!(on("a b\u{a0}", "a", "c").unwrap(), "c b\u{a0}");
    }

    #[test]
    fn a_definition_list_is_not_formed_and_an_arrow_is_only_text() {
        assert_eq!(on("term\n\n: def", "term\n\n", "term\n"), Err(Refused::Markup));
        assert_eq!(on("a --> b", "-->", "->").unwrap(), "a -> b");
        assert_eq!(on("x <!-- c\n-->", "\n-->", ""), Err(Refused::Markup));
    }

    #[test]
    fn a_macro_is_found_inside_one_that_is_not_closed() {
        assert_eq!(on("x {{\n{{a}} y", "y", "z").unwrap(), "x {{\n{{a}} z");
        assert_eq!(on("x {{\n{{a}} y", "a}}", "b}}"), Err(Refused::Adds(Reason::Macro)));
        let many = "{{ ".repeat(600);
        assert_eq!(on(&format!("{many}\nend"), "end", "fin").map(|_| ()), Ok(()));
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
            ("memory-type:: ", "memory-type: ", Refused::NotProperties),
            ("feedback", "", Refused::Blank),
            ("memory-type:: feedback", "memory-type::", Refused::EmptyValue),
            ("feedback", "{{x}}", Refused::Adds(Reason::Macro)),
            ("feedback", "a <br>", Refused::Adds(Reason::Html)),
            ("feedback", "a\u{a0}b", Refused::Adds(Reason::Character)),
            ("feedback", "feedback\n- a block", Refused::Splits),
        ] {
            assert_eq!(on_properties(PROPERTIES, old, new), Err(refusal), "{old:?} -> {new:?}");
        }
        // the lines LogSeq keeps for itself, and the keys it acts on, go back byte for byte
        let held = "agent-memory:: true\ntags:: a, b\nid:: 12345678-9abc-4def-8123-456789abcdef\ndescription:: d";
        assert_eq!(on_properties(held, "a, b", "a"), Err(Refused::KeptProperty));
        assert_eq!(on_properties(held, "12345678", "0"), Err(Refused::KeptProperty));
        assert_eq!(on_properties(held, ":: d", ":: e").unwrap(), held.replace(":: d", ":: e"));
        // a key the person wrote their own way stays theirs
        assert_eq!(on_properties("agent-memory:: true\nMy_Key:: a", ":: a", ":: b").unwrap(), "agent-memory:: true\nMy_Key:: b");
        // a macro a value already holds is carried over
        assert!(on_properties("agent-memory:: true\ndescription:: {{q}} a", " a", " b").is_ok());
    }
}
