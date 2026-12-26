# Tool responses list their keys in a deliberate order

## Statement

A model reads a tool result from the top, so the order of its keys carries meaning. Every tool lists the keys of a result in the same sequence of four categories, and a new key goes in the category it belongs to:

1. **What was answered, and how the server interpreted the request.** The echo of the request and anything the server worked out from it: a name resolved, topics extracted, a range normalized, a default applied. The reader learns first whether the result is about what it asked.
2. **What must not be missed.** Whether the result is complete, what was cut or left out, warnings, how much exists in all, and a short overview of what the result holds. This comes before the data, so the reader knows how far to trust the data before reading it. Within it, the yes-or-no completeness flags come first (a result that can be read on carries `nextCursor`, [ADR-0038 (one-forward-only-cursor-for-paging)](../adr/0038-one-forward-only-cursor-for-paging.md), right after `hasMore`), then the warnings that explain them, then the counts, then the overview. A one-line verdict on the whole result, such as a pass/fail or a "nothing is open" message, counts as the overview.
3. **The data.**
4. **Optional guidance and metadata.** Anything the reader may safely ignore, such as next-step tips. It comes last because nothing depends on it ([BR-0009 (tips-are-advisory)](0009-tips-are-advisory.md)).

Moving an existing key to its category's position is not a shape change under BR-0004, and a new key placed in its category's position is additive.

The sequence is the same in every tool and does not depend on which optional keys are present: an absent key leaves the others in order.

- **An error** stands alone as the whole answer, and anything added to it later comes after.
- **An ambiguous-name answer** follows the sequence like any other result: that it is ambiguous and for which name, then the completeness keys, then the candidates as the data.
- **A result that is a bare array** keeps the array as its first content block, with the meta block after it ([BR-0006 (no-silent-truncation)](0006-no-silent-truncation.md)). The meta block follows the same sequence inside itself: what was answered, what must not be missed, then guidance.
- **Envelopes the server builds** (a warning, a resolution record, a meta block) follow the same logic: say what it is first, the detail next, the remedy last. So do the records the server builds as data (a graph node, a timeline entry, an outline block, a slim block), in their own fields: identity first, then state, then content, then optional extras.
- **A LogSeq entity with additions** keeps its own fields together as the data, and this rule decides to keep them in the order LogSeq gives them, with none renamed or rebuilt ([BR-0004 (additive-tool-contracts)](0004-additive-tool-contracts.md)). The server's additions go by category: resolution and completeness before the entity, data the server built from it after.
- **Markdown output** puts what must not be missed before the data as one status line. A result with a warning or `hasMore: true`, or a page resource cut at its character limit, says in one fixed sentence, after its title and any resolved-from note (category 1) and before the data, that it is partial or qualified and that the detail is at the end. The sentence does not say "cut", since a warning can report something else, such as a read LogSeq did not answer. A result with none of these has no line, and tips alone never add one. The detail stays after the data, in a footer where `nextCursor` follows `hasMore`, or in the resource's cut notice. The line counts against the limits on the result's size.
- **Known exception.** A result that is a bare array can't put its completeness signal before the data without changing its shape, so it keeps the signal in the meta block after the array.

