import { describe, it, expect, beforeAll, afterAll } from 'vitest';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, sep } from 'node:path';
import { LogseqClient } from '../../scripts/lib/logseq-api.js';
import { InvalidParameterError } from './helpers/errors.js';
import { checkLinks, checkLinksFrom } from './helpers/tools.js';
import { connectFixture } from './helpers/fixture-client.js';

/**
 * logseq_check_links (#146) against the fixture graph, with exact results.
 *
 * Read-only. The pages it relies on (tests/fixtures/README.md, "Page resolution and
 * aliases"): `project atlas` declares the alias `atlas`, whose stub has no file; `project
 * borealis` and `project cascade` both declare `roadmap`; `archive` exists with no file and no
 * alias; `Alice` has a file and a capitalized original name.
 */

/** Terms no fixture page or alias has. */
const MADE_UP = ['zz check links probe 146 alpha', 'zz check links probe 146 beta'];

describe('check_links on the fixture graph (#146)', () => {
  let client: LogseqClient;
  /** Every API call the tool makes, by method, so a stray Editor call is counted too */
  const calls: string[] = [];

  /** `calls` is the number of API calls of any method; `methods` names them. */
  const counted = async <T>(run: () => Promise<T>): Promise<{ result: T; calls: number; methods: string[] }> => {
    const before = calls.length;
    const result = await run();
    const methods = calls.slice(before);
    return { result, calls: methods.length, methods };
  };

  beforeAll(async () => {
    ({ client } = await connectFixture());

    const original = client.callAPI.bind(client);
    client.callAPI = (async (method: string, args?: any[]) => {
      calls.push(method);
      return original(method, args);
    }) as typeof client.callAPI;
  });

  it('resolves names, aliases and file-less pages, and fails what is missing or ambiguous, in one query', async () => {
    const before = `ALICE and project atlas use atlas; see archive, the roadmap, ${MADE_UP[0]} and ${MADE_UP[1]}.`;
    const after =
      `[[ALICE]] and [[project atlas]] use [[atlas]]; see [[archive]], the [[roadmap]], ` +
      `[[${MADE_UP[0]}]] and [[${MADE_UP[1]}]].`;

    const { result, calls: used, methods } = await counted(() => checkLinks(client, before, after));

    // One call in all, and it is the Datalog query: no Editor call
    expect(used).toBe(1);
    expect(methods).toEqual(['logseq.DB.datascriptQuery']);
    expect(result.prose).toEqual({ ok: true });
    expect(result.brackets).toEqual({ ok: true, opens: 7, closes: 7 });
    expect(result.refsPreserved).toEqual({ ok: true, removed: [] });
    expect(result.refs).toEqual({
      ok: false,
      resolved: [
        { term: 'ALICE', page: 'Alice', matchedBy: 'name' },
        // File-less, but a page: linking it creates nothing
        { term: 'archive', page: 'archive', matchedBy: 'name' },
        // The stub has no file, so the alias reaches the page that declares it
        { term: 'atlas', page: 'project atlas', matchedBy: 'alias' },
        { term: 'project atlas', page: 'project atlas', matchedBy: 'name' },
      ],
      unresolved: MADE_UP,
      ambiguous: [
        {
          term: 'roadmap',
          candidates: ['project borealis', 'project cascade'],
          totalCandidates: 2,
          preexisting: false,
        },
      ],
    });
    expect(result.ok).toBe(false);
    expect(result.totals).toEqual({ refsBefore: 0, refsAfter: 7, terms: 7 });
    expect(result.warnings).toEqual([]);
  });

  it('passes a pass that links only real pages', async () => {
    const { result } = await counted(() =>
      checkLinks(client, 'Alice reviewed atlas.', '[[Alice]] reviewed [[atlas]].')
    );

    expect(result.ok).toBe(true);
    expect(result.refs.resolved).toEqual([
      { term: 'Alice', page: 'Alice', matchedBy: 'name' },
      { term: 'atlas', page: 'project atlas', matchedBy: 'alias' },
    ]);
  });

  it('reports an ambiguous ref the note already had without failing on it', async () => {
    const { result } = await counted(() =>
      checkLinks(client, 'Alice and the [[roadmap]]', '[[Alice]] and the [[roadmap]]')
    );

    expect(result.ok).toBe(true);
    expect(result.refs.ambiguous).toEqual([
      { term: 'roadmap', candidates: ['project borealis', 'project cascade'], totalCandidates: 2, preexisting: true },
    ]);
  });

  it('fails a second copy of the ambiguous roadmap, even though the note already linked it', async () => {
    const { result } = await counted(() =>
      checkLinks(client, '[[roadmap]] and the roadmap', '[[roadmap]] and the [[roadmap]]')
    );

    expect(result.ok).toBe(false);
    expect(result.refs.ambiguous).toEqual([
      { term: 'roadmap', candidates: ['project borealis', 'project cascade'], totalCandidates: 2, preexisting: false },
    ]);
  });

  it('fails a removed ref, which the prose check alone passes', async () => {
    const { result } = await counted(() =>
      checkLinks(client, '[[Alice]] met Bob', 'Alice met [[Bob]]')
    );

    expect(result.prose).toEqual({ ok: true });
    expect(result.refs.ok).toBe(true);
    expect(result.refsPreserved).toEqual({ ok: false, removed: [{ term: 'Alice', before: 1, after: 0 }] });
    expect(result.ok).toBe(false);
  });

  it('makes no call for a text without refs', async () => {
    const { result, calls: used } = await counted(() => checkLinks(client, 'no links', 'no links'));

    expect(result.ok).toBe(true);
    expect(used).toBe(0);
  });
});

