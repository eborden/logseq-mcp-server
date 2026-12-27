# Don't guess a memory page from a name or a ref

## Context

[ADR-0047 (memory-tool-kind)](0047-memory-tool-kind.md) point 8 leaves memory pages out of the `find` and `explore` tools and the semantic index, so the model does not take its own notes for the user's. Four other paths could still put a memory in front of it (#930, found in the reviews of #916 and #917):

| Path | What showed |
|---|---|
| The closest names of a missed page name, in every page-taking tool | Memory page names and their aliases |
| `logseq_check_links` | A memory page behind an alias, as the page of a link or a candidate to link |
| A short page name that matched by namespace leaf | The memory page's contents |
| `resolve_refs` on a `((uuid))` or embed in the user's own block | The memory block's text |

Point 8 allowed the third one and said so. The options were to leave all four, to hide names only, or to hide names and stop guessing at memory pages. Hiding names only still answers a short name with a memory's contents.

## Decision

This amends point 8 of ADR-0047. Two of its sentences no longer hold: "the `get` tools work as before", and "A short page name can still resolve to a memory page by its namespace leaf, and `resolvedFrom` then says so". The rest of the point stands, and ADR-0047 is accepted and is not edited here. What follows applies only with a `memory` section in the config. A memory page is what it is there: a page under the namespace that is marked.

**1. A memory page is not guessed.** The call names it by its full page name or, for a parameter that takes a page, by an alias it declares. Apart from the three routes below, no short name, suggestion, `[[term]]` or ref leads to a memory page the call does not name. These three reach one and stay as they were:

- **A shared alias group.** A memory page in another page's alias group (both declare one alias, say) is read with that page. The `explore` tools and `find_blocks` `page` given the other page read the whole group, so the memory's blocks are read as that page's: an `explore` tool can name the memory page in `resolvedAliases`, and with `resolve_refs` follows refs into it. This is how #917 reads a named page. ADR-0047 point 4 has the memory tools refuse `alias`, so it takes a memory page edited by hand.
- **A uuid.** `logseq_get_block` reads any block, a memory's included.
- **The screen.** `logseq_get_current` shows what is open, a memory page included.

**2. Short names.** The shared page resolver never resolves a namespace leaf to a memory page, nor to a file-less alias that only memory pages declare. A leaf that a memory page and another page share resolves to the other page. This holds for every page-taking tool and the page resource.

**3. Suggestions.** The closest names of a miss hold no memory page and no name only memory pages go by. A name that another page declares too stays.

**4. `logseq_check_links`.** A `[[term]]` reaches a memory page by its full name alone, since there the call is not asking to read a page. An alias of a memory page is no page, so the term is unresolved. When a page that is no memory declares the alias too, the term is that page, and the memory page is no candidate.

**5. `resolve_refs`.** A `((uuid))` or embed whose target sits on a memory page is not followed unless the call names that page. It stays as written, with the status `memory`, and neither the target's text nor its page's name is in the result (a page embed keeps the name its own text writes). The pages a call names are the page given to `logseq_get_page` (that page alone), the page given to an `explore` tool with its alias group, and the page of the block given to `logseq_get_block`.

**6. Calls.** The same pulls say which pages are memories, so no call is added, with one exception: a leaf match that is a file-less page with an alias link costs 1 query to learn whose name it is.

## Consequences

- A memory is found by `logseq_memory_view`, or by naming it. Nothing becomes unreachable: a full name still reads it.
- A memory page stays in the alias group of a page that shares an alias with it. Taking it out would change what #917 reads for a page the call names, so it is documented instead.
- A short name that only a memory page answers to is now "no page", with no hint that a memory exists.
- `resolvedRefs` gains a status ([BR-0007 (resolve-refs-non-lossy)](../business-rules/0007-resolve-refs-non-lossy.md)). It appears only with the feature on.
- A link to a memory page's alias in a note fails `logseq_check_links`, a link already there before the pass included.
- The user's text is never changed: a block that writes a memory page's name or uuid still shows it.
- A page-taking tool given an alias that a memory page and another page both declare still answers that it is ambiguous and lists both, since the call named them.
- Every new path that turns a name or a ref into a page has to pass the memory namespace. `require_page`, `resolve_link_targets` and `resolve_block_refs` take it as an argument, so a caller has to say.

## Status

proposed

Date: 2026-12-26

## Mechanical enforcement

- test: `tests/memory_resolve_calls.rs` (with the feature on, no suggestion, `check_links` result, short-name resolution or resolved ref holds a memory page the call does not name, and the calls are those made with it off, but for the file-less leaf)
- test: `tests/integration/memory-resolve.test.ts` (the leaf, a full name, the suggestions and `check_links` on the fixture graph)
- test: `tests/parity.rs` (with the feature off, results and calls are the recorded ones)
- reviewer: a new path that resolves a page name or follows a block ref passes the memory namespace
