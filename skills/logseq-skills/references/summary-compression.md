# Summary Compression

Shared compression philosophy and formatting rules for every LogSeq summary granularity (weekly, monthly, yearly, and any future quarterly). Load this alongside the granularity-specific sub-skill in `skills/`.

Cadence-specific concerns — input source, date math, lookback depth, altitude — live in the sub-skill, not here. Everything in this file applies at every granularity.

## Core Model: Memory Consolidation

Summaries simulate memory consolidation. Filter for salience and abstract aggressively rather than enumerating what happened. A summary that lists every event has done no work — the compression *is* the value.

## Which Level Reads What

Each summary level is built from the one below. Only the weekly level works from journals, and its truth pass checks every claim against them. A monthly or yearly page trusts the pages below it and doesn't check their facts again.

| Level | Built from, and checked against | Journal calls it makes |
|---|---|---|
| Weekly | the week's journal blocks | any this file and the sub-skill ask for |
| Monthly | the month's `Weekly *` pages | counts, and what "Unresolved Items" asks for (the open-item search, and for an existing page the closed-item searches, a listed block and the seven days after the month) |
| Yearly | the year's `Monthly *` pages | counts only |

A **counts** call is `logseq_explore_timeline` with `include_content: false` and `max_blocks: 0`: it returns the `summary` and `totals` and no journal text, and its `blocks_truncated` warning is expected.

At monthly and yearly level:

- Where a rule in this file speaks of the period's notes, source, entries or journals, or says to search the period, it means the pages one level down. Make no other call on the journals than the table's, and don't have a subagent make one for you, except to fill a gap. The exception is "Unresolved Items" on a monthly page, which is about task state, not facts: read it as written, except that where its Drop and Add tests ask for an entry of the period, the weekly pages stand for it.
- Read a page with `logseq_get_page` and `detail` `full`, without `resolve_refs`: a resolved ref is journal text.
- A page one level down is trusted as it stands. Claim no more than it does, and keep its hedges.
- If a tool call has failed, the files to fall back on are those pages, not journals.

## Filling Gaps

A monthly or yearly run needs a page for every week or month below it that has journals. Make a counts call for each, page or not (a week is its Monday to Friday). `days` 0 needs no page. A period with `days` above 0 that has ended is a **gap** when its page:

- is missing,
- says it covers only part of the period (a "through ..." caveat, days "still outstanding"), or
- is behind: it no longer matches its journals ("Changed Journals"), or its gist says a page below was "not updated" (rule 7). A count difference that may only be an older count is not a gap: report it and use the page.

A missing or partial page is filled. **A page that is only behind is updated only after the user agrees.** A "not updated" caveat never makes a page partial.

A period has ended when its last day is before today by the `date` command, not by what you assume the year is. One still running is not a gap: name it as outstanding. A page that is there, whole and matching its journals is trusted, and for a month you don't look at its weeks.

1. **List every gap first**, the weeks under a missing, partial or behind month included.
2. **Ask before filling anything** when a page is behind its journals, or there are more than six pages to write or update. In one question, name each behind page, with both counts or what its caveat says, and say how many weekly and monthly pages are missing or partial, then wait for the answer (a request that already answers needs no question). Update a behind page only if the user agrees. Missing and partial pages need no agreement unless there are more than six. What the user turns down stays an open gap: build from the pages there are (rule 7).
3. **A subagent fills each gap** by running the skill for that level: all weeks first, then months. Oldest first: weeks at most four at a time, months one at a time, since each states its change from the month before. Give it only the path of `SKILL.md`, the sub-skill (`skills/weekly-summary.md` or `skills/monthly-summary.md`), the period, whether to create or update the page, the pages below it the user turned down (it neither writes nor updates them), and these two instructions: report everything the sub-skill says to tell the user; if you can't start a subagent for the truth pass, make no pass of your own and say so (you then start that pass in a subagent). Don't write a lower page yourself when the host has subagents. It runs the whole sub-skill: gate, signal sources and truth pass. Its report holds the page, the truth pass findings as given, each change it proposes to an existing line, what it couldn't read, and the rest the sub-skill says to tell the user, such as entries it kept, days it didn't read, expired TODO text and count differences.
4. **A host without subagents:** run the lower sub-skill yourself, in this session, in the same order.
5. **A filled page is saved in the graph** like any summary the user asked for. An existing one is updated by "Updating a Page". List each page written or updated in your reply, and pass on what its report holds, proposed changes included.
6. **Don't carry up as it stands** a line a truth pass flagged or one with a proposed change pending: claim what the proposed rewrite or change claims, or leave it out, and say so. A `merged-items` line is not dropped for being merged: weigh each of its two parts on its own, like any other line.
7. **A gap you leave open goes into the gist** of the page you build, and into your reply: when the user turns down a fill or an update, and when one fails. The test above reads the words, so pick them by what is open below:
   - A page missing or partial: "(week of Nov 17 still outstanding)". Yours is then partial.
   - A page behind: "(week of Nov 24 not updated)". Yours is then behind. Don't call it outstanding.

   A later update adds either without asking, and removes it once the page below is filled or updated.

