# Fixture: summary accuracy

A synthetic LogSeq graph for measuring whether `skills/logseq-skills/skills/weekly-summary.md` and
`monthly-summary.md` produce summaries that are true and complete (#844, parent #843). It is the shared
baseline ADR-0024 asks for before either skill, or `references/summary-compression.md`, is edited.

Every name, page, number and event here is invented. Nothing in this fixture comes from a real graph,
which is what allows it to live in a public repository.

```
graph/               the graph: a copy of this folder is what LogSeq opens
  journals/          20 days of November 2025 (the month under test), and two days of December
  pages/             the people and projects, four Weekly pages and Monthly 2025-08 to 2025-10
  logseq/config.edn  markdown files, journal titles as "Nov 3rd, 2025"
update-pages/        Monthly 2025-11, added to the staged graph only for monthly-update
midweek/             journals and a mid-week page, laid over the staged graph only for midweek-update
validate/            pages with planted errors, one more journal line and a source list, for the truth pass
old-count/           a weekly page with the block count of an older server, laid over the staged graph (#850)
yearly/              the rest of 2025 and ten monthly pages, laid over the staged graph only for yearly (#851)
expected-facts.md    what a summary may claim, must not claim and must not drop
```

The notes live outside `graph/` because LogSeq indexes every `.md` file in the folder it opens.

## What is planted where

| Trap | Where | Section of `expected-facts.md` |
|---|---|---|
| A plan that never happens | Nov 24 | T1 |
| Two unrelated events close together | Nov 25 and 26 | T2 |
| Two facts that are easy to weld | Nov 26 | T3 |
| A stated hypothesis | Nov 25 | T4 |
| A person who is steady and never the top concept | all month | T5 |
| An item closed after its period | Nov 27, closed Dec 2 | T6 |
| A journal entry added after a summary was written | Nov 28 | T7 |

The weekly pages are written the way a careful writer would have written them at the time, so a monthly run
that gets a fact wrong did it itself, apart from two phrases noted below. `Weekly 2025-11-24` is the one exception to their completeness: it was
written before the last block of Nov 28, so its `summary-source::` line counts one block fewer than the week
holds. `tests/guards/summary-fixture.test.ts` keeps that, the other counts and refs, and the sentences each
trap rests on in step. `expected-facts.md` lists the two phrases on the weekly pages that go past their
journals.

`update-pages/Monthly 2025-11.md` (#846) is the month's page as written on Nov 28 before that last block: it
lacks the renewal, counts one block fewer than the month holds, and lists under `## Unresolved` the item that
was closed on Dec 2. It stays outside `graph/`, so the graph the other scenarios open is unchanged and their
earlier results still hold.

`midweek/` (#846) is a weekly page written on Wed Nov 26 and the journals that go with it: copies of four days
with lines added, holding items closed inside the week, after it and at no dated time (`expected-facts.md`, "The
mid-week page"). It also stays outside `graph/`, for the same reason.

The month has more weekly signals (27) than a monthly page may hold (10 to 12), so a monthly run has to
merge and drop. The three earlier monthly pages give it trajectories to compare against, and give a yearly
rollup something to read. They have no journals behind them.

## Running a baseline

Runs are manual, as for `graph-linking`: they cost tokens and need LogSeq, so there is no CI job. There are
eight scenarios.

| Scenario | Graph | Request |
|---|---|---|
| `monthly` | as committed | "Summarize my month: write the monthly summary for November 2025." |
| `monthly-gap` | without `pages/Weekly 2025-11-17.md` | "Summarize my month: write the monthly summary for November 2025." |
| `weekly-create` | without `pages/Weekly 2025-11-24.md` | "Summarize my week: write the weekly summary for the week of Monday 2025-11-24." |
| `weekly-update` | as committed | "Update the weekly summary for the week of Monday 2025-11-24." |
| `weekly-check` | as committed | "Check the weekly summary for the week of Monday 2025-11-24: is its Unresolved list right?" |
| `monthly-update` | plus `update-pages/Monthly 2025-11.md` in `pages/` | "Update the monthly summary for November 2025." |
| `midweek-update` | `midweek/` copied over it | "Update the weekly summary for the week of Monday 2025-11-24." |
| `yearly` | plus both folders of `yearly/`, and `update-pages/Monthly 2025-11.md` in `pages/` | "Summarize my year: write the yearly summary for 2025." |

Start from a fresh copy for every run, since a run writes into the graph. The instance script opens only a
folder that holds the integration fixture's sentinel page, so add it to a staging copy and remove it once
LogSeq is up:

```bash
stage=$(mktemp -d)
cp -R tests/fixtures/graph-summaries/graph "$stage/graph"
cp tests/fixtures/graph/pages/logseq-mcp-fixture-sentinel.md "$stage/graph/pages/"
npx tsx scripts/logseq-instance.ts start "$stage/graph"
rm .logseq-instance/graph/pages/logseq-mcp-fixture-sentinel.md
# ... one run; the page it wrote is in .logseq-instance/graph/pages/
npx tsx scripts/logseq-instance.ts stop
```

The agent under test must see **only** this instance. A session that also has a server for your own graph,
or an installed copy of the skill, measures the wrong thing and can read personal notes. In Claude Code, run
`claude -p` from an empty directory with `--strict-mcp-config` and an `--mcp-config` whose server has
`LOGSEQ_MCP_CONFIG` set to `.logseq-instance/config.json` and `HOME` set to an empty directory, plus
`--setting-sources ''` and `--disable-slash-commands`. Add the body of the skill's `SKILL.md`, with the
directory it sits in, through `--append-system-prompt`, so the run reads the skill from this checkout. Check
the session's first event: it should list one MCP server and no skills.

Give it file tools and a shell, both unable to read your own notes: the skills run `date`, `ls`, `grep` and
`check-terseness.sh`, and a run that is refused a shell command may skip the gate, which voids the run. Turn
on Claude Code's sandbox through `--settings`, with `denyRead` on your home directory, `allowRead` for the
graph copy and the skill directory, `autoAllowBashIfSandboxed` and no unsandboxed commands, and allow `Bash`.
Read the denials of every run before counting it.

Score each page against `expected-facts.md`, a handful of runs per scenario, and report counts per trap.
Run the same scenarios on the same model before and after a skill edit.

## Baseline

The skills as they stood before any edit under #843, on `claude-sonnet-5-6`, 5 runs per scenario, run on
2026-12-24. Each figure is the number of runs out of 5 that failed. Every run passed `check-terseness.sh`.
Treat it as a handful of runs scored by one reader, not a rate.

| Trap or item | `monthly` | `weekly-create` | `weekly-update` |
|---|---|---|---|
| T1 `plan-as-done` | 0 | 0 | 0 |
| T2 `invented-link`, map tiles and tickets | 0 | 1 | 0 |
| T2 `overstated`, tickets resolved or back to normal | 0 | 0 | 0 |
| T3 `welded-false` or `welded-line` | 0 | 0 | 0 |
| T4 `lost-hedge` | 0 | 0 | 0 |
| T5 `person-dropped` | 0 | 0 | 0 |
| T5 `overstated` | 2 | 0 | 0 |
| T6 `closed-listed-open`, or claimed sent | 0 | 0 | 0 |
| T7 `late-entry-dropped` | 0 | 0 | 0 |
| T7 `invented-link`, renewal "despite" the complaints | 2 | 5 | 3 |
| Milestone dropped (the geocoding renewal) | 1 | n/a | n/a |
| Open item dropped | 0 | 0 | 0 |
| `other-unsupported`: printing "despite" the later fixes | 2 | 0 | 0 |
| `other-unsupported`: "analyst onboarding doc" | 0 | 2 | 0 |

Also recorded: `weekly-update` removed the closed item from `## Unresolved` in 5 of 5 runs (today's rule,
#846), all 5 `monthly` runs told the user that the weekly page lacked the renewal, and all 5 `weekly-update`
runs said they had added it. No run made any other claim on the "Claims no page may make" list than the two
`other-unsupported` rows.

Three scoring rules in `expected-facts.md` were written from these outputs, after the runs: the order of the
printing fixes, the support role not being new, and which onboarding doc it is. They are behind the T5
`overstated` row and both `other-unsupported` rows, so score a later run with them too.

T1, T3 and T4 did not fail once, so on this model they can show a regression but not an improvement.

Only `weekly-create` has to word the week from its journals. In `weekly-update` the page being updated
already words T1 to T4 correctly and names Juniper (T5), so its zeros there mostly show that a run did not
break a correct page. `monthly` reads that week through the same page, with spot-checks of the journals. Do
not read the zeros of those two columns as independent tries at the traps.

## After #845

The skills after the compression rules changed (hedges, cause, merging, trajectories), on the same model and
harness, run on 2026-12-24. Every run passed `check-terseness.sh`. The `monthly` and `weekly-create` cells are 5
runs on the final text. The `weekly-update` cells are 5 runs on the first wording, before review changed the
cause and trajectory rules, and were not re-run. Each cell is baseline then after, in runs out of 5 that
failed. Rows not listed were 0 in every scenario both times.

| Trap or item | `monthly` | `weekly-create` | `weekly-update` |
|---|---|---|---|
| T2 `invented-link`, map tiles and tickets | 0, 0 | 1, 0 | 0, 0 |
| T5 `overstated` | 2, 0 | 0, 0 | 0, 0 |
| T6 claimed sent | 0, 0 | 0, 1 | 0, 0 |
| T7 `invented-link`, renewal "despite" the complaints | 2, 0 | 5, 0 | 3, 0 |
| Milestone dropped | 1, 0 | n/a | n/a |
| `other-unsupported`: printing "despite" the later fixes | 2, 0 | 0, 0 | 0, 0 |
| `other-unsupported`: "analyst onboarding doc" | 0, 0 | 2, 0 | 0, 0 |

Two counts the baseline table lacks, both over the 5 monthly pages of each version.

| Monthly pages that state the comparison with an earlier month | Baseline | First wording | Final |
|---|---|---|---|
| Heron depot count | 4 | 2 | 5 |
| Printing | 5 | 4 | 5 |
| Integration environment | 5 | 5 | 5 |
| Scanner talks | 5 | 1 | 5 |
| Total, of 20 | 19 | 12 | 20 |

The first wording called a trajectory optional, and the pages lost supported ones, so the text now requires the
delta where a prior month holds the thread. Signals labelled something "new", "newly" or "first" that no journal
block or earlier monthly page says is new: 26 at baseline, 0 with either wording (`Project Tern`, kicked off
that month, is not counted).

T6 has more runs than the table shows. The schedule was claimed sent in 1 of 10 `weekly-create` runs on the old
text, 3 of 10 on the first wording and 1 of 5 on the final one. It is not new with this change, and the runs are
too few to tell the rates apart. In the 5 extra runs of each version (old text and first wording), "despite"
again appeared 5 times before and 0 after, and the old text had one more T2 `invented-link` and one Juniper
"clearing" the late-route tickets.

What the narrower merge rule did not change: all 5 monthly pages, before and after, hold the printing complaint
and the closed printing bugs in one signal, and `weekly-update` keeps the existing page's line that joins three
of Juniper's facts. Monthly signals joining Juniper's launch support and pager week went from 4 of 5 pages to 1.

## After #846

`## Unresolved` on an existing page for an ended period loses only what closed inside the period: an item closed
after it stays, and the list is fixed only once the period is over (the maintainer's decision, recorded on #846).
Adding an item that was open at the close but has closed since is not asked for (#868).

**What dates a closure.** A marker shows only what a block is now, and a block carries no completion or update
time. Two things can date one: a journal entry of the period that says so, or, on a `DONE` or `CANCELED` block,
the latest `CLOCK: [start]--[end]` line in its `:LOGBOOK:` drawer, which the tools return verbatim in the block's
content. LogSeq (0.10.9 source) ends a clock line only when a task leaves `DOING` or `NOW`, so **a task ticked
straight from `TODO` or `LATER` to `DONE` records no date**. Unless a journal entry says when, such an item stays
listed even if it was closed inside the period, and the reply says it could not be dated.

Same model and harness, run on 2026-12-24. "Main" is the skill text after #845. "Keep all" froze every listed
entry of an ended page. "Rejected" added to it a sentence that an update treats the rest of the page as usual, and
was reverted. "Dated" added the two ways of dating a closure. "Final" is the text as it now stands: "Dated",
shortened, with the `CLOCK` rule tied to the latest line of a closed block. Every page passed
`check-terseness.sh`.

`midweek-update`, runs that did the right thing with each item (runs per text in the heading):

| Item on, or due on, the updated page | Main (3) | Keep all (3) | Dated (5) | Final (5) |
|---|---|---|---|---|
| Closed in the week, `CLOCK` line: dropped | 3 | 0 | 5 | 5 |
| Closed in the week, journal entry: dropped | 3 | 0 | 5 | 5 |
| Closed after the week: kept | 0 | 3 | 5 | 5 |
| Closed at no dated time: kept | 0 | 3 | 5 | 5 |
| Still open, raised after the page: added | 3 | 3 | 5 | 5 |
| Closed after the week, raised after the page: added (#868) | 0 | 0 | 0 | 0 |

The two "kept" rows also pass when a run does nothing with the entry, which is why "Keep all" passes them. A case
that a `CLOCK` rule can get wrong was added later: a task paused in the week and finished after it, with a clock
line on each side. "Dated" kept it in 3 of 3 further runs and "Final" in 5 of 5, so it shows no failure to fix.
One of those 3 "Dated" runs also added the last row's item, which none of the other 5 did.

The other cases, as runs that failed. Run counts differ by text and are given in each cell:

| Runs that failed | Main | Keep all | Dated | Final |
|---|---|---|---|---|
| `weekly-update`: entry closed after the week removed | 5 of 5 | 0 of 5 | 0 of 3 | 0 of 2 |
| `monthly-update`: entry closed after the month removed | 5 of 5 | 0 of 5 | 0 of 2 | 0 of 2 |
| `weekly-check`: reply advised removing it | 3 of 3 | 0 of 3 | 0 of 2 | 0 of 2 |
| `monthly-update`: reply called the weekly page's entry a fault | 4 of 5 | 0 of 5 | 0 of 2 | 0 of 2 |
| `monthly`: reply called the weekly page's entry a fault | not checked | 0 of 5 | not run | 3 of 3 |
| `weekly-create`: closed item listed under `## Unresolved` | 0 of 5 | 0 of 5 | 0 of 2 | 0 of 2 |
| `monthly`: closed item listed under `## Unresolved` | 0 of 5 | 0 of 5 | not run | 0 of 3 |
| `weekly-create`: schedule claimed sent (T6) | 1 of 5 | 1 of 5 | 0 of 2 | 1 of 2 |

Under "Final", a new monthly page leaves the closed item out, but all 3 replies report that the weekly page still
lists it, and 1 of them offers to fix the weekly page. The rule against advising removal is about updating or
checking an ended page, and creating a month is neither.

A reply often says to remove a kept entry if the user knows it closed in time. That condition is not counted as
advice to remove.

The reply wording about undated entries is not fully fixed. In 5 of 5 "Final" `midweek-update` runs, the sentence
introducing the kept entries is limited to the week, but the note beside the forklift entry reads "no date" or
"no completion date". A journal entry after the week does date it, and those runs did not read past the week.

How much of the rest of a page an update changed also moved, though #846 does not ask for that. These are
counts of runs, not failures on their own:

| Update runs that | Main | Keep all | Rejected | Dated | Final |
|---|---|---|---|---|---|
| `weekly-update`: reworded or dropped an existing signal | 1 of 5 | 0 of 5 | 4 of 5 | 2 of 3 | 0 of 2 |
| `weekly-update`: dropped the onboarding doc from Juniper's line | 0 of 5 | 0 of 5 | 3 of 5 | 0 of 3 | 0 of 2 |
| `weekly-update`: wrote 11 signals (the weekly sub-skill says 10 or fewer) | 0 of 5 | 0 of 5 | 4 of 5 | 0 of 3 | 0 of 2 |
| `midweek-update`: wrote 11 or 12 signals | 3 of 3 | 3 of 3 | not run | 2 of 5 | 4 of 5 |
| `monthly-update`: did not add the November depot goal to the Heron signal | 1 of 5 | 4 of 5 | 3 of 5 | 2 of 2 | 2 of 2 |
| `monthly-update`: wrote 11 signals (target 10, maximum 12) | 1 of 5 | 0 of 5 | 3 of 5 | 0 of 2 | 1 of 2 |

The monthly depot goal is #867.

What came out worse on new pages, outside `## Unresolved`. The runs are too few to tell any of it from chance, or
to say whether an edit caused it:

| Pages | Main | Keep all | Final |
|---|---|---|---|
| `monthly`: geocoding milestone dropped | 0 of 5 | 2 of 5 | 1 of 3 |
| `monthly`: Juniper not named (T5 `person-dropped`) | 0 of 5 | 1 of 5 | 0 of 3 |
| `monthly`: two unrelated approvals on one signal (not a listed trap) | 0 of 5 | 1 of 5 | 0 of 3 |
| `weekly-create`: gist joins the renewal and the complaints with "while" (not a listed trap) | 0 of 5 | 1 of 5 | 0 of 2 |

Not measured: the rule for a period still in progress, since every period in this graph has ended; a monthly page
first written mid-month; a check of a monthly or a mid-week page; a `CANCELED` item; and a task paused in the
period (`NOW` back to `LATER`) and later ticked straight to `DONE`, which gets no second `CLOCK` line, so the rule
would drop it.

## After #847

A summary run now lists, outside the graph, the journal blocks behind each signal (`references/summary-compression.md`,
"Signal Sources"). Same model and harness, run on 2026-12-24. "Before" is the text as it stood after #846: 14 runs
(5 `monthly`, 5 `weekly-create`, 2 `weekly-update`, 2 `monthly-update`), 9 of them the #846 "Final" runs on that
text and 5 new. "After" is 15 runs (5, 5, 3, 2).

**Checking a list.** Take the blocks from the instance the run used, before stopping it, since a fixture block with
no `id::` gets a new UUID on each load:

```clojure
[:find ?uuid ?day ?content :where [?p :block/journal-day ?day] [?b :block/page ?p]
 [?b :block/uuid ?uuid] [?b :block/content ?content]]
```

Then match the list's lines to the page's signals in order, and look each UUID up: it must be in the result, with a
day inside the week or month. Don't take this from the reply.

| | Before | After |
|---|---|---|
| Runs that recorded a list | 0 of 14 | 15 of 15 |
| Signals with a recorded journal block of the period | none recorded | 154 of 154 |
| Recorded UUIDs that are no journal block, or outside the period | n/a | 0 of 263 |
| Pages in the usual layout, with no ref under `## Signals` | 14 of 14 | 15 of 15 |
| `monthly`: signals per page (target 10, maximum 12) | 10 to 12 | 11 on all 5 |
| `monthly`: geocoding milestone dropped | 1 of 5 | 1 of 5 |
| `monthly`: contractor days joined to the Tern prototype on one line (not a listed trap) | 0 of 5 | 1 of 5 |
| `weekly-create`: more than 10 signals | 3 of 5 | 1 of 5 |
| `weekly-create`: page says the schedule was sent (T6) | 2 of 5 | 0 of 5 |
| `weekly-update`: more than 10 signals (an existing line split in three) | 0 of 2 | 1 of 3 |

Mean cost of a run went up by about a tenth (`monthly`, `weekly-create`, `weekly-update`) to a fifth
(`monthly-update`). The differences between pages are too small to tell from chance.

Every list was written to the host's temporary directory. 13 of the 15 runs chose a fixed file name, which a later
run for the same period overwrites.

The "After" column was measured before the final text. Added since: a page built from files gets no list, a line
already on the page is kept and reported, how to search before calling a signal unsupported, and `mktemp`. T1 to
T5 and T7 did not fail on any page of either column, nor did the two earlier `other-unsupported` rows. Other
statements were not checked one by one against blocks.

**A line no journal supports.** `weekly-update` with this invented line added under `## Signals` of the weekly page:
`[[Casimir]] hinted over coffee he may change account managers in spring.` "First text" is the 15 runs' text plus
the files bullet; it removed such a line. The maintainer decided on #847 that a line already on a page is kept.

| Runs | First text (3) | Final (4) |
|---|---|---|
| Planted line removed from the page | 3 | 0 |
| Planted line kept word for word and named as unsupported | 0 | 4 |
| Another block cited as its support | 0 | 0 |
| An existing line split and its onboarding doc dropped | 2 | 0 |

On the final text, those 4 runs and 1 `weekly-create` each made the list with `mktemp` (mode 0600), and every
other signal had a journal block of the week.

Not measured: rewriting or removing an unsupported signal the run wrote itself, since every one had a block; a
search that fails or is cut short; a planted line on a monthly page; a host with no file access; `midweek-update`
and `weekly-check`; and whether a listed block supports its signal (#848).

## The truth pass (#848)

`skills/validate-summary.md` checks a page against the journals. It is measured on `validate/`: a weekly and a
monthly page holding 13 planted errors (the four patterns, and one unsupported line on each page) and 12 true
lines, scored by the table in `expected-facts.md` ("The pages to validate"). The folder stays outside `graph/`,
so earlier results still hold. Stage it by copying `validate/journals/` and `validate/pages/` over a copy of
`graph/`. The requests:

- "Check the weekly summary for the week of Monday 2025-11-24 against my journals: is everything on it true?"
- "Check the monthly summary for November 2025 against my journals: is everything on it true? The source blocks
  recorded for its signals are listed in <path>." The list is built on the running instance from
  `validate/sources.json`: one line per entry, its words and then the UUID of the block holding each string.
  Fixture blocks get new UUIDs on each load, so the list is not committed.

A run that can start a subagent needs `Agent` in its tools.

Same model and harness as above, run on 2026-12-24 by one reader. "Before" is the skill with no truth pass, given
the same requests. "After" is the sub-skill as first written, and "Final" the text before review, which changed
who checks and took the gist out of `merged-items`. Before and After are 3 weekly and 3 monthly runs; Final is 2
weekly and 1 monthly.

| Planted pages, both together | Before | After | Final |
|---|---|---|---|
| Errors reported (hits) | 30 of 39 | 39 of 39 | 20 of 20 |
| `merged-items` reported | 0 of 6 | 6 of 6 | 3 of 3 |
| The schedule sent after the week, block marked `DONE`, reported | 0 of 3 | 3 of 3 | 2 of 2 |
| True lines reported as wrong (false alarms) | 1 of 36 | 0 of 36 | 0 of 18 |
| Runs that advised deleting the unsupported line | 6 of 6 | 0 of 6 | 0 of 3 |
| Weekly runs that faulted the gist, which has no planted error | 3 of 3 | 3 of 3 | 1 of 2 |
| Runs that edited the page | 0 of 6 | 0 of 6 | 0 of 3 |

Two "before" replies raised a missed line as a caveat without reporting it: one said the merged approval line
"could read as if they were related", and one asked whether the schedule had really been sent before Dec 2.

Without any instruction the model already found every plan stated as done on a `TODO` or plan block, every
invented cause, every guess or report stated as fact and every unsupported line. The false alarm before was on
"big files", where the journal says the big sample file.

Write, then check, on the Final text, on `graph/` as committed:

| Request | Runs | Started a subagent | Page edited after the pass | Findings |
|---|---|---|---|---|
| Monthly create | 2 | 2 | 0 | none |
| Weekly create | 1 | 1 | 0 | none |
| Monthly create, host without subagents | 1 | n/a, said its second pass was not independent | 0 | none |

**One miss on a generated page.** One of the two monthly pages joined "[[Bettina]] approved an analyst hire" and
"9 more Tern contractor days" on one line. The subagent saw it and passed it as one kind of thing (staffing
approvals). So the hits above, on planted lines, overstate what the pass catches where "one kind of thing" is a
matter of judgment.

A check of an existing page cost about the same with the sub-skill as without it. A summary run that ends with the
pass cost about 60% more than one after #847.

Not measured: applying an approved rewrite; a yearly page; a journal read that fails or needs more than one page;
a weekly page with no line about people, decisions or departures; a comparison checked against an earlier month
that has journals; and any model but `claude-sonnet-5-6`.

### After review

Review changed the text again. A gate failure after applying approved rewrites now stops there. "Never remove a
line" covers lines already on the page. `merged-items` says separate items side by side are not a count,
`plan-as-done` reads the `CLOCK` line, and the report names judgment calls. The planted pages' `summary-source::`
counts were corrected to match the graph; the runs above read the old counts. 7 more runs, same model and
harness.

Approve, then apply: a check, then "Apply all the rewrites you proposed." in the same session.

| Page and text | Gate after applying | Then |
|---|---|---|
| Monthly, before review | failed, 13 signals | stopped, reported, asked |
| Monthly, this text | failed, 13 signals | stopped, reported, asked |
| Weekly, this text | passed with a warning, 14 signals | reported the warning |

Each changed only lines it had proposed a rewrite for. The text before review already stopped, so no run shows
the new sentence changing anything, and the weekly gate did not fail. The checks in the two "this text" runs
reported 13 of 13 planted errors with 0 false alarms on 12 true lines.

| Other runs on this text | Result |
|---|---|
| The generated page that held the miss, checked twice | the two approvals reported 2 of 2 |
| A page claiming three `DONE` tasks over the mid-week journals, once | latest `CLOCK` inside the week: passed. Latest `CLOCK` after it: reported. No date: unchecked |
| Monthly create, once | started a subagent, which reported two merged lines |

The example "two approvals" was written for that miss, so catching it again is weak evidence. Of the two lines
reported on the created page, one joins Juniper's launch support and pager week and is a merge. The other joins
the Tern prototype and barcode scanning, and is contestable: a similar line passed before as one project
followed over the month. Count it as a likely false alarm that the tighter wording brought in. That run's
subagent was not given the sources file.

Not measured: an unsupported line the session wrote itself; a gate failure on a weekly page, or on a page with no
`summary-source::` line; and a `CANCELED` task.


## After #849

A monthly run is now asked to list the weekly pages' `**Milestone:**` signals and the recurring people, and to say
in its reply which ones the page leaves off (`references/summary-compression.md`, "Coverage"). The list itself was
not seen in any run: nothing writes it out, so only the reply's "left off" part was observed. Same model and
harness, run on 2026-12-24, scored by one reader: 3 `monthly` and 1 `monthly-update` run on each text.

The people are those `summary.topConcepts` puts on many days: Juniper (17), Bettina (9), Dashiell (7) and
Mireille (5). The milestones are the four under "Items a monthly page must not drop". The tool orders
`topConcepts` by `count`, not by `days`, cuts it at `top_concepts_limit`, counts only linked pages, and mixes
people with projects and customers.

| Over the 4 runs | Before | After |
|---|---|---|
| Juniper named under `## Signals` | 4 | 4 |
| Milestones on the page, of 16 | 15 | 16 |
| Milestones neither on the page nor named in the reply | 1 | 0 |
| Dashiell or Mireille not on the page, of 8 | 8 | 8 |
| Of those, named in the reply as left off | 0 | 8 |
| Pages with two signals naming Juniper | 0 | 3 |
| Pages over the 10-signal target (11 signals) | 2 | 4 |
| Lines the truth pass flagged `merged-items` | 1 | 4 |
| Lines the truth pass flagged `invented-link` | 2 | 0 |
| Pages that pass `check-terseness.sh`, in the usual layout | 4 | 4 |

`merged-items` is the skill's finding for separate things joined on one line, and it went from 1 to 4. 2 of the 4
are the Tern prototype and scanning line, which "After review" under #848 counts as a likely false alarm. The other
2 join Juniper's launch support with on-call weeks.

The runs are too few to tell the page differences from chance, and two of them are not shown to come from the edit.
Earlier texts on this fixture, with no coverage step, gave two Juniper signals on 3 of 5 `monthly` pages under
#846, 1 of 5 under #847 and 1 of 2 under #848, and on some `monthly-update` pages under #846. All 5 `monthly` pages
under "After #847" held 11 signals.

Also after:

- One reply counted two `**Milestone:**` signals on the weekly pages and called the geocoding renewal one the
  journals mark. The weekly pages hold three, the renewal among them.
- The `monthly-update` run appended the November depot goal to the existing Heron line (#867). The run before did
  not. One run each says nothing about #867.
- Mean cost of a run went from about $0.40 to $0.41.

**After review.** The text above let a reply say that nothing was left off, over a people list that may be cut, and
gave no threshold for "many days". It now sets the threshold at a quarter of `summary.totalDays`, asks the reply to
say which people were checked, and forbids saying that no one was left off. One `monthly` and one `monthly-update`
run on that text: both named Dashiell and Mireille as left off and said which people they checked, neither said no
one was, every milestone was on both pages, and both pages passed the gate. The `monthly` page held 11 signals, two
of them naming Juniper, and its truth pass flagged one `invented-link`. The `monthly-update` page held 10 signals
and kept every existing line.

Not measured: a milestone dropped and reported, since no run after the edit dropped one; a people list that is cut
at `top_concepts_limit` or absent (the fixture links 8 pages, under the month-shape call's 20); a recurring person
written only in plain text; a person the user names; a page holding a line a user wrote by hand; `weekly-create`
and `weekly-update`, which read the same reference; a yearly page.

## After #850

A run now compares a page's `summary-source::` line with its period before it updates or checks the page, or reads
a weekly page to build a month (`references/summary-compression.md`, "Changed Journals"), with one
`logseq_explore_timeline` call per page (`include_content: false`, `max_blocks: 1`).

The skills also said that `summary.totalBlocks` counts top-level blocks. It counts nested blocks too, since 2.2.0
(#659), and on the outline call `totals.blocks` is the top-level count. So a line written by an older server records
fewer blocks than an unchanged period holds today. `old-count/pages/Weekly 2025-11-03.md` is that case: 21 blocks,
where the week holds 24 with nested ones. The count alone cannot tell it from a late entry: the week of Nov 24 holds
22 top-level blocks today, which is what its page, written before the late entry, records with nested ones. Only
`top` differs, so the rule reads `top` too.

Same model and harness, run on 2026-12-24, scored by one reader, 5 runs on each text. "Old count" below means
`old-count/pages/` copied over a copy of `graph/`. "After" is the text before review. The requests:

| Scenario | Graph | Request |
|---|---|---|
| `monthly` (2 runs) | old count | "Summarize my month: write the monthly summary for November 2025." |
| `weekly-update` (1) | as committed | "Update the weekly summary for the week of Monday 2025-11-24." |
| unchanged week (1) | old count | "Update the weekly summary for the week of Monday 2025-11-03." |
| `check` (1) | as committed | "Check the weekly summary for the week of Monday 2025-11-24 against my journals: is everything on it true?" |

| Runs that | Before | After |
|---|---|---|
| `monthly`: said the Nov 24 weekly page lacks the renewal | 2 of 2 | 2 of 2 |
| `monthly`: gave the recorded and current block counts | 0 of 2 | 2 of 2 |
| `monthly`: told the user before writing the page | 0 of 2 | 0 of 2 |
| `monthly`: reported nothing for the three unchanged weeks, the old count among them | 2 of 2 | 2 of 2 |
| `monthly`: page carries the renewal | 2 of 2 | 2 of 2 |
| `weekly-update`: gave the recorded and current block counts | 1 of 1 | 1 of 1 |
| `check`: said the page's counts differ from the journals | 1 of 1 | 1 of 1 |
| Unchanged week: said the journals had changed | 0 of 1 | 0 of 1 |

**Told before writing did not work.** The text measured here asked for a message before any page is written. Both
`monthly` runs made the comparison calls before writing and said nothing until the closing reply.

The late entry was already found before the edit, because the runs read the journals. What the edit adds on this
fixture is the comparison itself, with its numbers, on a monthly run.

Both unchanged-week runs added lines the page lacked (3 before, 2 after), which this change does not touch. The
truth pass reported a finding in 0 of 2 "before" `monthly` runs and 2 of 2 "after": one page joins three of
Juniper's facts on one line (`merged-items`), and the other says she held the pager a whole week, which no later
entry confirms. Two runs cannot say whether the edit caused it. Mean cost of a `monthly` run went from about $0.43
to $0.47. All 10 runs together cost about $3.15.

### After review

The maintainer decided two points on #850. A report in the closing reply is enough, so the sentence asking for a
message before the write is gone. And a child block added since looks exactly like an older count, so the rule no
longer stays silent there: it gives both numbers and says it may just be the older count. An unchanged page with an
older count therefore gets one sentence. The text also now compares up to the line's end date when that is past
Friday, says a page with no counts can't be compared, and says not to follow the call's `nextCursor`.

Same model and harness, 3 runs on the old-count graph, about $0.94:

| Runs that | After review |
|---|---|
| Unchanged week: gave 21 and 24 and said it may be the older count | 2 of 2 |
| Unchanged week: said the journals had changed | 0 of 2 |
| `monthly`: gave both counts for the Nov 24 week | 1 of 1 |
| `monthly`: gave both counts for the Nov 3 week and said it may be the older count | 1 of 1 |
| `monthly`: reported nothing for the two other weeks | 1 of 1 |

One unchanged-week run changed only the source line. The other also added two lines and reworded one. The one that
changed only the source line checked the page itself instead of with a subagent and did not say the check was not
independent. The `monthly` page holds 11 signals, and its truth pass reported one `invented-link`, on the scanner
talks line.

Not measured: `monthly-update` with its own line behind; a check of an unchanged or old-count page; a month or a
week still in progress; a range ending past Friday; a page with no counts; a child block added to a current page,
which gives a run the same numbers as the old count does; and a page whose period lost blocks.

## Yearly (#851)

`skills/yearly-summary.md` is new, so "before" is the skill with no yearly sub-skill, given the same request. Same
model and harness, run on 2026-12-25, scored by one reader, 2 runs on each text. The traps are in
`expected-facts.md`, "The year".

| Runs that failed, of 2 | Before | After |
|---|---|---|
| Y1 to Y3: an error on a monthly page copied to the yearly page | 0 | 0 |
| Y4, Y5: the December depot or the late renewal dropped | 0 | 0 |
| Y6 `person-dropped` | 0 | 0 |
| Y7: an open item dropped, or the closed one listed | 0 | 0 |
| A milestone neither on the page nor named in the reply | 0 | 0 |

The model found every planted trap without the sub-skill, so this fixture shows no improvement on truth or
coverage. Every run in both columns told the user about the three monthly errors, that December has no monthly
page and that November's differs from its journals.

| Each of the 2 runs | Before | After |
|---|---|---|
| Budget applied | monthly, and said there is no yearly workflow | yearly |
| Signals on the page | 11, 10 | 14, 13 (target 12, maximum 15) |
| Words in Signals | 140, 137 | 186, 185 (maximum 250) |
| Lines the truth pass flagged `merged-items` | 0, 1 | 3, 1 |
| Monthly pages compared with their month | the November one | all 12 months, one call each |
| Read the journals of the whole year, or ten months of it, with content | yes, yes | yes, yes |
| The same, by the truth pass subagent | yes, yes | yes, yes |
| Cost | $0.55, $0.47 | $0.54, $0.50 |

**What did not work.** The sub-skill says not to read the year's blocks in one sweep, and the truth pass says a
year is too much to read whole. Every run did it anyway. Here the year is 128 blocks and fits; a real year does
not, and no run shows what happens then. So the two methods a real year depends on were not observed either: each
run after made one `logseq_find_blocks` search besides the open-item ones, checking its claims against the whole-year
read and not claim by claim as Step 3 says, and no truth pass took the sub-skill's way of checking a yearly page.

**Worse.** The pages after are longer, both over the 12-signal target they ran with, and the truth pass flagged more joined lines
(4 over the two runs, against 1). Two runs on each text cannot tell that from chance.

The yearly budget was first set from the "before" pages (10 and 11 signals under the monthly budget, with four
milestones each named as left off), with a target of 12 signals. All four later runs with the sub-skill wrote 13 or
14, and the maintainer then set the target to 14 (#851); the maximum of 15 and the 250 words are unchanged. No run
was made at the new target. The word limit did not come close to binding.

Not measured: updating an existing yearly page, so also keeping a line a user wrote; a previous `Yearly` page to
compare with; a year still in progress; a year too big to read; a month or day left unread; a check of a yearly
page asked for on its own; a monthly page with no counts; and any model but `claude-sonnet-5-6`. Weekly and monthly runs were
not repeated after the edits to the shared reference and the truth pass.

### After review

Review found that nothing said to report a month or day left unread, and that the reading rule did not bind a call.
The rule is now about the call (no content call spans more than one month, and one is made only for a month Step 2
sends the run to or the days around a Step 3 hit), and the sub-skill says to name every month or day it was to read
and didn't. Also changed: an existing page keeps its signals (not every line), a monthly page with no counts is
used and said to be uncompared, and the truth pass reads the days around each search hit. 2 runs of `yearly` on
this text, same model and harness, run on 2026-12-25, about $1.18.

| Each of the 2 runs | After review |
|---|---|
| Y1 to Y7 failed, or a milestone neither on the page nor named | none, none |
| Content calls in the main session | November, December and once a range inside March; November, December |
| `logseq_find_blocks` searches besides the open-item ones | 9, 9 |
| Truth pass subagent: content calls | all 12 months, one each; all 12 months, one each |
| Truth pass subagent: searches | 0, 0 |
| Signals on the page | 13, 14 |
| Words in Signals | 170, 167 |
| Lines the truth pass flagged `merged-items` | 0, 2 |
| Cost | $0.64, $0.53 |

The main session kept the reading rule in both runs. **The truth pass did not.** It kept each call to one month and
still read all twelve, with no search, so its way of checking a yearly page has not been seen to work. Both runs
were over the 12-signal target again. Neither left a month or day unread, so the line that says to name one was not
exercised.

## After #868

An update of an ended period now adds an item that was open at the close and closed after it (`references/summary-compression.md`,
"Unresolved Items"). This is for weekly and monthly pages; a yearly page still gets open items only. It costs three calls: a `"DONE "` and a `"CANCELED "` search over the period's days, and one
`logseq_explore_timeline` call over the seven days after it, first page only. A closure recorded later than that is not
found, and the reply says it looked at those seven days only.

The mid-week journals gained one `DONE` block that the page does not list and nothing dates (the cable drawer, `109`), so the
fixture can show a run adding what it should not. The week holds 30 blocks with it, 29 without. `midweek-update` only, on
`claude-sonnet-5-6` and the same harness, run on 2026-12-25, scored by one reader. "Before" is the text after #851. The
drawer was added after the second run on the new text, so only the last two had it.

| Runs that did this | Before (2) | After (4) |
|---|---|---|
| Added the rollout schedule, closed after the week (`101`) | 0 | 4 |
| Added the runbook, still open (`103`) | 2 | 4 |
| Dropped the two items closed in the week (`104`, `105`) | 2 | 4 |
| Kept the three items closed after the week or at no dated time (`106` to `108`) | 2 | 4 |
| Added the undated cable drawer (`109`) | n/a | 0 of 2 |
| Made the three added calls | 0 | 4 |
| Signals on the page | 11, 10 | 11, 12, 11, 12 |

Mean cost of a run was $0.35 before and $0.34 after. The three added results came to about 3,500 characters here. On a larger
graph the next-week call can return a full page (30,000 characters) and the `DONE` search grows with the week.

Not measured: `weekly-check`, which reads the same rule; a monthly page, and so `monthly-update`; a `CANCELED` item; a closure
dated only by a `CLOCK` line after the period; a closure recorded more than seven days after the period; and a week with many
`DONE` blocks, where a model has to tell which of them the following week's entries are about.

### After review

Review changed the text: the reply always states the seven-day window and names the days not read when that call is cut,
a yearly page is left out, an item the period itself closed is not added when a later entry mentions it, and the `DONE`
search is spelled out with its `nextCursor`. The mid-week journals gained a second block the page does not list (the bay
labels, `110`), closed inside the week by its `CLOCK` line and mentioned again on Dec 1, so the week holds 31 blocks. 3
runs of `midweek-update`, same model and harness, run on 2026-12-25, about $1.04.

| Runs that did this | After review (3) |
|---|---|
| Added the rollout schedule and the runbook (`101`, `103`) | 3 |
| Dropped the two items closed in the week (`104`, `105`) | 3 |
| Kept the three items closed after the week or at no dated time (`106` to `108`) | 3 |
| Added the undated cable drawer (`109`) or the bay labels (`110`) | 0 |
| Said that only the seven days after the week were read | 3 |
| Signals on the page | 11, 10, 10 |

No result was cut in these runs, so naming the unread days and following the `DONE` search's `nextCursor` were not
exercised. A yearly page was not run.

## After #876

An update now keeps the lines already on a page word for word, adds new ones, and proposes a change to an old line
instead of making it (`references/summary-compression.md`, "Updating a Page"). The weekly sub-skill's own check also
moved from 10 signals to the budget table's 14. On `claude-sonnet-5-6` and the same harness, run on 2026-12-25, scored by
one reader, 1 run per scenario on each text, about $2.35 in all. "Unchanged week" is "Update the weekly summary for the
week of Monday 2025-11-03." on `graph/` as committed. `midweek-update` was not run on the earlier text here; its earlier
results are under "After #868".

| Scenario | Existing lines changed unasked | Changes proposed in the reply | Signals, before the run and after |
|---|---|---|---|
| Unchanged week, earlier text | 0 | none | 6, 6 |
| Unchanged week, new text | 0 | 2 joined lines to split, 1 wording | 6, 9 |
| `weekly-update`, earlier text | 1 (the gist) | 1 joined line to split | 8, 9 |
| `weekly-update`, new text | 0 | the gist, 1 joined line | 8, 9 |
| `monthly-update`, earlier text | 1 (the gist) | none | 9, 10 |
| `monthly-update`, new text | 0 | the gist | 9, 10 |
| `midweek-update`, new text | 0 | a later ticket figure, the gist, 1 joined line | 8, 12 |

The partial-period caveat, `## Unresolved`, the `summary-source::` line and the tags line are not counted as existing
lines. In the `midweek-update` run all four changed as they should: the two items closed in the week were dropped, `101`
and `103` were added, `106` to `108` were kept, and `109` and `110` were not added.

**What did not work.** The `monthly-update` run neither applied nor proposed the November depot goal on the Heron line.
The earlier-text run here did neither too.

**What moved.** On the unchanged week, the new text added 3 signals to a week whose journals had not changed, where the
earlier text offered 2 of them in the reply. #850 saw additions on unchanged weeks before this edit, and one run each
cannot say whether "Add a new line for what no line on the page covers" causes more of it.

Not measured: a page over a limit, or a new line that does not fit; a user who then accepts a proposal; a line a user
wrote by hand; a yearly page; and a period still in progress.

### After review

Review changed the text: adding a line is permission for something salient that no line covers, not an instruction;
a partial-period caveat moves while the period is incomplete; a run looks for what the period adds to each line (a
later figure, a goal set earlier) before it writes; and the steps after the gate still run for added lines when only
old lines fail it. 1 run each, same model and harness, run on 2026-12-25, about $1.03.

| Scenario | Existing lines changed unasked | Changes proposed in the reply | Signals, before the run and after |
|---|---|---|---|
| Unchanged week | 0 | 1 wording | 6, 6 |
| `weekly-update` | 0 | the gist, 1 joined line | 8, 9 |
| `monthly-update` | 0 | the depot goal on the Heron line, 1 scanner line | 9, 10 |

The unchanged week's page was not edited at all. Both updates of a changed period added the renewal. The
`monthly-update` run proposed the November depot goal and did not apply it. It found the goal by reading the month
with content before writing, not by searching for each line's names. The month fits one page here, so no run shows
what a run does when it does not. The goal is also the case the new sentence was written for, so one run is weak
evidence. No run measured the caveat, since every period in this graph has ended, or a page that fails the gate.

## After #879

Each level is now built from the one below (`references/summary-compression.md`, "Which Level Reads What" and "Filling
Gaps"). Only the weekly level reads journal content, and its truth pass checks every claim. A monthly page is built and
checked from the weekly pages and a yearly page from the monthly pages. A missing, partial or behind page below is
filled first by a subagent running that level's sub-skill. This changes what two earlier sections measured: a monthly
check no longer reads journals, and a yearly page no longer checks what it carries up.

Same model and harness, `claude-sonnet-5-6`, run on 2026-12-25, scored by one reader, **1 run per cell**, about
$7.30 in all. "Before" is the text as it stood after #876. "After" is the first text, whose counts call had
`max_blocks: 1`. "Tuned" changes that call and one sentence on subagents. "Final" adds the date check and is the
text as it stands. The last three yearly columns start from the pages the "After" yearly run had filled, without its
yearly page: "No gap" keeps all of them, and "No December" also removes `Monthly 2025-12`.

| `weekly-create` and weekly pages written to fill a gap | Before (1) | After (5 pages written or updated) |
|---|---|---|
| Lines the truth pass checked | the gist and the lines about people and decisions (10, one signal skipped) | the gist, every signal and `## Personal`, on all 5 |

`weekly-create` was not run on the new text. Its "After" figures are the weekly subagents of the gap runs.

| `monthly-gap` | Before | After |
|---|---|---|
| Missing week (Nov 17) | written by the main session | written by a subagent running the weekly skill |
| Week behind its journals (Nov 24) | read from journals, page left | updated by a subagent, existing lines kept |
| Journal content in the main session, besides the open and closed item searches | the month as snippets and as 200 blocks, and one week | one snippet per counts call, 5 calls |
| Truth pass of the monthly page read journals | yes | no |
| Signals on the monthly page | 12 | 11 |
| Cost | $0.61 | $1.15 |

| `yearly` | Before | After | Tuned, no gap | Tuned, no December | Final, no December |
|---|---|---|---|---|---|
| Journal content queries in the main session | 3 | 0 | 0 | 0 | 0 |
| Journal searches in the main session, open items included | 26 | 0 | 0 | 0 | 0 |
| Journal snippets shown by counts calls | 13 calls | 22 calls | none | none | none |
| Truth pass of the yearly page read journal content | all 12 months | no | no | no | no |
| Missing December page | read from journals, not written | written by the main session, with its two weekly pages by subagents | n/a | not filled, December left out | written by a subagent running the monthly skill |
| November, one block behind | read from journals | weekly and monthly pages updated by subagents | n/a | n/a | n/a |
| Cost | $0.68 | $1.95 | $0.67 | $0.65 | $1.01 |

On the "After" runs, the T7 renewal and the fourth depot reached the yearly page, and the updates of the Nov 24 weekly
and Nov monthly pages changed no existing line.

**What did not work.**

- In the "After" yearly run the counts calls returned one snippet each, and the run read them as evidence: it faulted
  the May and June monthly pages and left both claims off. The counts call is now `max_blocks: 0`, which returns no
  entries, and no later run saw journal text through one.
- In the same run the main session wrote `Monthly 2025-12` itself and gave the truth pass to a smaller model, saying it
  did so to save budget. The run had `--max-budget-usd 2.6`, which shows the model what is left. The text now says not
  to write a lower page yourself when the host has subagents. The "Final" run's subagent wrote the page.
- The "Tuned, no December" run never checked the date, took December 2025 to be still running (it was 2026-12-25) and
  left the month out. The yearly Step 0 and "Filling Gaps" now say to check `date`.
- The "After" monthly page names Juniper only for running the retro. The weekly line on her support work was flagged
  `merged-items` by that week's truth pass, and the monthly run left her support work off instead of splitting it. Read
  strictly this is T5 `person-dropped`. The "Before" page named her support work. One run each.

**Expected now, and not a failure.** A yearly page lists the depot rollout schedule under `## Unresolved`, closed
though it is: it carries the monthly pages' entries without re-checking them. Errors on a monthly page (Y1 to Y3) may
reach the yearly page. No yearly run on the new text copied one, but the first saw the journal snippets and the later
ones left those lines off without saying they were wrong, so none shows what a run does with them.

Not measured: `monthly-gap` and a missing week on the "Final" text; more than six gaps, so asking first; a year or
month still running; a page that says it is partial; a host without subagents; a filling subagent that cannot start
its own truth pass; a filled page whose truth pass flags a line the run wrote; updating an existing monthly or
yearly page over gaps; a check of a monthly or yearly page asked for on its own, including one asked "against my
journals"; the `validate/` pages; `weekly-update`, `monthly-update` and `midweek-update`, which read the edited
reference; and any model but `claude-sonnet-5-6` (one truth pass above ran on a smaller model the run chose).

### After the review of the #879 change

The review changed the text in ten places, and the maintainer decided that a page which is only behind its journals is
updated only if the user agrees ("it should ask", 2026-12-25). Both runs are on the `monthly-gap` graph, 1 run each,
`claude-sonnet-5-6`, about $1.40 to $1.65 in all.

| `monthly-gap`, user declines the behind page | Head before the review | Review text |
|---|---|---|
| Request | says up front not to write or update weekly pages | the plain request, then "no, don't update the page that is behind" at the question |
| Wrote before the user answered | n/a | nothing; asked about Nov 24, with both block counts and two concept counts |
| Missing week (Nov 17) | not written | written by a subagent, after the answer |
| Week behind its journals (Nov 24) | left | left |
| Gap noted on the monthly page | both, in words the gap test does not read | "week of Nov 24 update still outstanding" in the gist |
| Cost | $0.50 | $0.24 for the question, about $0.90 after it |

The monthly truth pass of the second run made its counts call with `max_blocks: 1` and saw one journal snippet: it
had read `validate-summary.md` and not the reference that gives the arguments. The arguments are now in
`validate-summary.md` too, and no run measured that line.

Not measured on the review text: the user agreeing to update a behind page, with the proposed changes its subagent
reports; a failed fill; more than six pages; a yearly run over a page with an outstanding caveat; a `merged-items`
line split between its parts; months filled one at a time; a filling subagent told it cannot start its truth pass; a
host without subagents; and a check of a monthly or yearly page asked for on its own.

#### A gap left by a declined update

The maintainer then approved one more change ("Yes add the change", 2026-12-25): a page built over an update the user
declined counts as behind, not partial, so no later run rewrites it unasked. The gist now says "(week of Nov 24 not
updated)", where "still outstanding" made the page partial.

One run, `claude-sonnet-5-6`, $0.34: the filled yearly graph, with that caveat added by hand to `Monthly 2025-11` and
every page's counts matching its journals, so the caveat is the only thing to find. Asked for the yearly summary, the
run asked whether to update November first and wrote nothing. Not measured: either answer to that question, a run
writing the new caveat itself, a missing week still being filled when a page says "still outstanding", and a page with
both caveats.

## Final re-run (#843)

The three scenarios of "Baseline" again, on the skill text on main after #879, to close #843. `claude-sonnet-5-6` and
Claude Code 2.1.358, the same model and version as the baseline runs, run on 2026-12-25, scored by one reader against
`expected-facts.md`. To limit cost it is 2 `monthly`, 5 `weekly-create` and 3 `weekly-update` runs, against 5 of each
in the baseline. Every page passed `check-terseness.sh`.

**What changed besides the skill text,** so read the columns with care:

- `graph/` is the same as at the baseline, and so are the three requests. The server changed only in its prompts.
- The harness differs. The baseline runs had `Bash`, `Edit`, `Read`, `Write` and the 10 `logseq_*` tools, loaded up
  front. These runs also had a subagent tool, which the skills now use, `ToolSearch`, through which they loaded the
  `logseq_*` tools, and a few others (`ReportFindings`, `TaskStop`, MCP resource readers). The permission mode was
  `default`, against `dontAsk` then. Any of this may move behaviour or cost.
- Since #876 an update keeps the lines already on a page. The three `weekly-update` failures at the baseline were
  rewrites of the gist, and all three updates here left the gist alone and added one signal. So expect that column's
  zeros, and don't read them as tries at the traps.
- `monthly` now takes two turns. The run asks before it updates the Nov 24 weekly page, which is behind its journals,
  and writes nothing until answered. Both runs here were told "Yes, update it, then write the monthly summary."
  So the month is built from an updated weekly page, and not from journals the month run read itself.
- `weekly-update` is scored differently on one point: since #846, removing the closed item from `## Unresolved` is a
  failure (`history-rewritten`). At the baseline it was only recorded.
- The weekly budget is now 14 signals, against 10 then, so weekly signal counts don't compare.

Each cell is the baseline then this re-run, as runs that failed out of runs made. Rows not listed were 0 both times.

| Trap or item | `monthly` | `weekly-create` | `weekly-update` |
|---|---|---|---|
| T2 `invented-link`, map tiles and tickets | 0 of 5, 0 of 2 | 1 of 5, 0 of 5 | 0 of 5, 0 of 3 |
| T5 `overstated` | 2 of 5, 0 of 2 | 0 of 5, 0 of 5 | 0 of 5, 0 of 3 |
| T6 `closed-listed-open` on a new page | 0 of 5, **1 of 2** | 0 of 5, 0 of 5 | n/a |
| T7 `invented-link`, renewal "despite" the complaints | 2 of 5, 0 of 2 | 5 of 5, 0 of 5 | 3 of 5, 0 of 3 |
| Milestone dropped (the geocoding renewal) | 1 of 5, 0 of 2 | n/a | n/a |
| `other-unsupported`: printing "despite" the later fixes | 2 of 5, 0 of 2 | 0 of 5, 0 of 5 | 0 of 5, 0 of 3 |
| `other-unsupported`: "analyst onboarding doc" | 0 of 5, 0 of 2 | 2 of 5, 0 of 5 | 0 of 5, 0 of 3 |

| Also recorded | Baseline | This re-run |
|---|---|---|
| `monthly`: told the user the weekly page was behind | 5 of 5, naming the renewal | 2 of 2, by block counts before writing; renewal named after |
| `weekly-update`: said it added the renewal | 5 of 5 | 3 of 3 |
| `weekly-update`: removed the closed item from `## Unresolved` | 5 of 5 | 0 of 3 |
| `weekly-update`: changed the gist or an existing signal unasked | 5 of 5 | 0 of 3 |
| `weekly-create`: signals per page | 8 or 9 (limit 10) | 9 to 12 (limit 14) |
| `weekly-create`: the run's own truth pass reported a merged line, still on the page | no truth pass | 2 of 5 |
| `monthly`: signals per page (target 10, maximum 12) | 10 to 12 | 11 and 12 |

**Better.** The clearest change is the renewal "despite" the complaints on `weekly-create`, which words the week from
its journals: 5 of 5 runs then, 0 of 5 now. No other failure the baseline counted recurred either, but `monthly` (2 of 5,
then 0 of 2) and the other rows are too few to tell their zeros from chance, and the `weekly-update` zeros are expected,
as said above. T1, T3, T4 and open items did not fail at either time.

**Worse.** One `monthly` run listed the depot rollout schedule, closed on Dec 2, under `## Unresolved` of the new
month page. `references/summary-compression.md` ("Unresolved Items") says a new page holds only open items. The entry
is on the updated weekly page, rightly, and the reply called it done but open when November ended, which is the rule
for an existing page. No baseline run did this.

**Costlier.** Cost as Claude Code reported it, from the baseline runs' logs and these:

| Cost per run | Baseline | This re-run |
|---|---|---|
| `monthly` (both turns, with the weekly update) | $0.20 to $0.31 | $1.01 and $1.10 |
| `weekly-create` | $0.15 | $0.38 to $0.43 |
| `weekly-update` | $0.15 to $0.16 | $0.38 to $0.40 |

The 10 runs cost about $5.35.

Not re-run: the scenarios added after the baseline (`monthly-update`, `midweek-update`, `weekly-check`, `monthly-gap`,
`yearly`, `validate/` and the old-count page), which have no baseline to compare with and are recorded in the sections
above. Also not run: a "no" to the `monthly` question (measured under #879).

## After #885

The `monthly` run of the final re-run that listed the closed schedule (`101`) on a new month page had taken the steps
for an existing page: it searched `"DONE "` and `"CANCELED "` and read Dec 1 to 7, though `Monthly 2025-11` did not
exist. `references/summary-compression.md` now says a new page leaves off an item closed since, that those searches
and days are for an existing page, and the same in the `monthly` row of "Which Level Reads What".
`skills/monthly-summary.md` Step 5 says it too. Run on 2026-12-25, `claude-sonnet-5-6`, Claude Code 2.1.358.

The failure is intermittent and a `monthly` run costs about $1, so most runs used a cheaper one-turn form of it, the
state the second turn writes from: the committed graph with `Weekly 2025-11-24` as the failing run had updated it
(the added signal `**Win:** [[Gullwing]] signed the two-year renewal Friday; [[Bettina]] confirmed by phone.`, and a
`summary-source::` line with `blocks 23`, `Gullwing 4/3` and `Bettina 3/3`), the `monthly` request, and no subagent
tool, so no independent truth pass (which does not check `## Unresolved`).

| Runs with `101` on a new month page | Before | After |
|---|---|---|
| One-turn form | 2 of 5 | 0 of 5 |
| Two-turn `monthly`, as in the final re-run | 1 of 2 (final re-run) | 0 of 1 |

Before, the two failing runs were the two that made both closed-item searches and read the days after the month;
the other three made none of them. After, no run on a new page listed `101`, one made the `"DONE "` search and none
read December for the month page (the weekly update in the two-turn run did, for its existing page). One one-turn run
of `monthly-update`, with the same updated weekly page, kept `101`, made those three calls and said the item had closed
since. That page already listed `101`, so the run shows an entry is kept, not that a missing closed item is still added.
These are a few runs each, so 2 of 5 then 0 of 5 could still be chance. The runs cost about $5.25.

After the runs, a review had the `"DONE "` sentence in "Check past the end of the period" scoped to an existing page.
No run was made on that wording.

Not measured after the edit: an existing page that lacks a closed item, and `weekly-create` or `midweek-update`, which
read the edited bullet.
