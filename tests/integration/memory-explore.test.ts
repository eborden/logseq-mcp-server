import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { connectFixture } from './helpers/fixture-client.js';
import { connectMcpToApi } from './helpers/server-under-test.js';

/**
 * The three `explore` tools leave memory pages and their blocks out when the server has a `memory` section (#917,
 * ADR-0047 point 8), through the real Rust server on the fixture graph, with the default namespace, `agent/memories`.
 * Two memories link `[[schedule cases]]`, and nothing else does (tests/fixtures/README.md, "Agent memories"), so every
 * link to that page is a memory's. Their properties are links too: LogSeq makes a page for each property key, which a
 * walk can reach through a memory page. Two servers, one with the section and one without, so each result is compared
 * with what the graph holds. Periods, journal days, caps, cursors and errors are `tests/memory_explore_calls.rs`.
 */

const LINKED = 'schedule cases';
const PRS = 'agent/memories/terse-prs';
const QUOKKA = 'agent/memories/projects/quokka';
const SURVEY = 'agent/memories/projects/quokka/survey';
const NOTES = 'agent/memories/field notes';
// The pages of the memories' property keys
const KEYS = ['agent-memory', 'description', 'memory-type'];

describe('explore with the memory tools on - Integration', () => {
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

  async function call(mcp: Client, name: string, args: Record<string, unknown>): Promise<any> {
    const result = (await mcp.callTool({ name, arguments: args })) as {
      content: Array<{ type: string; text: string }>;
      isError?: boolean;
    };
    expect(result.isError).toBeFalsy();
    return JSON.parse(result.content[0].text);
  }

  const context = (mcp: Client, page: string) => call(mcp, 'logseq_explore_context', { page });
  const network = (mcp: Client, args: Record<string, unknown>) => call(mcp, 'logseq_explore_network', args);
  const timeline = (mcp: Client, page: string) => call(mcp, 'logseq_explore_timeline', { page });
  const names = (result: any): string[] => result.nodes.map((node: any) => node.name).sort();
  const contents = (result: any): string[] =>
    result.entries.flatMap((entry: any) => entry.blocks.map((block: any) => block.content)).sort();

  it('explore_context shows no memory among the references, related pages or counts', async () => {
    const before = await context(off, LINKED);
    const after = await context(on, LINKED);

    expect(before.totals).toMatchObject({ references: 2, relatedPages: 2 });
    expect(before.relatedPages.map((related: any) => related.page.name).sort()).toEqual([QUOKKA, PRS]);
    expect(after.totals).toEqual({ ...before.totals, references: 0, relatedPages: 0 });
    expect(after.references).toEqual([]);
    expect(after.relatedPages).toEqual([]);
    expect(after.summary).toMatchObject({ totalReferences: 0, totalRelatedPages: 0 });
    expect(after.directBlocks).toEqual(before.directBlocks);
    expect(after.warnings).toEqual([]);
  });

  it('explore_network neither shows a memory page nor walks through one', async () => {
    expect(names(await network(off, { page: LINKED }))).toEqual([...KEYS, QUOKKA, PRS, LINKED].sort());
    const after = await network(on, { page: LINKED });
    expect(names(after)).toEqual([LINKED]);
    expect(after.edges).toEqual([]);
    expect(after.truncated).toBe(false);
  });

  it('explore_network reads the memory page it names and leaves the other memories out', async () => {
    expect(names(await network(off, { page: PRS }))).toEqual([...KEYS, NOTES, QUOKKA, SURVEY, PRS, LINKED].sort());
    expect(names(await network(on, { page: PRS }))).toEqual([...KEYS, PRS, LINKED].sort());
  });

  it('explore_network finds no path that goes through a memory page', async () => {
    const args = { page: 'agent-memory', to: LINKED };
    expect((await network(off, args)).nodes).toHaveLength(3);
    const after = await network(on, args);
    expect(after.nodes).toEqual([]);
    expect(after.warnings.map((warning: any) => warning.code)).toEqual(['no_path_within']);
  });

  it('explore_network finds a path between two memory pages the call names', async () => {
    // two hops, through a page both link: which one is the tie-break's to say
    const path = (await network(on, { page: PRS, to: QUOKKA })).nodes.map((node: any) => node.name);
    expect(path).toHaveLength(3);
    expect([path[0], path[2]]).toEqual([PRS, QUOKKA]);
    expect([...KEYS, LINKED]).toContain(path[1]);
    const toOne = await network(on, { page: LINKED, to: PRS });
    expect(toOne.nodes.map((node: any) => node.name)).toEqual([LINKED, PRS]);
  });

  it('explore_timeline lists no block of a memory page and counts none', async () => {
    const before = await timeline(off, LINKED);
    const after = await timeline(on, LINKED);

    const memoryBlocks = contents(before).filter((content: string) => content.includes(`[[${LINKED}]]`));
    expect(memoryBlocks).toHaveLength(2);
    expect(contents(after)).toEqual(contents(before).filter((content: string) => !memoryBlocks.includes(content)));
    expect(after.summary.totalBlocks).toBe(before.summary.totalBlocks - 2);
  });

  it('explore_timeline reads the memory page it names', async () => {
    const before = await timeline(off, PRS);
    expect(before.summary.totalBlocks).toBeGreaterThan(0);
    expect(await timeline(on, PRS)).toEqual(before);
  });
});
