# Configuration

The server reads one config file, `~/.logseq-mcp/config.json`, once at startup. Set up LogSeq first: turn on the HTTP API server (Settings, then API) and generate an auth token. The token goes in this file, never in your MCP client's config.

```json
{
  "apiUrl": "http://127.0.0.1:12315",
  "authToken": "your-token-here"
}
```

| Setting | Default | What it does |
|---|---|---|
| `apiUrl` | `http://127.0.0.1:12315` | Where LogSeq's HTTP API listens. An absolute `http` or `https` URL with a host, or the server stops at startup with a configuration error. Whitespace, control characters, a query and a fragment are refused. Trailing slashes are dropped |
| `authToken` | none, required | The token you generated in LogSeq. It may not contain whitespace or control characters (a trailing newline from a copy is refused at startup) |
| `timeoutMs` | `30000` | How long each LogSeq API call may take before it fails with a timeout error. A whole number of milliseconds from 1 to 2147483647. The limit applies per call, not per tool run |
| `tips` | `true` | Whether four tools (`find_blocks`, `get_page`, `explore_timeline`, `find_pages`) add a trailing `meta.tips` block suggesting a next call. Set `false` to drop them |

## Semantic search (opt-in, not yet used by any tool)

An optional `semantic` section names an embedding endpoint you run yourself (an Ollama-compatible `/api/embed`). With no section, semantic search is off and nothing about the server changes. Today the server only checks the section at startup; the tools that use it come later (plan #781).

```json
{
  "authToken": "your-token-here",
  "semantic": { "endpoint": "http://127.0.0.1:11434", "model": "your-embedding-model" }
}
```

A section that is present must be valid, or the server stops at startup with a configuration error that names the field (`semantic.endpoint`), never its value. `endpoint` and `model` are required, and the server hard-codes no model. Unknown keys are ignored, as in the rest of the file, so a misspelled key inside the section (`batchsize` for `batchSize`, say) is silently ignored and the default is used: check the spelling against the table below.

A config file that already has a `semantic` key of any kind, `null`, `true` or a string included, now stops the server at startup with a validation error (`Configuration validation failed: semantic must be an object`, or a field error). The message does not say the key is new. Remove the key or make it a valid section.

Semantic settings are read from the config file only, not from environment variables.

| Setting | Default | What it does |
|---|---|---|
| `semantic.endpoint` | none, required | The endpoint's base URL, checked as `apiUrl` is. The embedder then accepts only plain `http` to `localhost` or a loopback address: this build has no TLS and the endpoint receives your text, so any other endpoint is refused when the embedder starts. That check runs when the embedder is built, not when the config loads, so a non-loopback or `https` endpoint passes config validation today. The background reconciler (#788) will report it at server startup, naming `semantic.endpoint` |
| `semantic.model` | none, required | The embedding model's name, as the endpoint knows it. A non-empty string without control characters |
| `semantic.dimension` | learned from the first answer | The length of the model's vectors, a whole number from 1 to 65536, if you want it checked |
| `semantic.queryPrefix`, `semantic.documentPrefix` | none | Text put before a query or a document when it is embedded, for models that expect one. At most 256 characters each |
| `semantic.batchSize` | `32` | The most texts in one embedding request, from 1 to 256 |
| `semantic.requestTimeoutMs` | `60000` | How long one embedding request may take in all, as `timeoutMs` is checked |
| `semantic.connectTimeoutMs` | `2000` | How long opening the connection may take, as `timeoutMs` is checked |

## Environment variables

- `LOGSEQ_MCP_CONFIG`: an absolute path to load the config from instead of `~/.logseq-mcp/config.json`. A relative path stops the server at startup with a configuration error. The integration tests use it to run against a per-worktree LogSeq instance (`tests/integration/setup.md`).
- `LOGSEQ_MCP_TIPS`: `on`, `true`, `1`, `yes` or `off`, `false`, `0`, `no` (case-insensitive). It wins over `tips` in the file, in both directions. Any other value stops the server at startup with a configuration error.

## Parameter aliases

Some tools also accept `name` or `page_name` in place of `page`, and `block_uuid` in place of `uuid`. This is best-effort only: the aliases are not in the input schemas, so a client that validates arguments against the schema rejects an alias-only call. Always use the canonical names.
