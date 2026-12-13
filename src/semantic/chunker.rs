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
//! pieces of one split block all carry that block's uuid, so the anchor alone is not a key. The
//! index store keys a chunk by `(block_uuid, hash of the chunk's text)` (#786, #788), not by `piece`:
//! the same block and the same text is the same chunk, so an edit to one piece of a split block
//! re-embeds that piece and no other, and a chunk whose text did not change keeps its vector when
//! the pieces before it shift. `piece` (the 0-based index of the chunk among those of its anchor,
//! always 0 for a chunk that is not a piece of a split block) only orders them.
//!
//! Each ancestor's first line repeats in the breadcrumb of every chunk below it, and in the chunk of
//! its own text. A consumer must not dedupe chunks, or score a result, by substring: the same line is
//! meant to be in many chunks.
//!
//! The text of a chunk can be near [`MAX_CHUNK_CHARS`] and still be over the context of a small
//! embedding model for some scripts (a code point can be several tokens). Whoever sends it to a model
//! (the reconciler, #788) must send `truncate` explicitly, or treat a context-length error as a failure of that one
//! chunk, not of the page. The embedder of #796 sends `truncate: false`, and the reconciler finds the chunk a model refuses by halving
//! the batch and leaves that chunk out, never the page.
//!
//! The walk is iterative, and the sizes it decides on are counted once for each subtree, so the work is
//! linear in the number of blocks and the depth of a page is bounded by memory, not by the call stack.
//! [`Block`] drops iteratively for the same reason. Its derived `Clone`, `PartialEq` and `Debug` still
//! recurse, so do not use them on a tree thousands of levels deep.

use std::collections::HashMap;

use crate::edn::BlockUuid;
use crate::snippet::first_chars;

/// Bumped on any change in what [`chunk_page`] returns for some page (a constant below, the
/// breadcrumb, the splitting rules). The index manifest records it, so a bump rebuilds the index.
pub const CHUNKER_VERSION: u32 = 1;

/// The size small siblings are merged up to, and the size a subtree must fit to become one chunk,
/// in characters, breadcrumb included. About 200 tokens of English, short enough that one chunk
/// is about one idea. Kept at 800 by the retrieval evaluation (#790, `docs/performance.md`, "Semantic
/// search: the evaluation"): 400 was no better with any model, and 1,600 gained only on the made-up graph
/// and with two of three models, which the chunk-contains-the-answer test can't tell from a larger chunk
/// being easier to hit. Any change bumps [`CHUNKER_VERSION`].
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

impl Drop for Block {
    /// Frees the tree with a loop: the derived drop recurses once per level and overflows the stack
    /// on a chain a few tens of thousands deep.
    fn drop(&mut self) {
        let mut pending = std::mem::take(&mut self.children);
        while let Some(mut block) = pending.pop() {
            pending.append(&mut block.children);
        }
    }
}

/// A text to embed, and the block a result links to. The store keys it by `(block_uuid, hash of text)`, not by `piece`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub block_uuid: BlockUuid,
    /// The 0-based index of this chunk among the chunks of `block_uuid`: 0 unless the block's text was
    /// split, then 0, 1, 2 ... in text order.
    pub piece: usize,
    pub text: String,
}

/// The two knobs the retrieval eval turns (#790): the size a subtree must fit to be one chunk, and whether a chunk starts with its
/// breadcrumb. [`ChunkOptions::default`] is what the server runs with, and [`chunk_page`] is [`chunk_page_with`] of it. Nothing in
/// the server reads any other value: they exist so the measurement script can score a size or the lack of a breadcrumb with
/// the code that ships, not a copy of it. A journal day is one chunk up to [`MAX_CHUNK_CHARS`] whatever the target, as the rules above say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkOptions {
    /// The size small siblings are merged up to and a subtree must fit to be one chunk, breadcrumb included. At most [`MAX_CHUNK_CHARS`].
    pub target_chars: usize,
    /// Whether each chunk starts with `page title > ancestor > ancestor`.
    pub breadcrumb: bool,
}

impl Default for ChunkOptions {
    fn default() -> Self {
        ChunkOptions { target_chars: TARGET_CHUNK_CHARS, breadcrumb: true }
    }
}

/// The chunks of a page, in document order. The same page always gives the same chunks. No chunk
/// is empty or longer than [`MAX_CHUNK_CHARS`]; a page with no text gives none.
pub fn chunk_page(page: &Page) -> Vec<Chunk> {
    chunk_page_with(page, ChunkOptions::default())
}