## Salience Filtering

1. **Identify emotional peaks** — what felt surprising, frustrating, or satisfying. These signal what survives compression.
2. **Abstract patterns** — group similar events instead of enumerating them. "Three budget conversations" rather than each one.
3. **Highlight anomalies** — what deviated from routine: unusual stakeholder involvement, unexpected blockers, surprise breakthroughs.
4. **Keep connections sparse** — use `[[links]]` only for significant people and topics. Links are retrieval cues, not a complete index.
5. **Keep the unreconstructible.** The highest-value rule here, and the easiest to violate while technically holding the word budget.
   - A signal carrying no number is usually the one most worth keeping: a read on how a person operates, a boundary that had to be restated, a judgment call, a relationship shift.
   - Quantified facts are recoverable forever from Jira, email, finance decks, and git. A read like "[[Manager]] goes quiet when a decision is still open, so bring a recommendation and not a blank question" exists nowhere but these notes. Losing it loses it permanently.
   - **When the budget forces a cut, cut a quantified fact before you cut a people read or a boundary call.** Ticket counts and dollar figures can be looked up; judgment cannot.
   - "The thing plus the number or the stake" does not mean every signal needs a metric. For a people read, the read itself IS the stake.

## Emotional Markers

| Marker | Apply to |
|--------|----------|
| `**Win:**` | Achievement that felt satisfying — milestone reached, breakthrough, completion |
| `**Frustration:**` | Persistent friction with no clear resolution path (not one-time issues) |
| `**Unusual:**` | Anomaly or deviation from normal patterns — unexpected stakeholder, surprise event |
| `**Milestone:**` | Significant progress marker — ship date, decision point, phase completion |

Leave routine items unmarked so they blend into the compressed list. Over-marking destroys the signal: if more than half of the items carry a marker, none of them mean anything.

## Compression Rules

**HARD BUDGET, not aspirational.** A summary over budget gets rejected as chatty; this is the single most common way the workflow fails.

| Constraint | Weekly | Monthly | Yearly |
|------------|--------|---------|--------|
| Words per signal | 10-15 target, 20 max | 12-18 target, 22 max | 12-18 target, 22 max |
| Total words in Signals | 150 | 200 | 250 |
| Sentences per signal | 1 (a second only if it carries the stake, never to explain the first) | same | same |
| Items in Signals | 12 target, 14 max | 10 target, 12 max | 14 target, 15 max |
| Gist | 2 sentences max | 2 sentences max | 2 sentences max |
| Em-dashes | zero, anywhere in the file | zero | zero |

Monthly gets more words per signal because a trajectory takes more words to state than a fact does. It gets fewer items because four weeks of signals must merge or drop. A year holds twelve months of them, so yearly gets only a few more lines than monthly.

- **Every signal is: the thing, plus the number or the stake. Then stop.**
- **Cut the read-through.** If a clause explains why the fact matters, delete it. The reader lived the period and only needs the pointer.
- **Abstract the routine**: "Completed financial paperwork" rather than "budget form + vendor requisition form".
- **Keep the reconstruction cue, drop the commentary.** "engineering wants A, PM wants B" is the cue and earns its words. "no clear path forward" is commentary and does not.
- **Use no theme scaffolding.** Keep a flat list. Themes emerge from links, not from headers.
- **Lead with a gist**: what this period was about overall.
- **Never weld two unrelated facts onto one line to lower the item count.** That is padding in disguise and it destroys the retrieval cue for both facts. The word budget is the real gate; the item count only warns.

