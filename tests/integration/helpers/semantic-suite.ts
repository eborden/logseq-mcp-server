import { createHash } from 'crypto';
import { existsSync, readdirSync, readFileSync } from 'fs';
import { join } from 'path';
import { expect } from 'vitest';
import { HOW_TO_RUN, LAST_FIXTURE_JOURNAL_DAY } from './fixture-client.js';
import type { LogseqClient, LogseqMCPConfig } from '../../../scripts/lib/logseq-api.js';
import { repoRoot, SemanticDir, SemanticServer, StubEmbedder, type SectionOptions, warningCodes, warningMessage } from './semantic-setup.js';

/** What the two semantic `find_blocks` suites (`semantic-query` and `semantic-waits`) share. */

export const FIXTURE_FILES = 173;
export const FIXTURE_CHUNKS = 318;
/** A query whose words are in one fixture block, `TODO Review the room names with [[Bob]]`, and in no other. */
export const ROOM_NAMES = 'room names';
export const ROOM_NAMES_TOP = 'TODO Review the room names with [[Bob]]\nDEADLINE: <2025-01-10 Fri>';
/** The one block that holds the phrase "on the room names", which a literal search finds. */
export const LITERAL_PHRASE = 'on the room names';
export const LITERAL_BLOCK = 'She works with [[Bob]] on the room names.';

export const fixtureGraphDir = join(repoRoot, 'tests', 'fixtures', 'graph');

/**
 * One hash of the names and bytes of the files of a graph's `pages/` and `journals/`, without what LogSeq writes by itself: the built-in
 * Contents page and the journals after the fixture's last day (today's, which LogSeq makes when it opens a graph). Everything else is
 * the author's, so a new, changed or removed page or journal file shows up in the hash.
 */
export function graphFingerprint(graphDir: string): string {
  const hash = createHash('sha256');
  for (const folder of ['pages', 'journals']) {
    for (const name of readdirSync(join(graphDir, folder)).sort()) {
      if (folder === 'pages' && name === 'contents.md') continue;
      const day = folder === 'journals' ? /^(\d{4})_(\d{2})_(\d{2})\.md$/.exec(name) : null;
      if (day && Number(day[1] + day[2] + day[3]) > LAST_FIXTURE_JOURNAL_DAY) continue;
      hash.update(`${folder}/${name}\0`).update(readFileSync(join(graphDir, folder, name)));
    }
  }
  return hash.digest('hex');
}

/** The folder of the graph LogSeq has open, which is the copy the instance made (or the committed fixture in the setup.md fallback). */
export async function openGraphDir(client: LogseqClient): Promise<string> {
  const graph: unknown = await client.callAPI('logseq.App.getCurrentGraph');
  const path = graph && typeof graph === 'object' ? (graph as { path?: unknown }).path : undefined;
  if (typeof path !== 'string' || !existsSync(join(path, 'pages'))) {
    throw new Error(`logseq.App.getCurrentGraph did not name a graph folder with pages/ (got ${JSON.stringify(graph)}).\n${HOW_TO_RUN}`);
  }
  return path;
}

/**
 * The stubs, directories and servers of one test file. `cleanUp` stops them all, last-in first-out, even when a test failed
 * half way. `fixture` is read when a server is booted, so the file can call this before its `beforeAll` has connected.
 */
export function semanticHarness(fixture: () => LogseqMCPConfig) {
  // Everything this file starts, stopped last-in first-out in afterAll even when a test fails half way
  const cleanups: Array<() => Promise<void>> = [];

  async function newStub(): Promise<StubEmbedder> {
    const stub = await StubEmbedder.start();
    cleanups.push(() => stub.close());
    return stub;
  }

  async function newDir(label: string, inside = false): Promise<SemanticDir> {
    const dir = await SemanticDir.create(label, { inside });
    cleanups.push(() => dir.remove());
    return dir;
  }

  async function startServer(dir: SemanticDir, cwd?: string): Promise<SemanticServer> {
    const server = await SemanticServer.start(dir, { cwd });
    cleanups.push(() => server.close());
    return server;
  }

  /** A stub, a directory with a config that names it, and a server on it. */
  async function boot(label: string, section: SectionOptions = {}): Promise<{ stub: StubEmbedder; dir: SemanticDir; server: SemanticServer }> {
    const stub = await newStub();
    const dir = await newDir(label);
    await dir.writeConfig(fixture(), stub, section);
    return { stub, dir, server: await startServer(dir) };
  }

  async function cleanUp(): Promise<void> {
    for (const cleanup of cleanups.reverse()) await cleanup().catch(() => undefined);
  }

  return { newStub, newDir, startServer, boot, cleanUp };
}

/** The uuids of a result's blocks. */
export const uuids = (results: any[]): string[] => results.map(block => block.uuid);

/** What `text` finds for the same phrase: what a fallback must return. */
async function literal(server: SemanticServer): Promise<string[]> {
  const found = await server.findBlocks({ text: LITERAL_PHRASE });
  expect(found.results.map((block: any) => block.content)).toEqual([LITERAL_BLOCK]);
  return uuids(found.results);
}

/** The result of `query` is the literal result of the same phrase plus one `semantic_unavailable` warning that says `cause`. */
export async function expectFallback(server: SemanticServer, cause: string | RegExp): Promise<void> {
  const expected = await literal(server);
  const found = await server.findBlocks({ query: LITERAL_PHRASE });

  expect(found.isError).toBe(false);
  expect(uuids(found.results)).toEqual(expected);
  expect(found.meta.ranking).toBeUndefined();
  expect(found.meta.totals).toEqual({ matches: 1 });
  expect(warningCodes(found.meta)).toEqual(['semantic_unavailable']);
  const message = warningMessage(found.meta, 'semantic_unavailable');
  expect(message).toMatch(cause);
  expect(message).toContain('`query` was searched literally as the exact phrase instead');
}
