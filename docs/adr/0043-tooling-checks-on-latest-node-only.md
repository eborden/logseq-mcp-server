# Run the tooling checks on the latest Node LTS major only

## Context

[ADR-0022 (minimum-node-22-12)](0022-minimum-node-22-12.md) set `engines.node` to `>=22.12.0`, the floor of the dev toolchain (vite 7), and had CI run the type-check and the tests on two majors: 22, the oldest that satisfies the floor, and 24, then the newest. Since #356 the server is a Rust binary and Node is only the dev tooling (guard tests, integration suites, scripts), which nobody needs in order to use the server. Testing an old major there buys little and runs the `tooling` job twice. #639 records the maintainer's decision: CI needs only the latest Node.

#639 names 24 as the latest major. That was a factual slip. Node 26 was released in May 2026 and became LTS on 2026-10-28 (the `schedule.json` of the `nodejs/Release` repository), and 27 exists only as pre-releases. The maintainer settled that the target is the latest LTS major, not the latest released one (on PR #854), so the number is 26.

Two alternatives were not taken. Naming `latest` or `current` in `setup-node` would let a new Node release change what CI tests, and turn it red, with no change in this repository. Raising `engines.node` to the tested major would turn away contributors on 22 and 24 although the tooling needs nothing newer than the floor, and #639 leaves it alone.

## Decision

The `tooling` job in `.github/workflows/ci.yml`, which type-checks and runs `tests/guards`, runs on one Node major, the latest LTS one, with no matrix. We pin it by number. At this ADR's date it is 26. Moving the pin to a newer LTS major is an ordinary change to the workflow and its guard in one pull request, not a new decision.

We keep the rest of ADR-0022. `engines.node` stays `>=22.12.0`, the floor of the dev toolchain, the lockfile root entry matches `package.json`, and we carry no code paths or workarounds for Node older than the floor.

This covers the `tooling` job only. The Rust job still sets up Node 24 to run `tests/rust-guards`, the guard tests that start the built binary. #639 leaves the Rust jobs alone, and this ADR sets no version for them.

## Consequences

- One tooling run for each pull request and push, in place of two.
- CI no longer tests the floor. A change that needs a Node newer than 22.12 can merge green and then fail for a contributor on 22 or 24. `engines.node` is now a promise no CI job checks, which ADR-0022 set out to avoid.
- The pin does not move by itself. Someone has to notice a new LTS major, and CI stays on the old one until then.
- The check names change: `Type-check and guard tests (Node 22)` and `(Node 24)` become the one `Type-check and guard tests`. A required status check that names an old one has to be updated.
- The `tooling` job and the Rust job use different majors until the Rust job's is moved.

## Status

superseded by 0044-ci-runs-one-node-major-the-latest-lts

Date: 2026-12-24

## Mechanical enforcement

- test: `tests/guards/adr-workflow-guards.test.ts` (exactly one ci.yml job runs `tests/guards`, it has no strategy, its name holds no expression, and its one setup-node step names the major `LATEST_LTS_MAJOR` holds; the lockfile root carries the same engines.node, and the floor is vite's lowest supported version in that major)
- test: `tests/guards/package-metadata.test.ts` (engines.node is exactly >=22.12.0)
- ci: `.github/workflows/ci.yml` (the tooling job type-checks and runs the guard tests on the pinned latest LTS major for every pull request and every push to main)
- reviewer: The Node floor applies to the dev tooling only (the guard tests, the integration suites and the scripts). The server is the Rust binary, which has no Node floor. No test knows which Node major is the latest LTS, so a pull request that moves the pin, or a reviewer who sees a newer LTS, is what keeps it current.
