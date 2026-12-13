// The graph shape and the eval cases of the semantic-search measurements (#790), shared by the generator, the
// fixture reader, the measure script and the guard tests. Everything here is made up (BR-0001): the committed
// fixture graph, and the synthetic graph the generator writes. Nothing here reads LogSeq or a personal graph.
import { readdirSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join } from 'node:path';

/** A block with its children, in page order. `content` is the text as LogSeq stores it. */
export interface CorpusBlock {
  uuid: string;
  content: string;
  children: CorpusBlock[];
}

export interface CorpusPage {
  uuid: string;
  name: string;
  journal: boolean;
  blocks: CorpusBlock[];
}

/** What the Rust harness (`examples/semantic_eval`) reads: a graph as pages of block trees. */
export interface Corpus {
  version: 1;
  name: string;
  pages: CorpusPage[];
}

export type CaseKind = 'paraphrase' | 'exact' | 'near-miss';

/** A page and the snippet of the block that stands for the wrong answer, for the near-miss pair check. */
export interface Distractor {
  page: string;
  answer: string;
}

/**
 * One query and where the answer is. A result counts as a hit when the chunk it comes from (its text, without the
 * breadcrumb line) contains `answer` and sits on page `page`. `answer` is a piece of one block that no other block
 * of the graph repeats; a guard test checks that against the graph.
 */
export interface EvalCase {
  id: string;
  kind: CaseKind;
  query: string;
  page: string;
  answer: string;
  distractors: Distractor[];
}

export interface CaseFile {
  version: number;
  graph: 'synthetic' | 'fixture';
  cases: EvalCase[];
}

export interface NeedleBlock {
  content: string;
  children: NeedleBlock[];
}

export interface NeedlePage {
  name: string;
  journal: boolean;
  blocks: NeedleBlock[];
}

/** The pages planted in the synthetic graph by hand: each topic has a target page and near-miss distractor pages. */
export interface NeedleFile {
  version: number;
  note: string;
  pages: NeedlePage[];
}

export const EVAL_DIR = 'tests/data/semantic-eval';

export function readJson<T>(path: string): T {
  return JSON.parse(readFileSync(path, 'utf8')) as T;
}

/** A uuid that is the same on every run: `<8 hex of the page>-0000-4000-8000-<12 hex of the block>`. */
export function uuidOf(pageIndex: number, blockIndex: number): string {
  return `${pageIndex.toString(16).padStart(8, '0')}-0000-4000-8000-${blockIndex.toString(16).padStart(12, '0')}`;
}

/** Every block of a page in document order, children after their parent. */
export function flatten(blocks: readonly CorpusBlock[]): CorpusBlock[] {
  const out: CorpusBlock[] = [];
  const stack = [...blocks].reverse();
  while (stack.length > 0) {
    const block = stack.pop() as CorpusBlock;
    out.push(block);
    for (let i = block.children.length - 1; i >= 0; i -= 1) stack.push(block.children[i]);
  }
  return out;
}

export function countBlocks(corpus: Corpus): number {
  return corpus.pages.reduce((sum, page) => sum + flatten(page.blocks).length, 0);
}

export function corpusDigest(corpus: Corpus): string {
  return createHash('sha256').update(JSON.stringify(corpus)).digest('hex').slice(0, 16);
}

// ---- the committed fixture graph, read as a corpus ----

/** LogSeq's file name to page name: `___` is the namespace separator, `%2F` a slash. */
export function pageNameOfFile(file: string): string {
  return file.replace(/\.md$/, '').replace(/___/g, '/').replace(/%2F/gi, '/');
}

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

function ordinal(day: number): string {
  const tens = day % 100;
  if (tens >= 11 && tens <= 13) return `${day}th`;
  return `${day}${['th', 'st', 'nd', 'rd'][day % 10] ?? 'th'}`;
}