The rule leaves alone the order of fields inside a LogSeq entity or any record passed through, and the order of items in an array (each tool's own sort rule decides that).

## Rationale

A reader that takes a result in order is framed by what comes first and may skim or lose what comes last, especially in a long result or one a client cuts off. A cap warning that sits after the data is read after the reader has already formed a view of it. Putting completeness before the data, and ignorable guidance after it, makes the first lines of any result answer "is this about what I asked, and is it all there?". Keeping one order across tools means the reader learns it once.

The order used to be fixed only by chance, because the first server's bytes were the specification. The parity harness now compares results by deep equality, so nothing else pins it, and tools had drifted: completeness sat after the data in most tools and before it in one. The maintainer, 2026-10-08, on #122: "We probably do want to have a deliberate order for response contracts. The order can create semantic meaning and contextual relevance for agents." Proposed in #377.

Markdown first stayed out of the rule, and its warnings, `hasMore` and `nextCursor` sat in a footer, so a partial result read as complete until its last lines. A warning, not `hasMore`, is the truncation signal (BR-0006), and the resource's cut is a notice rather than a warning, so the line follows all three. The maintainer chose a short line at the top with the detail left in the footer, over moving the whole footer up (#380).

The rule states an intent, not a layout. Which key belongs to which category, and the current order of each tool, are in #377 as evidence and as a guide for implementing it.

## Mechanical enforcement

test: `src/tools/explore_context/mod.rs` (the order of a page's context, with and without its optional keys)
test: `src/tools/explore_network/mod.rs` (the order of a network, which starts with `page`)
test: `src/tools/explore_network/path.rs` (the order of a path, with and without its optional keys)
test: `src/tools/explore_timeline/mod.rs` (the order of a result, with and without its optional keys, and of its entries)
test: `src/tools/find_pages/mod.rs` (the order of a page list, and of its `names` before the total)
test: `src/tools/get_current/mod.rs` (the order of the current context)
test: `src/tools/check_links/mod.rs` (the order of the check result and its nested records)
test: `src/resolve_refs/mod.rs` (the order of a `resolvedRefs` entry)
test: `src/markdown.rs` (Markdown: the status line for a warning, for `hasMore` and for a cut page, and none for a complete result or tips alone)
test: `src/markdown_context.rs` (where the status line goes in a context, a network and a path)
test: `tests/page_resource_calls.rs` (the resource says it was cut at the top, and the line counts against its limit)
test: `tests/parity.rs` (Markdown results are compared byte for byte)
none-yet: #299 (a later wave gives each tool a typed output whose declaration order is its wire order, and pins that order with a unit test per tool)
reviewer: A new key in a tool result goes in the position of its category, and an optional key does not move the others.

## Changelog

| Date | Change | Issue/PR |
|---|---|---|
| 2026-10-08 | Introduced. | #378 |
| 2026-10-08 | Enforcement: unit tests pin the key order of the first tools' typed outputs (additive; the `none-yet` line stays for the other tools). | #398 |
| 2026-10-12 | Mechanical enforcement: the `test:` path of the current context follows the rename of `logseq_get_current_context` to `logseq_get_current` (`src/tools/get_current/mod.rs`). Same test; statement and paragraphs unchanged. | #517 |
| 2026-10-12 | Mechanical enforcement: the `test:` path of the page list follows the rename of `logseq_list_pages` to `logseq_find_pages` (`src/tools/find_pages/mod.rs`), whose test also pins the new `names` key before `total`, as the server's reading of the request (category 1). Statement and paragraphs unchanged. | #524 |
| 2026-10-13 | Mechanical enforcement: the `test:` path of the context follows the rename of `build_context` to `explore_context` (`src/tools/explore_context/mod.rs`), and the `get_context_for_query` line goes with that tool (ADR-0037). Statement and paragraphs unchanged. The first key of that result, the echo of the request, is now `page` (it was `topic`), as the parameter is; the order of the keys is the same. | #529 |
| 2026-10-13 | Mechanical enforcement: the `test:` path of the network follows the rename of `get_concept_network` to `explore_network` (`src/tools/explore_network/mod.rs`; its first key is `page`, as its parameter), and a new line pins the order of the path of `explore_network` with `to` (`page`, `to`, the names resolved, `hops`, `hasMore`, `warnings`, then `nodes` and `edges`). Statement unchanged. | #530 |
| 2026-10-13 | Mechanical enforcement: the `test:` path of the evolution result follows the merge of `get_concept_evolution` and `query_by_date_range` into `explore_timeline` (`src/tools/explore_timeline/mod.rs`; its first key is `page`, as its parameter, and it pins the order `page`, `resolvedFrom`, `resolvedAliases`, `dateRange`, `hasMore`, `warnings`, `totals`, `summary`, `entries`). A result with a period alone is in this order too: `query_by_date_range` listed its meta after the data, which no rule pinned. Statement unchanged. | #531 |
| 2026-10-14 | Statement: `nextCursor` (ADR-0038) is named among the completeness flags, right after `hasMore`. It is a new key in its category, so additive. No tool returns it yet; the cursor core task (#528) adds it. | #546 |
| 2026-10-14 | Statement: drops "once a tool takes a `cursor`"; a result that can be read on carries `nextCursor` right after `hasMore`. Wording only, the promises are unchanged. | #572 |
| 2026-10-14 | Paths in citations updated for the crate moving to the repo root (path text only, no change to the rule). | #576 |
| 2026-12-26 | Statement: Markdown output is no longer left out of the rule and gains a clause: a result with a warning or `hasMore: true`, or a page resource cut at its limit, says so in one line under its title, with the detail left at the end. Rationale says why, and `test:` lines pin it. | #909 |
