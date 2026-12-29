import { readFile, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import type { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { openWriteGate, PROBE_PREFIX, WRITE_ENV, type Writer } from '../../scripts/lib/write-target.js';
import { connectFixture } from './helpers/fixture-client.js';
import { blocksOf, callTool, expectOnly, graphBeforeCommand, fileOf, readGraph, savedGraph, settledGraph, sleep, type Graph, type Result } from './helpers/memory-write.js';
import { connectMcpToApi } from './helpers/server-under-test.js';

/**
 * `logseq_memory_delete` (#922, ADR-0047) through the real server on this worktree's instance copy of the fixture, the
 * only graph it writes to: `openWriteGate` refuses any other. The memory namespace is under the write gate's own page
 * prefix, and every page made here is deleted at the end.
 *
 * Every call runs with the whole graph, database and files, read before and after it: nothing but the deleted page may
 * change (and, in `logseq/config.edn`, the empty list of favorites LogSeq adds to a graph that has none), and the same
 * call again changes nothing at all.
 */

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const NS = `${PROBE_PREFIX}/deletes`;
const PAGE = `${NS}/terse-prs`;
/** A page of the user's, outside the namespace, that refers to the memories */
const REFERS = `${PROBE_PREFIX}/refers`;
/** A page of the user's whose first block names a memory as its alias: LogSeq makes an alias of a first block only */
const DECLARES = `${PROBE_PREFIX}/declares`;
const CONFIG = 'logseq/config.edn';
const EMPTY_FAVORITES = /\n *:favorites \[\]/;

describe('logseq_memory_delete - Integration', () => {
  let client: LogseqClient;
  let writer: Writer;
  let server: Client;
  let atStart: Graph;

  const graph = () => readGraph(client, writer.graphDir);
  const settled = () => settledGraph(client, writer.graphDir);
  /** For the graph before a command only: see `graphBeforeCommand`. */
  const atRest = () => graphBeforeCommand(client, writer.graphDir);
  const remove = (path: string) => callTool(server, 'logseq_memory_delete', { path: `/memories/${path}` });
  const create = (path: string, file_text: string) => callTool(server, 'logseq_memory_create', { path: `/memories/${path}`, file_text });
  const append = (page: string, content: string) => writer.call<{ uuid: string }>('logseq.Editor.appendBlockInPage', [page, content]);
  const emptyPage = (page: string) => writer.call('logseq.Editor.createPage', [page, {}, { redirect: false, createFirstBlock: false }]);
  const recycled = (page: string) => readFile(join(writer.graphDir, 'logseq/.recycle', fileOf(page).replace('/', '_')), 'utf-8');
  /** The graph with the empty list of favorites taken out of its config */
  const comparable = (of: Graph): Graph => ({ ...of, files: { ...of.files, [CONFIG]: of.files[CONFIG].replace(EMPTY_FAVORITES, '') } });

  /** A delete that is made, then the same call again, which finds no memory and changes nothing at all. */
  async function deleted(path: string): Promise<void> {
    const page = `${NS}/${path}`;
    const before = await atRest();
    expect(before.pages[page], page).toBeDefined();
    expect(await remove(path)).toEqual({ isError: false, value: { path: `/memories/${path}`, page, changed: true } });
    const after = await savedGraph(client, writer.graphDir, before, page);
    expectOnly(comparable(before), comparable(after), [page]);
    expect(after.pages[page]).toBeUndefined();
    expect(blocksOf(after, page)).toEqual([]);
    expect(after.files[fileOf(page)]).toBeUndefined();
    expect(await recycled(page)).toBe(before.files[fileOf(page)]);

    const again = await remove(path);
    expect(again.isError).toBe(true);
    expect(again.value.error).toContain('there is no memory at this path');
    expect(await settled(), 'the graph after the same call again').toEqual(after);
  }

  /** A call that is refused, twice over, and changes nothing. */
  async function refused(path: string, why: string): Promise<void> {
    const before = await atRest();
    const first: Result = await remove(path);
    expect(first.isError, path).toBe(true);
    expect(first.value.error).toContain(why);
    expect(await remove(path)).toEqual(first);
    expect(await settled()).toEqual(before);
  }

  async function setFavorites(favorites: string[]): Promise<void> {
    const file = join(writer.graphDir, CONFIG);
    const text = await readFile(file, 'utf-8');
    const line = `\n :favorites [${favorites.map(name => JSON.stringify(name)).join(' ')}]`;
    const given = /\n *:favorites \[[^\]]*\]/;
    await writeFile(file, given.test(text) ? text.replace(given, line) : text.replace(/\}\s*$/, `${line}}\n`));
    for (let attempt = 0; attempt < 30; attempt += 1) {
      const configs = await client.callAPI<{ favorites?: string[] }>('logseq.App.getCurrentGraphConfigs');
      if (JSON.stringify(configs.favorites ?? []) === JSON.stringify(favorites)) return;
      await sleep(1000);
    }
    throw new Error('LogSeq never read the favorites');
  }

  beforeAll(async () => {
    const connection = await connectFixture();
    client = connection.client;
    const { apiUrl, authToken } = connection.config;
    writer = await openWriteGate(client, apiUrl, ROOT, { [WRITE_ENV]: '1' });
    atStart = await settled();
    const withMemory = { apiUrl, authToken, memory: { namespace: NS } };
    server = await connectMcpToApi(withMemory, { tips: false });

    const made = [
      ['terse-prs', 'description:: Alice wants short notes\n- Keep them short.\n  - Why: a long one stalls.'],
      ['projects', '- a parent memory'],
      ['projects/atlas', '- a child memory'],
      ['linked-parent', '- a memory with a linked page under it'],
      ['favorite', '- a memory the user marked'],
      ['aliased', '- a memory another page names as its alias'],
      ['released', '- a memory someone releases'],
      ['twice', '- deleted by two calls at once'],
    ];
    for (const [path, text] of made) expect((await create(path, text)).value.changed, path).toBe(true);
    // a page of the user's inside the namespace, without the marker
    await emptyPage(`${NS}/unmarked`);
    await append(`${NS}/unmarked`, 'A list of my own.');
    // what refers to the memory that is deleted, and a link that makes a page under another
    await emptyPage(REFERS);
    const block = blocksOf(await graph(), PAGE).find(each => each.content === 'Keep them short.')!;
    // LogSeq makes a page named by an embedded uuid, which the clean-up removes
    expect(writer.claim(block.uuid)).toBe(true);
    for (const text of [`See [[${PAGE}]] and #${PAGE}`, `As ((${block.uuid})) says`, `{{embed ((${block.uuid}))}}`, `{{embed [[${PAGE}]]}}`, `A page under: [[${NS}/linked-parent/stub]]`]) {
      await append(REFERS, text);
    }
    await emptyPage(DECLARES);
    const alias = await append(DECLARES, 'x');
    await writer.call('logseq.Editor.updateBlock', [alias.uuid, `alias:: ${NS}/aliased`]);
    await settled();
  });

  afterAll(async () => {
    await server?.close();
    if (!writer) return;
    await writeFile(join(writer.graphDir, CONFIG), atStart.files[CONFIG]);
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

  it('deletes a memory and leaves the text of every block that refers to it, and the path can be used again', async () => {
    const referring = blocksOf(await settled(), REFERS).map(block => block.content);
    await deleted('terse-prs');
    expect(blocksOf(await graph(), REFERS).map(block => block.content)).toEqual(referring);
    expect((await create('terse-prs', '- a new fact')).value.changed).toBe(true);
    await deleted('terse-prs');
  });

  it('refuses a path with a page under it, a memory or one only a link made', async () => {
    await refused('projects', 'there are pages under this path');
    await refused('linked-parent', 'there are pages under this path');
  });

  it('refuses a page that is not a memory and a path with no page', async () => {
    await refused('unmarked', 'is not a memory');
    await refused('nowhere', 'there is no memory');
    const root = await callTool(server, 'logseq_memory_delete', { path: '/memories' });
    expect(root.isError).toBe(true);
  });

  it('refuses a page in an alias group', async () => {
    await refused('aliased', 'alias group');
  });

  it('refuses a favorite, which LogSeq would take out of the config, and deletes it once it is none', async () => {
    await setFavorites([`${NS}/favorite`]);
    await refused('favorite', 'favorites');
    await setFavorites([]);
    await deleted('favorite');
  });

  it('refuses a page whose marker line was removed while LogSeq still holds the property', async () => {
    const [first] = await client.callAPI<Array<{ uuid: string }>>('logseq.Editor.getPageBlocksTree', [`${NS}/released`]);
    await writer.call('logseq.Editor.removeBlockProperty', [first.uuid, 'agent-memory']);
    await settled();
    await refused('released', 'does not hold the agent-memory:: true line');
  });

  it('refuses a page LogSeq has not yet saved to a file, and deletes it once it has', async () => {
    const absent = await settled();
    expect((await create('fresh', '- just made')).value.changed).toBe(true);
    const early = await remove('fresh');
    expect(early.isError).toBe(true);
    expect(early.value.error).toContain('has not saved the page to a file yet');
    // wait for the file itself, not only for a graph that has stopped changing
    const saved = await savedGraph(client, writer.graphDir, absent, `${NS}/fresh`);
    expect(blocksOf(saved, `${NS}/fresh`).map(block => block.content)).toContain('just made');
    await deleted('fresh');
  });

  it('deletes a child, then the parent it left', async () => {
    await deleted('projects/atlas');
    await deleted('projects');
  });

  it('deletes once when a retry is sent while the first call runs', async () => {
    const before = await atRest();
    const results = await Promise.all([remove('twice'), remove('twice')]);
    expect(results.map(result => result.isError).sort()).toEqual([false, true]);
    const after = await savedGraph(client, writer.graphDir, before, `${NS}/twice`);
    expectOnly(comparable(before), comparable(after), [`${NS}/twice`]);
  });
});
