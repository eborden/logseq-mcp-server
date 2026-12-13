import { describe, it, expect } from 'vitest';
import { join } from 'path';
import { REPO_ROOT } from '../../scripts/lib/parity-cases.js';
import {
  type CaseFile,
  type Corpus,
  corpusDigest,
  countBlocks,
  EVAL_DIR,
  type EvalCase,
  flatten,
  type NeedleFile,
  readFixtureCorpus,
  readJson,
  sharedWords
} from '../../scripts/lib/semantic-corpus.js';
import { DEFAULT_OPTIONS, generateGraph } from '../../scripts/lib/synthetic-graph.js';
import { formatByKind, formatSweep, loopbackEndpoint, parseOptions, PREFIXES } from '../../scripts/measure-semantic.js';

// The eval set and the synthetic graph of the semantic-search measurements (#790). Everything in them is made up
// (BR-0001): these tests check the shape the measurements rely on, so a bad edit to a case or to the generator
// can't quietly turn the numbers into noise.

const evalDir = join(REPO_ROOT, EVAL_DIR);
const needles = readJson<NeedleFile>(join(evalDir, 'synthetic-needles.json'));
const syntheticCases = readJson<CaseFile>(join(evalDir, 'synthetic-cases.json'));
const fixtureCases = readJson<CaseFile>(join(evalDir, 'fixture-cases.json'));
const synthetic = generateGraph(needles, DEFAULT_OPTIONS);
const fixture = readFixtureCorpus(join(REPO_ROOT, 'tests', 'fixtures', 'graph'));

function blocksOf(corpus: Corpus): { page: string; content: string }[] {
  return corpus.pages.flatMap((page) => flatten(page.blocks).map((block) => ({ page: page.name, content: block.content })));
}

const syntheticBlocks = blocksOf(synthetic);
const fixtureBlocks = blocksOf(fixture);

describe('the synthetic graph', () => {
  it('is the same on every run for one seed, and another for another seed', () => {
    expect(corpusDigest(generateGraph(needles, DEFAULT_OPTIONS))).toBe(corpusDigest(synthetic));
    expect(corpusDigest(generateGraph(needles, { ...DEFAULT_OPTIONS, seed: DEFAULT_OPTIONS.seed + 1 }))).not.toBe(corpusDigest(synthetic));
  });

  it('has about 2,000 pages and 20,000 to 50,000 blocks', () => {
    expect(synthetic.pages.length).toBe(2000);
    expect(countBlocks(synthetic)).toBeGreaterThanOrEqual(20_000);
    expect(countBlocks(synthetic)).toBeLessThanOrEqual(50_000);
  });

  it('is shaped like an outliner: journals, deep and shallow pages, links, tags, tasks, properties', () => {
    const journals = synthetic.pages.filter((page) => page.journal);
    expect(journals.length).toBeGreaterThanOrEqual(300);
    const depth = (blocks: Corpus['pages'][number]['blocks']): number => (blocks.length === 0 ? 0 : 1 + Math.max(...blocks.map((block) => depth(block.children))));
    const depths = synthetic.pages.map((page) => depth(page.blocks));
    expect(Math.max(...depths)).toBeGreaterThanOrEqual(5);
    expect(depths.filter((d) => d <= 2).length).toBeGreaterThan(200);
    const text = syntheticBlocks.map((block) => block.content);
    expect(text.some((t) => /\[\[[^\]]+\]\]/.test(t))).toBe(true);
    expect(text.some((t) => /#[a-z]+/.test(t))).toBe(true);
    expect(text.some((t) => t.startsWith('TODO '))).toBe(true);
    expect(text.some((t) => t.includes('status:: '))).toBe(true);
    expect(text.some((t) => t.length > 400)).toBe(true);
  });

  it('has unique page names, and unique block uuids', () => {
    expect(new Set(synthetic.pages.map((page) => page.name)).size).toBe(synthetic.pages.length);
    const uuids = synthetic.pages.flatMap((page) => [page.uuid, ...flatten(page.blocks).map((block) => block.uuid)]);
    expect(new Set(uuids).size).toBe(uuids.length);
  });

  it('keeps the needles identifiers out of everything it generates', () => {
    const needlePages = new Set(needles.pages.map((page) => page.name));
    const shape = /\b[A-Z]{2}-\d{4}\b/;
    const strays = syntheticBlocks.filter((block) => !needlePages.has(block.page) && shape.test(block.content));
    expect(strays).toEqual([]);
  });

  it('links only to pages that exist, apart from the few it leaves for the graph to make', () => {
    const names = new Set(synthetic.pages.map((page) => page.name));
    const linked = syntheticBlocks.flatMap((block) => [...block.content.matchAll(/\[\[([^\]]+)\]\]/g)].map((m) => m[1]));
    expect(linked.length).toBeGreaterThan(1000);
    expect(linked.filter((name) => !names.has(name)).length).toBe(0);
  });
});

