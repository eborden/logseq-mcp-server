# logseq-mcp-server

An [MCP](https://modelcontextprotocol.io) server for [LogSeq](https://logseq.com) graphs. It gives an AI client 10 tools in four kinds: `get` (a page, a block, what is open now, the graph), `find` (blocks and pages by text, link, property or period), `explore` (a page's context, its link network and its timeline) and `check` (a gate on a `[[link]]` pass). It is read-only unless you turn on its memory tools with a `memory` section in the config file: without them it never writes to the graph. With them there are six more tools, which keep the model's own notes as LogSeq pages under one namespace (`agent/memories` by default), in a global folder and one per project; five of them write. Under Claude Code a project's folder is named after its path from your home directory, and that name reaches the model and your page names. See [the memory tools](https://github.com/eborden/logseq-mcp-server/blob/main/docs/configuration.md#memory-tools-opt-in) before you turn them on.

This package is the server itself: one native Rust binary, with no Python code and no runtime dependencies. It is the same binary, byte for byte, as the one on the project's [GitHub Releases](https://github.com/eborden/logseq-mcp-server/releases). The wheels are built and attested by the release workflow, attached to the release beside the binaries, and uploaded here from there once the release is public.

## Install

Wheels exist for macOS (Apple silicon) and Linux (x86_64, glibc and musl). There is no Windows wheel or Linux arm64 wheel yet, so installing on either fails with "no matching distribution". There is no wheel for Intel Macs after 2.5.0, so `uvx` and `pip` keep installing 2.5.0 there.

```bash
uvx logseq-mcp-server      # run it without installing
uv tool install logseq-mcp-server
pipx install logseq-mcp-server
```

## Set up LogSeq

1. In LogSeq, turn on the HTTP API server (Settings, then API) and generate an auth token.
2. Create `~/.logseq-mcp/config.json`:

   ```json
   {
     "apiUrl": "http://127.0.0.1:12315",
     "authToken": "your-token-here"
   }
   ```

The server reads its token from that file, so no credentials go in your client's config.

## Connect a client

Claude Desktop (`claude_desktop_config.json`), or any client that starts MCP servers over stdio:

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

Claude Code:

```bash
claude mcp add logseq -- uvx logseq-mcp-server
```

## More

The tools, the options (`timeoutMs`, `tips`, `memory`, `semantic`, `LOGSEQ_MCP_CONFIG`), the Claude Code plugin with skills, and the design notes are in the [project README](https://github.com/eborden/logseq-mcp-server#readme). Report problems on the [issue tracker](https://github.com/eborden/logseq-mcp-server/issues).

Licensed under MIT. The licences of the crates inside the binary are in `THIRD-PARTY-NOTICES.txt`, installed in the package's `.dist-info/licenses` directory.
