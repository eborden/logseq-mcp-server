// What LogSeq's write API does (#906), for the memory tools planned in #905. `scripts/probe-constraints.ts` calls
// `probeWrites` when `PROBE_WRITE=1`. Every write goes through the gate in `write-target.ts`, which refuses anything
// but this checkout's instance copy of the fixture and any page the probe did not make. The answers are recorded in
// the "Writing" section of docs/logseq-behaviour.md.
//
// Every name and value is made up. The output is meant to be the same on each run, so it prints no uuid, id or time.
import { readFile, readdir, unlink } from 'node:fs/promises';
import { join } from 'node:path';
import { isInfrastructureError, LogseqClient } from './logseq-api.js';
import { openWriteGate, PROBE_PREFIX, WriteRefused, Writer } from './write-target.js';

/** The reads the probes make. `pushState` moves the app's window and writes nothing. */
const READS = new Set([
  'logseq.App.pushState',
  'logseq.Editor.getCurrentPage',
  'logseq.Editor.getPage',
  'logseq.Editor.getPageBlocksTree'
]);

const UUIDS = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;
/** A uuid no block has. */
const NO_SUCH_UUID = '00000000-0000-4000-8000-000000000001';

/** The start of the block `reread` appends to a page file, left out of every tree the probes print. */
const REREAD_MARKER = `${PROBE_PREFIX} reread`;

const LABEL_WIDTH = 58;
const line = (label: string, value: unknown) => {
  const text = typeof value === 'string' ? value : JSON.stringify(value);
  console.log(`${label.padEnd(LABEL_WIDTH)} ${String(text).replace(UUIDS, '<uuid>')}`);
};
const heading = (text: string) => console.log(`-- ${text}`);
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

type Answer = { ok: true; value: any } | { ok: false; error: string };

/** A write call's answer, in words that are the same on every run. */
function described(answer: Answer): string {
  if (!answer.ok) return `error: ${answer.error.replace(UUIDS, '<uuid>').replace(/\s+/g, ' ').slice(0, 80)}`;
  if (answer.value === null || answer.value === undefined) return 'null';
  if (Array.isArray(answer.value)) return 'an array';
  return typeof answer.value === 'object' ? 'an entity' : typeof answer.value;
}

/** A block tree on one line: `"content" [children]`, a pre-block marked `pre`. */
function render(blocks: any[]): string {
  return blocks
    .map(b => {
      const pre = b.preBlock || b['preBlock?'] ? 'pre ' : '';
      const children = b.children?.length ? ` [${render(b.children)}]` : '';
      return `${pre}${JSON.stringify(b.content)}${children}`;
    })
    .join(', ');
}

/** The probes' view of LogSeq: gated writes, a few reads, and waits with a bound. */
function harness(client: LogseqClient, writer: Writer) {
  const rows = <T = any>(query: string, ...inputs: unknown[]) => client.executeDatalogQuery<T[]>(query, ...inputs);

  const read = async (method: string, ...args: unknown[]): Promise<any> => {
    if (!READS.has(method)) throw new Error(`${method} is not a read the probe makes`);
    return client.callAPI<any>(method, args);
  };

  /** One gated write. LogSeq's own error is an answer; a refusal or a lost connection stops the run. */
  const attempt = async (method: string, ...args: unknown[]): Promise<Answer> => {
    try {
      return { ok: true, value: await writer.call(method, args) };
    } catch (error) {
      if (error instanceof WriteRefused || isInfrastructureError(error)) throw error;
      return { ok: false, error: error instanceof Error ? error.message.replace('LogSeq API error: ', '') : String(error) };
    }
  };

  /** A write the probe needs to work: its error stops the run. */
  const write = async (method: string, ...args: unknown[]): Promise<any> => {
    const answer = await attempt(method, ...args);
    if (!answer.ok) throw new Error(`${method} failed: ${answer.error}`);
    return answer.value;
  };

  const blocksOf = async (name: string): Promise<any[]> => (await read('logseq.Editor.getPageBlocksTree', name)) ?? [];
  const page = async (name: string): Promise<any> =>
    (await rows<any[]>('[:find (pull ?p [*]) :in $ ?n :where [?p :block/name ?n]]', name.toLowerCase()))[0]?.[0];
  /** `:block/properties` and the raw text of each value, of the page entity. */
  const properties = async (name: string) => {
    const found = await page(name);
    return { properties: found?.properties ?? null, textValues: found?.['properties-text-values'] ?? null };
  };
  /** The page's block tree, without the marker blocks that `reread` appends. */
  const tree = async (name: string): Promise<any[]> =>
    (await blocksOf(name)).filter(b => !String(b.content).startsWith(REREAD_MARKER));
  const shown = async (name: string) => render(await tree(name));
  const firstUuid = async (name: string): Promise<string> => (await tree(name))[0].uuid;
  const block = async (uuid: string): Promise<any> =>
    (await rows<any[]>(`[:find (pull ?b [:block/content {:block/page [:block/name]}]) :where [?b :block/uuid #uuid "${uuid}"]]`))[0]?.[0];
  const content = async (uuid: string): Promise<string | null> => (await block(uuid))?.content ?? null;
  /** The names each block of a page refers to. */
  const refs = async (name: string) =>
    (await rows<any[]>('[:find (pull ?b [{:block/refs [:block/name]}]) :in $ ?n :where [?p :block/name ?n] [?b :block/page ?p]]', name))
      .flatMap(([b]) => (b?.refs ?? []).map((r: any) => r.name).filter(Boolean))
      .sort();
  const currentPage = async (): Promise<string | null> => (await read('logseq.Editor.getCurrentPage'))?.name ?? null;

  const filePath = async (name: string): Promise<string | undefined> =>
    (await rows<[string]>('[:find ?path :in $ ?n :where [?p :block/name ?n] [?p :block/file ?f] [?f :file/path ?path]]', name.toLowerCase()))[0]?.[0];
  const disk = (path: string) => readFile(join(writer.graphDir, path), 'utf-8').catch(() => null);
  const fileText = async (name: string) => {
    const path = await filePath(name);
    return path === undefined ? null : disk(path);
  };

  /** Polls until `done`, and answers how long it took, or `undefined` after `ms`. */
  const until = async (done: () => Promise<boolean>, ms = 10_000): Promise<number | undefined> => {
    const started = Date.now();
    for (let i = 0; i <= ms / 100; i++) {
      if (await done()) return Date.now() - started;
      await sleep(100);
    }
    return undefined;
  };
  /** When a write reached a file, in a bucket wide enough to read the same on each run. */
  const reached = (ms: number | undefined) => (ms === undefined ? 'not within 10 s' : ms < 3000 ? 'within 3 s' : 'within 10 s');
  const onDisk = (path: string, text: string) => until(async () => (await disk(path))?.includes(text) === true);

  /** Waits for a page's file to hold `text` (LogSeq saves about a second after a write), and answers its path. */
  const saved = async (name: string, text: string): Promise<string> => {
    const took = await until(async () => (await fileText(name))?.includes(text) === true);
    if (took === undefined) throw new Error(`${JSON.stringify(text)} did not reach the file of ${name} within 10 s`);
    return (await filePath(name))!;
  };

  let rereads = 0;
  /**
   * Make LogSeq read a page's file again, as after an edit in another program, by appending a marker block. Answers
   * the block tree without the marker.
   */
  const reread = async (name: string): Promise<string> => {
    const marker = `${REREAD_MARKER} ${++rereads}`;
    await writer.appendToPageFile(name, `\n- ${marker}\n`);
    const seen = await until(async () => (await blocksOf(name)).some(b => b.content === marker), 15_000);
    if (seen === undefined) throw new Error('LogSeq did not read the edited page file within 15 s');
    return shown(name);
  };

  /** A write's answer, and whether it changed any block of the graph. */
  const effect = async (method: string, ...args: unknown[]): Promise<string> => {
    const snapshot = async () =>
      (await rows<[string, string]>('[:find ?u ?c :where [?b :block/uuid ?u] [?b :block/content ?c]]')).map(String).sort().join('\n');
    const before = await snapshot();
    const answer = await attempt(method, ...args);
    return `${described(answer)}, ${(await snapshot()) === before ? 'no block changed' : 'blocks changed'}`;
  };

  const create = (name: string, props: Record<string, unknown> = {}, opts: Record<string, unknown> = {}) =>
    write('logseq.Editor.createPage', name, props, { redirect: false, createFirstBlock: false, ...opts });
  const append = (name: string, text: string, opts: Record<string, unknown> = {}) =>
    write('logseq.Editor.appendBlockInPage', name, text, { focus: false, ...opts });
  const batch = (target: string, blocks: unknown, opts: Record<string, unknown>) =>
    attempt('logseq.Editor.insertBatchBlock', target, blocks, opts);
  const update = (uuid: string, text: string, opts?: Record<string, unknown>) =>
    attempt('logseq.Editor.updateBlock', uuid, text, ...(opts ? [opts] : []));

  return {
    writer, rows, read, attempt, write, page, properties, tree, shown, firstUuid, block, content, refs, currentPage,
    filePath, disk, fileText, until, reached, onDisk, saved, reread, effect, create, append, batch, update
  };
}

