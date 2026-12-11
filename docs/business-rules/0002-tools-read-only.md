# Tools stay read-only

## Statement

Every tool is declared read-only (`readOnlyHint: true`) and never writes to the graph. Keep each tool's other hints accurate. Most are idempotent, but `logseq_get_current` reads the live editor state and is declared `idempotentHint: false`. Adding a tool that writes to the graph is a contract change that needs the maintainer's sign-off.

Every tool call can be repeated safely. The result depends only on LogSeq's state: the graph, or, for `logseq_get_current`, what is open in the editor, and, for `logseq_check_links` given a path, the text of the file it names as it is at the time, which the tool only opens for reading (ADR-0039). A repeat of such a call gives the same result only while the file is unchanged. The server keeps no hidden progress and no cursor state, and it never writes. If a tool needs paging, it uses an opaque cursor token that carries everything the next page needs ([ADR-0038 (one-forward-only-cursor-for-paging)](../adr/0038-one-forward-only-cursor-for-paging.md)), rather than a server-side cursor.

## Rationale

MCP clients retry, and LLMs call the same tool twice. A read-only tool makes that harmless. A write tool would need idempotent design, explicit confirmation semantics and its own review. Introduced with the read-only annotations (#9) and restated as a hard rule in the foundations doc (#38).

## Mechanical enforcement

test: `tests/guards/tool-list.test.ts`
test: `src/server.rs`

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
