# Tools stay read-only

## Statement

Every tool is declared read-only (`readOnlyHint: true`) and never writes to the graph. Keep each tool's other hints accurate. Most are idempotent, but `logseq_get_current` reads the live editor state and is declared `idempotentHint: false`. Adding a tool that writes to the graph is a contract change that needs the maintainer's sign-off.

A derived cache is not a write to the graph. The server may keep one on local disk when it lives outside the graph and outside the repository, is opt-in by config (with no config the server writes nothing to disk), is written by the server's own process and never by a tool call, can be deleted at any time with the server left correct and only slower, and holds nothing the graph does not. [ADR-0040 (derived-semantic-index-outside-the-graph)](../adr/0040-derived-semantic-index-outside-the-graph.md) records the one such cache, the semantic search index. Any other cache needs its own ADR. A tool that reads the cache says in its result what the server can know about it: that it is absent, partial or built for another model or graph, and when it was last reconciled. It does not claim the cache is fresh ([BR-0003 (infrastructure-errors-propagate)](0003-infrastructure-errors-propagate.md), [BR-0006 (no-silent-truncation)](0006-no-silent-truncation.md)).

Every tool call can be repeated safely. The result depends only on LogSeq's state: the graph, or, for `logseq_get_current`, what is open in the editor, and, for `logseq_check_links` given a path, the text of the file it names as it is at the time, which the tool only opens for reading (ADR-0039). A repeat of such a call gives the same result only while the file is unchanged. The server keeps no hidden progress and no cursor state, and a tool call never writes anything. A call that reads the derived cache (a `query` on `logseq_find_blocks`, ADR-0040) also depends on how much of that cache exists, so a repeat can differ while it is being built or after it is deleted. The call itself still changes nothing. If a tool needs paging, it uses an opaque cursor token that carries everything the next page needs ([ADR-0038 (one-forward-only-cursor-for-paging)](../adr/0038-one-forward-only-cursor-for-paging.md)), rather than a server-side cursor.

## Rationale

MCP clients retry, and LLMs call the same tool twice. A read-only tool makes that harmless. A write tool would need idempotent design, explicit confirmation semantics and its own review. Introduced with the read-only annotations (#9) and restated as a hard rule in the foundations doc (#38).

## Mechanical enforcement

test: `tests/guards/tool-list.test.ts`
test: `src/server.rs`
test: `tests/semantic_store.rs` (the derived cache's path is never under the repository or the graph directory: `IndexPath` refuses such a path, and the index path of the actual config is checked against the repository)

The recorded `tools/list` test fails unless every tool sets `readOnlyHint: true` and a title, and pins the `destructiveHint`, `idempotentHint` and `openWorldHint` values of each tool. `tools_list_returns_every_tool_read_only` checks the same five things (`readOnlyHint`, `destructiveHint`, `openWorldHint`, `idempotentHint` with its one exception, and the title) on the Rust server's own list, so the live list doesn't depend on the recorded file.

## Changelog

| Date | Change | Issue/PR |
|---|---|---|
| 2026-10-05 | Introduced as read-only annotations on every tool. | #28 |
| 2026-10-05 | Restated as a hard rule and a re-runnable-calls principle in the foundations doc. | #38 |
| 2026-10-08 | Mechanical enforcement: the annotation tests of the TypeScript server are replaced by the guard over the recorded tool list and the Rust server's own test. Statement unchanged. The Rust test of the live list now checks every annotation, not only `readOnlyHint`. | #370 |
| 2026-10-12 | The tool name in the Statement follows the rename of `logseq_get_current_context` to `logseq_get_current` (ADR-0037). Nothing else changed. | #517 |
| 2026-10-14 | Statement: "no cursor" reads "no cursor state", and paging may use a stateless cursor token (ADR-0038) as well as explicit parameters. A token that carries its own arguments is not a server-side cursor; the rule's promises (read-only, no hidden progress, safe to repeat) are unchanged. The token lands with the cursor core task (#528); until then the tools page with `limit` and `offset`. | #546 |
| 2026-10-14 | Statement: paging names only the cursor token (ADR-0038); `offset` is gone from every tool, so the cursor is now the only paging mechanism (explicit paging parameters are no longer used). Wording only, the promises are unchanged. | #572 |
| 2026-10-14 | Paths in citations updated for the crate moving to the repo root (path text only, no change to the rule). | #576 |
| 2026-12-11 | Statement: the sentence "The result depends only on LogSeq's state" names the one other input, the text of a file `logseq_check_links` reads when given `before_path` or `after_path` (ADR-0039 point 18). The tool opens it read-only and never creates, truncates or deletes a file, so the promises (read-only, no hidden progress, safe to repeat) and the hints (`readOnlyHint`, `idempotentHint`, `openWorldHint`) are unchanged. What the sentence no longer says is that LogSeq's state is the only input: a repeat gives the same result while the file is unchanged. | #774 |
| 2026-12-13 | Statement: a derived cache outside the graph and the repository, opt-in by config, written by the server's own process and rebuildable, is not a write to the graph, and the one such cache is recorded in ADR-0040. "It never writes" now reads "a tool call never writes anything", and the repeat promise names the one result that also depends on how much of the cache exists. No tool gains a write and every hint is unchanged: the promises that stay are that no tool writes to the graph and that no call changes anything. The cache paragraph promises a report of absent, partial or another-model-or-graph and the last-reconciled time, not of stale. Mechanical enforcement: one `none-yet` line for the path guard. | #782, #792 |
| 2026-12-13 | Mechanical enforcement: the `none-yet` line for the path guard becomes `test: tests/semantic_store.rs`, which refuses a cache path inside the repository or the graph directory and checks the index path of the actual config. Statement unchanged. | #786, #799 |
