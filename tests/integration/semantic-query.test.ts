import { execFileSync } from 'child_process';
import { existsSync, readdirSync, statSync } from 'fs';
import { rm } from 'fs/promises';
import { join } from 'path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { connectFixture, laterJournalDays } from './helpers/fixture-client.js';
import type { LogseqMCPConfig } from '../../scripts/lib/logseq-api.js';
import {
  DOCUMENT_PREFIX,
  QUERY_PREFIX,
  repoRoot,
  SemanticDir,
  SemanticServer,
  STUB_DIMENSION,
  StubEmbedder,
  waitForFallback,
  waitUntilReady,
  warningCodes,
  warningMessage,
} from './helpers/semantic-setup.js';
import {
  expectFallback,
  FIXTURE_CHUNKS,
  FIXTURE_FILES,
  fixtureGraphDir,
  graphFingerprint,
  LITERAL_PHRASE,
  openGraphDir,
  ROOM_NAMES,
  ROOM_NAMES_TOP,
  uuids,
  semanticHarness,
} from './helpers/semantic-suite.js';

/**
 * `find_blocks` with `query` (semantic search, plan #781), through the real Rust server on the fixture instance and a stub embedder
 * (#813). Nothing here needs Ollama, a model or a network beyond loopback: `helpers/semantic-setup.ts` starts a loopback stub with
 * made-up vectors, and writes a config for each server into its own temp directory outside the checkout (the index is kept next to the
 * config and refused inside the repository). `tests/integration/setup.md`, "Semantic search suite", says how to run only this file.
 *
 * The fixture graph has 173 files (163 pages and 10 journal days). The index holds 318 chunks of it. LogSeq also makes today's
 * journal with one empty block, which is a page that has no chunk, so the pages counted are 173 plus the journal days LogSeq made.
 * The ranking is the stub's: texts that share words are near each other (hashed words), and `room names` finds the block that holds
 * both words first because the chunks that hold every word of a query are fused in (docs/configuration.md, #790).
 *
 * Not here: a server started while the endpoint is already unreachable (retry, then stop) is covered by `tests/semantic_reconcile_calls.rs`,
 * and `tests/semantic_boot.rs` pins only that a dead LogSeq or endpoint never delays the handshake or writes to stdout. The unreachable
 * cases here are an embedder that goes away after the index is built, and one that refuses at boot.
 *
 * The cases that wait out a real timer of the server (an embedder that never answers, a writer lease running out) are in
 * `semantic-waits.test.ts`.
 *
 * Read-only: the last test checks that the graph the server reads is as it was, and that the committed fixture is.
 */

