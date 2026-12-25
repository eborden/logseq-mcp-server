# LogSeq Summary Truth Pass

Check a weekly, monthly or yearly page for statements its sources don't support, and report them. The page changes only as the user approves.

**Routing:** for "is this summary true?", and after writing a summary. What a page leaves out is not checked, and neither is `## Unresolved` (`references/summary-compression.md`, "Unresolved Items").

## What to Check

The gist, every signal and `## Personal`, on a page of any level, whether the user asked or the page was just written.

## What Counts as Evidence

Each level is checked against the one below (`references/summary-compression.md`, "Which Level Reads What").

| Page | Evidence | For a comparison with an earlier period |
|---|---|---|
| Weekly | the journal blocks of the week | that period's journals |
| Monthly | the blocks of the month's `Weekly *` pages | that month's `Monthly *` page |
| Yearly | the blocks of the year's `Monthly *` pages | the previous `Yearly *` page |

**Nothing else is evidence.** For a weekly page another summary page is not. A monthly or yearly check reads no journal content: only counts calls. If the user asked for a monthly or yearly page to be checked against their journals, say that it was checked against the pages below, and offer to check each of those in turn.

## Who Checks

A reader that did not write the page. If you did not write or update it in this session, check it yourself.

If you did, start a subagent and give it only: the path of this file, the page name, the period and the signal sources file if there is one. No drafts, reasoning or account of the period from this session. Relay its findings as it gave them, judgment calls included. If your host can't start a subagent, make a second pass yourself, and tell the user that it was not independent.

## Steps

1. Read the page with `logseq_get_page`. Compare its `summary-source::` line with the period (`references/summary-compression.md`, "Changed Journals"), and start the report with a difference.
2. Where there is a sources file, read it first and start each line from the blocks it lists. A listed block is where to start, not proof that the line is right.
3. Read the evidence.
   - **Weekly:** read the week's journals with `logseq_explore_timeline`, following `nextCursor` to the end. For a line with no support yet, search with `logseq_find_blocks` for its names.
   - **Monthly and yearly:** read every page below the period whole, with `logseq_get_page` and `detail` `full`, without `resolve_refs`. Make a counts call (`include_content: false`, `max_blocks: 0`, so no journal text comes back) for each week or month below that has no page: one with journals leaves the lines that rest on it unchecked, not wrong. A check writes no page: report a gap (missing, partial or behind its journals) and offer to fill it.
4. Test each claim in each line:

| Finding | The line |
|---|---|
| `plan-as-done` | says something happened, and the evidence records only a plan, a task or an intention. In journals a `DONE` marker doesn't say when: date it by an entry, searching up to today, or by the block's latest `CLOCK` line (`references/summary-compression.md`, "Unresolved Items"). Undated, call it unchecked, not wrong |
| `invented-link` | words or frames one event as the cause or background of another (because, after, despite, drove, behind), and no block links them |
| `merged-items` | (not the gist, which may name several things) holds two things that no block connects. Each being true is no defence: a shared person, project or date is not a connection. Fine: one thing followed over days, facts one block names together, or a count of one kind of thing ("three budget conversations"). Separate items side by side are not a count, even when alike (two approvals) |
| `stated-as-fact` | gives a guess, hypothesis, allegation or unchecked report without its hedge or who said it |
| `unsupported` | says what no evidence block says, after a search: in journals `logseq_find_blocks` with `text` a distinctive name or word, on summary pages a read of every one |

A comparison with an earlier period with no evidence in the table's last column is unchecked, not wrong. Style, length and wording that changes no fact are not findings.

## Report

For each finding give the line as it stands, the finding, the source block `((uuid))` with its words, and a proposed rewrite that claims only what the blocks say (for `merged-items`, two lines). An `unsupported` line gets no source, and a rewrite only as "Changes" says. End with how many lines were checked and passed, any you passed on a judgment call, and anything you could not read. For a monthly or yearly page, say what it was checked against.

## Changes

Don't edit the page until the user approves. Apply only what they approved, then run `scripts/check-terseness.sh` on the page. If it fails, change nothing more, whatever the reference's "Validation" says: report the failure and let the user choose.

**Never remove a line that was on the page before this session wrote it, and don't propose it.** It may be one the user wrote. Report it as `unsupported`, say that it stays unless they know it to be wrong, and leave it as it is.

For an `unsupported` line this session wrote, this session proposes a rewrite to what a block does support, or removal ("Signal Sources"), and waits for approval. A subagent can't tell who wrote a line, so it only reports it.
