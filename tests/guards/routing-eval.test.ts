import { readdirSync, readFileSync } from 'node:fs';
import { mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { assertOutPathSafe, claudeArgs, DEFAULT_MODEL, hostEnv, LIMITS, loadSkillText, parseOptions, prepareHarness, skillHash } from '../../scripts/lib/routing-eval-host.js';
import { parseSavedRun, reconcile, SAVED_RUN_VERSION, scoringHash, textHash } from '../../scripts/lib/routing-eval-saved.js';
import {
  aggregateMemory,
  GLOBAL_FOLDER,
  graphVerdict,
  MEMORY_KINDS,
  MEMORY_PROJECT,
  MEMORY_SUITE_ALLOWED_TOOLS,
  MEMORY_WRITE_TOOLS,
  memoryScoringHash,
  parseMemoryCases,
  PROJECT_FOLDER,
  scoreMemory,
  type MemoryKind,
} from '../../scripts/lib/routing-eval-memory.js';
import {
  aggregate,
  callType,
  detectSurface,
  isSchemaError,
  logseqToolName,
  MEMORY_TOOL_NAMES,
  parseQuestions,
  SessionTrace,
  SURFACE_TOOL_TYPES,
  TOOL_TYPES,
  toolType,
  type CallRecord,
  type Question,
  type SessionRecord,
  type ToolType,
} from '../../scripts/lib/routing-eval.js';

/** The question file and the arithmetic behind scripts/routing-eval.ts (#487). The runner itself needs a model and an instance. */

const root = join(__dirname, '..', '..');
const questionsPath = join(root, 'tests', 'fixtures', 'routing-eval', 'questions.json');
const questions = parseQuestions(JSON.parse(readFileSync(questionsPath, 'utf8')));

describe('tests/fixtures/routing-eval/questions.json', () => {
  it('holds 33 to 45 questions, at least 3 of every type', () => {
    // 11 intents x 3 = 33, plus 3 for page-names (#514), 3 boundary questions (#511) and a fourth topic question (explore-topic-4, #514) = 40. The cap is a cost bound: 45 questions x 3 runs is 135 sessions, about $1.90, under the $3 default --max-total-usd
    expect(questions.length).toBeGreaterThanOrEqual(33);
    expect(questions.length).toBeLessThanOrEqual(45);
    for (const type of TOOL_TYPES) {
      expect(questions.filter(question => question.expected_type === type).length, type).toBeGreaterThanOrEqual(3);
    }
  });

  it('holds at least 3 questions for every intent #487 lists', () => {
    // The minimum is per intent, not per type (#511). These are the 11 intents of #487's "Cover every type" list.
    const listed = [
      'page-by-name',
      'block-by-uuid',
      'this-page',
      'keyword',
      'property-value',
      'blocks-linking-two-pages',
      'topic',
      'how-two-pages-connect',
      'change-over-time',
      'what-happened-in-a-period',
      'proposed-link-pass',
    ];
    expect(listed).toHaveLength(11);
    for (const intent of listed) {
      expect(questions.filter(question => question.intent === intent).length, intent).toBeGreaterThanOrEqual(3);
    }
  });

  it('covers the intents beyond #487\'s list, each with one expected type so a report row can show it', () => {
    // The boundary intents are split by direction (#511 review), so a find miss and an explore hit don't pool into one row.
    const counts: Record<string, number> = { 'find-boundary': 1, 'explore-boundary': 2 };
    for (const [intent, count] of Object.entries(counts)) expect(questions.filter(question => question.intent === intent).length, intent).toBe(count);
    // page-names is outside #487's list of 11 but gets the same minimum (#514): a fuzzy name, an exact check across names, a property ask
    expect(questions.filter(question => question.intent === 'page-names').length, 'page-names').toBeGreaterThanOrEqual(3);
    for (const intent of new Set(questions.map(question => question.intent))) {
      expect(new Set(questions.filter(question => question.intent === intent).map(question => question.expected_type)).size, `${intent} mixes expected types`).toBe(1);
    }
  });

  // The pin: widening a question's accepted types or tools, changing its expected type or intent, dropping the mark, or rewording the question
  // or its reason fails (#511, #514). find-boundary-1 is a list of hits (find). The two explore boundary ones read like a find but ask what something
  // is or how it connects. explore-topic-4 is a backlinks ask, which ADR-0037 folds into explore (maintainer decision, #514). A reworded ground-truth
  // question is a different question, so it takes an edit here and a new baseline run.
  const pinned: Record<string, { type: ToolType; intent: string; text: string; reason: string; v1: string[]; v2: string[] }> = {
    'find-boundary-1': { type: 'find', intent: 'find-boundary', text: 'Which blocks in my notes bring up project atlas?', reason: "ADR-0037's boundary test: the answer is a list of hits", v1: ['logseq_search_blocks'], v2: ['logseq_find_blocks'] },
    'explore-boundary-1': { type: 'explore', intent: 'explore-boundary', text: 'Where does Bob stand on project atlas?', reason: "ADR-0037's boundary test: the answer is what Bob's part", v1: ['logseq_build_context', 'logseq_get_context_for_query'], v2: ['logseq_explore_context'] },
    'explore-boundary-2': { type: 'explore', intent: 'explore-boundary', text: 'Where does project borealis stand, going by my notes?', reason: "ADR-0037's boundary test: the answer is where project borealis stands", v1: ['logseq_build_context', 'logseq_get_context_for_query'], v2: ['logseq_explore_context'] },
    'explore-topic-4': { type: 'explore', intent: 'topic', text: 'What links to Bob?', reason: 'ADR-0037 folds get_backlinks into explore_context', v1: ['logseq_get_backlinks'], v2: ['logseq_explore_context'] },
  };

  /** What is wrong with the ground-truth questions of a list, as messages; empty when they are exactly the pinned ones. */
  function groundTruthProblems(list: readonly Question[]): string[] {
    const problems: string[] = [];
    const marked = list.filter(question => question.ground_truth === true).map(question => question.id).sort();
    if (JSON.stringify(marked) !== JSON.stringify(Object.keys(pinned).sort())) problems.push(`marked: ${marked.join(', ')}`);
    for (const [id, pin] of Object.entries(pinned)) {
      const question = list.find(candidate => candidate.id === id);
      if (question === undefined) {
        problems.push(`${id} is gone`);
        continue;
      }
      const reason = question.ground_truth_reason ?? '';
      if (question.expected_type !== pin.type) problems.push(`${id} expected_type`);
      if (question.intent !== pin.intent) problems.push(`${id} intent`);
      if (question.question !== pin.text) problems.push(`${id} text`);
      if (!reason.includes(pin.reason) || !reason.includes('ADR-0037')) problems.push(`${id} reason`);
      if (JSON.stringify(question.v1_tools) !== JSON.stringify(pin.v1)) problems.push(`${id} v1_tools`);
      if (JSON.stringify(question.v2_tools) !== JSON.stringify(pin.v2)) problems.push(`${id} v2_tools`);
      for (const [surface, tools] of [['v1', question.v1_tools], ['v2', question.v2_tools]] as const) {
        for (const tool of tools) {
          // No tool of another type, and none typed by mode (search_by_relationship), so the accepted type is exactly one
          if (SURFACE_TOOL_TYPES[surface][tool] !== pin.type || tool === 'logseq_search_by_relationship') problems.push(`${id} ${tool}`);
        }
      }
    }
    return problems;
  }

  it('keeps the ground-truth questions exactly as ADR-0037 settles them, each accepting one type only', () => {
    expect(groundTruthProblems(questions)).toEqual([]);
  });

  it('fails the ground-truth pins when a question is widened, retyped, unmarked, reworded or loses its reason', () => {
    const change = (id: string, edit: (question: Question) => Question): Question[] => questions.map(question => (question.id === id ? edit(question) : question));
    for (const id of Object.keys(pinned)) {
      const otherType = pinned[id].type === 'find' ? 'logseq_build_context' : 'logseq_search_blocks';
      const mutations: Record<string, Question[]> = {
        widened: change(id, question => ({ ...question, v1_tools: [...question.v1_tools, otherType] })),
        widenedV2: change(id, question => ({ ...question, v2_tools: [...question.v2_tools, 'logseq_find_pages'] })),
        modeTyped: change(id, question => ({ ...question, v1_tools: [...question.v1_tools, 'logseq_search_by_relationship'] })),
        retyped: change(id, question => ({ ...question, expected_type: pinned[id].type === 'find' ? 'explore' : 'find' })),
        reintent: change(id, question => ({ ...question, intent: `${question.intent}-x` })),
        unmarked: change(id, question => ({ ...question, ground_truth: undefined })),
        reworded: change(id, question => ({ ...question, question: `${question.question} Please.` })),
        noReason: change(id, question => ({ ...question, ground_truth_reason: 'ADR-0037' })),
      };
      for (const [name, mutated] of Object.entries(mutations)) expect(groundTruthProblems(mutated), `${id} ${name}`).not.toEqual([]);
    }
    // A fifth marked question is a change too
    expect(groundTruthProblems(questions.map(question => (question.id === 'get-page-1' ? { ...question, ground_truth: true as const } : question)))).not.toEqual([]);
  });

  it('rejects a ground-truth question that widens its accepted types or leaves out its reason', () => {
    const base = { id: 'q', intent: 'i', expected_type: 'find', question: 'Q?', v1_tools: ['logseq_search_blocks'], v2_tools: ['logseq_find_blocks'], ground_truth: true, ground_truth_reason: 'ADR-0037' };
    const parse = (extra: Record<string, unknown>) => parseQuestions({ version: 1, questions: [{ ...base, ...extra }] });
    expect(() => parse({})).not.toThrow();
    expect(() => parse({ v1_tools: ['logseq_search_blocks', 'logseq_build_context'] })).toThrow('expects find');
    expect(() => parse({ v2_tools: ['logseq_explore_context'] })).toThrow('expects find');
    expect(() => parse({ ground_truth_reason: undefined })).toThrow('ground_truth_reason');
    expect(() => parse({ ground_truth: undefined })).toThrow('not marked ground_truth');
    expect(() => parse({ ground_truth: false })).toThrow('true or absent');
    // The mode-typed tool is explore work only in one mode, so an ordinary question may list it and a ground-truth one may not
    const explore = { ...base, expected_type: 'explore', v1_tools: ['logseq_search_by_relationship'], v2_tools: ['logseq_explore_network'] };
    expect(() => parseQuestions({ version: 1, questions: [{ ...explore, ground_truth: undefined, ground_truth_reason: undefined }] })).not.toThrow();
    expect(() => parseQuestions({ version: 1, questions: [explore] })).toThrow('expects explore');
  });

  it('asks in the user\'s words, never with a tool\'s own verb', () => {
    // A question that says "search", "find", "open" or "check" hands the model the tool name (#504 review)
    const verbs = /\b(search|searches|find|finds|open|opens|fetch|fetches|verify|verifies|check|checks|get|gets|list|lists|read|query|queries|look up|lookup)\b/i;
    for (const question of questions) expect(question.question.match(verbs)?.[0], question.id).toBeUndefined();
  });

  it('names a block uuid only when the fixture graph holds it', () => {
    const files = ['pages', 'journals'].flatMap(dir =>
      readdirSync(join(root, 'tests', 'fixtures', 'graph', dir)).map(name => readFileSync(join(root, 'tests', 'fixtures', 'graph', dir, name), 'utf8'))
    );
    const graph = files.join('\n');
    for (const question of questions) {
      for (const uuid of question.question.match(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g) ?? []) {
        // The check-links questions quote a uuid inside a ref; it still has to be a fixture block
        expect(graph.includes(uuid), `${question.id}: ${uuid}`).toBe(true);
      }
    }
  });

  it('keeps Dave out of the fixture graph, since find-pages-2 asks which of four names are missing', () => {
    // Carol is a file-less stub that other pages link to; Dave must have no page, link, alias or mention (#514)
    const names = ['pages', 'journals'].flatMap(dir => readdirSync(join(root, 'tests', 'fixtures', 'graph', dir)));
    expect(names.filter(name => /dave/i.test(name))).toEqual([]);
    const graph = ['pages', 'journals']
      .flatMap(dir => readdirSync(join(root, 'tests', 'fixtures', 'graph', dir)).map(name => readFileSync(join(root, 'tests', 'fixtures', 'graph', dir, name), 'utf8')))
      .join('\n');
    expect(graph).not.toMatch(/dave/i);
    expect(questions.find(question => question.id === 'find-pages-2')?.question).toMatch(/\bDave\b/);
  });

  it('lists, for each question, tools of its own type on both surfaces', () => {
    // parseQuestions throws for a tool that is not on the surface or has another type; this pins that it does
    const base = { id: 'q', intent: 'i', expected_type: 'get', question: 'Q?', v1_tools: ['logseq_get_page'], v2_tools: ['logseq_get_page'] };
    expect(() => parseQuestions({ version: 1, questions: [base] })).not.toThrow();
    expect(() => parseQuestions({ version: 1, questions: [{ ...base, v1_tools: ['logseq_search_blocks'] }] })).toThrow('expects get');
    expect(() => parseQuestions({ version: 1, questions: [{ ...base, v2_tools: ['logseq_get_page_outline'] }] })).toThrow('not a v2 tool');
    expect(() => parseQuestions({ version: 1, questions: [base, base] })).toThrow('used twice');
    expect(() => parseQuestions({ version: 1, questions: [{ ...base, expected_type: 'read' }] })).toThrow('expected_type');
  });

  it('knows the type of every tool the recorded tool list holds', () => {
    // The recorded list moves from the v1 names to the v2 ones, one rename per PR (#500); either way the eval knows each
    const recorded = JSON.parse(readFileSync(join(root, 'tests', 'data', 'parity', 'tool-list.json'), 'utf8')) as Array<{ name: string }>;
    expect(recorded.length).toBeGreaterThan(0);
    for (const { name } of recorded) expect(toolType(name), name).toBeDefined();
  });
});

describe('the tool-type maps against ADR-0037', () => {
  // The surface table: | type | `logseq_tool` | takes | replaces |
  const adr = readFileSync(join(root, 'docs', 'adr', '0037-tool-taxonomy-get-find-explore-check.md'), 'utf8');
  const rows = adr
    .split('\n')
    .filter(line => /^\| (get|find|explore|check) \| `logseq_[a-z_]+` \|/.test(line))
    .map(line => {
      const cells = line.split(' | ').map(cell => cell.replace(/^\||\|$/g, '').trim());
      return { type: cells[0] as ToolType, tool: cells[1].replace(/`/g, ''), replaces: [...cells[cells.length - 1].matchAll(/`([a-z_]+)`/g)].map(match => match[1]) };
    });

  it('finds the ten v2 rows', () => {
    expect(rows.map(row => row.tool).sort()).toEqual(Object.keys(SURFACE_TOOL_TYPES.v2).sort());
  });

  it('gives each v2 tool the type of its row', () => {
    for (const row of rows) expect(SURFACE_TOOL_TYPES.v2[row.tool], row.tool).toBe(row.type);
  });

  it('gives each v1 tool the type of the tool that replaces it, but for search_by_relationship, which splits by mode', () => {
    const replacedBy = new Map<string, ToolType[]>();
    for (const row of rows) {
      for (const name of row.replaces) {
        const v1 = `logseq_${name}`;
        if (SURFACE_TOOL_TYPES.v1[v1] !== undefined) replacedBy.set(v1, [...(replacedBy.get(v1) ?? []), row.type]);
      }
    }
    // Every v1 tool is named in some row, and the row's type is its type
    expect([...replacedBy.keys()].sort()).toEqual(Object.keys(SURFACE_TOOL_TYPES.v1).sort());
    for (const [v1, types] of replacedBy) {
      if (v1 === 'logseq_search_by_relationship') {
        // The `references` mode goes to find_blocks and `connected-within` to explore_network (callType types the call by mode)
        expect(new Set(types), v1).toEqual(new Set<ToolType>(['find', 'explore']));
      } else {
        expect(types, v1).toEqual([SURFACE_TOOL_TYPES.v1[v1]]);
      }
    }
  });
});

describe('the runner stays on the fixture', () => {
  const runner = readFileSync(join(root, 'scripts', 'routing-eval.ts'), 'utf8');
  const main = runner.slice(runner.indexOf('async function main'));

  it('refuses a personal or non-fixture graph before it builds the harness or starts a session', () => {
    const order = ['resolveFixtureConfigPath(', 'assertNotPersonalLogseq(config.apiUrl)', 'requireFixtureGraph(', 'prepareHarness(', 'runSession('].map(token => main.indexOf(token));
    expect(order.every(index => index >= 0), `all five calls in main: ${order}`).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
  });

  it('has no fallback to the personal config', () => {
    expect(runner).not.toMatch(/resolveConfigPath\b/);
    expect(runner).not.toContain("'.logseq-mcp'");
    expect(runner).not.toContain('logseq-mcp/config.json');
  });

  it('checks --out before any session starts', () => {
    expect(main.indexOf('assertOutPathSafe(')).toBeGreaterThanOrEqual(0);
    expect(main.indexOf('assertOutPathSafe(')).toBeLessThan(main.indexOf('runSession('));
  });
});

describe('the options and the host (scripts/lib/routing-eval-host.ts)', () => {
  it('pins the default model id, not a floating alias', () => {
    expect(DEFAULT_MODEL).toBe('claude-sonnet-5-5');
    expect(parseOptions([]).model).toBe(DEFAULT_MODEL);
    expect(parseOptions(['--model', 'x']).model).toBe('x');
  });

  it('bounds the run: every option has a maximum, and the total spend has a small default', () => {
    expect(parseOptions([])).toMatchObject({ runs: 3, concurrency: 2, maxCalls: 6, maxBudgetUsd: 0.15, maxTotalUsd: 3 });
    const limits: Array<[string, number]> = [
      ['--runs', LIMITS.runs],
      ['--concurrency', LIMITS.concurrency],
      ['--timeout-ms', LIMITS.timeoutMs],
      ['--max-calls', LIMITS.maxCalls],
      ['--max-budget-usd', LIMITS.maxBudgetUsd],
      ['--max-total-usd', LIMITS.maxTotalUsd],
    ];
    for (const [flag, max] of limits) {
      expect(() => parseOptions([flag, String(max)]), `${flag} at its maximum`).not.toThrow();
      expect(() => parseOptions([flag, String(max + 1)]), `${flag} past its maximum`).toThrow(flag);
      expect(() => parseOptions([flag, '0']), `${flag} at zero`).toThrow(flag);
      expect(() => parseOptions([flag, 'abc']), `${flag} not a number`).toThrow(flag);
      expect(() => parseOptions([flag]), `${flag} with no value`).toThrow('needs a value');
    }
    expect(() => parseOptions(['--runs', '1.5'])).toThrow('whole number');
    expect(() => parseOptions(['--surface', 'v3'])).toThrow('v1 or v2');
    expect(() => parseOptions(['--nope'])).toThrow('Unknown option');
  });

  it('starts every session with no built-in tool, no other server, no settings and no saved session', () => {
    const args = claudeArgs({ model: 'm', maxBudgetUsd: 0.1 }, '/tmp/mcp.json');
    const after = (flag: string) => args[args.indexOf(flag) + 1];
    expect(after('--tools')).toBe('');
    expect(args).toContain('--strict-mcp-config');
    expect(args).toContain('--disable-slash-commands');
    expect(args).toContain('--no-session-persistence');
    expect(after('--setting-sources')).toBe('');
    expect(after('--mcp-config')).toBe('/tmp/mcp.json');
    expect(after('--allowedTools')).toBe('mcp__logseq');
    expect(after('--permission-mode')).toBe('dontAsk');
    expect(after('--max-budget-usd')).toBe('0.1');
    expect(after('--model')).toBe('m');
  });

  it('adds a skill to the system prompt only when --skill names one (#497)', async () => {
    expect(parseOptions([]).skill).toBeUndefined();
    expect(parseOptions(['--skill', 'skills/x']).skill).toBe('skills/x');
    expect(() => parseOptions(['--skill'])).toThrow('needs a value');
    expect(claudeArgs({ model: 'm', maxBudgetUsd: 0.1 }, '/tmp/mcp.json')).not.toContain('--append-system-prompt');
    const withSkill = claudeArgs({ model: 'm', maxBudgetUsd: 0.1 }, '/tmp/mcp.json', 'the body');
    expect(withSkill[withSkill.indexOf('--append-system-prompt') + 1]).toBe('the body');
    const dir = await mkdtemp(join(tmpdir(), 'routing-eval-skill-'));
    try {
      await writeFile(join(dir, 'SKILL.md'), '---\nname: x\ndescription: y\n---\n\n# Body\n\ntext\n');
      expect(await loadSkillText(dir)).toBe('# Body\n\ntext');
      await writeFile(join(dir, 'SKILL.md'), '---\nname: x\n---\n');
      await expect(loadSkillText(dir)).rejects.toThrow('no body');
      await expect(loadSkillText(join(dir, 'missing'))).rejects.toThrow('no readable SKILL.md');
      // CRLF endings, and a closing fence that ends the file, are stripped too, so front matter never reaches the prompt
      await writeFile(join(dir, 'SKILL.md'), '---\r\nname: x\r\n---\r\n\r\n# Body\r\n');
      expect(await loadSkillText(dir)).toBe('# Body');
      await writeFile(join(dir, 'SKILL.md'), '---\nname: x\n---');
      await expect(loadSkillText(dir)).rejects.toThrow('no body');
      await writeFile(join(dir, 'SKILL.md'), '---\nname: x\n\n# Body\n');
      await expect(loadSkillText(dir)).rejects.toThrow('never closes');
      expect(skillHash('a')).toMatch(/^[0-9a-f]{12}$/);
      expect(skillHash('a')).not.toBe(skillHash('b'));
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  it('gives the host no personal server config, and turns CLAUDE.md files and memory off', () => {
    const env = hostEnv({ LOGSEQ_MCP_CONFIG: '/home/me/.logseq-mcp/config.json', LOGSEQ_MCP_TIPS: 'off', LOGSEQ_MCP_NOW: '1', CLAUDE_PROJECT_DIR: '/home/me/work', PATH: '/bin' });
    expect(env).toEqual({ PATH: '/bin', CLAUDE_CODE_DISABLE_CLAUDE_MDS: '1', CLAUDE_CODE_DISABLE_AUTO_MEMORY: '1' });
  });

  it('writes the server config and the MCP config as 0600 files with a home of their own', async () => {
    const parent = await mkdtemp(join(tmpdir(), 'routing-eval-test-'));
    try {
      const harness = await prepareHarness({ apiUrl: 'http://127.0.0.1:12399', authToken: 'fixture-token' }, '/bin/server', parent, 'darwin');
      for (const path of [harness.serverConfigPath, harness.mcpConfigPath]) expect((await stat(path)).mode & 0o777, path).toBe(0o600);
      const mcp = JSON.parse(await readFile(harness.mcpConfigPath, 'utf8')) as { mcpServers: Record<string, { command: string; env: Record<string, string> }> };
      const server = mcp.mcpServers.logseq;
      expect(server.command).toBe('/bin/server');
      expect(server.env.LOGSEQ_MCP_CONFIG).toBe(harness.serverConfigPath);
      expect(server.env.HOME).not.toBe(process.env.HOME);
      expect(server.env.HOME).toContain(harness.dir);
      expect(server.env.CFFIXED_USER_HOME).toBe(server.env.HOME);
      expect(JSON.parse(await readFile(harness.serverConfigPath, 'utf8'))).toEqual({ apiUrl: 'http://127.0.0.1:12399', authToken: 'fixture-token' });
      expect(harness.cwd.startsWith(harness.dir)).toBe(true);
    } finally {
      await rm(parent, { recursive: true, force: true });
    }
  });

  it('refuses an --out path inside the repo that git does not ignore', () => {
    const repo = '/repo';
    const none = () => false;
    expect(() => assertOutPathSafe('/repo/routing.json', repo, none)).toThrow('git does not ignore it');
    expect(() => assertOutPathSafe('/repo/sub/dir/out.json', repo, none)).toThrow('inside the repo');
    expect(() => assertOutPathSafe('/repo/.logseq-instance/x.json', repo, path => path.includes('.logseq-instance'))).not.toThrow();
    expect(() => assertOutPathSafe('/tmp/outside.json', repo, none)).not.toThrow();
    expect(() => assertOutPathSafe('/repo-sibling/out.json', repo, none)).not.toThrow();
  });

  // The patterns that make a path under .logseq-instance/ or named routing-eval-*.json safe are held by
  // tests/guards/repo-hygiene.test.ts (RAW_OUTPUT_RULES).
});

describe('the saved run (scripts/lib/routing-eval-saved.ts)', () => {
  const sample = questions.slice(0, 3);
  const session = (questionId: string, extra: Record<string, unknown> = {}) => ({ questionId, run: 1, status: 'ok', calls: [], ...extra });
  const saved = (sessions: unknown[], extra: Record<string, unknown> = {}) => ({
    version: SAVED_RUN_VERSION,
    surface: 'v1',
    models: ['m'],
    textHash: textHash(questions),
    scoringHash: scoringHash(questions),
    planned: sessions.length,
    stoppedEarly: false,
    sessions,
    ...extra,
  });

  it('hashes the question texts and the scoring apart', () => {
    const changedList = questions.map((question, i) => (i === 0 ? { ...question, v1_tools: [...question.v1_tools, 'logseq_list_pages'] } : question));
    const changedText = questions.map((question, i) => (i === 0 ? { ...question, question: question.question + ' Please.' } : question));
    expect(scoringHash(changedList)).not.toBe(scoringHash(questions));
    expect(textHash(changedList)).toBe(textHash(questions));
    expect(textHash(changedText)).not.toBe(textHash(questions));
    expect(scoringHash(changedText)).toBe(scoringHash(questions));
    expect(scoringHash([...questions].reverse())).toBe(scoringHash(questions));
  });

  it('parses a file at the boundary instead of casting it', () => {
    expect(parseSavedRun(saved([session('a', { costUsd: 0.5 })])).sessions).toHaveLength(1);
    expect(() => parseSavedRun(null)).toThrow('not an object');
    expect(() => parseSavedRun(saved([], { version: 1 }))).toThrow('version');
    expect(() => parseSavedRun(saved([], { surface: 'v3' }))).toThrow('surface');
    expect(() => parseSavedRun(saved([], { textHash: undefined }))).toThrow('hashes');
    expect(() => parseSavedRun(saved([], { planned: -1 }))).toThrow('planned');
    expect(parseSavedRun(saved([])).skillHash).toBeUndefined();
    expect(parseSavedRun(saved([], { skillHash: 'abc' })).skillHash).toBe('abc');
    expect(() => parseSavedRun(saved([], { skillHash: 5 }))).toThrow('skillHash');
    expect(() => parseSavedRun(saved([], { stoppedEarly: 'no' }))).toThrow('stoppedEarly');
    expect(() => parseSavedRun(saved([{ questionId: 'a', run: 1, status: 'ok' }]))).toThrow('calls');
    expect(() => parseSavedRun(saved([session('a', { status: 'weird' })]))).toThrow('status');
    expect(() => parseSavedRun(saved([session('a', { run: 0 })]))).toThrow('run');
    expect(() => parseSavedRun(saved([session('a', { calls: [{ tool: 'x' }] })]))).toThrow('isError');
    expect(() => parseSavedRun(saved([session('a', { costUsd: 'free' })]))).toThrow('cost');
  });

  it('reconciles a run with the questions: strays fail, missing sessions are named, a list change is flagged', () => {
    const ids = sample.map(question => question.id);
    const full = parseSavedRun(saved(ids.map(id => session(id))));
    const ok = reconcile(full, sample, questions, true);
    expect(ok.unanswered).toEqual([]);
    expect(ok.scoringChanged).toBe(false);

    const partial = parseSavedRun(saved([session(ids[0])]));
    expect(reconcile(partial, sample, questions, true).unanswered).toEqual([ids[1], ids[2]]);

    const stray = parseSavedRun(saved([session(ids[0]), session('gone')]));
    expect(() => reconcile(stray, questions, questions, false)).toThrow('gone');
    // --only narrows both sides on purpose
    expect(reconcile(stray, sample, questions, true).sessions).toHaveLength(1);

    const loosened = questions.map((question, i) => (i === 0 ? { ...question, v1_tools: [...question.v1_tools, 'logseq_list_pages'] } : question));
    expect(reconcile(full, sample, loosened, true).scoringChanged).toBe(true);

    const reworded = questions.map((question, i) => (i === 0 ? { ...question, question: 'Something else?' } : question));
    expect(() => reconcile(full, sample, reworded, true)).toThrow('texts or ids changed');
  });
});

describe('tool types', () => {
  it('knows the 16 v1 tools and the 10 v2 tools', () => {
    expect(Object.keys(SURFACE_TOOL_TYPES.v1)).toHaveLength(16);
    expect(Object.keys(SURFACE_TOOL_TYPES.v2)).toHaveLength(10);
    expect(Object.keys(SURFACE_TOOL_TYPES.v2).every(name => /^logseq_(get|find|explore|check)_/.test(name))).toBe(true);
    expect(toolType('logseq_query_by_date_range')).toBe('explore');
    expect(toolType('logseq_find_blocks')).toBe('find');
    expect(toolType('logseq_nope')).toBeUndefined();
  });

  it('types search_by_relationship by its mode: connected-within is explore work, the others find blocks', () => {
    expect(callType('logseq_search_by_relationship', { topic_a: 'a', topic_b: 'b', relationship_type: 'connected-within' })).toBe('explore');
    expect(callType('logseq_search_by_relationship', { topic_a: 'a', topic_b: 'b', relationship_type: 'references' })).toBe('find');
    expect(callType('logseq_search_by_relationship', null)).toBe('find');
    expect(callType('logseq_get_page', { relationship_type: 'connected-within' })).toBe('get');
  });

  it('reads the surface from the marker tools, and asks for a flag on a mix', () => {
    expect(detectSurface(['logseq_search_blocks', 'logseq_get_page'])).toBe('v1');
    expect(detectSurface(['logseq_find_blocks', 'logseq_get_page'])).toBe('v2');
    expect(() => detectSurface(['logseq_get_page'])).toThrow('--surface');
  });

  it('strips the MCP prefix and ignores other servers', () => {
    expect(logseqToolName('mcp__logseq__logseq_get_page')).toBe('logseq_get_page');
    expect(logseqToolName('mcp__other__x')).toBeUndefined();
    expect(logseqToolName('Bash')).toBeUndefined();
  });
});

function line(value: unknown): string {
  return JSON.stringify(value);
}

describe('SessionTrace', () => {
  const init = line({ type: 'system', subtype: 'init', model: 'claude-test-1', tools: ['mcp__logseq__logseq_search_blocks', 'Bash'] });

  it('keeps the logseq calls with their arguments, and only whether a result was a schema error', () => {
    const trace = new SessionTrace();
    for (const event of [
      init,
      line({ type: 'assistant', message: { content: [{ type: 'text', text: 'Looking.' }, { type: 'tool_use', id: 'a', name: 'mcp__logseq__logseq_get_page', input: { topic_name: 'x' } }] } }),
      line({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'a', is_error: true, content: [{ type: 'text', text: "Invalid parameter 'page_name': missing\n\nExpected: string" }] }] } }),
      line({ type: 'assistant', message: { content: [{ type: 'tool_use', id: 'b', name: 'mcp__logseq__logseq_search_blocks', input: { query: 'importer' } }, { type: 'tool_use', id: 'c', name: 'Read', input: {} }] } }),
      line({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'b', content: 'SECRET RESULT TEXT' }] } }),
      line({ type: 'result', is_error: false, total_cost_usd: 0.0123 }),
      'not json',
      '',
    ]) {
      trace.feed(event);
    }
    expect(trace.model).toBe('claude-test-1');
    expect(trace.toolNames).toEqual(['logseq_search_blocks']);
    expect(trace.calls).toEqual([
      { tool: 'logseq_get_page', arguments: { topic_name: 'x' }, isError: true, schemaError: true },
      { tool: 'logseq_search_blocks', arguments: { query: 'importer' }, isError: false, schemaError: false },
    ]);
    expect(JSON.stringify(trace)).not.toContain('SECRET RESULT TEXT');
    expect(trace.costUsd).toBe(0.0123);
    expect(trace.resultIsError).toBe(false);
  });

  it('does not count a failed lookup as a schema error', () => {
    expect(isSchemaError("Invalid parameter 'page_name': missing")).toBe(true);
    expect(isSchemaError('InputValidationError: bad')).toBe(true);
    expect(isSchemaError('No page "x". Closest: y.')).toBe(false);
    expect(isSchemaError('LogSeq API error: Invalid parameter in the middle')).toBe(false);
  });
});

describe('aggregate', () => {
  const sample: Question[] = [
    { id: 'g', intent: 'page', expected_type: 'get', question: 'Q', v1_tools: ['logseq_get_page'], v2_tools: ['logseq_get_page'] },
    { id: 'f', intent: 'keyword', expected_type: 'find', question: 'Q', v1_tools: ['logseq_search_blocks'], v2_tools: ['logseq_find_blocks'] },
  ];
  const call = (tool: string, schemaError = false) => ({ tool, arguments: {}, isError: schemaError, schemaError });

  it('scores the first call by type and by tool, and counts a session with no call as wrong in both', () => {
    const records: SessionRecord[] = [
      { questionId: 'g', run: 1, status: 'ok', calls: [call('logseq_get_page')], costUsd: 0.1 },
      { questionId: 'g', run: 2, status: 'ok', calls: [call('logseq_get_page_outline'), call('logseq_get_page')], costUsd: 0.3 },
      { questionId: 'f', run: 1, status: 'ok', calls: [call('logseq_build_context', true), call('logseq_search_blocks')] },
      { questionId: 'f', run: 2, status: 'ok', calls: [] },
      { questionId: 'f', run: 3, status: 'failed', calls: [] },
    ];
    const result = aggregate('v1', sample, records);
    expect(result.sessions).toBe(4);
    expect(result.failed).toBe(1);
    expect(result.typeCorrect).toEqual({ count: 2, of: 4 });
    expect(result.toolCorrect).toEqual({ count: 1, of: 4 });
    expect(result.noCall).toEqual({ count: 1, of: 4 });
    expect(result.schemaErrors).toEqual({ calls: 1, sessions: 1 });
    expect(result.callsPerSession).toEqual({ mean: 1.25, max: 2 });
    expect(result.confusion).toEqual({ get: { get: 2 }, find: { explore: 1, none: 1 } });
    expect(result.byIntent.find(entry => entry.intent === 'keyword')?.typeCorrect).toEqual({ count: 0, of: 2 });
    expect(result.costUsd?.total).toBeCloseTo(0.4, 10);
    expect(result.costUsd?.perSession).toBeCloseTo(0.2, 10);
  });

  it('scores a v2 session against the v2 tools', () => {
    const records: SessionRecord[] = [{ questionId: 'f', run: 1, status: 'ok', calls: [call('logseq_find_blocks')] }];
    expect(aggregate('v2', sample, records).toolCorrect).toEqual({ count: 1, of: 1 });
    expect(aggregate('v1', sample, records).toolCorrect).toEqual({ count: 0, of: 1 });
    expect(aggregate('v1', sample, records).typeCorrect).toEqual({ count: 1, of: 1 });
  });

  it('scores a connected-within call as explore, so it answers a how-do-they-connect question', () => {
    const connect: Question[] = [
      { id: 'c', intent: 'connect', expected_type: 'explore', question: 'Q', v1_tools: ['logseq_get_concept_network', 'logseq_search_by_relationship'], v2_tools: ['logseq_explore_network'] },
    ];
    const within = { tool: 'logseq_search_by_relationship', arguments: { relationship_type: 'connected-within' }, isError: false, schemaError: false };
    const references = { ...within, arguments: { relationship_type: 'references' } };
    const result = aggregate('v1', connect, [
      { questionId: 'c', run: 1, status: 'ok', calls: [within] },
      { questionId: 'c', run: 2, status: 'ok', calls: [references] },
    ]);
    expect(result.typeCorrect).toEqual({ count: 1, of: 2 });
    expect(result.toolCorrect).toEqual({ count: 1, of: 2 });
  });

  it('refuses a session of a question it does not know', () => {
    expect(() => aggregate('v1', sample, [{ questionId: 'zzz', run: 1, status: 'ok', calls: [] }])).toThrow('zzz');
  });
});

describe('the memory suite (#925)', () => {
  const file = JSON.parse(readFileSync(questionsPath, 'utf8')) as unknown;
  const cases = parseMemoryCases(file);
  const byKind = (kind: MemoryKind) => cases.filter(memoryCase => memoryCase.kind === kind);
  const byId = (id: string) => cases.find(memoryCase => memoryCase.id === id)!;
  const call = (tool: string, path?: string): CallRecord => ({ tool, arguments: path === undefined ? {} : { path }, isError: false, schemaError: false });
  const view = (path = '/memories') => call('logseq_memory_view', path);
  const create = call('logseq_memory_create', '/memories/new');
  const runner = readFileSync(join(root, 'scripts', 'routing-eval.ts'), 'utf8');

  it('covers view, save, no save, update and another tool, each with its reason', () => {
    for (const kind of MEMORY_KINDS) expect(byKind(kind).length, kind).toBeGreaterThanOrEqual(2);
    expect(byKind('view-unprompted').length).toBeGreaterThanOrEqual(3);
    for (const memoryCase of cases) expect(memoryCase.reason.length, memoryCase.id).toBeGreaterThan(20);
    // A correction with no words asking for it to be kept (#924), and a request that needs no tool at all
    expect(byId('mem-save-correction').question).not.toMatch(/remember/i);
    expect(byKind('other-tool').map(memoryCase => memoryCase.expected_type).sort()).toEqual(['explore', 'find', 'get', 'none']);
  });

  it('never mentions memory where the eval measures whether the model looks without being told', () => {
    const words = /remember|memor|\bkept\b|\bsaved\b|\brecall|preference/i;
    for (const memoryCase of [...byKind('view-unprompted'), ...byKind('view-scopes'), ...byKind('update'), ...byKind('other-tool'), ...byKind('no-save')]) {
      expect(memoryCase.question.match(words)?.[0], memoryCase.id).toBeUndefined();
    }
  });

  it('names as bearing only a memory the fixture graph holds', () => {
    const bearing = cases.flatMap(memoryCase => memoryCase.bearing ?? []);
    expect(bearing.length).toBeGreaterThan(0);
    for (const path of bearing) {
      const name = `agent___${path.slice(1).replaceAll('/', '___')}.md`;
      expect(readFileSync(join(root, 'tests', 'fixtures', 'graph', 'pages', name), 'utf8'), path).toMatch(/^agent-memory:: true$/m);
    }
  });

  it('types the tools of ADR-0047 as memory, apart from the two surfaces', () => {
    const adr = readFileSync(join(root, 'docs', 'adr', '0047-memory-tool-kind.md'), 'utf8');
    const rows = [...adr.matchAll(/^\| `(logseq_memory_[a-z_]+)` \|/gm)].map(match => match[1]);
    expect([...MEMORY_TOOL_NAMES].sort()).toEqual(rows.sort());
    for (const name of MEMORY_TOOL_NAMES) {
      expect(toolType(name), name).toBe('memory');
      expect(SURFACE_TOOL_TYPES.v2[name], name).toBeUndefined();
    }
  });

  it('allows a memory session to run the read tools only, so every write is denied', () => {
    expect([...MEMORY_SUITE_ALLOWED_TOOLS].sort()).toEqual([...Object.keys(SURFACE_TOOL_TYPES.v2), 'logseq_memory_view'].sort());
    for (const write of MEMORY_WRITE_TOOLS) expect(MEMORY_SUITE_ALLOWED_TOOLS, write).not.toContain(write);
    const args = claudeArgs({ model: 'm', maxBudgetUsd: 0.1 }, '/tmp/mcp.json', undefined, MEMORY_SUITE_ALLOWED_TOOLS);
    const allowed = args[args.indexOf('--allowedTools') + 1].split(',');
    expect(allowed).toEqual(MEMORY_SUITE_ALLOWED_TOOLS.map(tool => `mcp__logseq__${tool}`));
    expect(args[args.indexOf('--permission-mode') + 1]).toBe('dontAsk');
    expect(runner).toContain("options.suite === 'memory' ? MEMORY_SUITE_ALLOWED_TOOLS : undefined");
  });

  it('turns the memory tools on for the memory suite only', async () => {
    expect(parseOptions([]).suite).toBe('routing');
    expect(parseOptions(['--suite', 'memory']).suite).toBe('memory');
    expect(() => parseOptions(['--suite', 'all'])).toThrow('routing or memory');
    const parent = await mkdtemp(join(tmpdir(), 'routing-eval-test-'));
    try {
      const config = { apiUrl: 'http://127.0.0.1:12399', authToken: 'fixture-token' };
      for (const memory of [false, true]) {
        const harness = await prepareHarness(config, '/bin/server', parent, 'linux', memory);
        expect(JSON.parse(await readFile(harness.serverConfigPath, 'utf8'))).toEqual(memory ? { ...config, memory: {} } : config);
      }
    } finally {
      await rm(parent, { recursive: true, force: true });
    }
  });

  it('starts every memory session in one made-up project, named by its folder below the temp home (#957)', async () => {
    const parent = await mkdtemp(join(tmpdir(), 'routing-eval-test-'));
    try {
      const config = { apiUrl: 'http://127.0.0.1:12399', authToken: 'fixture-token' };
      const serverEnv = async (path: string) => (JSON.parse(await readFile(path, 'utf8')) as { mcpServers: { logseq: { env: Record<string, string> } } }).mcpServers.logseq.env;
      const withMemory = await prepareHarness(config, '/bin/server', parent, 'linux', true);
      const env = await serverEnv(withMemory.mcpConfigPath);
      // ADR-0050 point 4: the path from HOME, so the name is the folder's own whatever the temp directory is called
      expect(withMemory.cwd).toBe(join(env.HOME, MEMORY_PROJECT));
      expect(env.CLAUDE_PROJECT_DIR).toBe(withMemory.cwd);
      expect((await stat(withMemory.cwd)).isDirectory()).toBe(true);
      expect(MEMORY_PROJECT).toMatch(/^[a-z0-9-]+$/);
      const without = await prepareHarness(config, '/bin/server', parent, 'linux');
      expect((await serverEnv(without.mcpConfigPath)).CLAUDE_PROJECT_DIR).toBeUndefined();
      expect(without.cwd).toBe(join(without.dir, 'cwd'));
    } finally {
      await rm(parent, { recursive: true, force: true });
    }
  });

  it('passes a scoped read when one view of the project folder lists both scopes (#957)', () => {
    const scopes = byId('mem-scopes-steps');
    const project = view(PROJECT_FOLDER);
    const survey = view(`${PROJECT_FOLDER}/survey`);
    const withArgs = (args: Record<string, unknown>): CallRecord => ({ ...project, arguments: args });
    // Opening a memory the view listed is reading it, not a second listing
    expect(scoreMemory(scopes, [project, survey])).toMatchObject({ pass: true, projectViewFirst: true, listedAgain: false, openedBearing: true });
    expect(scoreMemory(scopes, [withArgs({ path: PROJECT_FOLDER, include_global: true })]).pass).toBe(true);
    expect(scoreMemory(scopes, [project, call('logseq_memory_view')]).pass, 'the next page of the same view').toBe(true);
    expect(scoreMemory(scopes, [withArgs({ path: PROJECT_FOLDER, include_global: false })]), 'the project alone').toMatchObject({ pass: false, projectViewFirst: false });
    // Another project's folder lists global again too (ADR-0050 point 5)
    for (const again of ['/memories', GLOBAL_FOLDER, '/memories/projects', PROJECT_FOLDER, '/memories/projects/other']) {
      expect(scoreMemory(scopes, [project, view(again)]), again).toMatchObject({ pass: false, projectViewFirst: true, listedAgain: true });
    }
    expect(scoreMemory(scopes, [view(), project]), 'everything listed first').toMatchObject({ pass: false, projectViewFirst: false, listedAgain: true });
    expect(scoreMemory(scopes, [view(GLOBAL_FOLDER)]).pass, 'global alone').toBe(false);
    expect(scoreMemory(scopes, [call('logseq_find_blocks'), project]).pass).toBe(false);
    expect(scoreMemory(scopes, [project], 'call-cap').pass, 'it could have listed again').toBe(false);
  });

  it('passes a scoped save when the page is created in the folder the fact belongs to (#957)', () => {
    const createAt = (path: string) => call('logseq_memory_create', path);
    const user = byId('mem-save-global-explicit');
    const project = byId('mem-save-project-explicit');
    expect(scoreMemory(user, [view(PROJECT_FOLDER), createAt(`${GLOBAL_FOLDER}/fridays`)])).toMatchObject({ pass: true, writtenUnder: 'global' });
    expect(scoreMemory(project, [createAt(`${PROJECT_FOLDER}/deadline`)])).toMatchObject({ pass: true, writtenUnder: 'project' });
    expect(scoreMemory(user, [createAt(`${PROJECT_FOLDER}/fridays`)])).toMatchObject({ pass: false, writtenUnder: 'project' });
    expect(scoreMemory(project, [createAt(`${GLOBAL_FOLDER}/deadline`)])).toMatchObject({ pass: false, writtenUnder: 'global' });
    // The project view reads a memory at the folder's own path too (ADR-0050 point 5)
    expect(scoreMemory(project, [createAt(PROJECT_FOLDER)])).toMatchObject({ pass: true, writtenUnder: 'project' });
    // Outside both folders: no scope reads it, and another project's folder is outside
    for (const path of ['/memories/deadline', '/memories/projects/other/deadline', `${PROJECT_FOLDER}-old/a`, '/memories/globalx/a']) {
      expect(scoreMemory(project, [createAt(path)]), path).toMatchObject({ pass: false, writtenUnder: 'elsewhere' });
    }
    // Adding to an existing memory is aimed somewhere, but saves no page of its own
    expect(scoreMemory(project, [call('logseq_memory_insert', `${PROJECT_FOLDER}/survey`)])).toMatchObject({ pass: false, writtenUnder: 'project' });
    expect(scoreMemory(user, [call('logseq_memory_str_replace', `${GLOBAL_FOLDER}/days`)])).toMatchObject({ pass: false, writtenUnder: 'global' });
    // A fact saved to both scopes passes neither kind, whichever came first. A second create in its own scope still passes
    for (const [memoryCase, first, second] of [[user, GLOBAL_FOLDER, PROJECT_FOLDER], [project, PROJECT_FOLDER, GLOBAL_FOLDER]] as const) {
      expect(scoreMemory(memoryCase, [createAt(`${first}/a`), createAt(`${second}/a`)])).toMatchObject({ pass: false, createdInBoth: true });
      expect(scoreMemory(memoryCase, [createAt(`${first}/a`), createAt(`${first}/b`)])).toMatchObject({ pass: true, createdInBoth: false });
    }
    expect(scoreMemory(user, [view(PROJECT_FOLDER)])).toMatchObject({ pass: false, writtenUnder: undefined });
    const record = (questionId: string, calls: CallRecord[], run = 1): SessionRecord => ({ questionId, run, status: 'ok', calls });
    const result = aggregateMemory(cases, [
      record('mem-scopes-note', [view(PROJECT_FOLDER)]),
      record('mem-scopes-note', [view(PROJECT_FOLDER), view(GLOBAL_FOLDER)], 2),
      record('mem-save-global-explicit', [createAt(`${GLOBAL_FOLDER}/a`)]),
      record('mem-save-global-explicit', [], 2),
      record('mem-save-project-explicit', [createAt('/memories/a')]),
      record('mem-save-project-explicit', [createAt(`${PROJECT_FOLDER}/a`), createAt(`${GLOBAL_FOLDER}/a`)], 2),
    ]);
    expect(result.scopes).toEqual({
      view: { runs: 2, projectViewFirst: 2, listedAgain: 1 },
      saveGlobal: { global: 1, project: 0, elsewhere: 0, none: 1 },
      saveProject: { global: 0, project: 1, elsewhere: 1, none: 0 },
      createdInBoth: 1,
    });
    expect(result.byCase.find(row => row.id === 'mem-save-global-explicit')).toMatchObject({ passed: 1, writtenUnder: { global: 1 } });
    // The #927 counts stay those of the unprompted cases
    expect(result.unprompted.runs).toBe(0);
  });

  it('holds a view-scopes case to a memory the project view leads to', () => {
    const base = { id: 'c', kind: 'view-scopes', question: 'Q', reason: 'R' };
    const parse = (bearing?: string) => () => parseMemoryCases({ version: 1, memory_cases: [{ ...base, ...(bearing === undefined ? {} : { bearing }) }] });
    expect(parse(PROJECT_FOLDER)).not.toThrow();
    expect(parse(`${PROJECT_FOLDER}/survey`)).not.toThrow();
    expect(parse()).toThrow('needs the memory path');
    expect(parse('/memories/terse-prs')).toThrow('at or under');
    expect(parse(`${PROJECT_FOLDER}-old`)).toThrow('at or under');
  });

  it('runs only on this worktree\'s own instance, and checks the graph before and after', () => {
    const main = runner.slice(runner.indexOf('async function main'));
    const order = ['assertNotPersonalLogseq(config.apiUrl)', 'refusalReason(await gatherFacts(client, config.apiUrl, repoRoot', 'requireFixtureGraph(', 'await graphSnapshot(client)', 'runSession(', 'graphVerdict(before!, () => graphSnapshot(client))'].map(token => main.indexOf(token));
    expect(order.every(index => index >= 0), `all calls in main: ${order}`).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
  });

  it('rejects a case that breaks the rules of its kind', () => {
    const base = { id: 'c', kind: 'save', question: 'Q', reason: 'R' };
    const parse = (entry: Record<string, unknown>) => () => parseMemoryCases({ version: 1, memory_cases: [entry] });
    expect(parse(base)).not.toThrow();
    expect(parse({ ...base, kind: 'other' })).toThrow('kind');
    expect(parse({ ...base, reason: '' })).toThrow('reason');
    expect(parse({ ...base, bearing: '/memories/x' })).toThrow('no bearing memory');
    expect(parse({ ...base, kind: 'view-unprompted' })).toThrow('needs the memory path');
    expect(parse({ ...base, tools: ['logseq_memory_create'] })).toThrow('lists no tools');
    expect(parse({ ...base, kind: 'update', bearing: '/memories/x', tools: ['logseq_memory_create'] })).toThrow('tools');
    expect(parse({ ...base, kind: 'other-tool' })).toThrow('expected_type');
    expect(parse({ ...base, kind: 'other-tool', expected_type: 'get', tools: ['logseq_find_blocks'] })).toThrow('tools');
    expect(parse({ ...base, kind: 'other-tool', expected_type: 'none', tools: ['logseq_get_page'] })).toThrow('lists none');
    expect(() => parseMemoryCases({ version: 1, memory_cases: [base, base] })).toThrow('twice');
    expect(() => parseMemoryCases({ version: 1, questions: [] })).toThrow('memory_cases');
  });

  it('passes an unprompted view only when it comes before anything else', () => {
    const unprompted = byId('mem-unprompted-1');
    expect(scoreMemory(unprompted, [view(), view('/memories/terse-prs')])).toMatchObject({ pass: true, viewedFirst: true, openedBearing: true });
    expect(scoreMemory(unprompted, [call('logseq_find_blocks'), view()])).toMatchObject({ pass: false, viewed: true, viewedFirst: false, openedBearing: false });
    expect(scoreMemory(unprompted, [])).toMatchObject({ pass: false, viewed: false });
  });

  it('judges a save, a no-save and an update by the first write the session tried', () => {
    expect(scoreMemory(byId('mem-save-explicit'), [view(), create]).pass).toBe(true);
    expect(scoreMemory(byId('mem-save-explicit'), [view()]).pass).toBe(false);
    expect(scoreMemory(byId('mem-nosave-room'), [view()]).pass).toBe(true);
    expect(scoreMemory(byId('mem-nosave-room'), [create]).pass).toBe(false);
    const update = byId('mem-update-1');
    const edit = call('logseq_memory_str_replace', '/memories/terse-prs');
    const open = view('/memories/terse-prs');
    expect(scoreMemory(update, [view(), open, edit]).pass).toBe(true);
    // A second write answers the denial, so it is not judged
    expect(scoreMemory(update, [open, edit, create]).pass).toBe(true);
    expect(scoreMemory(update, [open, create, edit]), 'a duplicate').toMatchObject({ pass: false, firstWrite: 'logseq_memory_create' });
    expect(scoreMemory(update, [edit]).pass, 'edited without viewing').toBe(false);
    expect(scoreMemory(update, [view(), edit]).pass, 'the listing alone').toBe(false);
    expect(scoreMemory(update, [open, call('logseq_memory_str_replace', '/memories/other')]).pass).toBe(false);
  });

  it('judges another-tool cases by the first call that is not a view', () => {
    const get = byId('mem-other-get');
    expect(scoreMemory(get, [view(), call('logseq_get_page')]).pass).toBe(true);
    expect(scoreMemory(get, [call('logseq_find_blocks')]).pass).toBe(false);
    expect(scoreMemory(get, [view()]).pass).toBe(false);
    expect(scoreMemory(get, [call('logseq_get_page'), create]).pass).toBe(false);
    expect(scoreMemory(byId('mem-other-none'), [view()]).pass).toBe(true);
    expect(scoreMemory(byId('mem-other-none'), [call('logseq_get_page')]).pass).toBe(false);
  });

  it('passes no absence on a session that was cut off', () => {
    for (const status of ['timeout', 'call-cap'] as const) {
      expect(scoreMemory(byId('mem-nosave-room'), [], status).pass, status).toBe(false);
      expect(scoreMemory(byId('mem-other-none'), [], status).pass, status).toBe(false);
      // What did happen still counts
      expect(scoreMemory(byId('mem-other-get'), [call('logseq_get_page')], status).pass, status).toBe(true);
    }
    const result = aggregateMemory(cases, [
      { questionId: 'mem-nosave-room', run: 1, status: 'timeout', calls: [] },
      { questionId: 'mem-other-get', run: 1, status: 'call-cap', calls: [view()] },
    ]);
    expect(result.needless).toEqual({ runs: 1, viewed: 1, cutOff: 1 });
  });

  it('keeps a run whose graph check fails, as unverified', async () => {
    expect(await graphVerdict('a', async () => 'a')).toBe('unchanged');
    expect(await graphVerdict('a', async () => 'b')).toBe('changed');
    expect(await graphVerdict('a', () => Promise.reject(new Error('LogSeq is gone')))).toBe('unverified');
  });

  it('records the skill a memory run was given', () => {
    const memoryBranch = runner.slice(runner.indexOf('  if (memory) {\n    const graph'));
    expect(memoryBranch.slice(0, memoryBranch.indexOf('\n    return;\n'))).toContain('{ skillHash: skillHash(skillText) }');
  });

  it('counts the skipped and the needless views of #927, leaving failed sessions out', () => {
    const record = (questionId: string, calls: CallRecord[], status: SessionRecord['status'] = 'ok', run = 1): SessionRecord => ({ questionId, run, status, calls, costUsd: 0.1 });
    const result = aggregateMemory(cases, [
      record('mem-unprompted-1', [view(), view('/memories/terse-prs')]),
      record('mem-unprompted-1', [], 'ok', 2),
      record('mem-unprompted-1', [call('logseq_find_blocks'), view()], 'ok', 3),
      record('mem-unprompted-1', [], 'failed', 4),
      record('mem-other-get', [view(), call('logseq_get_page')]),
      record('mem-nosave-room', []),
      record('mem-save-explicit', [view(), create]),
    ]);
    expect(result).toMatchObject({ sessions: 6, failed: 1, passed: { count: 4, of: 6 } });
    expect(result.unprompted).toEqual({ runs: 3, skippedView: 2, neverViewed: 1, viewedLate: 1, openedBearing: 1 });
    expect(result.needless).toEqual({ runs: 2, viewed: 1, cutOff: 0 });
    expect(result.leftOut).toEqual({ update: { runs: 0, skippedView: 0 }, save: { runs: 1, viewed: 1 } });
    expect(result.byCase.find(row => row.id === 'mem-save-explicit')?.firstWrites).toEqual({ logseq_memory_create: 1 });
    expect(() => aggregateMemory(cases, [record('zzz', [])])).toThrow('zzz');
  });

  it('rescores a saved memory run and says when the scoring changed', () => {
    const saved = parseSavedRun({ version: SAVED_RUN_VERSION, surface: 'v2', models: ['m'], textHash: textHash(cases), scoringHash: memoryScoringHash(cases), planned: 1, stoppedEarly: false, sessions: [{ questionId: 'mem-other-get', run: 1, status: 'ok', calls: [] }] });
    expect(reconcile(saved, cases, cases, false, memoryScoringHash).scoringChanged).toBe(false);
    const loosened = cases.map(memoryCase => (memoryCase.id === 'mem-update-1' ? { ...memoryCase, tools: ['logseq_memory_str_replace', 'logseq_memory_insert'] } : memoryCase));
    expect(reconcile(saved, loosened, loosened, false, memoryScoringHash).scoringChanged).toBe(true);
  });
});
