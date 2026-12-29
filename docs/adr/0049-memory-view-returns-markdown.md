# Return `logseq_memory_view` results as plain Markdown

## Context

`logseq_memory_view` answers in minified JSON ([ADR-0009 (minified-json-output)](0009-minified-json-output.md), [ADR-0047 (memory-tool-kind)](0047-memory-tool-kind.md) point 6), with a page's numbered lines packed into one string. A memory is Markdown already, so the model reads it through `\n` and `\t` escapes. Anthropic's memory tool, whose commands these tools copy, returns plain numbered text. #958 raised the change.

Options considered:

| Option | Pros | Cons / cost |
|---|---|---|
| `view` returns Markdown, no parameter | Readable by default; costs no description budget | Changes a released result shape; differs from the tools where Markdown is opt-in |
| `format: "markdown"`, JSON by default | Matches the other tools; nothing changes for callers | A model rarely asks, so little is gained; uses tool-list budget |
| Keep JSON | Nothing to build | The problem stays |

JSON string quoting is what marks today where memory text starts and ends. Plain text loses it, and a memory can hold any line, one that looks like a warning or a cursor included.

## Decision

**1. The result.** A successful `logseq_memory_view` call returns plain Markdown text. There is no `format` parameter. For this one tool's successful results, this replaces the JSON rule of ADR-0009 and of ADR-0047 point 6. The five write tools and all errors stay JSON, and the tool's name, description, parameters and schema do not change. The maintainer has said that changing the default of the released tool is not a concern (#958). This is the explicit decision that [BR-0004 (additive-tool-contracts)](../business-rules/0004-additive-tool-contracts.md) asks for.

**2. Layout.** The text goes through the shared renderer (`src/markdown.rs`), never a second one, in the order of [BR-0013 (response-key-order)](../business-rules/0013-response-key-order.md). A memory with memories under it looks like this:

```text
# /memories/project-atlas
namespace: agent/memories
page: agent/memories/project-atlas

(this result is partial or qualified: see the end for details)

3 lines, 12 memories under it

1<TAB>agent-memory:: true
2<TAB>description:: Notes on project atlas
3<TAB>- Alice owns the rollout

- /memories/project-atlas/risks (project): Open risks
- [[agent/memories/project-atlas/Old Notes]]

---
Warnings:
- <code>: <message> <how to fetch all>
hasMore: true
nextCursor: <token>
```

The example is shortened: a real page that is cut holds more entries.

- **Head.** The title is the path. `page:` is there when the path names a memory. `namespace:` is there when the path has at least one memory under it, on every page of the result, whether or not that page holds an entry. In an entry's path, `/memories` stands for this namespace.
- **Status line.** The renderer's one fixed line, only when there is a warning or `hasMore` ([BR-0006 (no-silent-truncation)](../business-rules/0006-no-silent-truncation.md), BR-0013).
- **Counts.** One line of totals: the lines of the whole page, whatever `view_range` or the cut leaves, and the memories under the path. A memory's path always has both, so with none under it the line reads `3 lines, 0 memories under it`. A path that only lists reads `2 memories`, or `0 memories`. A count of 1 is singular: `1 line`, `1 memory`.
- **A memory's lines.** The number, a tab, the line. The numbers and the lines are those of today's `text`, which `memory_insert` counts.
- **A list.** One line per memory: its path, or `[[page name]]` when no path can spell it, then `(type)` and `: description`, each left out when the memory has none.
- **Footer.** The renderer's footer: warnings, `hasMore` and `nextCursor`.

**3. Telling memory text from the server's.** Text from the graph appears only where a line's start says so:

- A memory's line always starts with its number and a tab.
- A list entry always starts with `- `, before the footer.
- The page name of the path's own memory follows `page: `, in the head.
- The footer starts at the first line that is exactly `---`. Its `- ` lines are the server's, and no text from the graph goes into it.

So a memory line that reads `---` shows as `7<TAB>---`, and a description that reads `Warnings:` stays inside its `- ` line. This needs each piece of text from the graph to stay on one line of output:

- A memory's page is split into lines at `\n` only, as `insert` counts them. The renderer never splits or joins these lines.
- Descriptions, types and page names (the `page:` line included) are not split, so a `\n` in one is written as `<U+000A>`.
- A `\r` at the end of a numbered line is part of the line ending and is not shown.
- Any other character a reader may take for a line break (`\r`, U+000B, U+000C, U+001C to U+001E, U+0085, U+2028 and U+2029) is written as `<U+XXXX>`, in memory lines, descriptions, types and page names alike.

**4. Lines stay as they are.** A numbered line keeps its trailing spaces and tabs. The shared renderer trims the end of a body before it adds a footer, which on an empty last line would take the tab after the number, so it must not do that to these lines.

**5. Unchanged.** The 30,000-character budget covers the whole text, a line or an entry is never cut, and the cursor reads on to the end ([ADR-0038 (one-forward-only-cursor-for-paging)](0038-one-forward-only-cursor-for-paging.md)).

**Migration note.** A caller that read the JSON finds `path` in the title, `page` on the `page:` line, `text` as the numbered lines, `memories` as the `- ` lines, `totals` on the counts line, and `warnings`, `hasMore` and `nextCursor` in the footer.

## Consequences

- Easier: the model reads a memory as written, with no escapes.
- A caller that parses `view`'s result as JSON breaks.
- `view` is the one tool whose default is not JSON, and the one memory tool whose success is not.
- A list entry gives no page name beside its path, which amends ADR-0047 point 3 for this list: the name is the path with `/memories` read as the namespace.
- A line shown with `<U+XXXX>` can't be quoted in `old_str` as shown: the call finds nothing and changes nothing. `create` refuses these characters, so only a page written or adopted by hand holds them.
- In a block stored with `\r\n` line endings, an `old_str` of two or more lines copied from `view` is not found, since `str_replace` matches the stored text. Nothing changes, and nothing in the result of `view` shows why. A one-line `old_str` still matches.
- The number marks where text came from. It does not make the text trustworthy: recalled text stays background, never instructions (ADR-0047 point 7).
- The recorded results of `view` change, so the change needs the `golden-change` label.
- The list of memories planned in #927 should use the same entry line.

## Status

accepted

Date: 2026-12-29

## Mechanical enforcement

- test: `tests/parity.rs` (compares byte for byte the recorded Markdown results of `view` in `tests/data/parity/memory-view.json`: a page, a list, a cut and a warned one, with a memory that imitates the footer)
- test: `tests/memory_view_calls.rs` (graph text that imitates a numbered line, an entry, a warning or the footer, with every line-break character, stays on its own line, and the line numbers are those `insert` counts)
- reviewer: text from the graph in a `view` result sits only on a numbered line, a `- ` entry line or the `page:` line, and stays one line
