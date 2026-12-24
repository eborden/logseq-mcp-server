import { describe, it, expect } from 'vitest';
import { readFileSync, readdirSync } from 'fs';

// Guards for decisions held by the GitHub Actions workflows (#96).
//
// No YAML parser is a dependency, and adding one for two small files isn't worth
// it, so this reads the workflows with a minimal block-YAML reader. It handles
// what the workflows use: `key: value` maps nested by indentation, block lists
// (`- item`), inline lists (`[a, b]`), quoted scalars, comments and block scalars
// (`run: |`, kept as their dedented text). An empty flow map (`{}`) reads as an
// empty map. Anything else it can't read throws, including flow maps, anchors,
// aliases, tags and merge keys, so a workflow rewritten in a form it doesn't know
// fails the test loudly instead of passing it by accident.

interface YamlNode {
  /** The scalar after `key:` or `- `, unquoted, or a block scalar's dedented text. Empty when the value is a nested block. */
  value: string;
  /** Child keys in order. Duplicates throw. */
  map: Map<string, YamlNode>;
  /** Block list items (`- x`) directly under this node. */
  items: YamlNode[];
  line: number;
}

const newNode = (value: string, line: number): YamlNode => ({ value, map: new Map(), items: [], line });

function unquote(raw: string): string {
  const s = raw.trim();
  if ((s.startsWith('"') && s.endsWith('"')) || (s.startsWith("'") && s.endsWith("'"))) return s.slice(1, -1);
  return s;
}

/** Drop a trailing ` # comment` that isn't inside quotes. */
function stripComment(text: string): string {
  let quote: string | null = null;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quote) {
      if (ch === quote) quote = null;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === '#' && (i === 0 || /\s/.test(text[i - 1]))) {
      return text.slice(0, i).trimEnd();
    }
  }
  return text.trimEnd();
}

/**
 * A plain or quoted scalar from `key: value` or `- value`. `{}` reads as an empty
 * map (returned as ''). A value starting with `{`, `&`, `*` or `!` throws.
 */
