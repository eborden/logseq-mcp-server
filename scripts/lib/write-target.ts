// The one way the probe writes to a graph (#906). `openWriteGate` refuses unless the target is this checkout's own
// instance copy of the fixture, and the `Writer` it returns re-checks the open graph before every call and acts
// only on pages the probe itself made. Nothing else in the repo's tooling calls a LogSeq write method.
import { appendFile, readFile, realpath, stat } from 'node:fs/promises';
import { join, sep } from 'node:path';
import {
  InstancePaths,
  InstanceRecord,
  PORT_FIRST,
  PORT_LAST,
  instancePaths,
  parseInstanceRecord,
} from '../logseq-instance/instance.js';
import { FIXTURE_SENTINEL_PAGE, requireFixtureGraph } from '../../tests/integration/helpers/fixture-graph.js';
import type { LogseqClient } from './logseq-api.js';

/** The environment variable that turns the write probes on. Without it the probe makes no write. */
export const WRITE_ENV = 'PROBE_WRITE';

/**
 * The pages the write probes make have lowercase names starting with this. A run refuses to start when such a page
 * already exists, so each one was made by that run. The few names that can't carry it (a date title, a title LogSeq
 * normalizes) are claimed with `Writer.claim`, which takes only names that did not exist when the gate opened.
 */
export const PROBE_PREFIX = 'write-probe';

export class WriteRefused extends Error {
  constructor(message: string) {
    super(`refusing to write: ${message}`);
    this.name = 'WriteRefused';
  }
}

/** What the decision to write rests on. Gathered by `openWriteGate`, judged by `refusalReason`. */
export interface WriteTargetFacts {
  /** The value of `PROBE_WRITE`. */
  optIn: string | undefined;
  /** This checkout's instance paths, built from its canonical root. */
  paths: InstancePaths;
  /** This checkout's `instance.json`, when it has one. */
  record: InstanceRecord | undefined;
  /** The `apiUrl` of the config the probe's client was built from. */
  apiUrl: string;
  /** The canonical path of `paths.graph`, when it is a directory. */
  copyPath: string | undefined;
  /** The canonical path of the graph LogSeq answers that it has open. */
  openGraphPath: string | undefined;
  /** Whether the copy holds the fixture's sentinel page file. */
  hasSentinel: boolean;
}

/** Whether a url is a fixture instance's: this machine, on an instance port. */
function isInstanceAddress(apiUrl: string): boolean {
  let url: URL;
  try {
    url = new URL(apiUrl);
  } catch {
    return false;
  }
  const port = Number(url.port);
  return url.hostname === '127.0.0.1' && port >= PORT_FIRST && port <= PORT_LAST;
}

/** Why the target must not be written to, or `undefined` when it is this checkout's instance copy. */
export function refusalReason(facts: WriteTargetFacts): string | undefined {
  const { optIn, paths, record, apiUrl, copyPath, openGraphPath, hasSentinel } = facts;
  if (optIn !== '1') return `${WRITE_ENV} is not 1`;
  if (!record) return `no instance is recorded in ${paths.record}`;
  if (record.profileDir !== paths.profile) return `${paths.record} names another checkout's profile`;
  // `paths` comes from the canonical root, so a copy that is a link to somewhere else differs from it
  if (copyPath !== paths.graph) return `${paths.graph} is not a directory of this checkout`;
  if (record.graphDir !== copyPath) return `${paths.record} names another graph than ${paths.graph}`;
  if (record.apiUrl !== apiUrl) return `the config's apiUrl is not the recorded instance's (${record.apiUrl})`;
  if (!isInstanceAddress(apiUrl)) {
    return `the apiUrl is not an instance address (127.0.0.1, ports ${PORT_FIRST}-${PORT_LAST})`;
  }
  if (openGraphPath !== copyPath) return `LogSeq does not have ${paths.graph} open`;
  if (!hasSentinel) return 'the open graph has no fixture sentinel page';
  return undefined;
}

/** Whether a page name carries the probe prefix. */
export function isProbePage(name: string): boolean {
  return name.toLowerCase().startsWith(PROBE_PREFIX);
}

/** How LogSeq reads an argument that names what a write acts on: a page name, or a block or page uuid. */
export type TargetKind = 'name' | 'uuid';

