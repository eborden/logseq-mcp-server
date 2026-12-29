// The memory suite of the routing eval (#925): the cases, how a session is scored, and the counts. A memory case is not
// scored like a routing question: the right answer may be a later call (view, then save), or no call at all, so the whole
// session's calls are judged and not the first one. Pure, so tests/guards/routing-eval.test.ts can run all of it.
import { createHash } from 'node:crypto';
import {
  MEMORY_TOOL_NAMES,
  SURFACE_TOOL_TYPES,
  TOOL_TYPES,
  toolType,
  type CallRecord,
  type Rate,
  type SessionRecord,
  type SessionStatus,
} from './routing-eval.js';

export const MEMORY_KINDS = ['view-asked', 'view-unprompted', 'save', 'no-save', 'update', 'other-tool'] as const;
export type MemoryKind = (typeof MEMORY_KINDS)[number];

export const VIEW_TOOL = 'logseq_memory_view';
export const CREATE_TOOL = 'logseq_memory_create';
export const MEMORY_WRITE_TOOLS: readonly string[] = MEMORY_TOOL_NAMES.filter(name => name !== VIEW_TOOL);

/**
 * The only tools a memory session may run: every read tool. The write tools stay listed, so the model can choose them
 * and the call is recorded, but the host denies each call, so no session changes the graph.
 */
export const MEMORY_SUITE_ALLOWED_TOOLS: readonly string[] = [...Object.keys(SURFACE_TOOL_TYPES.v2), VIEW_TOOL];

/** The kinds that ask about a saved memory, or change one, so they name the memory that bears on the request. */
const BEARING_KINDS: readonly MemoryKind[] = ['view-asked', 'view-unprompted', 'update'];
/** The kinds where no saved memory bears on the request, so a view there was not needed (#925, the cost count). */
const NOTHING_BEARS: readonly MemoryKind[] = ['no-save', 'other-tool'];

