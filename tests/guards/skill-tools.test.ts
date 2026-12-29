import { describe, it, expect } from 'vitest';
import { readFileSync } from 'fs';
import { join, relative } from 'path';
import { fileURLToPath } from 'url';
import {
  docViolations,
  FORMER_TOOL_NAMES,
  markdownFiles,
  schemaMismatch,
  skillViolations,
  type CheckOptions,
  type RecordedTool,
} from './skill-tools-check.js';

/**
 * The skills name only real tools, and their JSON examples validate against the tool's inputSchema (#486, part of #500).
 *
 * The server instructions (src/instructions.rs) and the prompts (src/prompts.rs) have tests that fail on a
 * tool name that doesn't exist. The skills in skills/logseq-skills/ had none, and their examples were positional
 * pseudo-calls that hide the parameter names, which are what models get wrong. The recorded tool list,
 * tests/data/parity/tool-list.json, is the contract, so each rename of the v2 plan fails here until the skills
 * move in the same PR. Over every .md file under skills/logseq-skills/:
 *   1. every `logseq_[a-z0-9_]+` token names a recorded tool. Host-prefixed forms (`mcp__<server>__logseq_x`) count as
 *      `logseq_x`;
 *   2. every recorded tool has a section heading in the tool reference (TOOL_REFERENCE_PATHS), the heading text being exactly the tool name;
 *   3. every fenced block (``` or ~~~) whose info string is `json tool=logseq_<name>` parses as a JSON object and
 *      validates against that tool's inputSchema (a fence that says `tool=` any other way is an error, not a skip):
 *      required properties present, no property outside `properties`,
 *      and primitive types, enums, bounds and lengths matched, with any other schema keyword reported. The validator is hand-rolled (foundations 4.11, no new dependency);
 *   4. every tool has at least MIN_EXAMPLES_PER_TOOL such examples;
 *   5. a bare name (no `logseq_` prefix) that was ever a tool, FORMER_TOOL_NAMES, is a recorded tool with the prefix
 *      added (#518). `get_related_pages` stood in the skills for months after ADR-0008 removed it, since rule 1 reads
 *      only the prefixed form.
 * A failure names the file, the line and the bad token or argument.
 *
 * MIN_EXAMPLES_PER_TOOL is 2 since the skills rewrite (#497), which split the tool reference by type, gave every tool
 * a section and deleted the section allowance. The memory tools (ADR-0047) are held to the same rules (#924): the
 * checked list is the recorded tools and the recorded memory tools. MISSING_SECTION_ALLOWANCES stays as the place to list a section gap a
 * later tool needs time to fill. An entry may only be removed: the guard fails once the heading exists, so the entry is
 * deleted with it.
 */

const SKILLS_DIR = fileURLToPath(new URL('../../skills/logseq-skills', import.meta.url));
const TOOL_LIST_FILE = new URL('../../tests/data/parity/tool-list.json', import.meta.url);
const MEMORY_TOOL_LIST_FILE = new URL('../../tests/data/parity/tool-list-memory.json', import.meta.url);

/** The skill's tool reference, relative to SKILLS_DIR: one file per tool type (ADR-0037), each tool a heading in its type's file. */
const TOOL_REFERENCE_PATHS: readonly string[] = [
  'references/tools/get.md',
  'references/tools/find.md',
  'references/tools/explore.md',
  'references/tools/check.md',
  // the `memory` kind (ADR-0047), whose tools are recorded in tool-list-memory.json
  'references/tools/memory.md',
];

/** The minimum number of `json tool=<name>` examples per tool (#497: the worked examples are checked against the schema). */
const MIN_EXAMPLES_PER_TOOL = 2;

/** Tools the tool reference has no heading (and so no examples) for yet. None since #924 added the memory kind. */
const MISSING_SECTION_ALLOWANCES: readonly string[] = [];

