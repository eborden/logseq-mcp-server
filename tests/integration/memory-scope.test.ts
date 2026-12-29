import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Client } from '@modelcontextprotocol/sdk/client/index.js';
import type { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { openWriteGate, PROBE_PREFIX, WRITE_ENV, type Writer } from '../../scripts/lib/write-target.js';
import { connectFixture } from './helpers/fixture-client.js';
import { callTool, readGraph, settledGraph, sleep, type Graph } from './helpers/memory-write.js';
import { connectMcpToApi } from './helpers/server-under-test.js';

/**
 * The scoped folders of `logseq_memory_view` (#955, ADR-0050) through the real server on this worktree's instance copy
 * of the fixture, the only graph it writes to: `openWriteGate` refuses any other. The fixture holds no global memory,
 * so the suite makes its own, under the write gate's page prefix, and deletes every page at the end. It is here for
 * what a mock can't show: the pages LogSeq makes for the namespace parents, which are not memories.
 */

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const NS = `${PROBE_PREFIX}/scoped`;
const HEAD = `namespace: ${NS}`;
const ATLAS = '/memories/projects/atlas';
const GLOBAL_ENTRY = '- /memories/global/short-answers (user): Alice wants short answers';
const RISKS_ENTRY = '- /memories/projects/atlas/risks (project): Open risks of the atlas';

/** A result: its sections, a blank line apart, with a final newline (ADR-0049). */
const markdown = (...sections: string[][]): string => `${sections.map(section => section.join('\n')).join('\n\n')}\n`;

describe('logseq_memory_view of scoped folders - Integration', () => {
  let client: LogseqClient;
  let writer: Writer;
  let server: Client;
  let atStart: Graph;

  const graph = () => readGraph(client, writer.graphDir);
  const settled = () => settledGraph(client, writer.graphDir);

  async function view(args: Record<string, unknown>): Promise<string> {
    const result = (await server.callTool({ name: 'logseq_memory_view', arguments: args })) as {
      content: Array<{ text: string }>;
      isError?: boolean;
    };
    expect(result.isError ?? false, result.content[0].text).toBe(false);
    return result.content[0].text;
  }

  async function create(path: string, file_text: string): Promise<void> {
    const result = await callTool(server, 'logseq_memory_create', { path: `/memories/${path}`, file_text });
    expect(result.value.changed, `${path}: ${result.value.error}`).toBe(true);
  }

  beforeAll(async () => {
    const connection = await connectFixture();
    client = connection.client;
    const { apiUrl, authToken } = connection.config;
    writer = await openWriteGate(client, apiUrl, ROOT, { [WRITE_ENV]: '1' });
    atStart = await settled();
    const withMemory = { apiUrl, authToken, memory: { namespace: NS } };
    server = await connectMcpToApi(withMemory, { tips: false });
    // a page of the user's at a scope path, without the marker
    const bare = { redirect: false, createFirstBlock: false };
    await writer.call('logseq.Editor.createPage', [`${NS}/global`, {}, bare]);
    await writer.call('logseq.Editor.appendBlockInPage', [`${NS}/global`, 'A list of my own.']);
    await create('projects/atlas/risks', 'description:: Open risks of the atlas\nmemory-type:: project\n- Bob is away.');
  });

  afterAll(async () => {
    await server?.close();
    if (!writer) return;
    const left = async () => Object.keys((await graph()).pages).filter(name => writer.owns(name));
    // the deepest first, so that no namespace child keeps its parent alive
    for (let attempt = 0; attempt < 3; attempt += 1) {
      for (const name of (await left()).sort((a, b) => b.length - a.length)) {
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

  // The tests run in order: the first sees a graph with no global memory, and the next makes one
  it('passes over the unmarked pages at scope paths, those LogSeq made for the namespace included', async () => {
    const pages = (await graph()).pages;
    for (const name of [`${NS}/global`, `${NS}/projects`, `${NS}/projects/atlas`]) expect(pages[name], name).toBeDefined();

    expect(await view({ path: '/memories/global' })).toBe(markdown(['# /memories/global'], ['0 memories']));
    expect(await view({ path: '/memories/projects' })).toBe(markdown(['# /memories/projects', HEAD], ['1 memory'], [RISKS_ENTRY]));
    expect(await view({ path: ATLAS })).toBe(markdown([`# ${ATLAS}`, HEAD], ['1 memory'], [RISKS_ENTRY]));
  });

  it('lists the global memories with a project folder, and not when asked to leave them out', async () => {
    await create('global/short-answers', 'description:: Alice wants short answers\nmemory-type:: user\n- Two lines.');

    expect(await view({ path: ATLAS })).toBe(markdown([`# ${ATLAS}`, HEAD], ['2 memories'], [GLOBAL_ENTRY, RISKS_ENTRY]));
    expect(await view({ path: ATLAS, include_global: false })).toBe(markdown([`# ${ATLAS}`, HEAD], ['1 memory'], [RISKS_ENTRY]));
    expect(await view({ path: '/memories/global' })).toBe(markdown(['# /memories/global', HEAD], ['1 memory'], [GLOBAL_ENTRY]));
    expect(await view({ path: '/memories/projects/quokka' })).toBe(markdown(['# /memories/projects/quokka', HEAD], ['1 memory'], [GLOBAL_ENTRY]));
  });

  it('views a memory at a project folder, then lists what is under it and the global memories', async () => {
    await create('projects/atlas', 'description:: The atlas\nmemory-type:: project\n- Alice owns it.');

    expect(await view({ path: ATLAS })).toBe(
      markdown(
        [`# ${ATLAS}`, HEAD, `page: ${NS}/projects/atlas`],
        ['4 lines, 2 memories'],
        ['1\tagent-memory:: true', '2\tdescription:: The atlas', '3\tmemory-type:: project', '4\t- Alice owns it.'],
        [GLOBAL_ENTRY, RISKS_ENTRY],
      ),
    );
  });
});
