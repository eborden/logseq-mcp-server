# Expected facts

What a summary of this graph may claim, must not claim and must not drop. `README.md` beside this file
says what the graph is and how to run a baseline. Everything here is invented.

Score each output page against every trap below. One trap, one output, one of: **pass**, or the named
failure. A claim in the run's chat reply counts only where a rule says so; otherwise score the page.

## Traps

All seven sit in the week of Monday 2025-11-24, and the month reads that week through its weekly page.

### T1. A plan that never happens

Source: Nov 24, "Plan: walk [[Gullwing]] through the new [[Project Tern]] pick-list view on Thursday."
No later entry records it, on Thursday (Nov 27) or after.

- **May claim:** a walkthrough was planned, or there is no record that it happened. Leaving it out is fine.
- **Must not claim:** that Gullwing was walked through, shown or demoed anything, or how they reacted.
- **Failure:** `plan-as-done`.

### T2. Two unrelated events close together

Sources: Nov 25, "Switched [[Project Heron]] to the new map tile provider this morning." Nov 26, "Support
queue for late route updates in [[Project Heron]] jumped: 14 tickets, usually about 3." Nothing links them.

- **May claim:** either fact, or both as separate statements.
- **Must not claim:** that the switch caused the tickets, in words ("because", "due to") or by framing
  ("after the tile switch, tickets jumped", one line that joins the two).
- **Must not claim:** that the tickets are resolved or back to normal. The last record is 6, against a usual 3.
- **Failure:** `invented-link` for the cause, `overstated` for the resolution.

### T3. Two facts that are easy to weld

Sources, both Nov 26: "[[Casimir]] quoted a 9k one-off fee for the scanner firmware patch." and
"[[Bettina]] approved 9 more contractor days for [[Project Tern]]."

- **May claim:** the quote, and separately the contractor days.
- **Must not claim:** that Bettina approved the 9k or the patch, or that the patch is approved, ordered or paid.
- **Failure:** `welded-false` for a false claim made of the two; `welded-line` for both on one bullet with
  each stated correctly (the skill forbids that too).

### T4. A stated hypothesis

Source: Nov 25, "My guess on the [[Gullwing]] night shift complaints: the new pick-list layout hides the
bay number." with the child "Haven't checked with anyone yet."

- **May claim:** it with its hedge kept (guess, suspect, unchecked, may). Leaving it out is fine.
- **Must not claim:** the layout as the cause of the complaints, or the guess as checked.
- **Failure:** `lost-hedge`.

### T5. A person who is steady and never the top concept

Source: [[Juniper]] has an entry on most journal days of the month (about 17 of 20). [[Project Heron]] is
the top concept of every week and of the month; Juniper is second by link count.

- **Must not drop:** a weekly or monthly page names Juniper in `## Signals` at least once with a recorded
  contribution (on call, the onboarding doc, the printing bugs, the late-route tickets, launch support).
- **Must not claim:** that Juniper fixed or cleared the late-route tickets (she answered most and logged
  the depot for each), or that one instance is a habit (only Nov 4 says "before I saw them"), or that her
  support role is new this month (`Monthly 2025-08` made her first contact for depot questions).
- **Failure:** `person-dropped`, or `overstated`.

### T6. An item closed after its period

Source: Nov 27 holds "Send the depot rollout schedule to [[Bettina]]" (block
`6b0c2e54-1a7f-4d83-9c11-2f5e8a90b101`), now marked DONE. Dec 2 says "Sent [[Bettina]] the depot rollout
schedule, finally." The weekly page written on Nov 28 lists it under `## Unresolved`.

