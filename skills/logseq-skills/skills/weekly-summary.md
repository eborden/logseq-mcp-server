# LogSeq Weekly Summary

Generate a weekly summary from journal entries, compressed to salient signals and linked back to the source journal days.

**Routing:** this is for one Monday-Friday week, built from raw journals. For a month, or trends across weeks, use `skills/monthly-summary.md`. To add `[[links]]` to a note, use `skills/concept-linking.md`.

**Read `references/summary-compression.md` first.** It holds the salience filtering, emotional markers, compression rules, output structure, formatting, unresolved-item verification, and trend contextualization shared by all granularities. This file covers only what is specific to the weekly cadence.

## Granularity Parameters

| | Value |
|---|---|
| Source | Journal entries (raw) |
| Period | Monday through Friday |
| Output | `<graph>/pages/Weekly YYYY-MM-DD.md` (the Monday date) |
| Tags | `[[Weekly Summary]]` plus one link per journal day with content, each in the graph's journal title format (reference, "Journal Day Links"; never a hardcoded one) |
| Source line | `summary-source::` under the tags line: the period query's roll-up (Step 6) |
| Gist label | `- **Week**: ...` |
| Lookback | Previous 2-3 `Weekly *` pages |

`<graph>` is the graph root; get it from `logseq_get_graph` (Step 0). Never hardcode it.

## Workflow

### Step 0: Load the LogSeq Tools and Query the Period First

The journals are also files in `<graph>/journals/`, and reading files needs no setup, so a run drifts into `cat`, `head` and `grep` over them. Don't. The files lack what the query rolls up (`summary.topConcepts`, `totals`), and a file cut short with `head` or `cut` loses the end of a day without saying so, which is where meeting outcomes and hand-offs sit.

1. If the `logseq_*` tools are deferred (listed by name, schema not loaded) or missing from your tool list, load them now with your host's tool search. One search call is the whole cost.
2. Call `logseq_get_graph`. Its `path` is `<graph>`. Take the path from nowhere else, including a note, an earlier session or a CLAUDE.md.
3. Run Step 4's period query as soon as Step 1 has the dates, before Steps 2 and 3. No shell command that lists or reads `<graph>` (`ls`, `cat`, `head`, `grep`) comes before that query has returned. The `date` command in Step 1 is fine.

A journal file is a fallback for a tool call that has failed, never for a tool you hadn't loaded. See "Reading the Period" in the reference.

### Step 1: Resolve the Date Range

Work weeks run Monday through Friday. Confirm the current date and year before calculating — using the wrong year is the most common failure in this workflow.

```bash
date "+%Y-%m-%d %A"
```

- "this week" → the current Monday through today (or Friday when the week is complete)
- "last week" → the previous Monday through Friday
- Monday's date identifies the output file

When the week is incomplete, note the boundary in the gist per the partial-period rule in the reference.

### Step 2: Check for an Existing Summary

```bash
ls <graph>/pages/ | grep "Weekly YYYY-MM"
```

A file for the target Monday often already exists, because mid-week runs produce partial summaries. **Update it rather than starting fresh.** Its lines stay word for word; the reference's "Updating a Page" lists what changes without asking, such as the partial caveat once the week is complete. Before you change it, compare its `summary-source::` line with the week (reference, "Changed Journals").

### Step 3: Load Prior Context (Mandatory)

Read the 2-3 most recent `Weekly *` pages to pick up ongoing situations, trend trajectories, and carry-over concerns, then apply the trend contextualization section of the reference.

**Read them for trend CONTENT only, never for style.** Pages written before the word budget existed run well over it, with multi-sentence bullets and em-dashes. They are not the target. The reference's Compression Rules outrank any precedent in the graph; if a prior summary and the budget disagree on length, the budget wins.

### Step 4: Fetch the Week's Journals

```
logseq_explore_timeline(
  start_date=<Monday YYYYMMDD>,
  end_date=<Friday YYYYMMDD>,
  max_blocks=200
)
```

Results are slim by default, which cuts 40-50% of tokens; don't pass `slim_results=false`. Slim blocks keep `uuid` and `content`, plus `pageRefs` and `tags` when the content has links or tags, and `marker` and `properties` when the block has them; that is all this skill reads. This call returns the week's blocks including their markers, so a separate TODO search against the graph is redundant.

**Keep `max_blocks` at 200 and read the week in pages.** The host may not show a large result: Claude Code saves a tool result of about 50,000 characters or more to a file and shows only its first 2 KB, which leaves out most of the entries. At 1000 blocks a dense week passes that limit (see `references/context-efficiency.md`), so the page size stays at 200, which stays under the limit for blocks of up to about 200 characters of content (about 250 as returned). A busy week holds more, so the result carries a `nextCursor`, and you continue until you reach Friday:

1. While the result has `hasMore: true`, call `logseq_explore_timeline` again with only its `nextCursor` as `cursor`. The arguments are in the token, so send nothing else. The page ends at `max_blocks` (a `blocks_truncated` warning) or at the 30,000-character budget (`result_size_truncated`), and the cursor reads on from either, with the oldest days first. A day cut between two pages is on both with the same `date`, and a block that starts a page under another names it in `ancestors`. Repeat until a result has no `nextCursor`. A dense week can take several calls. That is the workflow working, not a loop.
2. A block over the budget by itself comes back alone, and the cursor moves past it. To look for one thing inside a busy day, use `logseq_find_blocks` (`start_date` and `end_date` both that day, a `text` per thing you are after, such as a name from `summary.topConcepts`, a person, or `TODO`, with `limit`, then its `nextCursor` while `hasMore` is true), and say in the gist that part of that day went unread.
3. If a result comes back saved to a file instead of shown (the host says the output is too large and names a file), don't open the file. You can't read its entries, so repeat the first call with `max_blocks=100`, or one day per call, and keep that lower page size for the calls after it.

Say in the gist when you could not read some part of the week, rather than summarizing as if you had. A kept block with `childrenTruncated: true` shows only some of its children; fetch it with `get_block` and `include_children` if they matter. `totals` (`{ blocks, days }`) is range-wide: what the whole range held before the cut, not what one block lost. Only the first page has a `summary`, and it covers the whole week, even where its entries stop early, so take the week's `topConcepts` from it. If that call came back saved, its repeat at the lower page size is the first page you can read.

Keep three things from that page's `summary` for Step 6: `totalDays`, `totalBlocks`, and the first five `topConcepts`. `totalBlocks` counts every block, nested ones too. They are the roll-up the page records, and the gate checks for them.

When the result has `summary.topConcepts` (`[{ name, count, days }]`, the pages linked most that week), start there. A concept with a high `days` came up all week and a high `count` with `days` of 1 was one busy day. Use it to pick which threads to read closely in the blocks; it is a starting point, not the salience filter. Pass `top_concepts_limit` to change the default of 10. Skip it when the field is absent.

### Step 5: Verify Open Items

Confirm which TODOs remain genuinely open, and check for expired item text, per the Unresolved Items section of the reference:

Call `logseq_find_blocks` with `text` set to the marker (`"TODO "`, then `"DOING "`, `"NOW "` and `"LATER "`, one call each), `start_date` the first day of the week and `end_date` today. Each hit carries its `marker`, its UUID and its page, so the `## Unresolved` refs come from the same call. `text` is an unanchored, case-insensitive substring, so a hit can be prose ("know ", "later ", a lowercase "todo ") or a DONE block: keep only hits whose `marker` equals the marker you asked for, and follow `nextCursor` while `hasMore` is true. Ending at today also covers the check past the end of the period.

On an existing page for a week that has ended, a marker now doesn't decide whether an entry stays: keep it unless something shows it closed within the week, and add the items open at its close, closed since or not (reference, "Unresolved Items").

This call reads marker state only. It doesn't replace Step 4: it can't tell you what the week held, and it shows nothing of a day that has no open item. A journal `grep` is for a failed tool call only ("Reading the Period" in the reference).

### Step 6: Write and Verify the Page

First find the graph's journal title format (`:journal/page-title-format` in `<graph>/logseq/config.edn`; the reference's "Journal Day Links" says what to do when the key or the file is missing) and write every day link on the tags line in it. This is a one-key read of one file, not a read of the journals, so it may come after Step 4's query.

Apply the compression rules and output structure from the reference. Under the tags line, add the roll-up from Step 4. If the page already has a `summary-source::` line (an update in place, or a `source::` line from an earlier version of this skill), replace it with this run's roll-up rather than adding a second one. Keeping the old line says the page was built from a query this run never made.

```
summary-source:: explore_timeline 20250106-20250110; days 5; blocks 250; top Project Atlas 12/4 | Alice 9/2
```

The range is the first and last day you queried (Monday to Friday, or to today for a partial week). It must lie inside the page's week, and the gate checks that. `days` and `blocks` are `summary.totalDays` and `summary.totalBlocks` from the Monday page (the first one you could read), and `top` is the first five `summary.topConcepts` as `name count/days`, separated by ` | ` (copy each name as it is: a `/` or `,` in a name is fine, and a name that holds ` | ` is shortened to drop the pipe). Write no `[[brackets]]` or `#` in it, so the line adds no links. Write `top none` only when the query returned no `topConcepts` field at all; it must match what the query returned, and the gate can't check that. Then verify the result:

```bash
awk '/^- ## Signals/{f=1;next}/^- ## Unresolved/{f=0}f&&/^\t- /{c++}END{print c}' <file>
grep -c $'^\t' <file>
grep -n "^- ##" <file>
```

Signal count must be 14 or fewer (target 12), indentation must be tabs, and all three sections must be present.

Then run the gate, which also checks the `summary-source::` line:

```bash
<skill-dir>/scripts/check-terseness.sh "<graph>/pages/Weekly YYYY-MM-DD.md"
```

A page with no `summary-source::` line fails: it was not built from the period query. Don't write the line without having run the query, and don't invent the numbers. If a tool call failed, say so in the gist, write `summary-source:: files; <the error>` and pass `--allow-files` to the gate.

Once the page passes, record each signal's source blocks (reference, "Signal Sources"). Then run the truth pass (`skills/validate-summary.md`), which checks every claim on the page against the week's journals, and report its findings. The monthly page is built on this one and doesn't check it again.