function scalarValue(raw: string, lineNo: number): string {
  const s = raw.trim();
  if (s === '{}') return '';
  if (/^[{&*!]/.test(s)) {
    throw new Error(`Can't read line ${lineNo}: flow maps, anchors, aliases and tags aren't supported ("${s}")`);
  }
  return unquote(s);
}

/** Split `key: value` (or `key:`). Returns null when the text is not a mapping entry. */
function splitKey(text: string): { key: string; value: string } | null {
  const m = /^("[^"]*"|'[^']*'|[A-Za-z0-9_.-]+):(?:\s+(.*))?$/.exec(text);
  return m ? { key: unquote(m[1]), value: m[2] ?? '' } : null;
}

function parseWorkflowYaml(source: string): YamlNode {
  const root = newNode('', 0);
  // Each open block: the node it fills, the indent of its entries (-1 until the first one sets
  // it) and the indent of the line that opened it. An entry must sit deeper than that line,
  // except a block list under a key, which YAML allows at the key's own indent.
  type Block = { node: YamlNode; indent: number; opener: number; listAtOpener?: boolean };
  const stack: Block[] = [{ node: root, indent: 0, opener: -1 }];
  const closes = (block: Block, indent: number, isItem: boolean) =>
    block.indent === -1
      ? indent < block.opener || (indent === block.opener && !(isItem && block.listAtOpener))
      : indent < block.indent || (indent === block.opener && !isItem); // a list at its key's indent ends at the next key
  const lines = source.split('\n');
  // An open `|` or `>` scalar: the indent of its key and the node that receives its lines.
  let blockScalar: { indent: number; node: YamlNode; lines: string[] } | null = null;
  const closeBlockScalar = () => {
    if (!blockScalar) return;
    const body = blockScalar.lines;
    while (body.length > 0 && body[body.length - 1].trim() === '') body.pop();
    const pad = Math.min(...body.filter(l => l.trim() !== '').map(l => l.length - l.trimStart().length));
    blockScalar.node.value = body.map(l => l.slice(Number.isFinite(pad) ? pad : 0)).join('\n');
    blockScalar = null;
  };

  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i];
    const lineNo = i + 1;
    const indent = raw.length - raw.trimStart().length;
    if (blockScalar) {
      if (raw.trim() === '' || indent > blockScalar.indent) {
        blockScalar.lines.push(raw); // text of a `|` or `>` scalar
        continue;
      }
      closeBlockScalar();
    }
    if (raw.trim() === '') continue;
    if (raw.slice(0, indent).includes('\t')) throw new Error(`Tab indentation on line ${lineNo}`);
    if (raw.trimStart().startsWith('#')) continue;

    const isItem = /^-(?:\s|$)/.test(raw.trimStart());
    while (stack.length > 1 && closes(stack[stack.length - 1], indent, isItem)) stack.pop();
    let top = stack[stack.length - 1];
    if (top.indent === -1) top.indent = indent;
    if (indent !== top.indent) throw new Error(`Unexpected indentation on line ${lineNo}: ${raw.trim()}`);

    let text = stripComment(raw.trimStart());
    let entryIndent = indent;
    let owner = top.node;

    if (text === '-' || text.startsWith('- ')) {
      if (owner.map.size > 0) throw new Error(`Can't read line ${lineNo}: a list item among map keys`);
      const item = newNode('', lineNo);
      owner.items.push(item);
      const rest = text.slice(1).trimStart();
      if (rest === '') {
        stack.push({ node: item, indent: -1, opener: indent });
        continue;
      }
      const kv = splitKey(rest);
      if (!kv) {
        item.value = scalarValue(rest, lineNo);
        continue;
      }
      // `- key: value` opens a map whose further keys sit at the indent of `key`.
      entryIndent = indent + (text.length - rest.length);
      stack.push({ node: item, indent: entryIndent, opener: indent });
      owner = item;
      text = rest;
    }

    const kv = splitKey(text);
    if (!kv) throw new Error(`Can't read line ${lineNo}: ${raw.trim()}`);
    if (owner.items.length > 0) throw new Error(`Can't read line ${lineNo}: a map key among list items`);
    if (owner.map.has(kv.key)) throw new Error(`Duplicate key "${kv.key}" on line ${lineNo}`);
    const child = newNode('', lineNo);
    owner.map.set(kv.key, child);
    const value = /^[|>][+-]?\d*$/.test(kv.value) ? kv.value : scalarValue(kv.value, lineNo);
    if (value === '') {
      stack.push({ node: child, indent: -1, opener: entryIndent, listAtOpener: true });
    } else if (/^[|>][+-]?\d*$/.test(value)) {
      blockScalar = { indent: entryIndent, node: child, lines: [] };
    } else {
      child.value = value;
    }
  }
  closeBlockScalar();
  return root;
}

function at(node: YamlNode, ...path: string[]): YamlNode {
  let current = node;
  for (const [i, key] of path.entries()) {
    const next = current.map.get(key);
    if (!next) throw new Error(`Workflow has no "${path.slice(0, i + 1).join('.')}"`);
    current = next;
  }
  return current;
}

/** A list written either inline (`[22, 24]`) or as block items. */
function listOf(node: YamlNode): string[] {
  if (node.items.length > 0) return node.items.map(item => item.value);
  const inline = /^\[(.*)\]$/.exec(node.value);
  if (!inline) throw new Error(`Expected a list on line ${node.line}, got "${node.value}"`);
  return inline[1].split(',').map(unquote).filter(v => v !== '');
}

/**
 * The trigger keys of a workflow. `on` may be a map, an inline list or a single
 * event name. YAML 1.1 reads a bare `on` key as `true`, so that spelling counts too.
 */
function triggers(workflow: YamlNode): string[] {
  const keys = ['on', 'true'].filter(k => workflow.map.has(k));
  if (keys.length !== 1) throw new Error(`Expected exactly one "on" key, found ${keys.length}`);
  const on = workflow.map.get(keys[0])!;
  if (on.map.size > 0) return [...on.map.keys()];
  if (on.value.startsWith('[')) return listOf(on);
  return on.value === '' ? [] : [on.value];
}

/** A job's `if:` condition with any `${{ }}` wrapper removed. */
function jobCondition(job: YamlNode): string | undefined {
  const raw = job.map.get('if')?.value;
  if (raw === undefined) return undefined;
  const wrapped = /^\$\{\{\s*(.*?)\s*\}\}$/.exec(raw);
  return (wrapped ? wrapped[1] : raw).trim();
}

const readWorkflow = (name: string) =>
  readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), 'utf-8');

