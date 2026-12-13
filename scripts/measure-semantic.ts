// Retrieval quality and costs of the semantic index (#790): recall@k and MRR for the literal `text`, vector-only and
// vector plus FTS5 fusion rankings, per embedding model, chunk-size target and breadcrumb setting, on the synthetic graph
// and on the committed fixture graph; and the first-index time, no-change pass time, store size, process memory and
// query latency of the shipped configuration, and the brute-force scan time as the index grows.
//
//   cargo build --release --locked --example semantic_eval     # the script builds it unless --no-build
//   npx tsx scripts/measure-semantic.ts [--models nomic-embed-text,qwen3-embedding:0.6b] [--endpoint http://127.0.0.1:11434]
//        [--targets 400,800,1600] [--breadcrumbs on,off] [--out-dir <dir>] [--no-prefix-ablation] [--skip-system] [--skip-scan]
//        [--fake 64]            (no endpoint: the deterministic fake embedder, which tests the path and measures nothing about a model)
//
// What it reads: the committed fixture graph (`tests/fixtures/graph`, as files) and the synthetic graph it generates
// (`scripts/lib/synthetic-graph.ts`, made up), with the eval cases in `tests/data/semantic-eval/`. It never reads
// `~/.logseq-mcp/config.json`, never contacts LogSeq (the harness serves the synthetic graph from a mock on a free local
// port) and refuses an endpoint that is not on this machine. It prints aggregates only: no page names, no query text.
// Each model's documented query and document prefixes are applied (`PREFIXES`), and a no-prefix run is added for contrast.
import { spawnSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { REPO_ROOT } from './lib/parity-cases.js';
import { corpusDigest, countBlocks, EVAL_DIR, type NeedleFile, readFixtureCorpus, readJson } from './lib/semantic-corpus.js';
import { DEFAULT_OPTIONS, generateGraph } from './lib/synthetic-graph.js';

const USAGE =
  'usage: npx tsx scripts/measure-semantic.ts [--models a,b] [--endpoint <url>] [--targets 400,800,1600] [--breadcrumbs on,off] ' +
  '[--out-dir <dir>] [--no-prefix-ablation] [--skip-system] [--skip-scan] [--scan-sizes <n,n>] [--no-build] [--fake <dimension>]';

/** What each model documents for its queries and its documents. The first two are the prefixes the model was trained with. */
export interface Prefixes {
  queryPrefix: string;
  documentPrefix: string;
}

export const PREFIXES: Record<string, Prefixes> = {
  'nomic-embed-text': { queryPrefix: 'search_query: ', documentPrefix: 'search_document: ' },
  'embeddinggemma-2:270m': { queryPrefix: 'task: search result | query: ', documentPrefix: 'title: none | text: ' },
  'embeddinggemma:300m': { queryPrefix: 'task: search result | query: ', documentPrefix: 'title: none | text: ' },
  'qwen3-embedding:0.6b': {
    queryPrefix: 'Instruct: Given a web search query, retrieve relevant passages that answer the query\nQuery: ',
    documentPrefix: ''
  }
};

export interface Options {
  endpoint: string;
  models: string[] | null;
  targets: number[];
  breadcrumbs: boolean[];
  outDir: string;
  prefixAblation: boolean;
  system: boolean;
  scan: boolean;
  scanSizes: string;
  build: boolean;
  fake: number | null;
}

/** Plain http to this machine only: the endpoint is sent the text of the graph. */
export function loopbackEndpoint(endpoint: string): string {
  const url = new URL(endpoint);
  const host = url.hostname.replace(/^\[|\]$/g, '');
  if (url.protocol !== 'http:' || !['localhost', '127.0.0.1', '::1'].includes(host)) {
    throw new Error('--endpoint must be plain http on this machine (localhost, 127.0.0.1 or [::1])');
  }
  return endpoint.replace(/\/+$/, '');
}

export function parseOptions(argv: string[]): Options {
  const options: Options = {
    endpoint: 'http://127.0.0.1:11434',
    models: null,
    targets: [400, 800, 1600],
    breadcrumbs: [true, false],
    outDir: join(tmpdir(), 'logseq-mcp-semantic-eval'),
    prefixAblation: true,
    system: true,
    scan: true,
    scanSizes: '5000,20000,50000,100000,250000',
    build: true,
    fake: null
  };
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    const value = (): string => {
      i += 1;
      const next = argv[i];
      if (next === undefined) throw new Error(`${flag} needs a value\n${USAGE}`);
      return next;
    };
    if (flag === '--models') options.models = value().split(',').filter(Boolean);
    else if (flag === '--endpoint') options.endpoint = value();
    else if (flag === '--targets') options.targets = value().split(',').map(Number);
    else if (flag === '--breadcrumbs') options.breadcrumbs = value().split(',').map((v) => v === 'on');
    else if (flag === '--out-dir') options.outDir = resolve(value());
    else if (flag === '--no-prefix-ablation') options.prefixAblation = false;
    else if (flag === '--skip-system') options.system = false;
    else if (flag === '--skip-scan') options.scan = false;
    else if (flag === '--scan-sizes') options.scanSizes = value();
    else if (flag === '--no-build') options.build = false;
    else if (flag === '--fake') options.fake = Number(value());
    else throw new Error(`unknown argument ${flag}\n${USAGE}`);
  }
  if (options.targets.some((t) => !Number.isInteger(t) || t < 100 || t > 1600)) throw new Error(`--targets are whole numbers from 100 to 1600\n${USAGE}`);
  if (options.fake !== null && (!Number.isInteger(options.fake) || options.fake < 1)) throw new Error(`--fake is a dimension\n${USAGE}`);
  options.endpoint = loopbackEndpoint(options.endpoint);
  return options;
}

