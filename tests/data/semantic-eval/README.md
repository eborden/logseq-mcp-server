# Semantic search eval set

Eval set version: 1

The queries, expected answers and planted pages that `scripts/measure-semantic.ts` scores the semantic index with (#790, plan #781). 132 synthetic cases and 26 fixture cases. Everything here is made up (BR-0001): no page, name, sentence or date comes from any real graph.

| File | What it is |
|---|---|
| `synthetic-needles.json` | The pages planted by hand in the synthetic graph: 44 topics, each a target page and one or two near-miss distractor pages (88 pages), some of them journal days. |
| `synthetic-cases.json` | 132 synthetic cases, three per topic, over the graph `scripts/lib/synthetic-graph.ts` makes from the needles and a seed (2,000 pages, about 29,000 blocks). |
| `fixture-cases.json` | 26 fixture cases over the committed fixture graph (`tests/fixtures/graph/`), read as files. |

## The three kinds of case

- **paraphrase**: a question that shares no content word with the block that answers it or with its page name. A literal search can't find it, and a model has to know that "sprinkler schedule" is "drip timer". `tests/guards/semantic-eval.test.ts` checks the shared-word rule, with a word counted as shared when one is the start of the other (four letters or more).
- **exact**: an identifier (`KX-4417`) or a short phrase that is written in the answer and in no other block. The distractor pages carry a near-identical identifier (`KX-4471`), so a model that blurs digits is caught. A literal search gets these.
- **near-miss**: a question that shares words with the answer and with a distractor page that says nearly the same thing about something else, and is settled by one detail (cucumber or pepper, commuter or gravel bike). The score is whether the answer ranks above the distractors, besides recall and MRR.

## What a hit is

A case is a hit when a ranked result is on the case's `page` and its text holds the case's `answer`: for a ranking by meaning, the chunk the block anchors (without its breadcrumb line); for the literal search, the block's content. `answer` is a piece of one block that no other block in the graph repeats (the guard test checks it). The page-level numbers (`pageRecall5` and the like) only ask for the page.

## Rules for changing it

- The graph is the committed fixture plus the generator's output, so a change to either changes the numbers: a change to the generator's pools or seed, to a needle or to the fixture graph is a change of this set. Bump the version above, and the version in the JSON files, and say in the PR that the numbers in `docs/performance.md` are no longer comparable.
- Add cases in all three kinds, with their distractors, and make `npx vitest run tests/guards/semantic-eval.test.ts` pass: it checks every rule above against the graph, so a bad case fails there and not as a wrong number.
- Never copy a page, a name or a sentence from a real graph, and never put a query that was typed against one here (BR-0001).

## Running it

```bash
cargo build --release --locked --example semantic_eval
npx tsx scripts/measure-semantic.ts            # every installed candidate model, the whole sweep
npx tsx scripts/measure-semantic.ts --fake 64  # no endpoint: tests the path, says nothing about a model
```

The script prints aggregates only. See `docs/performance.md` ("Semantic search") for what it measures and the numbers.