**THE failure mode to watch:** a bullet that is two full sentences where the second explains the first.

- BAD (23 words, second sentence is read-through): `Vendor evaluation is finally moving: [[Alice]] narrowed the field from twelve tools to three finalists. The criteria weighted support quality over raw features.`
- GOOD (12 words, same retrieval value): `Vendor shortlist: twelve tools to three ([[Alice]]); criteria weight support over features.`

**Examples in these skill files must be synthetic.** Use the placeholder vocabulary ([[Alice]], [[Project X]], [[Team Name]], [[Manager]], [[Vendor]]) and invented numbers. Never copy a bullet, person, vendor, metric, or dated filename out of the graph or a real summary into a skill file: these files are version-controlled and may be shared or published, while the journal is private.

### What the Budget Never Changes

The budget decides what to leave out. It never changes what a kept claim says.

- **Never cut a hedge to meet the budget.** "proposed", "preferred", "planned", "hypothesis", "guess", "unchecked" and "may" stay with the claim they qualify, and count as words like any other. If the hedged signal doesn't fit, cut other words or cut the whole signal. A plan with no later record that it happened is still a plan.
- **Sequence is not cause.** Word one event as the cause or background of a different one only when the source does. "because", "after", "despite", "amid" and "while" each claim that, and so does putting two events the source doesn't connect into one signal. Events that are only close in time are stated separately, or one is left out. Following one thing over time, as "Merging Versus Dropping" and a trajectory do, is not such a link. The gist follows the same rule: its two-sentence limit is no reason to word one event as the background of another. Name fewer events instead.

### Merging Versus Dropping

Merge only items the source itself connects: the same thing followed over days, the same kind of thing counted ("three budget conversations"), or facts a block names together. Two different things are not connected because they share a person, a project or a date.

When over the cap, merge what is connected, then drop the least substantial item. A dropped minor item costs less than two facts joined into a claim nobody made. An item already in `## Unresolved` can go too: never state the same open item in both sections.

## Coverage (Monthly and Longer)

The user can't see what the budget dropped. Before writing the page, list:

- every `**Milestone:**` signal on the lower-level pages
- the frequently recurring people: those in `summary.topConcepts` whose `days` are a quarter or more of `summary.totalDays` (it is ordered by `count`, and holds projects and companies too), plus any the user names

Once the page passes the gate, check each item against it. Name each one that isn't there in your reply as deliberately left off, and say which people you checked: `topConcepts` holds only linked pages, cut by `count` at `top_concepts_limit`, so it can miss a steady person, or be absent. Never say that no one was left off. Don't force one on, and don't change the page format for it. Never remove a line already on the page to make room for one.

## Output Structure

Every summary page carries these sections in this order. `## Unresolved` and `## Personal` are **mandatory even when empty** — an omitted section reads as "never checked", while an empty one reads as "checked, nothing found".

```markdown
tags:: [[<Granularity> Summary]], <constituent page links; weekly day links in the graph's journal title format>
summary-source:: explore_timeline YYYYMMDD-YYYYMMDD; days N; blocks N; top <name> <count>/<days> | <name> <count>/<days>

- **<Period>**: [1-2 sentence gist]
- ## Signals
	- **Win:** [salient item, with reconstruction cue]
	- [routine item, compressed]
- ## Unresolved
	- ((block-uuid))
- ## Personal
	- [non-work items worth remembering, if any]
```

The `summary-source::` line records the roll-up (`summary.totalDays`, `summary.totalBlocks`, the first five `summary.topConcepts`) of the `logseq_explore_timeline` call the page was built from. It has no `[[brackets]]`, so it adds no links to the graph. The top concepts are `name count/days` entries separated by ` | `, so a name may hold `/` or `,`. `top none` means the query returned no `topConcepts`. On an update in place, replace the page's existing `summary-source::` line with this run's roll-up. The sub-skill says which call to copy it from.