// ---- running the harness ----

function harnessPath(): string {
  const target = process.env.CARGO_TARGET_DIR ?? join(REPO_ROOT, 'target');
  return join(target, 'release', 'examples', 'semantic_eval');
}

function build(): void {
  const result = spawnSync('cargo', ['build', '--release', '--locked', '--example', 'semantic_eval'], { cwd: REPO_ROOT, stdio: ['ignore', 'inherit', 'inherit'] });
  if (result.status !== 0) throw new Error('cargo build --example semantic_eval failed');
}

function harness(args: string[]): void {
  const result = spawnSync(harnessPath(), args, { cwd: REPO_ROOT, stdio: ['ignore', 'inherit', 'inherit'] });
  if (result.status !== 0) throw new Error(`semantic_eval ${args[0]} failed`);
}

async function installedModels(endpoint: string): Promise<string[]> {
  const response = await fetch(`${endpoint}/api/tags`);
  if (!response.ok) throw new Error(`the endpoint answered ${response.status} to /api/tags`);
  const body = (await response.json()) as { models?: { name: string }[] };
  return (body.models ?? []).map((model) => model.name);
}

// ---- the report ----

interface Metrics {
  n: number;
  recall1: number;
  recall5: number;
  recall10: number;
  mrr: number;
  pageRecall5?: number;
  targetAboveDistractors?: number;
}

interface Report {
  all: Metrics;
  byKind: Record<string, Metrics>;
}

interface ConfigResult {
  target: number;
  breadcrumb: boolean;
  chunks: number;
  avgChunkChars: number;
  storeBytes: number;
  scanMsP50: number;
  ftsMsP50: number;
  vector: Report;
  keywordsOnly: Report;
  fusion: Report;
  fusionVectorWeight2: Report;
  fusionKeywordsTop3: Report;
  fusionEveryWord: Report;
}

interface SetResult {
  pages: number;
  blocks: number;
  cases: number;
  literal: Report;
  configs: ConfigResult[];
}

interface ModelResult {
  model: string;
  label: string;
  dimension: number;
  sets: Record<string, SetResult>;
}

const f = (x: number | undefined): string => (x === undefined ? '-' : x.toFixed(2));

export function metricsCells(m: Metrics): string {
  return `${f(m.recall1)} ${f(m.recall5)} ${f(m.recall10)} ${f(m.mrr)}`;
}

