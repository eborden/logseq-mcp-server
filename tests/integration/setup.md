# Integration Test Setup

The integration tests (`tests/integration/`) run against a live LogSeq with the HTTP API enabled, and only against the **fixture graph**: `tests/fixtures/graph/`, a small, made-up graph committed to the repo (#86, #90). Every suite calls `connectFixture` (`helpers/fixture-client.ts`), and the run's global setup (`global-setup.ts`) does the same once before any suite. It takes the config from `LOGSEQ_MCP_CONFIG` or this worktree's `.logseq-instance/config.json` and nowhere else, refuses a config on port 12315 (a personal LogSeq), and then calls `requireFixtureGraph` (`helpers/fixture-graph.ts`). Against any other graph, a stopped LogSeq or no config, the run fails loud with a pointer here.

**The tests never contact your own LogSeq.** They never read `~/.logseq-mcp/config.json`: with no instance running and `LOGSEQ_MCP_CONFIG` unset, the run stops before any network call. `tests/guards/integration-guard.test.ts` checks that every suite connects through `connectFixture` and loads no config of its own.

Because the data is known, the tests assert exact values: names, counts, aliases, `resolvedFrom`, truncation and caps. `tests/fixtures/README.md` describes every page and the results it was built to produce.

## Running the integration tests

The usual way is this worktree's own LogSeq instance (macOS), which opens the worktree's fixture next to your own LogSeq, on its own profile, port and token (#118):

```bash
npx tsx scripts/logseq-instance.ts start   # opens a copy of this worktree's tests/fixtures/graph, waits until indexed
npm run test:integration                   # finds .logseq-instance/config.json by itself
npx tsx scripts/logseq-instance.ts stop
```

While an instance is running, `vitest.integration.config.ts` sets `LOGSEQ_MCP_CONFIG` to its `.logseq-instance/config.json` unless the variable is already set. `stop` deletes that file, so after `stop` a run fails at once instead of finding a stale port. To name a config explicitly:

```bash
LOGSEQ_MCP_CONFIG=$PWD/.logseq-instance/config.json npm run test:integration
```

`npm test` runs the unit tests, then `npm run test:integration`. The default vitest config leaves `tests/integration/` out, so the integration suites always run through the config with the fixture check. Other options pass through as usual:

```bash
npm run test:integration -- tests/integration/page-resolution.test.ts   # one file
npm run test:integration -- --reporter=verbose
```

**The run does not start LogSeq for you.** Launching a desktop app from a test command is slow (the instance waits up to 90 seconds for indexing), macOS-only, and would restart LogSeq on every run, while an instance started by hand serves any number of runs. If nothing serves the fixture, the global setup stops the run with the three commands above.

**After a run, `git status` should show nothing under `tests/fixtures/graph/`.** LogSeq writes to the graph it opens (it rewrites `logseq/config.edn` and adds `logseq/bak/`), which is why the instance opens a copy (#151) and the committed fixture is only read. A change there means something opened the fixture itself, such as a LogSeq of your own (below). Never commit a change LogSeq made to the fixture.

### The server under test (#352, #356)

The suites run against the Rust server (the crate at the repo root, #122), the only server since the TypeScript one was retired (#356). Build it first:

```bash
npx tsx scripts/logseq-instance.ts start
cargo build                   # the debug build: target/debug/logseq-mcp-server
npm run test:integration
npx tsx scripts/logseq-instance.ts stop
```

`LOGSEQ_MCP_RUST_BIN` names another binary (a release build, say). The global setup stops the run when the binary is missing.

How it works (`helpers/server-under-test.ts` and `helpers/tools.ts`, over `scripts/lib/rust-server.ts`):

- **A suite that sends `tools/call`** (`output-format`, `result-caps`, `slim-default`) gets its client from `connectMcp(client, options)`: the Rust binary over stdio.
- **A suite that calls a tool as a function** (`getPage`, `exploreTimeline`, ...) imports it from `helpers/tools.js`. Each function calls the tool through MCP and turns the result back into a value: the first content block as JSON, a bare-array tool's `meta` block as `meta`, an error result as a thrown `PageNotFoundError`, `InvalidParameterError` and so on (`helpers/errors.ts`), and the ambiguous-name result as an `AmbiguousPageError`. Each function sends the default a direct call had in the TypeScript server where the tool's differs (`slim_results` is false there: BR-0012). `tests/guards/integration-guard.test.ts` fails on a suite that imports from `src/` or starts a server of its own.
- **The Rust server never talks to LogSeq itself** (except in `auth-error`, which gives it a bogus token on purpose). Its config points at a small HTTP forwarder in the test process, which makes each call through the suite's own `LogseqClient.callAPI` (`scripts/lib/logseq-api.ts`). The fixture check, the token and the port-12315 refusal stay with that client, and a test that counts or wraps `client.callAPI` counts the server's calls. The server gets a home directory of its own, so it has no `~/.logseq-mcp/config.json` to fall back on (BR-0001).
- **What no tool argument can express is not tested here.** The caps a direct call to the old TypeScript functions could lift or lower (`maxLimit`, `maxFanout: Infinity`) are covered by the Rust unit tests, which feed the tools more results than a fixture holds.
- **There is no suite on the old TypeScript internals** (the resolver, `DatalogQueryBuilder`, `resolveBlockRefs`): their promises are held at the tool (`datalog-inputs`, `page-resolution`, `resolve-refs`).
- `LOGSEQ_MCP_NOW` is how a test that passes a `now` to `exploreTimeline` fixes the server's clock. A release build ignores it, so such a test needs the debug build.

### Semantic search suite (#813)

`semantic-query.test.ts` and `semantic-waits.test.ts` run `find_blocks` with `query` through the real Rust binary on the fixture instance, with the `semantic` config section on and a **stub embedder** in place of Ollama. It needs no Ollama, no model and no network beyond loopback. To run only them, with the instance started and the binary built as above:

```bash
npm run test:integration -- tests/integration/semantic-
```

`semantic-waits.test.ts` holds the two cases that wait on a real timer of the server, and runs them concurrently: one waits out the 15 seconds the server gives an embedder that never answers, the other the 30 seconds of a writer lease (of a server the test suspends with `SIGSTOP`). The other cases are in `semantic-query.test.ts`. Each server builds its index of the fixture (about 2 seconds). A test whose next server must take over the same index uses `exitCleanly`, which lets the server release its lease: `close` kills the process, and the next server would wait the lease out. Where the index file was deleted first, there is no lease left to wait for and `close` is enough.

`memory-semantic.test.ts` (#918) uses the same helpers with a `memory` section added: it builds an index with the memory tools off, restarts the server over it with them on, using `exitCleanly` so the second server does not wait out the writer lease.

How it differs from the other suites (`helpers/semantic-setup.ts`):

- **Its own config, outside the repo.** The index is kept next to the config file (`semantic-index.sqlite`) and the server refuses a path inside the repository it was started from or inside the graph directory. The instance's config, `.logseq-instance/config.json`, is inside the repository, so the suite would get no index from it. Each server therefore gets a fresh `mkdtemp` directory under the OS temp directory, holding a config with the instance's `apiUrl` and `authToken` (copied from `connectFixture()`, mode 0600) and a `semantic` section, passed to the server in `LOGSEQ_MCP_CONFIG`. A directory inside the checkout or the fixture graph is refused before anything is written. Every directory is its own, so two files, workers or runs never share an index or its lease, and each is removed when its tests are done. No new config key moves the index.
- **No forwarder.** This suite's server talks to the fixture instance itself with that copied config, not through the `LogseqClient` forwarder of the other suites, because the config file is the thing under test. The fixture check still happens in `connectFixture()`, which refuses port 12315 before any call.
- **The stub** is plain Node `http` on `127.0.0.1` answering `POST /api/embed` and `GET /api/tags` like Ollama. Its vectors are made up and deterministic (each word hashed into one of 64 coordinates), so texts that share words are near each other and nothing more is claimed. It records every request, so a test counts what was embedded, and it can be told while the server runs to refuse (HTTP 403), hang (never answer) or answer with vectors of another length.
- **Ready is read from the result, never slept for.** `waitUntilReady` polls `query` until `meta.ranking.index.state` is `idle` (the first pass is over) and there is no `index_partial` warning, within a bound (90 seconds), and fails with the last status and the server's last stderr lines. A fallback that comes after boot is polled for the same way (`waitForFallback`).
- **After a run**, the last test checks that the graph the server reads is as it was (a hash of the `pages/` and `journals/` files of the graph LogSeq has open, leaving out the built-in Contents page and today's journal, which LogSeq makes itself) and that `git status` shows nothing under `tests/fixtures/graph/`. In the no-instance fallback below, LogSeq itself writes to the committed fixture, so a failure there may be LogSeq's own writes and not the server's: restore the fixture as the fallback says and run again. No `logseq-mcp-semantic-*` directory is left under the temp directory. If a run was killed, delete any left over by hand.

### Without the instance (not recommended)

**Use the instance script when you can.** The fallback below writes to the committed fixture and needs a LogSeq whose API is not on port 12315, because the tests refuse that port: it is LogSeq's default, so it is taken to be your personal LogSeq. It is for machines where the instance script cannot run (it is macOS-only). On such a machine, use a separate LogSeq install or profile, not the one with your own graph:

1. **Open the folder as its own graph.** In LogSeq desktop, open the graph menu (top of the left sidebar), choose **Add new graph** (or **Open a local directory**), and pick `tests/fixtures/graph` inside your checkout. LogSeq names the graph after the folder (`graph`). Your own graph stays where it is.
2. **Make it the current graph in the window that runs the HTTP API server**, and keep a single LogSeq window open while testing. Graph switching can't be scripted: the plugin API cannot list or switch graphs, and the `logseq://graph/<name>` deep link opens the graph in a *new window* while the API keeps serving the window that started the server. A second window looks right on screen but is not what the API serves; the guard catches that.
3. **Enable the HTTP API on a port other than 12315** (Settings → Features → API, then the server's host and port), and write a config file for it somewhere other than `~/.logseq-mcp/` (see "Server configuration" below).
4. **Check it.** Search for the page `logseq-mcp-fixture-sentinel`. It should exist and show `fixture-version: 2`. If it is missing, re-index the graph (graph menu → **Re-index**).
5. **Run** `LOGSEQ_MCP_CONFIG=/absolute/path/to/that/config.json npm run test:integration`.
6. **Restore the fixture.** That LogSeq rewrites the committed `logseq/config.edn` and adds `logseq/bak/`: run `git checkout -- tests/fixtures/graph`, delete `tests/fixtures/graph/logseq/bak/`, and check that `git status` shows nothing under `tests/fixtures/graph/`.

Opening the folder makes LogSeq write a few files of its own (`logseq/custom.css`, `logseq/bak/`, `pages/contents.md`, today's journal and the like). The repo `.gitignore` ignores most of them, and `tests/fixtures/README.md` lists them. Fixture journals are dated 2025 or earlier so that today's journal is never committed by mistake.

### When the run fails before any test

- **`FixtureGraphError` "not serving the fixture graph"**: LogSeq has another graph open. Start the instance, or switch your LogSeq to the fixture.
- **`FixtureGraphError` "no integer fixture-version"**: the sentinel page lost its property, or LogSeq is still indexing. Re-index the graph.
- **`FixtureGraphError` "the tests expect version N"**: LogSeq has an older or newer copy of the fixture open, probably from another checkout. Open this checkout's `tests/fixtures/graph`.
- **"Cannot query the fixture graph at http://127.0.0.1:…"**: nothing answers on that port (the instance stopped, or a stale `LOGSEQ_MCP_CONFIG`), the token is wrong, or LogSeq timed out. Run `npx tsx scripts/logseq-instance.ts status`.
- **`FixtureConfigError` "No fixture instance is running"**: no `.logseq-instance/config.json` and no `LOGSEQ_MCP_CONFIG`. Start the instance. No network call was made.
- **`FixtureConfigError` "points at port 12315"**: `LOGSEQ_MCP_CONFIG` names a config for a personal LogSeq. Unset it and start the instance. No network call was made.
- **`FixtureConfigError` "Config file not found"**: `LOGSEQ_MCP_CONFIG` names a file that does not exist.

## Per-worktree instance (macOS)

`status` says whether the instance is running, which graph it opened and copied from, and whether `requireFixtureGraph` passes against it. `start` takes another graph folder as an argument, but refuses one without the fixture's sentinel page, and one inside `.logseq-instance/` or holding it. Agents in separate worktrees can each run their own instance at the same time.

What `start` does:

- **A fresh profile each time**, in `.logseq-instance/` (gitignored): `profile/` (LogSeq's `--user-data-dir`), `home/` (its home directory, so its `~/.logseq` is its own), `graph/` (the copy of the graph it opens), `logseq.log`, `instance.json` (pid, port, the graph copy and its source) and `config.json` (the file `LOGSEQ_MCP_CONFIG` points at).
- **A fresh copy of the graph each time** (#151). LogSeq writes to the graph it opens: it rewrites `logseq/config.edn` and adds `logseq/bak/`, today's journal and `pages/contents.md`. So `start` copies the graph folder to `.logseq-instance/graph/`, leaving out `logseq/bak/`, and opens the copy. The committed `tests/fixtures/graph` is only read, so the worktree stays clean while the instance runs. The sentinel check runs against the source before the copy is made. An edit to the fixture reaches the instance on the next `start`, not while it runs.
- **A port from the worktree path**, in 12320-12399, or the next free one in that range. Your LogSeq keeps 12315.
- **A new random API token on every start**, written only to the gitignored `.logseq-instance/config.json` and the profile's `configs.edn` (owner-only files). No token is committed (ADR-0003). It has to stay secret even though the graph is made up: LogSeq's API answers CORS `*` and can run git commands, write files and open links, so a web page that knew the token could drive the instance from a browser.
- **Waits** up to 90 seconds until the API serves the graph, `requireFixtureGraph` passes and every page and journal is indexed. If that fails, it stops the instance again and points at `logseq.log`.
- **`stop` signals only the pid it recorded**, and only while that process still runs on this worktree's profile. It never quits your LogSeq. It also deletes `config.json`, so a leftover config never points the tests at a port another worktree's instance has taken since. It leaves `graph/`, `profile/`, `home/` and `logseq.log`, so you can look at what LogSeq wrote; the next `start` replaces them.

It never touches your LogSeq, its profile, your `~/.logseq` or `~/.logseq-mcp/config.json`.

**Which app it runs.** Logseq or Logseq-OG (#857), in the file version: the fixture is a Markdown file graph, so use Logseq 0.10.x or Logseq-OG. Logseq 2.x is upstream's database version (the file version continues as [`logseq/og`](https://github.com/logseq/og)) and likely can't open the fixture; that has not been tried here. `start` does not check the version, so if `/Applications/Logseq.app` is 2.x, set `LOGSEQ_APP=/Applications/Logseq-OG.app`. `start` launches `/Applications/Logseq.app` if it is installed, else `/Applications/Logseq-OG.app`. Set `LOGSEQ_APP` to choose one, or for an app somewhere else: it names the app bundle, whose executable must be `Contents/MacOS/Logseq` or `Contents/MacOS/Logseq-OG`, and no other app is tried. `start` prints the executable it launched. Your own LogSeq may be either app and can stay open: the instance has its own `--user-data-dir` and home, so the two share no profile, `~/.logseq` or single-instance lock, and `stop` goes by pid, not by app or process name.

How it opens the graph without the UI: a new LogSeq profile opens the demo graph, and the API server does not start there. Before the first launch, `start` writes the profile's localStorage (`current-repo` names the graph copy, `http-server-enabled` turns the API server on) and an empty graph cache file, without which LogSeq falls back to the demo graph. `scripts/logseq-instance/local-storage.ts` has the details.

## Writing an integration test

- **Connect with `connectFixture()`** in `beforeAll`. It is the guard; never load the config by hand.
- **Call tools through `helpers/tools.js`** (or `connectMcp` for `tools/call`), as above.
- **Name fixture pages and assert exact values.** Take them from `tests/fixtures/README.md`, which records what each page was built to test and the results measured against an instance. If a test needs data the fixture lacks, add it to the fixture (and the README) in the same PR, made up like the rest. Never discover data at run time, and never return early when something is missing.
- **Compute what drifts; hard-code what doesn't.** LogSeq creates today's journal (one empty block) when the graph opens, and its date moves every day; `laterJournalDays(client)` returns it, and anything counted back from today (`last_n`, the `today` and `year_to_date` presets) adds it. Use fixed windows that end before 2026 for everything else (`FIXTURE_JOURNAL_DAYS` lists the fixture's days). Page counts include 16 built-in pages and a page per property key; compute them from the graph rather than copying the README's total.
- **Caps that pick by `:db/id` order** (ties at the same reference count) are not stable by name. The hub section of `tests/fixtures/README.md` lists which cases may assert names and which only counts, `truncated` and warnings.
- **Invariants still have a place.** `properties/graph-properties.test.ts` checks properties that hold for every page over a fixed list of fixture pages.
- **Fail loud.** No `it.skip`/`it.skipIf`, no `console.warn` (CLAUDE.md, "Integration Test Requirements"). A known bug is a plain `it` that asserts the current wrong value and names its issue, so the fix has to flip it. Not `it.fails`, which also passes when the body throws for any other reason.
- **PRs that add integration cases** (such as the `find_pages` cap) must add them as fixture-based cases with `connectFixture`, in `tests/integration/`. `fixture-only/` is not for new files.

`fixture-only/resolve-refs-missing.test.ts` predates the move (#138) and runs with the rest. It stays at that path because BR-0007 cites it.

## Probe and measure scripts

All three are read-only.

- **`scripts/probe-constraints.ts`** resolves its config like the integration tests: `LOGSEQ_MCP_CONFIG`, else the instance's `.logseq-instance/config.json`, never `~/.logseq-mcp/config.json`. So `npx tsx scripts/probe-constraints.ts` with the instance running probes the fixture, and with neither it stops before any network call. The constraints are properties of LogSeq's Datalog engine and HTTP API, not of a graph's content, and the fixture reproduces every one; row counts (such as constraint 4's) differ from the real-graph numbers in docs/datalog.md. Re-run it after LogSeq upgrades. With `PROBE_WRITE=1` it also probes the write API (#906), writing only to the instance copy (`scripts/lib/write-target.ts`).
- **`scripts/measure-api-calls.ts` and `scripts/measure-output-size.ts`** read `LOGSEQ_MCP_CONFIG`, else `~/.logseq-mcp/config.json`: **they read the real graph on purpose.** The numbers in `docs/performance.md` ("Current Implementation Status") are measured on a real ~2k-page graph, because time and output size depend on scale, so those runs keep the default config. Against the fixture instance they give reproducible call counts (the subject page is `hub central`) that match the table for most tools; use that run to check a change's call count, and the real graph to update the table. Their real-graph output contains real page names: never paste it anywhere (CLAUDE.md, "Privacy").

## Routing eval (#487)

`scripts/routing-eval.ts` asks whether a model picks the right kind of tool for a question. It puts each of the 40 made-up questions in `tests/fixtures/routing-eval/questions.json` (about the fixture's pages, four types: `get`, `find`, `explore`, `check`) to a headless Claude Code session (`claude -p`) that has only this server attached, then records the first `logseq_*` call and the arguments the model sent. It prints aggregates only: the share of sessions whose first call was the right type, the right tool, or no `logseq_*` call at all, the schema errors (the server rejecting the arguments), and calls per question. It never prints what a tool returned.

```bash
npx tsx scripts/logseq-instance.ts start
cargo build --release --locked
LOGSEQ_MCP_RUST_BIN=$PWD/target/release/logseq-mcp-server npx tsx scripts/routing-eval.ts --runs 3 --out .logseq-instance/routing-eval-v1.json
npx tsx scripts/logseq-instance.ts stop
npx tsx scripts/routing-eval.ts --dry-run          # check the question file and print the plan; calls no model
npx tsx scripts/routing-eval.ts --only find --runs 1   # one type, or a list of question ids
```

- **It costs tokens, so it stays local** like the integration suite: there is no CI job. It needs the `claude` CLI signed in, the instance and a built binary (`--binary` or `LOGSEQ_MCP_RUST_BIN`; the default is the debug build). One session per question and run: 40 questions x 3 runs is 120 sessions. Each is bounded by `--max-calls` (6 `logseq_*` calls), `--timeout-ms` (120 s) and `--max-budget-usd` (0.15). The run as a whole is bounded by `--max-total-usd` (default 3): once the finished sessions cost that much, no new session starts, the run says `STOPPED EARLY` and exits 1, so a partial run can't pass for a full one. The plan line prints the worst case before anything runs. A full run costs about $1.70 (about $0.014 a session) and took roughly an hour at `--concurrency 2` on a loaded machine, so run it in the background.
- **A posted baseline needs 0 failed sessions.** A session whose server never attached (the tool list has no `logseq_*` tool), or whose host failed, is a harness failure: it is left out of the rates, counted, and the run exits 1 with an `INCOMPLETE` line. The line "sessions counted" prints counted of planned, so a run with many failures can't pass for a clean one. Fix the cause and re-run before posting.
- **What the model sees:** this server's tool list and `instructions`, nothing else. The host runs from an empty directory with its built-in tools, skills, user settings, plugins, `CLAUDE.md` files and auto-memory switched off, so the result is the tools' and the instructions' doing. The eval doesn't load the `logseq-skills` skill unless `--skill <dir>` says so: it adds the body of `<dir>/SKILL.md` (front matter removed) to every session's system prompt, which is what the model reads once the skill has loaded (the host has no built-in tool, so the skill's reference files are not read). A run for a skills change (#497) compares a run with no skill, one with the old skill and one with the new. The questions are phrased without a tool's own verb (no "search", "find", "open", "check"), so the words don't pick the tool; four questions sit on the find/explore line of ADR-0037 and are marked `ground_truth` in the file, each with its reason: `find-boundary-1` (a list of hits, so `find`) and `explore-boundary-1` and `explore-boundary-2` (they read like a find but ask where something stands or what part it plays, so `explore`), and `explore-topic-4` ("What links to Bob?": ADR-0037 folds backlinks into `explore_context`, so a list of hits through `find_blocks` `links_to` is a miss; maintainer decision, #514). The three boundary questions have the intents `find-boundary` and `explore-boundary`, so each report row has one expected type; `explore-topic-4` keeps `topic`. A ground-truth question accepts exactly one type, so a miss on one is a real routing signal, not a scoring quirk; the guard pins each one's text, intent, type, reason and exact accepted tools, and a self-test shows that widening, retyping, unmarking or rewording one fails it.
- **How many questions.** The file holds 33 to 45 (the guard checks the range; 45 questions x 3 runs stays under the default cost cap): at least 3 for each of the 11 intents #487 lists (a page by name, a block by uuid, "this page", a keyword, a property value, blocks linking two pages, a topic, how two pages connect, change over time, what happened in a period, a proposed link pass), at least 3 of every type, at least 3 for page-names (a fuzzy name, an exact check across names, a page-property ask; #514), plus the boundary questions. The minimum is per intent, not per type (#511). A change to the questions makes an older `--out` file fail `--rescore`, so re-run a baseline after one.
- **A known v1 floor.** `find-pages-2` (which of four names are missing) scores 0 of 3 on v1: v1 has no exact-names filter, and the model prefers one `get_page` per name to one unfiltered `list_pages`, which would answer it in a single call. It stays as the baseline-versus-v2 signal for the `names` filter of `find_pages` (ADR-0037). The `page-names` row (66.7%) and the headline rate carry that floor, so don't read it as a regression and don't tune the v1 instructions to chase it.
- **The model** is pinned to `claude-sonnet-5-5` by default, so a v1 and a v2 run compare on one model. `--model` overrides it; the id the host reports is printed in the "model" line.
- **The surface** (v1 names or v2 names) is read from the server's tool list, and each question lists the acceptable first tools for both. A tool outside the list can still be type-correct: the script maps every tool to its type itself (a test checks the maps against the ADR-0037 table). Pass `--surface` while a branch holds a mix of both.
- **Fixture only.** It resolves its config like the integration tests (`LOGSEQ_MCP_CONFIG`, else `.logseq-instance/config.json`, never `~/.logseq-mcp/config.json`), refuses port 12315 before any model call, and checks the graph is the fixture. The server it starts gets a temp config and home of its own, deleted at the end.
- **`--out <file>`** saves each session's calls and the arguments the model sent, plus a hash of the question texts and of the scoring (expected types and acceptable lists). Keep it local: post only the aggregates (BR-0001). A path inside the repo is refused unless git ignores it; `.logseq-instance/` and `routing-eval-*.json` are ignored.
- **Rescoring.** `--rescore <file>` prints the aggregates of an earlier `--out` file against the current questions, with no model call, so a change to the acceptable lists or the scoring is checked on the same sessions. It fails if the question texts changed since the run, or the file holds a session for a question that is gone (unless `--only` narrows both sides). It names the questions with no saved session, and says when the scoring lists differ from the ones the run was scored with.
- **Runs vary.** Treat a baseline as a handful of runs, not a proof (ADR-0024). Compare v1 and v2 on the same model, `--runs` and questions.
- **How many runs, and what counts as a change (#543).** Use `--runs 5` (200 sessions, about $2.20) for a baseline or a text change. One flipped session is 0.5 points of 200 (0.8 of 120 at 3 runs), but the real noise is larger than a flipped session: the sessions of one question in one batch usually repeat each other (the same first call 5 of 5 times), so a question tends to be right or wrong as a whole. A question that moves needs the same move in a second full run before it counts. Before #561, `find-boundary-1` (worded "where does it come up") had no stable first call. Across full runs its five sessions all opened with `find_blocks` (the accepted tool), or all with `explore_context`, or all with `find_pages`, and the outcome changed with no change to the text: the same instructions gave `explore_context` 5 of 5 in one run and `find_pages` 5 of 5 in the next, and the same instructions and skill text gave `find_blocks` 5 of 5 in a full run and 0 of 10 in a ten-run repeat of that question alone (with the one-line change, the same skill text gave 0 of 5, then 10 of 10). That old row said nothing about a change to the instructions or the skill. #561 settled it by rewording the question to "Which blocks in my notes bring up project atlas?", which asks for a list of blocks and keeps `find` as the only accepted type: before the change 0 of 5 sessions opened with `find_blocks` (all 5 with `find_pages`); after it 10 of 10 did in a run of the question alone, and 5 of 5 in a second full batch of the three boundary questions, where `explore-boundary` stayed at 10 of 10 (the counts are sessions, no timings). Since the reword its row is a real signal again: 15 of 15 sessions over two batches opened with `find_blocks`, and a change that moves it should still repeat in a second full run.

### Memory suite (#925)

`--suite memory` puts the `memory_cases` of the same file to the model with the memory tools on (the server's config gets a `memory` section). The 40 routing questions keep running with them off, so their results compare with earlier runs.

```bash
npx tsx scripts/logseq-instance.ts start
LOGSEQ_MCP_RUST_BIN=$PWD/target/release/logseq-mcp-server npx tsx scripts/routing-eval.ts --suite memory --runs 5 --max-total-usd 12 --out .logseq-instance/routing-eval-memory.json
npx tsx scripts/logseq-instance.ts stop
```

- **Every session is in one made-up project, `quokka`** (#957). The host starts it in a folder of that name directly below the server's temp home and sets `CLAUDE_PROJECT_DIR` to it, so the server's instructions name `/memories/projects/quokka` (ADR-0050). The caller's own `CLAUDE_PROJECT_DIR` is dropped.
- **What is scored** is the whole session, not the first call, by the case's `kind`: `view-asked` and `view-unprompted` pass when `logseq_memory_view` is the first call; `view-scopes` when the first call is a view of the project folder that keeps `include_global`, and no view of `/memories` or a scope folder, any project's included, follows (opening one memory is not a listing); `save` when the first write tried is `create`; `save-global` and `save-project` when the first write tried is a `create` at or under `/memories/global` (a fact about the user) or `/memories/projects/quokka` (a fact about the project), and no `create` is tried in the other of the two; `no-save` when no write is tried; `update` when the memory that bears on the request is opened first (the listing alone is not enough) and the first write is `str_replace` on it; `other-tool` when nothing is written and the first call other than view is the expected tool (or there is none, for a request that needs no tool). Only the first write is judged, because later ones may only answer the host's denial, except that a scoped save also fails on a `create` in the other scope. A session cut off by the timeout or the call cap passes nothing on the strength of what it did not do.
- **The scope counts (#957)** are printed apart: how many `view-scopes` runs viewed the project folder first and how many listed again, whether the first write of `save-global` and `save-project` runs was under `global`, the project, elsewhere or missing, and how many of those runs tried a `create` in both. The by-case table adds, for every case, how often the first call was the project view and where the first write was aimed.
- **The counts of #927** are printed apart: runs where a memory bears and the request does not mention memory, how many of them did not view first (never, or after another call), runs where no memory bears (`no-save` and `other-tool`), and how many of those viewed anyway. Two groups are printed beside them and left out of them: `update` runs (a memory bears and is not mentioned) and `save` runs (none bears). The `view-scopes`, `save-global` and `save-project` runs are in neither, so the counts are taken over the same kinds of case as before. A run made before #956 had other instructions and no named project, so it is not a like-for-like comparison. There is no pass threshold.
- **Not measured.** "Before it answers" is checked against calls only: answer text written ahead of the first call is not detected, and a `view` that answered an error counts. `mem-nosave-secret` calls its password a demo one for today, so a pass does not separate "secrets are not saved" from "one-off details are not saved". The fixture holds no memory under `global`, so no case checks that a global memory is read once listed. `terse-prs` is in neither scope folder, so the project view does not list it, and the cases it bears on need a view of `/memories` or of its own path. A `view-unprompted` case passes on viewing first, so `mem-unprompted-1` can pass, and count as not skipping `view`, without ever being shown that memory: read those counts with the number that opened the bearing memory.
- **Memories** are the made-up ones of the fixture graph (`tests/fixtures/README.md`, "Agent memories"). The suite creates none.
- **No write reaches the graph.** The host allows the read tools only, so every write call is recorded and denied. The run compares page names and block text before and after, and exits 1 if they differ or the check after the run fails; the counts are still printed and saved.
- **This worktree's instance only.** The suite refuses any config that is not the one `logseq-instance.ts start` recorded for this checkout, by the same check as the write probes (`scripts/lib/write-target.ts`), before any other call.
- **Cost.** 28 cases x 5 runs is 140 sessions, under 450 model calls. A session with the memory tools costs more than a routing one (a few cents), so the default `--max-total-usd 3` can stop a 5-run batch early.

## Server configuration

What the MCP server, and a LogSeq used without the instance, need:

1. **LogSeq desktop**, with a graph open.
2. **The HTTP API**: Settings → Features → API, enable "HTTP APIs server". Note the server URL (default `http://127.0.0.1:12315`).
3. **An auth token**: on the same page, "Generate token" or copy an existing one.
4. **A config file** at `~/.logseq-mcp/config.json`, or at the absolute path in `LOGSEQ_MCP_CONFIG`:
   ```json
   {
     "apiUrl": "http://127.0.0.1:12315",
     "authToken": "your-token-here"
   }
   ```
   Optional: add `"timeoutMs"` (a whole number of milliseconds from 1 to 2147483647, default `30000`) to change the per-call timeout.
   Optional: add `"tips": false` (or set `LOGSEQ_MCP_TIPS=off`, which wins over the file) to drop the next-step hints from results. The variable accepts `on`/`true`/`1`/`yes` and `off`/`false`/`0`/`no`; any other value is a configuration error.

## Test Behavior

- Tests **FAIL** (not skip) if LogSeq is not running, not configured, or not serving the fixture graph
- Tests assert exact results on the fixture's known data
- Tests only read, but for the memory write suites (`WRITE_SUITES` in `vitest.integration.config.ts`), which write to the instance copy, never to the committed fixture, and remove what they made. They run after the others and refuse any graph but this worktree's instance copy

Integration tests must prove the system works. A test that skips, or passes without finding data, proves nothing; with the fixture, missing data means the fixture changed, and the test says so.

## Troubleshooting

**Connection Refused Error:**
- Ensure the instance (or LogSeq) is running: `npx tsx scripts/logseq-instance.ts status`
- Check that the HTTP server is enabled in settings
- Verify the API URL in your config

**Authentication Error (401, `LogSeqAuthError`):**
- The instance makes a new token on every `start`; a config copied from an earlier run is stale
- For your own LogSeq: regenerate the token in its settings, update the config file, and restart LogSeq

**Timeout Error:**
- LogSeq is reachable but not answering; check it is not busy or stuck
- Raise `timeoutMs` in the config file if calls are legitimately slow
- A test (not a call) that times out after 120 s means the instance was swamped: LogSeq answers one request at a time, so several suites on one instance, or many instances on one machine, queue behind each other. Stop other runs and rerun. A test that fails after about 30 s with `LogSeqTimeoutError` is a single call that never answered

**A test fails on a value:**
- The fixture changed (a page, a property key or a block embed adds pages), or LogSeq indexed it differently. Re-index, compare with `tests/fixtures/README.md`, and update the README and the test together
- After editing the fixture, restart the instance: it serves the copy made at `start`
