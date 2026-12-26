import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { connectFixture } from './helpers/fixture-client.js';
import { connectMcpToApi } from './helpers/server-under-test.js';

/**
 * `logseq_find_pages` and `logseq_find_blocks` leave memory pages and their blocks out when the server has a `memory`
 * section (#916, ADR-0047 point 8), through the real Rust server on the fixture graph, with the default namespace,
 * `agent/memories`. The pages are the fixture's (tests/fixtures/README.md, "Agent memories"): four marked memories,
 * and `agent/memories/scratch`, under the namespace with no marker, which both tools still find. Two servers, one with
 * the section and one without, so each result is compared with what the graph holds.
 */

const MEMORY_PAGES = [
  'agent/memories/field notes',
  'agent/memories/projects/quokka',
  'agent/memories/projects/quokka/survey',
  'agent/memories/terse-prs',
];
// The namespace's own parents, which LogSeq makes with no file, and the unmarked page
const UNDER_THE_NAMESPACE_AND_KEPT = ['agent/memories', 'agent/memories/projects', 'agent/memories/scratch'];

describe('find with the memory tools on - Integration', () => {
  let on: Client;
  let off: Client;

  beforeAll(async () => {
    const { config } = await connectFixture();
    const server = { apiUrl: config.apiUrl, authToken: config.authToken };
    const withMemory = { ...server, memory: {} };
    on = await connectMcpToApi(withMemory, { tips: false });
    off = await connectMcpToApi(server, { tips: false });
  });

  afterAll(async () => {
    await on?.close();
    await off?.close();
  });

  async function call(mcp: Client, name: string, args: Record<string, unknown>): Promise<any[]> {
    const result = (await mcp.callTool({ name, arguments: args })) as {
      content: Array<{ type: string; text: string }>;
      isError?: boolean;
    };
    expect(result.isError).toBeFalsy();
    return result.content.map(content => JSON.parse(content.text));
  }

  const findPages = async (mcp: Client, args: Record<string, unknown>) => (await call(mcp, 'logseq_find_pages', args))[0];
  const pageNames = (result: any): string[] => result.pages.map((page: any) => page.name);

  async function findBlocks(mcp: Client, args: Record<string, unknown>): Promise<{ results: any[]; meta: any }> {
    const [results, { meta }] = await call(mcp, 'logseq_find_blocks', args);
    return { results, meta };
  }
  const contents = (results: any[]): string[] => results.map(block => block.content);

  it('leaves the four memory pages out of the list and its total, and keeps the rest of the namespace', async () => {
    const before = await findPages(off, { text: 'agent/memories' });
    const after = await findPages(on, { text: 'agent/memories' });

    expect(pageNames(before)).toEqual([...UNDER_THE_NAMESPACE_AND_KEPT, ...MEMORY_PAGES].sort());
    expect(before.total).toBe(7);
    expect(after).toEqual({ total: 3, pages: UNDER_THE_NAMESPACE_AND_KEPT.map(name => ({ name })) });

    const all = await findPages(off, { limit: 1 });
    expect((await findPages(on, { limit: 1 })).total).toBe(all.total - MEMORY_PAGES.length);
  });

  it('finds no memory page by a property only memories carry', async () => {
    expect((await findPages(off, { property: 'memory-type', value: 'feedback' })).total).toBe(1);
    expect(await findPages(on, { property: 'memory-type', value: 'feedback' })).toEqual({ total: 0, pages: [] });
  });

  it('reads a memory page the call names', async () => {
    const result = await findPages(on, { names: ['agent/memories/terse-prs'] });

    expect(result.names).toEqual([{ name: 'agent/memories/terse-prs', page: 'agent/memories/terse-prs' }]);
    expect(result.pages).toEqual([{ name: 'agent/memories/terse-prs' }]);
    expect(result.total).toBe(1);
  });

  it('finds no block of a memory page for a term only memories hold', async () => {
    expect((await findBlocks(off, { text: 'quokka' })).meta.totals).toEqual({ matches: 5 });

    const after = await findBlocks(on, { text: 'quokka' });
    expect(after.results).toEqual([]);
    expect(after.meta).toEqual({ hasMore: false, warnings: [], totals: { matches: 0 } });
  });

  it('still finds a block of the unmarked page under the namespace', async () => {
    const result = await findBlocks(on, { text: 'loft' });

    expect(contents(result.results)).toEqual(['Rough list: a loft to paint.']);
  });

  it('leaves memory blocks out of a property search and a search by link', async () => {
    expect((await findBlocks(off, { property: 'memory-type', value: 'feedback' })).meta.totals).toEqual({ matches: 1 });
    expect((await findBlocks(on, { property: 'memory-type', value: 'feedback' })).results).toEqual([]);

    // only two memory pages link to `schedule cases`
    expect((await findBlocks(off, { links_to: ['schedule cases'] })).meta.totals).toEqual({ matches: 2 });
    expect((await findBlocks(on, { links_to: ['schedule cases'] })).meta.totals).toEqual({ matches: 0 });
  });

  it('reads the blocks of a memory page the call names', async () => {
    const result = await findBlocks(on, { page: 'agent/memories/terse-prs', text: 'summary' });

    expect(contents(result.results).sort()).toEqual(['PR summary: 10 rows at most.', 'Why: a long summary stalls a scan.']);
    expect(result.meta.totals).toEqual({ matches: 2 });
  });

  it('reads with a cursor over excluded results, losing and repeating nothing', async () => {
    // `rows` is in one block of a memory page and in four of other pages
    expect((await findBlocks(off, { text: 'rows' })).meta.totals).toEqual({ matches: 5 });
    const whole = await findBlocks(on, { text: 'rows' });
    expect(whole.meta.totals).toEqual({ matches: 4 });

    const read: string[] = [];
    let args: Record<string, unknown> = { text: 'rows', limit: 1 };
    for (let pages = 1; ; pages++) {
      expect(pages).toBeLessThanOrEqual(4);
      const page = await findBlocks(on, args);
      read.push(...page.results.map(block => block.uuid));
      expect(page.meta.totals).toEqual({ matches: 4 });
      if (!page.meta.hasMore) break;
      args = { cursor: page.meta.nextCursor };
    }
    expect(read).toEqual(whole.results.map(block => block.uuid));
  });
});
