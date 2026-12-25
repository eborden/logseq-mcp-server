# LogSeq Yearly Summary

Generate a yearly summary from the year's `Monthly *` pages, checked against the journals.

**Routing:** this is for a whole calendar year. For one month, use `skills/monthly-summary.md`.

**Read `references/summary-compression.md` first.** Everything in it applies. This file covers only what is specific to the yearly cadence.

## Granularity Parameters

| | Value |
|---|---|
| Source | The year's `Monthly *` pages, checked against journals |
| Period | Calendar year |
| Output | `<graph>/pages/Yearly YYYY.md` |
| Tags | `[[Yearly Summary]]` plus one `[[Monthly YYYY-MM]]` link per monthly page read |
| Source line | `summary-source::` under the tags line: the year query's roll-up |
| Gist label | `- **Year**: ...` |
| Lookback | The previous `Yearly *` page |

## Workflow

### Step 0: Query the Year First

Load the `logseq_*` tools if they are deferred, call `logseq_get_graph` for `<graph>`, then run this before any shell command that reads the graph:

```
logseq_explore_timeline(start_date=<YYYY0101>, end_date=<YYYY1231, or today>, include_content=false, max_blocks=1, top_concepts_limit=20)
```

Its `summary` covers the whole year: `totalDays`, `totalBlocks` and the first five `topConcepts` make the `summary-source::` line. Don't read its entries or follow its `nextCursor`.

**No content call spans more than one month,** however small the year is, here or in the truth pass. Make one only for a month Step 2 sends you to, or for the days around a Step 3 hit.

### Step 1: Read the Pages

Read every `Monthly YYYY-*` page of the year, the previous `Yearly *` page, and `Yearly YYYY` if it exists. Update an existing page in place: its lines stay word for word, and a change is proposed (reference, "Updating a Page").

### Step 2: Find What the Monthly Pages Lack

Make the call of "Changed Journals" (reference) for **every** month of the year, page or not.

- A page whose counts differ: take that month from its journals.
- A month with `days` above 0 and no page: read it from its journals, paged as in `skills/monthly-summary.md`, Step 3. Name it in your reply, and don't write its monthly page unasked.
- A page with no counts (a `files` line, or none): use the page, check it as Step 3 says, and say it could not be compared.

Read one month at a time, following `nextCursor` while `hasMore` is true. Name in the gist and your reply every month or day you were to read and didn't.

### Step 3: Check What You Carry Up

A monthly page can be wrong, and a yearly page built on it repeats the error. For every milestone, and every claim that something happened or caused something, find the journal block (`logseq_find_blocks` with a distinctive name and the month's dates, following `nextCursor`; `logseq_explore_timeline` over the days around a hit). Claim what the journals say. Where a monthly page says more, tell the user; don't edit that page.

### Step 4: Compress to the Year

A signal is what changed across months: where a thread started and where it ended ("first depot in August, fourth by December"). Keep a flat list, with no month headers. State a change only where the journals or a prior page show it. A one-month detail earns a line only if it still mattered at year end.

### Step 5: Open Items

Verify as the reference says, with `start_date` January 1 of the year and `end_date` today.

### Step 6: Write and Verify

Make the coverage list (reference, "Coverage") from the monthly pages, the months read from journals and the year's `topConcepts`. Write the page with the shared structure and the roll-up from Step 0:

```
summary-source:: explore_timeline 20250101-20251231; days 230; blocks 4100; top Project Atlas 210/140 | Alice 95/80
```

Then run the gate:

```bash
<skill-dir>/scripts/check-terseness.sh "<graph>/pages/Yearly YYYY.md"
```

It applies the yearly budget: 12-18 words per signal (22 max), 250 words total, 14 items target and 15 max. Once it passes, record each signal's source blocks (reference, "Signal Sources"), run the truth pass (`skills/validate-summary.md`) and report its findings and what the coverage list shows was left off.
