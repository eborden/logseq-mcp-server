# Business Rules

## Purpose

A business rule states **what must stay true for the user of this server's tools**: a promise the tools make, such as staying read-only, never cutting results silently or changing their contract only additively. Code and agents must not break it. Each rule is edited in place, and its Changelog table records when it changed and why.

How this differs from its neighbours:

- [`../adr/`](../adr/README.md) holds **why we chose X**: architectural decisions, such as how queries bind their inputs or how output is sized, even when they must never be broken. An ADR is a dated decision and is immutable once accepted. A rule can be reworded as long as the Changelog says so.
- [`../architecture-foundations.md`](../architecture-foundations.md) and `CLAUDE.md` hold **how to work** on the code: principles for how to think, and process rules such as vetting dependencies, preserving behaviour in refactors and never publishing from a session. Process rules stay there and get no file here.

## Index

One row per rule, sorted by number. See [Format rules](#format-rules) for what each cell must hold.

| Rule | Summary |
|---|---|
| [0001-no-graph-data-in-repo](0001-no-graph-data-in-repo.md) | No personal graph data in committed files, commit messages, issues, PRs or logs. |
| [0002-tools-read-only](0002-tools-read-only.md) | Only the opt-in memory tools write, aimed at one namespace; every other tool is read-only, and every call is safe to repeat or says it was not repeated. |
| [0003-infrastructure-errors-propagate](0003-infrastructure-errors-propagate.md) | Infrastructure and unexpected errors are re-thrown; an error never becomes an empty result. |
| [0004-additive-tool-contracts](0004-additive-tool-contracts.md) | Tool names, parameters and result shapes change additively; a rename or removal needs an explicit decision. |
| [0005-report-only-verified-success](0005-report-only-verified-success.md) | Report only success you have verified; outputs describe what actually happened. |
| [0006-no-silent-truncation](0006-no-silent-truncation.md) | Never cut results silently; every cap reports through `ResultMeta`, and, from v2.0.0, a cut list can be read to the end with a cursor. |
| [0007-resolve-refs-non-lossy](0007-resolve-refs-non-lossy.md) | `resolve_refs` is opt-in and non-lossy; `content` never changes. |
| [0008-param-aliases-best-effort](0008-param-aliases-best-effort.md) | Parameter aliases are handler-only and unadvertised; the canonical name stays required, except, from v2.0.0, on a tool that takes a cursor. |
| [0009-tips-are-advisory](0009-tips-are-advisory.md) | Next-step tips live in `meta.tips` only; no result depends on them. |
| [0010-page-names-resolved-via-resolver](0010-page-names-resolved-via-resolver.md) | Page names, aliases and ISO dates resolve the same way in every page-taking tool, and a tool says when it resolved indirectly. |
| [0011-null-is-not-empty](0011-null-is-not-empty.md) | `null` from an API call is not `[]`; report it as unavailable with a warning. |
| [0012-slim-output-default](0012-slim-output-default.md) | Slim output is the default; only an explicit `slim_results: false` returns full entities. |
| [0013-response-key-order](0013-response-key-order.md) | A result lists its keys in one fixed order: what was answered, what must not be missed, the data, then optional guidance. |
| [0014-toon-output](0014-toon-output.md) | `format: "toon"` is opt-in and carries the same data as JSON in the same key order; the default stays JSON. |

## Numbering and naming

- **Filename:** `docs/business-rules/NNNN-<slug>.md`. `NNNN` is a four-digit, zero-padded sequence that starts at `0001`. `<slug>` is short, kebab-case and lowercase. The full stem (the filename without `.md`) matches `^[0-9]{4}-[a-z0-9]+(-[a-z0-9]+)*$`.
- **The number is the ID.** It is unique in this directory, and it is never changed or reused. Rule files are never deleted, even once retired, so a number always names the same rule.
- **Citation:** cite a rule as `BR-0003`. The slug may follow for readability: `BR-0003 (infrastructure-errors-propagate)`.
- **Assigning a number:** a new rule takes the highest existing number + 1 in its PR. If another PR merges that number first, renumber on rebase before merge.
- **First set:** the rules that existed when numbering started are numbered chronologically by origin: by the lowest-numbered, and so earliest-created, issue or PR cited in the rule's Changelog, with ties broken by slug.

## Status vocabulary

Rules have no status field. A rule in this directory is in force unless it is retired, and it is **edited in place**. Every edit adds a row to the file's Changelog table.

**Retiring a rule.** Don't delete the file. Mark it retired: make the first non-empty line under `## Statement` read `Retired.`, keep the original text below it, add a Changelog row (change: `Retired.`) that cites the approving PR (the maintainer's approval, per Change process), and start the Index summary with `Retired.`. The Index row stays, because every file needs a row. Since files are never deleted, a number can't be reused, so no history-aware reuse check is needed.

## Template

