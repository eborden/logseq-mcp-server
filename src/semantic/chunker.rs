//! The outline-aware chunker (#787): a page's block tree in, the texts worth embedding out.
//!
//! An outliner page is a tree of short blocks, and a fixed token window cuts across its meaning.
//! So a chunk here follows the outline:
//! - it starts with its context, `page title > ancestor > ancestor`, so a short block still says
//!   what it is about;
//! - a subtree that fits the target size is one chunk, anchored at its root block;
//! - a larger one gives its root block's own text a chunk and goes on into its children, which carry
//!   that block in their breadcrumb;
//! - small siblings are merged up to the target size;
//! - a block too long for one chunk is split on paragraph, then sentence, then word boundaries;
//! - a journal day is one chunk unless it exceeds the cap.
//!
//! It is a pure function: no LogSeq call, no clock, no I/O. Sizes count code points (`chars()`),
//! as `snippet.rs` does, so a cut never lands inside a code point. Nothing is resolved: `[[links]]`,
//! `#tags` and `((uuid))` stay as written.
//!
//! The anchor of a chunk is the uuid of its first block, which is what a result links to. The
//! pieces of one split block all carry that block's uuid, so a store must not key a chunk by its
//! anchor alone.

use crate::edn::BlockUuid;
use crate::snippet::first_chars;

/// Bumped on any change in what [`chunk_page`] returns for some page (a constant below, the
/// breadcrumb, the splitting rules). The index manifest records it, so a bump rebuilds the index.
pub const CHUNKER_VERSION: u32 = 1;

/// The size small siblings are merged up to, and the size a subtree must fit to become one chunk,
/// in characters, breadcrumb included. About 200 tokens of English, short enough that one chunk
/// is about one idea. A starting value: the retrieval eval (sub-issue of #781) tunes it, and any
/// change bumps [`CHUNKER_VERSION`].
pub const TARGET_CHUNK_CHARS: usize = 800;

/// No chunk is longer than this, in characters, breadcrumb included: about 400 tokens of English,
/// under the context of the small embedding models (512 tokens). A block that does not fit is
/// split, and a journal day over it falls back to the outline rules.
pub const MAX_CHUNK_CHARS: usize = 1600;

/// The page title in a breadcrumb is cut to this many characters.
const TITLE_MAX_CHARS: usize = 100;

/// An ancestor in a breadcrumb is its first line, cut to this many characters.
const CRUMB_MAX_CHARS: usize = 60;

/// The ancestors of a breadcrumb take at most this many characters, separators included. The
/// outermost ones past it are replaced by `...`. With the title this bounds the breadcrumb at about
/// 350 characters, so the block text always has about 1250 of [`MAX_CHUNK_CHARS`] left.
const CRUMBS_MAX_CHARS: usize = 240;

const SEPARATOR: &str = " > ";
const ELLIPSIS: &str = "...";

/// Properties dropped from a block that has text of its own: they are bookkeeping, and a uuid or a
/// fold flag in the text would only add noise to the embedding. Any other property stays as written.
const BOOKKEEPING_PROPERTIES: [&str; 2] = ["id", "collapsed"];

/// A page as the chunker reads it. The caller parses LogSeq's answer into this (the uuids are
/// checked there, at the boundary).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub name: String,
    pub is_journal: bool,
    /// The top-level blocks, in page order.
    pub blocks: Vec<Block>,
}

/// A block with its children, in page order. `content` is the text as LogSeq stores it, properties included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub uuid: BlockUuid,
    pub content: String,
    pub children: Vec<Block>,
}

/// A text to embed, and the block a result links to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub block_uuid: BlockUuid,
    pub text: String,
}

