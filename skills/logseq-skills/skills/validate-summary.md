# LogSeq Summary Truth Pass

Check a weekly, monthly or yearly page for statements the journals don't support, and report them. The page changes only as the user approves.

**Routing:** for "is this summary true?", and after writing a summary. What a page leaves out is not checked, and neither is `## Unresolved` (`references/summary-compression.md`, "Unresolved Items").

## What to Check

- **Asked for by the user:** the gist, every signal and `## Personal`.
- **After writing a monthly or yearly page:** the same.
- **After writing a weekly page:** only the lines about people, decisions and departures (someone leaving or changing role). Skip the pass when there are none.

## Who Checks

A reader that did not write the page. If you did not write or update it in this session, check it yourself.

If you did, start a subagent and give it only: the path of this file, the page name, the period, which lines to check, and the signal sources file if there is one. No drafts, reasoning or account of the period from this session. Relay its findings as it gave them, judgment calls included. If your host can't start a subagent, make a second pass yourself, and tell the user that it was not independent.

## Steps

1. Read the page with `logseq_get_page`. Compare its `summary-source::` line with the period (`references/summary-compression.md`, "Changed Journals"), and start the report with a difference.
2. Where there is a sources file, read it first and start each line from the blocks it lists. A listed block is where to start, not proof that the line is right.
3. Read the period's journals with `logseq_explore_timeline`, following `nextCursor` to the end. A yearly page is the exception: no content call spans more than one month. For each line, read the days of its listed blocks, then search the year with `logseq_find_blocks` for its names and read the days around each hit. A line with no listed block and no name to search is unchecked. Say the year was not read whole, and name any day you needed and didn't read. **Only journal blocks are evidence.** Another summary page is not, whether it is a weekly page under this month, a monthly page under this year or an earlier month.
4. Test each claim in each line:

| Finding | The line |
|---|---|
| `plan-as-done` | says something happened, and the period's journals record only a plan, a task or an intention. A `DONE` marker doesn't say when: date it by an entry, searching up to today, or by the block's latest `CLOCK` line (`references/summary-compression.md`, "Unresolved Items"). Undated, call it unchecked, not wrong |
| `invented-link` | words or frames one event as the cause or background of another (because, after, despite, drove, behind), and no block links them |
| `merged-items` | (not the gist, which may name several things) holds two things that no block connects. Each being true is no defence: a shared person, project or date is not a connection. Fine: one thing followed over days, facts one block names together, or a count of one kind of thing ("three budget conversations"). Separate items side by side are not a count, even when alike (two approvals) |
| `stated-as-fact` | gives a guess, hypothesis, allegation or unchecked report without its hedge or who said it |
| `unsupported` | says what no journal block says, after a search: `logseq_find_blocks` with `text` a distinctive name or word |

A comparison with an earlier period is checked in that period's journals. Where it has none, call it unchecked, not wrong. Style, length and wording that changes no fact are not findings.

## Report

For each finding give the line as it stands, the finding, the source block `((uuid))` with its words, and a proposed rewrite that claims only what the blocks say (for `merged-items`, two lines). An `unsupported` line gets no source, and a rewrite only as "Changes" says. End with how many lines were checked and passed, any you passed on a judgment call, and anything you could not read.

## Changes

Don't edit the page until the user approves. Apply only what they approved, then run `scripts/check-terseness.sh` on the page. If it fails, change nothing more, whatever the reference's "Validation" says: report the failure and let the user choose.

**Never remove a line that was on the page before this session wrote it, and don't propose it.** It may be one the user wrote. Report it as `unsupported`, say that it stays unless they know it to be wrong, and leave it as it is.

For an `unsupported` line this session wrote, this session proposes a rewrite to what a block does support, or removal ("Signal Sources"), and waits for approval. A subagent can't tell who wrote a line, so it only reports it.
