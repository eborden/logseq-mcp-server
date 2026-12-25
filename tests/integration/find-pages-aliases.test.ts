import { describe, it, expect, beforeAll } from 'vitest';
import { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { findPages, findPagesNext } from './helpers/tools.js';
import { MAX_FIND_PAGES_LIMIT } from './helpers/caps.js';
import type { FindPagesResult, PageEntity } from './helpers/types.js';
import { connectFixture, recordCalls } from './helpers/fixture-client.js';

/**
 * Aliases nested in logseq_find_pages (#171), against the fixture graph.
 *
 * Read-only. The fixture has three alias names (tests/fixtures/README.md, "Page resolution and
 * aliases" and "A page that mentions itself"): `project atlas` declares `alias:: atlas`, which no
 * other page declares, `project borealis` and `project cascade` both declare `alias:: roadmap`, so
 * `roadmap` is an ambiguous alias that resolves to neither, and `mirror hall` declares
 * `alias:: looking glass`. `alice` and `bob` are pages with a file and no alias.
 * LogSeq makes a stub page, with no file, for each alias name.
 */

describe('logseq_find_pages nests aliases (#171), against the fixture graph', () => {
  let client: LogseqClient;
  let calls: string[];
  let all: FindPagesResult;
  let nonJournalPages: number;

  const names = (result: FindPagesResult) => result.pages.map(page => page.name);
  const entry = (result: FindPagesResult, name: string) => result.pages.find(page => page.name === name);

  beforeAll(async () => {
    ({ client } = await connectFixture());
    // Counted before the call recorder is installed, so it is not part of the call counts below
    const everyPage = (await client.callAPI<PageEntity[] | null>('logseq.Editor.getAllPages')) ?? [];
    nonJournalPages = everyPage.filter(page => !(page.journal || page['journal?'])).length;
    ({ calls } = recordCalls(client));
    all = await findPages(client, { limit: MAX_FIND_PAGES_LIMIT });
  });

  it('nests the alias under the page that declares it, and lists it nowhere else', () => {
    expect(entry(all, 'project atlas')?.aliases).toEqual(['atlas']);
    expect(names(all)).not.toContain('atlas');
  });

  it('lists an alias that two pages declare under both, and not on its own', () => {
    expect(entry(all, 'project borealis')?.aliases).toEqual(['roadmap']);
    expect(entry(all, 'project cascade')?.aliases).toEqual(['roadmap']);
    expect(names(all)).not.toContain('roadmap');
  });

  it('leaves the aliases key off pages that have none', () => {
    for (const name of ['alice', 'bob']) {
      const page = all.pages.find(candidate => candidate.name.toLowerCase() === name);
      expect(page, `a page named ${name}`).toBeDefined();
      expect(page).not.toHaveProperty('aliases');
    }
    expect(all.pages.filter(page => page.aliases).map(page => page.name)).toEqual([
      'mirror hall',
      'project atlas',
      'project borealis',
      'project cascade',
    ]);
  });

  it('counts canonical pages: every non-journal page except the three alias stubs', () => {
    expect(nonJournalPages, 'the unfiltered list fits under the maximum').toBeLessThanOrEqual(MAX_FIND_PAGES_LIMIT);
    expect(all.total).toBe(nonJournalPages - 3);
    expect(all.pages).toHaveLength(all.total);
    expect(all.hasMore).toBeUndefined();
  });

  it('sorts by page name, with no duplicate pages', () => {
    const listed = names(all);
    expect(new Set(listed).size).toBe(listed.length);
    // the fixed order (#299): lowercase names by code point, then the name itself between names that differ only in
    // case. The fixture holds no character above U+FFFF, where JavaScript's code unit order would differ.
    const byName = (a: string, b: string) => {
      const [x, y] = [a.toLowerCase(), b.toLowerCase()];
      return x < y ? -1 : x > y ? 1 : a < b ? -1 : a > b ? 1 : 0;
    };
    expect(listed).toEqual([...listed].sort(byName));
  });

  it('text on an alias returns the page that declares it, with its alias list', async () => {
    const result = await findPages(client, { text: 'ATLAS' });

    expect(entry(result, 'project atlas')).toEqual({ name: 'project atlas', aliases: ['atlas'] });
    expect(result.pages.every(page => page.name.toLowerCase().includes('atlas') || page.aliases?.includes('atlas'))).toBe(true);
    expect(result.total).toBe(result.pages.length);
  });

  it('text on an ambiguous alias returns both pages that declare it', async () => {
    const result = await findPages(client, { text: 'roadmap' });

    expect(result).toEqual({
      pages: [
        { name: 'project borealis', aliases: ['roadmap'] },
        { name: 'project cascade', aliases: ['roadmap'] },
      ],
      total: 2,
    });
  });

  it('limit takes pages, not aliases, and the cursor continues at the next page', async () => {
    const start = names(all).indexOf('project atlas');
    const window = await findPages(client, { limit: start + 1 });

    // the page that ends the window is the one with an alias: the alias used no slot of the limit
    expect(window.pages).toHaveLength(start + 1);
    expect(window.pages[start]).toEqual({ name: 'project atlas', aliases: ['atlas'] });
    expect(window.total).toBe(all.total);
    expect(window.hasMore).toBe(true);
    expect(window.nextCursor).toEqual(expect.any(String));
    expect(window.warnings?.map(warning => warning.code)).toEqual(['pages_truncated']);
    expect((await findPagesNext(client, window.nextCursor)).pages[0]).toEqual(all.pages[start + 1]);
  });

  it('makes one API call, with or without a filter', async () => {
    calls.length = 0;
    await findPages(client, { limit: MAX_FIND_PAGES_LIMIT });
    expect(calls).toEqual(['logseq.Editor.getAllPages']);

    calls.length = 0;
    await findPages(client, { text: 'roadmap' });
    expect(calls).toEqual(['logseq.Editor.getAllPages']);
  });
});
