# Allow one C dependency in the release build, and install musl-tools on the musl leg

## Context

[ADR-0035 (native-binary-release-on-github-releases)](0035-native-binary-release-on-github-releases.md) Decision 1 builds three release binaries and says of the Linux one: "Every dependency is pure Rust, so the musl build needs no C library beyond `libc`." That sentence was true when it was written, and the release workflow, `.github/workflows/release.yml`, installs nothing before it builds.

[ADR-0040 (derived-semantic-index-outside-the-graph)](0040-derived-semantic-index-outside-the-graph.md) point 4 chose `rusqlite` with the `bundled` feature for the semantic index's store. That feature compiles SQLite's C source into the binary, so `rusqlite` is the first dependency in the tree that compiles C. ADR-0040 already says the sentence above no longer holds, and leaves the proof to the store sub-issue (#786). That work found three things:

1. **The musl leg can't build it as the workflow stands.** On Ubuntu 24.04 with only `gcc`, `cargo build --release --target x86_64-unknown-linux-musl` fails in the SQLite build script (`cc-rs` cannot find `x86_64-linux-musl-gcc`). With the `musl-tools` package installed the build passes, the binary is static-pie linked, and the parity test, the library tests and the store tests pass (run in an emulated `linux/amd64` container). The macOS runners have a C compiler already.
2. **The binary grows by more than ADR-0040's "a megabyte or so".** Measured on `aarch64-apple-darwin`, release profile: 7.04 MB with the store linked in, 5.11 MB with it unlinked, so +1.93 MB (+38%). FTS5 and the SQLite amalgamation are most of it.
3. **The newest `rusqlite` that builds on the pinned compiler bundles an affected SQLite.** `rusqlite` 0.41 and later declare Rust 1.89, and `rust-toolchain.toml` pins 1.88. Version 0.40.2 builds on the pin and bundles SQLite 3.53.2, which RUSTSEC-2026-0459 (CVE-2026-119375) lists as affected: SQLite before 3.54.0 can return uninitialized memory when it opens a database together with a `-wal` file of a different page size, and the attacker has to be able to write that pair of files where the server opens them. The index file is created `0600` in the user's own directory, so exposure needs someone who can already write there. The fix is `rusqlite` 0.41.1 (SQLite 3.54.1) and Rust 1.89.

Options:

- **A. Install `musl-tools` on the musl leg** and keep the bundled SQLite. A three-line step on one leg, one apt package from the runner's own distribution.
- **B. Cross-compile with another C toolchain** (`cargo-zigbuild`, `cross`) on every leg. A new build tool to vet and a changed build path for all three targets, to avoid one package.
- **C. Link the system SQLite instead of bundling it.** The musl binary would no longer be static, and FTS5 and the version would depend on the user's machine.
- **D. A store that needs no C** (a flat file of vectors). ADR-0040 rejected it: no atomic per-page update.

The maintainer chose A, and to accept `rusqlite =0.40.2` on the 1.88 pin now (decided on 2026-12-13, #786).

## Decision

We choose option A and record what it changes.

1. **The musl leg of `release.yml` installs `musl-tools` before it builds**, with `sudo apt-get update` and `sudo apt-get install -y musl-tools`, on the Linux leg only (`runner.os == 'Linux'`). Nothing else about the release build changes: the same `cargo build --release --locked --target <triple>`, the same gate, the same static-linking check.
2. **ADR-0035 Decision 1's sentence "Every dependency is pure Rust, so the musl build needs no C library beyond `libc`" no longer holds.** The rest of that decision stands: the binary is static (the workflow still checks it), and it doesn't depend on the glibc of the runner or the user's distribution. What changed is that the build needs a C compiler for the musl target, which is `musl-gcc` from `musl-tools`. ADR-0035 is accepted and is not edited. This ADR amends that one sentence, and a reader finds this ADR from ADR-0040 and from the Index.
3. **`rusqlite` is the only dependency that compiles C, and it stays that way by default.** Another crate that needs a C compiler (a `build.rs` that calls `cc`, or a `-sys` crate with a bundled source) is a new dependency decision under [`docs/architecture-foundations.md`](../architecture-foundations.md) 4.10, and says in its `Cargo.toml` comment which target legs it adds a toolchain step to.
4. **The size estimate in ADR-0040 is corrected here, not there:** the store adds about 1.93 MB to the release binary on `aarch64-apple-darwin` (5.11 MB to 7.04 MB), not "a megabyte or so". We accept it. Size is not a gate in this repo.
5. **`rusqlite` is pinned with `=` to 0.40.2 until the Rust pin is raised.** We accept the advisory's exposure for now: the file is `0600` in the user's own directory, nothing here opens a file that another party can place, and the fix needs Rust 1.89. **The pin and `rusqlite` move together:** the PR that raises `rust-toolchain.toml` and `rust-version` to 1.89 also bumps `rusqlite` to 0.41.1 or newer, which needs no code change (the store's tests passed on 0.41.1 in a scratch copy). This ADR is not the plan for that bump, and no issue is filed for it here.

## Consequences

- The release build gains one apt package on one leg. `ubuntu-latest` floats, so the package comes from whatever the image's repositories offer on the day, as the compiler's runner already does (ADR-0035 Decision 2, which records the floating labels). A repository outage fails that leg, and the gate then ships nothing, as it does for any red leg.
- **`ci.yml` does not build musl, so the pull request that adds this step can't catch a mistake in it.** The first proof is a dry run of `release.yml` by the maintainer, which ADR-0035 already requires before the first real run (every leg proven in a dry run). We don't add a musl build to `ci.yml`: it would pay a second cold compile of the whole tree and of SQLite's C on every pull request to guard a step that a dry run checks before any release, and the glibc build in `ci.yml` already compiles the same C source with `gcc`. A guard test, `tests/guards/release-workflow-guards.test.ts`, holds that the step exists, runs only on Linux and runs before the build.
- The statement "a binary on any distribution" is unchanged: the musl binary is static-pie linked, so it still takes both Linux wheel tags of [ADR-0036 (pypi-wheels-from-the-release-binaries)](0036-pypi-wheels-from-the-release-binaries.md).
- The release carries SQLite, which is public domain, and `libsqlite3-sys`, which is MIT. `about.toml` already accepts both kinds of licence, and `THIRD-PARTY-NOTICES.txt` is generated from `Cargo.lock` by the release's `notices` job.
- Costs we accept: a binary 38% larger, a C compiler in the build of every target, and a pinned dependency on a version with a published advisory until the compiler pin moves. The advisory is not checked by CI (`cargo audit` doesn't run), so the bump depends on someone raising the Rust pin on purpose.

## Status

accepted

Date: 2026-12-13

## Mechanical enforcement

- test: `tests/guards/release-workflow-guards.test.ts` (the musl leg installs `musl-tools` on Linux before it builds, and a copy of the workflow without the step fails the check)
- reviewer: a PR that adds a crate compiling C names it in its `Cargo.toml` comment with the toolchain step it needs on each release leg, and a PR that raises the Rust pin in `rust-toolchain.toml` bumps `rusqlite` with it.
