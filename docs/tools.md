# Tools, prompts and resources

The server has 10 tools in four kinds, named in the tool names: `get`, `find`, `explore` and `check`. Tools are shown here by bare name (`find_blocks`); your host may add a prefix such as `mcp__plugin_logseq_logseq__logseq_*`. Every one of the 10 is read-only. A `memory` section adds six more of a fifth kind, the [memory tools](#memory-read-and-keep-memories-opt-in), five of which write. The skills refer to them by bare name, so either form works.

## Get: one thing you can name

| Tool | Purpose |
|------|---------|
| `get_page` | Retrieve a page. `detail`: `page` (default), `full` (with its blocks) or `outline` (top-level blocks: uuid, first-line snippet, child count) |
| `get_block` | Get a specific block by UUID |
| `get_current` | What the user has open in LogSeq right now |
| `get_graph` | Current LogSeq graph information, including the filesystem path |

## Find: things that match a filter

| Tool | Purpose |
|------|---------|
| `find_blocks` | Find blocks, newest first, by `text` (a case-insensitive substring), or ranked by meaning with `query` (a topic or question in plain words; not with `text`; needs the opt-in semantic setup in [configuration.md](configuration.md), and without it searches the exact phrase and says so), the `page` they are on, the pages they link to (`links_to`, 1 to 5; `[[x]]` and `#x` count, plain text does not; every page's aliases are followed), a block property (`property` with `value`, or with `any_of`, see below), a period of journal days (`start_date` with `end_date`, `last_n` days or a `preset`), or any of them together. Paged with `limit` and a `cursor` (the `nextCursor` of a cut result, passed alone); `include_context` adds each block's page, references and tags |
| `find_pages` | Find non-journal pages as `{ name, aliases? }`, filtered by `text` (a substring of a name or alias), exact `names` (up to 50, each answered with its page or `null` and the closest names) and a page property (`property` with `value`, or with `any_of`, see below; with `any_of` each page also lists the strings that matched it, `{ name, aliases?, matched }`) |

## Explore: walk outward from a page

| Tool | Purpose |
|------|---------|
| `explore_context` | One page in one call: its blocks, related pages and the blocks that link to it (references, most-linking pages first), read to the end with a cursor |
| `explore_network` | The pages linked to a page as nodes and edges, in both link directions (a walk of up to 500 pages read in pages of `max_nodes` with `cursor`; `max_depth` up to 3; journals and roll-up pages that link over 30 pages are leaves; `with_snippets` says why two pages connect). With `to`, the shortest link path to a second page instead, as nodes and edges with their reference counts. Blocks that link to a page are `find_blocks` with `links_to` |
| `explore_timeline` | A page or a period over time: the journal days in a period, or the blocks on a page and the blocks that link to it by day, oldest first; or both (a period leaves out non-journal pages). `group_by` week or month, `top_concepts_limit` for what a period was about, capped by `max_blocks` and a 30,000-character budget |

## Check: a gate before you write

| Tool | Purpose |
|------|---------|
| `check_links` | Check a `[[link]]` pass on a note: prose unchanged, brackets balanced, no ref dropped, every ref names a page or alias. Each text is inline (`before`, `after`) or a file (`before_path`, `after_path`, a `.md`, `.org` or `.txt` file in the temp or graph directory, or one named in `LOGSEQ_MCP_FILE_DIRS`): exactly one of each pair |

## Memory: read and keep memories (opt-in)

Six tools, listed only when the config has a `memory` section ([configuration.md](configuration.md#memory-tools-opt-in)): `memory_view` reads, and the other five write. Without the section the server has the 10 tools above and a call by one of these names is refused as an unknown tool. A memory is a page under the memory namespace (`agent/memories` by default) with the property `agent-memory:: true`. Memory paths begin with `/memories`, which stands for the namespace. A memory about you goes under `/memories/global/`, and one about a project under `/memories/projects/<name>/`, a folder the server instructions name ([memory scopes](configuration.md#memory-scopes-and-the-sessions-project)). The folders decide what gets read, not what may be written.

| Tool | Purpose |
|------|---------|
| `memory_view` | `/memories` lists every memory, one line each, with its path (or `[[page name]]`), `type` and description; a memory's path returns its page as numbered lines (`view_range` picks some) and lists the memories under it; a path that only has memories under it lists them. A project folder, `/memories/projects/<name>`, also lists the memories at and under `/memories/global` (`include_global: false` lists the project alone; the parameter is refused with any other path). `/memories/global`, `/memories/projects` and a project folder with nothing to list are an empty list, not an error. The result is plain Markdown, not JSON; errors are JSON. Read to the end with a `cursor` |
| `memory_create` | **Writes to the graph.** Makes a new memory page from `path` and `file_text` (`key:: value` lines, then `- ` blocks) and marks it `agent-memory:: true`. It never overwrites: a repeat changes nothing, and other content at the path is an error. The answer says `changed` and gives the path and page name |
| `memory_str_replace` | **Writes to the graph.** Replaces `old_str` with `new_str` in one block of the memory at `path`, so the block keeps its uuid and references to it still resolve. `old_str` is matched against a block's own text (no line numbers, bullets or indentation of `view`) and must occur exactly once in the page. Only a block that is, and stays, what `memory_create` writes, besides the macros, block references and property lines it already holds, is edited: one holding anything else (HTML, a quote, a table, a task and so on) is refused whole, to be edited in LogSeq. Macros and block references the block holds go back byte for byte and none is added. A block that holds one beside other markup, where LogSeq may show it as text, can be changed only inside its code blocks; a code block in the same block counts as such markup, because of its fence lines ([#943](https://github.com/eborden/logseq-mcp-server/issues/943)). Also refused: an edit a retry would apply again, one that would split the block, add, remove or change a code fence line, touch a property line of a block, or remove the marker. On the first block only the value of an existing property changes. The answer says `changed`, `false` when the text was already there |
| `memory_insert` | **Writes to the graph.** Adds the blocks of `insert_text` (`- ` lines, indented to nest; no property lines) to the memory at `path`, right after line `insert_line` of `memory_view`'s text. That line must be the last line of a block: the blocks become its first children if it has children, and otherwise its next siblings. The earliest place is after the last property line; a line in the middle of a block, or past the end, is refused. If the same blocks already sit at that place nothing changes, so a retry adds them once. A place next to a numbered list item (after one, or under a block whose first child is one) is refused, since LogSeq would number the new blocks. A memory with a block that is not what `memory_create` writes, besides the macros, block references and property lines it holds, is not added to. The answer says `changed`, `false` when the blocks were already there |
| `memory_delete` | **Writes to the graph.** Deletes the one memory page at `path`: LogSeq moves its file to `logseq/.recycle/`, which is not a backup: it keeps one copy per file name, so a later delete of the same path replaces it, and a delete right after a write can keep the text from before that write. Links and block references to the page stay as written and are left dangling. Refused: `/memories`, a path with pages under it (memories or not, one only a `[[link]]` made included), a page in the graph's favorites, a page that is not a memory, and one LogSeq has not yet saved to a file (call again in a few seconds). A page only a `[[link]]` made stays after the link is removed: delete it in LogSeq. A missing path is an error, so a repeat deletes nothing more. The answer says `changed: true` only when a read shows the page gone |
| `memory_rename` | **Writes to the graph.** Renames the one memory page at `old_path` to `new_path`, and LogSeq rewrites the `[[links]]` and `#tags` to it on memory pages. It is mostly refusals, all before the write: a page at `new_path` (one only a `[[link]]` made included), `new_path` under `old_path`, pages under `old_path`, another page whose title holds the name in a `[[link]]` or with a `#`, a first block of the memory that holds its own name (LogSeq would add a `title::` line), a memory page that links to it and is in an alias group, a block on a page that is not a memory that names it (inside the namespace or outside), a memory page that names it in a form LogSeq would leave as written (another letter case, `tags::`, `#name!` and such), a page in the graph's favorites or set as `:default-home`, and a file in the way of the new name. A missing `old_path` is an error that says whether `new_path` has a page, so a repeat renames nothing more. LogSeq moves the app to the new page and leaves one empty block on the new name's parent page when that page had none; `memory_create` then refuses the parent's path. The answer says `changed: true`, with `path`, `page` and `oldPath`, only when a read shows the rename |

The line format, the limits and the errors are in [tool-behaviour.md](tool-behaviour.md).

With a `memory` section, the `find` and `explore` tools leave memory pages and their blocks out, so the model's own notes are not taken for yours ([ADR-0047](adr/0047-memory-tool-kind.md), point 8). This narrows what they search: lists, paths and totals count what is left, and no warning says it. A page the call itself names is still read: a memory page listed in `find_pages` `names`, given as `find_blocks` `page`, or as `page` (or `to`) of an `explore` tool. A memory page given as `links_to` names only the link's target, so memory blocks that link to it stay out. A walk or a path does not go through a memory page. `find_blocks` `query` leaves them out too, ranked by meaning or not, and the [semantic index](configuration.md#semantic-search-opt-in-used-by-find_blocks-query) does not embed them. Since the index holds none, a `query` with `page` naming a memory page is searched literally and says so (`semantic_unavailable`).

No memory page the call does not name is guessed either ([ADR-0048](adr/0048-memory-pages-only-by-name.md)). A short page name never resolves to one by its namespace leaf, and the closest names of a miss hold none. `check_links` reaches one by its full name alone. `resolve_refs` leaves a ref or embed into one as written, with status `memory`, unless the call names that page. A memory page is still read by its full name or an alias. Three things reach one without that: `get_block` reads a memory block by its uuid, `get_current` shows a memory page that is open, and an `explore` tool or `find_blocks` `page` reads the whole alias group of its page, so a memory page sharing an alias with that page is read with it.

## Long results

A result that is cut says so in `warnings` and sets `hasMore`. Where a call can read on, the result carries a `nextCursor`; pass it back as `cursor`, alone, to get the next part. A cursor only moves forward.

## TOON output

`find_pages` and `get_page` with `detail: "outline"` also take `format: "toon"` (the default stays `"json"`, BR-0014): a list's keys are written once, not on every row. `get_page` refuses a `format` its `detail` cannot take: `outline` takes `json` or `toon`, `page` and `full` take `json` or `markdown`. An error stays JSON.

## Markdown output and compact results

`get_page`, `get_block`, `explore_context` and `explore_network` take `format: "markdown"` (the default is `"json"`). The result is one plain text block: page properties as `key:: value` lines, blocks as indented `- ` bullets with `((uuid))` refs kept (block uuids are left out, except in `compact`), related pages and references grouped by source page, and a short footer for warnings, `hasMore` and tips. A result that is partial or has a warning also says so in one line under the title, so you know before the content; the detail is at the end. It is roughly 45-80% smaller than the JSON. `explore_context` also takes `compact: true`, which swaps block bodies for a first-line snippet plus the block's uuid (it pays off on long blocks, and `resolve_refs` is skipped with a warning). For a long page, `get_page` with `detail: "outline"` lists the top-level blocks (uuid, snippet, child count) and `get_block` reads the ones you pick. The `logseq://page/{name}` resource renders through the same code.

## Prompts

Prompts are ready-made starting points that a host shows as slash commands or a menu. Each one sends the model a short message naming the tools to call and the limits to keep. They only read.

| Prompt | Arguments | What it does |
|--------|-----------|--------------|
| `weekly_summary` | `week` (optional): `this` (default), `last`, or a date in the week | Summarize a Monday-to-Friday week of journals into a few short signals |
| `monthly_summary` | `month` (optional): `this` (default), `last`, or `YYYY-MM` | Summarize a month from its weekly pages, with a thread's trajectory where the notes or earlier months show one |
| `continue_on` | `topic` (required) | Pick up where you left off: current state, latest activity, open tasks, next step |
| `what_do_i_know` | `topic` (required) | Research a topic across the graph, with sources and gaps |
| `prioritize_tasks` | `focus` (optional) | Find open TODO and DOING tasks, spot stale ones, suggest an order |

The summary prompts end by showing the summary in the chat: no tool writes a summary page (the [memory tools](#memory-read-and-keep-memories-opt-in) write only memory pages). If you want it saved as a page, ask, and a host with file access can do it.

## Resources

| URI | Contents |
|-----|----------|
| `logseq://guide` | The reading guide: how to read results (case-insensitive names, `((uuid))` refs, `hasMore` and `warnings`), which tool to start with, and an index of tools and prompts |
| `logseq://page/{name}` | One page as Markdown text. The name is URL-encoded and may be an alias or an ISO date (`logseq://page/2025-01-01`). Pages over 50,000 characters are cut with a notice |

## Skills

The `logseq-skills` workflows combine several tools. The tool references are one file per kind (`get`, `find`, `explore`, `check`, `memory`), each tool with parameters and worked JSON examples. The files are in `skills/logseq-skills/` (also reachable at `.claude/skills/logseq-skills/` through a symlink for project-local use).

- **Recall a topic**: "What do I know about X?", one `explore_context` call per page, in parallel for several
- **Refresh on a person**: a pre-meeting read of a person's page, their recent days and what is open with them
- **History of a decision**: how a page or decision changed over time, with the blocks that matter
- **Connect two projects**: the shortest path of links between two pages, and what each link says
- **Plan the week**: "What should I work on?", find and organize TODOs, by marker and by property
- **Stale work**: find old, waiting or blocked tasks
- **Who owns it**: for a page you can name, `get_page` and its properties give the owner; for a property value you already have ("everything Alice owns"), `find_pages` or `find_blocks` with `property` and `value`
- **Weekly, monthly and yearly summaries**: structured summaries from journal entries
- **Link concepts**: add `[[links]]` to notes already written, with a gate
