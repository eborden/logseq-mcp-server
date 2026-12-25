# LogSeq Monthly Summary

Generate a monthly summary by compressing the month's weekly summaries into month-altitude signals, stating the trajectory against prior months wherever they or the source show one.

**Routing:** this is for a whole month, built from the `Weekly *` pages. For a single week, use `skills/weekly-summary.md` (and write the weeklies first if they are missing).

**Read `references/summary-compression.md` first.** It holds the shared compression philosophy, emotional markers, output structure, formatting, and unresolved-item verification. This file covers only what is specific to the monthly cadence.

## Granularity Parameters

| | Value |
|---|---|
| Source | The month's `Weekly *` pages — a summary of summaries |
| Period | Calendar month |
| Output | `<graph>/pages/Monthly YYYY-MM.md` |
| Tags | `[[Monthly Summary]]` plus one `[[Weekly YYYY-MM-DD]]` link per constituent week |
| Source line | `summary-source::` under the tags line: the month-shape query's roll-up (Step 6) |
| Gist label | `- **Month**: ...` |
| Lookback | Previous 1-2 `Monthly *` pages |

`<graph>` is the graph root; get it from `logseq_get_graph` (Step 0). Never hardcode it.

## What Makes Monthly Different

**Weekly compresses. Monthly diffs.**

A weekly summary reduces five days of journals to what mattered. A monthly summary reveals *trajectories* that are invisible at week altitude — month scale is where "vendor scoping" and "vendor estimate tripled" become recognizable as one story, when the source makes them one.

Flattening four weeklies into a list of what happened is the default failure mode of this workflow. It produces a page containing no information the weeklies did not already hold. Step 4 exists to prevent it and is not optional.

Two further consequences of the altitude shift:

- **Compression is far more aggressive.** Four weeklies carry up to 50 signals into a target of 10 and a 200-word ceiling. Expect to merge what the source connects and drop much of the rest; an item that earned its own weekly signal usually does not earn its own monthly one. See the budget table in the reference: monthly allows more words per signal than weekly (a trajectory takes more words than a fact) but fewer items.
- **Staleness becomes signal.** A TODO three days old is unremarkable. The same TODO carried across four consecutive weeks is itself worth stating.

## Workflow

### Step 0: Load the LogSeq Tools and Query the Month First

The journals are also files in `<graph>/journals/`, and reading files needs no setup, so a run drifts into `cat`, `head` and `cut` over them. Don't. The files lack what the query rolls up (`summary.topConcepts`, `totals`), and a file cut short with `head` or `cut` loses the end of a day without saying so. That is where meeting outcomes and hand-offs sit, and a monthly built on a cut file can get a trajectory wrong.

1. If the `logseq_*` tools are deferred (listed by name, schema not loaded) or missing from your tool list, load them now with your host's tool search. One search call is the whole cost.
2. Call `logseq_get_graph`. Its `path` is `<graph>`. Take the path from nowhere else, including a note, an earlier session or a CLAUDE.md.
3. Run Step 3's month-shape query as soon as Step 1 has the month's dates, before Step 2 and before Step 3 reads the weeklies. No shell command that lists or reads `<graph>` (`ls`, `cat`, `head`, `grep`) comes before that query has returned. The `date` command in Step 1 is fine.

A journal file is a fallback for a tool call that has failed, never for a tool you hadn't loaded. See "Reading the Period" in the reference.

### Step 1: Resolve the Month and Its Weeks

Confirm the current date and year first.

```bash
date "+%Y-%m-%d %A"
ls <graph>/pages/ | grep -E "Weekly YYYY-MM"
```

Calendar months do not align to work weeks. Handle the boundaries explicitly:

- A week straddling two months belongs to the month holding most of its days, but attribute its individual content to the correct month.
- **Trailing days are the common trap.** A month ending on a Monday or Tuesday leaves business days whose weekly page does not exist yet. State them as outstanding in the gist rather than silently omitting them — for example "through Fri Aug 28; Mon Aug 31 still outstanding".

### Step 2: Check for an Existing Summary

```bash
ls <graph>/pages/ | grep "Monthly YYYY-MM"
```

Update in place when one exists, the same as the weekly workflow: its lines stay word for word, and a change is proposed (reference, "Updating a Page").

### Step 3: Read the Constituent Weeklies and Prior Months

