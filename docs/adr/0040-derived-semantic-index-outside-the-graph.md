# Keep an opt-in, rebuildable semantic index on local disk, outside the graph and the repo

## Context

Plan #781 adds optional, meaning-based search: `logseq_find_blocks` takes an optional `query` and ranks blocks by relevance, using an embedding model the user runs themselves. That needs a **derived index** (one vector per chunk of block text) kept on local disk and built ahead of any search, from the first server boot after the user opts in. A search call can't build it: the first search would wait for the whole graph to be embedded.

Three things have no recorded answer, and every reviewer of the plan's sub-issues would otherwise ask them again (issue #782):

1. **Is writing a cache a "write"?** [BR-0002 (tools-read-only)](../business-rules/0002-tools-read-only.md) says every tool is read-only and "never writes to the graph", then says the server "keeps no hidden progress" and "never writes". Read alone, the last clause forbids an index file. The rule's reason (MCP clients retry and models repeat calls, so a call has to be harmless; [ADR-0001 (read-only-server)](0001-read-only-server.md) adds that the graph is one person's data) is about the graph and about a call's side effects. A rebuildable file outside the graph threatens neither. The rule's words don't say so.
2. **A process now writes to disk without a tool call.** Until now the server wrote nothing, anywhere. A background writer brings a single-writer problem (two servers on one index, because two clients are open), a boot-time load on LogSeq, and a place on disk that holds a copy of the user's text.
3. **The design has no record of why it looks as it does**: which embedder, which store, how it stays in step with the graph, and what happens when any part fails.

