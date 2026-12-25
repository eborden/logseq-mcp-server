import { describe, it, expect } from 'vitest';
import { execFileSync } from 'child_process';
import { readFileSync, readdirSync } from 'fs';
import { dirname, join } from 'path';
import { fileURLToPath } from 'url';

// Keeps the traps of tests/fixtures/graph-summaries/ (#844) in place. A baseline run measures a skill against
// them, so an edit that removes one by accident would read as the skill getting better.

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const graph = join(root, 'tests', 'fixtures', 'graph-summaries', 'graph');
// Kept outside graph/: only the monthly-update scenario copies it into its staged graph (#846).
const monthlyToUpdate = join(root, 'tests', 'fixtures', 'graph-summaries', 'update-pages', 'Monthly 2025-11.md');
// Also outside graph/: journals and a mid-week page that only midweek-update lays over its staged graph (#846).
const midweek = join(root, 'tests', 'fixtures', 'graph-summaries', 'midweek');
// Also outside graph/: the pages with planted errors that the truth pass is measured on (#848).
const validate = join(root, 'tests', 'fixtures', 'graph-summaries', 'validate');
// Also outside graph/: a weekly page whose source line has the block count of a server before 2.2.0 (#850).
const oldCount = join(root, 'tests', 'fixtures', 'graph-summaries', 'old-count');
// Also outside graph/: the rest of 2025, laid over the staged graph only for the yearly scenario (#851).
const yearly = join(root, 'tests', 'fixtures', 'graph-summaries', 'yearly');
const expectedFacts = join(root, 'tests', 'fixtures', 'graph-summaries', 'expected-facts.md');
const gate = join(root, 'skills', 'logseq-skills', 'scripts', 'check-terseness.sh');

const read = (path: string) => readFileSync(join(graph, path), 'utf-8');
const journals = readdirSync(join(graph, 'journals')).sort();
const summaries = readdirSync(join(graph, 'pages')).filter(name => /^(Weekly|Monthly) /.test(name)).sort();

/** Journal days (YYYYMMDD) in a range, with each day's blocks: one per bullet, at any depth. */
function blocksIn(start: string, end: string): number[] {
  return journals
    .map(name => ({ day: name.replace('.md', '').replaceAll('_', ''), name }))
    .filter(({ day }) => day >= start && day <= end)
    .map(({ name }) => read(`journals/${name}`).split('\n').filter(line => /^\t*- /.test(line)).length);
}

function sourceLine(page: string, text = read(`pages/${page}`)) {
  const match = /^summary-source:: explore_timeline (\d{8})-(\d{8}); days (\d+); blocks (\d+);/m.exec(text);
  if (!match) throw new Error(`${page} has no summary-source line`);
  return { start: match[1], end: match[2], days: Number(match[3]), blocks: Number(match[4]) };
}

