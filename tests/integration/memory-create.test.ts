import { readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import type { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { openWriteGate, PROBE_PREFIX, WRITE_ENV, type Writer } from '../../scripts/lib/write-target.js';
import { connectFixture } from './helpers/fixture-client.js';
import { connectMcpToApi } from './helpers/server-under-test.js';

/**
 * `logseq_memory_create` (#919, ADR-0046) through the real server on this worktree's instance copy of the fixture, the
 * only graph it writes to: `openWriteGate` refuses any other. The memory namespace is under the write gate's own page
 * prefix, so no other suite's memory listing sees these pages, and they are deleted at the end.
 *
 * Every command runs through `run`, which reads the whole graph, database and files, before and after it: nothing but
 * the pages a command is expected to write may change, a refusal writes none, and a new page elsewhere is only the
 * empty stub LogSeq makes for a namespace parent.
 */

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const NS = `${PROBE_PREFIX}/memories`;

interface Page {
  name: string;
  properties?: Record<string, unknown>;
  [key: string]: unknown;
}
interface Block {
  uuid: string;
  content: string;
  page: { name: string };
  [key: string]: unknown;
}
interface Graph {
  pages: Record<string, Page>;
  blocks: Record<string, Block>;
  files: Record<string, string>;
}
interface Result {
  isError: boolean;
  value: { path?: string; page?: string; changed?: boolean; error?: string };
}

const fileOf = (page: string) => `pages/${page.replaceAll('/', '___')}.md`;
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

describe('logseq_memory_create - Integration', () => {
  let client: LogseqClient;
  let writer: Writer;
  let server: Client;
  let atStart: Graph;

  async function graph(): Promise<Graph> {
    const pages = await client.executeDatalogQuery<Array<[Page]>>(
      '[:find (pull ?p [:block/name :block/original-name :block/properties :block/format {:block/alias [:block/name]}]) :where [?p :block/name]]'
    );
    const blocks = await client.executeDatalogQuery<Array<[Block]>>(
      '[:find (pull ?b [:block/uuid :block/content :block/properties :block/format {:block/parent [:db/id]} {:block/left [:db/id]} {:block/page [:block/name]}]) :where [?b :block/page]]'
    );
    const files: Record<string, string> = {};
    for (const folder of ['pages', 'journals']) {
      for (const file of await readdir(join(writer.graphDir, folder))) {
        files[`${folder}/${file}`] = await readFile(join(writer.graphDir, folder, file), 'utf-8');
      }
    }
    files['logseq/config.edn'] = await readFile(join(writer.graphDir, 'logseq/config.edn'), 'utf-8');
    return {
      pages: Object.fromEntries(pages.map(([page]) => [page.name, page])),
      blocks: Object.fromEntries(blocks.map(([block]) => [block.uuid, block])),
      files,
    };
  }

  /** The graph once LogSeq has stopped writing: two reads a while apart that agree. It saves files after a delay. */
  async function settled(): Promise<Graph> {
    let last = await graph();
    for (let attempt = 0; attempt < 20; attempt += 1) {
      await sleep(1500);
      const next = await graph();
      if (JSON.stringify(next) === JSON.stringify(last)) return next;
      last = next;
    }
    throw new Error('the graph never settled');
  }

  const blocksOf = (of: Graph, page: string) => Object.values(of.blocks).filter(block => block.page.name === page);
  const isMemory = (page: Page | undefined) => String(page?.properties?.['agent-memory']) === 'true';

  /** Everything of `of` that is not of a page in `writes`. */
  function outside(of: Graph, writes: string[]): Graph {
    const written = new Set(writes.map(fileOf));
    const keep = <T>(record: Record<string, T>, holds: (key: string, value: T) => boolean) =>
      Object.fromEntries(Object.entries(record).filter(([key, value]) => holds(key, value)));
    return {
      pages: keep(of.pages, name => !writes.includes(name)),
      blocks: keep(of.blocks, (_, block) => !writes.includes(block.page.name)),
      files: keep(of.files, file => !written.has(file)),
    };
  }

  function expectOnly(before: Graph, after: Graph, writes: string[]): void {
    for (const page of writes) {
      const old = before.pages[page];
      // only a page that did not exist, one with nothing on it, or a memory may be written
      expect(old === undefined || isMemory(old) || (old.properties === undefined && blocksOf(before, page).length === 0), page).toBe(true);
    }
    const [was, now] = [outside(before, writes), outside(after, writes)];
    const stubs = Object.values(now.pages).filter(page => !(page.name in was.pages));
    for (const stub of stubs) {
      expect(stub.properties, stub.name).toBeUndefined();
      expect(blocksOf(after, stub.name), stub.name).toEqual([]);
      delete now.pages[stub.name];
    }
    expect(now).toEqual(was);
  }

  async function call(args: Record<string, unknown>): Promise<Result> {
    const result = (await server.callTool({ name: 'logseq_memory_create', arguments: args })) as {
      content: Array<{ text: string }>;
      isError?: boolean;
    };
    expect(result.content).toHaveLength(1);
    return { isError: result.isError === true, value: JSON.parse(result.content[0].text) };
  }

  /**
   * One command, with the graph around it: only the pages in `writes` may change. Then the same command again, which
   * must change nothing at all, and answer that it did not, or refuse as it did before.
   */
  async function run(args: Record<string, unknown>, writes: string[] = []): Promise<Result> {
    const before = await settled();
    const first = await call(args);
    const after = await settled();
    expectOnly(before, after, writes);
    const second = await call(args);
    expect(await settled(), 'the graph after the same command again').toEqual(after);
    expect(second).toEqual(first.isError ? first : { isError: false, value: { ...first.value, changed: false } });
    return first;
  }

  async function refused(args: Record<string, unknown>, why: string): Promise<void> {
    const result = await run(args);
    expect(result.isError).toBe(true);
    expect(result.value.error).toContain(why);
  }

  const contents = async (page: string): Promise<string[]> => {
    type Node = { content: string; children?: Node[] };
    const tree = await client.callAPI<Node[]>('logseq.Editor.getPageBlocksTree', [page]);
    const walk = (nodes: Node[], depth: number): string[] =>
      nodes.flatMap(node => [`${depth} ${node.content}`, ...walk(node.children ?? [], depth + 1)]);
    return walk(tree, 0);
  };

  const view = async (path: string): Promise<string> => {
    const result = (await server.callTool({ name: 'logseq_memory_view', arguments: { path } })) as { content: Array<{ text: string }> };
    return result.content[0].text;
  };

  // Named as LogSeq would name the file of a memory, and titled as some other page
  const title = (of: string) => `title:: ${PROBE_PREFIX} ${of}\n- A block of mine.\n`;
  const fileNamed = (path: string) => `pages/${PROBE_PREFIX}___memories___${path}.md`;
  const THEIRS: Record<string, string> = {
    [fileNamed('titled')]: title('titled elsewhere'),
    // for the page only a link made
    [fileNamed('taken')]: title('taken elsewhere'),
    // the same file as the lowercase one where the filesystem folds case
    [`pages/Write-Probe___Memories___Capital.md`]: title('capital elsewhere'),
    // a second file with one title: LogSeq reads it and gives it no page
    [fileNamed('first-of-two')]: title('one title'),
    [fileNamed('second-of-two')]: title('one title'),
  };

  async function indexed(files: string[]): Promise<void> {
    for (let attempt = 0; attempt < 30; attempt += 1) {
      const rows = await client.executeDatalogQuery<Array<[string]>>('[:find ?path :where [?f :file/path ?path]]');
      const paths = new Set(rows.map(([path]) => path));
      if (files.every(file => paths.has(file))) return;
      await sleep(1000);
    }
    throw new Error('LogSeq did not read the files');
  }

  beforeAll(async () => {
    const connection = await connectFixture();
    client = connection.client;
    const { apiUrl, authToken } = connection.config;
    writer = await openWriteGate(client, apiUrl, ROOT, { [WRITE_ENV]: '1' });
    atStart = await settled();
    const withMemory = { apiUrl, authToken, memory: { namespace: NS } };
    server = await connectMcpToApi(withMemory, { tips: false });

    const bare = { redirect: false, createFirstBlock: false };
    // a page of the user's inside the namespace, without the marker
    await writer.call('logseq.Editor.createPage', [`${NS}/unmarked`, {}, bare]);
    await writer.call('logseq.Editor.appendBlockInPage', [`${NS}/unmarked`, 'A list of my own.']);
    // pages only a link made, and a name that another page declares as its alias
    await writer.call('logseq.Editor.createPage', [`${PROBE_PREFIX}/linker`, {}, bare]);
    await writer.call('logseq.Editor.appendBlockInPage', [`${PROBE_PREFIX}/linker`, `see [[${NS}/linked]], [[${NS}/waiting]] and [[${NS}/taken]]`]);
    await writer.call('logseq.Editor.createPage', [`${PROBE_PREFIX}/alias-source`, {}, bare]);
    // an alias is made by an update, not by `createPage` or an append; the second blank makes the update a change
    const alias = await writer.call<{ uuid: string }>('logseq.Editor.appendBlockInPage', [`${PROBE_PREFIX}/alias-source`, `alias::  ${NS}/aliased`]);
    await writer.call('logseq.Editor.updateBlock', [alias.uuid, `alias:: ${NS}/aliased`]);
    await writer.call('logseq.Editor.createPage', [`${NS}/org-page`, {}, { ...bare, format: 'org' }]);

    // the user's own files that LogSeq would write a memory to: each holds another page by its `title::` line, or none
    for (const [file, text] of Object.entries(THEIRS)) await writeFile(join(writer.graphDir, file), text);
    await indexed(Object.keys(THEIRS));
  });

  afterAll(async () => {
    await server?.close();
    if (!writer) return;
    const left = async () => Object.keys((await graph()).pages).filter(name => writer.owns(name));
    // the pages that link first, then the deepest, so that no link keeps a page alive
    const order = (name: string) => (name.startsWith(NS) ? name.length : 1000);
    for (let attempt = 0; attempt < 3; attempt += 1) {
      for (const name of (await left()).sort((a, b) => order(b) - order(a))) {
        await writer.call('logseq.Editor.deletePage', [name]);
      }
      await sleep(1500);
    }
    // a file with no page is not removed with one
    for (const file of Object.keys(THEIRS)) await rm(join(writer.graphDir, file), { force: true });
    await sleep(3000);
    // the other suites count the graph's pages, so it is as it was
    const atEnd = await settled();
    expect(Object.keys(atEnd.pages).sort()).toEqual(Object.keys(atStart.pages).sort());
    expect(Object.keys(atEnd.blocks).sort()).toEqual(Object.keys(atStart.blocks).sort());
    expect(Object.keys(atEnd.files).sort()).toEqual(Object.keys(atStart.files).sort());
  });

  const TEXT = [
    'description:: Alice wants short notes',
    'memory-type:: feedback',
    '- Keep them short, see [[project atlas]].',
    '  ```',
    '    two deep',
    '  ```',
    '  - Why: a long one stalls.',
    '- A second block',
    '  continued',
  ].join('\n');
  const STORED = [
    '0 agent-memory:: true\ndescription:: Alice wants short notes\nmemory-type:: feedback',
    '0 Keep them short, see [[project atlas]].\n```\n  two deep\n```',
    '1 Why: a long one stalls.',
    '0 A second block\ncontinued',
  ];

  it('creates a memory, its blocks stored as written, and a repeat changes nothing', async () => {
    const page = `${NS}/terse-prs`;
    const result = await run({ path: '/memories/terse-prs', file_text: TEXT }, [page]);
    expect(result).toEqual({ isError: false, value: { path: '/memories/terse-prs', page, changed: true } });
    expect((await contents(page)).map(content => content.trimEnd())).toEqual(STORED);
    expect(isMemory((await graph()).pages[page])).toBe(true);
    expect(await view('/memories/terse-prs')).toContain('two deep');
  });

  it('never overwrites a memory that differs, a page that is not a memory, an Org page or an alias', async () => {
    await refused({ path: '/memories/terse-prs', file_text: 'description:: Another\n- Something else.' }, 'differs from file_text');
    await refused({ path: '/memories/unmarked', file_text: TEXT }, 'is not a memory');
    await refused({ path: '/memories/org-page', file_text: TEXT }, 'Org page');
    // a write by this name is refused before it can follow the alias to the page that declares it
    await refused({ path: '/memories/aliased', file_text: TEXT }, 'alias group');
  });

  it('never writes over a file that holds something else, whichever page LogSeq read it as', async () => {
    for (const name of ['titled', 'taken', 'capital', 'first-of-two', 'second-of-two']) {
      await refused({ path: `/memories/${name}`, file_text: TEXT }, 'a file of the graph');
    }
    for (const [file, text] of Object.entries(THEIRS)) {
      expect(await readFile(join(writer.graphDir, file), 'utf-8'), file).toBe(text);
    }
  });

  it('refuses /memories and a text LogSeq would change, writing nothing', async () => {
    await refused({ path: '/memories', file_text: TEXT }, 'path');
    await refused({ path: '/memories/bad', file_text: '- TODO ask Bob' }, 'task marker');
  });

  it('adds the blocks to a page that holds only those properties', async () => {
    const page = `${NS}/halfway`;
    const properties = 'description:: Half written\nmemory-type:: project';
    expect((await run({ path: '/memories/halfway', file_text: properties }, [page])).value.changed).toBe(true);
    const result = await run({ path: '/memories/halfway', file_text: `${properties}\n- The rest.` }, [page]);
    expect(result.value.changed).toBe(true);
    expect((await contents(page)).map(content => content.trimEnd())).toEqual([
      '0 agent-memory:: true\ndescription:: Half written\nmemory-type:: project',
      '0 The rest.',
    ]);
  });

  it('writes a page only a link made, and sets its page properties', async () => {
    const page = `${NS}/linked`;
    expect((await graph()).pages[page]).toBeDefined();
    const result = await run({ path: '/memories/linked', file_text: TEXT }, [page]);
    expect(result).toEqual({ isError: false, value: { path: '/memories/linked', page, changed: true } });
    expect((await contents(page)).map(content => content.trimEnd())).toEqual(STORED);
    expect(isMemory((await graph()).pages[page])).toBe(true);
  });

  it('refuses that page while its property lines name a page that does not exist', async () => {
    await refused(
      { path: '/memories/waiting', file_text: `description:: see [[${PROBE_PREFIX}/nowhere]]\n- x` },
      `Missing: ${PROBE_PREFIX}/nowhere.`
    );
  });

  it('keeps an _ in a page name when LogSeq reads the file again', async () => {
    const page = `${NS}/under_score`;
    await run({ path: '/memories/under_score', file_text: 'description:: A name with _\n- One.' }, [page]);
    const before = await settled();
    expect(before.files[fileOf(page)]).toBeDefined();
    await writer.appendToPageFile(page, '\n- added outside LogSeq');
    for (let attempt = 0; attempt < 30; attempt += 1) {
      if (blocksOf(await graph(), page).some(block => block.content === 'added outside LogSeq')) break;
      await sleep(1000);
    }
    const after = await settled();
    expect(blocksOf(after, page).map(block => block.content.trimEnd())).toContain('added outside LogSeq');
    expect(Object.keys(after.pages).filter(name => name.startsWith(`${NS}/under`))).toEqual([page]);
    expect(after.pages[page]['original-name']).toBe(page);
    expect(isMemory(after.pages[page])).toBe(true);
    expect(await view('/memories/under_score')).toContain('added outside LogSeq');
  });
});
