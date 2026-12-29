import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { readdirSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { GATED_METHODS, isProbePage, openWriteGate, PROBE_PREFIX, storedName, WriteRefused } from '../../scripts/lib/write-target.js';
import { instancePaths } from '../../scripts/logseq-instance/instance.js';

// The write probes (#906) are the only tooling that writes to a graph. These tests pin the gate they go through:
// no write without PROBE_WRITE=1, none to anything but this checkout's instance copy, and none to a page the probe
// did not make. They run on a fake LogSeq and a temporary folder.

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const API = 'http://127.0.0.1:12345';
const BLOCK_OF_FIXTURE_PAGE = '11111111-1111-4111-8111-111111111111';
const BLOCK_OF_PROBE_PAGE = '22222222-2222-4222-8222-222222222222';
/** A page whose name is shaped like a uuid, which no block or page has as its uuid. */
const UUID_NAMED_PAGE = '33333333-3333-4333-8333-333333333333';
const NO_SUCH_UUID = '44444444-4444-4444-8444-444444444444';

let root: string;
let copy: string;

/** A fake LogSeq: the open graph, the pages it holds and every API method it was asked for. */
function fakeLogseq(open: () => string, pages: string[] = ['alice', 'logseq-mcp-fixture-sentinel']) {
  const calls: string[] = [];
  const client = {
    async callAPI(method: string) {
      calls.push(method);
      return method === 'logseq.App.getCurrentGraph' ? { path: open() } : null;
    },
    async executeDatalogQuery(query: string) {
      if (query.includes('pull')) return [[{ properties: { 'fixture-version': 2 } }]];
      if (query.includes(BLOCK_OF_FIXTURE_PAGE)) return query.includes('?b :block/uuid') ? [['alice']] : [];
      if (query.includes(BLOCK_OF_PROBE_PAGE)) return query.includes('?b :block/uuid') ? [[`${PROBE_PREFIX} page`]] : [];
      if (query.includes('#uuid')) return [];
      return pages.map(name => [name]);
    }
  };
  const writes = () => calls.filter(method => method !== 'logseq.App.getCurrentGraph');
  return { client: client as unknown as LogseqClient, calls, writes };
}

async function record(overrides: Record<string, unknown> = {}) {
  const paths = instancePaths(root);
  await writeFile(
    paths.record,
    JSON.stringify({
      pid: 4321,
      port: 12345,
      apiUrl: API,
      graphDir: copy,
      profileDir: paths.profile,
      configPath: paths.config,
      logPath: paths.log,
      startedAt: '2025-01-01T00:00:00.000Z',
      ...overrides
    })
  );
}

const on = { PROBE_WRITE: '1' };
const open = (client: LogseqClient, env: Record<string, string> = on, apiUrl = API) => openWriteGate(client, apiUrl, root, env);

beforeEach(async () => {
  root = await realpath(await mkdtemp(join(tmpdir(), 'probe-write-')));
  copy = instancePaths(root).graph;
  await mkdir(join(copy, 'pages'), { recursive: true });
  await writeFile(join(copy, 'pages', 'logseq-mcp-fixture-sentinel.md'), 'fixture-version:: 2\n');
  await record();
});

afterEach(async () => {
  await rm(root, { recursive: true, force: true });
});

describe('the write gate', () => {
  it('opens on this checkout’s instance copy', async () => {
    const { client } = fakeLogseq(() => copy);
    await expect(open(client)).resolves.toMatchObject({ graphDir: copy });
  });

  it('makes no call at all without PROBE_WRITE=1', async () => {
    for (const env of [{}, { PROBE_WRITE: '0' }, { PROBE_WRITE: 'true' }, { PROBE_EDIT: '1' }] as Record<string, string>[]) {
      const { client, calls } = fakeLogseq(() => copy);
      await expect(open(client, env)).rejects.toThrow(/PROBE_WRITE is not 1/);
      expect(calls).toEqual([]);
    }
  });

  it('refuses a config that is not the recorded instance’s, without a call', async () => {
    for (const apiUrl of ['http://127.0.0.1:12315', 'http://127.0.0.1:12346', 'http://localhost:12345']) {
      const { client, calls } = fakeLogseq(() => copy);
      await expect(open(client, on, apiUrl)).rejects.toThrow(/apiUrl is not the recorded instance/);
      expect(calls).toEqual([]);
    }
  });

  it('refuses a recorded address outside the instance ports, without a call', async () => {
    for (const apiUrl of ['http://127.0.0.1:12315', 'http://example.com:12345', 'http://127.0.0.1']) {
      await record({ apiUrl });
      const { client, calls } = fakeLogseq(() => copy);
      await expect(open(client, on, apiUrl)).rejects.toThrow(/not an instance address/);
      expect(calls).toEqual([]);
    }
  });

  it('refuses when no instance is recorded', async () => {
    await rm(instancePaths(root).record);
    const { client, calls } = fakeLogseq(() => copy);
    await expect(open(client)).rejects.toThrow(/no instance is recorded/);
    expect(calls).toEqual([]);
  });

  it('refuses another open graph, even one with the same folder names and sentinel', async () => {
    const other = join(await mkdtemp(join(root, 'other-')), '.logseq-instance', 'graph');
    await mkdir(join(other, 'pages'), { recursive: true });
    await writeFile(join(other, 'pages', 'logseq-mcp-fixture-sentinel.md'), 'fixture-version:: 2\n');
    const { client, writes } = fakeLogseq(() => other);
    await expect(open(client)).rejects.toThrow(/does not have .* open/);
    expect(writes()).toEqual([]);
  });

  it('refuses a copy that is a link to another folder', async () => {
    const elsewhere = await mkdtemp(join(root, 'elsewhere-'));
    await rm(copy, { recursive: true });
    await symlink(elsewhere, copy);
    await record({ graphDir: elsewhere });
    const { client, writes } = fakeLogseq(() => elsewhere);
    await expect(open(client)).rejects.toThrow(/is not a directory of this checkout/);
    expect(writes()).toEqual([]);
  });

  it('refuses a graph that already holds a probe page', async () => {
    const { client } = fakeLogseq(() => copy, [`${PROBE_PREFIX} left over`]);
    await expect(open(client)).rejects.toThrow(/already holds 1/);
  });

  it('acts only on pages the probe made', async () => {
    const { client, writes } = fakeLogseq(() => copy);
    const writer = await open(client);
    for (const [method, args] of [
      ['logseq.Editor.deletePage', ['alice']],
      ['logseq.Editor.renamePage', [`${PROBE_PREFIX} a`, 'alice']],
      ['logseq.Editor.renamePage', ['alice', `${PROBE_PREFIX} a`]],
      ['logseq.Editor.createPage', ['my page']],
      ['logseq.Editor.removeBlock', [BLOCK_OF_FIXTURE_PAGE]],
      ['logseq.Editor.updateBlock', [BLOCK_OF_FIXTURE_PAGE, 'x']],
      ['logseq.Editor.removeBlock', []],
      ['logseq.App.quit', []]
    ] as [string, unknown[]][]) {
      await expect(writer.call(method, args), `${method} ${JSON.stringify(args)}`).rejects.toThrow(WriteRefused);
    }
    expect(writes()).toEqual([]);

    await writer.call('logseq.Editor.deletePage', [`${PROBE_PREFIX} a`]);
    await writer.call('logseq.Editor.removeBlock', [BLOCK_OF_PROBE_PAGE]);
    expect(writes()).toEqual(['logseq.Editor.deletePage', 'logseq.Editor.removeBlock']);
  });

  it('never claims a page that existed when it opened', async () => {
    const { client, writes } = fakeLogseq(() => copy);
    const writer = await open(client);
    expect(writer.claim('Alice')).toBe(false);
    await expect(writer.call('logseq.Editor.deletePage', ['Alice'])).rejects.toThrow(WriteRefused);
    expect(writer.claim('Jan 1st, 2025')).toBe(true);
    await writer.call('logseq.Editor.createPage', ['Jan 1st, 2025']);
    expect(writes()).toEqual(['logseq.Editor.createPage']);
  });

  it('checks a uuid-shaped page name like any other name', async () => {
    const { client, writes } = fakeLogseq(() => copy, [UUID_NAMED_PAGE, 'alice', 'logseq-mcp-fixture-sentinel']);
    const writer = await open(client);
    const own = `${PROBE_PREFIX} a`;
    for (const [method, args] of [
      ['logseq.Editor.deletePage', [UUID_NAMED_PAGE]],
      ['logseq.Editor.renamePage', [own, UUID_NAMED_PAGE]],
      ['logseq.Editor.renamePage', [UUID_NAMED_PAGE, own]],
      ['logseq.Editor.appendBlockInPage', [UUID_NAMED_PAGE, 'x']],
      ['logseq.Editor.createPage', [NO_SUCH_UUID]],
      ['logseq.Editor.deletePage', [NO_SUCH_UUID]]
    ] as [string, unknown[]][]) {
      await expect(writer.call(method, args), `${method} ${JSON.stringify(args)}`).rejects.toThrow(WriteRefused);
    }
    expect(writes()).toEqual([]);

    // Where LogSeq takes a uuid, one that nothing has reaches nothing
    await writer.call('logseq.Editor.removeBlock', [NO_SUCH_UUID]);
    expect(writes()).toEqual(['logseq.Editor.removeBlock']);
  });

  it('never follows a claimed uuid-shaped name to a block of another page', async () => {
    const { client, writes } = fakeLogseq(() => copy);
    const writer = await open(client);
    // No page has this name, so it can be claimed, but the block with this uuid is on a fixture page
    expect(writer.claim(BLOCK_OF_FIXTURE_PAGE)).toBe(true);
    for (const method of ['logseq.Editor.appendBlockInPage', 'logseq.Editor.removeBlock', 'logseq.Editor.deletePage']) {
      await expect(writer.call(method, [BLOCK_OF_FIXTURE_PAGE]), method).rejects.toThrow(WriteRefused);
    }
    expect(writes()).toEqual([]);
  });

  it('claims a spelling LogSeq reads as another name only when that name is a probe page’s', async () => {
    const { client, writes } = fakeLogseq(() => copy);
    const writer = await open(client);
    for (const spelling of ['[[alice]]', '#Alice', '  alice  ', 'alice/', '/alice', '#[[alice]]/', '[[my page]]']) {
      expect(writer.claim(spelling), spelling).toBe(false);
      await expect(writer.call('logseq.Editor.deletePage', [spelling]), spelling).rejects.toThrow(WriteRefused);
    }
    expect(writes()).toEqual([]);
    expect(writer.claim(`[[${PROBE_PREFIX} brackets]]`)).toBe(true);
    expect(storedName(`  #[[${PROBE_PREFIX} A]]/ `)).toBe(`${PROBE_PREFIX} a`);
  });

  it('stops writing when LogSeq opens another graph', async () => {
    let current = copy;
    const { client, writes } = fakeLogseq(() => current);
    const writer = await open(client);
    current = root;
    await expect(writer.call('logseq.Editor.createPage', [`${PROBE_PREFIX} a`])).rejects.toThrow(/no longer has/);
    expect(writes()).toEqual([]);
  });

  it('appends only to the file of a probe page', async () => {
    const { client } = fakeLogseq(() => copy);
    const writer = await open(client);
    await expect(writer.appendToPageFile('alice', 'x')).rejects.toThrow(WriteRefused);
    expect(await readFile(join(copy, 'pages', 'logseq-mcp-fixture-sentinel.md'), 'utf-8')).toBe('fixture-version:: 2\n');
  });

  it('knows a probe page by its prefix, in any case', () => {
    expect(isProbePage(`${PROBE_PREFIX}/a`)).toBe(true);
    expect(isProbePage(PROBE_PREFIX.toUpperCase())).toBe(true);
    expect(isProbePage(`a ${PROBE_PREFIX}`)).toBe(false);
  });
});

// The gate is only worth something if the probe writes through it and nowhere else
describe('the write probes', () => {
  const code = (path: string) =>
    readFileSync(join(repoRoot, path), 'utf-8')
      .split('\n')
      .filter(line => !/^\s*(\/\/|\/\*\*|\*)/.test(line))
      .join('\n');
  const probe = code('scripts/lib/probe-write.ts');
  const entry = code('scripts/probe-constraints.ts');

  it('run only with PROBE_WRITE=1', () => {
    expect(entry).toMatch(/if \(process\.env\[WRITE_ENV\] === '1'\) \{\s*await probeWrites\(/);
    expect(entry.split('probeWrites(').length - 1).toBe(1);
  });

  it('open the gate before anything else, and reach LogSeq’s writes only through it', () => {
    expect(probe).toMatch(/await openWriteGate\(client, apiUrl, root\)/);
    expect(probe).toContain('await writer.call(method, args)');
    // The client is used twice: for Datalog reads and for the reads named in READS
    expect(probe.match(/client\.\w+[<(]/g)).toEqual(['client.executeDatalogQuery<', 'client.callAPI<']);
    const reads = probe.match(/const READS = new Set\(\[([^\]]*)\]\)/)?.[1] ?? '';
    expect(reads).toContain('logseq.Editor.getPage');
    for (const method of Object.keys(GATED_METHODS)) expect(reads, `${method} writes`).not.toContain(`'${method}'`);
  });

  const writes = Object.keys(GATED_METHODS).map(method => method.replaceAll('.', '\\.'));
  const named = new RegExp(`['"\`](${writes.join('|')})['"\`]`);
  const writeSuites = ['tests/integration/memory-create.test.ts', 'tests/integration/memory-str-replace.test.ts', 'tests/integration/memory-insert.test.ts', 'tests/integration/memory-delete.test.ts', 'tests/integration/memory-rename.test.ts', 'tests/integration/memory-scope.test.ts'];

  it('are the only code in the repo’s tooling that names a LogSeq write method, the gated write suites aside', () => {
    const theProbe = ['scripts/lib/probe-write.ts', 'scripts/lib/write-target.ts'];
    const tooling = ['scripts', 'tests/integration'].flatMap(dir =>
      readdirSync(join(repoRoot, dir), { recursive: true, encoding: 'utf-8' })
        .filter(path => /\.(ts|mts|js|mjs|cjs|sh)$/.test(path) && !path.split('/').includes('node_modules'))
        .map(path => `${dir}/${path}`)
    );
    // The walk reaches the scripts, their libraries and the integration helpers
    expect(tooling).toEqual(
      expect.arrayContaining([...theProbe, 'scripts/probe-constraints.ts', 'tests/integration/helpers/fixture-graph.ts'])
    );
    for (const path of tooling.filter(path => !theProbe.includes(path) && !writeSuites.includes(path))) {
      expect(code(path), path).not.toMatch(named);
    }
  });

  // A suite can also write through the server, naming no LogSeq method, so it is listed by the tool it calls (#935)
  const writingTools = (JSON.parse(readFileSync(join(repoRoot, 'tests/data/parity/tool-list-memory.json'), 'utf-8')) as Array<{ name: string; annotations: { readOnlyHint: boolean } }>)
    .filter(tool => !tool.annotations.readOnlyHint)
    .map(tool => tool.name);
  const writesThroughTheServer = (suite: string) =>
    /\bmemory['"]?\s*:\s*(\{|true\b)/.test(suite) && writingTools.some(tool => new RegExp(`\\b${tool}\\b`).test(suite));

  it('lists every integration suite that turns the memory tools on and calls one that writes', () => {
    expect(writingTools).toContain('logseq_memory_create');
    const unlisted = readdirSync(join(repoRoot, 'tests/integration'), { recursive: true, encoding: 'utf-8' })
      .filter(path => path.endsWith('.ts'))
      .map(path => `tests/integration/${path}`)
      .filter(path => writesThroughTheServer(code(path)) && !writeSuites.includes(path));
    expect(unlisted).toEqual([]);
    for (const path of writeSuites) expect(writesThroughTheServer(code(path)), path).toBe(true);
    // it holds what it is for: both halves are needed
    expect(writesThroughTheServer("connect({ memory: {} }); call('logseq_memory_create')")).toBe(true);
    expect(writesThroughTheServer("write({ memory: true }); call('logseq_memory_create')")).toBe(true);
    expect(writesThroughTheServer("connect({ memory: {} }); call('logseq_memory_view')")).toBe(false);
    expect(writesThroughTheServer("call('logseq_memory_create')")).toBe(false);
  });

  // The suites of the memory tools that write (#919) set up and remove their own pages
  it('name a write method in a write suite only where it is handed to the gated writer', () => {
    for (const path of writeSuites) {
      // and it runs after the suites that count the graph's pages
      expect(code('vitest.integration.config.ts'), path).toContain(`'${path}'`);
      const suite = code(path);
      expect(suite, path).toMatch(/await openWriteGate\(/);
      const rest = suite.replace(new RegExp(`writer\\.call(<[^()]*>)?\\(\\s*['"\`](${writes.join('|')})['"\`]`, 'g'), '');
      expect(rest, path).not.toMatch(named);
    }
  });
});