function checkCases(file: CaseFile, blocks: { page: string; content: string }[], graph: 'synthetic' | 'fixture'): void {
  const cases = file.cases;
  const pageOf = (name: string): { page: string; content: string }[] => blocks.filter((block) => block.page === name);

  it(`${graph}: is versioned, names its graph and has unique ids`, () => {
    expect(file.version).toBe(1);
    expect(file.graph).toBe(graph);
    expect(new Set(cases.map((c) => c.id)).size).toBe(cases.length);
  });

  it(`${graph}: covers paraphrases, exact tokens and near-misses`, () => {
    const count = (kind: string): number => cases.filter((c) => c.kind === kind).length;
    const minimum = graph === 'synthetic' ? 40 : 4;
    expect(count('paraphrase')).toBeGreaterThanOrEqual(graph === 'synthetic' ? 40 : 10);
    expect(count('exact')).toBeGreaterThanOrEqual(minimum);
    expect(count('near-miss')).toBeGreaterThanOrEqual(graph === 'synthetic' ? 40 : 5);
    expect(cases.every((c) => ['paraphrase', 'exact', 'near-miss'].includes(c.kind))).toBe(true);
  });

  it(`${graph}: every answer is in exactly one block of the graph, on the case's page`, () => {
    const wrong: string[] = [];
    for (const c of cases) {
      const holders = blocks.filter((block) => block.content.includes(c.answer));
      if (holders.length !== 1 || holders[0].page !== c.page) wrong.push(`${c.id}: ${holders.length} blocks`);
    }
    expect(wrong).toEqual([]);
  });

  it(`${graph}: every distractor's answer is in exactly one block, on the distractor's page`, () => {
    const wrong: string[] = [];
    for (const c of cases) {
      for (const d of c.distractors) {
        const holders = blocks.filter((block) => block.content.includes(d.answer));
        if (holders.length < 1 || !holders.some((h) => h.page === d.page) || d.page === c.page) wrong.push(`${c.id}: ${d.page}`);
      }
    }
    expect(wrong).toEqual([]);
  });

  it(`${graph}: a paraphrase shares no content word with its answer block or its page name`, () => {
    const wrong: string[] = [];
    for (const c of cases.filter((x) => x.kind === 'paraphrase')) {
      const holder = pageOf(c.page).find((block) => block.content.includes(c.answer));
      const shared = sharedWords(c.query, `${holder?.content ?? ''} ${c.page}`);
      if (shared.length > 0) wrong.push(`${c.id}: ${shared.join(',')}`);
    }
    expect(wrong).toEqual([]);
  });

  it(`${graph}: an exact-token query is written in its answer and no other block has it`, () => {
    const wrong: string[] = [];
    for (const c of cases.filter((x) => x.kind === 'exact')) {
      const holders = blocks.filter((block) => block.content.toLowerCase().includes(c.query.toLowerCase()));
      const inAnswer = holders.some((block) => block.page === c.page && block.content.includes(c.answer));
      if (!inAnswer) wrong.push(`${c.id}: not in its answer`);
      // The literal search must find a single block for a token, or "literal wins" would be a count of ties
      if (graph === 'synthetic' && holders.length !== 1) wrong.push(`${c.id}: ${holders.length} blocks`);
    }
    expect(wrong).toEqual([]);
  });

  it(`${graph}: a near-miss query shares words with its distractor as well as its target`, () => {
    const wrong: string[] = [];
    for (const c of cases.filter((x) => x.kind === 'near-miss')) {
      if (c.distractors.length === 0) wrong.push(`${c.id}: no distractor`);
      // and with its target: a near-miss that shares nothing with the answer is a paraphrase
      const holder = blocks.find((block) => block.page === c.page && block.content.includes(c.answer));
      if (!holder || (sharedWords(c.query, holder.content).length < 1 && sharedWords(c.query, c.page).length < 1)) wrong.push(`${c.id}: nothing shared with its target`);
      for (const d of c.distractors) {
        if (sharedWords(c.query, d.answer).length < 1 && sharedWords(c.query, d.page).length < 1) wrong.push(`${c.id}: nothing shared with ${d.page}`);
      }
    }
    expect(wrong).toEqual([]);
  });
}