/// The chunks of a page, in document order. The same page always gives the same chunks. No chunk
/// is empty or longer than [`MAX_CHUNK_CHARS`]; a page with no text gives none.
pub fn chunk_page(page: &Page) -> Vec<Chunk> {
    let title = shorten(first_line(&page.name), TITLE_MAX_CHARS);
    if page.is_journal
        && let Some(day) = whole_journal_day(&title, &page.blocks)
    {
        return day;
    }
    let mut units = Vec::new();
    let mut groups = Groups::default();
    let root = groups.fresh();
    walk(&page.blocks, &title, &[], root, &mut groups, &mut units);
    units.into_iter().map(Unit::into_chunk).collect()
}

/// A journal day as one chunk, when it fits the cap. `None` when it doesn't, and the day is
/// chunked by the outline rules. A day with no text is `Some` of no chunks.
fn whole_journal_day(title: &str, blocks: &[Block]) -> Option<Vec<Chunk>> {
    let rendered: Vec<Rendered> = blocks.iter().filter_map(render_subtree).collect();
    let Some(first) = rendered.first() else { return Some(Vec::new()) };
    let anchor = first.anchor.clone();
    let body = rendered.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join("\n");
    let prefix = breadcrumb(title, &[]);
    (chars(&prefix) + 1 + chars(&body) <= MAX_CHUNK_CHARS).then(|| vec![Chunk { block_uuid: anchor, text: join_prefix(&prefix, &body) }])
}

/// What the walk has written so far for one run of siblings. Ids are only compared for equality.
#[derive(Default)]
struct Groups(usize);

impl Groups {
    fn fresh(&mut self) -> usize {
        self.0 += 1;
        self.0
    }
}

/// A text on its way to becoming a chunk. Siblings of one `group` with the same breadcrumb merge.
struct Unit {
    anchor: BlockUuid,
    group: usize,
    prefix: String,
    body: String,
    /// A piece of a split block: nothing merges into it.
    sealed: bool,
}

impl Unit {
    fn into_chunk(self) -> Chunk {
        Chunk { block_uuid: self.anchor, text: join_prefix(&self.prefix, &self.body) }
    }
}

/// The blocks of one sibling run, with `crumbs` the ancestors above them.
fn walk(blocks: &[Block], title: &str, crumbs: &[String], group: usize, groups: &mut Groups, units: &mut Vec<Unit>) {
    let prefix = breadcrumb(title, crumbs);
    for block in blocks {
        let Some(rendered) = render_subtree(block) else { continue };
        if chars(&prefix) + 1 + chars(&rendered.text) <= TARGET_CHUNK_CHARS {
            push_unit(units, &prefix, group, rendered.anchor, rendered.text);
            continue;
        }
        // too big for one chunk: the block's own text, then its children under it
        let mut below = crumbs.to_vec();
        if let Some(own) = clean_content(&block.content) {
            push_unit(units, &prefix, group, block.uuid.clone(), own.clone());
            below.push(shorten(first_line(&own), CRUMB_MAX_CHARS));
        }
        let child_group = groups.fresh();
        walk(&block.children, title, &below, child_group, groups, units);
    }
}

/// Adds `text` to the last unit when it is a sibling with room, else as a unit of its own, split
/// when it is more than a chunk can hold.
fn push_unit(units: &mut Vec<Unit>, prefix: &str, group: usize, anchor: BlockUuid, text: String) {
    let room = MAX_CHUNK_CHARS - chars(prefix) - 1;
    if chars(&text) > room {
        for piece in split_text(&text, room) {
            units.push(Unit { anchor: anchor.clone(), group, prefix: prefix.to_owned(), body: piece, sealed: true });
        }
        return;
    }
    if let Some(last) = units.last_mut()
        && !last.sealed
        && last.group == group
        && last.prefix == prefix
        && chars(prefix) + 1 + chars(&last.body) + 1 + chars(&text) <= TARGET_CHUNK_CHARS
    {
        last.body.push('\n');
        last.body.push_str(&text);
        return;
    }
    units.push(Unit { anchor, group, prefix: prefix.to_owned(), body: text, sealed: false });
}

/// A block and everything under it as text, anchored at the first block that has any.
struct Rendered {
    anchor: BlockUuid,
    text: String,
}

