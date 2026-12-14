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
  // Nothing may set the same switches another way and override the action (it leaves an existing value alone)
  const text = source.split('\n').filter(line => !line.trimStart().startsWith('#')).join('\n');
  if (/^\s*(?:RUSTFLAGS|CARGO_BUILD_WARNINGS|CARGO_ENCODED_RUSTFLAGS):/m.test(text)) problems.push(`${name}: sets RUSTFLAGS, CARGO_ENCODED_RUSTFLAGS or CARGO_BUILD_WARNINGS in an env block, which the setup action would leave alone`);
  if (/-A\s*warnings|--cap-lints/.test(text)) problems.push(`${name}: lowers warnings (-A warnings or --cap-lints)`);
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
    const ci = read('ci.yml');
    const release = read('release.yml');
    const changed = (source: string, from: string, to: string, all = false) => {
      expect(source, `the text to break is there: ${from}`).toContain(from);
      return all ? source.split(from).join(to) : source.replace(from, to);
    };

    it('when build-warnings goes back to warn', () => {
      const broken = changed(ci, '          build-warnings: deny', '          build-warnings: warn');
      expect(warningProblems('ci.yml', broken, 1).join('\n')).toMatch(/build-warnings is "warn", not "deny"/);
    });

    it('when build-warnings is dropped from the last release job', () => {
      const line = '          build-warnings: deny\n';
      const at = release.lastIndexOf(line);
      expect(at, 'the line to drop is there').toBeGreaterThan(-1);
      const broken = release.slice(0, at) + release.slice(at + line.length);
      expect(warningProblems('release.yml', broken, 2).join('\n')).toMatch(/job "notices".*build-warnings is undefined/);
    });

    it('when rustflags is emptied or dropped', () => {
      expect(warningProblems('ci.yml', changed(ci, '          rustflags: -D warnings', '          rustflags: ""'), 1).join('\n')).toMatch(/rustflags is "", not "-D warnings"/);
      expect(warningProblems('release.yml', changed(release, '          rustflags: -D warnings\n', '', true), 2).join('\n')).toMatch(/rustflags is undefined/);
    });

    it('when a job sets RUSTFLAGS itself, or lowers warnings', () => {
      const withEnv = changed(ci, '    timeout-minutes: 20\n    steps:\n      - uses: actions/checkout', '    timeout-minutes: 20\n    env:\n      RUSTFLAGS: --cfg x\n    steps:\n      - uses: actions/checkout');
      expect(warningProblems('ci.yml', withEnv, 1).join('\n')).toMatch(/sets RUSTFLAGS/);
      const lowered = changed(ci, 'run: cargo build --locked\n', 'run: RUSTFLAGS="-A warnings" cargo build --locked\n');
      expect(warningProblems('ci.yml', lowered, 1).join('\n')).toMatch(/lowers warnings/);
    });

    it('when the Rust step is removed or a second one is added without a decision', () => {
      const gone = changed(ci, 'actions-rust-lang/setup-rust-toolchain@', 'actions-rust-lang/not-the-action@');
      expect(warningProblems('ci.yml', gone, 1).join('\n')).toMatch(/expected 1 setup-rust-toolchain step\(s\), found 0/);
    });
  });
});