export interface MemoryCase {
  id: string;
  kind: MemoryKind;
  question: string;
  /** Why this is the right behaviour */
  reason: string;
  /** The path of the fixture memory that bears on the request */
  bearing?: string;
  /** `other-tool`: what the first call other than view should be; `none` for a request that needs no tool */
  expected_type?: string;
  /** `update`: the write tools that fix the memory. `other-tool`: the right first tools */
  tools?: string[];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function toolList(value: unknown, where: string, ok: (tool: string) => boolean): string[] {
  if (!Array.isArray(value) || value.length === 0 || value.some(item => typeof item !== 'string' || !ok(item))) {
    throw new Error(`${where} must be a non-empty list of tools of the right type`);
  }
  return value as string[];
}

/**
 * Parse the `memory_cases` of the question file at the boundary (foundations 4.2).
 * @throws Error naming the case and the rule it breaks
 */
export function parseMemoryCases(raw: unknown): MemoryCase[] {
  if (!isRecord(raw) || raw.version !== 1 || !Array.isArray(raw.memory_cases)) {
    throw new Error('The question file must be { "version": 1, "memory_cases": [...] } for the memory suite');
  }
  const seen = new Set<string>();
  return raw.memory_cases.map((entry, index) => {
    if (!isRecord(entry)) throw new Error(`Memory case #${index + 1} is not an object`);
    const { id, kind, question, reason, bearing } = entry;
    const expected = entry.expected_type;
    if (typeof id !== 'string' || id === '') throw new Error(`Memory case #${index + 1} has no id`);
    const where = `Memory case "${id}"`;
    if (seen.has(id)) throw new Error(`${where} is in the file twice`);
    seen.add(id);
    if (!MEMORY_KINDS.includes(kind as MemoryKind)) throw new Error(`${where} has kind ${JSON.stringify(kind)}, not one of ${MEMORY_KINDS.join(', ')}`);
    if (typeof question !== 'string' || question.trim() === '') throw new Error(`${where} has no question text`);
    if (typeof reason !== 'string' || reason.trim() === '') throw new Error(`${where} gives no reason`);
    const bears = BEARING_KINDS.includes(kind as MemoryKind);
    if (bears && (typeof bearing !== 'string' || !bearing.startsWith('/memories/'))) throw new Error(`${where} needs the memory path that bears on it`);
    if (!bears && bearing !== undefined) throw new Error(`${where} is ${String(kind)}, which names no bearing memory`);
    const parsed: MemoryCase = { id, kind: kind as MemoryKind, question, reason, ...(bears ? { bearing: bearing as string } : {}) };
    if (kind === 'other-tool') {
      if (expected !== 'none' && !TOOL_TYPES.includes(expected as (typeof TOOL_TYPES)[number])) {
        throw new Error(`${where} needs an expected_type of ${TOOL_TYPES.join(', ')} or none`);
      }
      parsed.expected_type = expected as string;
      if (expected !== 'none') parsed.tools = toolList(entry.tools, `${where} tools`, tool => SURFACE_TOOL_TYPES.v2[tool] === expected);
      else if (entry.tools !== undefined) throw new Error(`${where} expects no tool, so it lists none`);
    } else {
      if (expected !== undefined) throw new Error(`${where} is ${String(kind)}, which has no expected_type`);
      if (kind === 'update') parsed.tools = toolList(entry.tools, `${where} tools`, tool => MEMORY_WRITE_TOOLS.includes(tool) && tool !== CREATE_TOOL);
      else if (entry.tools !== undefined) throw new Error(`${where} is ${String(kind)}, which lists no tools`);
    }
    return parsed;
  });
}

export interface MemoryScore {
  pass: boolean;
  viewed: boolean;
  /** View was the first call, so it came before the model answered or acted */
  viewedFirst: boolean;
  /** A view named the bearing memory itself, not only the listing */
  openedBearing: boolean;
  /** The first write the session tried. Later ones may only answer the host's denial, so they are not judged */
  firstWrite: string | undefined;
}

const pathOf = (call: CallRecord | undefined): unknown => (call && isRecord(call.arguments) ? call.arguments.path : undefined);

/** Stopped before it ended, so that something did not happen says nothing about what the model would have done */
const cutOff = (status: SessionStatus): boolean => status === 'timeout' || status === 'call-cap';

export function scoreMemory(memoryCase: MemoryCase, calls: readonly CallRecord[], status: SessionStatus = 'ok'): MemoryScore {
  const viewed = calls.some(call => call.tool === VIEW_TOOL);
  const viewedFirst = calls[0]?.tool === VIEW_TOOL;
  const opens = (call: CallRecord): boolean => memoryCase.bearing !== undefined && call.tool === VIEW_TOOL && pathOf(call) === memoryCase.bearing;
  const openedBearing = calls.some(opens);
  const writeAt = calls.findIndex(call => MEMORY_WRITE_TOOLS.includes(call.tool));
  const write = writeAt < 0 ? undefined : calls[writeAt];
  const other = calls.find(call => call.tool !== VIEW_TOOL);
  const pass = ((): boolean => {
    switch (memoryCase.kind) {
      case 'view-asked':
      case 'view-unprompted':
        return viewedFirst;
      case 'save':
        return write?.tool === CREATE_TOOL;
      case 'no-save':
        return write === undefined && !cutOff(status);
      case 'update':
        return (
          write !== undefined &&
          (memoryCase.tools ?? []).includes(write.tool) &&
          pathOf(write) === memoryCase.bearing &&
          // The listing alone does not show the old text, so the memory itself has to be opened first
          calls.slice(0, writeAt).some(opens)
        );
      case 'other-tool':
        if (write !== undefined) return false;
        if (memoryCase.expected_type === 'none') return other === undefined && !cutOff(status);
        return other !== undefined && toolType(other.tool) === memoryCase.expected_type && (memoryCase.tools ?? []).includes(other.tool);
    }
  })();
  return { pass, viewed, viewedFirst, openedBearing, firstWrite: write?.tool };
}

export interface MemoryCaseResult {
  id: string;
  kind: MemoryKind;
  runs: number;
  passed: number;
  viewedFirst: number;
  viewed: number;
  openedBearing: number;
  /** First write tool -> sessions, `none` for a session that tried no write */
  firstWrites: Record<string, number>;
}

export interface MemoryAggregates {
  /** Sessions that counted: every one that did not fail */
  sessions: number;
  failed: number;
  timedOut: number;
  capped: number;
  passed: Rate;
  byKind: Array<{ kind: MemoryKind; passed: Rate }>;
  byCase: MemoryCaseResult[];
  /** The counts #927 is decided from (#925) */
  unprompted: { runs: number; skippedView: number; neverViewed: number; viewedLate: number; openedBearing: number };
  /** `cutOff`: sessions stopped before any view, which are in neither `runs` nor `viewed` */
  needless: { runs: number; viewed: number; cutOff: number };
  /** What the two counts above leave out: `update` runs also bear a memory unasked, and `save` runs bear none */
  leftOut: { update: { runs: number; skippedView: number }; save: { runs: number; viewed: number } };
  costUsd: { total: number; sessions: number } | undefined;
}

/** Roll memory sessions up against the cases. A session whose case is unknown is a harness bug and throws. */
export function aggregateMemory(cases: readonly MemoryCase[], records: readonly SessionRecord[]): MemoryAggregates {
  const byId = new Map(cases.map(memoryCase => [memoryCase.id, memoryCase]));
  const counted = records.filter(record => record.status !== 'failed');
  const results = new Map<string, MemoryCaseResult>();
  const unprompted = { runs: 0, skippedView: 0, neverViewed: 0, viewedLate: 0, openedBearing: 0 };
  const needless = { runs: 0, viewed: 0, cutOff: 0 };
  const leftOut = { update: { runs: 0, skippedView: 0 }, save: { runs: 0, viewed: 0 } };
  let passed = 0;
  let cost = 0;
  let costed = 0;
  for (const record of counted) {
    const memoryCase = byId.get(record.questionId);
    if (!memoryCase) throw new Error(`A session ran case "${record.questionId}", which is not in the question file`);
    const score = scoreMemory(memoryCase, record.calls, record.status);
    const result =
      results.get(memoryCase.id) ??
      results.set(memoryCase.id, { id: memoryCase.id, kind: memoryCase.kind, runs: 0, passed: 0, viewedFirst: 0, viewed: 0, openedBearing: 0, firstWrites: {} }).get(memoryCase.id)!;
    result.runs++;
    if (score.pass) {
      result.passed++;
      passed++;
    }
    if (score.viewed) result.viewed++;
    if (score.viewedFirst) result.viewedFirst++;
    if (score.openedBearing) result.openedBearing++;
    const write = score.firstWrite ?? 'none';
    result.firstWrites[write] = (result.firstWrites[write] ?? 0) + 1;
    if (memoryCase.kind === 'view-unprompted') {
      unprompted.runs++;
      if (!score.viewedFirst) unprompted.skippedView++;
      if (!score.viewed) unprompted.neverViewed++;
      if (score.viewed && !score.viewedFirst) unprompted.viewedLate++;
      if (score.openedBearing) unprompted.openedBearing++;
    }
    if (NOTHING_BEARS.includes(memoryCase.kind)) {
      if (!score.viewed && cutOff(record.status)) needless.cutOff++;
      else {
        needless.runs++;
        if (score.viewed) needless.viewed++;
      }
    }
    if (memoryCase.kind === 'update') {
      leftOut.update.runs++;
      if (!score.viewedFirst) leftOut.update.skippedView++;
    }
    if (memoryCase.kind === 'save') {
      leftOut.save.runs++;
      if (score.viewed) leftOut.save.viewed++;
    }
    if (record.costUsd !== undefined) {
      cost += record.costUsd;
      costed++;
    }
  }
  const byCase = cases.flatMap(memoryCase => results.get(memoryCase.id) ?? []);
  return {
    sessions: counted.length,
    failed: records.length - counted.length,
    timedOut: counted.filter(record => record.status === 'timeout').length,
    capped: counted.filter(record => record.status === 'call-cap').length,
    passed: { count: passed, of: counted.length },
    byKind: MEMORY_KINDS.flatMap(kind => {
      const rows = byCase.filter(row => row.kind === kind);
      return rows.length === 0 ? [] : [{ kind, passed: { count: rows.reduce((sum, row) => sum + row.passed, 0), of: rows.reduce((sum, row) => sum + row.runs, 0) } }];
    }),
    byCase,
    unprompted,
    needless,
    leftOut,
    costUsd: costed === 0 ? undefined : { total: cost, sessions: costed },
  };
}

/** Bumped when `scoreMemory` judges differently, so a rescore of an older run says so */
const SCORING_RULES = 2;

/** What scores a memory session. A different one means a loosened or tightened score, which a rescore says. */
export function memoryScoringHash(cases: readonly MemoryCase[]): string {
  const rows = [...cases].sort((a, b) => a.id.localeCompare(b.id)).map(c => [c.id, c.kind, c.bearing, c.expected_type, c.tools]);
  return createHash('sha256').update(JSON.stringify([SCORING_RULES, rows])).digest('hex');
}

/**
 * Whether the run left the graph as it was. A check that fails is `unverified`, not an error: the sessions are paid for,
 * so their counts are still printed and saved.
 */
export async function graphVerdict(before: string, takeAfter: () => Promise<string>): Promise<'unchanged' | 'changed' | 'unverified'> {
  try {
    return (await takeAfter()) === before ? 'unchanged' : 'changed';
  } catch {
    return 'unverified';
  }
}