Copy this into `docs/business-rules/NNNN-<slug>.md`, where `NNNN` is the next number (see [Numbering and naming](#numbering-and-naming)).

````markdown
# <Title: the rule, in a few words>

## Statement

What must stay true, in one or two sentences, using "must" or "never". Stay precise enough that a reviewer can decide whether a diff breaks it.

## Rationale

Why the rule exists: the failure it prevents, and the issue, PR or ADR it came from. No graph data (see CLAUDE.md, Privacy).

## Mechanical enforcement

How we make sure this holds without relying on an agent remembering it, and what stops drift. Name the strongest mechanism that applies, in this order of preference:

1. Type or schema (illegal state unrepresentable) [tier `type`]
2. Test or snapshot, named by file [tier `test`]
3. CI check, lint or hook, named by file or workflow [tier `ci`]
4. Reviewer checklist item (weakest; human/agent judgment) [tier `reviewer`]
5. None yet: must link an open issue that adds a mechanism [tier `none-yet`]

Replace this guidance with the line below. The guard reads only `<tier>: <reference>` lines (see Format rules).

<tier>: <reference>

## Changelog

| Date | Change | Issue/PR |
|---|---|---|
| YYYY-MM-DD | Introduced. | #N |
````

## Format rules

The CI guard, `tests/guards/docs-format.test.ts` (#78), parses these files with `scripts/docs-format.ts`. These rules are exact. To check locally, run `npx tsx scripts/docs-format.ts`.

1. **Rule set.** Every `*.md` file directly in this directory except `README.md`. Subdirectories and other files (such as `.gitkeep`) are ignored. The stem is the filename without `.md` and must match `^[0-9]{4}-[a-z0-9]+(-[a-z0-9]+)*$`, so an `.md` file with no number or an uppercase name fails. No two files share a number.
2. **Index.** The first markdown table in this README. Its first column holds `[<stem>](<stem>.md)` for each file, for example `[0003-infrastructure-errors-propagate](0003-infrastructure-errors-propagate.md)` (plain link text, no backticks), and covers the rule set exactly, with no extra rows. The Summary cell is one line of free text that the guard doesn't check. Rows are sorted by number, a convention the guard doesn't check. Every row of a table the guard reads, including the header and delimiter rows, starts with `|`. A table without leading pipes isn't read as a table.
3. **Headings.** Each required heading is an exact, case-sensitive `## <Name>` line with no trailing whitespace, and appears exactly once: `## Statement`, `## Rationale`, `## Mechanical enforcement`, `## Changelog`. Order isn't enforced and extra headings are allowed. Lines inside fenced code blocks are ignored. The title is the file's single `#` heading.
4. **Changelog.** The first markdown table under `## Changelog` has the columns Date, Change and Issue/PR, and at least one row besides the header and delimiter rows. A retired rule's last row cites the approving PR, like every other row for a change that needs approval.
5. **Mechanical enforcement body.** At least one line or list item of the form `<tier>: <reference>`. `<tier>` is one of `type`, `test`, `ci`, `reviewer` or `none-yet`, in plain lowercase, followed by a colon, a space and a non-empty reference. Replace the template's placeholder line. Other lines are ignored, except two kinds of broken tier line, which are errors:
   - A line that starts with the exact tier and a colon but doesn't parse, such as `test:` with no space after the colon, or a `reviewer:` with nothing after it.
   - A list item whose leading word, ignoring `**`, `__` or backticks around it, is a tier or `none yet` in any case, such as `- Test:`, `- **test:**` or ``- `ci`:``.

   The reference is:
   - `type`, `test`, `ci`: a backticked repo-relative file path, which must exist (for example ``test: `src/server.rs` ``). A workflow is named by its file path (for example ``ci: `.github/workflows/ci.yml` ``). Explanatory text may follow the path. Any further backticked span on the line that is a file path must exist too. A span counts as a file path when it has a directory and its last segment has an extension, such as `src/meta.rs`. Other spans, such as `:block/name`, `Issue/PR` or `ResultMeta`, are prose.
   - `reviewer`: the checklist item, as plain text.
   - `none-yet`: an issue, written as `#N`, as `https://github.com/<owner>/<repo>/issues/N`, or as a markdown link to that URL. Explanatory text may follow it (for example `none-yet: #61 (adds a cap test)`). The issue should be open when written, since it is meant to add the mechanism. The guard checks only the form. It accepts open or closed issues and doesn't call GitHub.

   The numbered list in the template maps to tiers 1 `type`, 2 `test`, 3 `ci`, 4 `reviewer`, 5 `none-yet`, strongest first. Prefer the strongest that applies.
6. **Links.** Every relative markdown link in these files and in this README resolves to a file or directory in the repo, matched case-sensitively. A `#fragment` isn't checked. Links inside fenced code blocks and code spans are skipped, and so are external URLs (such as `https:` and `mailto:`) and same-file `#anchor` links.

## Change process

1. Open or find a GitHub issue for the rule.
2. Open a PR with the file change **and a new Changelog row** (date, what changed, issue or PR). For a new rule, also add its Index row.
3. Reviewers check each PR against the accepted ADRs and business rules. A PR that contradicts one must cite the change that allows it.

**Approval gate.** Any PR that adds, changes, supersedes or retires an ADR or business-rule file needs the maintainer's explicit approval before merge, except a PR that adds or strengthens Mechanical enforcement lines on ADRs and business rules, and changes no other ADR or business-rule content (see the Approval gate in [`docs/adr/README.md`](../adr/README.md#change-process), which defines adding and strengthening). Removing or weakening enforcement, and any other content change, still needs approval. An additive enforcement edit to a rule still adds its Changelog row, which is part of the edit and not other content. Record the approval like this. Before merging, a PR comment records the maintainer's approval: either the maintainer writes it, or Claude posts it, quoting the maintainer's approval message verbatim with its date. The Changelog row's Issue/PR column cites that PR. If the maintainer merges the PR themselves, the merge is the record.

A Changelog row cites the PR that made the edit. For a change that needs approval, that PR carries the maintainer's approval. An additive enforcement edit needs none, and its row just cites the PR itself.