/**
 * before_path and after_path (ADR-0039) against the fixture graph. The files are written by the test under the OS
 * temp directory (the one allowed directory the test controls: the server inherits its TMPDIR) and hold made-up text.
 *
 * Where things are matters, because a path lexically under the temp directory costs no `getCurrentGraph` call and a
 * path outside it does (ADR-0039, point 9). Two tests depend on it: the refusal reads `README.md` of the checkout,
 * which is outside the allow-list only while the checkout is not under the OS temp directory, so `beforeAll` fails loud
 * (no skip) when it is; and the graph-directory test (the instance's graph copy, `.logseq-instance/graph/`) counts
 * the graph call only when the copy is not under the temp directory, and counts none when it is, so it holds either way.
 */
const lexicallyUnderTemp = (path: string): boolean =>
  path.startsWith(tmpdir().replace(/[\\/]+$/, '') + sep) && !path.split(/[\\/]/).some(part => part === '.' || part === '..');

describe('check_links reads its texts from files (ADR-0039)', () => {
  let client: LogseqClient;
  let dir: string;
  const calls: string[] = [];

  beforeAll(async () => {
    ({ client } = await connectFixture());
    if (lexicallyUnderTemp(join(process.cwd(), 'README.md'))) {
      throw new Error(
        `The checkout (${process.cwd()}) is under the OS temp directory (${tmpdir()}), so its README.md is an allowed file and ` +
          'the refusal test has nothing outside the allow-list to read. Run the integration tests from a checkout outside it.'
      );
    }
    dir = await mkdtemp(join(tmpdir(), 'lsmcp-check-links-it-'));
    const original = client.callAPI.bind(client);
    client.callAPI = (async (method: string, args?: any[]) => {
      calls.push(method);
      return original(method, args);
    }) as typeof client.callAPI;
  });

  afterAll(async () => {
    if (dir) await rm(dir, { recursive: true, force: true });
  });

  const write = async (name: string, text: string): Promise<string> => {
    const path = join(dir, name);
    await writeFile(path, text);
    return path;
  };

  it('gives the verdict of the same text inline, for CRLF, no trailing newline, an empty file and multi-byte text', async () => {
    const texts: Array<[string, string, string]> = [
      ['crlf', 'ALICE met Bob\r\nabout atlas\r\n', '[[ALICE]] met [[Bob]]\r\nabout [[atlas]]\r\n'],
      ['no trailing newline', 'Alice reviewed atlas.', '[[Alice]] reviewed [[atlas]].'],
      ['unresolved and ambiguous refs', 'the roadmap and zz probe 769', 'the [[roadmap]] and [[zz probe 769]]'],
      ['an empty file', '', ''],
      ['multi-byte', 'caf\u00e9 \u{1F680} Alice \u4f60\u597d', 'caf\u00e9 \u{1F680} [[Alice]] \u4f60\u597d'],
      ['prose that changed', 'Alice met Bob', 'Alice met [[Bob]] later'],
    ];
    for (const [name, before, after] of texts) {
      const inline = await checkLinks(client, before, after);
      const byFile = await checkLinksFrom(client, {
        before_path: await write(`${name}-before.md`, before),
        after_path: await write(`${name}-after.txt`, after),
      });
      expect(byFile, name).toEqual(inline);
    }
  });

  it('takes one text of each kind, and counts the calls of a path as the ADR says', async () => {
    const before = await write('one-of-each.md', 'Alice reviewed atlas.');
    const before_calls = calls.length;
    const result = await checkLinksFrom(client, { before_path: before, after: '[[Alice]] reviewed [[atlas]].' });
    expect(result.ok).toBe(true);
    // under the temp directory: the one query, and no question to LogSeq about the graph directory
    expect(calls.slice(before_calls)).toEqual(['logseq.DB.datascriptQuery']);
  });

  it('refuses both and neither of a pair before it reads a file or calls LogSeq', async () => {
    const path = await write('pair.md', 'x');
    const before_calls = calls.length;
    await expect(checkLinksFrom(client, { before: 'x', before_path: path, after: 'x' })).rejects.toThrow(
      "Invalid parameter 'before': before and before_path\n\nExpected: exactly one of before and before_path"
    );
    await expect(checkLinksFrom(client, { after: 'x' })).rejects.toBeInstanceOf(InvalidParameterError);
    await expect(checkLinksFrom(client, { before: 'x' })).rejects.toThrow("Invalid parameter 'after': none given");
    expect(calls.length).toBe(before_calls);
  });

  it('reads a file of the graph directory, asking LogSeq for it once', async () => {
    const graph = (await client.callAPI<{ path: string }>('logseq.App.getCurrentGraph')).path;
    const before_calls = calls.length;
    // Alice.md is a page of the fixture graph; the text is the same inline
    const path = join(graph, 'pages', 'Alice.md');
    const { readFile } = await import('node:fs/promises');
    const text = await readFile(path, 'utf8');
    const inline = await checkLinks(client, text.replace(/\[\[|\]\]/g, ''), text);
    const inline_calls = calls.length;
    const byFile = await checkLinksFrom(client, { before: text.replace(/\[\[|\]\]/g, ''), after_path: path });
    expect(byFile).toEqual(inline);
    // the inline run made the query; a path outside the temp directory adds the one graph question, and a graph copy
    // that is itself under the temp directory (a lexically allowed path) adds none
    const asked = lexicallyUnderTemp(path) ? 0 : 1;
    const made = calls.slice(inline_calls);
    expect(made.filter(method => method === 'logseq.App.getCurrentGraph')).toHaveLength(asked);
    expect(made.filter(method => method === 'logseq.DB.datascriptQuery')).toHaveLength(1);
    expect(made.length).toBe(1 + asked);
    expect(calls.slice(before_calls, inline_calls).filter(method => method === 'logseq.App.getCurrentGraph')).toHaveLength(0);
  });

  it('refuses a path outside the allowed directories with the one reason, and no file contents', async () => {
    // a real .md file of this repository: outside the temp directory and the graph's copy
    const outside = join(process.cwd(), 'README.md');
    const error = await checkLinksFrom(client, { before_path: outside, after: '' }).catch((thrown: unknown) => thrown);
    expect(error).toBeInstanceOf(InvalidParameterError);
    const message = (error as Error).message;
    expect(message).toContain("Invalid parameter 'before_path'");
    expect(message).toContain('(not a file the tool may read)');
    expect(message).toContain('an absolute path to a .md, .org or .txt file under one of:');
    expect(message).toContain(tmpdir().replace(/\/$/, ''));
    // it names the path as given and the directories as configured, and says nothing of the file
    const { readFile } = await import('node:fs/promises');
    const firstLine = (await readFile(outside, 'utf8')).split('\n').find(line => line.trim().length > 20) ?? '';
    expect(firstLine.length).toBeGreaterThan(0);
    expect(message).not.toContain(firstLine);
    // a path that does not exist is the same answer
    const missing = await checkLinksFrom(client, { before_path: join(process.cwd(), 'no-such-note-769.md'), after: '' }).catch(
      (thrown: unknown) => thrown
    );
    expect((missing as Error).message).toContain('(not a file the tool may read)');
  });

  it('refuses a file of the wrong type or too large, naming the path as given', async () => {
    const json = await write('data.json', '{"a": 1}');
    await expect(checkLinksFrom(client, { before_path: json, after: '' })).rejects.toThrow('(not a file the tool may read)');
    const big = await write('big.md', 'x'.repeat(50_001));
    await expect(checkLinksFrom(client, { before_path: big, after: '' })).rejects.toThrow('too large, more than 50000 characters');
  });
});