Read every `Weekly *` page in the month, plus the 1-2 most recent `Monthly *` pages for trajectory context. Compare the `summary-source::` line of each of those weekly pages, and of this month's page if Step 2 found one, with its period (reference, "Changed Journals"), one call per page.

**Read prior pages for trend CONTENT only, never for style.** Summaries written before the word budget existed run well over it, with multi-sentence bullets and em-dashes. They are not the target. The reference's Compression Rules outrank any precedent in the graph; if a prior summary and the budget disagree on length, the budget wins.

**Guard against lossy-of-lossy compression.** The weeklies are themselves compressed, so anything they dropped is invisible from here, and one weak weekly permanently distorts the month. Spot-check the raw journals for the month's highest-salience days — the ones the weeklies flagged with `**Milestone:**` or `**Frustration:**` — rather than trusting the summaries alone:

```
logseq_explore_timeline(start_date=..., end_date=..., max_blocks=200)
```

Do the spot-check with this query, not with a `grep` over `journals/`. A `grep` returns only the lines you thought to search for, so it can miss the later entry that hands an item off and changes its trajectory. To look for one name or marker, use `logseq_find_blocks` with `text` and the period.

For the month's overall shape, `explore_timeline` with `include_content=false`, `max_blocks=500` and `top_concepts_limit=20` returns `summary.topConcepts` (`[{ name, count, days }]`) and one snippet per top-level block, without the blocks. A concept with a high `days` ran through the month, which makes it a candidate for a trajectory in Step 4. Check any candidate against the weeklies, because the roll-up counts links and knows nothing about salience. Skip this when the field is absent.

**Keep each call small enough to be shown, and keep each to its job.** The host may not show a large result: Claude Code saves a tool result of about 50,000 characters or more to a file and shows only its first 2 KB, which leaves out the `summary` and `warnings` at the end (see `references/context-efficiency.md`). So the caps are not 1000.

- **The month-shape call** (`include_content=false`) covers the whole month with `max_blocks=500`. With `include_content=false` the page size counts top-level blocks, and a snippet is at most 80 characters, so 500 snippets are bounded by the page size and not by block length: about 45,000 characters on typical page names. The default of 200 keeps the oldest days first and a month usually exceeds it. Only the first page has a `summary` (`topConcepts`, `totalDays`, `totalBlocks`), and it covers the whole month, even where its snippets stop early, so read the month's `topConcepts` and their `days` from it.
- **The spot-check call** (with content) covers the flagged days: one day, or a narrow range around it, with `max_blocks=200`. A month-wide content query returns only the oldest days at that cap, so it is the exception.

Read in pages. While either call has `hasMore: true`, call it again with only its `nextCursor` as `cursor` (the arguments are in the token, so send nothing else). The page ends at `max_blocks` (a `blocks_truncated` warning) or at the 30,000-character budget (`result_size_truncated`), and the cursor reads on from either. A day cut between two pages is on both with the same `date`. Repeat until a result has no `nextCursor`, or until you have what the step needs. Where the weeklies are missing for the days after a cut you stopped at, say in the gist that they weren't read.

- A block over the budget by itself comes back alone, and the cursor moves past it. To look for one thing inside a busy day, read it with `logseq_find_blocks` (`start_date` and `end_date` both that day, a `text` per thing you are after, such as a name from `summary.topConcepts`, a person, or `TODO`, with `limit`, then its `nextCursor` while `hasMore` is true). Say in the gist that part of that day went unread.
- If a result comes back saved to a file instead of shown (the host says the output is too large and names a file), don't open the file. You can't read its entries, so repeat the first call with `max_blocks=100`, or one day per call, and keep that lower page size for the calls after it. If a day still comes back saved, read it with `logseq_find_blocks` as in the line above.

A kept block with `childrenTruncated: true` shows only some of its children; fetch it with `get_block` and `include_children` if they matter. `totals` (`{ blocks, days }`) is range-wide: what the whole range held before the cut, not what one block lost.

Keep three things from the month-shape call's first readable page `summary` for Step 6 (a call that came back saved isn't readable; its repeat at the lower cap is the first page): `totalDays`, `totalBlocks`, and the first five `topConcepts`. `totalBlocks` counts every block, nested ones too, though `totals.blocks` on this call counts top-level ones; Step 6 uses `summary.totalBlocks`. They are the roll-up the page records, and the gate checks for them. If you skipped the month-shape call, make it now: the spot-check call alone doesn't cover the month.

### Step 4: Diff Against Prior Months