type Harness = ReturnType<typeof harness>;

async function probeCreatePage(h: Harness) {
  heading('createPage');
  await h.read('logseq.App.pushState', 'home');
  const name = `${PROBE_PREFIX}/create/Mixed Case`;
  const made = await h.attempt('logseq.Editor.createPage', name, {}, { redirect: false, createFirstBlock: false });
  line('namespaced name, redirect:false, createFirstBlock:false', described(made));
  const found = await h.page(name);
  line('  stored name / original-name', [found?.name, found?.['original-name']]);
  line('  has :block/namespace / has a file / blocks', [!!found?.namespace, !!found?.file, (await h.tree(name)).length]);
  const parents = [await h.page(`${PROBE_PREFIX}/create`), await h.page(PROBE_PREFIX)];
  line('  namespace parents made / either has a file', [parents.every(Boolean), parents.some(p => p?.file)]);
  line('  navigated to it', (await h.currentPage()) === name.toLowerCase());

  const defaults = `${PROBE_PREFIX} defaults`;
  await h.write('logseq.Editor.createPage', defaults);
  await h.until(async () => (await h.currentPage()) === defaults, 3000);
  line('no options: navigated to it', (await h.currentPage()) === defaults);
  line('no options: blocks', await h.shown(defaults));
  await h.write('logseq.Editor.exitEditingMode');
  await h.read('logseq.App.pushState', 'home');

  const quiet = `${PROBE_PREFIX} noredirect`;
  await h.write('logseq.Editor.createPage', quiet, {}, { redirect: false });
  line('redirect:false only: blocks / navigated', `${await h.shown(quiet)} / ${(await h.currentPage()) === quiet}`);
  await h.write('logseq.Editor.exitEditingMode');

  const date = 'Dec 29th, 2024';
  h.writer.claim(date);
  await h.create(date);
  const day = await h.page(date);
  line('a date title, no journal option: journal? / journal-day', [day?.['journal?'], day?.['journal-day']]);
  await h.create(`${PROBE_PREFIX} dated`, {}, { journal: true });
  line('journal:true on another title: journal?', (await h.page(`${PROBE_PREFIX} dated`))?.['journal?']);

  for (const raw of [`#${PROBE_PREFIX} hash/`, `[[${PROBE_PREFIX} brackets]]`, `  ${PROBE_PREFIX} padded  `, `${PROBE_PREFIX}//slashes`, `${PROBE_PREFIX}/../dots`]) {
    h.writer.claim(raw);
    const entity = await h.create(raw);
    line(`  name ${JSON.stringify(raw)} is stored as`, JSON.stringify(entity?.originalName));
  }

  const existing = `${PROBE_PREFIX} existing`;
  await h.create(existing, { [`${PROBE_PREFIX}-type`]: 'first' });
  const again = await h.effect('logseq.Editor.createPage', existing, { [`${PROBE_PREFIX}-type`]: 'second' }, { redirect: true });
  line('on an existing page, new properties and default options', again);
  line('  properties afterwards / navigated', `${JSON.stringify((await h.properties(existing)).properties)} / ${(await h.currentPage()) === existing}`);

  const linker = `${PROBE_PREFIX} linker`;
  await h.create(linker);
  await h.append(linker, `to [[${PROBE_PREFIX} stub]]`);
  const onStub = await h.effect('logseq.Editor.createPage', `${PROBE_PREFIX} stub`, { [`${PROBE_PREFIX}-type`]: 'x' }, { redirect: false });
  line('on a page that only a link made, with properties', onStub);
  line('  its properties / blocks', `${JSON.stringify((await h.properties(`${PROBE_PREFIX} stub`)).properties)} / ${(await h.tree(`${PROBE_PREFIX} stub`)).length}`);
  const onParent = await h.effect('logseq.Editor.createPage', `${PROBE_PREFIX}/create`, { [`${PROBE_PREFIX}-type`]: 'x' }, { redirect: false });
  line('on a namespace parent, with properties', onParent);
  line('  its properties', (await h.properties(`${PROBE_PREFIX}/create`)).properties);
}

