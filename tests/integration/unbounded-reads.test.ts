import { describe, it, expect, beforeAll } from 'vitest';
import { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { exploreContext, exploreTimeline } from './helpers/tools.js';
import { connectFixture, FIXTURE_JOURNAL_DAYS, laterJournalDays, recordCalls } from './helpers/fixture-client.js';

/**
 * #663: the range read of `explore_timeline` and the page read of `explore_context` are unbounded by design (ADR-0038:
 * the output is paged, the Datalog pull is not). The maintainer chose to document that and pin it (option B), with no
 * bound, so these are plain tests of the current behaviour. If a bound is ever added it is its own issue, and it flips
 * the assertions below.
 *
 * What each test pins, on the fixture: the LogSeq calls do not grow with the range or the page, the pull reads every
 * block whatever `max_blocks` is (`totals` counts what it read), and a wide read the size of the fixture comes back in
 * one page under the 30,000-character budget (`BUDGET_CHARS`, `src/budget.rs`). Read-only. The fixture's journals are
 * all dated before 2026, so the explicit windows end in 2025 and never reach the journal LogSeq makes for today.
 */

const BUDGET = 30000;

/** `explore_timeline`'s two calls: the journal pages in the range, then every block on them (`journals.rs`). */
const TIMELINE_CALLS = ['logseq.DB.datascriptQuery', 'logseq.DB.datascriptQuery'];

/** The fixture journals' blocks, nested ones counted (`summary.totalBlocks`, #659). */
const FIXTURE_JOURNAL_BLOCKS = 67;

describe('unbounded reads by design (#663, ADR-0038)', () => {
  let client: LogseqClient;
  let recorded: ReturnType<typeof recordCalls>;

  beforeAll(async () => {
    ({ client } = await connectFixture());
    recorded = recordCalls(client);
  });

  /** The LogSeq calls the server makes for one tool call. */
  const callsOf = async <T>(run: () => Promise<T>): Promise<{ result: T; calls: string[] }> => {
    recorded.calls.length = 0;
    const result = await run();
    return { result, calls: [...recorded.calls] };
  };

  describe('explore_timeline with a period', () => {
    it('reads the fixture year 1900 to 2025 whole, in the two calls of a month and one page under the budget', async () => {
      const month = await callsOf(() => exploreTimeline(client, { startDate: 20250101, endDate: 20250131 }));
      const wide = await callsOf(() => exploreTimeline(client, { startDate: 19000101, endDate: 20251231 }));

      expect(month.calls).toEqual(TIMELINE_CALLS);
      expect(wide.calls).toEqual(TIMELINE_CALLS);
      expect(wide.result.dateRange).toEqual({ start: 19000101, end: 20251231 });
      expect(wide.result.entries.map((entry: { date: number }) => entry.date)).toEqual(FIXTURE_JOURNAL_DAYS);
      expect(wide.result.summary).toMatchObject({ totalDays: 10, totalBlocks: FIXTURE_JOURNAL_BLOCKS });
      // a result with no cut says nothing about one: no `hasMore`, `warnings` or `nextCursor` key
      for (const key of ['hasMore', 'warnings', 'nextCursor', 'totals']) expect(wide.result).not.toHaveProperty(key);
      expect(JSON.stringify(wide.result).length).toBeLessThan(BUDGET);
    });

    it('pulls every block of the range whatever max_blocks is: the page is 1 block, the totals count all of them', async () => {
      const { result, calls } = await callsOf(() => exploreTimeline(client, { startDate: 19000101, endDate: 20251231, maxBlocks: 1 }));

      expect(calls).toEqual(TIMELINE_CALLS);
      expect(result.totals).toEqual({ blocks: FIXTURE_JOURNAL_BLOCKS, days: 10 });
      expect(result.summary).toMatchObject({ totalDays: 10, totalBlocks: FIXTURE_JOURNAL_BLOCKS });
      expect(result.entries.flatMap((entry: { blocks: unknown[] }) => entry.blocks)).toHaveLength(1);
      expect(result.hasMore).toBe(true);
      expect(typeof result.nextCursor).toBe('string');
      expect(result.warnings.map((warning: { code: string }) => warning.code)).toEqual(['blocks_truncated']);
    });

    it('takes a last_n far past the calendar back to 1900-01-01 and reads every journal in the same two calls', async () => {
      const later = await laterJournalDays(client);
      const { result, calls } = await callsOf(() => exploreTimeline(client, { lastN: 1_000_000, includeContent: false }));

      expect(calls).toEqual(TIMELINE_CALLS);
      expect(result.dateRange.start).toBe(19000101);
      expect(result.entries.map((entry: { date: number }) => entry.date)).toEqual([...later, ...FIXTURE_JOURNAL_DAYS].sort((a, b) => b - a));
    });
  });

  describe('explore_context on a page', () => {
    // `hub central` has 71 blocks, more than the default page of 50 (tests/fixtures/README.md, "The hub")
    const HUB_BLOCKS = 71;
    const CONTEXT_CALLS = ['logseq.DB.datascriptQuery', 'logseq.DB.datascriptQuery', 'logseq.Editor.getPageLinkedReferences'];

    it('pulls every block on the page whatever max_blocks is: the same three calls, the totals count all 71', async () => {
      const byDefault = await callsOf(() => exploreContext(client, 'hub central'));
      const one = await callsOf(() => exploreContext(client, 'hub central', { maxBlocks: 1 }));
      const all = await callsOf(() => exploreContext(client, 'hub central', { maxBlocks: 200 }));

      for (const read of [byDefault, one, all]) {
        expect(read.calls).toEqual(CONTEXT_CALLS);
        expect(read.result.totals.blocks).toBe(HUB_BLOCKS);
      }
      expect(byDefault.result.directBlocks).toHaveLength(50);
      expect(one.result.directBlocks).toHaveLength(1);
      expect(all.result.directBlocks).toHaveLength(HUB_BLOCKS);
      expect(one.result.warnings.map((warning: { code: string }) => warning.code)).toContain('blocks_truncated');
    });
  });
});
