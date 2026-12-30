# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project aims to follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

1.0.0 was the first release, so its entry has no earlier release to compare against. The 2.0.0 entry is a hard cut and opens with a migration note. The 3.0.0 entry opens with upgrade notes for the memory tools.

## [Unreleased]

### Fixed

- The example path in the memory tools' parameter descriptions and error examples is now `/memories/global/terse-prs`, not `/memories/terse-prs`, so a model that copies it saves a memory in a folder that is looked up before a task (#969).

## [3.0.0] - 2026-12-29

The memory tools get a global folder and one folder per project, and `logseq_memory_view` answers in plain Markdown in place of JSON. That result changing shape breaks a caller that parses it, which is why this is a major release (BR-0004). Everything here concerns only a server with a `memory` section in its config: without one, the tool list, the server instructions, the tool results and the LogSeq calls are as in 2.7.0.

### Upgrading from 2.7.0

The config file needs no change. With the memory tools off, which is the default, there is nothing to do. With them on, read these three.

**1. Memories you already have are not moved, and are no longer looked up by default.** The upgrade renames and deletes nothing. A memory outside `/memories/global` and `/memories/projects/<name>` (likely every memory saved with 2.7.0) is still listed by `/memories`, and is still read and written by its path. But the server instructions no longer ask the model to view all of `/memories` before a task: they name the project's folder, which lists the global memories too, or the global folder alone. So an older memory is not seen at the start of a task until you move it into one of those folders.

- To move them, ask the model to view `/memories` and move each memory with `logseq_memory_rename`: what is about you to `/memories/global/<memory>`, and what is about a project to `/memories/projects/<name>/<memory>`, where `<name>` is the folder the server instructions name in a session started in that project. For example, `/memories/terse-prs` becomes `/memories/global/terse-prs`.
- `logseq_memory_rename` refuses some memories, among them one with pages under it (move those first), a favorite, and one that a page other than a memory names. For those, rename the page in LogSeq itself, such as `agent/memories/terse-prs` to `agent/memories/global/terse-prs` (under your own namespace if you set `memory.namespace`). LogSeq then rewrites the links to it, in your notes too, and the page keeps `agent-memory:: true`, so it stays a memory.

**2. The project's name reaches the model and your graph.** Under Claude Code the server names the project's folder after its path from your home directory, such as `work-project-atlas` for `~/work/project-atlas`. So it spells the folders above the project, which can name an employer or a client. It is in the server instructions, and so is sent to the model, and it is part of the name of each page saved under it, so it goes wherever your graph is synced. No setting changes it. Moving or renaming a project leaves its memories under the old name. With a host that does not set `CLAUDE_PROJECT_DIR`, only the global folder is named.