/**
 * The write methods the probes may call, each with the kinds of its leading arguments that name what it acts on. A
 * method that is not listed is refused. `exitEditingMode` is here because leaving edit mode saves the editor's text
 * to the block.
 */
export const GATED_METHODS: Readonly<Record<string, readonly TargetKind[]>> = {
  'logseq.Editor.createPage': ['name'],
  'logseq.Editor.deletePage': ['name'],
  'logseq.Editor.renamePage': ['name', 'name'],
  'logseq.Editor.insertBlock': ['uuid'],
  'logseq.Editor.appendBlockInPage': ['name'],
  'logseq.Editor.insertBatchBlock': ['uuid'],
  'logseq.Editor.updateBlock': ['uuid'],
  'logseq.Editor.removeBlock': ['uuid'],
  'logseq.Editor.upsertBlockProperty': ['uuid'],
  'logseq.Editor.removeBlockProperty': ['uuid'],
  'logseq.Editor.exitEditingMode': [],
};

/** The page name LogSeq reads a spelling as: lowercase, without surrounding blanks, `#`, `[[ ]]` or `/`. */
export function storedName(spelling: string): string {
  let name = spelling.normalize('NFC').toLowerCase();
  // Each pass that changes the name shortens it, so this ends
  for (;;) {
    const next = name.trim().replace(/^(#|\[\[|\/)|(\]\]|\/)$/g, '');
    if (next === name) return name;
    name = next;
  }
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export interface Writer {
  /** The canonical path of the instance copy, where LogSeq puts what the probes write. */
  readonly graphDir: string;
  /**
   * Let the probe act on a page name without the prefix. Refused for a page that existed when the gate opened, so
   * the probe still can't touch the fixture's pages. A spelling LogSeq reads as another name (`[[x]]`, `#x`) is
   * claimed only when that name is a probe page's. Answers whether the name is now the probe's.
   */
  claim(name: string): boolean;
  /** Whether a page (lowercase name) is one the probe may act on. */
  owns(name: string): boolean;
  /** Call one gated method. Throws `WriteRefused` before the call when the target is not the probe's. */
  call<T = unknown>(method: string, args: unknown[]): Promise<T>;
  /** Append text to the file of a probe page in the copy, as an edit made outside LogSeq. */
  appendToPageFile(page: string, text: string): Promise<void>;
}

async function canonical(path: unknown): Promise<string | undefined> {
  if (typeof path !== 'string') return undefined;
  try {
    const real = await realpath(path);
    return (await stat(real)).isDirectory() ? real : undefined;
  } catch {
    return undefined;
  }
}

async function openGraphPath(client: LogseqClient): Promise<string | undefined> {
  const graph = await client.callAPI<{ path?: unknown } | null>('logseq.App.getCurrentGraph');
  return canonical(graph?.path);
}

/** Reads the facts for `refusalReason`. Makes no write, and no call at all without the opt-in. */
export async function gatherFacts(
  client: LogseqClient,
  apiUrl: string,
  root: string,
  env: Record<string, string | undefined>
): Promise<WriteTargetFacts> {
  const paths = instancePaths(await realpath(root));
  const facts: WriteTargetFacts = {
    optIn: env[WRITE_ENV],
    paths,
    record: undefined,
    apiUrl,
    copyPath: undefined,
    openGraphPath: undefined,
    hasSentinel: false,
  };
  if (facts.optIn !== '1') return facts;
  const text = await readFile(paths.record, 'utf-8').catch(() => undefined);
  facts.record = text === undefined ? undefined : parseInstanceRecord(text, paths.record);
  facts.copyPath = await canonical(paths.graph);
  // Asked only of the recorded instance, and only on an instance address: `refusalReason` refuses anything else,
  // and nothing is sent to it first (#90: never port 12315, whatever the record says)
  if (facts.record?.apiUrl !== apiUrl || !isInstanceAddress(apiUrl)) return facts;
  facts.openGraphPath = await openGraphPath(client);
  facts.hasSentinel = await stat(join(paths.graph, 'pages', `${FIXTURE_SENTINEL_PAGE}.md`)).then(
    () => true,
    () => false
  );
  return facts;
}

/**
 * Verify the target, then hand out the only writer. Throws `WriteRefused` when the graph LogSeq has open is not
 * this checkout's instance copy of the fixture, or when it already holds a page with the probe prefix.
 */
export async function openWriteGate(
  client: LogseqClient,
  apiUrl: string,
  root: string,
  env: Record<string, string | undefined> = process.env
): Promise<Writer> {
  const facts = await gatherFacts(client, apiUrl, root, env);
  const reason = refusalReason(facts);
  if (reason !== undefined) throw new WriteRefused(reason);
  const graphDir = facts.copyPath!;
  await requireFixtureGraph(client);
  // Relations, never `:find ?x .`: the HTTP API answers a single string as plain text, which is not JSON
  const rows = await client.executeDatalogQuery<Array<[string]>>('[:find ?n :where [?p :block/name ?n]]');
  const atOpen = new Set(rows.map(([name]) => name));
  const leftovers = [...atOpen].filter(isProbePage);
  if (leftovers.length > 0) {
    throw new WriteRefused(
      `the copy already holds ${leftovers.length} "${PROBE_PREFIX}" pages (an earlier run did not clean up); ` +
        'run `npx tsx scripts/logseq-instance.ts stop` and `start` for a fresh copy'
    );
  }

  const claimed = new Set<string>();
  const owns = (name: string) => {
    const lower = name.toLowerCase();
    return !atOpen.has(lower) && (isProbePage(lower) || claimed.has(lower));
  };

  /** The page a uuid belongs to: the page itself, or the block's page. `undefined` when nothing has that uuid. */
  const pageOf = async (uuid: string): Promise<string | undefined> => {
    // The uuid is checked against `UUID` first, so it can't carry query text
    const own = await client.executeDatalogQuery<Array<[string]>>(
      `[:find ?n :where [?p :block/uuid #uuid "${uuid}"] [?p :block/name ?n]]`
    );
    if (own.length > 0) return own[0][0];
    const block = await client.executeDatalogQuery<Array<[string]>>(
      `[:find ?n :where [?b :block/uuid #uuid "${uuid}"] [?b :block/page ?p] [?p :block/name ?n]]`
    );
    return block[0]?.[0];
  };

  const stillOpen = async () => {
    if ((await openGraphPath(client)) !== graphDir) throw new WriteRefused('LogSeq no longer has the instance copy open');
  };

  return {
    graphDir,
    owns,
    claim(name) {
      const lower = name.toLowerCase();
      const stored = storedName(name);
      if (atOpen.has(lower) || atOpen.has(stored) || (stored !== lower && !isProbePage(stored))) return false;
      claimed.add(lower);
      return true;
    },
    async call<T>(method: string, args: unknown[]): Promise<T> {
      const targets = GATED_METHODS[method];
      if (targets === undefined) throw new WriteRefused(`${method} is not a method the probe may call`);
      for (const [index, kind] of targets.entries()) {
        const target = args[index];
        if (typeof target !== 'string' || target === '') throw new WriteRefused(`${method} has no target`);
        const refused = new WriteRefused(`${method} targets a page the probe did not make`);
        const isUuid = UUID.test(target);
        // Some methods that take a name read a uuid-shaped one as a uuid, so what it points at must be the probe's too
        const pointedAt = isUuid ? await pageOf(target) : undefined;
        if (pointedAt !== undefined && !owns(pointedAt)) throw refused;
        // Everything else is a name, and must be the probe's. Only where LogSeq takes a uuid may a uuid be one that
        // nothing has (a removed block, a made-up one): it names nothing to write to
        if ((kind === 'name' || !isUuid) && !owns(target)) throw refused;
      }
      await stillOpen();
      return client.callAPI<T>(method, args);
    },
    async appendToPageFile(page, text) {
      const name = page.toLowerCase();
      if (!owns(name)) throw new WriteRefused('the file is of a page the probe did not make');
      const found = await client.executeDatalogQuery<Array<[string]>>(
        '[:find ?path :in $ ?n :where [?p :block/name ?n] [?p :block/file ?f] [?f :file/path ?path]]',
        name
      );
      if (found.length === 0) throw new WriteRefused('the page has no file');
      const file = await realpath(join(graphDir, found[0][0]));
      if (!file.startsWith(graphDir + sep)) throw new WriteRefused('the page file is outside the instance copy');
      await stillOpen();
      await appendFile(file, text);
    },
  };
}
