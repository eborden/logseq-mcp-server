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
  return code_of(readFileSync(join(ROOT, path), 'utf-8'));
}

/**
 * What tool-side code must not contain, as patterns over `code()`: the write handle and its methods, the reconciler and its boot (named by
 * path, or imported by any `use` that has `boot` or `reconcile` in it, braces included), and what changes the status the reconciler
 * reports (`StatusCell::update`, `.publish_site`, the test constructor `staged`).
 */
const FORBIDDEN: [string, RegExp][] = [
  ['IndexWriter', /\bIndexWriter\b/],
  ['WriterOptions', /\bWriterOptions\b/],
  ['the reconciler', /\bReconciler\b/],
  ['semantic::boot or semantic::reconcile as a path', /\bsemantic::(?:boot|reconcile)\b/],
  ['a use that imports boot or reconcile', /\buse\s[^;]*\b(?:boot|reconcile)\b/],
  ['.replace_page', /\.replace_page\b/],
  ['.remove_page', /\.remove_page\b/],
  ['.mark_reconciled', /\.mark_reconciled\b/],
  ['.heartbeat', /\.heartbeat\b/],
  ['a write to the reconciler\'s status (.update)', /\.update\s*\(/],
  ['.publish_site', /\bpublish_site\b/],
  ['.publish_model', /\bpublish_model\b/],
  ['.confirm_model', /\bconfirm_model\b/],
  ['the test constructor of a status cell (staged)', /\bstaged\s*\(/],
];

function forbidden(text: string): string[] {
  return FORBIDDEN.filter(([, pattern]) => pattern.test(text)).map(([name]) => name);
}

const TOOL_SIDE = [...sources('src/tools'), 'src/semantic/search.rs'];

describe('the read side of the semantic index (ADR-0040)', () => {
  it('scans the tool code and the query side', () => {
    expect(TOOL_SIDE).toContain('src/tools/find_blocks/semantic.rs');
    expect(TOOL_SIDE).toContain('src/semantic/search.rs');
    expect(TOOL_SIDE.length).toBeGreaterThan(20);
  });

  it.each(TOOL_SIDE)('%s never names the writer, the reconciler or a method that writes', path => {
    const text = code(path);
    const found = forbidden(text);
    expect(found, `${path} reaches the write side of the index: a tool call must never write it (BR-0002, ADR-0040)`).toEqual([]);
  });

  it('is not vacuous: the query side reads through IndexReader, and the reconciler is where the writer is', () => {
    expect(code('src/semantic/search.rs')).toContain('IndexReader');
    expect(code('src/semantic/boot.rs')).toContain('IndexWriter');
    expect(code('src/semantic/reconcile.rs')).toContain('.replace_page');
  });

  // The ways a scan by substring missed, as the review of #807 found them. Each must be caught, and what looks alike must not be.
  it.each([
    ['use crate::semantic::{boot};', 'a use that imports boot or reconcile'],
    ['use crate::semantic::{status, reconcile::Reconciler};', 'a use that imports boot or reconcile'],
    ['use super::boot;', 'a use that imports boot or reconcile'],
    ['crate::semantic::boot::run(a, b);', 'semantic::boot or semantic::reconcile as a path'],
    ['status.update(|s| s.state = State::Idle);', "a write to the reconciler's status (.update)"],
    ['cell\n    .update(|s| s.chunks = 0);', "a write to the reconciler's status (.update)"],
    ['search.status().publish_site(site);', '.publish_site'],
    ['let cell = StatusCell::staged(None, |s| {});', 'the test constructor of a status cell (staged)'],
    ['let writer = IndexWriter::open(&path, &manifest, &options);', 'IndexWriter'],
    ['writer.replace_page(&record);', '.replace_page'],
  ])('catches %s', (text, name) => {
    expect(forbidden(text)).toContain(name);
  });

  it.each([
    'use crate::semantic::status::State;',
    'use crate::semantic::store::{IndexReader, MAX_CANDIDATE_BLOCKS};',
    'let at = ready.coverage.last_reconciled_ms;',
    'let reboot = 1; let updated = 2;',
    'let n = hits.len(); // .update( is a comment',
  ])('does not take %s for a write', text => {
    expect(forbidden(code_of(text))).toEqual([]);
  });
});

/** The text of a line of Rust as `code()` reads a file's. */
function code_of(text: string): string {
  return text.replace(/\/\/.*$/gm, '').replace(/"(?:[^"\\]|\\.)*"/g, '""');
}
