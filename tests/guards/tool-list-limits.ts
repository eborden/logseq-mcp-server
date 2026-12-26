/**
 * The limits ADR-0016 puts on the `tools/list` payload, shared by the two tests that hold a list to them:
 * `tests/guards/tool-list.test.ts` (the recorded list, tests/data/parity/tool-list.json) and
 * `tests/rust-guards/tool-list-live.test.ts` (the Rust server's own list, which is what a client receives).
 */

/**
 * Budget for `JSON.stringify(tools)`, in characters. The recorded list serializes to 15,656 across 10 tools (ADR-0039, #769), but that
 * is not what a client receives: the Rust server spells its schemas its own way (`format: "uint32"` on every count and
 * so on, which the by-meaning comparison drops, ADR-0031), and its live list serializes to 17,146 across 10 tools
 * (measured on the head of #769, a debug build, `tools/list` read over stdio, `JSON.stringify(tools).length`). So the real
 * payload has about 650 characters of headroom under this budget (about 3.8% of the live size), not the 2,100 the
 * recorded list leaves. `before_path` and `after_path` (ADR-0039) added about 450 to the live list.
 *
 * These figures drift with every `tools/list` change: they are re-measured, not maintained. The check that holds the
 * live size to the budget is `tests/rust-guards/tool-list-live.test.ts`. Re-measure before relying on the headroom.
 *
 * The history of the number is in the version of `src/tool-list.test.ts` at commit `35fa2dd3`: it was set when the list
 * was about 16,000 characters and raised once to 19,700 for the #61 caps. It was lowered to 17,800 at v2.0.0 (#499), when the
 * 16 v1 tools became 10 and the cursor was added, with the live list at 15,507 (the size at v2.0.0, not the size now; ADR-0016).
 *
 * To raise it deliberately: change this constant in the PR that grows the tool list, and say in the PR
 * description why the extra tokens are worth paying for every session.
 */
export const TOOL_LIST_BUDGET_CHARS = 17_800;

/** Rough token estimate. English text and JSON average about 4 characters per token. */
export const CHARS_PER_TOKEN = 4;
export const approxTokens = (chars: number) => Math.round(chars / CHARS_PER_TOKEN);

/** Maximum length of a tool's `description` text (the input schema is not counted). */
export const DESCRIPTION_CAP = 400;

/**
 * Tools whose descriptions are allowed to exceed the cap. Empty since #44 trimmed every description to fit.
 * Each value would be that tool's length when listed, as a ceiling, not a target: it may shrink but must not
 * grow. When you trim a listed tool below DESCRIPTION_CAP, delete its entry (a test fails on stale
 * entries). New tools get no allowance, so they must fit in the cap.
 */
export const DESCRIPTION_ALLOWANCES: Record<string, number> = {};

/**
 * ADR-0047 point 9: the memory tools together take at most this many characters of the live `tools/list`. Apart from
 * TOOL_LIST_BUDGET_CHARS: the memory tools are not counted against that one, and neither can borrow from the other.
 * The six tools share it, and only `logseq_memory_view` exists so far.
 */
export const MEMORY_TOOL_LIST_BUDGET_CHARS = 6_000;

/** The hints of ADR-0047's table, which are per tool: a client can approve `view` alone. All are closed-world. */
export const MEMORY_HINTS: Readonly<Record<string, { readOnlyHint: boolean; destructiveHint: boolean; idempotentHint: boolean }>> = {
  logseq_memory_view: { readOnlyHint: true, destructiveHint: false, idempotentHint: true },
  logseq_memory_create: { readOnlyHint: false, destructiveHint: false, idempotentHint: true },
  logseq_memory_str_replace: { readOnlyHint: false, destructiveHint: true, idempotentHint: true },
  logseq_memory_insert: { readOnlyHint: false, destructiveHint: false, idempotentHint: true },
  logseq_memory_delete: { readOnlyHint: false, destructiveHint: true, idempotentHint: true },
  logseq_memory_rename: { readOnlyHint: false, destructiveHint: true, idempotentHint: true },
};

export type ListedTool = { name: string; title?: string; description?: string; annotations?: Record<string, unknown> };

/**
 * Every way the memory tools of a list break ADR-0047's limits, one sentence each: the budget of their own, the
 * description cap with no allowance, the "Can't find" line and the hints of the table. Empty when they conform. The
 * recorded memory list and the live one are both held to it.
 */
export function memoryListViolations(tools: readonly ListedTool[]): string[] {
  const violations: string[] = [];
  const size = JSON.stringify(tools).length;
  if (size > MEMORY_TOOL_LIST_BUDGET_CHARS) {
    violations.push(
      `The memory tools are ${size} characters (about ${approxTokens(size)} tokens), over their budget of ${MEMORY_TOOL_LIST_BUDGET_CHARS}. ` +
        'Trim the descriptions or parameter docs: ADR-0047 point 9 sets the figure, and it borrows nothing from TOOL_LIST_BUDGET_CHARS.'
    );
  }
  for (const tool of tools) {
    const length = (tool.description ?? '').length;
    if (length > DESCRIPTION_CAP) {
      violations.push(`${tool.name} has a ${length}-character description, over the cap of ${DESCRIPTION_CAP}. A memory tool gets no allowance.`);
    }
    if (!/Can't find/.test(tool.description ?? '')) violations.push(`${tool.name} needs a "Can't find" line (ADR-0015).`);
    const hints = MEMORY_HINTS[tool.name];
    if (!hints) {
      violations.push(`${tool.name} is not a tool of ADR-0047's table.`);
      continue;
    }
    for (const [hint, value] of Object.entries({ ...hints, openWorldHint: false })) {
      if (tool.annotations?.[hint] !== value) violations.push(`${tool.name} must set ${hint}: ${value} (ADR-0047).`);
    }
    // The recorded projection writes `title` beside the annotations; the server sends the annotation one only
    if (typeof tool.annotations?.title !== 'string' || (tool.title !== undefined && tool.title !== tool.annotations.title)) {
      violations.push(`${tool.name} needs an annotation title, and a tool title that agrees with it.`);
    }
  }
  return violations;
}

/** Tools that read what the person has open in LogSeq: read-only, but their answer changes between calls. */
export const NON_IDEMPOTENT = ['logseq_get_current'];

/**
 * The parameter aliases of the tools that take them (BR-0008): each tool's canonical parameter, and the other names the
 * server also reads. The canonical name stays `required` in the schema and no alias is advertised. This table is
 * checked against the `ALIASES` constants in `src/tools/*\/mod.rs` by `tests/guards/tool-list.test.ts`, so it can't
 * drift from the code.
 */
export const PARAM_ALIASES: Record<string, { canonical: string; aliases: string[] }> = {
  logseq_explore_context: { canonical: 'page', aliases: ['name', 'page_name'] },
  logseq_explore_network: { canonical: 'page', aliases: ['name', 'page_name'] },
  logseq_get_block: { canonical: 'uuid', aliases: ['block_uuid'] },
  logseq_get_page: { canonical: 'page', aliases: ['name', 'page_name'] },
};
