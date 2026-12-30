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
history.md           the recorded results of the runs, oldest first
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

## Results

The record of the runs is in `history.md` beside this file. Add new results there.
