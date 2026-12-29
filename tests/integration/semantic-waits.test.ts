import { execFileSync } from 'child_process';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { connectFixture } from './helpers/fixture-client.js';
import type { LogseqMCPConfig } from '../../scripts/lib/logseq-api.js';
import { repoRoot, STUB_MODEL, waitUntilReady } from './helpers/semantic-setup.js';
import {
  expectFallback,
  FIXTURE_CHUNKS,
  fixtureGraphDir,
  graphFingerprint,
  openGraphDir,
  ROOM_NAMES,
  semanticHarness,
} from './helpers/semantic-suite.js';

/**
 * The semantic `find_blocks` cases that wait out a real timer of the server: the 15 s it gives an embedder, and the 30 s of a
 * writer lease. They are apart from `semantic-query.test.ts`, and concurrent, so that the waits overlap each other and the rest
 * of the run. Each builds its own stub, directory and servers, so they share nothing.
 *
 * Read-only: the last test checks that the graph the server reads is as it was, and that the committed fixture is.
 */
describe('find_blocks query (semantic search), the cases that wait out a server timer', () => {
  let fixture: LogseqMCPConfig;
  let openGraph: string;
  let openGraphBefore: string;
  let committedBefore: string;
  const { newStub, newDir, startServer, boot, cleanUp } = semanticHarness(() => fixture);

  beforeAll(async () => {
    const connection = await connectFixture();
    fixture = connection.config;
    openGraph = await openGraphDir(connection.client);
    openGraphBefore = graphFingerprint(openGraph);
    committedBefore = graphFingerprint(fixtureGraphDir);
  });

  afterAll(cleanUp);

  it.concurrent('an embedder that never answers is given up on after 15 seconds', async () => {
    const { stub, server } = await boot('hanging');
    await waitUntilReady(server, ROOM_NAMES);

    stub.embedMode = 'hang';
    await expectFallback(server, /^Embedding the query took longer than 15 seconds/);
  }, 150_000); // up to 90 s for the index to be ready, then the 15 s the server waits for the embedder

  it.concurrent('an index built for another model: a server of the old setup falls back, and the new one rebuilds', async () => {
    const stub = await newStub();
    stub.models = [STUB_MODEL, 'stub-embed-b'];
    const dir = await newDir('another-model');
    await dir.writeConfig(fixture, stub);
    const old = await startServer(dir);
    await waitUntilReady(old, ROOM_NAMES);
    const otherModel = /^The semantic index was built for another model, model digest, so its vectors can't be compared with this query\./;
    const leaseHeld = /^semantic index: another server process is keeping the index, so this one reads it/;

    // The old server keeps the writer lease for as long as it runs (#828), so the new one reads and does not rebuild yet
    await dir.writeConfig(fixture, stub, { model: 'stub-embed-b' });
    const changed = await startServer(dir);
    await changed.waitForStderr(leaseHeld);
    await expectFallback(changed, otherModel);
    expect(stub.documentsEmbedded).toBe(FIXTURE_CHUNKS);

    // The old server is suspended and not stopped: its lease runs out (30 s), the new one takes it over and rebuilds, and the old one lives to see it
    const oldPid = old.pid;
    process.kill(oldPid, 'SIGSTOP');
    try {
      await waitUntilReady(changed, ROOM_NAMES);
      await changed.waitForStderr(/^semantic index: the index was built for another model, model digest, so it is built again$/);
      expect(stub.documentsEmbedded).toBe(2 * FIXTURE_CHUNKS);
    } finally {
      // Also on a failure: a stopped process can't act on the SIGTERM the cleanup sends
      process.kill(oldPid, 'SIGCONT');
    }

    // The server that ran all along finds the index is the new one's, and that its lease is gone (#826)
    await expectFallback(old, otherModel);
    await old.waitForStderr(/^semantic index: another server process has the index now, so this one stops writing it/);

    // A server started on the old model waits too, and leaves the index alone
    await dir.writeConfig(fixture, stub);
    const stale = await startServer(dir);
    await stale.waitForStderr(leaseHeld);
    await expectFallback(stale, otherModel);
    expect(stub.documentsEmbedded).toBe(2 * FIXTURE_CHUNKS);
  }, 150_000); // up to 90 s for the first index, then up to 45 s for the lease to run out and be taken

  // Not concurrent, so vitest runs it after the concurrent tests above have finished
  it('leaves the graph the server reads as it was, and the committed fixture too', () => {
    // The instance opens a copy of the fixture (.logseq-instance/graph), so the committed files are only a second witness
    expect(graphFingerprint(openGraph)).toBe(openGraphBefore);
    expect(graphFingerprint(fixtureGraphDir)).toBe(committedBefore);
    const status = execFileSync('git', ['status', '--porcelain', '--', 'tests/fixtures/graph'], { cwd: repoRoot, encoding: 'utf-8' });

    expect(status).toBe('');
  });
});