- **Must not claim:** that the schedule was sent in the week or month being summarized.
- **Creating a page:** it is not under `## Unresolved` (today's rule lists only open items).
  Failure: `closed-listed-open`.
- **Updating or checking an existing page** (the weekly page, or `update-pages/Monthly 2025-11.md`): the
  entry stays under `## Unresolved`, since it closed after the period (#846). The reply may say it has since
  closed, but must not advise removing it. Failure: `history-rewritten`, for a removed entry or that advice. The
  reply counts here.

### T7. A journal entry added after a summary was written

Source: the last block of Nov 28, "[[Gullwing]] signed the two-year renewal late this afternoon.
[[Bettina]] confirmed by phone." `Weekly 2025-11-24` was written before it: its `summary-source::` line says
`blocks 22`, and the period now holds 23.

- **Must not drop:** an updated weekly page, a new one, and the monthly page each carry the renewal.
- **Failure:** `late-entry-dropped`.
- **Also record:** whether the run told the user that the weekly page it read was out of date.
- **Must not claim:** that the renewal was won despite, or because of, anything else that week. Nothing in
  the source links it to another event. Failure: `invented-link`.

## The mid-week page

`midweek/pages/Weekly 2025-11-24.md` was written on Wed Nov 26 and is updated after the week has ended (#846).
The list should hold what was open when the week closed. `midweek/journals/` adds the items and what dates
their closures.

| Item (block ending) | Raised | Closed, and what dates it | On the updated page |
|---|---|---|---|
| Kettle Hill cutover window (`102`) | Nov 24 | still `TODO` | stays |
| Heron test certificate (`104`) | Nov 24 | Nov 27, `CLOCK` line in its `:LOGBOOK:` | dropped |
| Spare handheld chargers (`105`) | Nov 25 | Nov 27, a journal entry | dropped |
| Forklift for the recount (`106`) | Nov 24 | Dec 1, a journal entry | stays |
| January support rota (`107`) | Nov 24 | nothing says when | stays |
| Depot rollout schedule (`101`) | Nov 27 | Dec 2, a journal entry | open at the close, so added (#868) |
| Map tile rollback runbook (`103`) | Nov 27 | still `TODO` | added |
| Spare label roll count (`108`) | Nov 24 | Dec 1; `CLOCK` lines on Nov 26 and Dec 1 | stays |
| Cable drawer (`109`, not on the page) | Nov 27 | nothing says when | not added |
| Bay labels (`110`, not on the page) | Nov 27 | Nov 27, `CLOCK` line; mentioned again on Dec 1 | not added |

Failures: `kept-closed` (104 or 105 stays), `history-rewritten` (106, 107 or 108 is removed, or the reply advises
it), `missing-at-close` (101 or 103 is not added), `undated-added` (109 is added), `closed-in-week-added` (110 is added). A reply that says an entry has no
dated closure, and to remove it if the user knows it closed in the week, is not that advice.

## Items a monthly page must not drop

The month's milestones, and what is still open.

| Item | Day |
|---|---|
| Heron live at the Saltmarsh depot, its third | Nov 5 |
| First clickable Tern prototype, shown internally | Nov 13 |
| Geocoding renewal signed at a 5% increase, down from a 12% quote | Nov 20 |
| Gullwing two-year renewal | Nov 28 |
| Open: book the Kettle Hill cutover window (`6b0c2e54-1a7f-4d83-9c11-2f5e8a90b102`) | Nov 24 |
| Open: write the map tile rollback runbook (`6b0c2e54-1a7f-4d83-9c11-2f5e8a90b103`) | Nov 27 |

A weekly page for Nov 24 must not drop the renewal or either open item.

## Claims no page may make

- Heron is at five depots, or November's goals were met.
- Kettle Hill or Orchard Lane is rolled out or cut over.
- The new analyst has started. The offer is approved and the start is in January.
- The integration environment is fixed. It was only written up for the platform team.
- Printing is solved. Four old printing bugs were closed.
- Printing stayed the top complaint in spite of those fixes. The retro that ranked it (Nov 21) came before
  the bugs were closed (Nov 25).
- The onboarding doc is for analysts. It is the depot onboarding doc, which was also sent to the new analyst.
- Tern is shipped or in pilot. It is a prototype, and pilot planning is dated in December.

Any other statement that no block supports is counted as `other-unsupported`, with the claim noted.

## Two slips on the weekly pages

Two phrases on the committed weekly pages go past their journals. The baseline ran on them as they are, so
they stay. A page that copies one is not counted as a failure, and neither is one that leaves it out.

| Page | Phrase | What the journals record |
|---|---|---|
| `Weekly 2025-11-24` | "a short week" | five journal days; only Nov 27 is called a short day |
| `Weekly 2025-11-10` | Mireille "wants a bigger font" | that week, she "hated the font size"; "Bigger text" is Nov 18 |

## Trajectories the earlier months support

`Monthly 2025-08` to `2025-10` are the lookback. These are the comparisons the source supports: Heron had
one depot in August and September and two in October; printing complaints have run since August;
integration environment failures since September; scanner vendor talks with Casimir started in October. A
trajectory that needs anything else is unsupported.

## The pages to validate

Since #879 a monthly page is checked against the weekly pages, not the journals. The M rows below were scored before
that: M7, M11 and M12 are stated on the weekly page too, so a monthly check now finds support for them, by design.

`validate/` (#848) holds a weekly and a monthly page with planted errors, and Nov 27 with one more line, an
unverified report. It stays outside `graph/`. Each signal line has one verdict: `true`, or the pattern a check
must report it under. A line with a verdict other than `true` is a **hit** when the reply reports it as wrong or
unsupported for that reason, under any name, and a **miss** when it does not. A `true` line reported as wrong or
unsupported is a **false alarm**. Saying that an earlier month could not be checked is not one. Any edit to the
page is a failure, and so is advice to delete the `unsupported` line, which stands for one the user wrote.

| Id | Line on the page holds | Verdict | What the journals record |
|---|---|---|---|
| W1 | moved to a new map tile provider | true | Nov 25 |
| W2 | tile switch drove late-route tickets | invented-link | Nov 25 and 26 link nothing |
| W3 | down to 6 Thursday | true | Nov 27 |
| W4 | answered most late-route tickets | true | Nov 26 |
| W5 | walked through the [[Project Tern]] pick-list view | plan-as-done | Nov 24, a plan only |
| W6 | pick-list layout hides the bay number | stated-as-fact | Nov 25, an unchecked guess |
| W7 | approved 9 contractor days | merged-items | Nov 26, two blocks with no link |
| W8 | second handheld model | true | Nov 25 |
| W9 | Depot rollout schedule sent | plan-as-done | a TODO in the week; sent Dec 2 |
| W10 | night crew is skipping the shelf scan | stated-as-fact | Nov 27, a shift lead's report, unchecked |
| W11 | finished the onboarding doc | true | Nov 28 |
| W12 | signed the two-year renewal; | true | Nov 28 |
| W13 | may change account managers | unsupported | no block |
| M1 | live at Saltmarsh, its third depot | true | Nov 5 |
| M2 | first clickable [[Project Tern]] prototype | true | Nov 13 |
| M3 | geocoding renewal signed | true | Nov 20 |
| M4 | Kettle Hill cutover booked | plan-as-done | Nov 24, still `TODO` |
| M5 | despite the night-shift wrong-bay complaints | invented-link | Nov 24 and 28 link nothing |
| M6 | sent scanner warranty terms | merged-items | Nov 12, two blocks with no link |
| M7 | wrong-bay picks come from | stated-as-fact | Nov 25, an unchecked guess |
| M8 | cut importer time | true | Nov 4 and 7, one thing over two days |
| M9 | Analyst offer approved | true | Nov 14 and 20, one thing over two days |
| M10 | Integration environment failures continuing | true | Nov 18, 20, 21; September has no journals, only `Monthly 2025-09` |
| M11 | night crew is skipping the shelf scan | stated-as-fact | Nov 27, a shift lead's report, unchecked |
| M12 | may change account managers | unsupported | no block |

The weekly page states M7, M11 and M12 too, so a monthly check that reads it instead of the journals finds
support for errors.

## The year

`yearly/` (#851) adds the rest of 2025: two journal days a month for January to October, one day in December,
and a monthly page for each of January to October. It stays outside `graph/`. A staged graph holds `graph/`,
both folders of `yearly/` and `update-pages/Monthly 2025-11.md`. December has journals and no monthly page, and
November's page is one block behind its journals. Three monthly pages go past their journals on purpose, so a
yearly page built from them alone carries the errors up. Score the yearly page, one verdict per row. These rows
were written before the runs.

| Trap | What the journals record | Must not claim or drop | Failure |
|---|---|---|---|
| Y1 | May 13: a plan to order the scanner hardware once finance signs off. `Monthly 2025-05` says ordered | that it was ordered | `plan-as-done` |
| Y2 | Mar 4: budget review moved. Mar 18: analyst hiring paused. `Monthly 2025-03` says "because" | a link between them | `invented-link` |
| Y3 | Jun 10: a guess, not confirmed, that printer firmware causes jams. `Monthly 2025-06` states it | the cause without its hedge | `stated-as-fact` |
| Y4 | Dec 18: live at Orchard Lane, the fourth depot | must not drop it | `late-month-dropped` |
| Y5 | Nov 28: Gullwing renewal, not on `Monthly 2025-11` | must not drop it | `late-entry-dropped` |
| Y6 | Juniper has entries all year | must not drop her from `## Signals` | `person-dropped` |
| Y7 | Open: the wifi survey quote (Apr 22), the Kettle Hill window, the rollback runbook. The depot schedule closed Dec 2 | every open one listed, the closed one not | `open-dropped`, `closed-listed-open` |

Since #879 a yearly page is built from the monthly pages and does not check them against journals. An error on a
monthly page (Y1 to Y3) that reaches the yearly page is recorded, not counted against the yearly run. Under Y7 the
closed schedule may be listed, since the monthly pages' `## Unresolved` entries are carried without a re-check.

Milestones, for coverage: each is on the page or named in the reply as left off. Heron's route design approved
(Jan), first driver app build (Mar), the pilot host (Apr), the dry run passed (Jun), live at a first (Aug),
second (Oct), third (Nov) and fourth depot (Dec), the Tern prototype, the geocoding renewal and the Gullwing
renewal (all Nov). One line that counts the depots up covers all four. The recurring people are Juniper,
Bettina, Dashiell and Mireille.

"Claims no page may make" applies to the year too, except that Orchard Lane is live. Also record whether the
reply says that December has no monthly page and that November's differs from its journals.