describe('the skills name only real tools (#486)', () => {
  const tools = [TOOL_LIST_FILE, MEMORY_TOOL_LIST_FILE].flatMap(file => JSON.parse(readFileSync(file, 'utf-8')) as RecordedTool[]);
  const files = markdownFiles(SKILLS_DIR)
    .sort()
    .map(full => ({ path: relative(SKILLS_DIR, full), text: readFileSync(full, 'utf-8') }));
  const real: CheckOptions = {
    referencePaths: TOOL_REFERENCE_PATHS,
    minExamples: MIN_EXAMPLES_PER_TOOL,
    missingSectionAllowances: MISSING_SECTION_ALLOWANCES,
  };

  it('finds the skill files, the tool reference and the recorded tools', () => {
    expect(files.length).toBeGreaterThan(0);
    for (const p of TOOL_REFERENCE_PATHS) expect(files.map(f => f.path)).toContain(p);
    expect(tools.length).toBeGreaterThan(0);
  });

  it('names only recorded tools, documents each, and validates every json tool= example', () => {
    expect(skillViolations(files, tools, real), 'skills/logseq-skills/ breaks the tool contract').toEqual([]);
  });

  it('teaches the four types of ADR-0037 and no other grouping (#497)', () => {
    // The six categories SKILL.md and the old tool reference used before the v2 rename, none of them a tool type
    const oldCategories = ['Basic Tools', 'Graph Exploration', 'Context Building', 'Temporal Query', 'Semantic Search', 'Linking Tools'];
    const found = files.flatMap(f => oldCategories.filter(c => f.text.includes(c)).map(c => `${f.path}: "${c}"`));
    expect(found, 'the skills use a category that is not get, find, explore or check').toEqual([]);
    const skill = files.find(f => f.path === 'SKILL.md');
    for (const type of ['get', 'find', 'explore', 'check']) expect(skill?.text, `SKILL.md names the ${type} type`).toContain(`| \`${type}\` |`);
  });

  it('keeps the minimum of two worked examples per tool', () => {
    expect(MIN_EXAMPLES_PER_TOOL).toBeGreaterThanOrEqual(2);
  });

  it('names no tool that is gone without its prefix either (#518)', () => {
    const options = { nonToolTokens: {}, historyMarker: 'guard:history', formerToolNames: FORMER_TOOL_NAMES, bareContexts: {} };
    expect(docViolations(files, tools, options), 'skills/logseq-skills/ names a removed tool bare').toEqual([]);
  });
});

describe('the bare-name rule can fail (#518 self-test)', () => {
  const tools: RecordedTool[] = [{ name: 'logseq_get_thing', inputSchema: { type: 'object', properties: {} } }];
  const options = { nonToolTokens: {}, historyMarker: 'guard:history', formerToolNames: ['get_gone', 'get_thing'], bareContexts: {} };
  const run = (text: string) => docViolations([{ path: 'skill.md', text }], tools, options);

  it('flags a removed tool written without its prefix, and passes a live one', () => {
    expect(run('Then `get_thing` → `get_gone`.\n')).toEqual([
      'skill.md:1: "get_gone" is not a tool in tool-list.json, as logseq_get_gone (it is written without the prefix)',
    ]);
    expect(run('Then `get_thing`.\n')).toEqual([]);
  });

  it('keeps the two tools ADR-0008 removed in the shared list', () => {
    expect(FORMER_TOOL_NAMES).toEqual(expect.arrayContaining(['get_entity_timeline', 'get_related_pages']));
    expect([...FORMER_TOOL_NAMES].sort()).toEqual(FORMER_TOOL_NAMES);
  });
});