describe('find_blocks query (semantic search) against the fixture graph, with a stub embedder', () => {
  let fixture: LogseqMCPConfig;
  let pagesCounted: number;
  let openGraph: string;
  let openGraphBefore: string;
  let committedBefore: string;
  const { newStub, newDir, startServer, boot, cleanUp } = semanticHarness(() => fixture);

  beforeAll(async () => {
    const connection = await connectFixture();
    fixture = connection.config;
    pagesCounted = FIXTURE_FILES + (await laterJournalDays(connection.client)).length;
    openGraph = await openGraphDir(connection.client);
    openGraphBefore = graphFingerprint(openGraph);
    committedBefore = graphFingerprint(fixtureGraphDir);
  });

  afterAll(cleanUp);

  describe('boot with a semantic section', () => {
    it('builds the index, which the result reports, with the fixture\'s known counts', async () => {
      const { stub, dir, server } = await boot('boot');

      const ready = await waitUntilReady(server, ROOM_NAMES);

      const { ageSeconds, ...index } = ready.meta.ranking.index;
      expect(index).toEqual({ state: 'idle', pagesIndexed: pagesCounted, pagesCounted, chunks: FIXTURE_CHUNKS });
      expect(ageSeconds).toBeGreaterThanOrEqual(0);
      expect(warningCodes(ready.meta)).not.toContain('index_partial');
      // Every chunk was embedded once, as a document; the polling queries are the only other texts
      expect(stub.documentsEmbedded).toBe(FIXTURE_CHUNKS);
      expect(stub.embeddedTexts.every(text => text.startsWith(DOCUMENT_PREFIX) || text.startsWith(QUERY_PREFIX))).toBe(true);
      // The index is next to the config, in the temp directory, readable by the user only
      expect(dir.hasIndex).toBe(true);
      expect(dir.indexMode).toBe(0o600);
      expect(statSync(dir.dir).mode & 0o077).toBe(0);
      await server.waitForStderr(/^semantic index: a new index is built$/);
      await server.waitForStderr(new RegExp(`^semantic index: pass finished: ${pagesCounted} pages listed, 0 unchanged \\(0 of them under a new uuid\\), ${pagesCounted} written, 0 removed, 0 failed; ${FIXTURE_CHUNKS} chunks embedded, 0 reused`));
    });

    it('a second boot over the same directory reuses the index and embeds no chunk', async () => {
      const stub = await newStub();
      const dir = await newDir('reuse');
      await dir.writeConfig(fixture, stub);
      const first = await startServer(dir);
      await waitUntilReady(first, ROOM_NAMES);
      // A clean exit releases the writer lease. `close` alone kills the server, and the second would wait 30 s for it to run out
      await first.exitCleanly();
      const textsBefore = stub.embeddedTexts.length;
      expect(stub.documentsEmbedded).toBe(FIXTURE_CHUNKS);

      const second = await startServer(dir);
      const ready = await waitUntilReady(second, ROOM_NAMES);

      expect(ready.meta.ranking.index).toMatchObject({ state: 'idle', pagesIndexed: pagesCounted, chunks: FIXTURE_CHUNKS });
      expect(stub.documentsEmbedded).toBe(FIXTURE_CHUNKS);
      // What the second boot embedded is its own queries
      const embeddedByTheSecond = stub.embeddedTexts.slice(textsBefore);
      expect(embeddedByTheSecond.length).toBeGreaterThan(0);
      expect(embeddedByTheSecond.every(text => text.startsWith(QUERY_PREFIX))).toBe(true);
      await second.waitForStderr(new RegExp(`^semantic index: pass finished: ${pagesCounted} pages listed, ${pagesCounted} unchanged \\(0 of them under a new uuid\\), 0 written, 0 removed, 0 failed; 0 chunks embedded, 0 reused, 0 refused by the model; sweep: 20 pages read, 0 differed, 0 not read in time$`));
      expect(second.stderrLines.some(line => line.includes('a new index is built'))).toBe(false);
      // The first server released its lease as it exited, so the second never had to wait for it
      expect(second.stderrLines.some(line => line.includes('another server process is keeping the index'))).toBe(false);
    });
  });

  describe('a ranked query', () => {
    let server: SemanticServer;

    beforeAll(async () => {
      ({ server } = await boot('ranked'));
      await waitUntilReady(server, ROOM_NAMES);
    });

    it('returns ranked blocks, the nearest first, with meta.ranking and the block shape of a literal search', async () => {
      const found = await server.findBlocks({ query: ROOM_NAMES, limit: 3 });

      expect(found.isError).toBe(false);
      expect(found.results).toHaveLength(3);
      expect(found.results[0]).toMatchObject({
        content: ROOM_NAMES_TOP,
        format: 'markdown',
        page: { name: 'jan 7th, 2025', 'original-name': 'Jan 7th, 2025' },
      });
      expect(found.results[0].uuid).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
      expect(found.results[0].id).toEqual(expect.any(Number));
      expect(new Set(uuids(found.results)).size).toBe(3);
      const { index: { ageSeconds, ...index }, ...ranking } = found.meta.ranking;
      expect(ranking).toEqual({ by: 'relevance', k: 200, ranked: 200, keywordChunks: 5 });
      expect(index).toEqual({ state: 'idle', pagesIndexed: pagesCounted, pagesCounted, chunks: FIXTURE_CHUNKS });
      expect(ageSeconds).toBeGreaterThanOrEqual(0);
      // No other filter, so the 200 nearest chunks are the cap, and the result says so
      expect(warningCodes(found.meta)).toContain('ranking_limited');
      expect(warningCodes(found.meta)).not.toContain('semantic_unavailable');
      expect(found.meta.totals).toEqual({ matches: 200 });
    });

    it('a query with no other word in common still ranks, never an empty result', async () => {
      const found = await server.findBlocks({ query: 'zzz qqq', limit: 3 });

      expect(found.results).toHaveLength(3);
      expect(found.meta.ranking).toMatchObject({ by: 'relevance', k: 200, ranked: 200 });
      expect(found.meta.ranking.keywordChunks).toBeUndefined();
    });

    it('text and query together are refused', async () => {
      const found = await server.findBlocks({ query: ROOM_NAMES, text: 'room' });

      expect(found.isError).toBe(true);
      expect(found.text).toContain("Invalid parameter 'text and query': both given");
    });

    it('page filters first: the ranking is over that page\'s blocks, and reports how many it ranked of how many matched', async () => {
      const found = await server.findBlocks({ query: 'floor', page: 'project atlas', slim_results: true });

      expect(found.results.map((block: any) => block.content)).toEqual(['Project atlas maps the office floor plans into one shared tool.']);
      expect(found.meta.ranking).toMatchObject({ by: 'relevance', ranked: 1, candidates: 8 });
      expect(found.meta.totals).toEqual({ matches: 1 });
      expect(warningMessage(found.meta, 'blocks_not_ranked')).toContain('7 of the 8 blocks the filters match are not listed');
    });

    it('links_to filters first, and every block ranked is one that links the page', async () => {
      const found = await server.findBlocks({ query: ROOM_NAMES, links_to: ['Bob'], slim_results: true });

      expect(found.results).toHaveLength(4);
      expect(found.results[0].content).toBe(ROOM_NAMES_TOP);
      expect(found.results.every((block: any) => block.pageRefs.includes('Bob'))).toBe(true);
      expect(found.meta.ranking).toMatchObject({ ranked: 4, candidates: 13 });
      expect(warningMessage(found.meta, 'blocks_not_ranked')).toContain('9 of the 13 blocks the filters match are not listed');
    });

    it('a period filters first, and reports the blocks it left', async () => {
      const found = await server.findBlocks({ query: ROOM_NAMES, start_date: 20250106, end_date: 20250110, slim_results: true });

      expect(found.results).toHaveLength(4);
      expect(found.results[0].content).toBe(ROOM_NAMES_TOP);
      expect(found.meta.ranking).toMatchObject({ ranked: 4, candidates: 20 });
      expect(warningMessage(found.meta, 'blocks_not_ranked')).toContain('16 of the 20 blocks the filters match are not listed');
    });
  });

  describe('every cause of a fallback returns the literal results and a named warning', () => {
    it('no semantic section', async () => {
      const { stub, dir, server } = await boot('none', { omit: true });

      await expectFallback(server, /^Semantic search is not configured\. /);

      // No task, no file and no call
      expect(stub.requests).toEqual([]);
      expect(dir.hasIndex).toBe(false);
      expect(server.stderrLines.filter(line => line.startsWith('semantic index:'))).toEqual([]);
    });

    it('an embedder that refuses the query, and one that answers with vectors of another length', async () => {
      const { stub, server } = await boot('refusing');
      await waitUntilReady(server, ROOM_NAMES);

      stub.embedMode = 'refuse';
      await expectFallback(server, /^The embedder refused the query \(.*status 403\)/);
      stub.embedMode = 'wrong-dimension';
      await expectFallback(server, new RegExp(`^The embedder refused the query \\(.*vector of length ${STUB_DIMENSION / 2}, expected ${STUB_DIMENSION}\\)`));
      // The embedder answers again, and the very next query is ranked: nothing was kept from the failures
      stub.embedMode = 'ok';
      const ranked = await server.findBlocks({ query: ROOM_NAMES, limit: 1 });
      expect(ranked.meta.ranking.by).toBe('relevance');
      expect(warningCodes(ranked.meta)).not.toContain('semantic_unavailable');
    });

    it('an endpoint that is not reachable any more', async () => {
      const { stub, server } = await boot('unreachable');
      await waitUntilReady(server, ROOM_NAMES);

      await stub.close();
      await expectFallback(server, /^The embedder is not reachable \(/);
    });

    it('an embedder that refuses at boot: no index, the reason on stderr, every tool still works', async () => {
      const stub = await newStub();
      stub.tagsMode = 'refuse';
      const dir = await newDir('refused-at-boot');
      await dir.writeConfig(fixture, stub);
      const server = await startServer(dir);

      await waitForFallback(server, LITERAL_PHRASE, /^Semantic search is unavailable: the embedding endpoint did not answer in a way this server can use\./);
      await expectFallback(server, /^Semantic search is unavailable: the embedding endpoint did not answer/);

      await server.waitForStderr(/^semantic index: not started: .*status 403\. Searching by text is not affected$/);
      expect(dir.hasIndex).toBe(false);
      expect(stub.documentsEmbedded).toBe(0);
    });

    it('an index file deleted mid-run: the query says so, and the next boot builds it again', async () => {
      const { stub, dir, server } = await boot('deleted');
      await waitUntilReady(server, ROOM_NAMES);
      expect(stub.documentsEmbedded).toBe(FIXTURE_CHUNKS);

      // The file and the write-ahead files SQLite keeps beside it
      for (const name of readdirSync(dir.dir).filter(name => name.startsWith('semantic-index.sqlite'))) await rm(join(dir.dir, name));
      expect(dir.hasIndex).toBe(false);
      await expectFallback(server, /^There is no semantic index yet\. /);
      await server.close();

      const again = await startServer(dir);
      const ready = await waitUntilReady(again, ROOM_NAMES);

      expect(ready.meta.ranking.index).toMatchObject({ state: 'idle', pagesIndexed: pagesCounted, chunks: FIXTURE_CHUNKS });
      expect(stub.documentsEmbedded).toBe(2 * FIXTURE_CHUNKS); // built again, from the start
      expect(dir.hasIndex).toBe(true);
      await again.waitForStderr(/^semantic index: a new index is built$/);
    });

    it('a config inside a repository gets no index, one line on stderr, and no embedding', async () => {
      const stub = await newStub();
      const dir = await newDir('in-repo', true);
      await dir.writeConfig(fixture, stub);
      // Started from the made-up repository the config is in
      const server = await startServer(dir, dir.dir);

      await waitForFallback(server, LITERAL_PHRASE, /^Semantic search is unavailable: the semantic index file can't be opened\./);
      await expectFallback(server, /^Semantic search is unavailable: the semantic index file can't be opened\./);

      const lines = server.stderrLines.filter(line => line.startsWith('semantic index:'));
      expect(lines).toHaveLength(1);
      expect(lines[0]).toMatch(/^semantic index: not started: /);
      expect(dir.hasIndex).toBe(false);
      expect(readdirSync(dir.dir).sort()).toEqual(['.git', 'config.json', 'home']);
      expect(stub.documentsEmbedded).toBe(0);
    });
  });

  describe('two servers on two directories', () => {
    it('each keeps its own index and neither touches the other\'s', async () => {
      const a = await boot('side-a');
      const b = await boot('side-b');

      const [readyA, readyB] = await Promise.all([waitUntilReady(a.server, ROOM_NAMES), waitUntilReady(b.server, ROOM_NAMES)]);

      // Neither found the other's lease: each is the writer of its own file
      for (const ready of [readyA, readyB]) {
        expect(ready.meta.ranking.index).toMatchObject({ state: 'idle', pagesIndexed: pagesCounted, chunks: FIXTURE_CHUNKS });
      }
      expect(a.dir.indexPath).not.toBe(b.dir.indexPath);
      expect(a.dir.hasIndex && b.dir.hasIndex).toBe(true);
      expect(a.stub.documentsEmbedded).toBe(FIXTURE_CHUNKS);
      expect(b.stub.documentsEmbedded).toBe(FIXTURE_CHUNKS);

      // Losing one file leaves the other server's index as it was
      for (const name of readdirSync(a.dir.dir).filter(name => name.startsWith('semantic-index.sqlite'))) await rm(join(a.dir.dir, name));
      const stillRanked = await b.server.findBlocks({ query: ROOM_NAMES, limit: 1 });
      expect(stillRanked.meta.ranking.index.chunks).toBe(FIXTURE_CHUNKS);
      expect(warningCodes(stillRanked.meta)).not.toContain('semantic_unavailable');
      const lost = await a.server.findBlocks({ query: ROOM_NAMES, limit: 1 });
      expect(warningMessage(lost.meta, 'semantic_unavailable')).toMatch(/^There is no semantic index yet\./);
    });
  });

  describe('files and directories', () => {
    it('a directory is made outside the checkout and the fixture graph, and removed with everything in it', async () => {
      const stub = await StubEmbedder.start();
      const dir = await SemanticDir.create('removal');
      try {
        expect(dir.dir.startsWith(repoRoot + '/')).toBe(false);
        expect(dir.dir.startsWith(fixtureGraphDir)).toBe(false);
        await dir.writeConfig(fixture, stub);
        expect(statSync(dir.configPath).mode & 0o777).toBe(0o600);
        const server = await SemanticServer.start(dir);
        try {
          await waitUntilReady(server, ROOM_NAMES);
          expect(dir.hasIndex).toBe(true);
        } finally {
          await server.close();
        }
      } finally {
        await dir.remove();
        await stub.close();
      }

      expect(existsSync(dir.dir)).toBe(false);
    });

    it('leaves the graph the server reads as it was, and the committed fixture too', () => {
      // The instance opens a copy of the fixture (.logseq-instance/graph), so the committed files are only a second witness
      expect(graphFingerprint(openGraph)).toBe(openGraphBefore);
      expect(graphFingerprint(fixtureGraphDir)).toBe(committedBefore);
      const status = execFileSync('git', ['status', '--porcelain', '--', 'tests/fixtures/graph'], { cwd: repoRoot, encoding: 'utf-8' });

      expect(status).toBe('');
    });
  });
});