Options for the BR-0002 question (issue #782):

- **A. Leave the rule as it is.** Every PR re-argues it, and the index becomes an unwritten exception.
- **B. Clarify BR-0002** so that the rule is about the graph: a derived, rebuildable cache outside the graph, opt-in by config, is not a graph write. One edit and one Changelog row, and the line stays sharp: the graph is never written.
- **C. A new business rule for derived data.** A second rule for one case. The detail (the embedder, the store, the failure behaviour) is a decision with costs, and belongs in an ADR.

Options for the embedder (plan #781, decided with the maintainer on 2026-12-12):

- **An Ollama-compatible HTTP endpoint** (`/api/embed`), through `reqwest`, which is already a dependency (plain HTTP to localhost, built without TLS).
- **In-process** (`candle`, `ort`): the model weights have to download, CPU indexing is slower, every session pays a model load and its memory, and the release matrix of [ADR-0035 (native-binary-release-on-github-releases)](0035-native-binary-release-on-github-releases.md) grows. A single binary with no setup doesn't outweigh that.

Options for the store: a single file under `rusqlite`; a flat file of vectors the server loads at start and rewrites; an embedded vector database. The second has no atomic per-page update and rewrites everything on a change. The third is a large dependency for a graph of a few thousand pages, where a brute-force scan is fast enough. No measurement yet asks for more (#790).

## Decision

We keep one derived index, and we clarify BR-0002 as option B. The rest of this ADR is the design the plan's sub-issues implement.

1. **A derived, rebuildable cache.** Deleting the index (or the whole directory it lives in) leaves a correct system that is slower: `query` falls back to literal search and says so, and the reconciler builds the index again. The graph is the only source of truth, and the index holds nothing the graph does not. One owner invalidates it: the reconciler. No tool, and no other module, decides that an entry is stale.
2. **Opt-in by config.** With no semantic search configured, boot starts no reconciler, opens no file and makes no call to an embedder, so it adds no work and no disk write. The configuration itself is the sub-issue for the config and the `Embedder` trait (#784).
3. **Embeddings come from an Ollama-compatible HTTP endpoint, behind an `Embedder` trait.** The trait has a deterministic fake for tests and an HTTP implementation, and an in-process embedder could implement it later. **The model is bring-your-own.** The server hard-codes none. The manifest of the index pins the model name, the digest the endpoint reports and the vector dimension, and a change to any of them rebuilds the index, because vectors from two models can't be compared.
4. **Store: `rusqlite` with the `bundled` feature, one file outside the repository.** Each page is replaced in one transaction, so a sync is idempotent and a crash leaves a page either old or new. Vectors are BLOBs and ranking is a brute-force cosine scan until a measurement asks for more (no vector extension until #790 shows a need). FTS5 comes with the bundled build and is available for hybrid ranking. **There is a single writer**: a lease on the index (one process holds it) so a second server on the same index reads and does not write.
5. **Retrieval only.** Only an embedding model runs locally. Claude is the generator, and the server does no summarising, no answer synthesis and no reranking.
6. **`query` on `logseq_find_blocks`, and failure is never an empty result.** One optional parameter, no new tool, no mode enum, and `text` stays literal ([ADR-0020 (additive-tool-contracts)](0020-additive-tool-contracts.md), [BR-0004 (additive-tool-contracts)](../business-rules/0004-additive-tool-contracts.md); the tool-taxonomy row of [ADR-0037 (tool-taxonomy-get-find-explore-check)](0037-tool-taxonomy-get-find-explore-check.md) gains `query` in the sub-issue that adds it). The input schema is identical whether or not semantic search is configured, so the tool list does not depend on the user's setup. When the embedder is down, the index is absent, still building or built for another model, `query` runs as a literal search and a warning says what happened and what to try. It never returns an empty result for a search that can still run, and never an error for one ([BR-0003 (infrastructure-errors-propagate)](../business-rules/0003-infrastructure-errors-propagate.md), [BR-0006 (no-silent-truncation)](../business-rules/0006-no-silent-truncation.md)). A partial index ranks what it has and reports its coverage.
7. **Indexing is lazy and never blocks the handshake.** It runs in the background from any server boot, and a search works over a partial index. How it reads the graph (how often, how many calls per pass, which signal says a page changed) is bounded by [ADR-0011 (bounded-calls-and-results)](0011-bounded-calls-and-results.md) and decided in the reconciler sub-issue (#788), after the probe of how LogSeq exposes a page's changes (#783).
8. **The index and its contents are local only, and never in the repo.** The file holds text from the graph, so it follows [BR-0001 (no-graph-data-in-repo)](../business-rules/0001-no-graph-data-in-repo.md): it lives outside the repository and outside the graph directory, the server never logs its contents ([ADR-0004 (stderr-only-logging)](0004-stderr-only-logging.md)), and nothing in it leaves the machine through the server. The embedder endpoint receives the text of blocks to embed, so the documentation tells the user to point it at a local or trusted endpoint; the server does not enforce that.

**The BR-0002 clarification.** The rule's Statement gains one paragraph: a derived cache is not a write to the graph if it lives outside the graph and the repository, is opt-in by config, is written by the server's own process and never by a tool call, and can be deleted at any time with the server left correct. The paragraph names this ADR as the one such cache, so the exception is not general: any other cache needs its own ADR. The Statement also says what the cache costs the promise "safe to repeat": a `query` call changes nothing, but its result depends on how much of the index exists, so a repeat can differ while the index is being built. The promises that stay are the ones that matter: no tool writes to the graph, and no call changes anything.

## Consequences

- Easier: the BR-0002 question is answered once, with its limits written down. A later change of embedder or store is contained behind the trait and the manifest. The user can delete the index to fix any doubt about it.
- Harder: the server is no longer a process that writes nothing. A background writer, a lease between servers, a load on LogSeq at boot (bounded by #788) and a file that holds copies of the user's text are obligations, each with its own sub-issue and test.
- A user who opts in sets up an embedder (Ollama or a compatible server) and pulls a model. Without it, nothing changes except that `query` says why it fell back.
- `rusqlite` with `bundled` compiles SQLite's C source. [ADR-0035](0035-native-binary-release-on-github-releases.md) reasons that every dependency is pure Rust, so the musl target needs no C library, and the release builds on a C compiler it did not need. The store sub-issue (#786) must prove all three release targets (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`) build and pass the gate, and add SQLite and the crate to `THIRD-PARTY-NOTICES.txt`. It also vets the crate for foundations 4.10 (crates.io, checked 2026-12-13: `rusqlite` is MIT, released in the last week, over 180 million downloads; versions from 0.41 declare Rust 1.89, and the repository pins 1.88, so the sub-issue picks a version that builds on the pin or raises the pin on purpose). The binary grows by the size of SQLite, a megabyte or so (to be measured in #786).
- The cost on every session is the `query` parameter's text in `tools/list`, against the [ADR-0016 (tool-list-size-guardrails)](0016-tool-list-size-guardrails.md) budget, which has little headroom. The `find_blocks` sub-issue (#789) fits it or justifies a raise, and the change to `tools/list` needs the maintainer's OK and the `golden-change` label.
- A relevance-ranked list has no stable order for the cursor of [ADR-0038 (one-forward-only-cursor-for-paging)](0038-one-forward-only-cursor-for-paging.md), which assumes one. #789 decides how a ranked result is paged (a snapshot in the token, or a bounded top K).
- Accepted: an index that is stale for a moment after a page changes, and ranking over a partial index while the first build runs. Both are reported, not hidden.
- This ADR does not revisit [ADR-0001](0001-read-only-server.md), which keeps the server read-only toward the graph, and BR-0002 keeps saying so.

## Status

accepted

Date: 2026-12-13

## Mechanical enforcement

- none-yet: #786 (a guard that the index path is never under the repository or the graph directory, added by the store sub-issue; the same issue holds the single-writer lease test and the manifest rebuild test)
- none-yet: #789 (a test that the tool list is identical with and without semantic configuration, and that `query` falls back with a warning and never returns an empty result or an error for a search that can still run, added by the `find_blocks` sub-issue)
- none-yet: #788 (the reconciler's bounded reads of the graph and its handling of a dead embedder; the stdout guard `tests/no_stdout.rs` already covers "boot never writes to stdout", and #788 extends what it covers to the boot path)
- reviewer: BR-0002's cache paragraph names this ADR as the only derived cache. A PR that adds another file the server writes to, outside the graph, needs its own ADR, and the reviewer checks that no tool call writes the index.