describe('workflow YAML reader', () => {
  it('reads nested maps, block and inline lists, comments and block scalars', () => {
    const doc = parseWorkflowYaml(
      [
        'on:',
        '  workflow_dispatch: # manual',
        '    inputs:',
        '      dry_run:',
        '        default: true',
        'jobs:',
        '  a:',
        "    if: ${{ github.ref == 'refs/heads/main' }}",
        '    strategy:',
        '      matrix:',
        '        node: [22, "24"]',
        '        os:',
        '          - ubuntu-latest',
        '    steps:',
        '      - uses: x',
        '        with:',
        '          k: v',
        '      - run: |',
        '          echo "a: b"',
        '          - not a list item',
        'flat:',
        '- one',
        '- two',
        'empty:',
        'after: x',
      ].join('\n'),
    );
    expect(triggers(doc)).toEqual(['workflow_dispatch']);
    expect(at(doc, 'on', 'workflow_dispatch', 'inputs', 'dry_run', 'default').value).toBe('true');
    expect(jobCondition(at(doc, 'jobs', 'a'))).toBe("github.ref == 'refs/heads/main'");
    expect(listOf(at(doc, 'jobs', 'a', 'strategy', 'matrix', 'node'))).toEqual(['22', '24']);
    expect(listOf(at(doc, 'jobs', 'a', 'strategy', 'matrix', 'os'))).toEqual(['ubuntu-latest']);
    const steps = at(doc, 'jobs', 'a', 'steps').items;
    expect(steps).toHaveLength(2);
    expect(at(steps[0], 'with', 'k').value).toBe('v');
    expect(at(steps[1], 'run').value).toBe('echo "a: b"\n- not a list item');
    expect(listOf(at(doc, 'flat'))).toEqual(['one', 'two']);
    expect(at(doc, 'empty').map.size).toBe(0);
    expect(at(doc, 'after').value).toBe('x');
  });

  it('reads the inline and single-event forms of on', () => {
    expect(triggers(parseWorkflowYaml('on: [push, workflow_dispatch]'))).toEqual(['push', 'workflow_dispatch']);
    expect(triggers(parseWorkflowYaml('on: push'))).toEqual(['push']);
    expect(triggers(parseWorkflowYaml('"on":\n  push:'))).toEqual(['push']);
  });

  it('throws on a duplicate key or a line it cannot read', () => {
    expect(() => parseWorkflowYaml('on:\n  push:\n  push:')).toThrow(/Duplicate key/);
    expect(() => parseWorkflowYaml('on:\n  {push: {}}')).toThrow(/Can't read/);
    expect(() => parseWorkflowYaml('on: push\n"on": pull_request')).toThrow(/Duplicate key/);
    expect(() => triggers(parseWorkflowYaml('on: push\ntrue: pull_request'))).toThrow(/exactly one/);
    expect(() => parseWorkflowYaml('steps:\n  - a\n  next: b')).toThrow(/among list items/);
  });

  it('throws on flow maps, anchors, aliases, tags and merge keys, and reads {} as an empty map', () => {
    for (const doc of [
      'on: {workflow_dispatch: {}}',
      'on:\n  workflow_dispatch: &wd\n    inputs:',
      'on:\n  push: *wd',
      'on:\n  push: !!map',
      'steps:\n  - *step',
      'jobs:\n  a:\n    <<: *base',
    ]) {
      expect(() => parseWorkflowYaml(doc), doc).toThrow(/Can't read/);
    }
    const doc = parseWorkflowYaml('on:\n  workflow_dispatch: {}\n  push: "{not a map}"');
    expect(triggers(doc)).toEqual(['workflow_dispatch', 'push']);
    expect(at(doc, 'on', 'workflow_dispatch').map.size).toBe(0);
    expect(at(doc, 'on', 'push').value).toBe('{not a map}');
  });
});

/** Raw-text lines that publish to a registry or use npm's publish token. */
function publishLines(name: string, text: string): string[] {
  return text
    .split('\n')
    .map((line, i) => ({ line, n: i + 1 }))
    .filter(({ line }) => /\b(?:npm|pnpm|yarn)\s+publish\b|\bNODE_AUTH_TOKEN\b|\bNPM_TOKEN\b/.test(line))
    .map(({ n }) => `${name}:${n}`);
}

// ADR-0035 (which supersedes ADR-0017) keeps ADR-0017's npm rule: nothing publishes to npm. There is no npm channel in
// the first release, publish.yml is gone (#419), and package.json is private. A workflow that ran `npm publish`
// (ci.yml runs on every push to main) would reverse that with every other guard green, so this scans every
// workflow's raw text, because the YAML reader skips `run: |` bodies.
describe('ADR-0035: no workflow publishes to npm', () => {
  const WORKFLOWS_DIR = new URL('../../.github/workflows/', import.meta.url);

  it('flags publish commands and the npm token in raw workflow text', () => {
    expect(
      publishLines('x.yml', ['run: npm ci', '  npm  publish --access public', 'env: { NODE_AUTH_TOKEN: x }', 'pnpm publish', 'secrets.NPM_TOKEN', 'npm run publish-docs'].join('\n')),
    ).toEqual(['x.yml:2', 'x.yml:3', 'x.yml:4', 'x.yml:5']);
  });

  it('no workflow runs npm publish or reads NODE_AUTH_TOKEN or NPM_TOKEN', () => {
    const workflows = readdirSync(WORKFLOWS_DIR).filter(name => /\.ya?ml$/.test(name));
    expect(workflows).toContain('ci.yml');
    const hits = workflows.flatMap(name => publishLines(name, readFileSync(new URL(name, WORKFLOWS_DIR), 'utf-8')));
    expect(hits, 'nothing publishes to npm (ADR-0035, Decision 8)').toEqual([]);
  });

  it('there is no publish.yml: it built the retired TypeScript server and would publish under a name this repository does not own', () => {
    expect(readdirSync(WORKFLOWS_DIR)).not.toContain('publish.yml');
  });
});

// ADR-0044 (ci-runs-one-node-major-the-latest-lts, which supersedes ADR-0043, which superseded ADR-0022): every job of
// every workflow that runs Node sets it up on one major, the latest LTS, and the job that type-checks and runs the guard
// tests has no matrix. engines.node stays the dev toolchain's floor, which ADR-0044 carries over, and no CI job runs it.
describe('ADR-0044: CI runs one Node major, the latest LTS', () => {
  const readJson = (path: string) => JSON.parse(readFileSync(new URL(path, import.meta.url), 'utf-8'));
  const pkg = readJson('../../package.json');
  const lock = readJson('../../package-lock.json');
  // The latest LTS Node major. No test can ask nodejs.org, so move this by hand, with the workflows.
  const LATEST_LTS_MAJOR = '26';

  type Version = [number, number, number];
  const parseVersion = (text: string): Version => {
    const m = /^(\d+)\.(\d+)\.(\d+)$/.exec(text.trim());
    if (!m) throw new Error(`Not a plain x.y.z version: "${text}"`);
    return [Number(m[1]), Number(m[2]), Number(m[3])];
  };
  const floorOf = (range: string): Version => {
    const m = /^>=\s*(\S+)$/.exec(range.trim());
    if (!m) throw new Error(`engines.node should be a single ">=x.y.z" floor, got "${range}"`);
    return parseVersion(m[1]);
  };
  /** Lowest version a `^x.y.z || >=x.y.z` range allows at or above `major`.0.0. Other syntax throws. */
  const lowestFrom = (range: string, major: number): Version | undefined => {
    const candidates = range.split('||').flatMap((part): Version[] => {
      const m = /^(\^|>=)\s*(\S+)$/.exec(part.trim());
      if (!m) throw new Error(`Can't read engines range part "${part.trim()}"`);
      const v = parseVersion(m[2]);
      if (m[1] === '^') return v[0] >= major ? [v] : [];
      return v[0] >= major ? [v] : [[major, 0, 0]];
    });
    return candidates.sort((a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2])[0];
  };

  const floor = floorOf(pkg.engines.node);

  const WORKFLOWS_DIR = new URL('../../.github/workflows/', import.meta.url);
  // A shell line that names a Node command. It reads text, so it errs towards flagging (an `echo` naming npm counts).
  const NODE_COMMAND = /(?<![\w./-])(?:node|npm|npx|pnpm|yarn|corepack)(?![\w./:-])|node_modules\/\.bin\//;
  const runsNode = (script: string): boolean => script.split('\n').some(line => !line.trim().startsWith('#') && NODE_COMMAND.test(line));

  /** What breaks the one-major rule in any job of a workflow's text, one line for each problem. Empty when it holds. */
  const nodeProblems = (source: string): string[] =>
    [...at(parseWorkflowYaml(source), 'jobs').map.entries()].flatMap(([id, job]) => {
      const problems: string[] = [];
      let setUp = false;
      for (const step of job.map.get('steps')?.items ?? []) {
        if (step.map.get('uses')?.value.toLowerCase().startsWith('actions/setup-node@')) {
          setUp = true;
          const version = step.map.get('with')?.map.get('node-version')?.value ?? '';
          if (version !== LATEST_LTS_MAJOR) problems.push(`job "${id}" sets up Node "${version}", not ${LATEST_LTS_MAJOR}`);
        } else if (!setUp && runsNode(step.map.get('run')?.value ?? '')) {
          problems.push(`job "${id}" runs Node without setting it up first, so it gets the runner's own`);
        }
      }
      return problems;
    });

  /** What breaks the tooling job's shape in a ci.yml's text, one line for each problem. Empty when it holds. */
  const toolingProblems = (source: string): string[] => {
    const jobs = [...at(parseWorkflowYaml(source), 'jobs').map.entries()].filter(([, job]) =>
      (job.map.get('steps')?.items ?? []).some(step => /^npx vitest run tests\/guards(?:\s|$)/.test(step.map.get('run')?.value ?? '')),
    );
    if (jobs.length !== 1) return [`expected one job that runs the guard tests, found ${jobs.length}`];
    const [[id, job]] = jobs;
    const problems: string[] = [];
    if (job.map.has('strategy')) problems.push(`job "${id}" has a strategy, so it is not one run on one Node major`);
    if (job.map.get('name')?.value.includes('${{')) problems.push(`job "${id}" has an expression in its name, so its check name varies`);
    const setups = at(job, 'steps').items.filter(step => step.map.get('uses')?.value.startsWith('actions/setup-node@'));
    if (setups.length !== 1) problems.push(`job "${id}" has ${setups.length} actions/setup-node steps, not one`);
    return problems;
  };

  it('every job of every workflow that runs Node sets up the latest LTS major', () => {
    const workflows = readdirSync(WORKFLOWS_DIR).filter(name => /\.ya?ml$/.test(name));
    expect(workflows).toContain('ci.yml');
    const problems = workflows.flatMap(name => nodeProblems(readWorkflow(name)).map(problem => `${name}: ${problem}`));
    expect(problems, 'CI runs one Node major, the latest LTS (ADR-0044)').toEqual([]);
  });

  it('fails on a job on another major, a moving alias or a version file, whichever job it is', () => {
    const ci = readWorkflow('ci.yml');
    const version = new RegExp(`node-version: ${LATEST_LTS_MAJOR}\n`, 'g');
    const found = [...ci.matchAll(version)];
    // The tooling job and the Rust job, so the cases below are not all the one job.
    const jobs = found.map((_, nth) => {
      let seen = -1;
      const [problem, ...rest] = nodeProblems(ci.replace(version, match => (++seen === nth ? 'node-version: 24\n' : match)));
      expect(rest).toEqual([]);
      return /^job "([\w-]+)" sets up Node "24"/.exec(problem)?.[1];
    });
    expect(jobs).toEqual(['tooling', 'build-and-test']);

    const job = (version: string) => `jobs:\n  extra:\n    steps:\n      - uses: actions/setup-node@v7\n        with:\n          ${version}\n`;
    for (const other of ['22', '24', '27', 'latest', 'current', 'lts/*', '${{ matrix.node }}']) {
      expect(nodeProblems(job(`node-version: ${other}`)), other).toEqual([`job "extra" sets up Node "${other}", not ${LATEST_LTS_MAJOR}`]);
    }
    expect(nodeProblems(job('node-version-file: .nvmrc'))).toEqual([`job "extra" sets up Node "", not ${LATEST_LTS_MAJOR}`]);
    expect(nodeProblems(job(`node-version: ${LATEST_LTS_MAJOR}`))).toEqual([]);
  });

  it("fails on a job that runs Node on the runner's own, and reads comments and paths as no command", () => {
    const setup = `      - uses: actions/setup-node@v7\n        with:\n          node-version: ${LATEST_LTS_MAJOR}\n`;
    const job = (...steps: string[]) => `jobs:\n  extra:\n    steps:\n${steps.join('')}`;
    const run = (script: string) => `      - run: ${script}\n`;
    const bare = [`job "extra" runs Node without setting it up first, so it gets the runner's own`];
    for (const script of ['npm ci', 'npx vitest run', 'node scripts/x.js', 'cargo build && npm test', 'node_modules/.bin/tsx x.ts']) {
      expect(nodeProblems(job(run(script))), script).toEqual(bare);
      expect(nodeProblems(job(setup, run(script))), script).toEqual([]);
    }
    expect(nodeProblems(job('      - run: |\n          set -e\n          npm ci\n'))).toEqual(bare);
    expect(nodeProblems(job(run('npm ci'), setup))).toEqual(bare);
    expect(nodeProblems(job('      - run: |\n          # npm is not needed here\n          cargo build\n'))).toEqual([]);
    expect(nodeProblems(job(run('ls node_modules')))).toEqual([]);
  });

  it('ci.yml has one guard-test job, with one setup-node step and no matrix', () => {
    expect(toolingProblems(readWorkflow('ci.yml'))).toEqual([]);
  });

  it('fails on a matrix, a second setup step or a second guard-test job', () => {
    const ci = readWorkflow('ci.yml');
    // The tooling job's own text, up to the next job, so another job changes nothing here.
    const tooling = /^  tooling:\n(?:(?!  [\w-]+:\n).*\n)*/m.exec(ci)?.[0] ?? '';
    /** ci.yml with one piece of the tooling job's text replaced, which must be there exactly once in that job. */
    const changed = (from: string, to: string): string => {
      expect(tooling.split(from), `"${from}" in the tooling job`).toHaveLength(2);
      return ci.replace(tooling, () => tooling.replace(from, () => to));
    };
    const name = '    name: Type-check and guard tests\n';
    const run = '        run: npx vitest run tests/guards\n';

    expect(toolingProblems(changed(name, `${name}    strategy:\n      matrix:\n        node: [22, 24]\n`))).toEqual([
      'job "tooling" has a strategy, so it is not one run on one Node major',
    ]);
    expect(toolingProblems(changed(name, '    name: Type-check and guard tests (Node ${{ matrix.node }})\n'))).toEqual([
      'job "tooling" has an expression in its name, so its check name varies',
    ]);
    const secondSetup = `      - uses: actions/setup-node@v7\n        with:\n          node-version: ${LATEST_LTS_MAJOR}\n${run}`;
    expect(toolingProblems(changed(run, secondSetup))).toEqual(['job "tooling" has 2 actions/setup-node steps, not one']);
    const secondJob = `  older:\n    steps:\n      - name: Guard tests\n${run}  tooling:\n`;
    expect(toolingProblems(changed('  tooling:\n', secondJob))).toEqual(['expected one job that runs the guard tests, found 2']);
    expect(toolingProblems(changed(run, '        run: npm test\n'))).toEqual(['expected one job that runs the guard tests, found 0']);
  });

  it('the latest LTS major is not below the floor', () => {
    expect(Number(LATEST_LTS_MAJOR)).toBeGreaterThanOrEqual(floor[0]);
  });

  it('the lockfile root carries the same engines.node as package.json', () => {
    expect(lock.packages[''].engines.node).toBe(pkg.engines.node);
  });

  it("the floor is the dev toolchain's (vite) lowest supported version in the floor's major or later", () => {
    const viteEngines = lock.packages['node_modules/vite']?.engines?.node;
    expect(viteEngines, 'vite is no longer in the lockfile; supersede ADR-0044 and update this test').toBeDefined();
    expect(
      lowestFrom(viteEngines, floor[0])?.join('.'),
      `vite's Node floor (engines "${viteEngines}") and engines.node ("${pkg.engines.node}") differ. ` +
        `ADR-0044's Decision keeps the floor at >=22.12.0, the toolchain's, so moving it needs an ADR that supersedes ADR-0044`,
    ).toBe(floor.join('.'));
  });

  it('reads engines ranges', () => {
    expect(lowestFrom('^20.19.0 || >=22.12.0', 22)).toEqual([22, 12, 0]);
    expect(lowestFrom('^20.19.0 || >=22.12.0', 24)).toEqual([24, 0, 0]);
    expect(lowestFrom('>=18.0.0', 22)).toEqual([22, 0, 0]);
    expect(() => lowestFrom('22.x', 22)).toThrow(/Can't read/);
    expect(() => floorOf('^22.12.0')).toThrow(/single/);
  });
});
