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

### Which model, and whether to set prefixes (#790)

The server hard-codes no model. These three were measured, on a made-up graph of 2,000 pages and on the committed fixture graph, with Ollama on an Apple M5 Pro (the numbers, their limits and how to repeat them are in [performance.md](performance.md#semantic-search-the-evaluation-790)). All three were run at the defaults of the server, and `ollama pull <name>` fetches each:

| Model | Size (disk) | Vectors | Recall@5 on the made-up graph, by meaning alone | Notes |
|---|---|---|---|---|
| `embeddinggemma-2:270m` | 378 MB | 768 | 0.69 with no prefixes, 0.57 with the documented ones | Ahead of the other two on both graphs by meaning alone at its best setting on this evaluation (no prefixes); level with them once the words are fused in (below). The prefix form used was not verified against the model |
| `qwen3-embedding:0.6b` | 639 MB | 1024 | 0.63 with its query instruction, 0.44 without | Needs `queryPrefix`: without it the result fell by about a third. Slowest to index (109 s against 62 s for nomic on the 2,000-page graph) and the largest index file (+13%) |
| `nomic-embed-text` | 274 MB | 768 | 0.58 with no prefixes, 0.48 with `search_query: ` and `search_document: ` | The fastest to index and to answer a query; the weakest result of the three |

**No model is recommended as the default.** By meaning alone `embeddinggemma-2:270m` came out ahead on this evaluation and `nomic-embed-text` was the fastest, and once the words (below) are fused in the three were level within the evaluation's resolution. Recall is the share of 132 questions, exact codes and near-miss pairs whose answer was among the top 5 chunks (the 44 paraphrases, which share no word with the answer, are where the models differ most). The differences between models of 0.05 to 0.1 are from 44 cases of a kind and are small next to the spread you will see between graphs: treat the order as a lean, and measure on your own notes if it matters. The same runs on the 26 cases of the fixture graph put the three within 0.08 of each other with the documented prefixes (recall@5 0.81 to 0.89).

**Prefixes: measured both ways, and the two disagree. Try both on your own notes before settling.** Each model documents a form for queries and for documents, and changing a prefix rebuilds the index (it is part of the index's identity). On this evaluation, on templated made-up text, the documented prefixes of `nomic-embed-text` and `embeddinggemma-2:270m` made recall worse (by 0.10 and 0.12 at recall@5 on the made-up graph, and within noise on the fixture graph). The maintainer's earlier informal check on #790 (40 cases on another corpus) found the opposite: the documented prefixes helped `nomic-embed-text` and `embeddinggemma-2` by up to about 9 points of recall@1. The `embeddinggemma-2` form used here was also not verified against the model's own configuration, so its result may only say that this form did not help. `qwen3-embedding:0.6b` is the one with a large effect in one direction: it lost 0.19 without its query instruction, so use the instruction below with it. To use one, put them in the `semantic` section:

```json
{ "semantic": { "endpoint": "http://127.0.0.1:11434", "model": "qwen3-embedding:0.6b",
    "queryPrefix": "Instruct: Given a web search query, retrieve relevant passages that answer the query\nQuery: " } }
```

The forms the evaluation used: `nomic-embed-text` `search_query: ` and `search_document: `; `embeddinggemma-2:270m` `task: search result | query: ` and `title: none | text: `; `qwen3-embedding:0.6b` the instruction above for queries and nothing for documents. They are from the models' documentation as the evaluation's author read it, and were not checked against the models' own tokenizer configuration.

### What the server does at boot (the background reconciler, #788)

With a `semantic` section the server, after the MCP handshake (so it never delays it), starts one background task. Nothing it does is written to stdout, and a failure of any step leaves every tool working as before.

- **Where the index is:** `semantic-index.sqlite` next to the config file (so `LOGSEQ_MCP_CONFIG` moves it too). It holds text and page names from your graph, so it is created readable by you only, and never inside the graph directory or inside the repository the server was started from. If the config file is in either, the index is not made and one line on stderr says so. (If your home directory is itself a git repository and the server is started from it, the default config directory is inside that repository: start the server from another directory, or keep the config file elsewhere with `LOGSEQ_MCP_CONFIG`.)
- **Delete it any time.** It is a cache: the server is slower without it and still right, and the next boot builds it again. A writer that finds its file deleted stops, says so on stderr, and one more pass builds it again from the start. A changed model, model digest, dimension, prefix, graph or chunking rule rebuilds it too.
- **One writer, and a takeover if it stops.** If another server process is keeping the index (it holds a lease of 30 seconds, renewed while it works), this one reads it, and `query` reports its state as `kept by another server`. It tries for the lease again every 15 seconds (one question to LogSeq about which graph is open, and one local transaction on the index file; between tries it asks nothing of LogSeq or the model), for as long as the process runs. When the other process has finished, closed cleanly, or died and 30 seconds have passed without a renewal, this one takes the lease and runs a pass: the pages the other wrote are found unchanged, and it carries on from there. A lease that is being renewed is never taken. If you switch graphs while it waits, the lease is taken for the graph that is open then. A server that was killed (`kill`, a crash) leaves its lease until the 30 seconds run out. A try that cannot go ahead (LogSeq is down or answers `null` while a graph is switched, or the index file stays locked past its 5 second wait) is skipped, not fatal: the server keeps reading the index, stays `kept by another server`, and asks again 15 seconds later, as long as the process runs.
- **What it asks of LogSeq.** One call lists every page with the last-modified time of its file; one lists the pages that have text; one more per 200 pages that have text and no file (today's journal is always one: LogSeq makes it with an empty block), which are read on every pass to tell whether their text changed. A page is read again only when that time changed (or, with no file, when its text did), in queries of 20 pages with a pause of 250 ms between them, and before anything of a batch is embedded or written the server asks LogSeq which graph is open, so a graph switched mid-run is not mixed into the index. A boot with nothing changed makes seven calls (the boot's one, the two listings, the journal's id and blocks, and the sweep's two, below) and sends nothing to the model. A page with a file and no blocks (LogSeq may know the file before it has parsed it) is looked at again on every pass until it has some. If LogSeq lists no pages while the index holds some (it answers `[]` while loading or re-indexing), the pass stops and leaves the index alone; delete the index file to empty it. A page that links to others is not alone when it changes: LogSeq gives the pages it references new uuids. The index keeps each page's lowercase name beside its uuid, so a page that comes back under a new uuid with the same name and the file time it was indexed under is moved to the new uuid with nothing read, embedded or rewritten (one more `getCurrentGraph` check before the move, because it is a write); only the page that changed is read and written. A name that two pages of the index or of the listing share is not used to tell a page, and neither is moved. An index built before the page name was kept (layout 1) is emptied and built again, as with any other layout change; the name is in the index file only and never in a log, an error, the status or a tool result. `:block/updated-at` is not used: it does not follow edits.
- **A slow sweep for what the file's time does not show (#802).** A page's file time is the signal that it changed, and an edit that does not move it (a page whose blocks changed in LogSeq's database while its file did not) would be missed until the file changes. So each boot also reads 20 of the pages that have a file and an unchanged time, the ones checked longest ago, in one query, and compares the hash of their blocks with the one the index recorded. A page that matches is only marked as checked and nothing is embedded; a page that differs is rewritten like a changed one. It adds one `blocks` query and one graph check to a boot, and covers a graph of N such pages in about N/20 boots, so a drift is found within that many boots, not at once. The counts of pages read, of pages that differed and of pages not read (a page LogSeq did not answer for in time, or gave no blocks for a page indexed with some, which is kept as it is and never rewritten with no chunks) are in the pass's log line and the status. The share is the crate's setting and not a config key.
- **When LogSeq or the endpoint is not up yet** (they may start after the server), the server retries about five times over some thirty seconds. After that the index waits for the next boot. (A server that has already found the lease held by another one is past this: it keeps asking, as the bullet on one writer says.)
- **A model that refuses a chunk** (one longer than its context: the server asks the endpoint to refuse and not to cut) costs that chunk, never its page or the run. The page is searched without it, and looked at again on the next boot.
- **Coverage.** The reconciler keeps a status (state, pages indexed over pages counted, chunks, pages failed, the sweep's pages read, differed and not read, when the last pass finished). `query` reports `state`, `pagesIndexed`, `pagesCounted`, `chunks` and the seconds since the last pass (`ageSeconds`) in `meta.ranking.index`; the counts of pages failed and of the sweep are in the boot's one line on stderr and the in-process status, not in the result. A pass that the sweep stops (LogSeq or the embedder failing in it) is recorded as stopped though the pass's own work finished, so `query` says the index is partial until a pass runs clean. A `query` over an index that no pass has finished (a server that only reads it, because another process holds the lease and has not yet finished its first pass, has no count of its own) says `index_partial` with the total of pages unknown, and leaves `pagesCounted` out; an index with a finished pass is not called partial on this ground. It never claims the index is fresh: an edit is picked up on the next boot, and LogSeq itself takes seconds to notice a change in a file.

### What `find_blocks` `query` does with it (#789)

`query` is a topic or question in plain words, ranked by meaning. It is not allowed with `text`. The server embeds the query with the same endpoint and model (the `queryPrefix` applies), opens the index read-only, and lists the blocks whose text is nearest, at most 200 (the index's cap, reported as `meta.ranking.k`). Other filters (`page`, `links_to`, `property` with `value`, a period) are applied first, and the ranking is over the blocks they leave. A hit is the block that starts a chunk of the index (a chunk is a block with its children, or the run of short sibling blocks merged with it, or a journal day), so a block inside a larger chunk is not listed in its own right: with other filters, the matching blocks that have no chunk of their own are counted in a `blocks_not_ranked` warning, and `text` with the same filters lists every match.

**Exact tokens and short names (#790).** A model's vectors have no sense of a code or a name: on the evaluation the right chunk was among the 5 nearest for between 0 and 34% of the queries that were only a code like `KX-4417`. So the chunks that hold **every** word of the query (a keyword search over the same chunks, SQLite FTS5) are fused with the nearest by reciprocal rank fusion, and a chunk the words find rises to the top. A question in plain words usually has no chunk with all its words (a short one can), and is then ranked by meaning alone, as it was. The words are searched in each chunk's whole text, which starts with the page title and its ancestors, so a short query made of the words of a page's title matches every chunk of that page. A query of more than 32 words, or with a word over 64 characters, has no such chunks, and `meta.ranking.keywordWordsIgnored` says how many words were left out. With other filters only the chunks of the blocks they leave count. The search for the words keeps its best 200 matches: `meta.ranking.keywordsCapped` is `true` when it stopped there (a very common word, so some chunks that hold it were not looked at). When some chunks held every word, `meta.ranking.keywordChunks` says how many (chunks, not blocks). This adds no call to LogSeq and no parameter, and the tool list is unchanged. Fusing the nearest chunks with every chunk that holds *some* word of the query was measured too and lost recall on questions, so it was not shipped.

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