async function probeProperties(h: Harness) {
  heading('page properties at creation');
  const k = (key: string) => `${PROBE_PREFIX}-${key}`;
  const name = `${PROBE_PREFIX} props`;
  const date = 'Dec 30th, 2024';
  h.writer.claim(date);
  await h.create(name, {
    [k('type')]: 'feedback',
    [`${PROBE_PREFIX}_under`]: 'u',
    [k('CamelCase')]: 'c',
    [k('num')]: '2024',
    [k('bool')]: 'true',
    [k('text')]: `see [[${PROBE_PREFIX} target]] today`,
    [k('date')]: `[[${date}]]`,
    [k('list')]: [`${PROBE_PREFIX} a`, `${PROBE_PREFIX} b`]
  });
  const atOnce = await h.properties(name);
  line('page :block/properties at once', atOnce.properties);
  line('page :block/properties-text-values at once', atOnce.textValues);
  line('Editor.getPage property keys', Object.keys((await h.read('logseq.Editor.getPage', name))?.properties ?? {}).join(' '));
  line('blocks', await h.shown(name));
  line('refs of the pre-block at once', (await h.refs(name)).filter(r => !r.startsWith(`${PROBE_PREFIX}-`) && !r.startsWith(`${PROBE_PREFIX}_`)));
  const journal = await h.page(date);
  line('the linked date became a journal page: journal? / file', [journal?.['journal?'], !!journal?.file]);
  await h.saved(name, `${k('list')}::`);
  line('file', JSON.stringify(await h.fileText(name)));
  await h.reread(name);
  const later = await h.properties(name);
  line('after re-reading the file: properties', later.properties);
  line('after re-reading the file: properties-text-values', later.textValues);

  const multi = `${PROBE_PREFIX} multiline`;
  await h.create(multi, { [k('desc')]: `first\n${k('injected')}:: yes\n- injected bullet` });
  line('a value with newlines, at once', (await h.properties(multi)).properties);
  await h.saved(multi, 'injected bullet');
  line('  after re-reading the file: blocks', await h.reread(multi));
  line('  after re-reading the file: properties', (await h.properties(multi)).properties);

  heading('changing page properties');
  const change = `${PROBE_PREFIX} change`;
  await h.create(change, { [k('type')]: 'user', [k('desc')]: 'd1' });
  await h.append(change, 'body');
  await h.saved(change, 'body');
  const pre = await h.firstUuid(change);
  const upsert = await h.attempt('logseq.Editor.upsertBlockProperty', pre, k('type'), 'feedback');
  line('upsertBlockProperty on the pre-block: answers', described(upsert));
  const upsertAgain = await h.attempt('logseq.Editor.upsertBlockProperty', pre, k('type'), 'feedback');
  line('  the same call again: answers', described(upsertAgain));
  line('  pre-block content', JSON.stringify(await h.content(pre)));
  line('  page properties at once', (await h.properties(change)).properties);
  await h.saved(change, 'feedback');
  await h.reread(change);
  line('  page properties after re-reading the file', (await h.properties(change)).properties);
  const preNow = await h.firstUuid(change);
  const removed = await h.attempt('logseq.Editor.removeBlockProperty', preNow, k('desc'));
  const removedAgain = await h.attempt('logseq.Editor.removeBlockProperty', preNow, k('desc'));
  line('removeBlockProperty on the pre-block, twice', [described(removed), described(removedAgain)].join(', '));
  line('  pre-block content / page properties at once', `${JSON.stringify(await h.content(preNow))} / ${JSON.stringify((await h.properties(change)).properties)}`);
  const unsaved = await h.until(async () => (await h.fileText(change))?.includes(`${k('desc')}::`) === false);
  if (unsaved === undefined) throw new Error('removeBlockProperty did not reach the file within 10 s');
  await h.reread(change);
  line('  page properties after re-reading the file', (await h.properties(change)).properties);
  const preLast = await h.firstUuid(change);
  const updated = await h.update(preLast, `${k('type')}:: project\n${k('desc')}:: d2`);
  line('updateBlock on the pre-block with property lines', described(updated));
  line('  page properties at once', (await h.properties(change)).properties);
  await h.update(preLast, `${k('type')}:: reference`);
  line('  updateBlock again with one line: properties', (await h.properties(change)).properties);
  await h.write('logseq.Editor.removeBlock', preLast);
  line('removeBlock of the pre-block: page properties / blocks', `${JSON.stringify((await h.properties(change)).properties)} / ${await h.shown(change)}`);

  const onContent = `${PROBE_PREFIX} content-property`;
  await h.create(onContent, { [k('type')]: 'user' });
  const body = await h.append(onContent, 'body');
  await h.write('logseq.Editor.upsertBlockProperty', body.uuid, k('status'), 's');
  line('upsertBlockProperty on a content block: that block', JSON.stringify(await h.content(body.uuid)));
  line('  page properties', (await h.properties(onContent)).properties);

  const byPage = `${PROBE_PREFIX} by-page-uuid`;
  await h.create(byPage);
  await h.append(byPage, 'body');
  await h.saved(byPage, 'body');
  const onPage = await h.attempt('logseq.Editor.upsertBlockProperty', (await h.page(byPage)).uuid, k('type'), 'user');
  line('upsertBlockProperty on the page uuid: answers', described(onPage));
  line('  page properties at once', (await h.properties(byPage)).properties);
  await sleep(3000);
  line('  file 3 s later', JSON.stringify(await h.fileText(byPage)));
  await h.reread(byPage);
  line('  page properties after re-reading the file', (await h.properties(byPage)).properties);

  const late = `${PROBE_PREFIX} insert-before`;
  await h.create(late);
  await h.append(late, 'body');
  await h.write('logseq.Editor.insertBlock', await h.firstUuid(late), `${k('type')}:: user`, { before: true, sibling: true, focus: false });
  line('insertBlock of a property line before the first block', (await h.properties(late)).properties);
  await h.saved(late, `${k('type')}:: user`);
  await h.reread(late);
  line('  page properties after re-reading the file', (await h.properties(late)).properties);

  const empty = `${PROBE_PREFIX} filled`;
  await h.create(`${PROBE_PREFIX} linker2`);
  await h.append(`${PROBE_PREFIX} linker2`, `to [[${empty}]]`);
  const placeholder = await h.append(empty, 'placeholder');
  await h.update(placeholder.uuid, `${k('type')}:: user`);
  line('a link-only page: append, then updateBlock to properties', (await h.properties(empty)).properties);
  line('  blocks', await h.shown(empty));
}