/** `2025_01_06.md` to `Jan 6th, 2025`, the title LogSeq gives a journal page. */
export function journalTitle(file: string): string {
  const match = /^(\d{4})_(\d{2})_(\d{2})\.md$/.exec(file);
  if (!match) throw new Error(`not a journal file name: ${file}`);
  return `${MONTHS[Number(match[2]) - 1]} ${ordinal(Number(match[3]))}, ${match[1]}`;
}

/**
 * The blocks of a LogSeq markdown file: a line that starts with `- ` after tabs opens a block at that depth; a
 * line that doesn't continues the block above. Page properties (`key:: value` lines before the first `- `) are the
 * page's first block, as LogSeq makes them. Good enough for the committed fixture, whose files are plain.
 */
export function parseMarkdownBlocks(text: string, uuid: (n: number) => string): CorpusBlock[] {
  const roots: CorpusBlock[] = [];
  const stack: { depth: number; block: CorpusBlock }[] = [];
  let n = 0;
  let properties: string[] = [];
  let current: CorpusBlock | null = null;
  for (const raw of text.replace(/\r\n/g, '\n').split('\n')) {
    const opens = /^(\t*)- ?(.*)$/.exec(raw);
    if (opens) {
      const depth = opens[1].length;
      const block: CorpusBlock = { uuid: uuid(n), content: opens[2], children: [] };
      n += 1;
      while (stack.length > 0 && stack[stack.length - 1].depth >= depth) stack.pop();
      if (stack.length > 0) stack[stack.length - 1].block.children.push(block);
      else roots.push(block);
      stack.push({ depth, block });
      current = block;
    } else if (current === null) {
      if (raw.trim() !== '') properties.push(raw.trim());
    } else if (raw.trim() !== '') {
      current.content += `\n${raw.replace(/^\t*  ?/, '')}`;
    }
  }
  if (properties.length > 0) {
    roots.unshift({ uuid: uuid(n), content: properties.join('\n'), children: [] });
    properties = [];
  }
  return roots;
}

/** The committed fixture graph (`tests/fixtures/graph`) as a corpus. */
export function readFixtureCorpus(root: string): Corpus {
  const pages: CorpusPage[] = [];
  const read = (dir: string, journal: boolean): void => {
    for (const file of readdirSync(join(root, dir)).filter((name) => name.endsWith('.md')).sort()) {
      const index = pages.length;
      const name = journal ? journalTitle(file) : pageNameOfFile(file);
      const text = readFileSync(join(root, dir, file), 'utf8');
      pages.push({ uuid: uuidOf(index + 1, 0), name, journal, blocks: parseMarkdownBlocks(text, (n) => uuidOf(index + 1, n + 1)) });
    }
  };
  read('pages', false);
  read('journals', true);
  return { version: 1, name: 'fixture', pages };
}

// ---- words, for the guard that a paraphrase shares none with its target ----

const STOP = new Set(
  ('a an and are as at be but by can did do does for from had has have how i in is it its me my of on or our so than that the their then there ' +
    'these they this to up was we were what when where which who whom why will with would you your about after again all also any been before being ' +
    'both could each few get got him her his into just more most much new not now off once only other out over own same she should some such too ' +
    'under until very while whose yet one two three four five six seven eight nine ten').split(' ')
);

/** The content words of a text: lowercase letters and digits, three or more of them, minus the common little words. */
export function contentWords(text: string): string[] {
  return text
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter((word) => word.length >= 3 && !STOP.has(word));
}

/** Two words are the same word when they are equal or one is the start of the other (four letters or more). */
export function sameWord(a: string, b: string): boolean {
  return a === b || (Math.min(a.length, b.length) >= 4 && (a.startsWith(b) || b.startsWith(a)));
}

/** The words of `query` that also occur in `target`, by [`sameWord`]. */
export function sharedWords(query: string, target: string): string[] {
  const words = contentWords(target);
  return contentWords(query).filter((word) => words.some((other) => sameWord(word, other)));
}
