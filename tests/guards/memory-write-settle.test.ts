import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { graphBeforeCommand, settledGraph } from '../integration/helpers/memory-write.js';

/**
 * The shortcut of the memory write suites: `graphBeforeCommand` may answer from one read only when the graph still reads
 * as it last settled. A change to the database or a file must send it back to the full wait.
 */
describe('graphBeforeCommand', () => {
  let dir: string;
  let reads = 0;
  let pageName = 'project atlas';
  // `readGraph` makes two queries, the pages' first
  const client = {
    executeDatalogQuery: async (query: string) => {
      if (!query.includes('(pull ?p ')) return [];
      reads += 1;
      return [[{ name: pageName }]];
    },
  } as unknown as LogseqClient;

  const readsOf = async (read: () => Promise<unknown>) => {
    reads = 0;
    await read();
    return reads;
  };

  beforeAll(async () => {
    dir = await mkdtemp(join(tmpdir(), 'logseq-mcp-settle-'));
    for (const folder of ['pages', 'journals', 'logseq']) await mkdir(join(dir, folder));
    await writeFile(join(dir, 'logseq', 'config.edn'), '{}');
  });

  afterAll(async () => {
    await rm(dir, { recursive: true, force: true });
  });

  it('waits until the graph has settled once, then answers an unchanged graph from one read', async () => {
    expect(await readsOf(() => graphBeforeCommand(client, dir))).toBeGreaterThanOrEqual(4);
    expect(await readsOf(() => graphBeforeCommand(client, dir))).toBe(1);
  }, 30_000);

  it('waits again after the database or a file changes', async () => {
    await settledGraph(client, dir);
    pageName = 'project borealis';
    expect(await readsOf(() => graphBeforeCommand(client, dir))).toBeGreaterThanOrEqual(4);
    await writeFile(join(dir, 'pages', 'new.md'), '- added');
    expect(await readsOf(() => graphBeforeCommand(client, dir))).toBeGreaterThanOrEqual(4);
  }, 30_000);
});

describe('the memory suites use the shortcut only for the graph before a command', () => {
  const suites = join(dirname(fileURLToPath(import.meta.url)), '..', 'integration');
  // a doc comment, the import, the one definition of `atRest` and a baseline named `before`
  const ALLOWED = [/^\/\*\*/, /^import /, /^const atRest = \(\) => graphBeforeCommand\(client, writer\.graphDir\);$/, /^const before = await atRest\(\);$/];

  it('names it no other way', async () => {
    const uses: string[] = [];
    for (const name of (await readdir(suites)).filter(name => name.endsWith('.test.ts'))) {
      for (const line of (await readFile(join(suites, name), 'utf-8')).split('\n').map(line => line.trim())) {
        if (/\b(atRest|graphBeforeCommand)\b/.test(line)) uses.push(line);
      }
    }
    expect(uses.length).toBeGreaterThan(0);
    expect(uses.filter(line => !ALLOWED.some(form => form.test(line)))).toEqual([]);
  });
});