async function probeUuidlessPages(h: Harness) {
  heading('pages without :block/uuid after a pre-block write');
  const host = `${PROBE_PREFIX} uuidless`;
  const key = `${PROBE_PREFIX}-newkey`;
  const link = `${PROBE_PREFIX} newlink`;
  await h.create(host);
  await h.append(host, 'x');
  await h.append(host, 'second');
  await h.update(await h.firstUuid(host), `${key}:: see [[${link}]]`);
  const hasUuid = async (name: string) => !!(await h.page(name))?.uuid;
  line('updateBlock of the first block to a new key and link', `key page has a uuid: ${await hasUuid(key)}, linked page: ${await hasUuid(link)}`);
  const byKey = await h.attempt('logseq.Editor.createPage', `${PROBE_PREFIX} uses-key`, { [key]: 'v' }, { redirect: false, createFirstBlock: false });
  line('  then createPage with that property key', described(byKey));
  line('  the page was made', !!(await h.page(`${PROBE_PREFIX} uses-key`)));
  const byValue = await h.attempt('logseq.Editor.createPage', `${PROBE_PREFIX} uses-link`, { [`${PROBE_PREFIX}-type`]: `[[${link}]]` }, { redirect: false, createFirstBlock: false });
  line('  then createPage with a value linking that page', described(byValue));
  const bare = await h.attempt('logseq.Editor.createPage', `${PROBE_PREFIX} no-properties`, {}, { redirect: false, createFirstBlock: false });
  line('  then createPage without properties', described(bare));

  const second = (await h.tree(host))[1].uuid;
  const otherKey = `${PROBE_PREFIX}-otherkey`;
  const otherLink = `${PROBE_PREFIX} otherlink`;
  await h.update(second, `${otherKey}:: see [[${otherLink}]]`);
  line('the same in another block', `key page has a uuid: ${await hasUuid(otherKey)}, linked page: ${await hasUuid(otherLink)}`);
  await h.append(link, 'body');
  await h.until(async () => hasUuid(link), 5000);
  line('appending a block to the uuid-less page: it has one now', await hasUuid(link));
}