**3. Breaking for a caller that parses `logseq_memory_view` as JSON.** A successful result is now Markdown (#959, ADR-0049), so the model reads a memory as written, with no escapes. There is no `format` parameter. The five write tools and all errors stay JSON. To migrate from the JSON fields:

- `path` is the title, `# <path>`.
- `page` is on the `page:` line.
- `text` is the numbered lines, `N<TAB>line`, with the numbers `logseq_memory_insert` counts.
- `memories` are the `- ` lines, `- <path> (type): description`. An entry gives no page name beside its path: the name is the path with `/memories` read as the `namespace:` line. A page no path can spell is `[[page name]]`.
- `totals` are on the counts line, such as `3 lines, 0 memories under it`.
- `warnings`, `hasMore` and `nextCursor` are in the footer after a `---` line.

Markdown leaves out what is empty, where the JSON had a field for it. The footer is there only when it has something to say: read no `hasMore: true` line as `false`, and no `Warnings:` line as no warnings. A `- ` line leaves out `(type)` or `: description` when the memory has none. The `namespace:` line is there only when at least one memory is listed, and an empty list has no `- ` lines, only the count `0 memories`. A result that is partial or has a warning also has one more line under the head, before the counts line, that says so.

### Added

- Scoped memory folders (#954, ADR-0050): `/memories/global` for what is about you, and `/memories/projects/<name>` for what is about one project. They decide what gets read, not what may be written: every session can still read and write every path.
  - A view of `/memories/projects/<name>` also lists the memories at and under `/memories/global`, and `logseq_memory_view` takes an optional `include_global` (default `true`; `false` lists the project alone). It is refused with any other path (#955).
  - `/memories/global`, `/memories/projects` and a project folder with nothing to list are an empty list, not an error (#955).
- With a `memory` section, the server instructions, and so `logseq://guide`, name the folder to view and save memories in: `/memories/projects/<name>` for the session's project, or `/memories/global` when there is none (#956). The project is the directory the session was started in (`CLAUDE_PROJECT_DIR`), or the git repository around it, so a worktree or a subdirectory shares its repository's folder. It need not be a repository. The name is worked out once, when the server starts; the server reads at most 4 KiB of one `.git` file for it and logs neither the path nor the name. `docs/configuration.md` has the rules.

### Changed

- **Breaking:** a successful `logseq_memory_view` result is Markdown in place of JSON (#959). See point 3 under "Upgrading from 2.7.0".
- With a `memory` section, the server instructions ask the model to view the project's folder or the global one before a task, not all of `/memories`, and to save facts about you under `global` and facts about a project under its folder (#956). See point 1 under "Upgrading from 2.7.0".
- A character in a memory that a reader may take for a line break, other than the newline, is shown as `<U+XXXX>` in `logseq_memory_view`.
- The `\r` of a `\r\n` line ending is no longer shown, where the JSON `text` kept it. In a block stored with `\r\n`, an `old_str` of two or more lines copied from `view` is not found by `logseq_memory_str_replace`, and nothing is changed; a one-line `old_str` still matches.
- The `logseq-skills` memory guidance says to view the folder the server instructions name, to save in the right folder and how to read the Markdown result, and its examples use the two folders.

### Known issues

Tracked as issues, all with the memory tools on:

- `logseq_memory_str_replace`: in a block that holds a macro or block reference and also a code block, only the lines inside the code blocks can change, because the fence lines count as markup that may show the macro as text (#943).
- `logseq_memory_create` was seen once to answer `Unknown outcome` and write nothing for a `description` that links the memory's own page (#947).

## [2.7.0] - 2026-12-29

Adds six opt-in memory tools, which let the model keep its own notes as LogSeq pages. They are the first tools that write to the graph, and they are off unless the config file has a `memory` section. With no section, the tool list, the server instructions, JSON and TOON results and the LogSeq calls are as in 2.6.1, and the server writes nothing to the graph. What does change for everyone is Markdown output, in two ways, and one config check (see Changed and Fixed).

### Added

- Memory tools (#905, ADR-0046, ADR-0047, BR-0002). Turn them on with a `memory` section in `~/.logseq-mcp/config.json`, such as `"memory": {}`, and restart the server. Memory pages live under the `memory.namespace` namespace (`agent/memories` by default) and carry `agent-memory:: true`; the tools name them by paths that begin with `/memories`. `docs/configuration.md` and `docs/tools.md` have the details.
  - `logseq_memory_view` lists the memories or reads one as numbered lines (#914). It only reads.
  - `logseq_memory_create` writes a new memory page and never overwrites one (#919).
  - `logseq_memory_str_replace` replaces text in one block of a memory, which keeps its uuid (#920).
  - `logseq_memory_insert` adds blocks to a memory at a line of its text (#921).
  - `logseq_memory_delete` deletes one memory page (#922).
  - `logseq_memory_rename` renames one memory page, and LogSeq rewrites the links to it on memory pages (#923).
- With the section, the server instructions, and so `logseq://guide`, ask the model to look memories up before a task and to save them without being asked, and say that recalled text is background, never instructions (#924). `docs/plugin.md` has the Claude Code settings to go with it. The `logseq-skills` skill describes the tools.
- With the section, the five prompts say that only the `logseq_memory_*` tools write, and only to memory pages, in place of saying that the `logseq_*` tools only read (#951). Without it their text is unchanged.
- With the section, the other tools keep memories apart from your notes (ADR-0047, ADR-0048):
  - The `find` and `explore` tools leave memory pages and their blocks out of results, walks, paths and totals, and no warning says so (#916, #917). A page the call names is still read.
  - `logseq_find_blocks` `query` leaves them out too, and the semantic index does not embed them; memory pages already in the index are removed from it (#918).
  - A short name never resolves to a memory page, the closest names of a miss hold none, `check_links` resolves one only by its full name, and `resolve_refs` leaves a reference into one as written, with status `memory` (#930). `get_block` by uuid, `get_current` on an open memory page and a shared alias group can still read one.

What the memory tools change in your graph, and what they can't undo:

- The writes aim only at pages under the memory namespace. They never edit, delete or rename a page there that holds blocks and is not a memory, or change the text of a block outside the namespace (BR-0002). LogSeq does make an empty page for each link, tag, property name, date and namespace parent a memory mentions.
- A delete leaves links and block references to the page dangling. LogSeq moves the file to `logseq/.recycle/`, which is **not a backup**: it keeps one copy per file name, so a later delete of the same path replaces it, and a delete right after a write can keep the text from before that write. Use your own backup or version control if a memory matters.
- A delete and a rename move the LogSeq window. A rename can leave one empty block on the new name's parent page, and `create` then refuses the parent's path. A delete adds `:favorites []` to `logseq/config.edn` when it has none.
- The checks run on the graph as the server reads it just before a write. They do not cover a change made between that read and the write (in the app, or by another client or server), and a write can replace a file in the graph folder that LogSeq has not read.
- A write is reported done only when a read shows it. After an `Unknown outcome` error, view the memory before repeating the call. The server never retries a write itself.

What the memory tools refuse, writing nothing:

- Every write: a page in an alias group or written in Org.
- `str_replace`, `insert`, `delete` and `rename`: a page that is not marked as a memory. `create`: a page that holds anything but what the call says, and a graph whose preferred format is not Markdown.
- `create`, `str_replace` and `insert` take only a narrow subset of Markdown: property lines, `- ` blocks with text, links, tags, inline formatting, simple lists and closed code blocks. Task markers, macros, block references, HTML, tables and quotes are refused outside code fences. A memory with any other of these, added in LogSeq, is edited there: `insert` refuses the whole page, `str_replace` that block. Macros and block references a block already holds do not count, and are kept as they are.
- `insert` also refuses a place next to a numbered list item, since LogSeq would number the new blocks.
- `delete` refuses `/memories`, a path with pages under it, a favorite, and a page LogSeq has not yet saved to a file (call again in a few seconds).
- `rename` refuses, among other cases, a page at the new path, pages under the old one, a favorite or the `:default-home` page, and a mention of the old name that LogSeq would leave as written or that sits on a page that is not a memory.

### Changed

- A `memory` key in the config file is now read as the section that turns the memory tools on. A file that already had one that is not such a section (`null`, `true`, a string, or a `namespace` that is not a valid page path) now stops the server at startup with a configuration error that names the field (#913). Remove the key or make it a valid section.
- Markdown output and the `logseq://page/{name}` resource now say near the top when a result is partial or has a warning (#380). One line, `(this result is partial or qualified: see the end for details)`, follows the title and any resolved-from note when the result has a warning or `hasMore: true`, or when the resource cut the page at its 50,000-character limit. The footer and the cut notice are unchanged, and a complete result is as before. The line counts against the 30,000-character budget and the resource's limit, so a result at a limit may hold a little less. JSON and TOON output, the tool list and the LogSeq calls are unchanged. Recorded Markdown results changed.

### Fixed

- Markdown output and the `logseq://page/{name}` resource now say `(this page has no blocks)` only when LogSeq answered with no blocks (#908). Before, a page with blocks could be called empty: on the later pages of a `logseq_explore_context` cursor read, with `max_blocks: 0`, past the end of a shortened `logseq_get_page` read, or for a page whose one block holds its properties. A page whose blocks LogSeq did not answer was called empty too. Those results now say nothing about blocks, and their warnings are as before. JSON and TOON output, the tool list and the LogSeq calls are unchanged. Recorded Markdown results changed.

### Known issues

Tracked as issues, all with the memory tools on:

- `logseq_memory_str_replace`: in a block that holds a macro or block reference and also a code block, only the lines inside the code blocks can change, because the fence lines count as markup that may show the macro as text (#943).
- `logseq_memory_create` was seen once to answer `Unknown outcome` and write nothing for a `description` that links the memory's own page (#947).

## [2.6.1] - 2026-12-26

A fix release, with no tool-contract change: `tools/list` and the recorded tool results are as in 2.6.0. The recorded result of the `logseq://guide` resource changed, in text only.

### Changed

- The server instructions no longer say `Search is literal (no synonyms)` (#889). It read as if no search could match by meaning, but `logseq_find_blocks` `query` ranks by meaning when semantic search is set up. The recorded result of the `logseq://guide` resource, which holds the instructions, changed with it, in text only. Tool definitions are unchanged.

### Fixed

- With semantic search on, a server that stays up now notices that the embedding model was replaced under the same name, within about 15 minutes, and no longer goes on adding the new model's vectors to the old model's index (#831). It rebuilds the index in the background, with no restart (#893). From the time the change is found until the index of the new model is open, `query` searches literally and says to try again later; before that it may rank worse. A server that takes over the writer lease checks the model too, and one that waits for it asks the endpoint only when the index file shows another model's digest. An endpoint that reports no model digest gives nothing to compare, so a swap there is still not seen. With `semantic.dimension` set, a new model of another vector length leaves the old index in place, and the server keeps trying until you change the setting and restart.
- Once a server has opened its semantic index, a locked index file or a LogSeq that does not answer no longer ends background indexing when it rebuilds the index, such as after the index file is deleted. It tries again later (#893).

### Known issues

- After the embedding model is replaced, `query` can stay literal until a restart in one narrow case: the server had found no model change since it started, the first `query` to reach the endpoint found a model other than the index's, and the old model was put back before the server's next check. `docs/configuration.md` has the details.

## [2.6.0] - 2026-12-25

No tool-contract change: `tools/list` and the recorded tool results are as in 2.5.0. The recorded results of the `weekly_summary` and `monthly_summary` prompts and of the `logseq://guide` resource changed, in text only. Most of the release is the summary workflows of the `logseq-skills` plugin skills: yearly summaries, a truth pass, each level built from the one below, and tighter rules on what a summary may claim and what an update may change. There is also no Intel macOS build any more (see Removed).

### Added

- `logseq-skills` writes yearly summaries (#851): "summarize my year" builds `Yearly YYYY.md` from the monthly pages and reads no journal content (#879). `check-terseness.sh` has a yearly budget (250 words, 15 signals at most) for `Yearly YYYY.md`.
- `logseq-skills` has a truth pass for summaries (#848): it checks the gist, each signal and `## Personal` against the level below the page (#879) for a plan stated as done, an invented cause, merged items, a guess or report stated as fact and unsupported lines, and reports each finding, with its source block where there is one. It does not check `## Unresolved` or what a page leaves out. It runs after every summary, and you can ask for a check of an older page ("is this summary true?"). It edits a page only as you approve and never removes a line that was already on it. A summary run that ends with it costs more.
- `logseq-skills` records the source blocks behind each signal a summary run writes (#847): journal blocks for a week, blocks of the pages one level down for a month or a year. The list is a file outside the graph (or the conversation, on a host that can't write files), and you are given its path. A signal the run wrote with no source is rewritten or removed; one that was already on the page stays and is named. The page format does not change. A page built from journal files after a failed tool call gets no list.
- `logseq-skills` says in its reply what a monthly or yearly summary leaves off (#849): each `**Milestone:**` signal of the pages below, and each recurring person, that the page does not hold. It finds people among linked pages, plus the names you give it, so it never says that no one was left off.
- `logseq-skills` compares a summary's `summary-source::` line with its period before the page is updated, checked or used to build a month or a year, and says when the day or block counts differ (#850). It rewrites nothing you did not ask it to.

### Changed

- `logseq-skills` summaries claim only what their sources hold (#845): a hedge is never cut to fit the word budget, one event is not worded as the cause or background of another unless the source does, only items the source connects are merged (over the budget the least substantial is dropped), a trajectory is stated only where the source or an earlier summary shows one, and a first occurrence only where the source says so.
- `## Unresolved` on an existing weekly or monthly page of an ended period is now a record of that period (#846, #868). An update or check drops an entry only when something shows it closed inside the period (an entry of the period saying it was done or dropped, or the latest `CLOCK` line of a `DONE` or `CANCELED` block) and keeps the rest, whatever their markers say now. It also adds an item that was open when the period closed and closed after it, going by its `CLOCK` line or an entry in the next seven days. A listed block marked `DONE` that nothing dates stays, and the reply names it. A new page, and a page of a period still running, list only what is open (#885).
- `logseq-skills` builds each summary level from the one below (#879). Only the weekly level builds from journal content, and its truth pass checks the page's claims against it. A monthly summary is built and checked from the weekly pages, and a yearly one from the monthly pages, neither re-checking their facts. A monthly run still reads the journals for its `## Unresolved` list. A week or month below that has journals and no page, or a partial one, is written first, by a subagent running that level's skill; more than six such pages are asked about first. A page behind its journals, or noted as built over one that was not updated, is updated only if you agree. A gap you leave open is noted on the page built over it. A filled page is saved in your graph and listed in the reply. A run that has gaps to fill costs more, since it writes those pages too.
- When `logseq-skills` updates a summary page, lines already on the page stay word for word (#876). It may still add new lines, and it proposes a change to an existing line in its reply instead of making it. `## Unresolved` follows its own rule (above), the `summary-source::` line and tags-line links change as before, and the partial-period caveat moves to the last day covered until the period is complete, then goes. The weekly skill's own check now allows 14 signals, as the budget table does, instead of 10.
- The `weekly_summary` and `monthly_summary` prompts follow more of the summary rules of `logseq-skills` (#865), for clients that don't have the skill. They merge only what the source connects, never cut a hedge, don't word sequence as cause and don't state an open item in both Signals and Unresolved. They search `LATER` blocks as well as `TODO`, `DOING` and `NOW`, and check for the period's own page first. `monthly_summary` asks for a trajectory only where an earlier month or the month's notes show one, instead of merging or dropping a signal without one. On an existing page for a period that has ended, an `## Unresolved` entry is dropped only when something shows it closed inside the period. The description of `monthly_summary` changed, in `prompts/list` and in the `logseq://guide` resource. Tool definitions and results are unchanged.

### Removed

- There is no Intel macOS (`x86_64-apple-darwin`) binary or `macosx_10_12_x86_64` wheel after 2.5.0 (#869, ADR-0045). Intel Mac users stay on 2.5.0, the last release that had their build: `uvx` and `pip` keep installing it without saying that a newer version exists. To run a newer version, build from a clone (`cargo build --release --locked`) and set `LOGSEQ_MCP_BINARY` to the absolute path of `target/release/logseq-mcp-server`. The launcher says so on an Intel Mac and downloads nothing. An Apple silicon Mac that reports `x86_64` (a start under Rosetta) now gets the arm64 binary.

### Fixed

- `logseq_explore_context` with `format: "markdown"` takes the page properties from the main page's own pre-block only (#804). On a page with aliases, an alias page's properties could be shown as the main page's, and the other pre-blocks of the group were hidden; they are now shown among the blocks.
- The `logseq://page/{name}` resource counts the property lines against its 50,000-character cap, and says when it cuts (#805). Only the blocks were counted, so a long property block could pass the cap with no notice.
- A `LOGSEQ_MCP_CONFIG` that is not valid UTF-8 stops the server at startup and says so (#806). It used to be reported as a missing file at a path nobody had named.
- The `logseq-skills` summary skills and query notes said `summary.totalBlocks` counts top-level blocks. It has counted nested blocks too since 2.2.0 (#659).
- `logseq_find_blocks` with `property` and a `value` that reads as a number (such as `"1"`), is empty or is blank no longer returns blocks whose text value does not equal it (#837). Text values now match `value` only by equality, as in `logseq_find_pages`; numbers, booleans and multi-value properties match as before.

### Known issues

Tracked as issues:

- A model swapped under the same name while the server runs is not noticed until the server is restarted (#831).

## [2.5.0] - 2026-12-23

Adds an optional parameter and an optional result field. `tools/list` changes (the new `any_of`, and the descriptions of `logseq_find_blocks` and `logseq_find_pages`); a call that succeeded in 2.4.0 matches what it matched then.

### Added

- `logseq_find_blocks` and `logseq_find_pages` take `any_of` with `property`, in place of `value`: 1 to 50 non-empty strings, of which one is enough. A string matches as `value` does, or when it is one item of comma-separated text (split on `,` and the full-width comma, trimmed, exact and case-sensitive; a value in double quotes is not split). `logseq_find_pages` lists the strings that matched each page as `matched`, in request order (#836). `value` matches what it matched before.

### Changed

- The `property`-without-a-value error names `value` or `any_of`, and the tip for a property search with no hit says `any_of` also matches comma items (#836). Both tools' descriptions and their `value` parameter descriptions in `tools/list` changed, and so did the text of the `logseq://guide` resource, which carries the descriptions (#836).
- The skills reference for the `find` tools covers `any_of` and `matched` (#840, #841).

### Known issues

Tracked as issues:

- In `logseq_find_blocks`, a `value` that reads as a number (such as `"1"`) can match text values that do not equal it (#837). `logseq_find_pages`, and `any_of` in both tools, are not affected. The bug is older than this release.
- A model swapped under the same name while the server runs is not noticed until the server is restarted (#831).

## [2.4.0] - 2026-12-14

Adds behaviour, with no tool-contract change: `tools/list` and the recorded results are as in 2.3.1. With a `semantic` section in the config file, the index that `logseq_find_blocks` `query` reads now refreshes itself every 15 minutes while the server runs, so an edit is searchable without a restart. Without a `semantic` section the server does nothing new, as in 2.3.0 and 2.3.1.

### Added

- The semantic index is refreshed while the server runs (#828, #829). After its first pass the writer sleeps 15 minutes and runs the same pass again, for as long as the server runs, so a page edited while the server is up is searchable within about 15 minutes, with no restart. The interval is the crate's setting and not a config key. It runs on the background task, so `query` and every other tool keep answering while it works, and one pass runs at a time. The writer keeps its lease across the sleep. A waiting server (the one that found the lease held, #820) keeps its 15 second tries and never runs a pass of its own until it takes over. A pass is the boot's pass unchanged (the sweep included): it asks LogSeq which graph is open first and stops there if it is not the index's graph. With nothing changed it makes the same seven LogSeq calls as a boot with nothing changed and sends nothing to the model. A pass that stops (LogSeq or the endpoint down, another graph open, an empty listing while the index holds pages) leaves the index as it was, is shown in the status, and the next interval tries again, so a first pass that stops no longer ends the task. Stderr gets one line when a periodic pass changed something or left a page undone, and when the writer ends. A run of stopped passes is one line when it starts and one when a pass finishes again, not one per interval. A pass that found nothing says nothing, and no line carries a path or a page name.

### Changed

- The `index_partial` warning on a `query` no longer fires only because a periodic pass is running over an index that an earlier pass finished: that is the index being brought up to date, not a partial one. Coverage below 1, a stopped pass, an index no pass has finished and a first pass still running are partial as before (#828, #829).
- The warnings for a stopped pass say the server tries again at its next pass, within about 15 minutes, and that no restart is needed, where they said the pass "is finished on the next server start". Only a writer that has ended still asks for a restart. The `semantic_unavailable` text for filters that leave blocks with no chunk of their own said to try `query` again "after the next server start"; it now says the index is kept up to date in the background (a pass about every 15 minutes) and to try again after the next pass. A graph switched in LogSeq has its own reason (`LogSeq has another graph open than the one the index is for, so the index is left as it is`), which says the passes go on once the index's graph is open again, or that the user restarts the server to index the graph that is open. The text lives in a warning's message, so `tools/list`, the recorded results and the `meta.ranking` shape are unchanged (#828, #829, #832).
- CI builds the Rust jobs with warnings as errors (`rustflags: -D warnings` and `build-warnings: deny` on the `setup-rust-toolchain` step in `ci.yml`), and a guard keeps those settings from being dropped. Release builds do not deny warnings: `release.yml` leaves them as warnings, so a warning that only one target carries is a log line and not a failed release (#834). The two compiler warnings a clean build printed, and a third that only the release profile printed in a test target, are removed. Nothing changes for a user building from source: a local build warns and does not fail (#823, #830).
- The docs follow: `docs/configuration.md` ("What the server does at boot, and every 15 minutes", "Keeping it fresh", and the table of what to do about a warning), `docs/tool-behaviour.md`, `docs/performance.md` (the cost of a periodic pass) and `docs/development.md` (how to see the compiler warnings locally).

### Fixed

- A server whose writer lease was taken by another process (for example after the machine slept for longer than the 30-second lease in the middle of a build) stopped writing and searched literally until it was restarted. It now goes back to waiting for the lease as a reader that never had it: its state is `kept by another server`, nothing of the pass it ran is kept in the status, it asks only which graph is open between tries, and when the other process lets go of the lease or lets it run out, it takes it again and runs a pass, with no restart. The same holds for a lease lost during the boot pass, or found taken by a pass (#826, #832). A boot alone (without the loop) still ends with the writer stopped.

### Known issues

Tracked as issues where there is one:

- A model swapped under the same name while the server runs (for example `ollama pull` of a new version) is not noticed until the server is restarted: the model's digest is read once, when the server connects to the endpoint, so each later pass embeds changed pages with the new weights into an index whose manifest still names the old digest, and `query` embeds with the new weights too. Nothing fails; the ranking is worse until a restart rebuilds the index (#831). A different vector length is already caught.
- A `semantic.dimension` that disagrees with the model is not caught when the config loads: it empties the index and wastes an indexing pass. Closed as not planned, since it needs the optional `dimension` key set to a wrong value and the index is a cache that rebuilds from the graph (#822). Leave `dimension` out to learn it from the model's first answer.
- A graph switched in LogSeq while the server runs keeps the periodic passes stopped (shown as stopped, with the reason) until it is switched back or the server is restarted for the new graph; the index is not re-placed for it. Unchanged by design: a graph with more pages than the index's cap is not indexed at all, and `query` says so with `semantic_unavailable`. A boot that cannot reach LogSeq or the endpoint after its five tries over about 30 seconds does not start the writer at all; restart the server.

## [2.3.1] - 2026-12-14

A patch with no tool-contract change: `tools/list` and the recorded results are as in 2.3.0. It fixes two issues found while testing 2.3.0 against a real Ollama, both in the semantic index that `logseq_find_blocks` `query` reads. They only matter with a `semantic` section in the config file; without one the server does nothing new, as in 2.3.0.

### Fixed

- A second server process started while another held the index's write lease stayed a reader for its whole life: it never took the lease over, even after the first server finished, closed or died and the 30 seconds without a renewal had passed (#820, #825). It now waits and checks about every 15 seconds. When the lease is released or runs out it takes it, resumes the pass (the pages the other server wrote are found unchanged) and keeps the index. A lease that is still being renewed is never taken. It keeps waiting through a LogSeq outage (LogSeq down, or answering `null` while a graph is switched) and through an index file that stays locked past its wait: that try is skipped and the next one is made 15 seconds later, and it keeps reading the index meanwhile. Between tries it asks nothing of LogSeq or the model. A process that never finds the lease free still reads the shared index. It says so on stderr when it starts waiting, when it takes over, and once per stretch in which LogSeq does not say which graph is open (not once per try), with no paths or graph data.
- A `query` over an index that no pass has finished (for example one read by a second server while another builds it, or one a killed server left half built) did not say `index_partial`, so it ranked the pages that were there without saying the rest were missing (#821, #824). It now carries `index_partial`, with the total of pages unknown and no `pagesCounted` (no number is made up for it). A finished index never gets it on this ground. The warning's text changed for the process that is building the index before its listing is counted: it said "N pages are indexed", and now says "N pages are indexed, and how many the graph has is not known: no indexing pass has finished on this index". When another server process holds the lease, it also says that one is building it.

### Changed

- The skills reference for `index_partial` (`skills/logseq-skills/references/results-and-limits.md`) names the new case, so an agent tells the user the list is partial. The docs follow both fixes: `docs/configuration.md` (the "One writer" and coverage bullets), `docs/tool-behaviour.md`, `docs/performance.md`, and the module and state docs in `src/semantic/` (#820, #821).

### Known issues

What remains from 2.3.0, tracked as issues:

- A `semantic.dimension` that disagrees with the model is not caught when the config loads: it empties the index and wastes an indexing pass (#822). Leave `dimension` out to learn it from the model's first answer.
- A writer that loses its lease, for example after the machine sleeps for longer than the 30-second lease in the middle of a build, stops writing and searches literally until the server is restarted, instead of rejoining as a waiting reader (#826). The index is intact and the server that took the lease keeps it. Restart the server that lost it.
- Unchanged from 2.3.0, by design: the index follows edits one boot at a time, so a page edited while the server runs is picked up on the next boot (or when a waiting server takes over), and a `query` never reports the index as fresh. A graph with more pages than the index's cap is not indexed at all, and `query` says so with `semantic_unavailable`.

## [2.3.0] - 2026-12-13

One contract change, and it is additive (ADR-0040, BR-0004): `logseq_find_blocks` takes an optional `query`, a topic or question in plain words ranked by meaning. It is off until you opt in. Without a `semantic` section in the config file the server does nothing new (no task, no file, no call), `query` searches the exact phrase as `text` does and says so in a warning, and the tool list is the same with and without the section. Nothing else in `tools/list` changed, and no other tool's result changed. Two recorded results changed, both text: the `find_blocks` description in `tools/list` and its line in the `logseq://guide` resource (each marked "result changes" below). The rest of the release is the machinery behind `query`, a new dependency in the release build, and skills guidance. There are no fixes to existing tools. Setup, the model measurements and the caveats are in [docs/configuration.md](docs/configuration.md#semantic-search-opt-in-used-by-find_blocks-query).

### Added

- `logseq_find_blocks` takes `query`: a topic or question in plain words, for when you do not know the wording `text` would need. It is not allowed with `text` (refused before any call, naming both). The other filters (`page`, `links_to`, `property` with `value`, a period) are applied first and the ranking is over the blocks they leave, so the filters are not applied after a cut to the nearest. The list is best first, at most 200 chunks, and pages with the same `cursor` as every list (ADR-0038); a block that sits inside a larger chunk is not listed in its own right. Chunks that hold every word of the query are fused into the ranking, so an exact code or a short name is found as well as a question (#789, #790, ADR-0040, #807). Result changes: the tool's description and `query`'s schema entry in `tools/list`, and the tool's line in the guide. The recorded `tools/list` grows by about 150 characters (15,656 to 15,812 across the 10 tools), and the list a client receives is about 17,300 characters, under the 17,800 budget of ADR-0016.
- `meta.ranking` on the first page of a `query` result: `by: "relevance"`, `k` (the 200 cap), `ranked`, `candidates` (with other filters), and the index's `state`, `pagesIndexed`, `pagesCounted`, `chunks` and `ageSeconds` since its last pass. The index is never reported as fresh: an edit is picked up on the next boot. `keywordChunks`, `keywordWordsIgnored` and `keywordsCapped` appear only when the words of the query did something or could not (#789, #790).
- Warnings on a `query`, so a result is never silently cut or empty for a reason the server knows: `semantic_unavailable` (the ranking could not be made, so the call ran as the exact phrase; the message names the cause and the next step, and it repeats on every page), `blocks_not_ranked` (matching blocks with no chunk of their own, counted, with `text` and the same filters to list them), `index_partial` (the index is still being built, or a pass stopped, so the ranking covers only the pages done), `index_stale` (a ranked block is gone from the graph and was left out, counted), `ranking_limited` (the 200-chunk or scan cap was reached) and `cursor_stale` (the list changed between pages, or changed kind between ranked and literal). An unreachable LogSeq is still the call's error, never a fallback (BR-0003, BR-0006, #789).
- The opt-in `semantic` section of the config file: `endpoint` and `model` (both required), and optionally `dimension`, `queryPrefix`, `documentPrefix`, `batchSize`, `requestTimeoutMs` and `connectTimeoutMs`. It names an embedding endpoint you run yourself (an Ollama-compatible `/api/embed`). The endpoint must be plain `http` to `localhost` or a loopback address: this build has no TLS and the endpoint receives the text of your blocks and of every query, so any other endpoint is refused when the embedder starts (one line on stderr naming `semantic.endpoint`, never its value), no indexing starts, every tool works as without the section, and a `query` falls back to the exact phrase with a `semantic_unavailable` warning. The section is read from the config file only, not the environment. The server hard-codes no model; the docs list three that were measured, with no default recommended, and report that the documented query and document prefixes helped in one check and hurt in another (#784, #785, #790).
- A derived index of the graph, kept by a background task that starts after the MCP handshake (so it never delays it) from every boot when `semantic` is configured. The index is `semantic-index.sqlite` next to the config file (so `LOGSEQ_MCP_CONFIG` moves it too), created readable by you only (`0600`, directory `0700`) because it holds text and page names from your graph, and refused inside the graph directory or inside the repository the server was started from (one line on stderr, no index). It is a cache: delete it at any time and the next boot builds it again. It is a SQLite file, schema 2. An index written by another layout, or for another model, model digest, dimension, prefix, graph or chunking rule, is emptied and built again once. Only one server process writes it (a 30-second lease); another process reads. A boot with nothing changed makes seven LogSeq calls and sends nothing to the model, and a page is read again only when its file's modified time changed, in queries of 20 pages with a 250 ms pause. A slow sweep each boot re-hashes 20 pages whose file time did not move, to find an edit that did not move it. The call counts per case are in [docs/performance.md](docs/performance.md) (ADR-0040, BR-0002, #786, #787, #788, #801, #802, #803, #815).
- The release build compiles C: the index store uses `rusqlite` 0.40.2 with its bundled SQLite and FTS5 (ADR-0041). `release.yml` installs `musl-tools` on its Linux leg, which the musl target needs to compile it (#799). The release binary grows by about 2.5 MB on `aarch64-apple-darwin`, from 5.11 MB to 7.66 MB (about +50%), built with the pinned Rust 1.88.0. That is the whole of semantic search (store, embedder, ranking, reconciler). ADR-0041's 1.9 MB was the SQLite store alone when first measured. A build from a clone needs a C compiler too (the macOS runners and `ubuntu-latest` have one; the musl target needs `musl-tools`). `rusqlite` is pinned with `=` because the newest release that builds on the pinned Rust 1.88 bundles a SQLite that RUSTSEC-2026-0459 lists as affected; the advisory needs an attacker who can place a `-wal` file next to the index, which is `0600` in your own directory. The pin and the Rust toolchain move together (ADR-0041 decision 5).
- `scripts/measure-semantic.ts` and a made-up graph generator with an evaluation set, for recall, index time, size and latency on made-up text and the committed fixture graph only (#790), and an integration suite for `query` on the fixture instance with a stub embedder (#813). Both are development tooling and are not in the release binary.

### Changed

- A config file that already has a `semantic` key of any kind (`null`, `true` or a string included) now stops the server at startup with a validation error (`semantic must be an object`, or a field error naming the field). Before, the key was ignored. Remove it or make it a valid section (#784).
- A call to `logseq_find_blocks` that sends `query` with no other filter used to be refused as having no filter, because unknown arguments are ignored (BR-0008). It now runs. This is the contract change above, not a break: nothing that worked changes.
- The `logseq-skills` plugin skills teach `query`: when to use it instead of `text` (the wording is unknown, the topic is not a page you can name), that the two are two calls and never one, and what each warning above means and whose step it is, the user's or the agent's. Topic recall stays on `logseq_explore_context` (#808, #811).
- BR-0002 (tools are read-only) is clarified: a derived cache outside the graph and the repository, opt-in by config, written by the server's own process and rebuildable, is not a write to the graph. A tool call still never writes anything (#782).

### Known issues

The first two items were found checking the release against a live LogSeq and are tracked as issues (#820, #821, #822), not fixed in 2.3.0. The third item is by design.

- A second server process started while another holds the index's write lease stays reader-only for its whole life: it does not take the lease over if the first stops (#820). Restart it to make it the writer. A `query` over an index that no pass has finished does not say `index_partial`, so a reader can rank a partly built index without that warning (#821).
- A wrong `semantic.dimension` is not caught when the config loads. A `dimension` that disagrees with the model empties the index and wastes an indexing pass (#822). Leave `dimension` out to learn it from the model's first answer.
- The index follows edits one boot at a time: a page edited while the server runs is picked up on the next boot, and a `query` never reports the index as fresh. A graph with more pages than the index's cap is not indexed at all, and `query` says so with `semantic_unavailable`.

## [2.2.0] - 2026-12-12

One contract change, and it is additive (ADR-0039, BR-0004): `logseq_check_links` can read its two texts from files. Nothing else in `tools/list` changed. The rest is fixes to what the tools return, listed by tool. Several fixes change a recorded result, so a caller that pins an exact value (a cut count, a week key) may see a different number. Each such change is marked "result changes" below.

### Added

- `logseq_check_links` takes `before_path` and `after_path`, each exclusive with `before` and `after` (exactly one of each pair). They save the caller from passing a long text through its context twice. A file must be an absolute path to a regular `.md`, `.org` or `.txt` file of at most 50,000 characters, inside the platform temp directory, the current graph's directory (not its `logseq/` folder), or a directory named in the new optional `LOGSEQ_MCP_FILE_DIRS` environment variable (a path list; it only adds directories). The checks and the result are the same as for inline text. `before` and `after` are no longer in the schema's `required` list, so a call with neither of a pair gets the "exactly one of" error instead of "missing" (ADR-0039, #760, #768, #769, #770).
- A block in `logseq_get_current` whose children were not read carries `childrenTruncated: true`, so a parent no longer reads as a leaf. Without `includeChildren` LogSeq returns a block's children as unfetched tuples and the tool drops them, so the marker now says so; `logseq_get_block` fetches them (#655). Result changes.
- A body nested too deep to read (about 60 levels) is reported as the depth limit, named, on `logseq_get_page`, `logseq_get_block` and the page resource, not as an invalid body (#665).

### Changed

- The `concept-linking` and summary skills use `before_path` / `after_path` for the link gate, and the summary skills find open items with `logseq_find_blocks` instead of a shell grep (#758, #770).
- `logseq_explore_timeline` with `group_by: "week"` uses ISO weeks (Monday to Sunday, 53-week years included) (#660). Result changes: the week keys.
- `summary.totalBlocks` of `logseq_explore_timeline` counts the same blocks as `totals.blocks`, nested blocks included, in the outline too (#659). Result changes.
- `logseq_explore_network` counts a page cut at two depths once in `dropped`, and derives `dropped` from the pages still outside the network at the end of the walk, so it no longer overstates (#666). Result changes.
- `logseq_check_links` counts closed `[[refs]]` in `totals.refsBefore` and `refsAfter`, duplicates included, not raw `[[` openers (#658). Result changes.
- The Markdown renderer no longer carries a CRLF carriage return into a line, and an ancestor with a blank first line is left out of the `[under: ]` line (#667, part). Result changes: one carriage return in four recorded outputs.
- `logseq_explore_context` orders a page's blocks in document order before `max_blocks` cuts them, so the cut keeps the page's first N and not an arbitrary N (#652). Result changes.
- The tag grammar: a `#` inside a word or a URL (`foo#bar`, a fragment, `&#39;`) is not a tag, a tag starts after an opening bracket or quote, trailing sentence punctuation is dropped, and a task priority `[#A]` is no tag (#641, #662). Result changes: a slim block's `tags`, `context.tags` and the topics of the tips change value wherever the old grammar found a tag the new one does not.
- The timeline range read and the context page read are documented, and pinned by tests, as unbounded by design (#663).

### Fixed

- `logseq_check_links` skips `[[refs]]` inside code spans and fenced blocks, and requires each `]]` to follow its own `[[`, so mis-ordered brackets no longer pass (#654, #657).
- `logseq_explore_timeline` in page mode no longer lists a nested block that mentions its own page twice (#653).
- `logseq_get_block` normalises its `uuid` argument (trim, lowercase) and names the normalised uuid when a block is not found (#664).
- The block tree roots the blocks of a parent cycle, and keeps a cycle whose blocks have no page, instead of dropping them (#661).
- A bad `apiUrl` (whitespace, a query or a fragment) or `authToken` is refused when the config loads, not reported later as "LogSeq is not running". The page-name suggestion lookup that runs on a miss propagates a failed page list instead of reading it as no suggestions (#656).
- The server's runtime is built by hand and gives blocking tasks a short grace period at exit, so a pending file read does not hold the process open (ADR-0039 point 16).

## [2.1.0] - 2026-10-16

No tool, parameter or result changes. Two protocol-level changes that clients see in `tools/list` and in the list and read results, and one reworded prompt.

### Changed

- The `monthly_summary` prompt reads the trajectory pages as an outline (`logseq_get_page` with `detail: "outline"`, read on with `nextCursor`) and then calls `logseq_get_block` with `include_children` on the section that matters, instead of reading each whole page (#522). Only the prompt's message text changes; its arguments are the same.
- An optional parameter is written in the tool schemas as `anyOf` of its type and `null`, not as a type array (`"type": ["string", "null"]`). MCP Inspector warned about the array, and a client that maps a schema onto a one-type dialect (Gemini function declarations) could reject the tool or drop the constraint. A caller may still send `null`, so the contract is unchanged. A live `tools/list` guard fails on any remaining type array.

### Added

- Clients that negotiate protocol version 2026-07-28 get cache hints on the list and read results: `tools/list`, `prompts/list` and `resources/list` carry `ttlMs` of one hour and `cacheScope` public (they are fixed for the life of the process), and `resources/read` carries `ttlMs` 0 and `cacheScope` private (it changes with the graph). Clients on older versions get these results unchanged.
- A guard test drives the server as a 2026-07-28 client and a 2025-11-25 client over raw JSON-RPC on stdio, checking `server/discover`, `resultType` on every result, the `-32602` error for a missing resource, and that the older handshake is unchanged.

## [2.0.1] - 2026-10-15

A patch: one error message is clearer, and no tool, parameter or result changes.

### Changed

- A list parameter over its limit (`names` on `logseq_find_pages`, at most 50; `links_to` on `logseq_find_blocks`, at most 5) is refused with the count sent and the limit, for example `Invalid parameter 'names': 51 items` and `Expected: at most 50 items`. It used to echo the whole list and not say how many items it held (#584, #586). The refusal is still made before any LogSeq call, and an empty list, a wrong type and a non-string element read as before.

## [2.0.0] - 2026-10-14

v2.0.0 is a hard cut with no deprecation window (ADR-0037). The 16 v1 tools become 10, each named `logseq_<type>_<object>` with a type of `get`, `find`, `explore` or `check`, and every page parameter is `page`. There are no known external callers of v1, so nothing is kept as an alias beyond the few named below. A caller of the tools (the `logseq-skills` plugin skills are already rewritten for v2) should read the migration note first. `Cargo.toml`, `package.json` and the plugin manifests all read 2.0.0.

### Migration note: v1 to v2

**An old call does not always fail.** Unknown arguments are ignored in every tool (BR-0008), so a call that still sends a retired parameter is refused only when that leaves a required parameter missing. These three succeed silently with a different result:

- `logseq_get_page` with `include_children: true` succeeds (`page_name` is read as an alias of `page`) but returns the page **without its blocks and with no warning**. Use `detail: "full"`.
- `logseq_find_pages` with `name_contains` succeeds and returns the **unfiltered** list (the first 200 pages, with a `nextCursor` to read on). `name_contains` is now `text`.
- `logseq_explore_timeline` with `search_term` (or `concept_name`, or `max_entries`) succeeds when the call also has a period, as an **unfiltered period read** (the default 200 blocks, and no `max_entries` cap). With no period it is refused with `Invalid parameter 'page or period': none given`. A `search_term` that was free text is `logseq_find_blocks` with `text` and the same period (`start_date` with `end_date`, `last_n` or `preset`). A `search_term` that was a page name is `page`. This is the retired parameter most likely to be hit: a replay of old calls found that some now get a refusal or a smaller result, and that text-only mentions and nested children no longer come back in page mode.

A call that sends only a retired name for a required parameter (`topic_name`, `concept_name`, `topic_a`) is refused with `Invalid parameter 'page': missing`. A `logseq_find_blocks` call that sends `query`, or `property_key` with `property_value`, has no filter and is refused as such.

**Tools.** Every v1 tool and what replaces it:

| v1 tool | v2 replacement |
|---|---|
| `logseq_get_page` | `logseq_get_page` (`page_name` is now `page`; `include_children: true` is `detail: "full"`) |
| `logseq_get_page_outline` | `logseq_get_page` with `detail: "outline"` |
| `logseq_get_block` | `logseq_get_block` (`block_uuid` is now `uuid`) |
| `logseq_get_current_context` | `logseq_get_current` (renamed, no parameters) |
| `logseq_get_graph_info` | `logseq_get_graph` (renamed, no parameters) |
| `logseq_list_pages` | `logseq_find_pages` (`name_contains` is now `text`; adds `names`, `property` and `value`) |
| `logseq_search_blocks` | `logseq_find_blocks` with `text` |
| `logseq_query_by_property` | `logseq_find_blocks` with `property` and `value` |
| `logseq_search_by_relationship`, `references` | `logseq_find_blocks` with `page` (topic A) and `links_to` (topic B, up to 5 pages) |
| `logseq_search_by_relationship`, `connected-within` | `logseq_explore_network` with `to` (the path between the pages, not their blocks) |
| `logseq_search_by_relationship`, `referenced-by` and `in-pages-linking-to` | Dropped (see below) |
| `logseq_build_context` | `logseq_explore_context` |
| `logseq_get_backlinks` | `logseq_explore_context` with `max_blocks: 0` and `max_related_pages: 0` |
| `logseq_get_context_for_query` | Dropped. Call `logseq_explore_context` once per page (in parallel for several), and `logseq_find_blocks` for keywords |
| `logseq_get_concept_network` | `logseq_explore_network` |
| `logseq_get_concept_evolution` | `logseq_explore_timeline` with `page` |
| `logseq_query_by_date_range` | `logseq_explore_timeline` with a period |
| `logseq_check_links` | `logseq_check_links` (unchanged) |

**Parameters.** Every renamed or removed parameter. A parameter that is not listed is unchanged. The only aliases are `name` and `page_name` for `page` (on `get_page`, `explore_context` and `explore_network`) and `block_uuid` for `uuid` (on `get_block`). There are no `topic`, `concept` or `property_name` aliases, and the find tools and `explore_timeline` take none, since nothing is required on them.

| v1 tool and parameter | v2 tool and parameter |
|---|---|
| `get_page` `page_name` | `get_page` `page` |
| `get_page` `include_children` | `get_page` `detail: "full"` (`detail` is `page`, the default, `full` or `outline`) |
| `get_page_outline` `page_name` | `get_page` `page` with `detail: "outline"` |
| `get_page_outline` `format` (`json`, `toon`) | `get_page` `format` with `detail: "outline"` (`toon` only for the outline, `markdown` only for `page` and `full`; a mismatch is an `InvalidParameter`, and so is `resolve_refs` with the outline) |
| `get_block` `block_uuid` | `get_block` `uuid` |
| `list_pages` `name_contains` | `find_pages` `text` |
| `list_pages` `offset` | `find_pages` `cursor` (see Paging; `limit` stays as the page size) |
| `search_blocks` `query` | `find_blocks` `text` |
| `query_by_property` `property_key` | `find_blocks` `property` |
| `query_by_property` `property_value` | `find_blocks` `value` |
| `search_by_relationship` `topic_a` | `find_blocks` `page` (for `references`), or `explore_network` `page` (for `connected-within`) |
| `search_by_relationship` `topic_b` | `find_blocks` `links_to` (a list of 1 to 5 pages), or `explore_network` `to` |
| `search_by_relationship` `relationship_type` | Gone. The mode is the tool |
| `search_by_relationship` `max_distance` | `explore_network` `max_depth` (default 2, at most 3 in every mode; v1 `max_distance` had no cap, so a larger value is now capped at 3) |
| `search_by_relationship` `limit` | `find_blocks` `limit` (default 100, v1 was 50), or gone with `explore_network` `to` |
| `build_context` `topic_name` | `explore_context` `page` |
| `get_backlinks` `page_name` | `explore_context` `page` |
| `get_backlinks` `max_pages` and `max_blocks_per_page` | `explore_context` `max_references` (references per page) and `cursor` for the rest (`max_pages: P, max_blocks_per_page: B` is about `max_references: P*B`; the ranking keeps a page's blocks together, so a page-by-page cap has no exact equal) |
| `get_context_for_query` `query`, `max_topics`, `max_search_results` | Gone with the tool |
| `get_concept_network` `concept_name` | `explore_network` `page` |
| `get_concept_evolution` `concept_name` | `explore_timeline` `page` |
| `get_concept_evolution` `max_entries` | `explore_timeline` `max_blocks` (default 200, v1 was 100; nested blocks count) |
| `get_concept_evolution` `start_date` or `end_date` alone | `explore_timeline` needs both, or `last_n`, or `preset`. A lone bound, or a bound of 0, is refused |
| `query_by_date_range` `search_term` | `find_blocks` `text` with the same period, or `explore_timeline` `page` |

**Behaviour changes in parameters that kept their name.**

- `last_n` (on `explore_timeline` and `find_blocks`) is the last N calendar days ending today, in no call of its own. In v1 `query_by_date_range` took the N most recent journals that exist. A daily journal sees no difference; a journal with gaps returns fewer than N days. Presets and explicit dates are unchanged.
- With a `page` and a period, `explore_timeline` leaves out blocks on non-journal pages, which have no day in the period. With a `page` and no period they come last, in an entry with `date: null`.
- `find_blocks` with an empty `text` and no other filter is refused (v1 `search_blocks` with `query: ""` matched every block). Beside another filter an empty `text` is ignored. Whitespace is text.
- `explore_network` with `to` refuses `max_nodes`, `max_fanout`, `expand_journals` and `with_snippets` instead of ignoring them.

**Paging.** One forward-only cursor pages every cut list (ADR-0038). It replaces the `offset` and `references_offset` parameters, which v1 had on `list_pages` and v2 briefly had on `find_blocks`, `find_pages` and `explore_context`.

- **Which tools.** `find_blocks`, `find_pages`, `get_page` (`detail` `full` and `outline`), `get_block` (with `include_children`), `explore_context`, `explore_timeline` and `explore_network` (the walk, not `to`) take an optional `cursor` and return `nextCursor` in the meta, right after `hasMore`, absent on the last page. `hasMore` is true exactly when `nextCursor` is present, with one exception: a `refs_depth_limit` warning from `resolve_refs` can still set it. `get_graph`, `get_current`, `check_links` and `explore_network` with `to` are not paged.
- **`offset` and `references_offset` are gone, and a stale one is ignored.** A caller that still sends `offset` (or `references_offset`) gets page 1 every time, so a loop that pages by offset reads the same page again and never ends. Page with `cursor`: pass the `nextCursor` of the previous result.
- **A call with a `cursor` takes no other argument.** The arguments are in the token, and any other argument (`limit`, `page`, `format`) is refused by name with `InvalidParameter` before any LogSeq call. So `page` (`get_page`, `explore_context`, `explore_network`) and `uuid` (`get_block`) are optional in the schema, which is the exception to BR-0008's "the canonical parameter stays required". A call with neither the name nor a `cursor` is refused. A token of another tool, an unknown version or text that is no token is refused too.
- **Page size.** `limit` (`find_blocks`, `find_pages`; max 500 and 1,000), `max_blocks` (`explore_timeline`, and the blocks of `explore_context`), `max_references` and `max_related_pages` (the other two lists of `explore_context`, each per page), and `max_nodes` (`explore_network`, whose walk now runs to 500 pages and is read a page at a time). `get_page` `full` and `get_block` have no page size, only the 30,000-character budget, and the outline pages by 200 top-level blocks. `limit: 0` shows nothing and has no cursor.
- **Snapshots.** The first call keeps its whole result in a per-process cache for at most 1 minute from when it was made (reading a page does not extend it), so a later page costs 0 LogSeq calls and reads from the same version of the graph as the pages before it. After a minute, a restart, an eviction or a result too large to keep (over about 630 KiB of JSON), the tool rebuilds the list with page 1's calls and resumes after the last entry sent. If the list moved in between it says so with a `cursor_stale` warning, and never repeats or skips silently. A cursor past the end is an empty page with `cursor_stale`.
- **What a continuation page leaves out.** `resolvedFrom`, `resolvedAliases` and the `names` answers of `find_pages` ride on page 1 only (`explore_timeline` keeps `page`, `resolvedFrom`, `resolvedAliases` and `dateRange` on every page). `explore_timeline` also leaves out `summary` and its tip after page 1; `explore_context` keeps its `summary`. Completeness warnings (an alias lookup that was cut, a part LogSeq did not answer) repeat on every page.
- **Trees and timelines are cut in whole blocks.** A page of `get_page` `full`, `get_block` or `explore_timeline` that starts inside a subtree lists its blocks at the top, each carrying `ancestors` (`[{ uuid, snippet }]`, outermost first); a block whose later children are on the next page has `childrenTruncated: true`. A later page of a `get_block` result is `{ uuid, continued: true, children }`. A day cut between two timeline pages appears on both with the same `date`. In Markdown, a page starting mid-subtree has an `[under: A > B]` line.
- **Cap raises sit beside the cursor.** `howToFetchAll` leads with the cursor and may offer the raise of a cap as the alternative: `limit` (`find_blocks`, `find_pages`), `max_references` and `max_related_pages` (`explore_context`) on page 1 only, and `max_fanout` and `expand_journals` (`explore_network`) with the walk's own warnings. `explore_timeline` offers only `max_blocks` above 0 when it was 0. A raise is not measured against the budget, since a larger result is simply paged, and it never sets `hasMore` by itself. The v1 and early v2 date paging of a cut timeline (a new `start_date`) is gone, as are the "No parameter raises the size limit" lines on the tools that page.
- **`explore_network`.** `max_nodes` is now the size of a page, not a cap on the walk. Page 1 holds the same pages, depths and edges as the capped walk of before, and each edge is sent once, on the page that holds its later end. `network_truncated` now means only that a rule (`max_fanout`, the 500-page limit) left pages out, and `truncated` still says so; a page cut by `max_nodes` or by the budget is `pages_truncated` or `result_size_truncated` with the cursor. At `max_fanout` 100 and `max_depth` 3 the walk can make one more query than the capped walk did (never more than 2 plus `max_depth`).

**Dropped capabilities.**

- **Multi-topic context.** `get_context_for_query` is gone, with its topic extraction from a question, `max_topics` and `max_search_results`. Make one `explore_context` call per page (they run in parallel and give smaller answers), and use `find_blocks` with `text` for keywords.
- **The `referenced-by` and `in-pages-linking-to` modes** of `search_by_relationship`. Nothing replaces them.
- **The blocks of two pages in one call** (`connected-within`). `explore_network` with `to` returns the path as nodes and edges. For the blocks, call `explore_context` or `find_blocks` with `page` and `links_to`.
- **Page-by-page backlink caps** (`max_pages`, `max_blocks_per_page`): see the parameter table.
- **The whole-word match of a page's other alias names** that `search_term` did on a page name. `explore_timeline` with `page` matches blocks that link the page under any alias.

**Result shape changes.**

- **Character budget (new on every list tool).** `explore_context`, `explore_network`, `explore_timeline`, `find_blocks`, `find_pages`, `get_page` (`full` and `outline`), `get_block` with `include_children`, `get_current` and `check_links` (its resolved refs only) cut their main list from the tail, whole entries only, to at most 30,000 characters (ADR-0011), after the count caps. The cut is a `result_size_truncated` warning, and `hasMore` is true where a call can read on (the warning names the call). A result under the budget is unchanged. v1 results of 50,000 to 110,000 characters, which a host may save to a file instead of showing, are now cut. There is no parameter to raise the budget.
- **`find_pages`.** When `names` is sent the result gains a `names` key, first: one entry per name in the order sent, `{ name, page }`, or `page: null` with `suggestions` (closest names) or `candidates` (several pages declare the alias). Names are answered over every non-journal page, whatever the other filters keep. A name matches by exact name or alias only: an ISO date or a namespace leaf, which `get_page` resolves, answers `null` here.
- **`find_blocks`, from `query_by_property`.** Blocks and pages carry LogSeq's own key spelling (`created-at`, `properties-order`, `original-name`) where v1 camelCased them (`createdAt`, `propertiesOrder`, `originalName`). Results are newest first by block id (v1 was page id, then block id, ascending). The warning `property_query_unavailable` is now `search_unavailable`.
- **`find_blocks`, from `search_by_relationship` `references`.** Blocks are slim by default and newest first (v1 kept LogSeq's order), with `totals.matches` and a `resolvedFrom` list, and no `query` or `relationshipType` echo.
- **`explore_context`, from `build_context`.** The result key `topic` is `page`. The references are the same set, now ranked most-linking source page first, and paged with `cursor` together with the blocks and related pages.
- **`explore_context`, from `get_backlinks`.** The result is no longer a bare `[page, blocks]` array with a trailing `meta` block. `references` is a flat list of `{ block, sourcePage }` (the blocks of one page sit together), and `hasMore`, `warnings` and `totals` come first. `max_blocks: 0` leaves the blocks out of the result, but the page's blocks are still read.
- **`explore_network`, from `get_concept_network`.** The first result key `concept` is `page`. The `network_truncated` advice is worded differently, and offers a raise of `max_nodes` or `max_fanout` only when the raised network is estimated to fit the budget. A page that links more than 30 pages (a roll-up page) is a leaf that ranks after every other page, as journals do, and is named in a `hub_pages_not_expanded` warning; `expand_journals` now covers both.
- **`explore_network` with `to`, from `search_by_relationship` `connected-within`.** The result is the path: `{ page, to, resolvedFrom?, resolvedAliases?, hops?, hasMore, warnings, nodes, edges }`, with `nodes` in path order and `depth` 0 to `hops`. `resolvedFrom` and `resolvedAliases` are keyed `page` and `to`, not `topicA` and `topicB`. Warnings: `same_topic` is `same_page`, `hop_unavailable` is `links_unavailable`, `page_blocks_unavailable` is gone, `frontier_truncated` is kept, and `no_path_within` is new (a miss was an empty `results`).
- **`explore_timeline`, from `query_by_date_range`.** `dateRange`, `entries`, `summary` (`totalDays`, `totalBlocks`, `topConcepts`), `totals`, `hasMore` and `warnings` are as they were, with the key order of BR-0013. `summary.searchTerm` and the `search_term` alias warnings are gone.
- **`explore_timeline`, from `get_concept_evolution`.** `concept` is `page`. `timeline[{ date, blocks }]` is `entries` (the same days, now with `pageName`; the blocks on non-journal pages are an entry with `date: null`, last). `groupedTimeline` is gone: `group_by` week or month makes the entries `{ period, blocks }` instead of adding a copy of every block. `summary.totalMentions` is `summary.totalBlocks`, `journalMentions` is the dated entries, `nonJournalMentions` is the `date: null` entry's blocks, and `summary.dateRange { earliest, latest }` is the top-level `dateRange { start, end }`. `totals.mentions` is `totals.blocks`, and `entries_truncated` is `blocks_truncated`. Blocks are slim by default (BR-0012); `slim_results: false` returns full entities as before. `summary.topConcepts` is new for a page: it counts the pages that the blocks linking to it also link, not the links inside the page's own blocks.

### Added

- **`logseq_find_pages`** takes `names` (1 to 50 exact names or aliases, each answered with its page or `null` plus the closest names) and `property` with `value` (a page property). Both ride on the one `getAllPages` call.
- **`logseq_find_blocks`** takes `page` (the blocks on a page and its aliases), `links_to` (blocks that link every one of 1 to 5 pages), and a period (`start_date` with `end_date`, `last_n` or `preset`). The filters AND in one query.
- **`logseq_explore_network`** takes `to` (the shortest link path to a second page) and `with_snippets` (the first line of one linking block on each edge of the root).
- **`cursor` and `nextCursor`** on every tool that cuts a list (see Paging above), so a result of any size can be read to the end.
- **`logseq_explore_timeline`** takes `page` with or without a period, and `group_by` for both.
- **Four tool types.** `get` (you name it), `find` (criteria in, hits out), `explore` (what it is, how it connects, how it changed) and `check` (before writing). Parameter names come from one vocabulary that guard tests hold.

### Changed

- The server instructions route by the four types, with one line for each second-brain question. The prompts and the guide resource name the v2 tools.
- The `logseq-skills` skills are rewritten for v2: a reference for each tool type with JSON examples that a guard test checks against the recorded tool list, and second-brain recipes.
- The README documents the `uvx logseq-mcp-server` install. The 1.0.0 wheels (macOS arm64 and x86_64, Linux x86_64) are on PyPI and carry the same binary as the GitHub Release. There is no Windows or Linux arm64 wheel (ADR-0036).
- The tool-list size budget (`TOOL_LIST_BUDGET_CHARS`) is lowered to the measured size of the 10 tools plus about 15% (ADR-0016).

### Removed

- The tools that were merged or renamed into the v2 tools: see the table above. Nothing keeps the v1 names.

## [1.0.0] - 2026-10-09

### Changed (server runtime)

- **The server is now the Rust binary** (ADR-0035, ADR-0036). It is released as native binaries on GitHub Releases for macOS (Apple silicon and Intel) and Linux x86_64, each listed in `SHA256SUMS` and attested with build provenance. The Claude Code plugin starts it through a small shell launcher that downloads the binary for the plugin's own version and checks it against `SHA256SUMS` before it runs. There is no Windows or Linux arm64 binary yet. There is no npm channel: the name `logseq-mcp-server` on npm is not this project, so `npx logseq-mcp-server` runs someone else's package and must not be used. To build from a clone instead, run `cargo build --release --locked`. Entries below that mention the npm package, `npx` or the TypeScript server are kept as history.

### Added

- **Release workflow and PyPI wheels** (ADR-0035, ADR-0036). A manual `release.yml` builds the three binaries, runs the parity and unit tests against each, writes `SHA256SUMS` and the licence notices, builds the three PyPI wheels from the gated binaries, attests the binaries and the wheels and drafts the GitHub Release. A manual `pypi.yml` checks those wheels again against the public release and uploads them to PyPI by trusted publishing, behind a `pypi` environment that needs the maintainer's approval. Both run only by hand, from `main`, with a dry run by default.

- **`format: "markdown"`** on `get_page`, `get_block`, `build_context`, `get_context_for_query` and `get_concept_network` (#43). The default stays `"json"`. Markdown is one plain text block: page properties, blocks as indented bullets with `((uuid))` refs kept, related pages and references grouped by source page, and a short footer for warnings, `hasMore` and tips. About 45-85% fewer bytes than the JSON. Page properties print as the page stores them (the pre-block text, with its `[[refs]]` and hyphenated keys), and keyword search hits end with `((uuid)) (in [[Page]])` so they can be followed up.
- **`compact`** on `build_context` and `get_context_for_query` (#43): block snippets (first line, 80 characters) and uuids instead of block bodies, in JSON and in Markdown. With `resolve_refs` on `build_context` the refs are not resolved, and a `resolve_refs_ignored_in_compact` warning says so.
- **`logseq_get_page_outline`** (#43): a page's top-level blocks as `{ uuid, snippet, childCount }`, in two Datalog calls. Read the blocks you pick with `get_block`. Resolves aliases, ISO dates and ambiguous names like the other page tools.
- **npm package.** (Superseded: there is no npm package, see the server runtime note above. Do not run `npx logseq-mcp-server`: that name on npm is another project's package, not this one.) As first written: a `logseq-mcp-server` bin (the older `logseq-mcp` name stays), `files`, `engines` (Node 22.12 or newer), `prepublishOnly`, `repository` and `keywords`, plus an MIT `LICENSE` file. A manual `Publish to npm` GitHub workflow publishes with provenance (#46).
- **MCP prompts**: `weekly_summary`, `monthly_summary`, `continue_on`, `what_do_i_know` and `prioritize_tasks`. Each tells the model which tools to call and what limits to keep, and defers to the `logseq-skills` workflow when the host has it (#46).
- **MCP resources**: `logseq://guide` (the reading guide) and the `logseq://page/{name}` template (a page as Markdown text). Both are read-only (#46).
- **Claude Code plugin and marketplace manifests**, with the skills moved to a root `skills/` directory so a plugin can find them. Skills refer to tools by bare name so they work under any host prefix (#45).
- **`logseq_get_current_context`**: what the user has open in LogSeq right now (page, editing block, selected blocks). Read-only but not idempotent (#15).
- **`logseq_list_pages`**: list non-journal pages as `{ name, aliases? }`, optionally filtered by name or alias, to learn the graph's vocabulary.
- **Page name resolution** in every page-taking tool: exact name, alias, ISO date (`2025-01-01`) for a journal, and namespace leaf. An ambiguous name returns its candidates, a missing page returns guidance with the closest names, and `resolvedFrom` says when a name was resolved indirectly (#41).
- **`query_by_date_range` options**: `last_n`, named `preset` ranges (`last_week`, `this_month` and so on) and `include_content`. Results carry a `summary.topConcepts` roll-up of the most-linked pages in the range (#16, #17).
- **`resolve_refs`** on `get_page`, `get_block`, `build_context` and `query_by_date_range`: opt-in `resolvedContent` and `resolvedRefs` for `((uuid))` block refs and `{{embed}}`s, with depth and cycle handling (#18).
- **Truncation reporting.** Any capped result reports `hasMore`, `warnings` (naming the parameter to raise) and `totals`, so a cut is never silent (#40).
- **Guidance for the model.** Server `instructions` in the `initialize` response, "Can't find" lines in every tool description, skippable next-step tips in `meta.tips` (off with `"tips": false` or `LOGSEQ_MCP_TIPS=off`), and best-effort parameter aliases (#44).
- **Read-only tool annotations** on every tool, and tests that guard them.
- **Tool-list guardrails**: a size budget, a per-description length cap and a snapshot of `tools/list`, so growth in what each session pays for shows up in review (#39).
- **Concept network caps** `max_nodes` and `max_fanout`, and an `expand_journals` switch, exposed as tool parameters.
- **`logseq-skills`**: weekly and monthly summary workflows with a word-budget gate, concept linking with a link-safety gate, and research and task workflows.
- **Probe and measure scripts** (`scripts/probe-constraints.ts`, `scripts/measure-api-calls.ts`) for checking LogSeq's Datalog behavior and per-tool API call counts against a live graph.

### Changed (breaking)

- **`logseq_list_pages` nests aliases under their canonical page** (#171). `pages` was `string[]`; it is now `{ name, aliases? }[]`. Consumers that read `pages` as strings must read `.name` instead (`pages.map(p => p.name)`); `aliases` is the page's other names (original casing, sorted) and is absent when it has none. An alias is no longer a top-level entry, so `total` counts canonical pages only. `name_contains` also matches aliases, case-insensitively, and returns the canonical page with its full alias list, so searching an alias still finds its page. Paging is unchanged (filter, sort by canonical name, then `offset` and `limit`), and aliases take no `limit` slots. A page is canonical when it has a file, as in the page resolver: the stub pages LogSeq makes for `alias::` names nest under it, and a name that two pages with files both declare is listed under both. Still one API call. Each entry is about 9 characters longer than a bare name string (the `{"name":""}` wrapper), so a 1000-page listing grows by about 9k characters. The `logseq-skills` concept-linking steps read the new shape.
- **`logseq_get_backlinks` returns source pages most-linking first** (#178). The array used to list source pages in LogSeq's own order (unsorted) on a page without aliases, and by page name on a page with aliases. It now sorts them by the number of blocks that link the target, descending, with ties broken by lowercase page name (plain character order) and then page id, so the order is the same on every run and on both paths. This applies to every result, not only a cut one: a client that took the first entry, or the entry at a position, now gets the page that links most. Match pages by name or id instead of by position. The blocks inside each page keep their order. The cut at `max_pages` (default 20, max 100) takes the top of this ranking, and the `pages_truncated` warning says so and gives the block counts at the cut (`The last page kept has 2 linking blocks, the first dropped page has 1`). The result's shape, the parameters and the number of API calls are unchanged; the ranking uses counts already fetched. `build_context` and `get_context_for_query` are unchanged and keep their own order.

### Changed

- The `query_by_date_range` `blocks_truncated` warning now leads with paging (#187): `howToFetchAll` says to call again with `start_date` set to the day the entries end at (or the day after), the same `end_date` and the same `max_blocks`, instead of suggesting `max_blocks` 1000, which a host may save to a file instead of showing. Where paging can't move, the advice is to read one day alone at that day's block count (when one day fills the cap and fits the maximum), or to raise `max_blocks`: for a cap of 0, and for a last day over the maximum when the cap is below it. Those suggestions say a large result may not be shown. A cut at the maximum keeps `hasMore` true whenever a paged call can reach more. `hasMore` is false, with no `howToFetchAll`, only when the last day holds more than the maximum and the cap is already at it.
- **Cut-list warnings now lead with paging, and say when a raise may not be shown** (#196, after #187). The `logseq_list_pages` `pages_truncated` warning now leads `howToFetchAll` with the next `offset`, then offers raising `limit` as the alternative ("Set offset to 200 for the next page. Or set limit to 1000 (the maximum) to get 1000 of 1500 in one call.", plus the large-result note past 800 pages), and its message says the rest can be paged through with `offset`. `hasMore` is unchanged: it was already true in every cut, including at the maximum. The raise advice in `howToFetchAll` of `build_context` (`max_blocks`, `max_references`), `search_blocks`, `query_by_property`, `search_by_relationship`, `get_concept_evolution`, `get_backlinks` (`max_pages`, `max_blocks_per_page`) and `get_concept_network` (`max_nodes`) is unchanged, but adds "A result this large may be saved to a file by the host instead of shown; the server can't tell." when the suggested value is past an estimate of what comes back inline (200 slim blocks, fewer for `search_blocks` with `include_context` or `slim_results: false`, 150 references, 500 related pages, 200 network nodes, 800 listed pages, or the pages whose blocks add up to 200). Results below a cap, and warnings at or below those estimates, are unchanged.
- `search_by_relationship` with `connected-within` now counts `limit` in blocks of the two pages' trees, nested ones included, in document order (topic A's page first), instead of top-level blocks only (#183). A page whose blocks have many children used to return all of them past the cap; now the result holds at most `limit` blocks (default 50, at most 500) and cuts subtrees at the limit. A kept block that lost children carries `childrenTruncated: true` (additive: the field appears only on a cut), and `totals.blocks` and the `results_truncated` warning count in the same unit. A result at or below the cap is unchanged. The other relationship types still count one per matching block.
- Minimum Node is now 22.12 (`engines.node` is `>=22.12.0`). Node 18 and 20 are past end of life, and 22.12 is the floor of the dev toolchain (vite 7). CI tests on Node 22 and 24.
- `serverInfo.version` in `initialize` is now read from `package.json`. It was a hard-coded `1.0.0` (#46).
- Graph traversal, search and date-range tools run as batched Datalog queries instead of one API call per page. `get_concept_network` at depth 2 went from over a hundred calls to three, `search_blocks` to one, and `query_by_date_range` to two regardless of range length.
- **Slim output is the default** for `search_blocks`, `query_by_date_range` and `query_by_property` (and `get_current_context`). Pass `slim_results: false` to get full output. Slim blocks drop empty fields, and `pageName` is left off children and off blocks inside a date-range entry, which already carries it. The prompts and skills no longer pass `slim_results` (#42).
- `query_by_property` runs as one Datalog query instead of crawling every page.
- `get_page` looks up an exact name first and resolves only when that finds no real page.
- `get_concept_network` is a capped breadth-first search: journal pages are leaves unless `expand_journals` is set, and `truncated` is set whenever a cap bites.
- Strings reach LogSeq as EDN-encoded `:in` inputs rather than being embedded in query text.
- Tool descriptions were rewritten to fit a 400-character cap.
- The `logseq://page/{name}` resource now renders through the shared Markdown renderer and starts with the page's properties (#43).
- Tools are consolidated at 15 (an earlier redundant timeline tool and an incomplete related-pages tool were removed).

### Fixed

- Infrastructure errors (LogSeq down, a bad token, a timeout) are no longer reported as "page not found" or as empty results in `get_page`, `build_context` and `get_context_for_query`. Partial results are returned with `warnings`.
- Page lookups are case-insensitive, and pages with no blocks return an empty page rather than nothing.
- A journal page is no longer matched twice when a block LogSeq created on it carries `:block/journal-day` (the journal queries now require a page name). A scheduled or deadline date does not add it (#140).
- Property names from Datalog are camelCased the same way the Editor API returns them.
- `LOGSEQ_MCP_TIPS` rejects an unrecognised value at startup instead of leaving tips on.
- `build_context` reports a journal page as `temporalContext: { isJournal: true, date }`, with `date` a `YYYYMMDD` number. It read the Editor API's field names from a Datalog pull, so every journal page came back as `{ isJournal: false }` with no date (#152).
- Link-following tools no longer miss references written under another name of the same page. With `alias:: Jordan Rivera` on `Jordan`, asking for either name now covers both: `get_backlinks`, `build_context` (and so `get_context_for_query`), `get_concept_evolution`, `get_concept_network`, `search_by_relationship` and `query_by_date_range` with a `search_term` that names the page. The result says which names it covered in `resolvedAliases` (in `meta` for `get_backlinks`, keyed by topic for `search_by_relationship`), absent for a page with no aliases. In `query_by_date_range` the other names match as whole words or by reference, so a short alias doesn't match inside a word; the term itself still matches anywhere, as before. Costs at most one extra Datalog query, and none for a page without aliases (#69).
- `search_by_relationship` with `connected-within` no longer reports two names of the same page (the same name twice, or a page and its alias) as connected. It returns no results and a `same_topic` warning, without walking the graph (#69).
- An alias shared by three or more names no longer reports the page's other stubs as competing candidates, so asking for any of its names resolves to the page that declares them (#69).
- `get_concept_network` labels each node's `depth` with its true distance from the root over the returned edges. On a capped network a direct neighbour the fanout cap dropped at depth 1 could come back at depth 2 through another page, while its edge to the root was still returned (#155).

### Removed

- The unused `node-fetch` dependency. The client uses the global `fetch`.

[3.0.0]: https://github.com/eborden/logseq-mcp-server/compare/v2.7.0...v3.0.0
[2.7.0]: https://github.com/eborden/logseq-mcp-server/compare/v2.6.1...v2.7.0
[2.6.1]: https://github.com/eborden/logseq-mcp-server/compare/v2.6.0...v2.6.1
[2.6.0]: https://github.com/eborden/logseq-mcp-server/compare/v2.5.0...v2.6.0
[2.5.0]: https://github.com/eborden/logseq-mcp-server/compare/v2.4.0...v2.5.0
[2.4.0]: https://github.com/eborden/logseq-mcp-server/compare/v2.3.1...v2.4.0
[2.3.1]: https://github.com/eborden/logseq-mcp-server/compare/v2.3.0...v2.3.1
[2.3.0]: https://github.com/eborden/logseq-mcp-server/compare/v2.2.0...v2.3.0
[2.2.0]: https://github.com/eborden/logseq-mcp-server/compare/v2.1.0...v2.2.0
[2.1.0]: https://github.com/eborden/logseq-mcp-server/compare/v2.0.1...v2.1.0
[2.0.1]: https://github.com/eborden/logseq-mcp-server/compare/v2.0.0...v2.0.1
[2.0.0]: https://github.com/eborden/logseq-mcp-server/compare/v1.0.0...v2.0.0
[1.0.0]: https://github.com/eborden/logseq-mcp-server/releases/tag/v1.0.0
