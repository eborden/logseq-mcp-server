import { describe, it, expect } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

/**
 * ADR-0050: memories belong under `/memories/global/` or `/memories/projects/<name>/`, and only those are looked up
 * before a task. A model copies an example path, so no memory tool description, error example or error message may name
 * a path anywhere else (#969). `/memories` itself is the list, not a memory, and may be named.
 */

const ROOT = new URL('../../', import.meta.url);
const SRC = fileURLToPath(new URL('src/', ROOT));
const MEMORY_LIST_FILE = new URL('tests/data/parity/tool-list-memory.json', ROOT);

/** `/memories` and the names after it */
const NAMED = /\/memories(?:\/[A-Za-z0-9_<>-]*)*/g;
/** The list, the global folder or a path in it, or one project's folder or a path in it */
const IN_SCOPE = /^\/memories(?:\/global(?:\/[^/]+)*|\/projects(?:\/[^/]+)+)?$/;

function outOfScope(text: string): string[] {
  return (text.match(NAMED) ?? []).filter(path => !IN_SCOPE.test(path.replace(/\/$/, '')));
}

/** Every `description` in a recorded tool list: each tool's, and each of its parameters' */
function descriptions(value: unknown): string[] {
  if (Array.isArray(value)) return value.flatMap(descriptions);
  if (typeof value !== 'object' || value === null) return [];
  return Object.entries(value).flatMap(([key, child]) => (key === 'description' && typeof child === 'string' ? [child] : descriptions(child)));
}

/**
 * The lines of a Rust file that can reach a model: not its comments (a parameter's doc comment is read from the recorded
 * list instead) and not its unit tests, which use root-level paths as test data. `{ROOT}` is `path.rs`'s `/memories`.
 */
function codeLines(source: string): string[] {
  return source
    .split(/^#\[cfg\(test\)\]\nmod tests/m)[0]
    .split('\n')
    .filter(line => !line.trim().startsWith('//'))
    .map(line => line.replaceAll('{ROOT}', '/memories'));
}

/** The source of the memory tools and of what they are built on */
const sources = readdirSync(SRC, { recursive: true, encoding: 'utf-8' })
  .filter(file => /^(memory\/|tools\/memory_).*\.rs$/.test(file))
  .sort();
const lines = sources.flatMap(file => codeLines(readFileSync(SRC + file, 'utf-8')).map(line => ({ file, line })));

describe('the paths the memory tools name (ADR-0050, #969)', () => {
  it('names no path out of scope in a tool or parameter description', () => {
    const texts = descriptions(JSON.parse(readFileSync(MEMORY_LIST_FILE, 'utf-8')));
    expect(texts.filter(text => text.includes('/memories/global/')).length, 'the descriptions with an example path').toBeGreaterThan(0);
    expect(texts.flatMap(outOfScope)).toEqual([]);
  });

  it('names no path out of scope in an error example or message', () => {
    const examples = lines.filter(({ line }) => /\bexample: Some\(.*\/memories/.test(line));
    expect(examples.length, 'the error examples that name a path are still read').toBeGreaterThanOrEqual(5);
    const found = lines.flatMap(({ file, line }) => outOfScope(line).map(path => `${file}: ${path}`));
    expect(found).toEqual([]);
  });

  it('can fail on a root-level path, and on a projects folder that names no project', () => {
    expect(outOfScope('such as /memories/terse-prs')).toEqual(['/memories/terse-prs']);
    expect(outOfScope('path: "/memories/projects"')).toEqual(['/memories/projects']);
    expect(outOfScope('/memories/globals/a, /memories/project/atlas')).toEqual(['/memories/globals/a', '/memories/project/atlas']);
    expect(codeLines('example: Some(format!("{ROOT}/terse-prs")),').flatMap(outOfScope)).toEqual(['/memories/terse-prs']);
  });

  it('passes the list, the two folders and what is in them', () => {
    const text = '/memories, /memories/global, /memories/global/terse-prs, /memories/projects/<name>, /memories/projects/atlas/risks';
    expect(outOfScope(text)).toEqual([]);
  });
});