async function probeBatch(h: Harness) {
  heading('insertBatchBlock');
  const k = (key: string) => `${PROBE_PREFIX}-${key}`;
  const name = `${PROBE_PREFIX} batch`;
  await h.create(name, { [k('type')]: 'user' });
  const pre = await h.firstUuid(name);
  const nodes = [
    { content: 'one', children: [{ content: 'one.a', children: [{ content: 'one.a.i' }] }, { content: 'one.b' }] },
    { content: 'two' },
    { content: 'three', properties: { [k('key')]: 'v' } }
  ];
  line('after the pre-block, sibling:true: answers', described(await h.batch(pre, nodes, { sibling: true })));
  line('  blocks', await h.shown(name));
  await h.batch(pre, nodes, { sibling: true });
  line('  the same call again: top-level blocks', (await h.tree(name)).length);

  // Where the batch lands, for each way of passing `sibling`, on a target with and without a child
  const positions: Array<[string, Record<string, unknown>]> = [
    ['sibling:true', { sibling: true }],
    ['sibling:true before:true', { sibling: true, before: true }],
    ['sibling:false', { sibling: false }],
    ['no sibling option', {}]
  ];
  for (const [label, opts] of positions) {
    for (const withChild of [false, true]) {
      const order = `${PROBE_PREFIX} order ${label.replace(/[: ]/g, '-')} ${withChild}`;
      await h.create(order);
      const a = await h.append(order, 'a');
      await h.append(order, 'z');
      if (withChild) await h.write('logseq.Editor.insertBlock', a.uuid, 'kid', { sibling: false, focus: false });
      await h.batch(a.uuid, [{ content: 'new1' }, { content: 'new2' }], opts);
      line(`${label}, target a ${withChild ? 'with' : 'without'} a child`, await h.shown(order));
    }
  }

  const emptyPage = `${PROBE_PREFIX} batch-empty`;
  await h.create(emptyPage);
  await h.batch((await h.page(emptyPage)).uuid, [{ content: 'x1' }, { content: 'x2' }], { sibling: false });
  line('on the uuid of a page with no blocks', await h.shown(emptyPage));

  const firstBlock = `${PROBE_PREFIX} batch-first-block`;
  await h.write('logseq.Editor.createPage', firstBlock, {}, { redirect: false });
  await h.write('logseq.Editor.exitEditingMode');
  await h.batch(await h.firstUuid(firstBlock), [{ content: 'y1' }], { sibling: true });
  line('after the empty first block createPage adds', await h.shown(firstBlock));

  const linker = `${PROBE_PREFIX} linker3`;
  const stub = `${PROBE_PREFIX} batch-stub`;
  await h.create(linker);
  await h.append(linker, `to [[${stub}]]`);
  await h.batch((await h.page(stub)).uuid, [{ content: 'x1' }], { sibling: false });
  line('on the uuid of a page only a link made', await h.shown(stub));

  const partial = `${PROBE_PREFIX} partial`;
  // The bad `properties` value below makes a property named `x`, and with it a page
  h.writer.claim('x');
  await h.create(partial);
  const seed = await h.append(partial, 'seed');
  const cases: Array<[string, unknown[], Record<string, unknown>?]> = [
    ['a node that is not an object', [{ content: 'ok' }, 'text node']],
    ['children that is not an array', [{ content: 'ok' }, { content: 'b', children: 'x' }]],
    ['null content', [{ content: 'ok' }, { content: null }, { content: 'last' }]],
    ['a number as content', [{ content: 'ok' }, { content: 5 }]],
    ['no content key', [{ content: 'ok' }, { other: 1 }]],
    ['properties that is not a map', [{ content: 'ok' }, { content: 'b', properties: 'x' }]],
    ['keepUUID with a uuid in use', [{ content: 'ok' }, { content: 'b', properties: { id: seed.uuid } }], { keepUUID: true }]
  ];
  for (const [label, blocks, opts] of cases) {
    const before = (await h.tree(partial)).map(b => b.uuid);
    const answer = await h.batch(seed.uuid, blocks, { sibling: true, ...opts });
    const added = (await h.tree(partial)).filter(b => !before.includes(b.uuid)).map(b => b.content);
    line(`${label}: answers / blocks added`, `${described(answer)} / ${JSON.stringify(added)}`);
  }
  line('a uuid no block has', await h.effect('logseq.Editor.insertBatchBlock', NO_SUCH_UUID, [{ content: 'z' }], { sibling: true }));
  const malformed = await h.batch(`${PROBE_PREFIX}-not-a-uuid`, [{ content: 'z' }], { sibling: true });
  line('a string that is not a uuid: answers', described(malformed));

  heading('insertBatchBlock content with a second line');
  const variants: Array<[string, string]> = [
    ['dash', 'a\n- b'],
    ['text after a dash line', 'a\n- b\nc'],
    ['indented dash', 'a\n    - b'],
    ['heading', 'a\n## b'],
    ['star', 'a\n* b'],
    ['number', 'a\n1. b'],
    ['plain', 'a\nb'],
    ['fenced dash', '```\n- b\n```\nafter'],
    ['dash on the first line', '- a'],
    ['heading on the first line', '## a'],
    ['dash on the first of two', '- a\nb'],
    ['one hash', 'a\n# b'],
    ['three hashes', 'a\n### b'],
    ['six hashes', 'a\n###### b'],
    ['seven hashes', 'a\n####### b'],
    ['indented heading', 'a\n  ## b'],
    ['tab dash', 'a\n\t- b'],
    ['CRLF dash', 'a\r\n- b'],
    ['lone dash last', 'a\n-'],
    ['lone dash between', 'a\n-\nb'],
    ['lone hash last', 'a\n#'],
    ['dash without a space', 'a\n-b'],
    ['hash without a space', `a\n#${PROBE_PREFIX}-tag`],
    ['tab heading', 'a\n\t# b'],
    ['dash then a tab', 'a\n-\tb'],
    ['plus', 'a\n+ b'],
    ['rule', 'a\n---\nb'],
    ['quoted dash', 'a\n> - b'],
    ['fenced heading', '```\n# b\n```\nafter'],
    ['tilde fence', '~~~\n- b\n~~~\nafter'],
    ['unclosed fence', 'a\n```\n- b'],
    ['property after text', `a\n${k('key')}:: v`]
  ];
  for (const [label, text] of variants) {
    const page = `${PROBE_PREFIX} batch-content ${label}`;
    await h.create(page);
    await h.batch((await h.page(page)).uuid, [{ content: text }], { sibling: false });
    line(`${label}: ${JSON.stringify(text)} is stored as`, JSON.stringify((await h.tree(page))[0]?.content));
  }

  heading('insertBatchBlock content that reads as a property');
  const viaBatch = `${PROBE_PREFIX} batch-property`;
  await h.create(viaBatch);
  await h.batch((await h.page(viaBatch)).uuid, [{ content: `${k('key')}:: v` }, { content: 'body' }], { sibling: false });
  line('a property line first, on a new page: blocks', await h.shown(viaBatch));
  line('  page properties at once', (await h.properties(viaBatch)).properties);
  await h.saved(viaBatch, 'body');
  line('  after re-reading the file: blocks', await h.reread(viaBatch));
  line('  after re-reading the file: page properties', (await h.properties(viaBatch)).properties);

  heading('the alternative: one block per call');
  await h.read('logseq.App.pushState', 'home');
  const auto = `${PROBE_PREFIX} auto-append`;
  const appended = await h.attempt('logseq.Editor.appendBlockInPage', auto, 'x', { focus: false });
  line('appendBlockInPage to a missing page: answers', described(appended));
  line('  blocks / navigated to it', `${await h.shown(auto)} / ${(await h.currentPage()) === auto}`);
  await h.append(auto, 'x');
  line('  the same call again', await h.shown(auto));
  await h.read('logseq.App.pushState', 'home');
  const inserted = `${PROBE_PREFIX} auto-insert`;
  line('insertBlock to a missing page: answers', described(await h.attempt('logseq.Editor.insertBlock', inserted, 'x', { focus: false })));
  await h.until(async () => (await h.currentPage()) === inserted, 3000);
  line('  blocks / navigated to it', `${await h.shown(inserted)} / ${(await h.currentPage()) === inserted}`);
  const anchor = (await h.tree(inserted))[0].uuid;
  for (let i = 0; i < 2; i++) await h.write('logseq.Editor.insertBlock', anchor, 'again', { sibling: true, focus: false });
  line('insertBlock after a block, the same call twice', await h.shown(inserted));
  line('insertBlock on a uuid no block has', await h.effect('logseq.Editor.insertBlock', NO_SUCH_UUID, 'x', { focus: false }));
}

