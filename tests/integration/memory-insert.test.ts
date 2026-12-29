import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import type { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { openWriteGate, PROBE_PREFIX, WRITE_ENV, type Writer } from '../../scripts/lib/write-target.js';
import { connectFixture } from './helpers/fixture-client.js';
import { blocksOf, callTool, contentsOf, expectOnly, graphBeforeCommand, readGraph, savedGraph, settledGraph, sleep, type Graph, type Result } from './helpers/memory-write.js';
import { connectMcpToApi } from './helpers/server-under-test.js';

/**
 * `logseq_memory_insert` (#921, ADR-0047) through the real server on this worktree's instance copy of the fixture, the
 * only graph it writes to: `openWriteGate` refuses any other. The memory namespace is under the write gate's own page
 * prefix, and every page made here is deleted at the end.
 *
 * Every insert runs through `run`, which reads the whole graph, database and files, before and after it: nothing but
 * the page it adds to may change, and the same call again changes nothing at all.
 */

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const NS = `${PROBE_PREFIX}/inserts`;
const PAGE = `${NS}/terse-prs`;

/** Inserted text, each with the line of `view` it goes after, found by what that line says. */
const LINKED = `${PROBE_PREFIX}/linked`;
const TOP = `- ## A heading block\n- a top note about [[${LINKED}]] and #${PROBE_PREFIX}/tagged`;
const UNDER = '- a first child\n  ```\n      deep\n\n  ```\n  - nested in it\n    on two lines\n      the second indented';
const BESIDE = '- * a list item\n- beside\n  and more';
const END = '- the last one\n  - with a child\n    - and its child';

describe('logseq_memory_insert - Integration', () => {
  let client: LogseqClient;
  let writer: Writer;
  let server: Client;
  let atStart: Graph;

  const graph = () => readGraph(client, writer.graphDir);
  const settled = () => settledGraph(client, writer.graphDir);
  /** For the graph before a command only: see `graphBeforeCommand`. */
  const atRest = () => graphBeforeCommand(client, writer.graphDir);
  const contents = async (page: string) => (await contentsOf(client, page)).map(content => content.trimEnd());
  const viewLines = async (path = 'terse-prs'): Promise<string[]> => {
    const result = (await server.callTool({ name: 'logseq_memory_view', arguments: { path: `/memories/${path}` } })) as { content: Array<{ text: string }> };
    // the numbered lines of the Markdown result (ADR-0049): the lines that start with a number and a tab
    return result.content[0].text.split('\n').filter(line => /^\d+\t/.test(line)).map((line, at) => {
      expect(line.startsWith(`${at + 1}\t`), line).toBe(true);
      return line.slice(line.indexOf('\t') + 1);
    });
  };
  /** The number of the one line of the memory's text that reads `text`. */
  const lineOf = async (text: string, path = 'terse-prs'): Promise<number> => {
    const lines = await viewLines(path);
    const found = lines.flatMap((line, at) => (line === text ? [at + 1] : []));
    expect(found, text).toHaveLength(1);
    return found[0];
  };
  const insert = (path: string, insert_line: number, insert_text: string) =>
    callTool(server, 'logseq_memory_insert', { path: `/memories/${path}`, insert_line, insert_text });

  /**
   * One insert with the graph around it: only the memory may change. Then the same call again, which must change nothing
   * at all.
   */
  async function run(line: number, text: string, path = 'terse-prs'): Promise<{ first: Result; second: Result }> {
    const before = await atRest();
    const first = await insert(path, line, text);
    const after = first.value.changed === true ? await savedGraph(client, writer.graphDir, before, `${NS}/${path}`) : await settled();
    expectOnly(before, after, first.value.changed === true ? [`${NS}/${path}`] : []);
    const second = await insert(path, line, text);
    expect(await settled(), 'the graph after the same call again').toEqual(after);
    if (!second.isError) expect(second.value.changed).toBe(false);
    return { first, second };
  }

  /** An insert that is made: every block there before keeps its uuid and text, and `view` shows the new lines after the line. */
  async function added(line: number, text: string, shown: string[]): Promise<void> {
    const was = blocksOf(await graph(), PAGE);
    const lines = await viewLines();
    const { first } = await run(line, text);
    expect(first).toEqual({ isError: false, value: { path: '/memories/terse-prs', page: PAGE, changed: true } });
    const now = blocksOf(await graph(), PAGE);
    for (const old of was) expect(now.find(each => each.uuid === old.uuid)?.content.trimEnd()).toBe(old.content.trimEnd());
    expect(await viewLines()).toEqual([...lines.slice(0, line), ...shown, ...lines.slice(line)]);
  }

  async function refused(line: number, text: string, why: string, path = 'terse-prs'): Promise<void> {
    const { first, second } = await run(line, text, path);
    expect(first.isError, text).toBe(true);
    expect(first.value.error).toContain(why);
    expect(second).toEqual(first);
  }

  beforeAll(async () => {
    const connection = await connectFixture();
    client = connection.client;
    const { apiUrl, authToken } = connection.config;
    writer = await openWriteGate(client, apiUrl, ROOT, { [WRITE_ENV]: '1' });
    atStart = await settled();
    const withMemory = { apiUrl, authToken, memory: { namespace: NS } };
    server = await connectMcpToApi(withMemory, { tips: false });

    const text = [
      'description:: Alice wants short notes',
      'memory-type:: feedback',
      '- Keep them short.',
      '  - Why: a long one stalls.',
      '- Ask Bob on Mon.',
    ].join('\n');
    expect((await callTool(server, 'logseq_memory_create', { path: '/memories/terse-prs', file_text: text })).value.changed).toBe(true);
    // a page of the user's inside the namespace, without the marker
    await writer.call('logseq.Editor.createPage', [`${NS}/unmarked`, {}, { redirect: false, createFirstBlock: false }]);
    await writer.call('logseq.Editor.appendBlockInPage', [`${NS}/unmarked`, 'A list of my own.']);
    await settled();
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
    await sleep(3000);
    // the other suites count the graph's pages, so it is as it was
    const atEnd = await settled();
    expect(Object.keys(atEnd.pages).sort()).toEqual(Object.keys(atStart.pages).sort());
    expect(Object.keys(atEnd.blocks).sort()).toEqual(Object.keys(atStart.blocks).sort());
    expect(Object.keys(atEnd.files).sort()).toEqual(Object.keys(atStart.files).sort());
  });

  it('inserts first, after the properties', async () => {
    await added(3, TOP, ['- ## A heading block', `- a top note about [[${LINKED}]] and #${PROBE_PREFIX}/tagged`]);
  });

  it('inserts first under a block that has children', async () => {
    await added(await lineOf('- Keep them short.'), UNDER, [
      '  - a first child',
      '    ```',
      '        deep',
      '    ',
      '    ```',
      '    - nested in it',
      '      on two lines',
      '        the second indented',
    ]);
  });

  it('inserts beside a nested block with no children, between it and what follows', async () => {
    await added(await lineOf('  - Why: a long one stalls.'), BESIDE, ['  - * a list item', '  - beside', '    and more']);
  });

  it('inserts at the end', async () => {
    await added((await viewLines()).length, END, ['- the last one', '  - with a child', '    - and its child']);
  });

  it('refuses a line inside the properties or a block, and one past the end', async () => {
    const length = (await viewLines()).length;
    await refused(1, 'x', 'the earliest place is after line 3');
    await refused((await lineOf('  - a first child')), 'x', 'in the middle of a block');
    await refused(length + 1, 'x', `which has ${length} lines`);
  });

  it('never adds to a page that is not a memory, or a path with no page', async () => {
    await refused(1, 'x', 'is not a memory', 'unmarked');
    await refused(1, 'x', 'there is no memory', 'nowhere');
  });

  it('adds the blocks once when a retry is sent while the first call runs', async () => {
    const before = await atRest();
    const line = (await viewLines()).length;
    const [one, two] = await Promise.all([insert('terse-prs', line, '- sent twice'), insert('terse-prs', line, '- sent twice')]);
    expect([one.value.changed, two.value.changed].sort()).toEqual([false, true]);
    const after = await savedGraph(client, writer.graphDir, before, PAGE);
    expectOnly(before, after, [PAGE]);
    expect(blocksOf(after, PAGE)).toHaveLength(blocksOf(before, PAGE).length + 1);
  });

  it('leaves the blocks as written when LogSeq reads the file again, and still finds them there', async () => {
    const before = await contents(PAGE);
    await writer.appendToPageFile(PAGE, '\n- added outside LogSeq');
    for (let attempt = 0; attempt < 30; attempt += 1) {
      if (blocksOf(await graph(), PAGE).some(each => each.content === 'added outside LogSeq')) break;
      await sleep(1000);
    }
    await settled();
    expect(await contents(PAGE)).toEqual([...before, '0 added outside LogSeq']);
    for (const [line, text] of [
      [3, TOP],
      [await lineOf('- Keep them short.'), UNDER],
      [await lineOf('  - Why: a long one stalls.'), BESIDE],
    ] as const) {
      expect((await insert('terse-prs', line, text)).value.changed, text).toBe(false);
    }
  });

  it('adds nothing next to a numbered list item, where LogSeq would number the new blocks, and adds elsewhere', async () => {
    const text = '- steps\n  - first step\n  - second step\n- after';
    expect((await callTool(server, 'logseq_memory_create', { path: '/memories/numbered', file_text: text })).value.changed).toBe(true);
    const page = `${NS}/numbered`;
    for (const content of ['first step', 'second step']) {
      const block = blocksOf(await graph(), page).find(each => each.content === content)!;
      await writer.call('logseq.Editor.upsertBlockProperty', [block.uuid, 'logseq.order-list-type', 'number']);
    }
    await settled();
    // after a numbered sibling, before a numbered first child, and at the end of the list
    for (const line of [(await lineOf('  - first step', 'numbered')) + 1, await lineOf('- steps', 'numbered'), (await lineOf('- after', 'numbered')) - 1]) {
      await refused(line, '- new step', 'item of a numbered list', 'numbered');
    }
    // the next sibling of this place is not numbered, and the parent of the list gives no numbering
    const lines = await viewLines('numbered');
    const { first } = await run(lines.length, '- new step', 'numbered');
    expect(first.value.changed).toBe(true);
    const before = lines.indexOf('- steps');
    expect((await run(before, '- before the steps', 'numbered')).first.value.changed).toBe(true);
    expect((await viewLines('numbered')).filter(line => line.endsWith('new step') || line.endsWith('before the steps'))).toHaveLength(2);
    expect((await contents(page)).filter(content => content.includes('logseq.order-list-type'))).toHaveLength(2);
  });

  it('adds nothing to a memory with a block that could take the new ones into itself', async () => {
    const created = await callTool(server, 'logseq_memory_create', { path: '/memories/open-fence', file_text: '- A first note' });
    expect(created.value.changed).toBe(true);
    await writer.call('logseq.Editor.appendBlockInPage', [`${NS}/open-fence`, '$$\nx']);
    await settled();
    await refused(1, '```\n$$\n```', 'can\'t add beside safely', 'open-fence');
  });
});
