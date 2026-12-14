import { describe, it, expect } from 'vitest';
import { readFileSync, readdirSync } from 'fs';
import { at, parseWorkflowYaml, type YamlNode } from './workflow-yaml.js';

// A compiler warning fails the build (#823). Every workflow job that sets up the Rust toolchain passes the setup
// action two switches: `rustflags: -D warnings` (RUSTFLAGS, which cargo 1.88 honours) and `build-warnings: deny`
// (CARGO_BUILD_WARNINGS, which cargo 1.88 ignores and a later toolchain reads). Dropping either, or setting
// build-warnings back to `warn`, would let a warning stay on main again, so these checks fail on it.
//
// The checks are functions of the workflow's text, so the negative tests below can hand them a broken copy and see
// them fail: a guard that has never been seen to fail proves nothing.

const WORKFLOWS_DIR = new URL('../../.github/workflows/', import.meta.url);
const SETUP_ACTION = 'actions-rust-lang/setup-rust-toolchain@';
// Workflows that must set the toolchain up: the build and test job, and the release legs and notices job
const RUST_WORKFLOWS: Record<string, number> = { 'ci.yml': 1, 'release.yml': 2 };

const workflowNames = () => readdirSync(WORKFLOWS_DIR).filter(f => /\.ya?ml$/.test(f));
const read = (name: string) => readFileSync(new URL(name, WORKFLOWS_DIR), 'utf-8');

/** The `with:` of every step that uses the setup action, as [job, step line, with-node]. */
function setupSteps(source: string): { job: string; line: number; with: YamlNode | undefined }[] {
  const jobs = at(parseWorkflowYaml(source), 'jobs');
  const found: { job: string; line: number; with: YamlNode | undefined }[] = [];
  for (const [job, node] of jobs.map.entries()) {
    for (const step of node.map.get('steps')?.items ?? []) {
      if (step.map.get('uses')?.value.startsWith(SETUP_ACTION)) found.push({ job, line: step.line, with: step.map.get('with') });
    }
  }
  return found;
}

/**
 * Ways to set or lower the warning switches outside the setup action's two inputs, on any line that isn't a comment
 * (a trailing ` # comment` is dropped too). The action leaves an existing RUSTFLAGS or CARGO_BUILD_WARNINGS alone, and a
 * `run:` command can override either for itself: an inline `RUSTFLAGS=` prefix, `--config build.rustflags=...` or
 * `--config build.warnings=...`, `-A warnings`, `--cap-lints`.
 */
