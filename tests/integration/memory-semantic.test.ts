import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { connectFixture, laterJournalDays } from './helpers/fixture-client.js';
import type { LogseqMCPConfig } from '../../scripts/lib/logseq-api.js';
import { SemanticDir, SemanticServer, StubEmbedder, waitUntilReady } from './helpers/semantic-setup.js';

/**
 * The semantic index and `query` leave memory pages out when the server has a `memory` section (#918, ADR-0047 point 8),
 * through the real Rust server on the fixture graph with a stub embedder (helpers/semantic-setup.ts). The pages are the
 * fixture's (tests/fixtures/README.md, "Agent memories"): `quokka` is in memory pages alone, and `loft` is in
 * `agent/memories/scratch` alone, which has no marker and so is indexed like any other page.
 */

const FIXTURE_FILES = 173;
const FIXTURE_CHUNKS = 318;
const MEMORY_PAGE_NAMES = [
  'agent/memories/field notes',
  'agent/memories/projects/quokka',
  'agent/memories/projects/quokka/survey',
  'agent/memories/terse-prs',
];
const MEMORY_PAGES = MEMORY_PAGE_NAMES.length;
// Each is small enough to be one chunk
const MEMORY_CHUNKS = 4;

describe('the semantic index with the memory tools on - Integration', () => {
  let fixture: LogseqMCPConfig;
  let pagesCounted: number;
  const cleanups: Array<() => Promise<void>> = [];

  beforeAll(async () => {
    const connection = await connectFixture();
    fixture = connection.config;
    pagesCounted = FIXTURE_FILES + (await laterJournalDays(connection.client)).length;
  });

  afterAll(async () => {
    for (const cleanup of cleanups.reverse()) await cleanup().catch(() => undefined);
  });

  const contents = (results: any[]): string[] => results.map(block => block.content);
  const pages = (results: any[]): string[] => results.map(block => block.page.name);

  it('removes the memory pages from an index built without them left out, and embeds nothing for that', async () => {
    const stub = await StubEmbedder.start();
    cleanups.push(() => stub.close());
    const dir = await SemanticDir.create('memory');
    cleanups.push(() => dir.remove());

    await dir.writeConfig(fixture, stub);
    const off = await SemanticServer.start(dir);
    cleanups.push(() => off.close());
    await waitUntilReady(off, 'quokka');
    const before = await off.findBlocks({ query: 'quokka', limit: 2 });
    expect(before.meta.ranking.index).toMatchObject({ pagesIndexed: pagesCounted, pagesCounted, chunks: FIXTURE_CHUNKS });
    expect(before.meta.ranking.keywordChunks).toBe(2);
    expect(pages(before.results).sort()).toEqual(['agent/memories/projects/quokka', 'agent/memories/projects/quokka/survey']);
    // A clean exit releases the writer lease, which the next server would otherwise wait out
    await off.exitCleanly();

    // The same index, now with the memory tools on
    await dir.writeConfig(fixture, stub, { memory: true });
    const on = await SemanticServer.start(dir);
    cleanups.push(() => on.close());
    await waitUntilReady(on, 'quokka');
    await on.waitForStderr(new RegExp(`^semantic index: pass finished: ${pagesCounted - MEMORY_PAGES} pages listed, ${pagesCounted - MEMORY_PAGES} unchanged \\(0 of them under a new uuid\\), 0 written, ${MEMORY_PAGES} removed, 0 failed; 0 chunks embedded`), 90_000);
    expect(stub.documentsEmbedded).toBe(FIXTURE_CHUNKS);
    // The server with the tools off released its lease as it exited, so this one never had to wait for it
    expect(on.stderrLines.some(line => line.includes('another server process is keeping the index'))).toBe(false);

    const after = await on.findBlocks({ query: 'quokka', limit: 100 });
    expect(after.meta.ranking.index).toMatchObject({
      pagesIndexed: pagesCounted - MEMORY_PAGES,
      pagesCounted: pagesCounted - MEMORY_PAGES,
      chunks: FIXTURE_CHUNKS - MEMORY_CHUNKS,
    });
    // No chunk left holds the word: the result says nothing of keyword chunks
    expect(after.meta.ranking.keywordChunks).toBeUndefined();
    expect(contents(after.results).filter(content => content.toLowerCase().includes('quokka'))).toEqual([]);
    expect(pages(after.results).filter(name => MEMORY_PAGE_NAMES.includes(name))).toEqual([]);

    // The unmarked page under the namespace is no memory
    const scratch = await on.findBlocks({ query: 'loft', limit: 1 });
    expect(pages(scratch.results)).toEqual(['agent/memories/scratch']);
  });
});