fn render_subtree(block: &Block) -> Option<Rendered> {
    let mut anchor = None;
    let mut parts = Vec::new();
    if let Some(own) = clean_content(&block.content) {
        anchor = Some(block.uuid.clone());
        parts.push(own);
    }
    for child in &block.children {
        if let Some(rendered) = render_subtree(child) {
            anchor.get_or_insert(rendered.anchor);
            parts.push(rendered.text);
        }
    }
    anchor.map(|anchor| Rendered { anchor, text: parts.join("\n") })
}

/// A block's text: line endings made `\n`, the bookkeeping properties dropped, the ends trimmed.
/// `None` for a block with nothing left, or only properties (a page's property block, say).
fn clean_content(content: &str) -> Option<String> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let kept: Vec<&str> = normalized.lines().filter(|line| !is_bookkeeping_property(line)).collect();
    let text = kept.join("\n");
    let text = text.trim();
    let only_properties = text.lines().all(|line| line.trim().is_empty() || property_name(line).is_some());
    (!only_properties).then(|| text.to_owned())
}

/// The name of a `name:: value` property line.
fn property_name(line: &str) -> Option<&str> {
    let (name, rest) = line.trim().split_once("::")?;
    let named = !name.is_empty() && !name.contains(char::is_whitespace);
    (named && (rest.is_empty() || rest.starts_with(char::is_whitespace))).then_some(name)
}

fn is_bookkeeping_property(line: &str) -> bool {
    property_name(line).is_some_and(|name| BOOKKEEPING_PROPERTIES.contains(&name))
}

/// `title > a > b`: the page title and the ancestors, the outermost ancestors replaced by `...`
/// when they don't fit [`CRUMBS_MAX_CHARS`].
fn breadcrumb(title: &str, crumbs: &[String]) -> String {
    let mut used = 0;
    let mut kept = 0;
    for crumb in crumbs.iter().rev() {
        let cost = chars(crumb) + SEPARATOR.len();
        if used + cost > CRUMBS_MAX_CHARS {
            break;
        }
        used += cost;
        kept += 1;
    }
    let mut parts: Vec<&str> = Vec::new();
    if !title.is_empty() {
        parts.push(title);
    }
    if kept < crumbs.len() {
        parts.push(ELLIPSIS);
    }
    parts.extend(crumbs[crumbs.len() - kept..].iter().map(String::as_str));
    parts.join(SEPARATOR)
}

fn join_prefix(prefix: &str, body: &str) -> String {
    if prefix.is_empty() { body.to_owned() } else { format!("{prefix}\n{body}") }
}

fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("")
}

