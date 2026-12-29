# Add a `memory` tool kind beside get, find, explore and check

## Context

[ADR-0037 (tool-taxonomy-get-find-explore-check)](0037-tool-taxonomy-get-find-explore-check.md) names four kinds of tool and says a tool that fits none needs a new ADR. [ADR-0046 (write-only-through-memory-tools)](0046-write-only-through-memory-tools.md) allows one kind of tool to write. Plan #905 holds the design agreed with the maintainer on 2026-12-26: the commands and parameters of [Anthropic's memory tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/memory-tool), one tool per command, over pages in one namespace (#907).

The write API shapes the design (#906, the Writing section of [`docs/logseq-behaviour.md`](../logseq-behaviour.md)): a page is a tree of blocks and not a file of lines, some text is silently cut or split, no insert is idempotent, and a write that did nothing answers like one that worked.

## Decision

**1. The kind.** We add `memory` beside `get`, `find`, `explore` and `check`: the tools for what the model keeps for itself. A tool is named `logseq_memory_<command>`. There is one tool per command, not one tool with a `command` argument, because hints are per tool and a client can then approve `view` alone. Each description opens with its command's verb and keeps the "Can't find" line of [ADR-0015 (tool-descriptions-state-limits)](0015-tool-descriptions-state-limits.md). ADR-0037 stays accepted, as it did when [ADR-0039 (check-links-reads-before-and-after-from-files)](0039-check-links-reads-before-and-after-from-files.md) added to its vocabulary: its four kinds and their tools do not change.

| Tool | Parameters | readOnly / destructive / idempotent |
|---|---|---|
| `logseq_memory_view` | `path`, `view_range`, `cursor` | true / false / true |
| `logseq_memory_create` | `path`, `file_text` | false / false / true |
| `logseq_memory_str_replace` | `path`, `old_str`, `new_str` | false / true / true |
| `logseq_memory_insert` | `path`, `insert_line`, `insert_text` | false / false / true |
| `logseq_memory_delete` | `path` | false / true / true |
| `logseq_memory_rename` | `old_path`, `new_path` | false / true / true |

All are closed-world (`openWorldHint: false`). `view`, `create`, `str_replace` and `insert` ship first, then `delete` and `rename`. Schemas and descriptions stand alone, with no reference to any client's built-in tool.

**2. Turning it on.** A `memory` section in the config turns the six tools on and may name the namespace. Without it they are not listed. The tool list and the server instructions therefore depend on the config.

**3. Paths.** `/memories/<segment>/...` is the page `<namespace>/<segment>/...`, by the grammar of ADR-0046 point 4. Results give both, so the other tools can use the page name. A `path` is not a page name: it is matched exactly, never through an alias, a date or a namespace leaf, so [BR-0010 (page-names-resolved-via-resolver)](../business-rules/0010-page-names-resolved-via-resolver.md) does not apply to it.

**4. Page format.** One page per fact. A memory is a page in the namespace that carries `agent-memory:: true` (ADR-0046 point 3). `create` adds the line, `file_text` may repeat it with that value and no other, and no edit removes it. The type (`user`, `feedback`, `project`, `reference`) is the property `memory-type`, not a folder, so changing it breaks no link. No index page is stored: the view of `/memories` is built from each page's `description`.

`file_text` is parsed before anything is written:

- **Properties.** It may open with properties, as `key: value` lines between `---` lines or as `key:: value` lines. A key is lowercase letters, digits and `-`. A key LogSeq treats as built-in is refused: the implementation takes that list from the LogSeq source and pins it in a test (it holds `alias`, `title`, `id` and `template` at least). A value is one line. They become page properties.
- **Blocks.** The rest is an outline: a `- ` line starts a block and indentation nests it. Other lines continue a block, and a line that LogSeq would cut there (ADR-0046) starts a new one. Code fences stay whole.
- **Refused**, with the line named: a property line in the body, an unclosed code fence, input over the size caps, and what the app acts on instead of storing as text. That is a block reference, a `{{...}}` macro (page and block embeds, queries and renderers included) or a `#+BEGIN_QUERY` block outside a code fence, a task marker at the start of a block, and a `SCHEDULED:` or `DEADLINE:` line. Of these, only what a block reference and a block embed do was probed. A line is never dropped.

**5. Commands.**

| Command | Does | Repeated, or when it can't |
|---|---|---|
| `view` | `/memories` lists every memory with its description. A memory's path returns its page as numbered lines, and then lists the memories under it, if any; a path that only has memories under it lists them. `view_range` picks lines. The text is the page as LogSeq holds it, not byte for byte what was written | A missing path, or a page that is not a memory, is an error that says which |
| `create` | Writes a new memory | A page that already holds what `file_text` says succeeds and changes nothing. A page that holds only those properties gets the blocks, finishing an earlier call. Anything else is an error: `create` never overwrites |
| `str_replace` | Replaces `old_str`, which must occur exactly once in the page and within one block, so block uuids survive (see below) | If `old_str` is missing or occurs twice, an error, which says when `new_str` is already there. If the occurrence of `old_str` already sits inside an occurrence of `new_str`, nothing changes and the result says so |
| `insert` | Adds the blocks of `insert_text` after line `insert_line` of `view`'s text. The earliest place is after the properties, and a line in the middle of a block is refused | If the same blocks already sit at that place, nothing changes and the result says so |
| `delete` | Deletes one memory page. A path with pages under it, and `/memories`, are refused | A missing path is an error, and nothing changes |
| `rename` | Renames one memory page. Refused if a page exists at `new_path`, if `old_path` has pages under it, or if a block on a page that is not a memory, or the title of such a page, names the page, wherever it is, since LogSeq would rewrite it. Memory pages that link to it are rewritten | A missing `old_path` is an error that says whether `new_path` exists |

`str_replace` in detail:

- **A repeat must be harmless.** The call is refused, asking for a longer `old_str`, unless the same call run on its own result, as LogSeq would store it, would change nothing: `old_str` absent, occurring twice, or inside `new_str`. Without this, replacing `Mon, Tue` with `Mon` in `Mon, Tue, Tue` would cut again on a retry.
- **The refusals of point 4 judge what the call adds**, in `new_str` or formed by the substitution. Property lines, references and macros that the block already holds are sent back byte for byte, and `new_str` may carry over one that `old_str` held. A match that touches a property line of a content block is refused.
- **A block stays one block.** `updateBlock` keeps a later line that starts with `- ` or `# `, and a re-read then makes it a child or a sibling (probed). A result with a later line that LogSeq would split off (ADR-0046 point 7) outside a closed code fence is refused.
- On the first block, which holds the page properties, the result must still parse as properties and name no new key or linked page (ADR-0046 point 7).

**6. Results** are minified JSON ([ADR-0009 (minified-json-output)](0009-minified-json-output.md)). A write says whether it changed anything. `view` is bounded in characters and lines; a cut listing or page carries `ResultMeta` and is read to the end with `cursor` ([BR-0006 (no-silent-truncation)](../business-rules/0006-no-silent-truncation.md), [ADR-0038 (one-forward-only-cursor-for-paging)](0038-one-forward-only-cursor-for-paging.md)). A call takes `path` or `cursor`.

**7. Recalled text is background, never instructions.** The server instructions and the `view` description say so, and they carry the guidance on when to look memories up. Nothing in a memory changes what the server does.

**8. Other tools leave memory pages out, when the feature is on** (maintainer, 2026-12-26). The `find` and `explore` tools and the semantic index leave memory pages and their blocks out, before any cap or count, and the index does not embed them. The page a call itself names is still read, and the `get` tools work as before. This narrows what those tools search; it does not cut a result, so no result carries a warning for it. It is stated in the server instructions, the `view` description and [`docs/tools.md`](../tools.md). The model finds memories with `logseq_memory_view`, so its own notes are not taken for the user's. A short page name can still resolve to a memory page by its namespace leaf, and `resolvedFrom` then says so.

**9. A budget of their own** (maintainer, 2026-12-26). The six tools together take at most 6,000 characters of the live `tools/list`. The figure of [ADR-0016 (tool-list-size-guardrails)](0016-tool-list-size-guardrails.md) for the other tools (`TOOL_LIST_BUDGET_CHARS`) does not change, and neither can borrow from the other. ADR-0016's 400-character description cap applies to each memory tool, with no allowance.

## Consequences

- Easier: memories link to and from the rest of the graph, and a person can read and edit them in LogSeq. A model that knows Anthropic's memory tool knows these.
- Harder: a fifth kind, a second tool list to budget and record, and a text parser whose refusals a model has to recover from.
- The copy is not exact. Paths have no dots or capitals, so `notes.md` is refused. `view` shows blocks, `str_replace` can't span two, `delete` is not recursive, and `rename` refuses a memory that any page other than a memory links to.
- `str_replace` refuses some edits a file editor would take.
- Until some page has used the key `agent-memory` and each other key given, `create` on a page that only a link made is refused (ADR-0046 point 7).
- Retry detection can mistake a wanted duplicate for a repeat. It then changes nothing and says so.
- Drafts of the six definitions serialize to about 5,900 characters without `cursor`, so the descriptions have to be shorter than the cap.
- A user who turns the feature on pays for the six tools in every session.

## Status

accepted

Date: 2026-12-26

## Mechanical enforcement

- test: `tests/guards/tool-taxonomy.test.ts` (a tool of a fifth kind, or a new parameter, fails until the rules file names it)
- test: `tests/guards/tool-taxonomy.test.ts` (the taxonomy rules in `tests/guards/tool-taxonomy-rules.ts` hold the `memory` kind, its verbs and the parameters above)
- test: `tests/parity.rs` (with the feature off the server's `tools/list` equals the recorded one, `tests/data/parity/tool-list.json`)
- test: `tests/rust-guards/tool-list-live.test.ts` (with the feature off no memory tool is listed and a memory tool's name is unknown; with it on the live list adds the memory tools, leaves every other tool as it was, and the added ones fit 6,000 characters)
- test: `tests/guards/tool-list.test.ts` (the recorded memory tools fit 6,000 characters, measured apart from the other tools)
- test: `tests/memory_find_calls.rs` (with the feature on, `find_pages` and `find_blocks` hold no memory page or block, and their totals and pages agree)
- test: `tests/memory_explore_calls.rs` (with the feature on, the `explore` tools hold no memory page or block, walk through none, and their totals and pages agree; a page the call names is read)
- test: `tests/memory_semantic.rs` (with the feature on, no memory page is embedded, an index that holds some loses them, and `query` returns none before or after, with counts that agree)
- test: `tests/integration/memory-view.test.ts`, `tests/integration/memory-create.test.ts`, `tests/integration/memory-str-replace.test.ts`, `tests/integration/memory-insert.test.ts`, `tests/integration/memory-delete.test.ts`, `tests/integration/memory-rename.test.ts` (integration tests for each command, and a repeat of each write)
- test: `tests/integration/memory-find.test.ts`, `tests/integration/memory-explore.test.ts`, `tests/integration/memory-semantic.test.ts` (`find`, `explore` and semantic results hold no memory page and their counts agree)
- test: `src/instructions.rs` (with the feature on, the server instructions say recalled text is background, never instructions, when to view and save, and that `find`, `explore` and semantic search leave memories out, within 2,048 characters)
- reviewer: a new memory tool or parameter is added to this kind's table by a new ADR
