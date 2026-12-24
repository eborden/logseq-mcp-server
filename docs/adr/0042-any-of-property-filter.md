# Add `any_of` to the property filter of both finders

## Context

The property filter of `logseq_find_blocks` and `logseq_find_pages` compares a stored value as a whole. LogSeq splits a text on commas only for the keys `config.edn` lists (and its own linkable keys), so for any other key `Bobby, Rob` is one string and `value: "Rob"` finds nothing. #836 asks for comma-aware matching and for several values at once, and keeps `value` as it is.

[ADR-0037 (tool-taxonomy-get-find-explore-check)](0037-tool-taxonomy-get-find-explore-check.md) lists the parameters of each tool, and a guard holds the recorded `tools/list` to that list. A parameter outside it needs a decision of its own, and ADR-0037 is accepted, so it is not edited.

Options considered:

| Option | Pros | Cons / cost |
|---|---|---|
| Make `value` split comma lists | No new parameter | Changes what a call that succeeds today returns, which [BR-0004 (additive-tool-contracts)](../business-rules/0004-additive-tool-contracts.md) does not allow |
| Let `value` also take a list | One parameter | Changes the type of `value`, and one string and a list of one would match differently |
| A new optional `any_of`, in place of `value` | Additive. Leaves room for an `all_of` | One more parameter on two tools |

## Decision

We add an optional `any_of` to `logseq_find_blocks` and `logseq_find_pages`: 1 to 50 non-empty strings, of which one is enough. `property` takes exactly one of `value` and `any_of`. This extends ADR-0037's parameter vocabulary for those two tools and supersedes nothing.

An element matches a stored value as a string `value` does, or, when the stored value is text that is not in double quotes, when it equals one of its comma items (split on `,` and the full-width comma, trimmed, blank items dropped). `find_pages` lists the elements that matched each page in `matched`.

## Consequences

- A caller can find one name in a comma list, and ask for several at once, with no extra LogSeq call.
- Prose with commas splits too (`1,000` has the items `1` and `000`). The caller chooses that by using `any_of`.
- Both input schemas grow, and count against the [ADR-0016 (tool-list-size-guardrails)](0016-tool-list-size-guardrails.md) budget.
- Set elements are never split, since a page name can hold a comma, and plain text that LogSeq drops from a value with `[[refs]]` stays unfindable.

## Status

proposed

Date: 2026-12-23

## Mechanical enforcement

- test: `tests/guards/tool-taxonomy.test.ts` (`any_of` is in `ALLOWED_PARAMETERS` for the two finders only)
- test: `tests/property_any_of_calls.rs` (the pairing and bound refusals of both tools, before any LogSeq call)
