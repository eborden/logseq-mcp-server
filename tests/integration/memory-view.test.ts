import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { connectFixture } from './helpers/fixture-client.js';
import { connectMcpToApi } from './helpers/server-under-test.js';
import type { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { readGraph, settledGraph } from './helpers/memory-write.js';

/**
 * `logseq_memory_view` (#914, ADR-0047) through the real Rust server on the fixture graph. The server is configured with
 * a `memory` section of its own, since the tool is not listed without one, and with the default namespace,
 * `agent/memories`. The pages are the fixture's (tests/fixtures/README.md, "Agent memories").
 */

interface ViewResult {
  isError: boolean;
  text: string;
}

const HEAD = 'namespace: agent/memories';
const TERSE = '- /memories/terse-prs (feedback): Alice wants short pull request descriptions';
const QUOKKA = '- /memories/projects/quokka (project): Where the quokka survey stands';
const SURVEY = '- /memories/projects/quokka/survey (reference): How to run the quokka survey';
// Adopted by hand under a name no path can spell: listed by page name alone
const FIELD_NOTES = '- [[agent/memories/field notes]] (user): A page adopted by hand, with a blank in its name';

const TERSE_LINES = [
  '1\tagent-memory:: true',
  '2\tmemory-type:: feedback',
  '3\tdescription:: Alice wants short pull request descriptions',
  '4\t- PR summary: 10 rows at most.',
  '5\t  - Why: a long summary stalls a scan.',
  '6\t- Link up with [[schedule cases]] on big work.',
];

/** A result: its sections, a blank line apart, with a final newline (ADR-0049). */
const markdown = (...sections: string[][]): string => `${sections.map(section => section.join('\n')).join('\n\n')}\n`;

const terse = (lines: string[]): string =>
  markdown(['# /memories/terse-prs', 'page: agent/memories/terse-prs'], ['6 lines, 0 memories under it'], lines);

describe('logseq_memory_view - Integration', () => {
  let on: Client;
  let off: Client;
  let client: LogseqClient;

  beforeAll(async () => {
    const connection = await connectFixture();
    const { config } = connection;
    client = connection.client;
    const server = { apiUrl: config.apiUrl, authToken: config.authToken };
    const withMemory = { ...server, memory: {} };
    on = await connectMcpToApi(withMemory, { tips: false });
    off = await connectMcpToApi(server, { tips: false });
  });

  afterAll(async () => {
    await on?.close();
    await off?.close();
  });

  async function view(args: Record<string, unknown>): Promise<ViewResult> {
    const result = (await on.callTool({ name: 'logseq_memory_view', arguments: args })) as {
      content: Array<{ type: string; text: string }>;
      isError?: boolean;
    };
    expect(result.content).toHaveLength(1);
    return { isError: result.isError === true, text: result.content[0].text };
  }

  it('writes nothing: the graph and its files are the same after every view, refusals included', async () => {
    const graphDir = (await client.callAPI<{ path: string }>('logseq.App.getCurrentGraph')).path;
    const before = await readGraph(client, graphDir);
    for (const args of [
      { path: '/memories' },
      { path: '/memories/terse-prs' },
      { path: '/memories/projects' },
      { path: '/memories/projects/quokka', view_range: [1, 2] },
      { path: '/memories/scratch' },
      { path: '/memories/nowhere' },
      { path: '/memories/global' },
      { path: '/memories/projects/atlas' },
      { path: '/memories/projects/quokka', include_global: false },
      { path: '/memories/Terse-PRs' },
    ]) {
      await view(args);
      await view(args);
    }
    expect(await settledGraph(client, graphDir)).toEqual(before);
  });

  it('lists every marked page under /memories, in page-name order, with its description', async () => {
    const result = await view({ path: '/memories' });

    // `agent/memories/scratch` has no marker and is left out
    expect(result.text).toBe(markdown(['# /memories', HEAD], ['4 memories'], [FIELD_NOTES, QUOKKA, SURVEY, TERSE]));
  });

  it("returns a memory's page as numbered lines", async () => {
    const result = await view({ path: '/memories/terse-prs' });

    expect(result.text).toBe(terse(TERSE_LINES));
  });

  it('refuses a path spelled in capitals, which is not a memory path (ADR-0046)', async () => {
    const result = await view({ path: '/memories/TERSE-PRS' });

    expect(result.isError).toBe(true);
    expect(result.text).toContain('lowercase letters and digits');
  });

  it('returns a nested memory and then the memories under it', async () => {
    const result = await view({ path: '/memories/projects/quokka' });

    expect(result.text).toBe(
      markdown(
        ['# /memories/projects/quokka', HEAD, 'page: agent/memories/projects/quokka'],
        ['5 lines, 1 memory under it'],
        [
          '1\tagent-memory:: true',
          '2\tmemory-type:: project',
          '3\tdescription:: Where the quokka survey stands',
          '4\t- Quokka tally is paid for. Plan sits on [[schedule cases]].',
          '5\t- Run a quokka count monthly.',
        ],
        [SURVEY],
      ),
    );
  });

  it('lists the memories under a path that only has memories under it', async () => {
    // `agent/memories/projects` is the stub LogSeq makes for the namespace
    const result = await view({ path: '/memories/projects' });

    expect(result.text).toBe(markdown(['# /memories/projects', HEAD], ['2 memories'], [QUOKKA, SURVEY]));
  });

  it('answers a scope path with nothing there with an empty list (ADR-0050)', async () => {
    // the fixture has no global memory and no `atlas` project, and LogSeq has no page for either path
    for (const path of ['/memories/global', '/memories/projects/atlas']) {
      expect(await view({ path })).toEqual({ isError: false, text: markdown([`# ${path}`], ['0 memories']) });
    }
  });

  it('refuses include_global with a path that is no project folder', async () => {
    const result = await view({ path: '/memories/projects', include_global: false });

    expect(result.isError).toBe(true);
    expect(result.text).toContain("Invalid parameter 'include_global'");
  });

  it('returns the lines view_range picks, with their own numbers', async () => {
    const result = await view({ path: '/memories/terse-prs', view_range: [4, 5] });

    expect(result.text).toBe(terse(TERSE_LINES.slice(3, 5)));
  });

  it('reads a view_range to the end with -1', async () => {
    const result = await view({ path: '/memories/terse-prs', view_range: [5, -1] });

    expect(result.text).toBe(terse(TERSE_LINES.slice(4)));
  });

  it('refuses a view_range that starts past the last line', async () => {
    const result = await view({ path: '/memories/terse-prs', view_range: [7, -1] });

    expect(result.isError).toBe(true);
    expect(result.text).toContain('view_range');
    expect(result.text).toContain('6 lines');
  });

  it('says a path with no page is missing', async () => {
    const result = await view({ path: '/memories/dave' });

    expect(result.isError).toBe(true);
    expect(result.text).toContain('No memory at /memories/dave: the path is missing.');
  });

  it('says an unmarked page is not a memory, and names it', async () => {
    const result = await view({ path: '/memories/scratch' });

    expect(result.isError).toBe(true);
    expect(result.text).toContain('/memories/scratch is not a memory: the page agent/memories/scratch has no agent-memory:: true property.');
    expect(result.text).not.toContain('loft');
  });

  it('is neither listed nor callable without a memory section', async () => {
    const listed = async (mcp: Client) => (await mcp.listTools()).tools.map(tool => tool.name);

    expect(await listed(on)).toContain('logseq_memory_view');
    expect(await listed(off)).not.toContain('logseq_memory_view');
    const refused = (await off.callTool({ name: 'logseq_memory_view', arguments: { path: '/memories' } })) as {
      content: Array<{ text: string }>;
      isError?: boolean;
    };
    expect(refused.isError).toBe(true);
    expect(JSON.parse(refused.content[0].text)).toEqual({ error: 'Unknown tool: logseq_memory_view' });
  });
});