/// `line` cut to `max` characters, the last three of them `...` when it was cut.
fn shorten(line: &str, max: usize) -> String {
    if chars(line) <= max {
        return line.to_owned();
    }
    format!("{}{ELLIPSIS}", first_chars(line, max - ELLIPSIS.len()).trim_end())
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// `text` in pieces of at most `limit` characters, none empty, cut at the coarsest boundary that
/// works: a blank line, then the end of a sentence or a line, then a space, and only then anywhere.
/// Nothing is lost but the white space at a cut.
fn split_text(text: &str, limit: usize) -> Vec<String> {
    let mut pieces = Vec::new();
    pack(text.split_inclusive("\n\n").collect(), limit, Level::Paragraph, &mut pieces);
    pieces
}

#[derive(Clone, Copy)]
enum Level {
    Paragraph,
    Sentence,
    Word,
}

/// Joins `segments` into pieces up to `limit`; a segment that is longer alone is split by the next level.
fn pack(segments: Vec<&str>, limit: usize, level: Level, pieces: &mut Vec<String>) {
    let mut current = String::new();
    for segment in segments {
        // the white space a segment ends with is trimmed away at a cut, so it doesn't count
        let size = chars(segment.trim_end());
        if chars(&current) + size <= limit {
            current.push_str(segment);
            continue;
        }
        flush(&mut current, pieces);
        if size <= limit {
            current.push_str(segment);
            continue;
        }
        match level {
            Level::Paragraph => pack(sentences(segment), limit, Level::Sentence, pieces),
            Level::Sentence => pack(segment.split_inclusive(char::is_whitespace).collect(), limit, Level::Word, pieces),
            Level::Word => pieces.extend(cut_anywhere(segment, limit)),
        }
    }
    flush(&mut current, pieces);
}

fn flush(current: &mut String, pieces: &mut Vec<String>) {
    let piece = current.trim();
    if !piece.is_empty() {
        pieces.push(piece.to_owned());
    }
    current.clear();
}

/// The segments of a paragraph, each ending where a sentence or a line does, with the white space
/// that follows. `.`, `!` and `?` end a sentence only before white space (`3.5` and `a.b` go on);
/// the full-width `。`, `！` and `？` end one wherever they are.
fn sentences(text: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let ends = match c {
            '\n' | '。' | '！' | '？' => true,
            '.' | '!' | '?' => chars.peek().is_none_or(|(_, next)| next.is_whitespace()),
            _ => false,
        };
        if !ends {
            continue;
        }
        let mut end = at + c.len_utf8();
        while let Some(&(next_at, next)) = chars.peek() {
            if !next.is_whitespace() {
                break;
            }
            end = next_at + next.len_utf8();
            chars.next();
        }
        segments.push(&text[start..end]);
        start = end;
    }
    if start < text.len() {
        segments.push(&text[start..]);
    }
    segments
}

/// A segment with no boundary in it, cut every `limit` characters.
fn cut_anywhere(segment: &str, limit: usize) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut rest = segment;
    while !rest.is_empty() {
        let piece = first_chars(rest, limit);
        if !piece.trim().is_empty() {
            pieces.push(piece.trim().to_owned());
        }
        rest = &rest[piece.len()..];
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_property_line_has_a_name_and_a_value_after_two_colons() {
        assert_eq!(property_name("status:: open"), Some("status"));
        assert_eq!(property_name("  tags::"), Some("tags"));
        assert_eq!(property_name("a::b"), None);
        assert_eq!(property_name("two words:: x"), None);
        assert_eq!(property_name(":: x"), None);
    }

    #[test]
    fn sentences_end_at_a_full_stop_before_white_space_and_at_a_line() {
        assert_eq!(sentences("One. Two 3.5 ok! Three\nFour"), vec!["One. ", "Two 3.5 ok! ", "Three\n", "Four"]);
        assert_eq!(sentences("甲。乙！丙"), vec!["甲。", "乙！", "丙"]);
    }

    #[test]
    fn splitting_prefers_a_blank_line_then_a_sentence_then_a_word() {
        assert_eq!(split_text("aaaa\n\nbbbb", 6), vec!["aaaa", "bbbb"]);
        assert_eq!(split_text("aa bb. cc dd. ee", 7), vec!["aa bb.", "cc dd.", "ee"]);
        assert_eq!(split_text("aaa bbb ccc", 7), vec!["aaa bbb", "ccc"]);
        assert_eq!(split_text("abcdefgh", 3), vec!["abc", "def", "gh"]);
    }

    #[test]
    fn a_cut_never_lands_inside_a_code_point() {
        let pieces = split_text("ééééé", 2);
        assert_eq!(pieces, vec!["éé", "éé", "é"]);
    }

    #[test]
    fn the_breadcrumb_drops_the_outermost_ancestors_first() {
        let crumbs: Vec<String> = (0..10).map(|n| format!("{n}{}", "x".repeat(49))).collect();
        let prefix = breadcrumb("Page", &crumbs);
        assert!(prefix.starts_with("Page > ... > "), "{prefix}");
        assert!(prefix.ends_with(&crumbs[9]), "{prefix}");
        assert!(!prefix.contains(&crumbs[0]));
        assert!(chars(&prefix) <= TITLE_MAX_CHARS + 2 * SEPARATOR.len() + ELLIPSIS.len() + CRUMBS_MAX_CHARS);
    }
}