/** The sweep as text: one block per graph, rows by model and configuration. Aggregates only. */
export function formatSweep(results: ModelResult[]): string {
  const lines: string[] = [];
  const names = [...new Set(results.flatMap((r) => Object.keys(r.sets)))];
  for (const name of names) {
    const first = results.find((r) => r.sets[name])?.sets[name];
    if (!first) continue;
    lines.push(`\n== ${name}: ${first.pages} pages, ${first.blocks} blocks, ${first.cases} cases ==`);
    lines.push(`literal text:  r@1 r@5 r@10 mrr  ${metricsCells(first.literal.all)}`);
    lines.push('model (prefixes)                 target crumb chunks | vector r@1 r@5 r@10 mrr | every-word fusion (ships) r@1 r@5 r@10 mrr | any-word fusion r@1 r@5 r@10 mrr | fts-only r@5 mrr');
    for (const result of results) {
      const set = result.sets[name];
      if (!set) continue;
      for (const c of set.configs) {
        lines.push(
          `${result.label.padEnd(32)} ${String(c.target).padStart(6)} ${(c.breadcrumb ? 'on' : 'off').padStart(5)} ${String(c.chunks).padStart(6)} | ` +
            `${metricsCells(c.vector.all)} | ${metricsCells(c.fusionEveryWord.all)} | ${metricsCells(c.fusion.all)} | ${f(c.keywordsOnly.all.recall5)} ${f(c.keywordsOnly.all.mrr)}`
        );
      }
    }
  }
  return lines.join('\n');
}

/** Recall@5 and MRR by kind of case for each model at one configuration. */
export function formatByKind(results: ModelResult[], setName: string, target: number, breadcrumb: boolean): string {
  const lines = [`\n== by kind of case, ${setName}, target ${target}, breadcrumb ${breadcrumb ? 'on' : 'off'} (r@5 mrr) ==`];
  for (const result of results) {
    const config = result.sets[setName]?.configs.find((c) => c.target === target && c.breadcrumb === breadcrumb);
    if (!config) continue;
    const row = (label: string, report: Report): string =>
      Object.keys(report.byKind)
        .sort()
        .map((kind) => `${kind} ${f(report.byKind[kind].recall5)} ${f(report.byKind[kind].mrr)}`)
        .join(' | ') + `  [${label}]`;
    lines.push(`${result.label.padEnd(32)} ${row('vector', config.vector)}`);
    lines.push(`${''.padEnd(32)} ${row('every-word fusion', config.fusionEveryWord)}`);
    lines.push(`${''.padEnd(32)} ${row('any-word fusion', config.fusion)}`);
  }
  const first = results.find((r) => r.sets[setName])?.sets[setName];
  if (first) {
    lines.push(`${'literal text'.padEnd(32)} ${Object.keys(first.literal.byKind).sort().map((k) => `${k} ${f(first.literal.byKind[k].recall5)} ${f(first.literal.byKind[k].mrr)}`).join(' | ')}`);
  }
  return lines.join('\n');
}

// ---- main ----