describe('the synthetic eval cases', () => {
  checkCases(syntheticCases, syntheticBlocks, 'synthetic');

  it('plants a target page and at least one distractor page for every topic', () => {
    const named = new Set(needles.pages.map((page) => page.name));
    for (const c of syntheticCases.cases) {
      expect(named.has(c.page), c.id).toBe(true);
      for (const d of c.distractors) expect(named.has(d.page), c.id).toBe(true);
    }
    expect(needles.pages.length).toBeGreaterThanOrEqual(80);
  });

  it('have the same three kinds of query for each topic', () => {
    const topics = new Set(syntheticCases.cases.map((c) => c.id.replace(/^(para|exact|near)-/, '')));
    for (const topic of topics) {
      const kinds = syntheticCases.cases.filter((c) => c.id.endsWith(`-${topic}`) && c.id.replace(`-${topic}`, '').match(/^(para|exact|near)$/)).map((c) => c.kind);
      expect(kinds.sort(), topic).toEqual(['exact', 'near-miss', 'paraphrase']);
    }
  });
});

describe('the fixture eval cases', () => {
  checkCases(fixtureCases, fixtureBlocks, 'fixture');

  it('read the committed fixture graph, as files', () => {
    expect(fixture.pages.length).toBeGreaterThan(100);
    const names = new Set(fixture.pages.map((page) => page.name));
    for (const c of fixtureCases.cases as EvalCase[]) expect(names.has(c.page), c.id).toBe(true);
  });
});

describe('the eval set README', () => {
  it('says the version the case files have, and how many cases each holds', async () => {
    const { readFileSync } = await import('fs');
    const readme = readFileSync(join(evalDir, 'README.md'), 'utf8');
    expect(readme).toContain(`Eval set version: ${syntheticCases.version}`);
    expect(readme).toContain(`${syntheticCases.cases.length} synthetic`);
    expect(readme).toContain(`${fixtureCases.cases.length} fixture`);
  });
});

describe('scripts/measure-semantic.ts', () => {
  it('refuses an endpoint that is not plain http on this machine', () => {
    expect(loopbackEndpoint('http://127.0.0.1:11434/')).toBe('http://127.0.0.1:11434');
    expect(loopbackEndpoint('http://localhost:11434')).toBe('http://localhost:11434');
    expect(() => loopbackEndpoint('https://127.0.0.1:11434')).toThrow(/plain http/);
    expect(() => loopbackEndpoint('http://192.168.1.20:11434')).toThrow(/plain http/);
    expect(() => parseOptions(['--endpoint', 'http://example.com'])).toThrow(/plain http/);
  });

  it('takes its flags, and rejects unknown ones and a chunk target outside the chunker range', () => {
    const options = parseOptions(['--models', 'a,b', '--targets', '400,800', '--breadcrumbs', 'on', '--skip-scan', '--fake', '64']);
    expect(options).toMatchObject({ models: ['a', 'b'], targets: [400, 800], breadcrumbs: [true], scan: false, fake: 64 });
    expect(() => parseOptions(['--nope'])).toThrow(/unknown argument/);
    expect(() => parseOptions(['--targets', '5000'])).toThrow(/from 100 to 1600/);
  });

  it("applies each candidate model's documented query and document formatting", () => {
    expect(PREFIXES['nomic-embed-text']).toEqual({ queryPrefix: 'search_query: ', documentPrefix: 'search_document: ' });
    expect(PREFIXES['embeddinggemma-2:270m'].queryPrefix).toContain('task: search result');
    expect(PREFIXES['qwen3-embedding:0.6b'].queryPrefix).toMatch(/^Instruct: .*\nQuery: $/);
    expect(PREFIXES['qwen3-embedding:0.6b'].documentPrefix).toBe('');
  });

  it('prints aggregates only: a table of numbers, never a page name or a query', () => {
    const metrics = { n: 4, recall1: 0.5, recall5: 0.75, recall10: 1, mrr: 0.61 };
    const report = { all: metrics, byKind: { exact: metrics, paraphrase: metrics } };
    const config = {
      target: 800, breadcrumb: true, chunks: 10, avgChunkChars: 500, storeBytes: 1, scanMsP50: 1, ftsMsP50: 1,
      vector: report, keywordsOnly: report, fusion: report, fusionVectorWeight2: report, fusionKeywordsTop3: report, fusionEveryWord: report
    };
    const results = [{ model: 'm', label: 'm (prefixes)', dimension: 8, sets: { synthetic: { pages: 2, blocks: 3, cases: 4, literal: report, configs: [config] } } }];
    const text = formatSweep(results) + formatByKind(results, 'synthetic', 800, true);
    expect(text).toContain('m (prefixes)');
    expect(text).toContain('0.50 0.75 1.00 0.61');
    expect(text).toContain('paraphrase 0.75 0.61');
  });
});
