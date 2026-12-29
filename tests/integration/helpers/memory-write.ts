/**
 * What the suites of the memory tools that write share: the whole graph, database and files, read before and after a
 * command, so that nothing but the pages the command is expected to write may change. It reads only; a suite makes its
 * writes through its own gated writer.
 */
import { readdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { expect } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import type { LogseqClient } from '../../../scripts/lib/logseq-api.js';

export interface Page {
  name: string;
  properties?: Record<string, unknown>;
  [key: string]: unknown;
}
export interface Block {
  uuid: string;
  content: string;
  page: { name: string };
  [key: string]: unknown;
}
export interface Graph {
  pages: Record<string, Page>;
  blocks: Record<string, Block>;
  files: Record<string, string>;
}
export interface Result {
  isError: boolean;
  value: { path?: string; page?: string; changed?: boolean; error?: string };
}

export const fileOf = (page: string) => `pages/${page.replaceAll('/', '___')}.md`;
export const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
export const blocksOf = (of: Graph, page: string) => Object.values(of.blocks).filter(block => block.page.name === page);
export const isMemory = (page: Page | undefined) => String(page?.properties?.['agent-memory']) === 'true';

export async function readGraph(client: LogseqClient, graphDir: string): Promise<Graph> {
  const pages = await client.executeDatalogQuery<Array<[Page]>>(
    '[:find (pull ?p [:block/name :block/original-name :block/properties :block/format {:block/alias [:block/name]}]) :where [?p :block/name]]'
  );
  const blocks = await client.executeDatalogQuery<Array<[Block]>>(
    '[:find (pull ?b [:block/uuid :block/content :block/properties :block/format {:block/parent [:db/id]} {:block/left [:db/id]} {:block/page [:block/name]}]) :where [?b :block/page]]'
  );
  const files: Record<string, string> = {};
  for (const folder of ['pages', 'journals']) {
    for (const file of await readdir(join(graphDir, folder))) {
      files[`${folder}/${file}`] = await readFile(join(graphDir, folder, file), 'utf-8');
    }
  }
  files['logseq/config.edn'] = await readFile(join(graphDir, 'logseq/config.edn'), 'utf-8');
  return {
    pages: Object.fromEntries(pages.map(([page]) => [page.name, page])),
    blocks: Object.fromEntries(blocks.map(([block]) => [block.uuid, block])),
    files,
  };
}

/** What `settledGraph` last answered for each graph, as text. A test file is its own module instance, so it starts empty. */
const lastSettled = new Map<string, string>();

/**
 * The graph once LogSeq has stopped writing: three reads, some seconds from first to last, that agree. It saves a file
 * after its database changes, so two reads close together can agree on the old file.
 */
export async function settledGraph(client: LogseqClient, graphDir: string): Promise<Graph> {
  let last = await readGraph(client, graphDir);
  let agreed = 0;
  for (let attempt = 0; attempt < 20; attempt += 1) {
    await sleep(1500);
    const next = await readGraph(client, graphDir);
    agreed = JSON.stringify(next) === JSON.stringify(last) ? agreed + 1 : 0;
    if (agreed === 2) {
      lastSettled.set(graphDir, JSON.stringify(next));
      return next;
    }
    last = next;
  }
  throw new Error('the graph never settled');
}

/**
 * The graph to compare a command against, taken BEFORE it runs. If it still reads as it last settled, one read answers;
 * anything else waits as `settledGraph` does. It is not proof that LogSeq has finished writing: a save still pending
 * reads the same as a settled graph. A late save to a page the command leaves alone shows in the check that follows, as a
 * difference; one to a page the command writes may not.
 *
 * Never for a check AFTER a command, which must keep the full wait (tests/guards/memory-write-settle.test.ts holds the
 * suites to the `const before = await atRest();` form).
 */
export async function graphBeforeCommand(client: LogseqClient, graphDir: string): Promise<Graph> {
  const now = await readGraph(client, graphDir);
  return lastSettled.get(graphDir) === JSON.stringify(now) ? now : settledGraph(client, graphDir);
}

/**
 * The graph once LogSeq has saved a write of `page`. It can write the file seconds after its database shows the change,
 * which is longer than `settledGraph` watches for, so first wait for the file to differ from what it was `before`.
 */
export async function savedGraph(client: LogseqClient, graphDir: string, before: Graph, page: string): Promise<Graph> {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    const text = await readFile(join(graphDir, fileOf(page)), 'utf-8').catch((error: NodeJS.ErrnoException) => {
      if (error.code !== 'ENOENT') throw error;
      return undefined;
    });
    if (text !== before.files[fileOf(page)]) return settledGraph(client, graphDir);
    await sleep(200);
  }
  throw new Error(`${page}: the write was never saved to its file`);
}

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

/**
 * Only the pages in `writes` differ between the two, each one that did not exist, had nothing on it or was a memory, and
 * a new page elsewhere is only the empty stub LogSeq makes for a link or a namespace parent.
 */
export function expectOnly(before: Graph, after: Graph, writes: string[]): void {
  for (const page of writes) {
    const old = before.pages[page];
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

export async function callTool(server: Client, name: string, args: Record<string, unknown>): Promise<Result> {
  const result = (await server.callTool({ name, arguments: args })) as { content: Array<{ text: string }>; isError?: boolean };
  expect(result.content).toHaveLength(1);
  return { isError: result.isError === true, value: JSON.parse(result.content[0].text) };
}

/** The blocks of a page as `depth content` lines, from the Editor API. */
export async function contentsOf(client: LogseqClient, page: string): Promise<string[]> {
  type Node = { content: string; children?: Node[] };
  const tree = await client.callAPI<Node[]>('logseq.Editor.getPageBlocksTree', [page]);
  const walk = (nodes: Node[], depth: number): string[] =>
    nodes.flatMap(node => [`${depth} ${node.content}`, ...walk(node.children ?? [], depth + 1)]);
  return walk(tree, 0);
}
