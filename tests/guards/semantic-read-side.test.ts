import { describe, it, expect } from 'vitest';
import { readdirSync, readFileSync, statSync } from 'fs';
import { join } from 'path';

/**
 * ADR-0040, Mechanical enforcement (#786, #789): a tool call never writes the index. The store hands a tool the read handle
 * (`IndexReader`, a read-only SQLite connection) and the write handle (`IndexWriter`) only to the reconciler, so this is
 * a fact of the types. This guard keeps it one: no code a tool call runs (`src/tools/`, and `src/semantic/search.rs`, the query
 * side `find_blocks` reads the index through) names the writer, its options, the reconciler or its boot, or a method that writes.
 * The positive controls below make sure the scan reads the files it means to, so a moved file can't leave it checking nothing.
 */

const ROOT = new URL('../../', import.meta.url).pathname;

function sources(dir: string): string[] {
  return readdirSync(join(ROOT, dir)).flatMap(entry => {
    const path = join(dir, entry);
    return statSync(join(ROOT, path)).isDirectory() ? sources(path) : path.endsWith('.rs') ? [path] : [];
  });
}

/** Rust code without its comments and string literals, so a doc line that explains the rule is not a use of the name. */
function code(path: string): string {
  return readFileSync(join(ROOT, path), 'utf-8')
    .replace(/\/\/.*$/gm, '')
    .replace(/"(?:[^"\\]|\\.)*"/g, '""');
}

const FORBIDDEN = [
  'IndexWriter',
  'WriterOptions',
  'semantic::boot',
  'semantic::reconcile',
  'Reconciler',
  '.replace_page',
  '.remove_page',
  '.mark_reconciled',
  '.heartbeat',
];

const TOOL_SIDE = [...sources('src/tools'), 'src/semantic/search.rs'];

describe('the read side of the semantic index (ADR-0040)', () => {
  it('scans the tool code and the query side', () => {
    expect(TOOL_SIDE).toContain('src/tools/find_blocks/semantic.rs');
    expect(TOOL_SIDE).toContain('src/semantic/search.rs');
    expect(TOOL_SIDE.length).toBeGreaterThan(20);
  });

  it.each(TOOL_SIDE)('%s never names the writer, the reconciler or a method that writes', path => {
    const text = code(path);
    const found = FORBIDDEN.filter(name => text.includes(name));
    expect(found, `${path} reaches the write side of the index: a tool call must never write it (BR-0002, ADR-0040)`).toEqual([]);
  });

  it('is not vacuous: the query side reads through IndexReader, and the reconciler is where the writer is', () => {
    expect(code('src/semantic/search.rs')).toContain('IndexReader');
    expect(code('src/semantic/boot.rs')).toContain('IndexWriter');
    expect(code('src/semantic/reconcile.rs')).toContain('.replace_page');
  });
});
