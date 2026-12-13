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

## Semantic search (opt-in, used by `find_blocks` `query`)

An optional `semantic` section names an embedding endpoint you run yourself (an Ollama-compatible `/api/embed`). With no section, semantic search is off and nothing about the server changes: no task, no file and no call. With one, the server builds and keeps an index of your graph in the background from every boot (#788, below), and `find_blocks` can rank by meaning with its `query` parameter (#789, below).

**To turn it on:** run an embedding endpoint on this machine (Ollama, for example: install it, `ollama pull <an embedding model>`, keep it running), add a `semantic` section naming its `endpoint` and the `model`, and restart the server. The first boot builds the index in the background, so a `query` made in the first minutes finds only the pages done so far and says so (an `index_partial` warning). Nothing else changes: the tool list is the same with and without the section.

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
| `semantic.endpoint` | none, required | The endpoint's base URL, checked as `apiUrl` is. The embedder then accepts only plain `http` to `localhost` or a loopback address: this build has no TLS and the endpoint receives your text, so any other endpoint is refused when the embedder starts. That check runs when the embedder is built, not when the config loads, so a non-loopback or `https` endpoint passes config validation. The server checks it at boot, before any request: it writes one line to stderr naming `semantic.endpoint` (never its value, which may carry a password), starts no indexing, and serves every tool as it does without the section |
| `semantic.model` | none, required | The embedding model's name, as the endpoint knows it. A non-empty string without control characters |
| `semantic.dimension` | learned from the first answer | The length of the model's vectors, a whole number from 1 to 65536, if you want it checked |
| `semantic.queryPrefix`, `semantic.documentPrefix` | none | Text put before a query or a document when it is embedded, for models that expect one. At most 256 characters each |
| `semantic.batchSize` | `32` | The most texts in one embedding request, from 1 to 256 |
| `semantic.requestTimeoutMs` | `60000` | How long one embedding request may take in all, as `timeoutMs` is checked |
| `semantic.connectTimeoutMs` | `2000` | How long opening the connection may take, as `timeoutMs` is checked |

### What the server does at boot (the background reconciler, #788)

With a `semantic` section the server, after the MCP handshake (so it never delays it), starts one background task. Nothing it does is written to stdout, and a failure of any step leaves every tool working as before.

- **Where the index is:** `semantic-index.sqlite` next to the config file (so `LOGSEQ_MCP_CONFIG` moves it too). It holds text from your graph, so it is created readable by you only, and never inside the graph directory or inside the repository the server was started from. If the config file is in either, the index is not made and one line on stderr says so. (If your home directory is itself a git repository and the server is started from it, the default config directory is inside that repository: start the server from another directory, or keep the config file elsewhere with `LOGSEQ_MCP_CONFIG`.)
- **Delete it any time.** It is a cache: the server is slower without it and still right, and the next boot builds it again. A writer that finds its file deleted stops, says so on stderr, and one more pass builds it again from the start. A changed model, model digest, dimension, prefix, graph or chunking rule rebuilds it too.
- **One writer.** If another server process is keeping the index (it holds a lease of 30 seconds, renewed while it works), this one only reads it.
- **What it asks of LogSeq.** One call lists every page with the last-modified time of its file; one lists the pages that have text; one more per 200 pages that have text and no file (today's journal is always one: LogSeq makes it with an empty block), which are read on every pass to tell whether their text changed. A page is read again only when that time changed (or, with no file, when its text did), in queries of 20 pages with a pause of 250 ms between them, and before anything of a batch is embedded or written the server asks LogSeq which graph is open, so a graph switched mid-run is not mixed into the index. A boot with nothing changed makes five calls (the boot's one, the two listings, and the journal's id and blocks) and sends nothing to the model. A page with a file and no blocks (LogSeq may know the file before it has parsed it) is looked at again on every pass until it has some. If LogSeq lists no pages while the index holds some (it answers `[]` while loading or re-indexing), the pass stops and leaves the index alone; delete the index file to empty it. A page that links to others is not alone when it changes: LogSeq gives the pages it references new ids, so those are read and written again too (no extra embedding). `:block/updated-at` is not used: it does not follow edits.
- **When LogSeq or the endpoint is not up yet** (they may start after the server), the server retries about five times over some thirty seconds. After that the index waits for the next boot.
- **A model that refuses a chunk** (one longer than its context: the server asks the endpoint to refuse and not to cut) costs that chunk, never its page or the run. The page is searched without it, and looked at again on the next boot.
- **Coverage.** The reconciler keeps a status (state, pages indexed over pages counted, chunks, pages failed, when the last pass finished), and `query` reports it in `meta.ranking.index` with the seconds since the last pass. It never claims the index is fresh: an edit is picked up on the next boot, and LogSeq itself takes seconds to notice a change in a file.

### What `find_blocks` `query` does with it (#789)

`query` is a topic or question in plain words, ranked by meaning. It is not allowed with `text`. The server embeds the query with the same endpoint and model (the `queryPrefix` applies), opens the index read-only, and lists the blocks whose text is nearest, at most 200 (the index's cap, reported as `meta.ranking.k`). Other filters (`page`, `links_to`, `property` with `value`, a period) are applied first, and the ranking is over the blocks they leave. A hit is the block that starts a chunk of the index (a chunk is a block with its children, or the run of short sibling blocks merged with it, or a journal day), so a block inside a larger chunk is not listed in its own right: with other filters, the matching blocks that have no chunk of their own are counted in a `blocks_not_ranked` warning, and `text` with the same filters lists every match.

When the ranking can't be made, `query` is searched as the exact phrase, as `text` is, and one `semantic_unavailable` warning says why and what to do. It never returns an empty result or an error for a search that can still run, with one exception that is said: filters that leave no block at all are an empty result, as for `text`. The causes and the fix for each:

| Cause | What to do |
|---|---|
| No `semantic` section | Add one (above) and restart |
| Index still starting | Try again in a moment |
| Endpoint not local | Point `semantic.endpoint` at `localhost` or a loopback address (the warning never repeats the value) |
| Embedder not reachable, refusing or slow (15 s) | Start it, pull the model, check the endpoint and model name |
| Index missing, for another graph, model or prefix, empty or unreadable | Wait for the first pass, or restart the server so it builds one. A file at the index path that is not this server's index is never deleted or emptied: move the config file, or the file, so the index gets its own path |
| Graph too large to index (`TooManyPages`) | `query` is not ranked at all on this graph; narrowing with `page`, `links_to` or a period helps the literal search that runs instead |
| Filters leave blocks and none has a chunk of its own | `text` with the same filters lists them. The warning also names the other cause: LogSeq may have another graph open than the index's |
| More than 20,000 blocks left by the filters | Narrow with `page`, `links_to` or a period |
| A pass stopped (too many pages, a failure) | The warning gives the reason; the pass is finished on the next start |

A LogSeq that is down is still an error, as for every tool. The embedder and the index are an optional cache, so their failure falls back and is said.

## Environment variables

- `LOGSEQ_MCP_CONFIG`: an absolute path to load the config from instead of `~/.logseq-mcp/config.json`. A relative path stops the server at startup with a configuration error. The integration tests use it to run against a per-worktree LogSeq instance (`tests/integration/setup.md`).
- `LOGSEQ_MCP_TIPS`: `on`, `true`, `1`, `yes` or `off`, `false`, `0`, `no` (case-insensitive). It wins over `tips` in the file, in both directions. Any other value stops the server at startup with a configuration error.

## Parameter aliases

Some tools also accept `name` or `page_name` in place of `page`, and `block_uuid` in place of `uuid`. This is best-effort only: the aliases are not in the input schemas, so a client that validates arguments against the schema rejects an alias-only call. Always use the canonical names.
