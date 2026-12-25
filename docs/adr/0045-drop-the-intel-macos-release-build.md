# Stop building and shipping an Intel macOS binary and wheel

## Context

[ADR-0035 (native-binary-release-on-github-releases)](0035-native-binary-release-on-github-releases.md) Decision 1 releases three binaries, one of them `x86_64-apple-darwin`, built on `macos-15-intel`. [ADR-0036 (pypi-wheels-from-the-release-binaries)](0036-pypi-wheels-from-the-release-binaries.md) turns each of the three into a PyPI wheel, `macosx_10_12_x86_64` for that one.

ADR-0035 already records that GitHub's Intel macOS runners are on a retirement path. `macos-15-intel` is the only runner that runs an x86_64 macOS binary natively, so when it goes, that leg would be cross-compiled and its gate would run under Rosetta or not at all. It was also the slowest of the targets measured in #304. The maintainer asked to drop the build (#869).

Two facts shape how to do it:

- **An Apple silicon Mac can report `x86_64`.** When the process that starts the launcher runs under Rosetta, so does `sh`, and `uname -m` says `x86_64`. The hardware still says what it is (`sysctl -n hw.optional.arm64` answers `1`), and a translated process can run an arm64 binary. Such a user got the Intel binary until now and must not lose the server.
- **Installers skip a release with no wheel for them.** pip and uv take the newest version that has a wheel for the machine. A version without an Intel macOS wheel is not an error there: they install the last one that had it.

The alternative was to keep the target and cross-compile it from the arm64 runner once `macos-15-intel` goes. It keeps a binary that no release leg can test natively, and the maintainer chose to drop it.

## Decision

We stop building and shipping `x86_64-apple-darwin`. A release carries two binaries, `aarch64-apple-darwin` and `x86_64-unknown-linux-musl`, and two wheels.

This amends ADR-0035 and ADR-0036 in the places below. Both are accepted and are not edited outside their Mechanical enforcement sections, and every other part of them stands.

1. **ADR-0035 Decisions 1 and 2, the targets:** releases after 2.5.0 carry two binaries, not Decision 1's three, and its `x86_64-apple-darwin` entry no longer applies. The legs Decision 2 has a dry run prove are macOS arm64 and musl. This is the later decision that ADR-0035's Consequences leave open for when `macos-15-intel` goes.
2. **ADR-0036, the wheels:** its Decision publishes two binaries as wheels, not three. **Decision 1:** an Intel Mac is a platform with no wheel, but installing there does not fail with "no matching distribution", since pip and uv install 2.5.0. **Decision 2:** the `x86_64-apple-darwin` row (`macosx_10_12_x86_64`) no longer applies. **Decision 3:** the release set gains two wheels, and `SHA256SUMS` has six lines (two binaries, `LICENSE`, the notices and two wheels). **Decision 4:** the only Mach-O the builder accepts is arm64, and the 10.12 minimum no longer applies. **Decision 5:** `pypi.yml` expects exactly two wheels. **Consequences:** a `uvx` client config gets new releases on Apple silicon Macs and Linux x86_64, and the release set grows by two files.
3. **ADR-0035 Decisions 1 and 6, the launcher on an Intel Mac:** it exits without a download. The manual route those decisions have it name (download the binary, check it against `SHA256SUMS`, set `LOGSEQ_MCP_BINARY`) does not apply here, as there is no binary to download. It says so, and names another: build the server from a clone and set `LOGSEQ_MCP_BINARY` to it.
4. **ADR-0035 Decision 6, how the launcher maps a platform and what it needs:** on a Mac where `uname -m` says `x86_64`, it also asks `sysctl -n hw.optional.arm64`, searching `/usr/sbin` even when `PATH` lacks it. `1` means Apple silicon, and it takes the arm64 binary. Any other answer, or none, means an Intel Mac. On such a Mac `sysctl` joins the tools that Decision 6 and ADR-0035's Consequences list.
5. **What is already published stays.** No release or wheel is edited, deleted or yanked.

## Consequences

- One leg less in `release.yml`, and no dependence on an Intel runner that is going away. The one macOS leg is arm64.
- **Intel Mac users stop getting new versions.** `uvx` and `pip` keep installing 2.5.0, the last release with an Intel macOS wheel, and say nothing about newer ones. A newer version means building from a clone. The launcher of a newer checkout refuses, so a plugin user builds too, or stays on a checkout of `v2.5.0`.
- **The plugin follows `main`, not the release.** A plugin install or a clone that takes this change before the next release is refused on an Intel Mac, with an already cached 2.5.0 binary too, although release 2.5.0 has an Intel binary. The route is `LOGSEQ_MCP_BINARY` with a downloaded or built binary.
- A translated Python on an Apple silicon Mac looks like an Intel Mac to pip and uv, which install 2.5.0 for it. An arm64 Python gets the current version.
- The launcher needs `sysctl` on a Mac that reports `x86_64`. macOS ships it in `/usr/sbin`.
- The third-party notices don't change: no crate is specific to the dropped target.
- Adding the target back is additive, as any target is (ADR-0035 Decision 1).

## Status

accepted

Date: 2026-12-24

## Mechanical enforcement

- test: `tests/guards/release-workflow-guards.test.ts` (release.yml builds exactly the arm64 macOS and musl legs, each on its own runner)
- test: `tests/guards/release-wheels-guards.test.ts` (release.yml builds exactly the two wheels, and SHA256SUMS lists a release set of six files)
- test: `tests/guards/pypi-workflow-guards.test.ts` (pypi.yml expects exactly two wheels before it uploads)
- test: `scripts/pypi/test_build_wheels.py` (one wheel for each of the two targets, and none for an Intel macOS binary left in the assets)
- test: `tests/guards/launcher.test.ts` (on an Intel Mac the launcher says there is no prebuilt binary and runs no curl; an Apple silicon Mac that reports x86_64 gets the arm64 binary, with a PATH that lacks /usr/sbin too)