## Formatting

1. **Indent with tabs.** LogSeq's outliner requires tabs; spaces break nesting silently.
2. **Page refs**: `[[Double Brackets]]`, for significant people and topics only.
3. **Block refs**: `((uuid))` for open items. These render live content and stay linked to source. Never paste TODO text into a summary — a copy goes stale without any visible sign.
4. **Tags line**: link only the constituent periods that actually had content. Weekly day links are the journal pages' own titles, written in the graph's journal title format (see "Journal Day Links" below), never in a format you picked. Monthly links constituent weeks as `[[Weekly YYYY-MM-DD]]`, which are page names and not journal titles, so they do not follow that format; yearly links its `[[Monthly YYYY-MM]]` pages the same way. Omit periods with no content rather than linking an empty page.
5. **Partial periods**: state the boundary in the gist when the period is incomplete — for example "(through Thu Aug 27)". Remove the caveat when completing it later.

## Journal Day Links

A journal page's title comes from the graph's `:journal/page-title-format`, so every link to a journal day must be spelled that way. A link in any other format is a plain page with a date-like name. LogSeq does not map the text to the journal day, so it creates an empty stub page next to the real journal and the link points at the stub.

**Find the format once per run, before writing the Tags line:**

1. Read `<graph>/logseq/config.edn` (`<graph>` from `logseq_get_graph`, Step 0) and find the `:journal/page-title-format` key, for example `:journal/page-title-format "yyyy-MM-dd"`. Read only that file and that key. Skip commented lines (anything from a `;` to the end of the line, such as `;; :journal/page-title-format "..."`): a commented example is not the graph's setting, so use the uncommented key, and go to step 2 if only commented ones exist.
2. If the file has no such key, use LogSeq's default, `MMM do, yyyy`.
3. If the file cannot be read (missing, no permission, no file access in this host), ask the user for the format, or for one journal page's title to copy. Don't guess.

Then format **every** day link you write with that format, from the day's real date. Don't mix formats within a page, and don't copy the shape of a link from an older summary (it may predate the format or the graph's change of it). `:journal/file-name-format` is a different key (the file name under `journals/`); don't use it for links.

How a link looks for a few formats, with made-up days (Tuesday 2026-09-01 and Wednesday 2026-09-02):

