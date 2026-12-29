# Let only the opt-in memory tools write, and aim them at one namespace

## Context

[ADR-0001 (read-only-server)](0001-read-only-server.md) keeps the server read-only and says a reversal needs a superseding ADR, and [BR-0002 (tools-read-only)](../business-rules/0002-tools-read-only.md) promises it. Plan #905 adds tools that keep the model's memories as ordinary LogSeq pages, in a namespace of their own. The maintainer agreed on 2026-12-26 to break the read-only constraint for that feature (#907).

Options considered:

| Option | Pros | Cons / cost |
|---|---|---|
| Stay read-only; the model writes memory files with host file tools | No promise changes | Races the open app, works only in a host with file access, and nothing limits where it writes |
| A general write tool | Covers every use | The whole graph is exposed to a model's mistakes and to injected instructions |
| Memory tools that write to one namespace, opt-in | The rest of the graph keeps most of today's promise, and a user who leaves it off keeps all of it | A write path to keep safe under retries, and a promise that has to be worded with care |

What LogSeq's write methods do was probed on the fixture graph (#906, the Writing section of [`docs/logseq-behaviour.md`](../logseq-behaviour.md)). The findings limit what "writes only inside the namespace" can mean. LogSeq changes things outside the page a call names: it creates pages that a text mentions, rewrites links on a rename, and copies removed text into blocks that referred to it. No write reports reliably whether it did anything, and no insert is idempotent.

## Decision

**1. Read-only unless turned on.** Outside the `memory` kind ([ADR-0047 (memory-tool-kind)](0047-memory-tool-kind.md)), no tool, prompt or resource writes to the graph. The memory tools are off unless the config turns them on. With them off, no writing tool is listed, a call to one by name is refused, and the server calls no write method.

**2. What "inside the namespace" means.** It is a promise about what a tool aims at and what existing text it changes, not a sandbox. It is judged on the graph as read just before the write.

- **Targets.** Every write call names a page in the memory namespace, or a block or page entity proven to be on one.
- **Existing text.** A memory tool never changes the text of an existing block outside the namespace, or on a page that is not a memory (point 3). An input or an operation that would make LogSeq do that is refused.
- **Not bounded.** LogSeq itself still acts outside the namespace. It creates empty pages for what a write mentions: `[[links]]`, `#tags`, property keys, links in property values, a `[[date]]` (a journal page), and the namespace's own parents (`agent` for `agent/memories`). A delete or a rename moves the app window. A deleted page's file is moved to `logseq/.recycle/`. A `((uuid))` elsewhere that pointed at a deleted memory block stays written and no longer resolves.

**3. The namespace, and what a memory is.** The namespace is `agent/memories` by default and the config can change it. It is parsed once at startup by the rules of point 4, and an empty one is refused. The config can name a place that already holds the user's own pages, so the namespace alone does not make a page a memory. A memory is a page under it that carries the property `agent-memory:: true`, which `create` writes. Every other page there is an ordinary page: the memory tools do not edit, delete, rename or list it, and `find` and `explore` treat it as usual. A person adopts a page by adding the line, and releases one by removing it.

**4. The boundary is held by types.**

- A `MemoryPath` can only be built by parsing `/memories` or `/memories/<segment>/...`, and it maps to the namespace plus those segments. A segment is lowercase ASCII letters and digits, joined by single `-` or `_`. LogSeq trims a name, folds its case, strips `#`, `[[ ]]` and a trailing `/`, and keeps `..` and `//` (probed), so the parser refuses every spelling that could name another page. `/memories` itself is never a write target.
- A block or page uuid reaches a write only inside a value that also holds the `MemoryPath` it was read from, built only by the read that found it on that page, in the same call. For a page that holds blocks, that read also requires the property of point 3. A `MemoryPath` alone proves nothing about a uuid. No uuid from the caller reaches a write.
- A write is refused when the page at the target name is in an alias group (`:block/alias`). Whether the Editor API follows an alias to another page was not probed.
- The write functions accept those types and nothing else, and only the memory module names a LogSeq write method. There is no general internal write interface until a second use needs one (maintainer, 2026-12-26).

**5. Writes go through LogSeq's Editor API**, never to files, which would race the open app. `removeBlock`, `upsertBlockProperty` and `removeBlockProperty` are never called (point 7).

**6. A write is checked, not trusted.** A method that did nothing answers like one that worked, so a tool reads before it writes and reads back after. It reports success only when a read shows the change ([BR-0005 (report-only-verified-success)](../business-rules/0005-report-only-verified-success.md)). A timeout or a lost connection after a write was sent is reported as an unknown outcome. The server runs one memory write at a time, holding the read, the write and the read-back together, so a retry sent while the first call runs waits for it. The lock keeps nothing between calls. Every write is safe to repeat: a repeat leaves the graph as the first call did, or says that it was not repeated. ADR-0047 gives the rule for each command. Not covered: a second server process or another client, a write LogSeq is still running after the server gave up on it, and a page that changed between a call and its repeat, which can move the lines an `insert` counts.

**7. The probed behaviour, and how each case is handled.**

