# Let check_links read its before and after texts from files in an allow-listed directory

## Context

`logseq_check_links` takes `before` and `after` as inline strings, so the whole text passes through the calling model's context. A caller that wrote the text to a file must also read it back just to paste it. Measured on one linking pass over a roughly 120-line note (a few thousand tokens of prose), the gate call cost about three times the note's size in tokens (read back, paste `before`, paste `after`) to return one verdict. A batch of notes multiplies it, and every skill that links notes pays it. The checks themselves are cheap. The interface is the cost. The issue is #760.

[ADR-0037 (tool-taxonomy-get-find-explore-check)](0037-tool-taxonomy-get-find-explore-check.md) pins the parameter set of every tool: its surface table lists `check_links` as taking `before` and `after`, and `tests/guards/tool-taxonomy.test.ts` fails on any parameter outside `ALLOWED_PARAMETERS`. Two new parameters change that vocabulary and the recorded `tools/list`, so they need a decision of their own.

Positions this decision meets:

- [ADR-0020 (additive-tool-contracts)](0020-additive-tool-contracts.md) and [BR-0004 (additive-tool-contracts)](../business-rules/0004-additive-tool-contracts.md): new optional parameters are the allowed kind of change. Here `before` and `after` stop being `required`, which the next section addresses.
- [BR-0002 (tools-read-only)](../business-rules/0002-tools-read-only.md): reading a file the caller names writes nothing.
- [ADR-0016 (tool-list-size-guardrails)](0016-tool-list-size-guardrails.md): every session pays for the parameters in `tools/list`.
- [ADR-0011 (bounded-calls-and-results)](0011-bounded-calls-and-results.md) and foundations hard rule 5: a file is unbounded input until it is read under a cap. Hard rule 3 names "anything read from disk" as external input to parse at the boundary.
- [BR-0003 (infrastructure-errors-propagate)](../business-rules/0003-infrastructure-errors-propagate.md) and [BR-0005 (report-only-verified-success)](../business-rules/0005-report-only-verified-success.md): a failed read is never an empty text, and a refusal says what happened and how to recover.

This is the first tool that reads a path the caller names, so it is a new surface and not only a new parameter. The server is spawned over stdio by its client and runs with the user's own file permissions. The risk is not that it can read a file the user can read. It is that a client may deny its own file tools a path (a secrets directory, say) and still allow this server's tool, and a model steered by text from the graph could then ask for that path. So the decision is mostly about which files the tool may open.

Options considered:

| Option | Pros | Cons / cost |
|---|---|---|
| A. Add optional `before_path` / `after_path` to `check_links`, each exclusive with its inline counterpart | One fix for every caller. Same checks, same response shape, additive | New parameters in the recorded `tools/list` (ADR-0016 budget, `golden-change`). First tool that reads a caller-named file, so it needs an allow-list |
| B. Keep inline strings; callers run a local script for the text-only checks | No server change | Duplicates the tool's rules in every caller and drifts. The "every ref resolves" check still needs the graph |
| C. A new tool that takes paths | Leaves `check_links` untouched | Adds a tool against ADR-0016's budget and ADR-0037's taxonomy for what is one check |

## Decision

We choose option A: `logseq_check_links` takes two new optional parameters, `before_path` and `after_path`, each exclusive with its inline counterpart. Everything under "Fixed by this decision" is decided here. Everything under "Proposed for the maintainer" is a recommendation of this proposal: it is not decided until the maintainer answers, and that section is rewritten to the maintainer's choices before the status becomes `accepted`.

### Fixed by this decision

