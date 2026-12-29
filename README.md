# LogSeq MCP Server

An [MCP](https://modelcontextprotocol.io) server that lets Claude (or any MCP client) search and read your [LogSeq](https://logseq.com) graph. It follows links, builds context for a topic and reads journals by date, using batched Datalog queries so a question costs a handful of LogSeq calls, not one per page.

It is read-only unless you turn on its [memory tools](docs/configuration.md#memory-tools-opt-in): without them it never writes to your graph.

Install: see [Install](#install) (Claude Code plugin, `uvx`, or a clone).

## Who it is for

You keep notes in LogSeq and want an AI assistant to use them: "what do I know about project atlas?", "what was I working on last week?", "how does this page connect to that one?". You run LogSeq desktop with its HTTP API on, reachable at `apiUrl` (default `127.0.0.1`).

## What you can ask

- "What do I know about project atlas?" (a page, its blocks, related pages and what links to it)
- "What was I working on last week?" (the journal days in a period)
- "Find every block that mentions the importer and links to Alice."
- "How does project atlas connect to Bob's team page?" (the shortest path of links)
- "How did my thinking on testing change this year?" (a page over time, by month)
- "What should I work on?" (open TODOs, stale ones, an order)
- "Summarize my week", "my month" or "my year" (with the [skills](#skills-and-prompts))
- "Remember that Alice wants short pull request descriptions." (with the [memory tools](docs/configuration.md#memory-tools-opt-in) on)

## The tools

10 tools in four kinds, named after what they do, plus six opt-in `memory` tools:

| Kind | Tools | Use for |
|---|---|---|
| `get` | `get_page`, `get_block`, `get_current`, `get_graph` | One thing you can name: a page, a block, what is open now, the graph |
| `find` | `find_blocks`, `find_pages` | Things that match a filter: text (or, with opt-in semantic search, a `query` in plain words), page, links, property, period |
| `explore` | `explore_context`, `explore_network`, `explore_timeline` | Walking outward from a page: context, links, time |
| `check` | `check_links` | A gate on a `[[link]]` pass before you save it |
| `memory` (off by default) | `memory_view`, `memory_create`, `memory_str_replace`, `memory_insert`, `memory_delete`, `memory_rename` | The model's own notes, kept as LogSeq pages under one namespace, in a global folder and one per project; all but `memory_view` write. Turn on with a [`memory` section](docs/configuration.md#memory-tools-opt-in) |

Long results are cut with a warning, never silently. Where a call can read on, the result has a `nextCursor` you pass back as `cursor`. Details, parameters, Markdown output, prompts and resources: [docs/tools.md](docs/tools.md).

## Install

You need LogSeq desktop with its HTTP API on, and one of the options below. The server is a native Rust binary; Node is only for developing it.

**1. Set up LogSeq.** Turn on the HTTP API server (Settings, then API) and generate an auth token. Then create `~/.logseq-mcp/config.json`:

```json
{
  "apiUrl": "http://127.0.0.1:12315",
  "authToken": "your-token-here"
}
```

The token lives only in that file, so no credentials go in your client's config. Other settings and environment variables: [docs/configuration.md](docs/configuration.md).

**2. Connect a client.** Pick one.

Claude Code plugin (also bundles the skills, and downloads the release binary for you):

```bash
claude plugin marketplace add eborden/logseq-mcp-server
claude plugin install logseq@logseq-mcp-server
```

Claude Code with `uvx` (needs [uv](https://docs.astral.sh/uv/); the package is [`logseq-mcp-server` on PyPI](https://pypi.org/project/logseq-mcp-server/)):

```bash
claude mcp add logseq -- uvx logseq-mcp-server
```

Claude Desktop, in `claude_desktop_config.json` (macOS: `~/Library/Application Support/Claude/claude_desktop_config.json`, Windows: `%APPDATA%\Claude\claude_desktop_config.json`), then restart it. On Windows `uvx` has nothing to install, so build from a clone (below) and use that binary as the `command`:

```json
{
  "mcpServers": {
    "logseq": {
      "command": "uvx",
      "args": ["logseq-mcp-server"]
    }
  }
}
```

From a clone (needed on Windows, Linux arm64 and Intel Macs, which have no prebuilt binary or wheel): build with `cargo build --release --locked` (needs [rustup](https://rustup.rs) and a C compiler; see [docs/development.md](docs/development.md)), then use the absolute path of `target/release/logseq-mcp-server` as the command, with no args. The Claude Code plugin has no command to set: set the `LOGSEQ_MCP_BINARY` environment variable to that path instead (the plugin still starts through `sh`; see [docs/plugin.md](docs/plugin.md)).

Prebuilt binaries and wheels cover macOS (Apple silicon) and Linux x86_64. Releases after 2.5.0 have nothing for Intel Macs, where `uvx` keeps installing 2.5.0. A desktop app may not find `uvx` on its PATH; if so, set `command` to the full path of `uvx`. There is no npm package: the name `logseq-mcp-server` on npm is not this project, so don't run `npx logseq-mcp-server`. Plugin details (cache, checksums, offline use): [docs/plugin.md](docs/plugin.md).

## Skills and prompts

The `logseq-skills` workflows ship with the Claude Code plugin and live in `skills/logseq-skills/`:

- **Questions:** recall a topic, refresh on a person, history of a decision, connect two projects, plan the week, stale work, who owns it.
- **Summaries:** weekly, monthly and yearly. Each level is built from the one below: a week from the journals, a month from its weekly pages, a year from its monthly pages. A missing or partial page below is written first, and you are asked before one that is out of date is updated or before more than six pages are written. Updating a page keeps the signals already on it word for word.
- **Fact checks:** every summary is checked against the level below it, and you can ask for a check of an older one. It changes a page only as you approve.
- **Linking:** add `[[links]]` to notes already written, after you confirm the changes.

The server does not write summaries or links. When you ask for them, your client writes the pages with its own file access.

The server also offers five prompts and two resources; see [docs/tools.md](docs/tools.md).

## Privacy and read-only

- By default the server only reads: no tool edits, creates or deletes anything in your graph. The exception is opt-in: with a `memory` section in the config, `logseq_memory_create` writes new memory pages under the memory namespace (`agent/memories` by default), `logseq_memory_str_replace` edits text in a memory, `logseq_memory_insert` adds blocks to one, `logseq_memory_delete` deletes one memory page and `logseq_memory_rename` renames one, rewriting the links to it on other memory pages; none changes the text of a page that is not a memory (BR-0002, [memory tools](docs/configuration.md#memory-tools-opt-in)). LogSeq also creates an empty page for each link, tag, property name, date and namespace parent a memory mentions. With the section the server's instructions ask the model to save memories without being asked; for Claude Code, see [the settings to go with it](docs/plugin.md#memory-tools-in-claude-code).
- With the memory tools on, Claude Code tells the server which directory the session was started in, and the server names that project's memory folder after its path from your home directory. The name is sent to the model and becomes part of page names in your graph ([memory scopes](docs/configuration.md#memory-scopes-and-the-sessions-project)).
- It talks to LogSeq at `apiUrl` (`http://127.0.0.1:12315` by default) and logs to stderr only, never graph content. It makes no other network calls unless you turn on [semantic search](docs/configuration.md#semantic-search-opt-in-used-by-find_blocks-query), which sends your text to an embedding endpoint on your own machine and keeps an index next to the config file.
- Your token stays in `~/.logseq-mcp/config.json`. Error messages never echo it.
- What a client does with the results (for example, sending them to a model) is up to that client.

## Learn more

- [Changelog](CHANGELOG.md), with the v1 to v2 migration note
- [Tools, prompts and resources](docs/tools.md)
- [Configuration](docs/configuration.md)
- [Claude Code plugin](docs/plugin.md)
- [Architecture](docs/architecture.md), then the [decisions](docs/adr/README.md) and [rules](docs/business-rules/README.md)
- [Development](docs/development.md) and [releasing](docs/releasing.md)

Licensed under MIT; see `LICENSE`.