async function probeContent(h: Harness) {
  const cases: Array<[string, string]> = [
    ['two lines', 'line one\nline two'],
    ['bullet line', 'line one\n- a bullet'],
    ['indented bullet', 'line one\n    - deeper'],
    ['heading line', 'line one\n## a heading'],
    ['leading bullet', '- starts with a dash'],
    ['blank line', 'para one\n\npara two'],
    ['property line only', `${PROBE_PREFIX}-key:: value`],
    ['text then property line', `text\n${PROBE_PREFIX}-key:: value`],
    ['fenced bullet', '```\n- in a fence\n```'],
    ['one hash line', 'line one\n# a heading'],
    ['three hashes line', 'line one\n### a heading'],
    ['tab bullet', 'line one\n\t- tabbed'],
    ['CRLF bullet', 'line one\r\n- a bullet'],
    ['lone dash line', 'line one\n-'],
    ['hash without a space', `line one\n#${PROBE_PREFIX}-tag`],
    ['plus line', 'line one\n+ plus'],
    ['leading heading', '## starts with a heading'],
    ['fenced heading', '```\n# in a fence\n```'],
    ['padded', '  padded  \n\n']
  ];
  for (const method of ['appendBlockInPage', 'updateBlock'] as const) {
    heading(`multi-line content through ${method}: stored, then after re-reading the file`);
    for (const [label, text] of cases) {
      const name = `${PROBE_PREFIX} ${method} ${label}`.toLowerCase();
      await h.create(name);
      if (method === 'appendBlockInPage') await h.append(name, text);
      else {
        const placeholder = await h.append(name, 'placeholder');
        await h.update(placeholder.uuid, text);
      }
      const stored = await h.shown(name);
      await h.until(async () => {
        const file = await h.fileText(name);
        return file !== null && !file.includes('placeholder') && file.trim() !== '';
      });
      const later = await h.reread(name);
      // A re-read may add a trailing blank to a pre-block, which is not a change of shape
      const same = later.replace(/(\\n)+"/g, '"') === stored.replace(/(\\n)+"/g, '"');
      line(label, `${stored} -> ${same ? 'same' : later}`);
    }
  }
}

async function probeUpdate(h: Harness) {
  heading('updateBlock');
  const name = `${PROBE_PREFIX} update`;
  const key = `${PROBE_PREFIX}-key`;
  await h.create(name);
  const a = await h.append(name, 'alpha', { properties: { [key]: 'v1' } });
  const plain = await h.append(name, 'plain');
  const loose = await h.append(name, 'unreferenced');
  const refPage = `${PROBE_PREFIX} update-ref`;
  await h.create(refPage);
  const ref = await h.append(refPage, `see ((${a.uuid}))`);
  await h.append(refPage, `see ((${plain.uuid}))`);
  await h.saved(name, 'unreferenced');
  await sleep(3000);
  const file = (await h.fileText(name)) ?? '';
  line('referred to from another page, id:: in file 3 s later', `block without properties: ${file.includes(plain.uuid)}, with a property: ${file.includes(a.uuid)}`);
  line('updateBlock without the property line: answers', described(await h.update(a.uuid, 'beta')));
  line('  same uuid / content', `${(await h.block(a.uuid)) !== undefined} / ${JSON.stringify(await h.content(a.uuid))}`);
  line('  the same call again: answers / content', `${described(await h.update(a.uuid, 'beta'))} / ${JSON.stringify(await h.content(a.uuid))}`);
  await h.update(a.uuid, 'gamma', { properties: { [`${PROBE_PREFIX}-other`]: 'o' } });
  line('with the properties option', JSON.stringify(await h.content(a.uuid)));
  await h.saved(name, 'gamma');
  line('then, id:: in the file for the block with a property', ((await h.fileText(name)) ?? '').includes(a.uuid));
  await h.reread(name);
  line('after re-reading the file, the uuid is kept by', '');
  line('  the referred block with an id:: line', (await h.block(plain.uuid)) !== undefined);
  line('  the referred block with a property', (await h.block(a.uuid)) !== undefined);
  line('  the unreferenced block', (await h.block(loose.uuid)) !== undefined);
  line('  the reference still reads', JSON.stringify(await h.content(ref.uuid)));
  line('updateBlock on a uuid no block has', await h.effect('logseq.Editor.updateBlock', NO_SUCH_UUID, 'z'));
}

async function probeRemove(h: Harness) {
  heading('removeBlock');
  const name = `${PROBE_PREFIX} remove`;
  const other = `${PROBE_PREFIX} remove-ref`;
  await h.create(name);
  await h.create(other);
  const parent = await h.append(name, `parent [[${PROBE_PREFIX} target]]`);
  const child = await h.write('logseq.Editor.insertBlock', parent.uuid, 'child', { sibling: false, focus: false });
  await h.append(name, 'kept');
  await h.append(other, `see ((${parent.uuid}))`);
  // LogSeq makes a page named by the uuid of an embed, so claim the name for the clean-up
  h.writer.claim(child.uuid);
  await h.append(other, `and {{embed ((${child.uuid}))}}`);
  await h.saved(other, 'embed');
  line('an {{embed ((uuid))}} block made a page named by that uuid', !!(await h.page(child.uuid)));
  line('removeBlock of a block with a child: answers', described(await h.attempt('logseq.Editor.removeBlock', parent.uuid)));
  line('  parent gone / child gone', [(await h.block(parent.uuid)) === undefined, (await h.block(child.uuid)) === undefined]);
  line('  the page', await h.shown(name));
  line('  another page that referred to them', await h.shown(other));
  await h.onDisk((await h.filePath(other))!, 'see parent');
  line('  that page file', JSON.stringify(await h.fileText(other)));
  line('the same call again', await h.effect('logseq.Editor.removeBlock', parent.uuid));
  line('a string that is not a uuid: answers', described(await h.attempt('logseq.Editor.removeBlock', `${PROBE_PREFIX}-not-a-uuid`)));
  const path = await h.saved(name, 'kept');
  await h.write('logseq.Editor.removeBlock', await h.firstUuid(name));
  await h.until(async () => (await h.disk(path))?.trim() === '');
  line('removing the last block: page stays / file', `${!!(await h.page(name))} / ${JSON.stringify(await h.disk(path))}`);
}

async function probeDelete(h: Harness) {
  heading('deletePage');
  const root = `${PROBE_PREFIX}/del`;
  const leaf = `${root}/leaf`;
  const grand = `${leaf}/grand`;
  const src = `${PROBE_PREFIX} del-src`;
  for (const name of [root, leaf, grand, src]) await h.create(name);
  await h.append(root, 'root body');
  const a = await h.append(leaf, 'leaf body');
  await h.append(grand, 'grand body');
  await h.append(src, `see [[${leaf}]] and ((${a.uuid}))`);
  const leafPath = await h.saved(leaf, 'leaf body');
  await h.saved(src, 'see');
  await h.read('logseq.App.pushState', 'page', { name: src });
  await h.until(async () => (await h.currentPage()) === src, 3000);
  line('deletePage of a page with a namespace child: answers', described(await h.attempt('logseq.Editor.deletePage', leaf)));
  line('  the app left the page that was open', (await h.currentPage()) !== src);
  const kept = await h.page(leaf);
  line('  page entity stays / blocks / file', [!!kept, (await h.tree(leaf)).length, !!kept?.file]);
  line('  the child page stays, with its blocks', (await h.tree(grand)).length);
  line('  the referring block', await h.shown(src));
  line('  its refs', await h.refs(src));
  const recycled = `logseq/.recycle/${leafPath.replace('/', '_')}`;
  await h.until(async () => (await h.disk(leafPath)) === null && (await h.disk(recycled)) !== null);
  line('  file removed / a copy in logseq/.recycle', [(await h.disk(leafPath)) === null, (await h.disk(recycled)) !== null]);
  line('the same call again: answers / entity stays', `${described(await h.attempt('logseq.Editor.deletePage', leaf))} / ${!!(await h.page(leaf))}`);
  await h.write('logseq.Editor.deletePage', grand);
  line('after the child is deleted, the parent entity stays', !!(await h.page(leaf)));
  await h.write('logseq.Editor.deletePage', leaf);
  line('  after deleting it once more, it exists', !!(await h.page(leaf)));
  line('deletePage of a page that does not exist: answers', described(await h.attempt('logseq.Editor.deletePage', `${root}/never`)));

  const target = `${PROBE_PREFIX} del-target`;
  const linking = `${PROBE_PREFIX} del-linking`;
  await h.create(target);
  await h.create(linking);
  await h.append(target, 'body');
  await h.append(linking, `to [[${target}]]`);
  await h.saved(linking, 'to');
  line('a linking block: refs before the delete', await h.refs(linking));
  await h.write('logseq.Editor.deletePage', target);
  line('  after deleting the page: it exists / refs', `${!!(await h.page(target))} / ${JSON.stringify(await h.refs(linking))}`);
  await h.create(target);
  line('  after creating it again: refs', await h.refs(linking));
  await h.reread(linking);
  line('  after re-reading the linking file: refs', await h.refs(linking));
}

async function probeRename(h: Harness) {
  heading('renamePage');
  const from = `${PROBE_PREFIX}/ren/a`;
  const to = `${PROBE_PREFIX}-moved/b`;
  const src = `${PROBE_PREFIX} ren-src`;
  const props = `${PROBE_PREFIX} ren-props`;
  const nested = (target: string) => `${PROBE_PREFIX} nested [[${target}]]`;
  for (const name of [from, `${from}/kid`, src, nested(from)]) await h.create(name);
  const a = await h.append(from, 'a body');
  await h.append(`${from}/kid`, `kid of [[${from}]]`);
  await h.append(src, `see [[${from}]] and #${from} and ((${a.uuid})) and [[${from}/kid]]`);
  await h.append(nested(from), 'nested body');
  await h.create(props, { [`${PROBE_PREFIX}-about`]: `[[${from}]]` });
  await h.saved(src, 'see');
  const oldPath = await h.saved(from, 'a body');
  const before = await h.page(from);
  await h.read('logseq.App.pushState', 'home');
  line('renamePage to another namespace: answers', described(await h.attempt('logseq.Editor.renamePage', from, to)));
  await h.until(async () => (await h.currentPage()) === to, 3000);
  line('  navigated to the new page', (await h.currentPage()) === to);
  const after = await h.page(to);
  line('  old name exists / same :db/id / same :block/uuid', [!!(await h.page(from)), after?.id === before.id, after?.uuid === before.uuid]);
  line('  its block keeps its uuid', (await h.block(a.uuid))?.page?.name === to);
  line('  namespace child: old name exists / new name exists', [!!(await h.page(`${from}/kid`)), !!(await h.page(`${to}/kid`))]);
  line('  links and tags in another page', await h.shown(src));
  line('  a property line in another page: block', await h.shown(props));
  line('  that page :block/properties at once', (await h.properties(props)).properties);
  await h.saved(props, `[[${to}]]`);
  await h.reread(props);
  line('  and after re-reading its file', (await h.properties(props)).properties);
  line('  a title holding [[old]]: old title exists / new exists', [!!(await h.page(nested(from))), !!(await h.page(nested(to)))]);
  line('  new namespace parent made / old one stays', [!!(await h.page(`${PROBE_PREFIX}-moved`)), !!(await h.page(`${PROBE_PREFIX}/ren`))]);
  await h.until(async () => (await h.disk(oldPath)) === null && (await h.fileText(to)) !== null);
  const newPath = (await h.filePath(to))!;
  line('  old file gone / new path', [(await h.disk(oldPath)) === null, newPath]);
  await h.saved(src, `[[${to}]]`);
  line('  the referring file', JSON.stringify(await h.fileText(src)).replace(UUIDS, '<uuid>'));
  line('the same call again: answers', described(await h.attempt('logseq.Editor.renamePage', from, to)));
  line('  the renamed page still has', await h.shown(to));
  line('new name equal to the old: answers', described(await h.attempt('logseq.Editor.renamePage', to, to)));

  const calm = `${PROBE_PREFIX} calm`;
  await h.create(calm);
  await h.append(calm, 'x');
  await h.read('logseq.App.pushState', 'home');
  await h.write('logseq.Editor.renamePage', calm, `${calm}-renamed`, false);
  // The app navigates a moment after the call, so give it the chance before saying it did not
  await sleep(2000);
  line('renamePage with false as a third argument: renamed', !!(await h.page(`${calm}-renamed`)));
  line('  navigated', (await h.currentPage()) === `${calm}-renamed`);

  const one = `${PROBE_PREFIX} merge-one`;
  const two = `${PROBE_PREFIX} merge-two`;
  await h.create(one);
  await h.create(two);
  await h.append(one, 'from one');
  await h.append(two, 'from two');
  await h.saved(one, 'from one');
  await h.saved(two, 'from two');
  line('renamePage onto a page that exists: answers', described(await h.attempt('logseq.Editor.renamePage', one, two)));
  await h.until(async () => (await h.page(one)) === undefined, 5000);
  line('  old page exists / the other page now holds', `${!!(await h.page(one))} / ${await h.shown(two)}`);
  await h.write('logseq.Editor.renamePage', two, `${PROBE_PREFIX} Merge-Two`);
  line('a change of case only: original-name', (await h.page(two))?.['original-name']);
}

async function probeTiming(h: Harness) {
  heading('read after write: seen by the next Datalog query / in the file');
  const name = `${PROBE_PREFIX} timing`;
  const path = `pages/${name}.md`;
  const report = async (label: string, seen: boolean, file: Promise<number | undefined>) =>
    line(label, `${seen} / ${h.reached(await file)}`);
  await h.create(name, { [`${PROBE_PREFIX}-type`]: 'created' });
  await report('createPage with properties', !!(await h.page(name)), h.onDisk(path, 'created'));
  const a = await h.append(name, 'appended');
  await report('appendBlockInPage', (await h.content(a.uuid)) === 'appended', h.onDisk(path, 'appended'));
  await h.batch(a.uuid, [{ content: 'batched' }], { sibling: true });
  await report('insertBatchBlock', (await h.shown(name)).includes('batched'), h.onDisk(path, 'batched'));
  await h.update(a.uuid, 'updated');
  await report('updateBlock', (await h.content(a.uuid)) === 'updated', h.onDisk(path, 'updated'));
  await h.write('logseq.Editor.removeBlock', a.uuid);
  await report('removeBlock', (await h.block(a.uuid)) === undefined, h.until(async () => !(await h.disk(path))?.includes('updated')));
  const renamed = `${name}-renamed`;
  await h.write('logseq.Editor.renamePage', name, renamed);
  const renamedPath = `pages/${renamed}.md`;
  // Both files: the new one has to be there for its removal below to measure anything
  const moved = h.until(async () => (await h.disk(renamedPath)) !== null && (await h.disk(path)) === null);
  await report('renamePage', !!(await h.page(renamed)), moved);
  await h.write('logseq.Editor.deletePage', renamed);
  await report('deletePage', (await h.page(renamed)) === undefined, h.until(async () => (await h.disk(renamedPath)) === null));
}

/** Deletes every page the probe made, deepest namespace first, and the copies LogSeq kept of their files. */
async function cleanUp(h: Harness, atStart: Set<string>) {
  await h.write('logseq.Editor.exitEditingMode');
  await h.read('logseq.App.pushState', 'home');
  const names = async () => (await h.rows<[string]>('[:find ?n :where [?p :block/name ?n]]')).map(([n]) => n);
  // A namespace parent stays until its children are gone, so a few passes; bounded in case a page never goes
  for (let pass = 0; pass < 4; pass++) {
    const own = (await names()).filter(n => h.writer.owns(n)).sort((x, y) => y.split('/').length - x.split('/').length);
    if (own.length === 0) break;
    for (const name of own) await h.attempt('logseq.Editor.deletePage', name);
  }
  await sleep(2000);
  const recycle = join(h.writer.graphDir, 'logseq', '.recycle');
  for (const file of await readdir(recycle).catch(() => [] as string[])) {
    if (file.includes(PROBE_PREFIX)) await unlink(join(recycle, file));
  }
  const left = await names();
  heading('clean-up');
  line('pages the probe made and left behind', left.filter(n => h.writer.owns(n)).length);
  line('other pages that were not there at the start', left.filter(n => !atStart.has(n) && !h.writer.owns(n)).length);
}

export async function probeWrites(client: LogseqClient, apiUrl: string, root: string): Promise<void> {
  console.log('\n== Writing (PROBE_WRITE=1, #906)');
  const writer = await openWriteGate(client, apiUrl, root);
  const h = harness(client, writer);
  const atStart = new Set((await h.rows<[string]>('[:find ?n :where [?p :block/name ?n]]')).map(([n]) => n));
  const text = await h.rows('[:find ?n . :where [?p :block/name ?n]]').then(
    () => 'JSON',
    error => (error instanceof SyntaxError ? 'plain text (not JSON)' : Promise.reject(error))
  );
  line('a query answering one bare string is sent as', text);
  try {
    await probeCreatePage(h);
    await probeProperties(h);
    await probeUuidlessPages(h);
    await probeBatch(h);
    await probeContent(h);
    await probeUpdate(h);
    await probeRemove(h);
    await probeDelete(h);
    await probeRename(h);
    await probeTiming(h);
  } finally {
    await cleanUp(h, atStart);
  }
}
