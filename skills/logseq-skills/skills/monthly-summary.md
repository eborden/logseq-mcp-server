# LogSeq Monthly Summary

Generate a monthly summary by compressing the month's weekly summaries into month-altitude signals, stating the trajectory against prior months wherever they or the source show one.

**Routing:** this is for a whole month, built from the `Weekly *` pages. For a single week, use `skills/weekly-summary.md`. A week of the month with no page is filled first (Step 3).

**Read `references/summary-compression.md` first.** It holds the shared compression philosophy, emotional markers, output structure, formatting, and unresolved-item verification. This file covers only what is specific to the monthly cadence.

## Granularity Parameters

| | Value |
|---|---|
| Source | The month's `Weekly *` pages, a summary of summaries. Journal content is not read (reference, "Which Level Reads What") |
| Period | Calendar month |
| Output | `<graph>/pages/Monthly YYYY-MM.md` |
| Tags | `[[Monthly Summary]]` plus one `[[Weekly YYYY-MM-DD]]` link per constituent week |
| Source line | `summary-source::` under the tags line: the month counts call's roll-up (Step 6) |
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

### Step 0: Load the LogSeq Tools and Count the Month First

1. If the `logseq_*` tools are deferred (listed by name, schema not loaded) or missing from your tool list, load them now with your host's tool search. One search call is the whole cost.
2. Call `logseq_get_graph`. Its `path` is `<graph>`. Take the path from nowhere else, including a note, an earlier session or a CLAUDE.md.
3. As soon as Step 1 has the month's dates, and before any shell command that lists or reads `<graph>` (the `date` command is fine), count the month:

```
logseq_explore_timeline(start_date=<YYYYMM01>, end_date=<last day of the month, or today>, include_content=false, max_blocks=0, top_concepts_limit=20)
```

Its `summary` covers the whole month: `totalDays`, `totalBlocks` and `topConcepts` (`[{ name, count, days }]`, the pages linked most). Keep the first two and the first five concepts for Step 6. `totalBlocks` counts every block, nested ones too. A concept with a high `days` ran through the month, which makes it a candidate for a trajectory in Step 4; check any candidate against the weeklies, because the roll-up counts links and knows nothing about salience. It returns no entries: the month's content comes from the weekly pages.

A journal file is no substitute for any of this (reference, "Which Level Reads What").

### Step 1: Resolve the Month and Its Weeks

Confirm the current date and year first.

```bash
date "+%Y-%m-%d %A"
ls <graph>/pages/ | grep -E "Weekly YYYY-MM"
```

Calendar months do not align to work weeks. Handle the boundaries explicitly:

- A week straddling two months belongs to the month holding most of its days, but attribute its individual content to the correct month. A weekly page doesn't date its lines: where you can't tell which month a line belongs to, leave it with the month holding most of the week and say so.
- **Trailing days are the common trap.** A month ending on a Monday or Tuesday leaves business days whose page belongs to the next month. Every week with a journal day in this month needs a page (Step 3), that one included. State days of a week still running as outstanding in the gist, for example "through Fri Aug 28; Mon Aug 31 still outstanding".

### Step 2: Check for an Existing Summary

```bash
ls <graph>/pages/ | grep "Monthly YYYY-MM"
```

Update in place when one exists, the same as the weekly workflow: its lines stay word for word, and a change is proposed (reference, "Updating a Page").

### Step 3: Fill Gaps, Then Read the Weeklies and Prior Months

1. For every week with a journal day in the month, page or not, make a counts call for its Monday to Friday, and one for this month's page if Step 2 found one (reference, "Changed Journals"). One call per week.
2. Fill the gaps (reference, "Filling Gaps"): a subagent writes or completes each missing or partial weekly page with `skills/weekly-summary.md`, its truth pass included. A weekly page behind its journals is updated the same way only after the user agrees, so ask before filling anything. When the host has subagents, don't read the journals to fill one yourself. A gap left open goes into the gist (reference, "Filling Gaps").
3. Read every `Weekly *` page of the month, plus the 1-2 most recent `Monthly *` pages for trajectory context, with `logseq_get_page` and `detail` `full`. Their block UUIDs are the signal sources (Step 6).

The weeklies are trusted as they stand: don't spot-check them against journals, and claim no more than they say. An error on a weekly page is caught by that page's truth pass, not here.

**Read prior pages for trend CONTENT only, never for style.** Summaries written before the word budget existed run well over it, with multi-sentence bullets and em-dashes. They are not the target. The reference's Compression Rules outrank any precedent in the graph; if a prior summary and the budget disagree on length, the budget wins.

### Step 4: Diff Against Prior Months

Check each candidate signal against the prior months read in Step 3, thread by thread ("the source" here is the weekly pages):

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

This call reads marker state only. It can't tell you what the month held: that comes from the weekly pages.

Carry forward only genuinely open items. A new page leaves off an item closed since, even for a month that has ended and even one a weekly page still lists. On an existing page for a month that has ended, a marker now doesn't decide whether an entry stays: keep it unless something shows it closed within the month, and add the items open at its close, closed since or not (reference, "Unresolved Items"). Apply the expired-text check from the reference with extra care at this altitude — a TODO carrying a deadline in its own words has usually come due within a month.

### Step 6: Write and Verify the Page

First make the coverage list (reference, "Coverage"), from Step 3's weeklies and Step 0's `topConcepts`. Once the page passes the gate, your reply says what on the list the page leaves off.

Apply the shared output structure. Under the tags line, add the roll-up from Step 0. If the page already has a `summary-source::` line (an update in place, or a `source::` line from an earlier version of this skill), replace it with this run's roll-up rather than adding a second one. Keeping the old line says the page was built from a query this run never made.

```
summary-source:: explore_timeline 20250101-20250131; days 22; blocks 330; top Project Atlas 14/9 | Alice 9/6
```

The range is the first and last day you queried, inside the month (the whole month, or to today for a month still running). `days` and `blocks` are `summary.totalDays` and `summary.totalBlocks` from Step 0's call, and `top` is the first five `summary.topConcepts` as `name count/days`, separated by ` | ` (copy each name as it is: a `/` or `,` in a name is fine, and a name that holds ` | ` is shortened to drop the pipe). Write no `[[brackets]]` or `#` in it, so the line adds no links. Write `top none` only when the query returned no `topConcepts` field at all; it must match what the query returned, and the gate can't check that. Then run the mandatory gate:

```bash
<skill-dir>/scripts/check-terseness.sh "<graph>/pages/Monthly YYYY-MM.md"
```

It detects the monthly granularity from the filename and applies the monthly budget (12-18 words per signal, 200 words total, 10 items target / 12 max, zero em-dashes). A non-zero exit means rewrite and re-run. The gate also fails a page with no `summary-source::` line: it was not built from the counts call. Don't write the line without having run the query, and don't invent the numbers. If a tool call failed, say so in the gist, write `summary-source:: files; <the error>` and pass `--allow-files` to the gate.

The gate cannot check two things, so check them by eye: all three sections present with tab indentation, and **every thread a prior month holds states its delta, and every trajectory, cause and "new" or "first" traces to a weekly page or a prior month**, with each hedge the source holds still there. A signal with no earlier thread needs no trajectory.

Once the page passes, record each signal's source blocks (reference, "Signal Sources"): the lines of the weekly pages each rests on.

Then run the truth pass on the page (`skills/validate-summary.md`), which checks it against the weekly pages, and report its findings, with the pages filled in Step 3 and theirs.