/// [`chunk_page`] with a target size and a breadcrumb that may be off. A `target_chars` over [`MAX_CHUNK_CHARS`] counts as that.
pub fn chunk_page_with(page: &Page, options: ChunkOptions) -> Vec<Chunk> {
    let options = ChunkOptions { target_chars: options.target_chars.min(MAX_CHUNK_CHARS), ..options };
    let title = shorten(first_line(&page.name), TITLE_MAX_CHARS);
    let outline = Outline::of(&page.blocks);
    if page.is_journal
        && let Some(day) = outline.whole_journal_day(&title, options)
    {
        return day;
    }
    let mut units = Vec::new();
    outline.walk(&title, options, &mut units);
    let mut pieces: HashMap<BlockUuid, usize> = HashMap::new();
    units
        .into_iter()
        .map(|unit| {
            let piece = pieces.entry(unit.anchor.clone()).or_insert(0);
            let chunk = unit.into_chunk(*piece);
            *piece += 1;
            chunk
        })
        .collect()
}

/// One block of the flattened page. The blocks are in page order, so the subtree of block `i` is the
/// run `i..end` and its next sibling is block `end`.
struct Node<'a> {
    uuid: &'a BlockUuid,
    /// The block's own cleaned text, `None` when it has none.
    own: Option<String>,
    parent: Option<usize>,
    /// One past the last block of the subtree.
    end: usize,
    /// The characters of every text in the subtree, and how many texts there are.
    text_chars: usize,
    texts: usize,
    /// The first block of the subtree that has text.
    anchor: Option<usize>,
}

impl Node<'_> {
    /// The characters of the subtree as text: the texts joined by newlines. 0 when it has none.
    fn size(&self) -> usize {
        self.text_chars + self.texts.saturating_sub(1)
    }
}

/// The page's blocks, flattened, each with the size of its subtree counted once, so that deciding
/// whether a subtree fits costs nothing and text is built only for a subtree that does.
struct Outline<'a> {
    nodes: Vec<Node<'a>>,
}

impl<'a> Outline<'a> {
    fn of(blocks: &'a [Block]) -> Self {
        let mut nodes: Vec<Node<'a>> = Vec::new();
        let mut pending: Vec<(&'a Block, Option<usize>)> = blocks.iter().rev().map(|block| (block, None)).collect();
        while let Some((block, parent)) = pending.pop() {
            let at = nodes.len();
            let own = clean_content(&block.content);
            let text_chars = own.as_deref().map_or(0, chars);
            nodes.push(Node { uuid: &block.uuid, texts: usize::from(own.is_some()), own, parent, end: at + 1, text_chars, anchor: None });
            pending.extend(block.children.iter().rev().map(|child| (child, Some(at))));
        }
        // a block comes after its parent and before its next sibling, so going backwards every
        // subtree is complete before it is added to its parent; the earliest child is added last
        let mut first_text_below: Vec<Option<usize>> = vec![None; nodes.len()];
        for at in (0..nodes.len()).rev() {
            let anchor = if nodes[at].own.is_some() { Some(at) } else { first_text_below[at] };
            nodes[at].anchor = anchor;
            let Some(parent) = nodes[at].parent else { continue };
            let (end, text_chars, texts) = (nodes[at].end, nodes[at].text_chars, nodes[at].texts);
            nodes[parent].end = nodes[parent].end.max(end);
            nodes[parent].text_chars += text_chars;
            nodes[parent].texts += texts;
            if anchor.is_some() {
                first_text_below[parent] = anchor;
            }
        }
        Outline { nodes }
    }

    /// The text of the subtree of block `at`: its texts in page order, joined by newlines.
    fn text_of(&self, at: usize) -> String {
        let texts: Vec<&str> = self.nodes[at..self.nodes[at].end].iter().filter_map(|node| node.own.as_deref()).collect();
        texts.join("\n")
    }

    /// The top-level blocks, in order.
    fn roots(&self) -> impl Iterator<Item = usize> + '_ {
        let mut next = 0;
        std::iter::from_fn(move || {
            (next < self.nodes.len()).then(|| {
                let at = next;
                next = self.nodes[at].end;
                at
            })
        })
    }

    /// A journal day as one chunk, when it fits the cap. `None` when it doesn't, and the day is
    /// chunked by the outline rules. A day with no text is `Some` of no chunks.
    fn whole_journal_day(&self, title: &str, options: ChunkOptions) -> Option<Vec<Chunk>> {
        let (text_chars, texts) = self.roots().fold((0, 0), |(c, t), at| (c + self.nodes[at].text_chars, t + self.nodes[at].texts));
        let Some(anchor) = self.roots().find_map(|at| self.nodes[at].anchor) else { return Some(Vec::new()) };
        let prefix = crumb_line(options, title, &[]);
        let size = text_chars + texts - 1;
        if chars(&prefix) + 1 + size > MAX_CHUNK_CHARS {
            return None;
        }
        let body = self.text_of_all();
        Some(vec![Chunk { block_uuid: self.nodes[anchor].uuid.clone(), piece: 0, text: join_prefix(&prefix, &body) }])
    }

