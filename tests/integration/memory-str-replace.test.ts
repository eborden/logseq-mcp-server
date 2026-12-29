import { readFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import type { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { openWriteGate, PROBE_PREFIX, WRITE_ENV, type Writer } from '../../scripts/lib/write-target.js';
import { connectFixture } from './helpers/fixture-client.js';
import { blocksOf, callTool, contentsOf, expectOnly, graphBeforeCommand, fileOf, isMemory, readGraph, savedGraph, settledGraph, sleep, type Block, type Graph, type Result } from './helpers/memory-write.js';
import { connectMcpToApi } from './helpers/server-under-test.js';

/**
 * `logseq_memory_str_replace` (#920, ADR-0047) through the real server on this worktree's instance copy of the fixture,
 * the only graph it writes to: `openWriteGate` refuses any other. The memory namespace is under the write gate's own
 * page prefix, and every page made here is deleted at the end.
 *
 * Every edit runs through `run`, which reads the whole graph, database and files, before and after it: nothing but the
 * page it edits may change, and the same call again changes nothing at all.
 */

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const NS = `${PROBE_PREFIX}/edits`;
const PAGE = `${NS}/terse-prs`;

describe('logseq_memory_str_replace - Integration', () => {
  let client: LogseqClient;
  let writer: Writer;
  let server: Client;
  let atStart: Graph;

  const graph = () => readGraph(client, writer.graphDir);
  const settled = () => settledGraph(client, writer.graphDir);
  /** For the graph before a command only: see `graphBeforeCommand`. */
  const atRest = () => graphBeforeCommand(client, writer.graphDir);
  const contents = (page: string) => contentsOf(client, page);
  const block = async (content: string): Promise<Block> => {
    const found = blocksOf(await graph(), PAGE).filter(each => each.content.startsWith(content));
    expect(found, content).toHaveLength(1);
    return found[0];
  };
  const file = () => readFile(join(writer.graphDir, fileOf(PAGE)), 'utf-8');
  const view = async (path: string): Promise<string> => {
    const result = (await server.callTool({ name: 'logseq_memory_view', arguments: { path } })) as { content: Array<{ text: string }> };
    return result.content[0].text;
  };
  const replace = (path: string, old_str: string, new_str: string) =>
    callTool(server, 'logseq_memory_str_replace', { path: `/memories/${path}`, old_str, new_str });

  /**
   * One edit with the graph around it: only the memory may change. Then the same call again, which must change nothing
   * at all, saying so or refusing.
   */
  async function run(old_str: string, new_str: string, path = 'terse-prs'): Promise<{ first: Result; second: Result }> {
    const before = await atRest();
    const first = await replace(path, old_str, new_str);
    const after = first.value.changed === true ? await savedGraph(client, writer.graphDir, before, `${NS}/${path}`) : await settled();
    expectOnly(before, after, first.value.changed === true ? [`${NS}/${path}`] : []);
    const second = await replace(path, old_str, new_str);
    expect(await settled(), 'the graph after the same call again').toEqual(after);
    if (!second.isError) expect(second.value.changed).toBe(false);
    return { first, second };
  }

  /** An edit that is made: the same uuids, one block's text changed, and a repeat that changes nothing. */
  async function edit(old_str: string, new_str: string): Promise<{ second: Result }> {
    const was = blocksOf(await graph(), PAGE);
    const { first, second } = await run(old_str, new_str);
    expect(first).toEqual({ isError: false, value: { path: '/memories/terse-prs', page: PAGE, changed: true } });
    const now = blocksOf(await graph(), PAGE);
    expect(now.map(each => each.uuid).sort()).toEqual(was.map(each => each.uuid).sort());
    const changed = now.filter(each => each.content !== was.find(old => old.uuid === each.uuid)!.content);
    expect(changed).toHaveLength(1);
    return { second };
  }

  async function refused(old_str: string, new_str: string, why: string, path = 'terse-prs'): Promise<void> {
    const { first, second } = await run(old_str, new_str, path);
    expect(first.isError, old_str).toBe(true);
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
      '- Keep them short, see [[project atlas]].',
      '  ```',
      '    two deep',
      '  ```',
      '  - Why: a long one stalls.',
      '- Ask Bob on Mon, Tue, Tue.',
      '- A spare line',
    ].join('\n');
    expect((await callTool(server, 'logseq_memory_create', { path: '/memories/terse-prs', file_text: text })).value.changed).toBe(true);

    const bare = { redirect: false, createFirstBlock: false };
    // a page of the user's inside the namespace, without the marker
    await writer.call('logseq.Editor.createPage', [`${NS}/unmarked`, {}, bare]);
    await writer.call('logseq.Editor.appendBlockInPage', [`${NS}/unmarked`, 'A list of my own.']);
    // a block of the user's that refers to a block of the memory
    const why = await block('Why');
    await writer.call('logseq.Editor.createPage', [`${PROBE_PREFIX}/referrer`, {}, bare]);
    await writer.call('logseq.Editor.appendBlockInPage', [`${PROBE_PREFIX}/referrer`, `see ((${why.uuid}))`]);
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

  it('edits a referred block in place: its uuid and the block that refers to it stay', async () => {
    const { second } = await edit('a long one stalls', 'long ones stall');
    expect(second.value.error).toContain('new_str is already there');
    const why = await block('Why');
    expect(why.content.split('\n')[0]).toBe('Why: long ones stall.');
    expect(await file()).toContain(`id:: ${why.uuid}`);
    expect(await view('/memories/terse-prs')).toContain('Why: long ones stall.');
  });

  it('keeps the uuid through a re-read, after which the id:: line is part of the block and is sent back', async () => {
    const before = await block('Why');
    await writer.appendToPageFile(PAGE, '\n- added outside LogSeq');
    for (let attempt = 0; attempt < 30; attempt += 1) {
      if (blocksOf(await graph(), PAGE).some(each => each.content === 'added outside LogSeq')) break;
      await sleep(1000);
    }
    await settled();
    expect((await block('Why')).content).toContain(`id:: ${before.uuid}`);
    await refused(before.uuid.slice(0, 8), '0', 'property line');
    await edit('long ones stall', 'long ones are skimmed');
    const after = await block('Why');
    expect(after.uuid).toBe(before.uuid);
    expect(after.content.split('\n')).toEqual(['Why: long ones are skimmed.', `id:: ${before.uuid}`]);
  });

  it('edits a value of the first block, and the page keeps its marker and takes the value', async () => {
    const { second } = await edit('wants short notes', 'wants brief notes');
    expect(second.value.error).toContain('new_str is already there');
    const page = (await graph()).pages[PAGE];
    expect(isMemory(page)).toBe(true);
    expect(page.properties?.description).toBe('Alice wants brief notes');
    expect((await contents(PAGE))[0].trimEnd()).toBe('0 agent-memory:: true\ndescription:: Alice wants brief notes\nmemory-type:: feedback');
    expect(await view('/memories')).toContain('Alice wants brief notes');
  });

  it('changes nothing when old_str is already inside new_str, and says so', async () => {
    const { first } = await run('brief', 'wants brief');
    expect(first).toEqual({ isError: false, value: { path: '/memories/terse-prs', page: PAGE, changed: false } });
  });

  it('refuses an edit a repeat would apply again, and takes the longer old_str', async () => {
    await refused('Mon, Tue', 'Mon', 'would replace again');
    await edit('Mon, Tue, Tue', 'Mon, Tue');
  });

  it('keeps a code block and its indentation as they are stored', async () => {
    await edit('  two deep', '  three deep');
    expect((await block('Keep them short')).content).toContain('```\n  three deep\n```');
  });

  it('empties a block, which stays', async () => {
    const spare = await block('A spare line');
    await edit('A spare line', '');
    expect(blocksOf(await graph(), PAGE).find(each => each.uuid === spare.uuid)?.content).toBe('');
  });

  it('refuses what would remove the marker, split the block, add a task or a macro, or match twice', async () => {
    await refused('agent-memory:: true\n', '', 'agent-memory:: true');
    await refused('true', 'false', 'agent-memory:: true');
    await refused('memory-type', 'kind', 'no property key');
    await refused('brief notes', `notes on [[${PROBE_PREFIX}/nowhere]]`, 'names a page');
    await refused('on Mon', 'on\n- Mon', 'split');
    await refused('Bob', '{{query Bob}}', 'macro');
    await refused('Ask', 'TODO Ask', 'task marker');
    await refused('three deep\n```', 'three deep', 'code fence');
    await refused('no such text', 'x', 'in no block');
    await refused('o', 'x', 'times');
  });

  it('sends back the macros and references a block holds, and never makes one LogSeq showed run', async () => {
    const page = `${NS}/macros`;
    const created = await callTool(server, 'logseq_memory_create', { path: '/memories/macros', file_text: '- A first note' });
    expect(created.value.changed).toBe(true);
    const why = (await block('Why')).uuid;
    const running = `Run {{query [[project atlas]]}} daily, see ((${why}))`;
    // the mark opens on one line and closes on a later one, so LogSeq shows the macro between them as text
    const shown = 'k1\nwrite **b\n{{video shown}}\nc** d';
    await writer.call('logseq.Editor.appendBlockInPage', [page, `${running}\nend`]);
    await writer.call('logseq.Editor.appendBlockInPage', [page, shown]);
    await settled();
    /** How many macros LogSeq has read in each block that has one. */
    const macros = async () => {
      const rows = await client.executeDatalogQuery<Array<[{ 'block/macros'?: unknown[]; macros?: unknown[] }]>>(
        '[:find (pull ?b [{:block/macros [:db/id]}]) :in $ ?n :where [?p :block/name ?n] [?b :block/page ?p] [?b :block/macros]]', page);
      return rows.map(([row]) => (row.macros ?? row['block/macros'] ?? []).length);
    };
    expect(await macros()).toEqual([1]);

    for (const [old_str, new_str] of [['daily', 'weekly'], ['\nend', '\nthe end']]) {
      const { first } = await run(old_str, new_str, 'macros');
      expect(first.value.changed, old_str).toBe(true);
    }
    // only the opening line would change, and LogSeq would run what it showed
    await refused('write **b', 'write b', 'may show it as text', 'macros');
    await refused('write **b\n', 'write **b\n\n', 'may show it as text', 'macros');
    await refused('the end', '{{query (todo now)}}', 'macro', 'macros');
    expect(await macros()).toEqual([1]);
    expect((await contents(page)).slice(-2)).toEqual([`0 ${running.replace('daily', 'weekly')}\nthe end`, `0 ${shown}`]);
  });

  it('never edits a page that is not a memory, or a path with no page', async () => {
    await refused('my own', 'yours', 'is not a memory', 'unmarked');
    await refused('a', 'b', 'there is no memory', 'nowhere');
  });

  it('leaves blocks as written when LogSeq reads the file again', async () => {
    const before = (await contents(PAGE)).map(content => content.trimEnd());
    await writer.appendToPageFile(PAGE, '\n- added again outside LogSeq');
    for (let attempt = 0; attempt < 30; attempt += 1) {
      if (blocksOf(await graph(), PAGE).some(each => each.content === 'added again outside LogSeq')) break;
      await sleep(1000);
    }
    await settled();
    expect((await contents(PAGE)).map(content => content.trimEnd())).toEqual([...before, '0 added again outside LogSeq']);
  });
});
