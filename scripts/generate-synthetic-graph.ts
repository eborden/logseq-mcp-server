// Writes the synthetic graph of the semantic-search measurements (#790) as JSON, for `examples/semantic_eval`.
//
//   npx tsx scripts/generate-synthetic-graph.ts --out /tmp/synthetic-graph.json [--seed 790] [--pages 2000]
//
// Made up end to end (BR-0001): word pools in `scripts/lib/synthetic-graph.ts` and the hand-written needle pages in
// `tests/data/semantic-eval/synthetic-needles.json`. The same seed gives the same file. Prints the size, never content.
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { REPO_ROOT } from './lib/parity-cases.js';
import { corpusDigest, countBlocks, EVAL_DIR, type NeedleFile, readJson } from './lib/semantic-corpus.js';
import { DEFAULT_OPTIONS, generateGraph, type GraphOptions } from './lib/synthetic-graph.js';

const USAGE = 'usage: npx tsx scripts/generate-synthetic-graph.ts --out <file.json> [--seed <n>] [--pages <n>]';

function main(argv: string[]): void {
  const options: GraphOptions = { ...DEFAULT_OPTIONS };
  let out: string | undefined;
  for (let i = 0; i < argv.length; i += 2) {
    const value = argv[i + 1];
    if (value === undefined) throw new Error(`${argv[i]} needs a value\n${USAGE}`);
    if (argv[i] === '--out') out = resolve(value);
    else if (argv[i] === '--seed') options.seed = Number(value);
    else if (argv[i] === '--pages') options.pages = Number(value);
    else throw new Error(`unknown argument ${argv[i]}\n${USAGE}`);
  }
  if (!out) throw new Error(USAGE);
  const needles = readJson<NeedleFile>(resolve(REPO_ROOT, EVAL_DIR, 'synthetic-needles.json'));
  const corpus = generateGraph(needles, options);
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, JSON.stringify(corpus));
  process.stderr.write(`wrote ${corpus.pages.length} pages, ${countBlocks(corpus)} blocks, digest ${corpusDigest(corpus)}\n`);
}

main(process.argv.slice(2));