    fn text_of_all(&self) -> String {
        let texts: Vec<&str> = self.nodes.iter().filter_map(|node| node.own.as_deref()).collect();
        texts.join("\n")
    }

    /// Walks the outline with an explicit stack of sibling runs, so a deep page does not use the call
    /// stack. A subtree that fits is a unit; one that doesn't gives its own text a unit and its
    /// children a run of their own, under a breadcrumb that has the block's first line.
    fn walk(&self, title: &str, options: ChunkOptions, units: &mut Vec<Unit>) {
        struct Run {
            /// The next sibling to look at, and where the run ends.
            next: usize,
            stop: usize,
            prefix: String,
            group: usize,
            /// Whether the block this run is the children of added a line to `crumbs`.
            pushed_crumb: bool,
        }
        let mut crumbs: Vec<String> = Vec::new();
        let mut groups = Groups::default();
        let mut runs = vec![Run { next: 0, stop: self.nodes.len(), prefix: crumb_line(options, title, &crumbs), group: groups.fresh(), pushed_crumb: false }];
        while let Some(run) = runs.last_mut() {
            if run.next >= run.stop {
                if run.pushed_crumb {
                    crumbs.pop();
                }
                runs.pop();
                continue;
            }
            let at = run.next;
            let node = &self.nodes[at];
            run.next = node.end;
            let Some(anchor) = node.anchor else { continue };
            if chars(&run.prefix) + 1 + node.size() <= options.target_chars {
                push_unit(units, options, &run.prefix, run.group, self.nodes[anchor].uuid.clone(), self.text_of(at));
                continue;
            }
            // too big for one chunk: the block's own text, then its children under it
            let mut pushed_crumb = false;
            if let Some(own) = &node.own {
                push_unit(units, options, &run.prefix, run.group, node.uuid.clone(), own.clone());
                crumbs.push(shorten(first_line(own), CRUMB_MAX_CHARS));
                pushed_crumb = true;
            }
            let prefix = crumb_line(options, title, &crumbs);
            runs.push(Run { next: at + 1, stop: node.end, prefix, group: groups.fresh(), pushed_crumb });
        }
    }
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
    fn into_chunk(self, piece: usize) -> Chunk {
        Chunk { block_uuid: self.anchor, piece, text: join_prefix(&self.prefix, &self.body) }
    }
}

/// Adds `text` to the last unit when it is a sibling with room, else as a unit of its own, split
/// when it is more than a chunk can hold.
fn push_unit(units: &mut Vec<Unit>, options: ChunkOptions, prefix: &str, group: usize, anchor: BlockUuid, text: String) {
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
        && chars(prefix) + 1 + chars(&last.body) + 1 + chars(&text) <= options.target_chars
    {
        last.body.push('\n');
        last.body.push_str(&text);
        return;
    }
    units.push(Unit { anchor, group, prefix: prefix.to_owned(), body: text, sealed: false });
}

/// A block's text: line endings made `\n`, the bookkeeping properties dropped, the ends trimmed.
/// `None` for a block with nothing left, or only properties (a page's property block, say).
///
/// LogSeq keeps a block's properties as one run of `name:: value` lines straight after its first
/// line (or from the first line on, for a block that starts with one). Only `id` and `collapsed` in
/// that run are dropped. The same line further down, in prose or a code fence, is the author's text and
/// stays, and so does any line of a block whose first line opens a code fence.
fn clean_content(content: &str) -> Option<String> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.trim().lines().collect();
    let first = lines.first().copied().unwrap_or("");
    let run_start = if property_name(first).is_some() {
        0
    } else if opens_code_fence(first) {
        lines.len()
    } else {
        1
    };
    let run_end = (run_start..lines.len()).find(|&at| property_name(lines[at]).is_none()).unwrap_or(lines.len());
    let kept: Vec<&str> = lines
        .iter()
        .enumerate()
        .filter(|&(at, line)| !((run_start..run_end).contains(&at) && is_bookkeeping_property(line)))
        .map(|(_, line)| *line)
        .collect();
    let text = kept.join("\n");
    let text = text.trim();
    let only_properties = text.lines().all(|line| line.trim().is_empty() || property_name(line).is_some());
    (!only_properties).then(|| text.to_owned())
}

fn opens_code_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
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

/// The breadcrumb of a chunk, or nothing when the options leave it off (then `join_prefix` writes the body alone).
fn crumb_line(options: ChunkOptions, title: &str, crumbs: &[String]) -> String {
    if options.breadcrumb { breadcrumb(title, crumbs) } else { String::new() }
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