| `:journal/page-title-format` | Link for 2026-09-01 | Link for 2026-09-02 |
|---|---|---|
| `MMM do, yyyy` (LogSeq's default) | `[[Sep 1st, 2026]]` | `[[Sep 2nd, 2026]]` |
| `yyyy-MM-dd` | `[[2026-09-01]]` | `[[2026-09-02]]` |
| `EEE, MM/dd/yyyy` | `[[Tue, 09/01/2026]]` | `[[Wed, 09/02/2026]]` |
| `dd-MM-yyyy` (numeric, day first) | `[[01-09-2026]]` | `[[02-09-2026]]` |
| `EEEE, MMMM do, yyyy` | `[[Tuesday, September 1st, 2026]]` | `[[Wednesday, September 2nd, 2026]]` |

Letters follow LogSeq's formatter: `yyyy` year, `MM` two-digit month, `MMM` short month name, `MMMM` full month name, `dd` two-digit day, `do` day with an English ordinal (1st, 2nd, 3rd, 4th, 11th, 22nd), `E` or `EEE` short weekday name, `EEEE` full weekday name. Anything else in the string (commas, spaces, hyphens, slashes) is copied as written.

A format with a slash, as in `EEE, MM/dd/yyyy` above, also has a cost: LogSeq reads `/` in a page title as a namespace separator, so each link makes namespace parent pages appear, such as `Tue, 09` and `Tue, 09/01`. That is the graph's own format, and the links stay correct. Mention it to the user if they ask why such pages exist. A link written in the wrong format makes a stub page, which the user has to delete by hand, because these tools cannot delete pages.

## Reading the Period: Query First, Files Only After a Failure

Build a weekly summary from `logseq_explore_timeline`, and a monthly or yearly one from the pages below it ("Which Level Reads What") with the query's roll-up, after loading the tools and calling `logseq_get_graph` (Step 0 of the sub-skill). A journal file is a fallback for a tool call that has actually failed: you made the call and it returned an error, or the server wouldn't connect. These are not failures: the tool is deferred and needs a search to load, a search took a call, or files looked easier. Load the tool.

One read is allowed besides the query: the single `:journal/page-title-format` key in `<graph>/logseq/config.edn`, for the day-link format (see "Journal Day Links"). It is a config file, not a journal, and it can come after the period query. It is not a licence to open `journals/` or `pages/`.

If a call did fail:

- **Say so.** Put the error in the gist, write `summary-source:: files; <the error>` where the roll-up line goes, and pass `--allow-files` to the gate.
- **Read each file of the period whole, oldest first.** Don't truncate with `head`, `head -c`, `cut` or `tail`. The end of a day is where meeting outcomes and hand-offs sit, and a cut file loses them without a sign. A file too large for one read is read in line ranges (`sed -n '1,200p'`, then the next range) until its last line.
- **Say what you couldn't read.** A day you skipped or read in part is named in the gist.

## Changed Journals

A period can change after its summary is written. Before you update or check a summary, or read a week's page to build a month or a month's page to build a year, compare its `summary-source::` line with the whole period (the year, the month, or Monday to Friday, or to the line's end date when that is later), not only the line's range: make a counts call: `logseq_explore_timeline` with `start_date`, `end_date`, `include_content: false` and `max_blocks: 0`, which returns the `summary` and `totals` and no entries. `summary.totalDays` and `summary.totalBlocks` are the period's `days` and `blocks` now, nested blocks included. A page with no counts (a `files` line, or no line) can't be compared: say so.

- **Both match:** say nothing about it.
- **Otherwise:** tell the user the page and both numbers in your reply. When `days` and `top` (the first five `summary.topConcepts`) match and the line's `blocks` equals this call's `totals.blocks`, add that it may just be the older count: a server before 2.2.0 counted top-level blocks only, and a child block added since looks the same. If you are reading the page as input, it is a gap ("Filling Gaps"), one you update only after the user agrees, except in that older-count case.

## Updating a Page

An update adds to a page. It does not rewrite it, and a request to update is not a request to reword.

- **Keep every line already on the page word for word**: the gist, `## Signals` and `## Personal`, markers and links included. Don't reword, split, merge, move or drop one.
- **You may add a line**, without asking, for something salient enough to earn one that no line on the page covers. You don't have to add any: what an earlier run left out was usually compressed away, not missed.
- **Propose, don't apply**, a change to a line that the period's notes make wrong, or add to (a later figure or a comparison, say). Look for that before you write: search the period with `logseq_find_blocks` for each line's names, for a later figure or for a goal set earlier in the period. In your reply give the line as it stands, what the block says and the new line, and don't add a second line to the page for it. Change a line only when the user asks.
- **These change without asking:** `## Unresolved` entries, by "Unresolved Items"; the `summary-source::` line; new links on the tags line; a partial-period caveat, which moves to the last day now covered while the period is incomplete and is removed once it is complete; and a "not updated" caveat, added and removed as "Filling Gaps" says (change the caveat only).
- **Over a limit:** merge, shorten or drop only lines this run wrote. If the page still fails the gate, or a new line fits only by changing an old one, leave the old lines, report it and let the user choose. This overrides "Validation" and "Merging Versus Dropping". The steps that wait for the gate ("Coverage", "Signal Sources", the truth pass) then still run for the lines you added.

## Unresolved Items

How to treat `## Unresolved` depends on the page.

**A yearly page** takes its entries from the monthly pages' `## Unresolved`, each once, and keeps the ones it already has. It opens no block, runs no search and drops nothing, and your reply says the entries were not re-checked. **Everything else in this section is for weekly and monthly pages only:**

- **A new page** includes only items that are genuinely still open. Verify current marker state rather than trusting a prior summary's list: items get completed without anyone updating the summary that referenced them, so another page's `## Unresolved` section is a *candidate* list, not an answer. This holds for a period that has ended too: an item closed since stays off, even one that was open at the close or that a page one level down still lists. Don't search for closed items to add, and don't read the days after the period for them.
- **An existing page for a period that has ended**, whether you are updating it or checking it, including one first written part way through, loses only what closed inside the period. A marker shows what a block is now, not when it changed.
  - **Drop** an entry only when an entry of the period says it was done or dropped, or the block is `DONE` or `CANCELED` and the latest `CLOCK` line in its `:LOGBOOK:` ends inside the period. Read a listed block with `logseq_get_block` if the period query did not return it.
  - **Keep** every other entry. `DONE` by itself, or the journal day the block sits on, dates nothing. Don't remove such an entry, and don't advise removing it.
  - **Add** an open item the page misses. A weekly or monthly page also gets an item it misses that was open when the period closed and closed since.
    - Search `"DONE "`, then `"CANCELED "`, with `start_date` and `end_date` the period's first and last days. Keep hits by `marker` and follow `nextCursor` while `hasMore` is true. If you stop, say which days weren't checked.
    - Add a hit only when nothing in the period closed it (the Drop test above), and either its latest `CLOCK` line ends after the period or a later entry says it was done or dropped.
    - Read the later entries with one `logseq_explore_timeline` call over the seven days after the period, first page only. Always say in your reply that you looked at only those seven days. When the result has `hasMore: true` or a warning, name the days not read.
  - **Say** in your reply which closed entries you kept because nothing in the period dates them.
- **An existing page for a period still in progress** treats its own list as candidates too: verify each marker and drop what has closed.

The checks below apply to the list of a period still in progress and to open items you add to a page.

Verify against the graph with `logseq_find_blocks`: `text` is the marker (`"TODO "`, then `"DOING "`, `"NOW "` and `"LATER "`, one call each), `start_date` the first day of the period and `end_date` today. Each hit carries its `marker`, UUID and page. `text` is an unanchored, case-insensitive substring, so a hit can be prose ("know ", "later ", a lowercase "todo ") or a DONE block: keep only hits whose `marker` equals the marker you asked for, and follow `nextCursor` while `hasMore` is true. A journal `grep` is for a failed tool call only (see "Reading the Period").

This call reads marker state only. It doesn't replace the period query and can't tell you what the period held.

**Check past the end of the period before calling anything unresolved.** An item raised on the last Thursday of the period may have been closed the following Monday. The open-items call above ends today, so it already shows what is still open; drop anything it no longer lists. On an existing page, for a DONE you need to see, `logseq_find_blocks` with `text` `"DONE "` over the same dates finds it. A new page needs no such search. A summary that lists closed work as open is worse than one that omits it.

Block UUIDs come from the `logseq_find_blocks` hits above, or from the blocks the period query returned.

Also check whether an item's own text has expired. A TODO reading "token expires in 3 weeks", written five weeks ago, is no longer a pending task — it is a missed deadline. Surface these to the user rather than carrying them forward silently.

## Validation (MANDATORY)

Do not report a summary complete until the gate passes:

```bash
<skill-dir>/scripts/check-terseness.sh <summary path>
```

The granularity is detected from the filename (`Weekly *`, `Monthly *` or `Yearly *`) and the matching budget above is applied. The script reports per-signal word counts, the Signals total, item count, em-dashes, and two-sentence bullets, and exits non-zero on a budget violation. It also checks the `summary-source::` line: a page without the roll-up of a period query fails, and so does one whose range isn't the page's week, month or year. `--allow-files` accepts `summary-source:: files; <error>`, for a run where a tool call failed.

**If it fails, rewrite the offending bullets and re-run.** Do not hand over a failing summary and do not explain away a violation. The legitimate fixes are deleting the explanatory clause (almost always right), merging two signals the source connects, and dropping the least substantial signal. Deleting a hedge is not one of them. This applies when UPDATING a summary as much as when creating one: adding late-period signals to an existing page is where the budget usually breaks, and there only lines this run wrote are rewritten ("Updating a Page").

## Signal Sources (MANDATORY)

Once the page passes the gate, list the blocks behind each bullet under `## Signals`, outside the graph: a file made with `mktemp "${TMPDIR:-/tmp}/summary-sources.XXXXXX"`, or the conversation if you can't write files. One line per signal, in page order: its first words, then the block UUIDs. Give the user the file's path. A weekly signal's blocks are journal blocks; a monthly or yearly signal's are blocks of the pages one level down.

- Copy each UUID from a block a tool returned in this run. Never compose one. Weekly: a journal block dated inside the period; a block on a summary page doesn't count. Monthly and yearly: a block of a page one level down.
- A signal has no support only after a search of the period finds none. Weekly: `logseq_find_blocks` with `text` a distinctive name or word, not the signal's wording, following `nextCursor`. Monthly and yearly: every page below, read whole. If a search or read failed or was cut short, keep the signal and say so.
- An unsupported signal this run wrote: rewrite it to what a block does support or remove it, then re-run the gate. One that was already on the page stays as it was: list it with no UUIDs and name it in your reply as unsupported.
- The page itself doesn't change: no block refs in `## Signals`.
- A page built from journal files after a failed tool call gets no list, since the files give no block UUIDs: keep its signals and say so in your reply.

## Trend Contextualization

Raw signals become narrative when placed against prior periods. Read the previous 2-3 summaries at the same granularity. Where one of them holds the same thread, or the period's source shows how it moved, the signal states that trajectory:

- **Escalating** — a minor concern is now critical: "Technical debt now blocking delivery" against a prior "considering a refactor"
- **Trend change** — direction shifted: "Velocity improving, reversing last month's misses" against a prior "multiple sprint misses"
- **First occurrence** — the source says it is the first, or that it just started: "**Unusual:** First customer escalation in six months". Something missing from the few summaries you read is not thereby new
- **Continuing** — persistent across periods: "Hiring still stalled - third period waiting on approvals"

State the delta in the signal text: "vendor estimate tripled since scoping last month" carries information that "vendor estimate is high" does not. Where neither a prior summary nor the source shows one, state the fact alone. No trajectory is better than an invented one.

## Example: Before and After

**BEFORE** — verbose, theme scaffolding, no salience:

```markdown
- ## Key Accomplishments
	- ### Leadership & People
		- Completed [[Alice]] promotion package to Senior Engineer
		- Finalized team restructuring with [[Manager Name]]
	- ### Budget & Operations
		- Finalized [[Team Name]] [[budget]] for next quarter
		- Completed [[Team Name]] vendor requisition form
	- ### Projects & Initiatives
		- Delivered architecture presentation for [[Project Name]]
		- Shipped feature X to production
- ## Risks & Watch Items
	- [[Project X]] friction, third week: [[Person A]] in engineering wants approach A, the PM, [[Person B]], wants B
	- Still need to check in with [[Manager]] to unblock [[Team Name]]; [[Manager]] normally handles this alone
- ## Personal
	- [[Team Member]] shared personal news
```

9 items under 3 theme headers, ~85 words.

**AFTER**, compressed with salience. The day links show LogSeq's default title format (`MMM do, yyyy`) only; write them in the graph's own format ("Journal Day Links"):

```markdown
tags:: [[Weekly Summary]], [[Dec 1st, 2026]], [[Dec 2nd, 2026]], [[Dec 3rd, 2026]]

- **Week**: Mostly execution. [[Project X]] alignment friction persists.
- ## Signals
	- **Win:** [[Alice]] promotion package completed.
	- **Frustration:** [[Project X]] stuck third week; engineering wants A, PM wants B.
	- Completed [[Team Name]] budget and vendor paperwork.
	- Shipped feature X to production.
	- **Unusual:** Check-in still owed to unblock [[Team Name]]; [[Manager]] normally handles this alone.
- ## Unresolved
	- ((abc123de-f456-7890-abcd-ef1234567890))
- ## Personal
	- [[Team Member]] shared personal news
```

5 signals (from 8 work items), 42 words (within the 150 weekly budget), no scaffolding.

**What the compression did**: removed theme headers; added emotional markers; abstracted "budget form + vendor form" into "budget and vendor paperwork"; added a gist; kept the reconstruction cue ("engineering wants A, PM wants B") while dropping the two names; reduced links to only the significant ones. Every claim in AFTER is one BEFORE already holds, "third week" and "normally handles this alone" included, and the check-in that hasn't happened is still owed.
