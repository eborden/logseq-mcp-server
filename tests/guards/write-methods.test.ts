import { describe, it, expect } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

/**
 * BR-0002 and ADR-0046: the server writes to a graph only through the memory tools, and only `src/memory/write.rs` names
 * a LogSeq method that writes. Every method the crate calls is named as a string, so this reads the source for them: a
 * method outside the two lists below fails wherever it is, so a new one is put on a list on purpose.
 */

const SRC = fileURLToPath(new URL('../../src/', import.meta.url));
const WRITER = 'memory/write.rs';

/** Methods that only read */
const READS = [
  'logseq.App.getCurrentGraph',
  'logseq.App.getCurrentGraphConfigs',
  'logseq.App.getUserConfigs',
  'logseq.DB.datascriptQuery',
  'logseq.Editor.getAllPages',
  'logseq.Editor.getBlock',
  'logseq.Editor.getCurrentBlock',
  'logseq.Editor.getCurrentPage',
  'logseq.Editor.getPage',
  'logseq.Editor.getPageBlocksTree',
  'logseq.Editor.getPageLinkedReferences',
  'logseq.Editor.getSelectedBlocks',
];
/** The methods that write, which only the writer names */
const WRITES = [
  'logseq.Editor.appendBlockInPage',
  'logseq.Editor.createPage',
  'logseq.Editor.deletePage',
  'logseq.Editor.insertBatchBlock',
  'logseq.Editor.renamePage',
  'logseq.Editor.updateBlock',
];
/** Never called, by any file (#919) */
const FORBIDDEN = /\b(removeBlock|upsertBlockProperty|removeBlockProperty)\b/g;
/** Names a unit test makes up, in the one file that holds it */
const MADE_UP: Record<string, string[]> = { 'client.rs': ['logseq.Editor.nope'], 'wire/reading.rs': ['logseq.Test.method'] };

/** A method of the plugin API (its namespaces start with a capital, unlike `logseq.table.*` properties), or one built from parts. */
const NAMED = /logseq\.(?:[A-Z][A-Za-z]*\.(?:[A-Za-z_]+|\{)|\{)/g;

function violations(file: string, source: string): string[] {
  const allowed = [...READS, ...(file === WRITER ? WRITES : []), ...(MADE_UP[file] ?? [])];
  return [
    ...(source.match(NAMED) ?? []).filter(method => !allowed.includes(method)),
    ...(source.match(FORBIDDEN) ?? []),
  ].map(found => `${file}: ${found}`);
}

const sources = (readdirSync(SRC, { recursive: true }) as string[])
  .filter(file => file.endsWith('.rs'))
  .map(file => [file, readFileSync(SRC + file, 'utf-8')] as const);

describe('the LogSeq methods the server names (BR-0002, ADR-0046)', () => {
  it('names a write method only in the memory writer, and no method off the lists', () => {
    expect(sources.flatMap(([file, source]) => violations(file, source))).toEqual([]);
  });

  it('reads the writer, which names every write method, so the check above has something to hold', () => {
    const writer = sources.find(([file]) => file === WRITER)?.[1] ?? '';
    expect(WRITES.filter(method => !writer.includes(`"${method}"`))).toEqual([]);
  });

  it('refuses a write method elsewhere, an unlisted one, a forbidden one and one built from parts', () => {
    expect(violations('tools/find_pages/mod.rs', 'call("logseq.Editor.createPage")')).toEqual(['tools/find_pages/mod.rs: logseq.Editor.createPage']);
    expect(violations('memory/create.rs', 'call("logseq.Editor.updateBlock")')).toHaveLength(1);
    expect(violations(WRITER, 'call("logseq.Editor.moveBlock")')).toEqual(['memory/write.rs: logseq.Editor.moveBlock']);
    expect(violations(WRITER, 'call("logseq.Editor.removeBlock")')).not.toEqual([]);
    expect(violations(WRITER, 'upsertBlockProperty removeBlockProperty')).toHaveLength(2);
    expect(violations('client.rs', 'format!("logseq.Editor.{name}")')).toHaveLength(1);
    expect(violations('client.rs', 'format!("logseq.{name}")')).toHaveLength(1);
    expect(violations('memory/file_text.rs', '"logseq.table.version", "logseq.color"')).toEqual([]);
  });
});