function loweringProblems(name: string, source: string): string[] {
  const text = source
    .split('\n')
    .filter(line => !line.trimStart().startsWith('#'))
    .map(line => line.replace(/\s#.*$/, ''))
    .join('\n')
    .replace(/\\\n\s*/g, ' ');
  const rules: [RegExp, string][] = [
    [/^\s*(?:RUSTFLAGS|CARGO_ENCODED_RUSTFLAGS|CARGO_BUILD_RUSTFLAGS|CARGO_BUILD_WARNINGS)\s*:/m, 'sets RUSTFLAGS, CARGO_ENCODED_RUSTFLAGS, CARGO_BUILD_RUSTFLAGS or CARGO_BUILD_WARNINGS in an env block, which the setup action would leave alone'],
    [/\b(?:RUSTFLAGS|CARGO_ENCODED_RUSTFLAGS|CARGO_BUILD_RUSTFLAGS|CARGO_BUILD_WARNINGS)=/, 'sets RUSTFLAGS or CARGO_BUILD_WARNINGS inline on a command'],
    [/--config\b[^\n]*\bbuild\.(?:rustflags|warnings)\b/, 'overrides build.rustflags or build.warnings with --config'],
    [/\bbuild\.(?:rustflags|warnings)\s*=/, 'sets build.rustflags or build.warnings (a cargo config file or --config)'],
    [/-A\s*warnings|--cap-lints/, 'lowers warnings (-A warnings or --cap-lints)'],
  ];
  return rules.filter(([pattern]) => pattern.test(text)).map(([, what]) => `${name}: ${what}`);
}

/** What a workflow must hold for warnings to fail its Rust steps. An empty list means it holds. */
function warningProblems(name: string, source: string, expectedSteps: number): string[] {
  const problems: string[] = [];
  const steps = setupSteps(source);
  if (steps.length !== expectedSteps) problems.push(`${name}: expected ${expectedSteps} setup-rust-toolchain step(s), found ${steps.length}`);
  for (const step of steps) {
    const where = `${name} job "${step.job}" (line ${step.line})`;
    const warnings = step.with?.map.get('build-warnings')?.value;
    if (warnings !== 'deny') problems.push(`${where}: build-warnings is ${JSON.stringify(warnings)}, not "deny"`);
    const flags = step.with?.map.get('rustflags')?.value;
    if (flags !== '-D warnings') problems.push(`${where}: rustflags is ${JSON.stringify(flags)}, not "-D warnings"`);
  }
  problems.push(...loweringProblems(name, source));
  return problems;
}

describe('warnings fail the Rust jobs (#823)', () => {
  it('every setup-rust-toolchain step in ci.yml and release.yml denies warnings, twice over', () => {
    for (const [name, count] of Object.entries(RUST_WORKFLOWS)) {
      expect(warningProblems(name, read(name), count), name).toEqual([]);
    }
  });

  it('no other workflow sets up Rust without being listed here, and none says build-warnings: warn or allow', () => {
    for (const name of workflowNames()) {
      const source = read(name);
      if (!(name in RUST_WORKFLOWS)) {
        expect(setupSteps(source), `${name} sets up Rust: add it to RUST_WORKFLOWS`).toEqual([]);
      }
      expect(source, name).not.toMatch(/^\s*build-warnings:\s*['"]?(?:warn|allow)\b/m);
    }
  });

  it('the stale "during the spike" comment is gone from ci.yml', () => {
    expect(read('ci.yml')).not.toMatch(/during the spike/i);
  });

  describe('fails when it is broken', () => {
    // Small synthetic workflows, so an unrelated edit of ci.yml or release.yml never breaks these cases
    const workflow = (opts: { setup?: string; job?: string; run?: string } = {}) => `name: x
on: push
jobs:
  build:
    runs-on: ubuntu-latest
${opts.job ?? ''}    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - name: Set up the Rust toolchain
        uses: actions-rust-lang/setup-rust-toolchain@ecabd13d1c56bd1345c230e542e9144811ad706f # v2.0.0
        with:
${opts.setup ?? '          rustflags: -D warnings\n          build-warnings: deny\n'}      - name: Build
        run: |
          ${(opts.run ?? 'cargo build --locked').split('\n').join('\n          ')}
`;

    it('passes for the good synthetic workflow', () => {
      expect(warningProblems('x.yml', workflow(), 1)).toEqual([]);
    });

    it('when build-warnings goes back to warn, is dropped or is emptied', () => {
      const flags = '          rustflags: -D warnings\n';
      expect(warningProblems('x.yml', workflow({ setup: `${flags}          build-warnings: warn\n` }), 1).join('\n')).toMatch(/build-warnings is "warn", not "deny"/);
      expect(warningProblems('x.yml', workflow({ setup: flags }), 1).join('\n')).toMatch(/build-warnings is undefined/);
      expect(warningProblems('x.yml', workflow({ setup: `${flags}          build-warnings: ""\n` }), 1).join('\n')).toMatch(/build-warnings is "", not "deny"/);
    });

    it('when rustflags is emptied, dropped or widened', () => {
      const warn = '          build-warnings: deny\n';
      expect(warningProblems('x.yml', workflow({ setup: `          rustflags: ""\n${warn}` }), 1).join('\n')).toMatch(/rustflags is "", not "-D warnings"/);
      expect(warningProblems('x.yml', workflow({ setup: warn }), 1).join('\n')).toMatch(/rustflags is undefined/);
      expect(warningProblems('x.yml', workflow({ setup: `          rustflags: -D warnings -A dead_code\n${warn}` }), 1).join('\n')).toMatch(/rustflags is "-D warnings -A dead_code"/);
    });

    it('when a job or a step sets RUSTFLAGS or CARGO_BUILD_WARNINGS in env', () => {
      expect(warningProblems('x.yml', workflow({ job: '    env:\n      RUSTFLAGS: --cfg x\n' }), 1).join('\n')).toMatch(/in an env block/);
      expect(warningProblems('x.yml', workflow({ job: '    env:\n      CARGO_BUILD_WARNINGS: allow\n' }), 1).join('\n')).toMatch(/in an env block/);
    });

    it('when a run command overrides the switches inline', () => {
      for (const run of [
        'RUSTFLAGS= cargo build --locked',
        'RUSTFLAGS="-A warnings" cargo build --locked',
        'CARGO_BUILD_WARNINGS=allow cargo build --locked',
        'CARGO_BUILD_RUSTFLAGS=--cfg=x cargo build --locked',
      ]) {
        expect(warningProblems('x.yml', workflow({ run }), 1).join('\n'), run).toMatch(/inline on a command/);
      }
    });

    it('when a run command lowers them with --config, or a continuation hides it', () => {
      for (const run of ['cargo build --locked --config build.rustflags=[]', "cargo build --locked --config 'build.warnings=\"allow\"'", 'cargo build --locked --config=build.warnings=\\\"allow\\\"']) {
        expect(warningProblems('x.yml', workflow({ run }), 1).join('\n'), run).toMatch(/--config/);
      }
      const continued = workflow({ run: 'cargo build --locked \\\n  --config build.rustflags=[]' });
      expect(warningProblems('x.yml', continued, 1).join('\n')).toMatch(/--config/);
    });

    it('when a run command lowers warnings with -A warnings or --cap-lints', () => {
      expect(warningProblems('x.yml', workflow({ run: 'cargo rustc -- -A warnings' }), 1).join('\n')).toMatch(/lowers warnings/);
      expect(warningProblems('x.yml', workflow({ run: 'cargo rustc -- --cap-lints allow' }), 1).join('\n')).toMatch(/lowers warnings/);
    });

    it('but ignores the same text in a comment', () => {
      const commented = workflow({ run: 'cargo build --locked # RUSTFLAGS= is not set here, nor --config build.warnings=allow' });
      expect(warningProblems('x.yml', commented, 1)).toEqual([]);
    });

    it('when the Rust step is missing or a second one is added without a decision', () => {
      expect(warningProblems('x.yml', workflow().replace('actions-rust-lang/setup-rust-toolchain@', 'actions-rust-lang/not-the-action@'), 1).join('\n')).toMatch(/expected 1 setup-rust-toolchain step\(s\), found 0/);
      expect(warningProblems('x.yml', workflow(), 2).join('\n')).toMatch(/expected 2 setup-rust-toolchain step\(s\), found 1/);
    });
  });
});
