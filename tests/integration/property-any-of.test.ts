import { describe, it, expect, beforeAll } from 'vitest';
import { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { findBlocks, findBlocksNext, findBlocksWithMeta, findPages, findPagesNext } from './helpers/tools.js';
import type { FindPagesResult, Json } from './helpers/types.js';
import { connectFixture, recordCalls } from './helpers/fixture-client.js';

/**
 * `any_of` of logseq_find_blocks and logseq_find_pages (#836), against the fixture's `nickname case` pages: one page
 * per way a `nicknames` value can be written (tests/fixtures/README.md, "Comma lists"). One set of cases runs against
 * both tools: find_blocks finds the page's property block and find_pages the page, so both name the same pages.
 */

const page = (number: number) => `nickname case ${String(number).padStart(2, '0')}`;

/** What each filter finds, as the numbers of the `nickname case` pages. */
const CASES: Array<{ label: string; value?: string; anyOf?: string[]; pages: number[] }> = [
  { label: 'value does not split', value: 'Gail', pages: [] },
  { label: 'value matches the whole text', value: 'Hank, Gail', pages: [1] },
  { label: 'one element is enough, in any order', anyOf: ['Hank', 'Gail'], pages: [1, 2, 3, 4, 5, 13] },
  { label: 'a full-width comma and blank items', anyOf: ['Gail'], pages: [1, 2, 3, 5, 13] },
  { label: 'an element with a comma is the whole value', anyOf: ['Hank, Gail'], pages: [1] },
  { label: 'exact and case-sensitive', anyOf: ['gail', 'Gai'], pages: [] },
  { label: 'a quoted value matches whole only', anyOf: ['"Ida, Hank, Gail"'], pages: [6] },
  { label: 'a set element is not split', anyOf: ['Nils'], pages: [] },
  { label: 'a set element with commas, whole', anyOf: ['Erin, Frank, Nils'], pages: [7] },
  { label: 'a set matches on any element', anyOf: ['Carol', 'Frank'], pages: [8] },
  { label: 'two elements of one set, listed once', anyOf: ['Erin', 'Frank'], pages: [8] },
  { label: 'a number item, and not every text', anyOf: ['1'], pages: [9] },
  { label: 'regex metacharacters are literal', anyOf: ['a.b (c)'], pages: [11] },
];

const sorted = (names: string[]) => [...names].sort();

describe('any_of, against the fixture graph', () => {
  let client: LogseqClient;
  let calls: string[];

  const blockPages = (results: Json) => sorted((results as Array<{ pageName: string }>).map(block => block.pageName));
  const foundBlocks = async (property: string, anyOf: string[]) =>
    (await findBlocks(client, { property, anyOf }, { slimResults: true })) as Array<{ pageName: string; content: string }>;

  beforeAll(async () => {
    ({ client } = await connectFixture());
    ({ calls } = recordCalls(client));
  });

  describe('one set of cases for both tools', () => {
    it.each(CASES)('$label', async ({ value, anyOf, pages }) => {
      const filter = { property: 'nicknames', value, anyOf };
      const expected = sorted(pages.map(page));

      expect(blockPages(await findBlocks(client, filter, { slimResults: true }))).toEqual(expected);

      const listed = (await findPages(client, filter)) as FindPagesResult;
      expect(sorted(listed.pages.map(entry => entry.name))).toEqual(expected);
      expect(listed.total).toBe(expected.length);
      for (const entry of listed.pages) {
        if (anyOf) expect(entry.matched!.length, entry.name).toBeGreaterThan(0);
        else expect(entry, entry.name).not.toHaveProperty('matched');
      }
    });
  });

  it('lists what matched each page, as sent, in request order, each string once', async () => {
    const result = (await findPages(client, { property: 'nicknames', anyOf: ['Gail', 'Ida', 'Hank, Gail', 'Gail', 'Hank'] })) as FindPagesResult;

    expect(result.pages).toEqual([
      { name: page(1), matched: ['Gail', 'Hank, Gail', 'Hank'] },
      { name: page(2), matched: ['Gail', 'Hank'] },
      { name: page(3), matched: ['Gail', 'Ida', 'Hank'] },
      { name: page(4), matched: ['Ida', 'Hank'] },
      { name: page(5), matched: ['Gail', 'Hank'] },
      { name: page(13), matched: ['Gail', 'Hank'] },
    ]);
  });

  it('pages both tools by cursor, with matched on the later pages and the total of every match', async () => {
    const first = (await findPages(client, { property: 'nicknames', anyOf: ['Hank'], limit: 4 })) as FindPagesResult;
    const second = (await findPagesNext(client, first.nextCursor!)) as FindPagesResult;
    expect([first.total, second.total]).toEqual([6, 6]);
    expect([...first.pages, ...second.pages]).toEqual([1, 2, 3, 4, 5, 13].map(number => ({ name: page(number), matched: ['Hank'] })));

    const blocks = await findBlocksWithMeta(client, { property: 'nicknames', anyOf: ['Hank'] }, { limit: 4, slimResults: true });
    expect(blocks.meta.totals).toEqual({ matches: 6 });
    const rest = await findBlocksNext(client, blocks.meta.nextCursor);
    expect(sorted([...blockPages(blocks.results), ...blockPages(rest.results)])).toEqual([1, 2, 3, 4, 5, 13].map(page));
  });

  it('adds no field to a block', async () => {
    const [block] = await foundBlocks('nicknames', ['1']);
    expect(Object.keys(block)).not.toContain('matched');
  });

  it('matches numbers, booleans and journal refs of other properties as value does', async () => {
    expect((await foundBlocks('effort', ['3'])).map(block => block.pageName)).toEqual(['property types']);
    expect((await foundBlocks('reviewed', ['true'])).map(block => block.pageName)).toEqual(['property types']);
    expect((await foundBlocks('due-date', ['Jan 15th, 2025'])).length).toBe(1);
    expect(await foundBlocks('due-date', ['2025'])).toEqual([]);
    // a text value the key's config does not split
    expect((await foundBlocks('summary', ['then Alice and Bob sign off'])).length).toBe(1);
  });

  it('is one call to LogSeq for each tool', async () => {
    calls.length = 0;
    await findBlocks(client, { property: 'nicknames', anyOf: ['Gail'] });
    await findPages(client, { property: 'nicknames', anyOf: ['Gail'] });
    expect(calls).toEqual(['logseq.DB.datascriptQuery', 'logseq.Editor.getAllPages']);
  });
});
