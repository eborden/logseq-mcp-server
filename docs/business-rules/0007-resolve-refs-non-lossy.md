# `resolve_refs` is opt-in and non-lossy

## Statement

`resolve_refs` is opt-in and non-lossy. `content` never changes. A block holding a `((uuid))` ref or `{{embed}}` gains `resolvedContent` and `resolvedRefs: [{ uuid?, embed?, content, page, status }]` (`status` is one of `ok`, `missing`, `depth_limit`, `cycle`, `unavailable` for a lookup LogSeq answered with `null` as BR-0011 describes, and, with the memory tools on, `memory` for a target on a memory page the call does not name, whose text and page name are left out ([ADR-0048 (memory-pages-only-by-name)](../adr/0048-memory-pages-only-by-name.md)); unresolved refs stay as written). The result gains `hasMore` and `warnings` (embed caps, depth limit, unavailable refs). Slim blocks carry the same fields.

With `resolve_refs` off, calls and output are unchanged. Sibling blocks that share a target both get it resolved.

## Rationale

A reader that gets rewritten `content` can't tell what the author wrote, and a second resolver would drift from the first. Opt-in keeps the default call count and output size unchanged. Introduced in #18.

## Mechanical enforcement

One resolver serves every tool: `resolve_block_refs` in `src/resolve_refs/mod.rs`, with one Datalog query per nesting level and `seen` tracked per path, so siblings that share a target both resolve. A new tool that returns blocks should call the resolver rather than add its own.

test: `tests/resolve_refs_calls.rs`
test: `tests/memory_resolve_calls.rs`
test: `tests/get_page_block_calls.rs`
test: `tests/integration/resolve-refs.test.ts`
test: `tests/integration/fixture-only/resolve-refs-missing.test.ts`
reviewer: A new tool that returns blocks should call `resolve_block_refs` rather than resolve refs itself.

## Changelog

| Date | Change | Issue/PR |
|---|---|---|
| 2026-10-05 | Introduced. | #54 |
| 2026-10-05 | Added a `test:` enforcement line for the fixture-only suite that checks a ref or embed of a missing block comes back `missing`. | #145 |
| 2026-10-07 | Added the `unavailable` status, for a ref whose lookup LogSeq answered with `null` (until now `depth_limit`, #265), "unavailable refs" to the Statement's list of warnings, and a `test:` line for the suite that pins it. | #286 |
| 2026-10-08 | Mechanical enforcement: the resolver and its tests are the Rust crate's, and the integration suite's, with the TypeScript server's removal. Statement unchanged. | #370 |
| 2026-10-14 | Paths in citations updated for the crate moving to the repo root (path text only, no change to the rule). | #576 |
| 2026-12-26 | Added the `memory` status, which appears only with the memory tools on: a ref or embed into a memory page the call does not name is left as written (ADR-0048). Added a `test:` line for `memory_resolve_calls.rs`. | #934 |
