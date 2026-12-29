import { readFile, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import type { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { openWriteGate, PROBE_PREFIX, WRITE_ENV, type Writer } from '../../scripts/lib/write-target.js';
import { connectFixture } from './helpers/fixture-client.js';
import { blocksOf, callTool, contentsOf, expectOnly, graphBeforeCommand, fileOf, readGraph, savedGraph, settledGraph, sleep, type Graph, type Result } from './helpers/memory-write.js';
import { connectMcpToApi } from './helpers/server-under-test.js';

/**
 * `logseq_memory_rename` (#923, ADR-0047) through the real server on this worktree's instance copy of the fixture, the
 * only graph it writes to: `openWriteGate` refuses any other. The memory namespace is under the write gate's own page
 * prefix, and every page made here is deleted at the end.
 *
 * Every call runs with the whole graph, database and files, read before and after it: nothing but the renamed memory and
 * the memory pages that link to it may change, a refused call changes nothing, and neither does the same call again.
 * LogSeq also puts one empty block, in no file, on the namespace parent of the new name when that page has no block.
 */

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const NS = `${PROBE_PREFIX}/renames`;
/** A memory, under the namespace, that links to the renamed one */
const LINKS = `${NS}/links`;
const CONFIG = 'logseq/config.edn';

describe('logseq_memory_rename - Integration', () => {
  let client: LogseqClient;
  let writer: Writer;
  let server: Client;
  let atStart: Graph;

  const graph = () => readGraph(client, writer.graphDir);
  const settled = () => settledGraph(client, writer.graphDir);
  /** For the graph before a command only: see `graphBeforeCommand`. */
  const atRest = () => graphBeforeCommand(client, writer.graphDir);
  const rename = (from: string, to: string) =>
    callTool(server, 'logseq_memory_rename', { old_path: `/memories/${from}`, new_path: `/memories/${to}` });
  const create = (path: string, file_text: string) => callTool(server, 'logseq_memory_create', { path: `/memories/${path}`, file_text });
  const append = (page: string, content: string) => writer.call<{ uuid: string }>('logseq.Editor.appendBlockInPage', [page, content, { focus: false }]);
  const emptyPage = (page: string) => {
    writer.claim(page);
    return writer.call('logseq.Editor.createPage', [page, {}, { redirect: false, createFirstBlock: false }]);
  };

  const parentOf = (page: string) => page.slice(0, page.lastIndexOf('/'));

  /** `after` without the empty block LogSeq puts on the new name's parent page when that page had none. */
  function withoutPlaceholder(before: Graph, after: Graph, page: string): Graph {
    const parent = parentOf(page);
    if (blocksOf(before, parent).length > 0) return after;
    const added = blocksOf(after, parent);
    expect(added.map(block => block.content), parent).toEqual(added.length > 0 ? [''] : []);
    return { ...after, blocks: Object.fromEntries(Object.entries(after.blocks).filter(([, block]) => block.page.name !== parent)) };
  }

  /** A memory made with `create`. */
  async function memory(path: string, text: string): Promise<void> {
    expect((await create(path, text)).value.changed, path).toBe(true);
  }

  /** The page's first block, its property lines, as `depth content`. */
  const firstBlockOf = async (page: string) => (await contentsOf(client, page))[0];
  /** The lines of the page's file above its first bullet. */
  const headOf = (of: Graph, page: string) => of.files[fileOf(page)].split(/^\s*- /m)[0];

  /** A rename that is made, then the same call again, which finds no memory and changes nothing at all. */
  async function renamed(from: string, to: string, rewritten: string[] = []): Promise<Graph> {
    const [old, next] = [`${NS}/${from}`, `${NS}/${to}`];
    const before = await atRest();
    const first = await firstBlockOf(old);
    expect(await rename(from, to)).toEqual({
      isError: false,
      value: { path: `/memories/${to}`, page: next, oldPath: `/memories/${from}`, changed: true },
    });
    const after = await savedGraph(client, writer.graphDir, before, next);
    // no line of the renamed memory's property block is added or changed
    expect(await firstBlockOf(next)).toBe(first);
    expect(headOf(after, next)).toBe(headOf(before, old));
    const compared = withoutPlaceholder(before, after, next);
    expectOnly(before, compared, [old, next, ...rewritten]);
    expect(after.pages[old], old).toBeUndefined();
    expect(after.files[fileOf(old)]).toBeUndefined();
    expect(Object.keys(compared.blocks).sort()).toEqual(Object.keys(before.blocks).sort());

    const again = await rename(from, to);
    expect(again.isError).toBe(true);
    expect(again.value.error).toContain('there is no memory at this path');
    expect(again.value.error).toContain(`A page is at new_path /memories/${to}`);
    expect(await settled(), 'the graph after the same call again').toEqual(after);
    return after;
  }

  /** A call that is refused, twice over, and changes nothing. */
  async function refused(from: string, to: string, why: string): Promise<void> {
    const before = await atRest();
    const first: Result = await rename(from, to);
    expect(first.isError, from).toBe(true);
    expect(first.value.error).toContain(why);
    expect(await rename(from, to)).toEqual(first);
    expect(await settled()).toEqual(before);
  }

  async function setConfig(line: string, read: (configs: Record<string, unknown>) => boolean): Promise<void> {
    // without the keys an earlier suite may have left: EDN refuses a map that holds one twice
    const config = atStart.files[CONFIG].replace(/\n *:favorites \[[^\]]*\]/g, '').replace(/\n *:default-home \{[^}]*\}/g, '');
    await writeFile(join(writer.graphDir, CONFIG), config.replace(/\}\s*$/, `\n ${line}}\n`));
    for (let attempt = 0; attempt < 30; attempt += 1) {
      if (read(await client.callAPI<Record<string, unknown>>('logseq.App.getCurrentGraphConfigs'))) return;
      await sleep(1000);
    }
    throw new Error('LogSeq never read the config');
  }

  beforeAll(async () => {
    const connection = await connectFixture();
    client = connection.client;
    const { apiUrl, authToken } = connection.config;
    writer = await openWriteGate(client, apiUrl, ROOT, { [WRITE_ENV]: '1' });
    atStart = await settled();
    const withMemory = { apiUrl, authToken, memory: { namespace: NS } };
    server = await connectMcpToApi(withMemory, { tips: false });
    // the page LogSeq makes for a property key this suite writes
    writer.claim('see-also');
  });

  afterAll(async () => {
    await server?.close();
    if (!writer) return;
    await writeFile(join(writer.graphDir, CONFIG), atStart.files[CONFIG]);
    const left = async () => Object.keys((await graph()).pages).filter(name => writer.owns(name));
    // the pages that link first, then the deepest, so that no link keeps a page alive
    const order = (name: string) => (name.startsWith(NS) ? name.length : 1000);
    for (let attempt = 0; attempt < 4; attempt += 1) {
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

  it('renames a memory and rewrites the links and tags of the memory pages that refer to it', async () => {
    const old = `${NS}/terse-prs`;
    await memory('terse-prs', 'description:: Alice wants short notes\n- Keep them short.\n  - Why: a long one stalls.');
    await memory(
      'links',
      `see-also:: [[${old}]]\n- See [[${old}]] and #${old}, and #${old}.\n- Again #[[${old}]] #${NS.toUpperCase()}/Terse-PRs\n  - [a note]([[${old}]]) {plain} \`[[${old}]]\``
    );
    await settled();
    const next = `${NS}/short-prs`;
    const after = await renamed('terse-prs', 'short-prs', [LINKS]);
    expect(await contentsOf(client, LINKS)).toEqual([
      `0 agent-memory:: true\nsee-also:: [[${next}]]`,
      `0 See [[${next}]] and #${next}, and #${next}.`,
      `0 Again #[[${next}]] #${next}`,
      `1 [a note]([[${next}]]) {plain} \`[[${next}]]\``,
    ]);
    expect(after.files[fileOf(LINKS)]).not.toContain('terse-prs');
    expect((await contentsOf(client, next)).slice(1)).toEqual(['0 Keep them short.', '1 Why: a long one stalls.']);
  });

  it('keeps a change made just before the rename, and renames a memory that links to itself', async () => {
    await memory('selfish', `- I am [[${NS}/selfish]].\n- Mon`);
    await settled();
    expect((await callTool(server, 'logseq_memory_str_replace', { path: '/memories/selfish', old_str: 'Mon', new_str: 'Tue' })).value.changed).toBe(true);
    const before = await graph();
    const first = await firstBlockOf(`${NS}/selfish`);
    expect((await rename('selfish', 'sub/selfless')).value.changed).toBe(true);
    const next = `${NS}/sub/selfless`;
    const after = await savedGraph(client, writer.graphDir, before, next);
    expect(await firstBlockOf(next)).toBe(first);
    expect(after.files[fileOf(next)]).toContain('- Tue');
    expect(after.files[fileOf(next)]).toContain(`I am [[${next}]].`);
  });

  it('leaves one empty block, in no file, on a parent page that had none, and none on one that holds text', async () => {
    await memory('moved', '- moved');
    await memory('holder', '- a parent with its own text');
    const before = await atRest();
    const first = await firstBlockOf(`${NS}/moved`);
    expect((await rename('moved', 'deep/er/moved')).value.changed).toBe(true);
    const after = await savedGraph(client, writer.graphDir, before, `${NS}/deep/er/moved`);
    expect(await firstBlockOf(`${NS}/deep/er/moved`)).toBe(first);
    expect(blocksOf(after, `${NS}/deep/er`).map(block => block.content)).toEqual(['']);
    expect(after.files[fileOf(`${NS}/deep/er`)]).toBeUndefined();
    expect(blocksOf(after, `${NS}/deep`)).toEqual([]);
    expect((await rename('deep/er/moved', 'holder/moved')).value.changed).toBe(true);
    const later = await savedGraph(client, writer.graphDir, after, `${NS}/holder/moved`);
    expect(await firstBlockOf(`${NS}/holder/moved`)).toBe(first);
    expect(blocksOf(later, `${NS}/holder`)).toEqual(blocksOf(after, `${NS}/holder`));
  });

  it('refuses a rename onto a page, of any kind, and leaves both', async () => {
    await memory('one', '- the first');
    await memory('two', '- the second');
    await emptyPage(`${NS}/plain`);
    await append(`${NS}/plain`, 'A list of my own.');
    await emptyPage(`${NS}/linking`);
    await append(`${NS}/linking`, `[[${NS}/only-linked]]`);
    for (const to of ['two', 'plain', 'only-linked', 'one']) await refused('one', to, 'a page exists at new_path');
    await refused('one', 'one/deeper', 'new_path is under old_path');
  });

  it('refuses a memory that a page other than a memory names, inside the namespace and outside it', async () => {
    let at = 0;
    for (const page of [`${NS}/unmarked`, `${PROBE_PREFIX}/refers`]) {
      for (const text of ['[[OLD]]', '#OLD', 'tags:: OLD', '{{embed [[OLD]]}}', '[[OLD/]]']) {
        at += 1;
        const path = `named-${at}`;
        const referring = `${page}-${at}`;
        await memory(path, '- named elsewhere');
        await emptyPage(referring);
        await append(referring, text.replaceAll('OLD', `${NS}/${path}`));
        await refused(path, `${path}-new`, 'a block on a page that is not a memory names it');
      }
    }
  });

  it('refuses a memory whose first block holds its name, where LogSeq would add a title:: line', async () => {
    const values = [
      ['plain-own', `about ${NS}/plain-own only`],
      ['longer', `see ${NS}/longer-2 here`],
      ['upper', `see ${NS.toUpperCase()}/Upper`],
    ];
    for (const [path, value] of values) {
      await memory(path, `description:: ${value}\n- a fact`);
      await refused(path, `${path}-new`, 'LogSeq would add a title:: line to it');
    }
    // `create` refuses a link to the page it is about to make, so the link is written afterwards
    await memory('selfprop', '- a fact');
    const [first] = await client.callAPI<Array<{ uuid: string }>>('logseq.Editor.getPageBlocksTree', [`${NS}/selfprop`]);
    await writer.call('logseq.Editor.updateBlock', [first.uuid, `agent-memory:: true\ndescription:: see [[${NS}/selfprop]]`]);
    await settled();
    await refused('selfprop', 'selfprop-new', 'LogSeq would add a title:: line to it');
  });

  it('renames a memory that another memory in an alias group links to only once the alias is gone', async () => {
    await memory('pointed', '- pointed at');
    await memory('pointer', `- See [[${NS}/pointed]].`);
    const declares = `${PROBE_PREFIX}/declares-pointer`;
    await emptyPage(declares);
    const alias = await append(declares, 'x');
    await writer.call('logseq.Editor.updateBlock', [alias.uuid, `alias:: ${NS}/pointer`]);
    await settled();
    await refused('pointed', 'pointed-new', 'the memory /memories/pointer refers to it and can\'t be rewritten: it is in an alias group');
  });

  it('refuses while a memory names it in a form LogSeq would not rewrite', async () => {
    await memory('spelled', '- spelled');
    await memory('speller', `- See [[${NS.toUpperCase()}/Spelled]]`);
    await refused('spelled', 'spelled-new', 'the memory /memories/speller refers to it');
  });

  it('refuses a memory that was released by removing its marker line, as the source and as a referrer', async () => {
    await memory('held', '- held');
    await memory('released', `- [[${NS}/held]]`);
    const [first] = await client.callAPI<Array<{ uuid: string }>>('logseq.Editor.getPageBlocksTree', [`${NS}/released`]);
    await writer.call('logseq.Editor.removeBlockProperty', [first.uuid, 'agent-memory']);
    await settled();
    await refused('released', 'released-new', 'does not hold the agent-memory:: true line');
    await refused('held', 'held-new', 'a block on a page that is not a memory names it');
  });

  it('refuses pages under the path and a title that holds its name, which LogSeq would rename too', async () => {
    await memory('parent', '- a parent');
    await memory('parent/child', '- a child');
    await refused('parent', 'parent-new', 'there are pages under old_path');
    await memory('titled', '- titled');
    await emptyPage(`${PROBE_PREFIX} about [[${NS}/titled]]`);
    await append(`${PROBE_PREFIX} about [[${NS}/titled]]`, 'x');
    await refused('titled', 'titled-new', 'the title of another page');
  });

  it('refuses a page the config names, which LogSeq would rewrite, and renames it once it does not', async () => {
    await memory('home', '- a memory the config names');
    await setConfig(`:favorites [${JSON.stringify(`${NS}/home`)}]`, configs => JSON.stringify(configs.favorites) === JSON.stringify([`${NS}/home`]));
    await refused('home', 'home-new', 'favorites');
    await setConfig(`:favorites [] :default-home {:page ${JSON.stringify(`${NS}/home`)}}`, configs => (configs['default-home'] as { page?: string } | undefined)?.page === `${NS}/home`);
    await refused('home', 'home-new', ':default-home');
    await setConfig(':favorites []', configs => configs['default-home'] === undefined);
    await renamed('home', 'home-new');
  });

  it('refuses a page that is not a memory, one in an alias group and a path with no page', async () => {
    await refused('plain', 'plain-new', 'is not a memory');
    await refused('only-linked', 'nowhere-new', 'there is no memory at this path');
    await refused('nowhere', 'nowhere-new', 'No page is at new_path');
    await memory('aliased', '- aliased');
    const declares = `${PROBE_PREFIX}/declares`;
    await emptyPage(declares);
    const alias = await append(declares, 'x');
    await writer.call('logseq.Editor.updateBlock', [alias.uuid, `alias:: ${NS}/aliased`]);
    await refused('aliased', 'aliased-new', 'alias group');
  });

  it('renames once when a retry is sent while the first call runs', async () => {
    await memory('twice', '- renamed by two calls at once');
    const before = await atRest();
    const first = await firstBlockOf(`${NS}/twice`);
    const results = await Promise.all([rename('twice', 'once'), rename('twice', 'once')]);
    expect(results.map(result => result.isError).sort()).toEqual([false, true]);
    const after = await savedGraph(client, writer.graphDir, before, `${NS}/once`);
    expectOnly(before, withoutPlaceholder(before, after, `${NS}/once`), [`${NS}/twice`, `${NS}/once`]);
    expect(await firstBlockOf(`${NS}/once`)).toBe(first);
    expect(await readFile(join(writer.graphDir, fileOf(`${NS}/once`)), 'utf-8')).toContain('renamed by two calls at once');
  });
});
