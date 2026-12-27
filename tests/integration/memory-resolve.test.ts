import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { connectFixture } from './helpers/fixture-client.js';
import { connectMcpToApi } from './helpers/server-under-test.js';

/**
 * With a `memory` section, a short name, a "did you mean" suggestion and `logseq_check_links` reach no memory page the
 * call does not name (#930, ADR-0048), through the real Rust server on the fixture graph, with the default namespace,
 * `agent/memories`. The pages are the fixture's (tests/fixtures/README.md, "Agent memories"). Two servers, one with the
 * section and one without, so each result is compared with what the graph holds. The fixture has no ref into a memory
 * block and no memory alias; `tests/memory_resolve_calls.rs` holds those against a mock.
 */

const SURVEY = 'agent/memories/projects/quokka/survey';
const TERSE = 'agent/memories/terse-prs';

describe('name resolution with the memory tools on - Integration', () => {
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

  async function call(mcp: Client, name: string, args: Record<string, unknown>): Promise<{ isError: boolean; body: any }> {
    const result = (await mcp.callTool({ name, arguments: args })) as {
      content: Array<{ type: string; text: string }>;
      isError?: boolean;
    };
    return { isError: result.isError === true, body: JSON.parse(result.content[0].text) };
  }

  it('finds a memory by its namespace leaf only with the feature off', async () => {
    const before = await call(off, 'logseq_get_page', { page: 'survey' });
    expect(before.body.resolvedFrom).toEqual({ name: 'survey', matchedBy: 'namespace-leaf', resolvedTo: SURVEY });

    for (const tool of ['logseq_get_page', 'logseq_explore_context', 'logseq_explore_network']) {
      const after = await call(on, tool, { page: 'survey' });
      expect(after.isError).toBe(true);
      expect(after.body.error).toMatch(/^No page "survey"/);
    }
  });

  it('reads a memory page named in full', async () => {
    const result = await call(on, 'logseq_get_page', { page: SURVEY });

    expect(result.isError).toBe(false);
    expect(result.body.name).toBe(SURVEY);
  });

  it('suggests no memory page for a missed name', async () => {
    const asked = { page: 'agent/memories/terse-pr' };
    const before = await call(off, 'logseq_get_page', asked);
    expect(before.body.error).toContain(TERSE);

    const after = await call(on, 'logseq_get_page', asked);
    expect(after.body.error).toMatch(/^No page "agent\/memories\/terse-pr"/);
    expect(after.body.error).not.toContain(TERSE);
  });

  it('resolves a link to a memory page by its full name', async () => {
    const text = `[[${TERSE}]]`;
    const result = await call(on, 'logseq_check_links', { before: TERSE, after: text });

    expect(result.body.ok).toBe(true);
    expect(result.body.refs.resolved).toEqual([{ term: TERSE, page: TERSE, matchedBy: 'name' }]);
  });
});