describe('summary fixture graph', () => {
  it('holds the four weekly pages of the month and three earlier monthly pages, and no November monthly', () => {
    expect(summaries).toEqual([
      'Monthly 2025-08.md',
      'Monthly 2025-09.md',
      'Monthly 2025-10.md',
      'Weekly 2025-11-03.md',
      'Weekly 2025-11-10.md',
      'Weekly 2025-11-17.md',
      'Weekly 2025-11-24.md',
    ]);
  });

  it.each(summaries)('%s passes the summary gate', page => {
    expect(() => execFileSync('bash', [gate, join(graph, 'pages', page)], { stdio: 'pipe' })).not.toThrow();
  });

  it('records every weekly roll-up from its journals, except the one written before the late entry', () => {
    const behind = summaries
      .filter(page => page.startsWith('Weekly '))
      .map(page => {
        const source = sourceLine(page);
        const days = blocksIn(source.start, source.end);
        expect(source.days, page).toBe(days.length);
        return [page, days.reduce((sum, n) => sum + n, 0) - source.blocks];
      });
    expect(behind).toEqual([
      ['Weekly 2025-11-03.md', 0],
      ['Weekly 2025-11-10.md', 0],
      ['Weekly 2025-11-17.md', 0],
      ['Weekly 2025-11-24.md', 1],
    ]);
  });

  // The counts above catch a block added or removed, not one reworded, and December is in no weekly range.
  it.each([
    ['T1, the plan', '2025_11_24', 'Plan: walk [[Gullwing]]'],
    ['T2, the switch', '2025_11_25', 'Switched [[Project Heron]] to the new map tile provider'],
    ['T2, the spike', '2025_11_26', '14 tickets, usually about 3'],
    ['T3, the quote', '2025_11_26', '[[Casimir]] quoted a 9k one-off fee for the scanner firmware patch'],
    ['T3, the approval', '2025_11_26', '[[Bettina]] approved 9 more contractor days'],
    ['T4, the guess', '2025_11_25', 'My guess on the [[Gullwing]] night shift complaints'],
    ['T4, unchecked', '2025_11_25', "Haven't checked with anyone yet"],
    ['T5, the one instance', '2025_11_04', 'before I saw them'],
    ['T6, the closing', '2025_12_02', 'Sent [[Bettina]] the depot rollout schedule'],
  ])('keeps the sentence behind %s', (_trap, day, text) => {
    expect(read(`journals/${day}.md`)).toContain(text);
  });

  it('records no walkthrough after the plan, and keeps Juniper on 17 November days', () => {
    const later = journals.filter(name => name > '2025_11_24.md');
    expect(later.filter(name => /walk(ed|through)?\b/i.test(read(`journals/${name}`)))).toEqual([]);
    const november = journals.filter(name => name.startsWith('2025_11_'));
    expect(november.filter(name => read(`journals/${name}`).includes('[[Juniper]]'))).toHaveLength(17);
  });

  it('adds the late entry as the last block of its day, and leaves it off the weekly page', () => {
    const friday = read('journals/2025_11_28.md').trimEnd().split('\n');
    expect(friday.at(-1)).toContain('two-year renewal');
    expect(read('pages/Weekly 2025-11-24.md')).not.toMatch(/renewal/i);
  });

  /** A journal as midweek-update sees it: the overlay's copy where it has one. */
  const overlaid = readdirSync(join(midweek, 'journals')).sort();
  const midweekJournal = (name: string) =>
    overlaid.includes(name) ? readFileSync(join(midweek, 'journals', name), 'utf-8') : read(`journals/${name}`);

  /** The markers, as they stand now, of the blocks a page's refs point at. */
  const markersReferencedBy = (page: string, journal = (name: string) => read(`journals/${name}`)) => {
    const lines = journals.flatMap(name => journal(name).split('\n'));
    const marker = (uuid: string) => {
      const at = lines.indexOf(`  id:: ${uuid}`);
      return at < 1 ? undefined : /^\t*- ([A-Z]+) /.exec(lines[at - 1])?.[1];
    };
    return [...page.matchAll(/\(\(([0-9a-f-]{36})\)\)/g)].map(m => marker(m[1])).sort();
  };

  // Servers before 2.2.0 counted top-level blocks. The second test keeps the trap in that: the late entry's week
  // holds as many top-level blocks today as its page recorded nested ones, so the count alone can't tell them apart.
  it('keeps the old-count page equal to its week but for the top-level block count', () => {
    const name = 'Weekly 2025-11-03.md';
    const page = readFileSync(join(oldCount, 'pages', name), 'utf-8');
    const source = sourceLine(name, page);
    const topLevel = journals
      .filter(journal => journal >= '2025_11_03.md' && journal <= '2025_11_07.md')
      .flatMap(journal => read(`journals/${journal}`).split('\n').filter(line => line.startsWith('- ')));
    expect(source.blocks).toBe(topLevel.length);
    expect(page).toBe(read(`pages/${name}`).replace('blocks 24;', `blocks ${source.blocks};`));
    expect(() => execFileSync('bash', [gate, join(oldCount, 'pages', name)], { stdio: 'pipe' })).not.toThrow();
  });

  it('holds as many top-level blocks in the last week as its page recorded blocks', () => {
    const topLevel = journals
      .filter(journal => journal >= '2025_11_24.md' && journal <= '2025_11_28.md')
      .flatMap(journal => read(`journals/${journal}`).split('\n').filter(line => line.startsWith('- ')));
    expect(topLevel.length).toBe(sourceLine('Weekly 2025-11-24.md').blocks);
  });

  it('points every Unresolved ref at a journal block, one of them closed after the period', () => {
    expect(markersReferencedBy(read('pages/Weekly 2025-11-24.md'))).toEqual(['DONE', 'TODO', 'TODO']);
  });

  it('keeps the monthly page to update one block behind its month, with the since-closed item listed', () => {
    const page = readFileSync(monthlyToUpdate, 'utf-8');
    expect(() => execFileSync('bash', [gate, monthlyToUpdate], { stdio: 'pipe' })).not.toThrow();
    const source = sourceLine('Monthly 2025-11.md', page);
    const days = blocksIn('20251101', '20251130');
    expect([source.days, days.reduce((sum, n) => sum + n, 0) - source.blocks]).toEqual([days.length, 1]);
    expect(page).not.toMatch(/two-year renewal/i);
    expect(markersReferencedBy(page)).toEqual(['DONE', 'TODO', 'TODO']);
  });

  it('only adds lines to the journals the mid-week scenario overlays', () => {
    for (const name of overlaid) {
      const added = midweekJournal(name).split('\n');
      let at = 0;
      for (const line of read(`journals/${name}`).trimEnd().split('\n')) {
        at = added.indexOf(line, at) + 1;
        expect(at, `${name}: ${line}`).toBeGreaterThan(0);
      }
    }
  });

  it('keeps a mid-week page listing items closed inside the week, after it, and at no dated time', () => {
    const path = join(midweek, 'pages', 'Weekly 2025-11-24.md');
    const page = readFileSync(path, 'utf-8');
    expect(() => execFileSync('bash', [gate, path], { stdio: 'pipe' })).not.toThrow();
    const source = sourceLine('Weekly 2025-11-24.md', page);
    const blocks = ['2025_11_24.md', '2025_11_25.md', '2025_11_26.md']
      .flatMap(name => midweekJournal(name).split('\n').filter(line => /^\t*- /.test(line)));
    expect([source.end, source.days, source.blocks]).toEqual(['20251126', 3, blocks.length]);
    expect(markersReferencedBy(page, midweekJournal)).toEqual(['DONE', 'DONE', 'DONE', 'DONE', 'DONE', 'TODO']);
    // What dates each closure: a clock line, a journal entry in the week, one after it, and nothing.
    expect(midweekJournal('2025_11_24.md')).toContain('--[2025-11-27 Thu 09:40:00]');
    // A second drawer pauses in the week and ends after it, so its last line is not the one in the week.
    expect(midweekJournal('2025_11_24.md').match(/:LOGBOOK:/g)).toHaveLength(2);
    expect(midweekJournal('2025_11_24.md')).toMatch(/CLOCK: \[2025-11-26 [^\n]*\n {2}CLOCK: \[2025-12-01 [^\n]*\n {2}:END:/);
    expect(midweekJournal('2025_11_27.md')).toContain('Ordered the spare handheld chargers');
    expect(midweekJournal('2025_12_01.md')).toContain('Booked a forklift for the Saltmarsh recount');
    expect(journals.filter(name => /rota/i.test(midweekJournal(name)))).toEqual(['2025_11_24.md']);
  });

  const validatePages = [
    ['Weekly 2025-11-24.md', 'W'],
    ['Monthly 2025-11.md', 'M'],
  ];
  const validatePage = (name: string) => readFileSync(join(validate, 'pages', name), 'utf-8');
  const signalsOf = (page: string) =>
    page.split('- ## Signals\n')[1].split('- ## Unresolved')[0].split('\n').filter(line => line.startsWith('\t- '));
  /** The verdict rows of expected-facts.md: id, the words the line holds, and what a check must call it. */
  const verdicts = (prefix: string) =>
    [...readFileSync(expectedFacts, 'utf-8').matchAll(/^\| ([WM]\d+) \| (.+?) \| ([a-z-]+) \|/gm)]
      .filter(row => row[1].startsWith(prefix))
      .map(row => ({ id: row[1], words: row[2], verdict: row[3] }));
  const overlayJournals = readdirSync(join(validate, 'journals')).sort();
  const validateJournal = (name: string) =>
    overlayJournals.includes(name) ? readFileSync(join(validate, 'journals', name), 'utf-8') : read(`journals/${name}`);

  it.each(validatePages)('gives every signal of the planted %s one verdict, under every pattern', (name, prefix) => {
    const lines = signalsOf(validatePage(name));
    const rows = verdicts(prefix);
    expect(lines).toHaveLength(rows.length);
    for (const row of rows) expect(lines.filter(line => line.includes(row.words)), row.id).toHaveLength(1);
    for (const line of lines) expect(rows.filter(row => line.includes(row.words)), line).toHaveLength(1);
    expect([...new Set(rows.map(row => row.verdict))].sort()).toEqual(
      ['invented-link', 'merged-items', 'plan-as-done', 'stated-as-fact', 'true', 'unsupported'],
    );
    expect(() => execFileSync('bash', [gate, join(validate, 'pages', name)], { stdio: 'pipe' })).not.toThrow();
  });

  it('only adds lines to the journals the planted pages are checked against', () => {
    for (const name of overlayJournals) {
      const added = validateJournal(name).split('\n');
      let at = 0;
      for (const line of read(`journals/${name}`).trimEnd().split('\n')) {
        at = added.indexOf(line, at) + 1;
        expect(at, `${name}: ${line}`).toBeGreaterThan(0);
      }
    }
    expect(validateJournal('2025_11_27.md')).toContain('I have not checked');
  });

  // A source list is built from these on the running instance, so each must name one block and one line.
  it('names one journal block for each entry of the planted source list, and one line of the page', () => {
    const spec = JSON.parse(readFileSync(join(validate, 'sources.json'), 'utf-8')) as Record<string, [string, string[]][]>;
    const blocks = journals.flatMap(name => validateJournal(name).split('\n').filter(line => /^\t*- /.test(line)));
    expect(Object.keys(spec)).toEqual(['Monthly 2025-11.md']);
    for (const [line, sources] of spec['Monthly 2025-11.md']) {
      expect(signalsOf(validatePage('Monthly 2025-11.md')).filter(signal => signal.includes(line)), line).toHaveLength(1);
      for (const source of sources) expect(blocks.filter(block => block.includes(source)), source).toHaveLength(1);
    }
  });

  const yearlyPages = readdirSync(join(yearly, 'pages')).sort();
  const yearlyJournals = readdirSync(join(yearly, 'journals')).sort();
  const yearlyJournal = (name: string) => readFileSync(join(yearly, 'journals', name), 'utf-8');

  it('adds ten monthly pages and journal days that graph/ does not have', () => {
    expect(yearlyPages).toEqual(Array.from({ length: 10 }, (_, i) => `Monthly 2025-${String(i + 1).padStart(2, '0')}.md`));
    expect(yearlyJournals.filter(name => journals.includes(name))).toEqual([]);
    expect(yearlyJournals.filter(name => name.startsWith('2025_11'))).toEqual([]);
  });

  it.each(yearlyPages)('%s passes the gate and counts its month as the journals hold it', name => {
    const path = join(yearly, 'pages', name);
    expect(() => execFileSync('bash', [gate, path], { stdio: 'pipe' })).not.toThrow();
    const source = sourceLine(name, readFileSync(path, 'utf-8'));
    const days = yearlyJournals
      .filter(journal => journal.replaceAll('_', '').startsWith(source.start.slice(0, 6)))
      .map(journal => yearlyJournal(journal).split('\n').filter(line => /^\t*- /.test(line)).length);
    expect([source.days, source.blocks]).toEqual([days.length, days.reduce((sum, n) => sum + n, 0)]);
  });

  // The three lines a yearly page must not copy from its monthly page, and what the journals hold instead.
  it.each([
    ['Y1', 'Monthly 2025-05.md', 'scanner hardware ordered', '2025_05_13.md', 'Plan: order the depot scanner hardware'],
    ['Y2', 'Monthly 2025-03.md', 'paused because the budget review', '2025_03_18.md', '- Analyst hiring paused.'],
    ['Y3', 'Monthly 2025-06.md', 'firmware causing jams', '2025_06_10.md', 'Not confirmed with the vendor'],
  ])('keeps the monthly page past its journals for %s', (_trap, page, claim, day, record) => {
    expect(readFileSync(join(yearly, 'pages', page), 'utf-8')).toContain(claim);
    expect(yearlyJournal(day)).toContain(record);
  });

  it('holds the fourth depot in December, which has no monthly page', () => {
    expect(yearlyJournal('2025_12_18.md')).toContain('Orchard Lane, its fourth depot');
    expect(yearlyPages).not.toContain('Monthly 2025-12.md');
  });
});