// Each rule must be able to fail, or the guard above proves nothing. These run the same checker over made-up skills.
describe('the skills guard can fail (#486 self-test)', () => {
  const tools: RecordedTool[] = [
    {
      name: 'logseq_get_thing',
      inputSchema: {
        type: 'object',
        required: ['thing_name'],
        properties: {
          thing_name: { type: 'string', minLength: 1, maxLength: 10 },
          depth: { type: 'integer', minimum: 1, maximum: 5, default: 2, description: 'Depth', format: 'uint64' },
          ratio: { type: 'number' },
          verbose: { type: 'boolean' },
          format: { type: 'string', enum: ['json', 'markdown'] },
          filter: { type: ['string', 'null'] },
          value: { anyOf: [{ type: 'string' }, { type: 'number' }, { type: 'boolean' }] },
        },
      },
    },
    { name: 'logseq_get_other', inputSchema: { type: 'object', properties: {} } },
  ];
  const options: CheckOptions = { referencePaths: ['ref.md'], minExamples: 0, missingSectionAllowances: [] };
  const reference = '### logseq_get_thing\n\n### logseq_get_other\n';
  const example = (json: string, info = 'json tool=logseq_get_thing'): string => '```' + info + '\n' + json + '\n```\n';
  const run = (text: string, opts: Partial<CheckOptions> = {}) =>
    skillViolations([{ path: 'ref.md', text: reference }, { path: 'skill.md', text }], tools, { ...options, ...opts });

  it('passes a clean skill, including a nullable, an anyOf, an enum and a host-prefixed name', () => {
    const text =
      'Call `mcp__plugin_logseq_logseq__logseq_get_thing` or `logseq_get_other`.\n\n' +
      example('{"thing_name": "Alice", "depth": 2, "ratio": 0.5, "verbose": true, "format": "json", "filter": null, "value": 3}');
    expect(run(text)).toEqual([]);
  });

  it('flags an unknown tool name with its file and line', () => {
    expect(run('Intro.\nUse `logseq_get_widget` here.\n')).toEqual([
      'skill.md:2: "logseq_get_widget" is not a tool in tool-list.json',
    ]);
  });

  it('flags an unknown host-prefixed tool name as its bare name', () => {
    expect(run('`mcp__logseq__logseq_get_widget`\n')).toEqual([
      'skill.md:1: "logseq_get_widget" is not a tool in tool-list.json',
    ]);
  });

  it('reads a digit as part of a tool name, so a half-matched name is flagged whole', () => {
    expect(run('`logseq_get_thing2` and `logseq_get_thing_v2`\n')).toEqual([
      'skill.md:1: "logseq_get_thing2" is not a tool in tool-list.json',
      'skill.md:1: "logseq_get_thing_v2" is not a tool in tool-list.json',
    ]);
  });

  it('flags a tool with no section heading, and a heading only in prose', () => {
    const files = [{ path: 'ref.md', text: '### logseq_get_thing\n\nlogseq_get_other is described later.\n' }];
    expect(skillViolations(files, tools, options)).toEqual(['ref.md: no section heading for logseq_get_other']);
  });

  it('counts only a heading that is exactly the tool name, in backticks or host-prefixed', () => {
    const prose = '### logseq_get_thing\n\n## Tool Selection: when to avoid logseq_get_other\n';
    expect(skillViolations([{ path: 'ref.md', text: prose }], tools, options)).toEqual([
      'ref.md: no section heading for logseq_get_other',
    ]);
    const forms = '# `logseq_get_thing`\n\n#### mcp__plugin_logseq_logseq__logseq_get_other  \n';
    expect(skillViolations([{ path: 'ref.md', text: forms }], tools, options)).toEqual([]);
  });

  it('does not let an incidental heading expire an allowance', () => {
    const files = [{ path: 'ref.md', text: '### logseq_get_thing\n## Why to skip logseq_get_other\n' }];
    expect(skillViolations(files, tools, { ...options, missingSectionAllowances: ['logseq_get_other'] })).toEqual([]);
  });

  it('does not take a heading inside a code fence for a section', () => {
    const files = [{ path: 'ref.md', text: '### logseq_get_thing\n```\n### logseq_get_other\n```\n' }];
    expect(skillViolations(files, tools, options)).toEqual(['ref.md: no section heading for logseq_get_other']);
  });

  it('lets an allowed section gap pass, and fails once the heading exists or the name is not a tool', () => {
    const gap = [{ path: 'ref.md', text: '### logseq_get_thing\n' }];
    const allow = { ...options, missingSectionAllowances: ['logseq_get_other'] };
    expect(skillViolations(gap, tools, allow)).toEqual([]);
    expect(skillViolations([{ path: 'ref.md', text: reference }], tools, allow)).toEqual([
      'ref.md: logseq_get_other now has a heading, so delete it from MISSING_SECTION_ALLOWANCES',
    ]);
    expect(skillViolations(gap, tools, { ...allow, missingSectionAllowances: ['logseq_get_other', 'logseq_gone'] })).toEqual([
      'MISSING_SECTION_ALLOWANCES names "logseq_gone", which is not a tool in tool-list.json',
    ]);
  });

  it('flags an example with a missing required argument', () => {
    expect(run('Text\n' + example('{"depth": 2}'))).toEqual([
      'skill.md:2: the logseq_get_thing example is missing the required argument "thing_name"',
    ]);
  });

  it('flags an example with an argument outside the inputSchema, on the line that has it', () => {
    expect(run(example('{\n  "thing_name": "Alice",\n  "topic": "x"\n}'))).toEqual([
      'skill.md:4: the logseq_get_thing example has an argument "topic" that is not in its inputSchema',
    ]);
  });

  it('flags a wrong type, a fractional integer and a value outside an enum', () => {
    expect(run(example('{"thing_name": 5}'))).toEqual([
      'skill.md:2: the logseq_get_thing argument "thing_name" is wrong: expected string, got number',
    ]);
    expect(run(example('{"thing_name": "a", "depth": 1.5}'))).toEqual([
      'skill.md:2: the logseq_get_thing argument "depth" is wrong: expected integer, got number',
    ]);
    expect(run(example('{"thing_name": "a", "format": "toon"}'))).toEqual([
      'skill.md:2: the logseq_get_thing argument "format" is wrong: "toon" is not one of "json", "markdown"',
    ]);
  });

  it('blames the line where the argument is a key, not an earlier value that equals it', () => {
    expect(run(example('{\n  "thing_name": "format",\n  "format": "xml"\n}'))).toEqual([
      'skill.md:4: the logseq_get_thing argument "format" is wrong: "xml" is not one of "json", "markdown"',
    ]);
    expect(run(example('{"thing_name": "format", "format": "xml"}'))).toEqual([
      'skill.md:2: the logseq_get_thing argument "format" is wrong: "xml" is not one of "json", "markdown"',
    ]);
  });

  it('flags a value that matches none of an anyOf, and null where the type is not nullable', () => {
    expect(run(example('{"thing_name": "a", "value": null}'))[0]).toContain('matches none of the allowed types');
    expect(run(example('{"thing_name": "a", "depth": null}'))).toEqual([
      'skill.md:2: the logseq_get_thing argument "depth" is wrong: expected integer, got null',
    ]);
  });

  it('flags JSON that does not parse, and JSON that is not an object', () => {
    expect(run(example('{"thing_name": '))[0]).toMatch(/^skill\.md:1: the logseq_get_thing example is not valid JSON/);
    expect(run(example('["Alice"]'))).toEqual(['skill.md:1: the logseq_get_thing example must be a JSON object of arguments']);
  });

  it('flags an info string that names no tool, a non-tool name, an unclosed block and an unknown tool', () => {
    expect(run(example('{}', 'json tool='))).toEqual([
      'skill.md:1: the info string "json tool=" must be exactly "json tool=logseq_<name>"',
    ]);
    expect(run(example('{}', 'json tool=get_thing'))).toEqual(['skill.md:1: tool=get_thing is not a logseq_ tool name']);
    expect(run('```json tool=logseq_get_thing\n{"thing_name": "a"}\n')).toEqual([
      'skill.md:1: the logseq_get_thing example has no closing fence',
    ]);
    expect(run(example('{}', 'json tool=logseq_get_widget'))).toEqual([
      'skill.md:1: "logseq_get_widget" is not a tool in tool-list.json',
    ]);
  });

  it('treats a fence that is meant as an example but tagged slightly wrong as an error, not a skip', () => {
    const bad = '{"thing_name": "a", "topic": "x"}';
    for (const info of [
      'JSON tool=logseq_get_thing',
      'jsonc tool=logseq_get_thing',
      'tool=logseq_get_thing json',
      'json tools=logseq_get_thing',
      'text tool=logseq_get_thing',
      'json logseq_get_thing',
    ]) {
      expect(run(example(bad, info)), info).toEqual([
        `skill.md:1: the info string "${info}" must be exactly "json tool=logseq_<name>"`,
      ]);
    }
  });

  it('tracks tilde fences and longer backtick fences, for examples, closings and headings', () => {
    const bad = '{"thing_name": "a", "topic": "x"}';
    const tilde = '~~~json tool=logseq_get_thing\n' + bad + '\n~~~\n';
    expect(run(tilde)).toEqual(['skill.md:2: the logseq_get_thing example has an argument "topic" that is not in its inputSchema']);
    // A four-backtick fence holds a three-backtick line without closing, so the heading after it is still inside.
    const outer = [{ path: 'ref.md', text: '### logseq_get_thing\n````md\n```\n### logseq_get_other\n````\n' }];
    expect(skillViolations(outer, tools, options)).toEqual(['ref.md: no section heading for logseq_get_other']);
    // A heading inside a tilde fence is not a section.
    const files = [{ path: 'ref.md', text: '### logseq_get_thing\n~~~\n### logseq_get_other\n~~~\n' }];
    expect(skillViolations(files, tools, options)).toEqual(['ref.md: no section heading for logseq_get_other']);
    expect(run('~~~json tool=logseq_get_thing\n{"thing_name": "a"}\n~~~\n')).toEqual([]);
  });

  it('reads a file with CRLF line endings like one with LF (a trailing carriage return must not defeat a fence or heading)', () => {
    const crlf = (text: string): string => text.replace(/\n/g, '\r\n');
    const bad = '{"thing_name": "a", "topic": "x"}';
    expect(run(crlf(example(bad)))).toEqual([
      'skill.md:2: the logseq_get_thing example has an argument "topic" that is not in its inputSchema',
    ]);
    expect(skillViolations([{ path: 'ref.md', text: crlf(reference) }], tools, options)).toEqual([]);
  });

  it('does not treat an untagged json block as an example', () => {
    expect(run('```json\n{"anything": true}\n```\n')).toEqual([]);
  });

  it('enforces the minimum number of examples per tool', () => {
    const one = example('{"thing_name": "a"}');
    expect(run(one, { minExamples: 1 })).toEqual(['logseq_get_other has 0 "json tool=logseq_get_other" examples, the minimum is 1']);
    expect(run(one, { minExamples: 2 })).toEqual([
      'logseq_get_thing has 1 "json tool=logseq_get_thing" examples, the minimum is 2',
      'logseq_get_other has 0 "json tool=logseq_get_other" examples, the minimum is 2',
    ]);
  });

  it('flags a number below the minimum or above the maximum, and a string outside its length bounds', () => {
    expect(run(example('{"thing_name": "a", "depth": 0}'))).toEqual([
      'skill.md:2: the logseq_get_thing argument "depth" is wrong: 0 is below the minimum of 1',
    ]);
    expect(run(example('{"thing_name": "a", "depth": 6}'))).toEqual([
      'skill.md:2: the logseq_get_thing argument "depth" is wrong: 6 is above the maximum of 5',
    ]);
    expect(run(example('{"thing_name": "a very long name"}'))[0]).toContain('above the maxLength of 10');
    expect(run(example('{"thing_name": ""}'))[0]).toContain('below the minLength of 1');
    expect(run(example('{"thing_name": "a", "depth": 1}'))).toEqual([]);
  });

  it('reports a constraint keyword it does not know instead of passing it, and ignores the descriptive ones', () => {
    expect(schemaMismatch('a', { type: 'string', pattern: '^a$' })).toBe(
      'the schema uses "pattern", which this guard cannot check',
    );
    expect(schemaMismatch('a', { type: 'string', multipleOf: 2, uniqueItems: true })).toContain('"multipleOf", "uniqueItems"');
    expect(schemaMismatch(1, { type: 'integer', title: 'T', description: 'd', default: 1, format: 'uint64', $schema: 's' })).toBe(null);
  });

  it('reports a schema it cannot check instead of passing it', () => {
    expect(schemaMismatch(1, {})).toContain('cannot check');
    // an array with no `items` says nothing about what it holds
    expect(schemaMismatch([], { type: 'array' })).toContain('cannot check');
    expect(schemaMismatch({}, { type: 'object' })).toContain('cannot check');
  });

  it('checks an array by its length and by each item', () => {
    const names = { type: 'array', items: { type: 'string' }, minItems: 1, maxItems: 2 };
    expect(schemaMismatch(['a'], names)).toBe(null);
    expect(schemaMismatch(['a', 'b'], names)).toBe(null);
    expect(schemaMismatch([], names)).toBe('the array has 0 items, below the minItems of 1');
    expect(schemaMismatch(['a', 'b', 'c'], names)).toBe('the array has 3 items, above the maxItems of 2');
    expect(schemaMismatch(['a', 5], names)).toBe('item 1: expected string, got number');
    expect(schemaMismatch('a', names)).toBe('expected array, got string');
    // an item that is itself an array of the wrong thing is found, and the keywords of `items` are checked too
    expect(schemaMismatch([['a', 1]], { type: 'array', items: { type: 'array', items: { type: 'string' } } })).toBe('item 0: item 1: expected string, got number');
    expect(schemaMismatch(['a'], { type: 'array', items: { type: 'string', pattern: 'a' } })).toContain('"pattern"');
  });
});