async function main(argv: string[]): Promise<void> {
  const options = parseOptions(argv);
  mkdirSync(options.outDir, { recursive: true });

  // The graphs, as files for the harness.
  const needles = readJson<NeedleFile>(join(REPO_ROOT, EVAL_DIR, 'synthetic-needles.json'));
  const synthetic = generateGraph(needles, DEFAULT_OPTIONS);
  const fixture = readFixtureCorpus(join(REPO_ROOT, 'tests', 'fixtures', 'graph'));
  const syntheticPath = join(options.outDir, 'synthetic-graph.json');
  const fixturePath = join(options.outDir, 'fixture-graph.json');
  writeFileSync(syntheticPath, JSON.stringify(synthetic));
  writeFileSync(fixturePath, JSON.stringify(fixture));
  const syntheticCases = join(REPO_ROOT, EVAL_DIR, 'synthetic-cases.json');
  const fixtureCases = join(REPO_ROOT, EVAL_DIR, 'fixture-cases.json');
  process.stdout.write(
    `synthetic graph ${synthetic.pages.length} pages, ${countBlocks(synthetic)} blocks (digest ${corpusDigest(synthetic)}); fixture graph ${fixture.pages.length} pages, ${countBlocks(fixture)} blocks\n`
  );

  if (options.build) build();

  let models: string[];
  if (options.fake !== null) models = ['fake'];
  else if (options.models) models = options.models;
  else {
    const installed = await installedModels(options.endpoint);
    models = Object.keys(PREFIXES).filter((name) => installed.some((have) => have === name || have === `${name}:latest`));
    if (models.length === 0) throw new Error('none of the candidate embedding models is installed; pass --models');
  }
  process.stdout.write(`models: ${models.join(', ')}; targets ${options.targets.join('/')}; breadcrumb ${options.breadcrumbs.map((b) => (b ? 'on' : 'off')).join('/')}\n`);

  const cacheDir = join(options.outDir, 'vector-cache');
  const sets = ['--set', `fixture=${fixturePath}:${fixtureCases}`, '--set', `synthetic=${syntheticPath}:${syntheticCases}`];
  const targets = options.targets.join(',');
  const crumbs = options.breadcrumbs.map((b) => (b ? 'on' : 'off')).join(',');
  const results: ModelResult[] = [];
  const systems: unknown[] = [];

  for (const model of models) {
    const prefixes = PREFIXES[model] ?? { queryPrefix: '', documentPrefix: '' };
    const variants: { label: string; prefixes: Prefixes; sweep: boolean }[] = [{ label: `${model} (prefixes)`, prefixes, sweep: true }];
    if (options.prefixAblation && (prefixes.queryPrefix || prefixes.documentPrefix)) {
      variants.push({ label: `${model} (no prefixes)`, prefixes: { queryPrefix: '', documentPrefix: '' }, sweep: true });
    }
    for (const variant of variants) {
      const out = join(options.outDir, `sweep-${model.replace(/[^a-z0-9]/gi, '_')}-${variant === variants[0] ? 'p' : 'n'}.json`);
      const modelArgs =
        options.fake !== null
          ? ['--fake', String(options.fake)]
          : ['--model', model, '--endpoint', options.endpoint, '--cache-dir', cacheDir];
      harness([
        'sweep',
        ...sets,
        ...modelArgs,
        '--query-prefix',
        variant.prefixes.queryPrefix,
        '--document-prefix',
        variant.prefixes.documentPrefix,
        // The ablation only needs the shipped configuration
        '--targets',
        variant === variants[0] ? targets : '800',
        '--breadcrumbs',
        variant === variants[0] ? crumbs : 'on',
        '--out',
        out
      ]);
      const parsed = JSON.parse(readFileSync(out, 'utf8')) as ModelResult;
      parsed.label = variant.label;
      results.push(parsed);
    }
    if (options.system) {
      const out = join(options.outDir, `system-${model.replace(/[^a-z0-9]/gi, '_')}.json`);
      const modelArgs = options.fake !== null ? ['--fake', String(options.fake)] : ['--model', model, '--endpoint', options.endpoint];
      harness(['system', '--corpus', syntheticPath, '--cases', syntheticCases, ...modelArgs, '--query-prefix', prefixes.queryPrefix, '--document-prefix', prefixes.documentPrefix, '--out', out]);
      systems.push({ model, ...(JSON.parse(readFileSync(out, 'utf8')) as object) });
    }
  }

  let scan: unknown = null;
  if (options.scan) {
    const out = join(options.outDir, 'scan.json');
    harness(['scan', '--sizes', options.scanSizes, '--dimension', '768', '--out', out]);
    scan = JSON.parse(readFileSync(out, 'utf8'));
  }

  process.stdout.write(formatSweep(results) + '\n');
  process.stdout.write(formatByKind(results, 'synthetic', 800, true) + '\n');
  if (systems.length > 0) process.stdout.write(`\n== system costs of the shipped configuration (synthetic graph) ==\n${JSON.stringify(systems, null, 1)}\n`);
  if (scan) process.stdout.write(`\n== brute-force scan as the index grows ==\n${JSON.stringify(scan)}\n`);
  const combined = join(options.outDir, 'semantic-results.json');
  writeFileSync(combined, JSON.stringify({ results, systems, scan }, null, 1));
  process.stdout.write(`\nfull results (aggregates only): ${combined}\n`);
}

if (process.argv[1] && /measure-semantic\.ts$/.test(process.argv[1])) {
  main(process.argv.slice(2)).catch((error: unknown) => {
    process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
    process.exit(1);
  });
}