1. **The parameters.** `before_path` and `after_path` are optional strings: an absolute path, at most 4,096 characters, not expanded (no `~`, no environment variables, no relative path, since the MCP client picks the server's working directory). Exactly one of `before` and `before_path` is given, and exactly one of `after` and `after_path`. Both or neither of a pair is an `InvalidParameter` that names the pair, raised before any file is read or LogSeq is called. One of each kind is fine (`before_path` with an inline `after`).
2. **The schema says both are optional.** `before` and `after` leave `required`, and the pair rule is the handler's, the way `page` and `uuid` are optional beside `cursor` ([BR-0008 (param-aliases-best-effort)](../business-rules/0008-param-aliases-best-effort.md)) and the period parameters are "exactly one". We don't use `oneOf`: it costs characters in every session and the guard reads parameters under it anyway. Each description says "exactly one of `before` / `before_path`".
3. **BR-0004 and the removed `required`.** Every call that was valid before stays valid and means the same, which is what BR-0004 protects callers from losing. We read dropping `required` from a pair that now has an alternative as additive, and this ADR is the explicit decision for the reviewer line in BR-0004 and ADR-0020 that sees a changed `required` list in the diff of `tests/data/parity/tool-list.json`. The guard in `tests/guards/tool-list.test.ts` that holds a canonical parameter `required` is for aliased tools (ADR-0020), and `check_links` has no alias.
4. **Same checks, same result.** The file's text is the text. The four checks, `ResultMeta`, the budget cut of `refs.resolved` and the response shape do not change, and the tool makes the same LogSeq calls (one Datalog query for the distinct `[[terms]]`, none without terms). A file adds no call and no cursor. The text is the file as it is: decoded as UTF-8 with no trimming and no newline conversion, so a file and the inline text it holds give the same verdict. An empty file is an empty text, as an empty string is today.
5. **The same cap.** A file holds at most `MAX_TEXT_CHARS` (50,000) code points, the cap of the inline text and of the advertised `maxLength`. Reading is bounded before it is decoded: the server reads at most 4 bytes per allowed code point plus one byte (200,001) and refuses a file that has more. A file that isn't valid UTF-8 is refused and is never decoded lossily, since a replacement character would change the prose check. The read has a timeout (foundations hard rule 5), because a path can sit on a network mount.
6. **Which files.** The path is resolved, with every symlink followed, to its real location. It is read only when the resolved path lies under a resolved allowed directory (a component-wise prefix, not a string prefix, so `/tmp/jobs-evil` is not under `/tmp/jobs`) and the opened file is a regular file. Directories, devices, FIFOs and sockets are refused. The server checks the kind of the resolved path, opens it read-only, and checks the opened handle's kind and size before it reads, so a file swapped for another kind between the checks is refused (the timeout of the previous point covers an open that blocks). Residual risk we accept: someone who can already write inside an allowed directory could race a swap of a parent directory, or leave a hard link there to a file they can read. That is the access the allow-list is meant to confine to, and a hard link needs more access than a copy.
7. **Refusals never return file contents.** A refusal is an `InvalidParameter` for the parameter. It names the path as the caller gave it, one reason from a fixed list (not absolute, not a file the tool may read, too large, not valid UTF-8) and the allowed directories, so a caller can recover (BR-0005). It never carries the file's contents, where a symlink pointed, or whether a path outside the allowed directories exists: a path outside and a path that doesn't exist both get the one "not a file the tool may read" reason. A read error on a file inside the directories that is not the caller's to fix (an I/O error) is propagated as an error, never turned into an empty text, because an empty `before` would give a wrong verdict (BR-0003).
8. **The allow-list is the boundary, not the refusal rule.** A verdict quotes short stretches of the text: `prose.firstDifference`, `brackets.nested.excerpt`, and the `[[terms]]` it lists. With inline text the caller supplied those. With a path they come from the file, so a caller that may name a `before_path` and also controls `after` can move the first difference along and read the file a stretch at a time. We accept this for files in an allowed directory, which hold what the caller wrote there, and we do not try to filter the echo: the directories are the only thing that keeps the tool from being a read primitive anywhere else, and the allowed set is kept small for that reason (below).
9. **Read-only, and the annotations stay.** The tool opens files for reading and never creates, truncates or deletes one. [BR-0002 (tools-read-only)](../business-rules/0002-tools-read-only.md) holds. `readOnlyHint: true`, `idempotentHint: true` and `openWorldHint: false` stay accurate: a call has no effect and repeats safely, and its result varies with the file the way it already varies with the graph. BR-0002's sentence that "the result depends only on LogSeq's state" gets a one-line clarification, with a Changelog row, in the implementation PR, so it needs the maintainer's OK there too.
10. **One tool, one pair.** Only `check_links` takes a `_path` parameter. The word joins ADR-0037's vocabulary as "a text parameter's `_path` twin: a file holding the same text". Any other tool that reads a caller-named file, or a `_path` twin on any other parameter, needs a new ADR. If a network transport is ever added to the server (today it is stdio only, `src/main.rs`), the path parameters must be off on it by default and that ADR must say so.
11. **How ADR-0037 is changed.** ADR-0037 stays `accepted` and is not edited, the form ADR-0038 took when it changed ADR-0037's `limit` and `offset` vocabulary. This ADR is the change a reviewer cites. The implementation PR cites it in the comment above `ALLOWED_PARAMETERS`, since ADR-0037 can't carry a pointer.

### Proposed for the maintainer

These four are open questions of the issue. Each states what this proposal recommends and why. None is decided until the maintainer says so.

**P1. Amend or supersede ADR-0037. Proposed: neither. A new ADR that changes its vocabulary and leaves it `accepted`.**
- The README lets an accepted ADR change in three ways: its status and a pointer to a replacement, a pinned citation of a deleted file, and its Mechanical enforcement section. It does not allow rewording the Decision, which is where the surface table lives, so an in-place "amendment" of the table is not a form the README has.
- Superseding is the other form it has. It would mark the whole taxonomy (four types, the names, the aliases, the vocabulary) `superseded by` an ADR that must then restate all of it, to change one row. Guards, business rules and comments cite ADR-0037 as the standing taxonomy and would point at a superseded record.
- ADR-0038 met the same shape (it changed ADR-0037's vocabulary for paging) and chose this form, noting that the status vocabulary has no "superseded in part". This proposal follows that precedent. The one edit ADR-0037 may take is a new `test:` line in its Mechanical enforcement section once the guard carries these parameters, which the README allows without approval.

**P2. How the allow-list is set. Proposed: the platform temp directory by default, and an optional environment variable that adds directories. Not the graph directory by default.**
- The default allowed directory is the platform temp directory (`std::env::temp_dir()`, which follows `TMPDIR`), and nothing else. A caller that writes its note to a scratch file puts it there, and that is the case that costs the tokens.
- `LOGSEQ_MCP_FILE_DIRS` is a path list (the platform's separator, `std::env::split_paths`) of further directories, for a job scratch directory or a graph. It adds to the default and never replaces it. It is read once in `src/env.rs` into the typed `Env` with the other settings (`tests/env_reads.rs` allows no other read) and each entry must be an absolute path to a directory that exists, or startup fails with the config error, as a bad config file does. The launcher script `exec`s the binary, so it passes the variable through and needs no change beyond naming it in its header.
- The graph directory is not in the default because LogSeq's answer would be its only source (`logseq.App.getCurrentGraph`, the `path` of `get_graph`), which costs one more call on every path use and so raises a call ceiling, and which names a path on LogSeq's host, not necessarily the server's. A server that trusts an upstream answer to widen what it may read is a boundary the allow-list should not have. It also puts the whole graph directory in reach of the echo in point 8, including `logseq/` settings and any attachment. A user who wants a graph or a job directory sets the variable, and that choice is theirs and visible in their config.
- The alternative, a fixed list in code (graph directory plus temp directory), has no setting and no startup failure mode. It costs the call and the trust above, and it can't name a job scratch directory, which the issue lists.

**P3. The suffix. Proposed: `_path`, as `before_path` and `after_path`.**
- A `file` suffix would collide with LogSeq's own word: a page's file is its backing markdown file, and a "file-less page" is already a term in this server (the resolver, `check_links`). `_path` says it is a location on the server's filesystem, which is also what `path` means in the `get_graph` result.
- ADR-0037's vocabulary has no term for files, so this adds one (point 10). The pair stays next to its inline twin when the parameters are listed.

**P4. Remote or cloud sessions. Proposed: no change to the answer, and the description says where the path must be.**
- The server runs over stdio, so it always runs where its client spawned it. In the usual case the caller's file tools and the server share a filesystem and the temp directory is the same one. A cloud session of this repo can't run the tool at all (it needs LogSeq, [`remote-session`](../../.claude/skills/remote-session/SKILL.md)).
- It fails where a client keeps its file tools in a sandbox the server isn't in. The path then doesn't resolve for the server, the refusal names the allowed directories, and the caller falls back to the inline text. Because the parameters are optional, nothing that works today stops working.
- The description says the path is on the machine that runs the server. The skills tell a caller to prefer paths for a text it already holds in a file, and the inline form for a text it only has in context.

## Consequences

- Easier: a linking pass no longer pushes the text through the model, and the saving applies to every client and skill. The caller sends two short paths and reads one verdict. A skill that links a batch of notes writes each to a scratch file once.
- Harder: the server gains a file-read surface, which needs the allow-list, its parsing and its tests, and the echo in point 8 means the allow-list's size is a security decision. The recorded `tools/list` and the goldens change, so the implementation PR needs the maintainer's `golden-change` label.
- Tool-list size (ADR-0016): two parameters with one-line descriptions add about 230 characters, less the `required` list that goes. The live list is 15,507 of the budget's 17,800 characters, and the description (255 of 400 characters) takes the sentence about paths inside the cap. No budget is raised. The implementation PR measures it.
- Calls: none added. The call-count tests keep their ceilings, and a path call makes the calls an inline call with the same text makes.
- No new dependency is expected: `std::fs` and `std::path` cover the canonical path, the handle's metadata and the bounded read (foundations hard rule 7). If the implementation finds it needs a crate, it is vetted in its own PR.
- A recorded design intent for the implementation, not a requirement of this ADR: a path is parsed once into a type that exists only after the allow-list check (foundations 4.1, 4.2), so the code that reads a file can't be handed an unchecked string.
- Touches: `src/tools/check_links/` (arguments, a file-read unit, tests), `src/env.rs` (if P2 is accepted), `tests/guards/tool-taxonomy-rules.ts` (`ALLOWED_PARAMETERS` for `check_links`), `tests/data/parity/tool-list.json`, `docs/tool-behaviour.md`, `docs/tools.md`, the `check` tool reference and the concept-linking skill under `skills/logseq-skills/`, and the launcher script's header if P2 is accepted. ADR-0037 and BR-0004 are not edited. BR-0002 takes the one clarification in point 9.
- Windows isn't in the first release (ADR-0035). The comparison of resolved paths must be settled, `\\?\` prefixes included, in the PR that adds it.
- The follow-up work is a Task, filed after acceptance (the issue's acceptance list), with the `golden-change` OK recorded on its PR.

## Status

proposed

Date: 2026-12-10

## Mechanical enforcement

- test: `tests/guards/tool-taxonomy-rules.ts` (`ALLOWED_PARAMETERS` fails any parameter a tool's row doesn't list, so `before_path` and `after_path` fail until the implementation adds them to `check_links` and to no other tool, which is the `test:` for "only `check_links` takes a `_path` parameter")
- test: `tests/guards/tool-list.test.ts` (the recorded list and the ADR-0016 budget hold the cost of the two parameters)
- none-yet: #760 (the Rust tests of the refusals, added by the implementation Task that this issue files after acceptance: a path outside the allowed directories, a symlink that escapes, a directory, a device or FIFO, an oversize file, invalid UTF-8, a relative path, both or neither of a pair; and that a refusal carries no file contents and no resolved target)
- reviewer: The allow-list, and that exactly one of each pair is given, are reviewed in the PR that implements this, and any other tool that takes a path has a new ADR.