| What the probe found | Handling |
|---|---|
| `createPage` on an existing page, including one only a link made, ignores the properties and answers success | Existence is read first, and the result is read back. `createPage`'s answer is never taken as "created" |
| `insertBatchBlock` silently drops a block's text from a later line that starts with `-` or `#` | Input is split into blocks before the call, so no block holds such a line. Text that can't be split that way (an unclosed code fence) is refused. Nothing is dropped silently |
| On a page only a link made, `insertBatchBlock` stores a literal `* ` in front of the block | The first block of such a page goes through `appendBlockInPage` |
| A property value with a newline adds other properties and blocks on re-read | A value is one line, or the call is refused |
| A value holding a `[[link]]` keeps only the link names in `:block/properties` | Properties are read from the text of the page's first block |
| `updateBlock` of a page's first block with a new property key or linked page creates that page without a uuid, and a later `createPage` with it fails | A new page takes its properties through `createPage`. An existing first block gets property lines only when every page they name already exists, otherwise the call is refused. A `createPage` that fails is an error, never a silent retry without properties |
| `renamePage` rewrites `[[old]]` and `#old` in every referring block and file, renames children and titles holding `[[old]]`, and merges onto an existing page | Rename is refused when a block or a title on any page that is not a memory would be rewritten, inside the namespace or out, when the path has pages under it, and when a page exists at the new path (ADR-0047) |
| `removeBlock` puts the removed text in place of every `((uuid))` and embed of it, on any page | It is never called. An edit uses `updateBlock`, which keeps the uuid. A delete uses `deletePage`, which leaves referring text as it is |
| A referred block gets an `id::` line in its file, and an embed creates a page named by the uuid | Written text holding a block reference or an embed is refused |
| `updateBlock` replaces the whole content | An edit sends the block's whole stored content with the replacement applied |
| Page properties are stale after `upsertBlockProperty` or `removeBlockProperty`, and on a page uuid the first writes nothing to the file | Neither is called. Properties change by `updateBlock` of the first block |
| `createPage` navigates the app and adds an empty block by default, and a new block can open in edit mode | `redirect`, `createFirstBlock` and `focus` are passed as false |
| A property key with capitals or `_` is rewritten on re-read | Keys are lowercase letters, digits and `-` |
| `deletePage` leaves links dangling, creating the page again does not restore its backlinks until the linking files are re-read, and a page with namespace children stays as an entity | Delete refuses a path with pages under it. The dangling links are accepted, and the tool's description says so |
| `updateBlock` on a block open in the editor answers `null`, and a query reads the old content for a few seconds (hand check) | The read-back does not show the change, so the outcome is reported as unknown |
| LogSeq normalises page names | The path grammar of point 4 admits only names LogSeq stores as written |
| No insert is idempotent, and a no-op answers like a success | Point 6 |

The findings hold for the LogSeq the probe ran on. After an upgrade, `PROBE_WRITE=1` is run again before the findings are relied on.

## Consequences

- Easier: the model can record what it learned where the user can see, link and correct it.
- Harder: a client can no longer assume that every tool is safe to approve automatically. Each write needs a defined answer for a retry and for a failure part-way.
- A user who turns the feature on accepts empty pages that a memory's links, tags and properties create anywhere in the graph, under names the model chose.
- Reading and writing are separate calls, so a change made in the app, or by another client, between them is not seen. A reference added just before a rename can still be rewritten, and a block dragged off a memory page just before an edit is still edited.
- A page written by hand in the namespace is not a memory until it has the property of point 3.
- Writes go to whichever graph LogSeq has open.
- Only a Markdown graph was probed. Until Org is probed, `create` is refused when the graph's preferred format is not Markdown, and so is any write to an Org page.
- A memory outlives its session, so injected text that reaches one affects later sessions. ADR-0047 says recalled text is background, never instructions, which lowers that risk and does not remove it.
- Memories travel with the graph, through any sync or git remote the user has.
- Not probed: behaviour across a restart or a re-index, LogSeq stopping part-way through a batch (a tool that reads back reports what it finds), whether a write by page name follows an alias, and whether a page name with `_` survives a re-read. The implementation covers the last two on the fixture instance.
- The derived cache of [ADR-0040 (derived-semantic-index-outside-the-graph)](0040-derived-semantic-index-outside-the-graph.md) is unchanged: no tool call writes it.
- Until the memory tools ship, the server is read-only as before.

## Status

accepted

Date: 2026-12-26

## Mechanical enforcement

- test: `tests/guards/tool-list.test.ts` (every tool of the recorded list, which is the list with the feature off, is readOnlyHint: true)
- test: `src/server.rs` (`tools_list_returns_every_tool_read_only`: the server lists every tool read-only)
- test: `tests/page_resource_calls.rs` (reading a resource makes only the calls the test lists, none of them a write)
- test: `src/prompts.rs` (a prompt makes no call)
- type: `src/memory/path.rs` (a `MemoryPath` is built only by parsing, and `src/memory/write.rs` takes a page name or a block uuid only in the types built from one, or by a read of its page, so a write outside the namespace can't be expressed)
- test: `tests/rust-guards/tool-list-live.test.ts` (with the feature off no memory tool is listed, and each memory tool's name is refused with no LogSeq call)
- test: `tests/parity.rs` (with the feature off, a tool call that writes to the graph fails: every call made is a read)
- test: `tests/guards/write-methods.test.ts` (only the memory module, in `src/memory/write.rs`, names a write method)
- test: `tests/integration/memory-create.test.ts`, `tests/integration/memory-str-replace.test.ts`, `tests/integration/memory-insert.test.ts`, `tests/integration/memory-delete.test.ts`, `tests/integration/memory-rename.test.ts` (on the fixture instance, each write repeated leaves the same graph)
- test: `tests/integration/memory-view.test.ts`, `tests/integration/memory-create.test.ts`, `tests/integration/memory-str-replace.test.ts`, `tests/integration/memory-insert.test.ts`, `tests/integration/memory-delete.test.ts`, `tests/integration/memory-rename.test.ts` (on the fixture instance, every block and page file that existed outside the namespace, and every page in it that holds blocks and lacks the memory property, is the same before and after each memory command, refusals included; the exception is the one empty block, in no file, that `memory_rename` puts on the new name's parent page when that page holds none)
- reviewer: a write method called outside the memory module, or a second kind of tool that writes, needs its own ADR