Check each candidate signal against the prior months read in Step 3, thread by thread:

- Does a prior month hold the same thread? → the signal states the delta from it: escalating, improving, unchanged, or a count or stage then against now. This is required, since it is what the monthly page adds over the weeklies
- Has it resolved? → say so explicitly, or drop it
- Does the source call it new or first? → flag it as a first occurrence. Not finding it in the prior months doesn't make it new

Where neither a prior month nor the source shows a trajectory, state the fact alone, and judge whether to keep it by salience. When choosing what to drop, keep a thread a prior month also holds over a one-off routine detail.

Good: "The [[Vendor]] engagement went from scoping in April to a 3x estimate by Jun 28, with the audit still unfinished." (21 words, carries a trajectory)

Weak: "[[Vendor]] remediation is expensive." (no stake, no number, though the source holds both)

Fine with no trajectory: "**Milestone:** [[Project X]] shipped to [[Team Name]]." (7 words, the source shows no earlier state to compare)

The `(N words)` note is a teaching aid. Do not write it into a real summary.

### Step 5: Verify Open Items Across the Whole Month

Call `logseq_find_blocks` with `text` set to the marker (`"TODO "`, then `"DOING "`, `"NOW "` and `"LATER "`, one call each), `start_date` the first day of the month and `end_date` today. Each hit carries its `marker`, its UUID and its page, and ending at today covers the check past the end of the month. `text` is an unanchored, case-insensitive substring, so a hit can be prose ("know ", "later ", a lowercase "todo ") or a DONE block: keep only hits whose `marker` equals the marker you asked for, and follow `nextCursor` while `hasMore` is true.

This call reads marker state only. It doesn't replace the Step 3 queries: it can't tell you what the month held, and it shows nothing of a day that has no open item.

Carry forward only genuinely open items. On an existing page for a month that has ended, a marker now doesn't decide whether an entry stays: keep it unless something shows it closed within the month, and add the items open at its close, closed since or not (reference, "Unresolved Items"). Apply the expired-text check from the reference with extra care at this altitude — a TODO carrying a deadline in its own words has usually come due within a month.

### Step 6: Write and Verify the Page

First make the coverage list (reference, "Coverage"), from Step 3's weeklies, journal checks and month-shape `topConcepts`. Once the page passes the gate, your reply says what on the list the page leaves off.

Apply the shared output structure. Under the tags line, add the roll-up from Step 3. If the page already has a `summary-source::` line (an update in place, or a `source::` line from an earlier version of this skill), replace it with this run's roll-up rather than adding a second one. Keeping the old line says the page was built from a query this run never made.

```
summary-source:: explore_timeline 20250101-20250131; days 22; blocks 330; top Project Atlas 14/9 | Alice 9/6
```

The range is the first and last day you queried, inside the month (the whole month, or to today for a month still running). `days` and `blocks` are `summary.totalDays` and `summary.totalBlocks` from the month-shape call's first readable page, and `top` is the first five `summary.topConcepts` as `name count/days`, separated by ` | ` (copy each name as it is: a `/` or `,` in a name is fine, and a name that holds ` | ` is shortened to drop the pipe). Write no `[[brackets]]` or `#` in it, so the line adds no links. Write `top none` only when the query returned no `topConcepts` field at all; it must match what the query returned, and the gate can't check that. Then run the mandatory gate:

```bash
<skill-dir>/scripts/check-terseness.sh "<graph>/pages/Monthly YYYY-MM.md"
```

It detects the monthly granularity from the filename and applies the monthly budget (12-18 words per signal, 200 words total, 10 items target / 12 max, zero em-dashes). A non-zero exit means rewrite and re-run. The gate also fails a page with no `summary-source::` line: it was not built from the month-shape query. Don't write the line without having run the query, and don't invent the numbers. If a tool call failed, say so in the gist, write `summary-source:: files; <the error>` and pass `--allow-files` to the gate.

The gate cannot check two things, so check them by eye: all three sections present with tab indentation, and **every thread a prior month holds states its delta, and every trajectory, cause and "new" or "first" traces to the source or a prior month**, with each hedge the source holds still there. A signal with no earlier thread needs no trajectory.

Once the page passes, record each signal's source blocks (reference, "Signal Sources"). They are journal blocks, not blocks of the weekly pages, and the month-shape snippets carry no UUID, so take them from a content query or `logseq_find_blocks`.

Then run the truth pass on the page (`skills/validate-summary.md`) and report its findings.
