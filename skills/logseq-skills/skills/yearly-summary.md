# LogSeq Yearly Summary

Generate a yearly summary from the year's `Monthly *` pages. A yearly run, its truth pass included, reads no journal content: only the weekly subagents that fill a gap do (on a host without subagents, this session does, while it fills one).

**Routing:** this is for a whole calendar year. For one month, use `skills/monthly-summary.md`.

**Read `references/summary-compression.md` first.** Everything in it applies, "Which Level Reads What" and "Filling Gaps" above all. This file covers only what is specific to the yearly cadence.

## Granularity Parameters

| | Value |
|---|---|
| Source | The year's `Monthly *` pages, trusted as they stand |
| Period | Calendar year |
| Output | `<graph>/pages/Yearly YYYY.md` |
| Tags | `[[Yearly Summary]]` plus one `[[Monthly YYYY-MM]]` link per monthly page read |
| Source line | `summary-source::` under the tags line: the year counts call's roll-up |
| Gist label | `- **Year**: ...` |
| Lookback | The previous `Yearly *` page |

## Workflow

### Step 0: Count the Year First

Load the `logseq_*` tools if they are deferred, call `logseq_get_graph` for `<graph>`, and confirm today's date with `date "+%Y-%m-%d %A"`: whether the year and its months have ended depends on it. Then run this before any shell command that reads the graph:

```
logseq_explore_timeline(start_date=<YYYY0101>, end_date=<YYYY1231, or today>, include_content=false, max_blocks=0, top_concepts_limit=20)
```

Its `summary` covers the whole year: `totalDays`, `totalBlocks` and the first five `topConcepts` make the `summary-source::` line. It returns no entries. Don't open a file in `journals/`, and make no call that returns journal content: no content query, no `logseq_find_blocks`, no `logseq_get_block`, no `resolve_refs`. The one exception is filling a gap on a host without subagents (Step 1).

### Step 1: Fill Gaps

Make a counts call for **every** month of the year, page or not, and fill the gaps (reference, "Filling Gaps"). For a month that is a gap, also count its weeks: a week with no page or a partial one is filled first, then the month, each by a subagent running its own sub-skill. A week or month page that is behind, by its journals or by a "not updated" caveat, is updated only after the user agrees. Ask before starting when there is one, or when there are more than six pages.

A page with no counts (a `files` line, or none) is used as it stands: say it could not be compared.

### Step 2: Read the Pages

Read every `Monthly YYYY-*` page of the year, the previous `Yearly *` page, and `Yearly YYYY` if it exists, with `logseq_get_page` and `detail` `full`. Update an existing page in place: its lines stay word for word, and a change is proposed (reference, "Updating a Page").

The monthly pages are trusted as they stand. Don't check them against journals or weekly pages. Claim no more than they do, and keep their hedges.

### Step 3: Compress to the Year

A signal is what changed across months: where a thread started and where it ended ("first depot in August, fourth by December"). Keep a flat list, with no month headers. State a change only where a monthly page or the previous `Yearly` page shows it. A one-month detail earns a line only if it still mattered at year end.

### Step 4: Carry the Open Items

`## Unresolved` holds the `((uuid))` refs of the monthly pages' `## Unresolved` sections, each once. Don't search for others and don't open them. Say in your reply that they were not re-checked, so some may have closed since.

### Step 5: Write and Verify

Make the coverage list (reference, "Coverage") from the monthly pages and the year's `topConcepts`. Write the page with the shared structure and the roll-up from Step 0:

```
summary-source:: explore_timeline 20250101-20251231; days 230; blocks 4100; top Project Atlas 210/140 | Alice 95/80
```

Then run the gate:

```bash
<skill-dir>/scripts/check-terseness.sh "<graph>/pages/Yearly YYYY.md"
```

It applies the yearly budget: 12-18 words per signal (22 max), 250 words total, 14 items target and 15 max. Once it passes, record each signal's source blocks (reference, "Signal Sources"): the lines of the monthly pages. Run the truth pass (`skills/validate-summary.md`), which checks the page against the monthly pages, and report its findings, the pages filled in Step 1 and theirs, and what the coverage list shows was left off.
