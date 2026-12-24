# Run all CI on one Node major, the latest LTS

## Context

[ADR-0043 (tooling-checks-on-latest-node-only)](0043-tooling-checks-on-latest-node-only.md) pinned the `tooling` job to the latest Node LTS major, 26 at its date, and said that it covered that job only. The Rust job, which sets up Node to run `tests/rust-guards`, stayed on 24 because #639 left the Rust jobs alone. So CI used two Node majors, and a tooling change could pass on one and fail on the other.

The maintainer asked for the remaining uses of 24 to move (#861): CI should use a single Node version, the latest LTS, for stability and modernity.

As in ADR-0043, two alternatives were not taken. Naming `latest` or `current` in `setup-node` would let a new Node release change what CI tests, and turn it red, with no change in this repository. Raising `engines.node` to the tested major would turn away contributors on 22 and 24 although the tooling needs nothing newer than the floor.

## Decision

CI runs one Node major, the latest LTS one. This is about the Node that the repository's own commands run on. A JavaScript action runs on the runtime its `action.yml` names, which `setup-node` does not change. Every job in `.github/workflows/` whose commands run Node sets it up itself, with that major pinned by number, and does not rely on the Node a runner comes with. At this ADR's date the major is 26. Moving the pin to a newer LTS major is an ordinary change to the workflows and their guard in one pull request, not a new decision.

The `tooling` job, which type-checks and runs `tests/guards`, has no matrix.

We keep the rest of [ADR-0022 (minimum-node-22-12)](0022-minimum-node-22-12.md), as ADR-0043 did. `engines.node` stays `>=22.12.0`, the floor of the dev toolchain, the lockfile root entry matches `package.json`, and we carry no code paths or workarounds for Node older than the floor.

## Consequences

- A tooling change is checked on the same Node major in every job.
- `tests/rust-guards`, the guard tests that start the built binary, run on the latest LTS only.
- CI does not test the floor. A change that needs a Node newer than 22.12 can merge green and then fail for a contributor on 22 or 24. `engines.node` is a promise no CI job checks, which ADR-0022 set out to avoid.
- The pin does not move by itself. Someone has to notice a new LTS major, and CI stays on the old one until then.
- A new job or workflow that runs Node needs its own setup step on the pinned major, or the guard fails.

## Status

accepted

Date: 2026-12-24

## Mechanical enforcement

- test: `tests/guards/adr-workflow-guards.test.ts` (in every workflow, each setup-node step names the major `LATEST_LTS_MAJOR` holds, and a job that runs node, npm or npx has such a step before it; exactly one ci.yml job runs `tests/guards`, it has no strategy, its name holds no expression and it has one setup-node step; the lockfile root carries the same engines.node, and the floor is vite's lowest supported version in that major)
- test: `tests/guards/package-metadata.test.ts` (engines.node is exactly >=22.12.0)
- ci: `.github/workflows/ci.yml` (the tooling job and the Rust job run their Node steps on the pinned latest LTS major for every pull request and every push to main)
- reviewer: The guard reads workflow text, so a reviewer checks Node reached another way, such as a script or an action that starts it. The Node floor applies to the dev tooling only (the guard tests, the integration suites and the scripts). No test knows which Node major is the latest LTS, so a pull request that moves the pin, or a reviewer who sees a newer LTS, is what keeps it current.
