import type { ChildProcess } from 'child_process';
import { once } from 'events';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'http';
import type { Socket } from 'net';
import { existsSync, statSync } from 'fs';
import { mkdir, mkdtemp, realpath, rm, writeFile } from 'fs/promises';
import { tmpdir } from 'os';
import { dirname, join, relative, resolve, isAbsolute } from 'path';
import { fileURLToPath } from 'url';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';
import type { LogseqMCPConfig } from '../../../scripts/lib/logseq-api.js';
import { requireRustBinary, rustBinaryPath, serverEnv } from './server-under-test.js';
import type { Json } from './types.js';

/**
 * The setup of the semantic-search integration suite (#813): a real Rust server on the fixture instance, with a `semantic`
 * section that names a stub embedder this file starts, so the suite needs no Ollama, no model and no network beyond loopback.
 *
 * **Where the index goes.** The server keeps `semantic-index.sqlite` next to its config file and refuses a path inside the
 * repository it was started from or inside the graph directory (docs/configuration.md). The fixture instance's own config is
 * `<checkout>/.logseq-instance/config.json`, inside the repository, so it would get no index. Each `SemanticDir` is therefore a fresh
 * `mkdtemp` directory under the OS temp directory, outside the checkout and the fixture graph, holding a copy of the instance's
 * `apiUrl` and `authToken` and a `semantic` section. The server is pointed at it with `LOGSEQ_MCP_CONFIG`. Nothing is shared between
 * two directories, so two files, two workers or two runs never share an index or its lease. `remove()` deletes it (and `assertOutside`
 * refuses a directory that is not outside the checkout).
 *
 * **The stub.** Plain Node `http` on `127.0.0.1`, an Ollama-compatible `POST /api/embed` and `GET /api/tags`. Its vectors are made up
 * and deterministic: each word of a text is hashed into one of `STUB_DIMENSION` coordinates and the vector is normalised, so texts that
 * share words are near each other and nothing else about meaning is claimed. It records every request, and can be told, while the server
 * runs, to refuse, hang or answer with vectors of another length.
 */

export const STUB_MODEL = 'stub-embed-a';
export const STUB_DIMENSION = 64;
/** The prefixes the configs put on queries and documents, so the stub can tell a query from a chunk by its text. */
export const QUERY_PREFIX = 'q: ';
export const DOCUMENT_PREFIX = 'd: ';

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..', '..');

/** How the stub answers `POST /api/embed`. */
export type EmbedMode = 'ok' | 'refuse' | 'hang' | 'wrong-dimension';
/** How the stub answers `GET /api/tags`. */
export type TagsMode = 'ok' | 'refuse';

export interface StubRequest {
  method: string;
  path: string;
  /** The `input` of an `/api/embed` request. */
  inputs: string[];
}

/** A stable 32-bit hash (FNV-1a). */
function fnv1a(text: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    hash ^= text.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash >>> 0;
}

/** The stub's made-up embedding of a text: a normalised bag of hashed words. Deterministic, with no meaning beyond shared words. */
export function stubVector(text: string, dimension: number = STUB_DIMENSION): number[] {
  const vector = new Array<number>(dimension).fill(0);
  for (const word of text.toLowerCase().match(/[a-z0-9]+/g) ?? []) vector[fnv1a(word) % dimension] += 1;
  const norm = Math.sqrt(vector.reduce((sum, x) => sum + x * x, 0));
  if (norm === 0) vector[0] = 1;
  else for (let i = 0; i < dimension; i++) vector[i] /= norm;
  return vector;
}

export class StubEmbedder {
  /** `http://127.0.0.1:<port>`, the value of `semantic.endpoint`. */
  readonly endpoint: string;
  readonly requests: StubRequest[] = [];
  embedMode: EmbedMode = 'ok';
  tagsMode: TagsMode = 'ok';
  /** The models `/api/tags` lists, each with a digest that is a function of its name. */
  models: string[] = [STUB_MODEL];

  private constructor(private readonly server: Server, private readonly sockets: Set<Socket>, port: number) {
    this.endpoint = `http://127.0.0.1:${port}`;
  }

  static async start(): Promise<StubEmbedder> {
    const sockets = new Set<Socket>();
    let stub: StubEmbedder | undefined;
    const server = createServer((request, response) => void stub!.handle(request, response));
    server.on('connection', socket => {
      sockets.add(socket);
      socket.on('close', () => sockets.delete(socket));
    });
    await new Promise<void>((resolveListen, rejectListen) => {
      server.once('error', rejectListen);
      server.listen(0, '127.0.0.1', resolveListen);
    });
    const address = server.address();
    if (address === null || typeof address === 'string') throw new Error('The stub embedder did not get a port.');
    stub = new StubEmbedder(server, sockets, address.port);
    return stub;
  }

  /** The digest `/api/tags` reports for a model: made up, and different for each name, so a changed model changes the index's identity. */
  static digestOf(model: string): string {
    return `sha256-stub-${fnv1a(model).toString(16)}`;
  }

  /** The texts of every `/api/embed` request so far, in order, whether queries or chunks. */
  get embeddedTexts(): string[] {
    return this.requests.filter(request => request.path === '/api/embed').flatMap(request => request.inputs);
  }

  /** How many chunks (texts with the document prefix) were embedded so far. */
  get documentsEmbedded(): number {
    return this.embeddedTexts.filter(text => text.startsWith(DOCUMENT_PREFIX)).length;
  }

  /** How many queries (texts with the query prefix) were embedded so far. */
  get queriesEmbedded(): number {
    return this.embeddedTexts.filter(text => text.startsWith(QUERY_PREFIX)).length;
  }

  /** How many requests reached `path`. */
  count(path: string): number {
    return this.requests.filter(request => request.path === path).length;
  }

  private async handle(request: IncomingMessage, response: ServerResponse): Promise<void> {
    const chunks: Buffer[] = [];
    for await (const chunk of request) chunks.push(chunk as Buffer);
    const path = (request.url ?? '').split('?')[0];
    let inputs: string[] = [];
    if (path === '/api/embed') {
      try {
        const body = JSON.parse(Buffer.concat(chunks).toString('utf8')) as { input?: unknown };
        inputs = Array.isArray(body.input) ? body.input.map(String) : [];
      } catch {
        inputs = [];
      }
    }
    this.requests.push({ method: request.method ?? '', path, inputs });
    const send = (status: number, body: unknown): void => {
      const text = JSON.stringify(body);
      response.writeHead(status, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(text) });
      response.end(text);
    };
    if (path === '/api/tags' && request.method === 'GET') {
      if (this.tagsMode === 'refuse') return send(403, { error: 'refused' });
      return send(200, { models: this.models.map(name => ({ name: `${name}:latest`, model: `${name}:latest`, digest: StubEmbedder.digestOf(name), size: 1 })) });
    }
    if (path === '/api/embed' && request.method === 'POST') {
      // Never answered: the connection stays open until the stub is closed
      if (this.embedMode === 'hang') return;
      // A permanent client error, which the server does not retry
      if (this.embedMode === 'refuse') return send(403, { error: 'refused' });
      const dimension = this.embedMode === 'wrong-dimension' ? STUB_DIMENSION / 2 : STUB_DIMENSION;
      return send(200, { model: STUB_MODEL, embeddings: inputs.map(text => stubVector(text, dimension)) });
    }
    return send(404, { error: 'not found' });
  }

  /** Stops listening and drops every connection, hung ones included. */
  async close(): Promise<void> {
    for (const socket of this.sockets) socket.destroy();
    await new Promise<void>(done => this.server.close(() => done()));
  }
}

/** `child` is `parent` or below it, after links are followed. */
function isInside(child: string, parent: string): boolean {
  const path = relative(parent, child);
  return path === '' || (!path.startsWith('..') && !isAbsolute(path));
}

/** What a `semantic` section of the config holds beyond the stub's endpoint. */
export interface SectionOptions {
  model?: string;
  /** The section is left out altogether, as a user who has not turned the feature on. */
  omit?: boolean;
  /** Replaces the stub's endpoint, for a test of an endpoint that is not there. */
  endpoint?: string;
  dimension?: number;
  /** Adds a `memory` section with its defaults, which turns the memory tools on (#918). */
  memory?: boolean;
}

/**
 * One directory for one server's config and index: a fresh `mkdtemp` outside the checkout. Make one per test file (or per server that
 * must not share an index) and `remove()` it afterwards.
 */
export class SemanticDir {
  readonly configPath: string;
  readonly indexPath: string;
  readonly home: string;

  private constructor(readonly dir: string) {
    this.configPath = join(dir, 'config.json');
    this.indexPath = join(dir, 'semantic-index.sqlite');
    this.home = join(dir, 'home');
  }

  /**
   * @param inside make it a directory of a made-up repository (an empty `.git` directory in it) and start servers from it, so the
   *   config file is inside the repository the server was started from: the server must then place no index. The directory is still
   *   outside the checkout.
   */
  static async create(label: string, options: { inside?: boolean } = {}): Promise<SemanticDir> {
    const dir = await realpath(await mkdtemp(join(tmpdir(), `logseq-mcp-semantic-${label}-`)));
    const made = new SemanticDir(dir);
    // Refused before anything is written: never under the checkout (the repository the index is kept out of) or the fixture graph
    if (isInside(dir, repoRoot) || isInside(dir, join(repoRoot, 'tests', 'fixtures'))) {
      await rm(dir, { recursive: true, force: true });
      throw new Error(`The semantic setup made ${dir}, which is inside the checkout ${repoRoot}. The OS temp directory must be outside it.`);
    }
    await mkdir(made.home, { recursive: true });
    if (options.inside) await mkdir(join(dir, '.git'));
    return made;
  }

  /** Writes `config.json`: the fixture instance's address and token, and a `semantic` section naming the stub. Mode 0600, as the token is in it. */
  async writeConfig(fixture: LogseqMCPConfig, stub: StubEmbedder, options: SectionOptions = {}): Promise<void> {
    const config: Record<string, unknown> = { apiUrl: fixture.apiUrl, authToken: fixture.authToken };
    if (fixture.timeoutMs !== undefined) config.timeoutMs = fixture.timeoutMs;
    if (!options.omit) {
      config.semantic = {
        endpoint: options.endpoint ?? stub.endpoint,
        model: options.model ?? STUB_MODEL,
        dimension: options.dimension ?? STUB_DIMENSION,
        queryPrefix: QUERY_PREFIX,
        documentPrefix: DOCUMENT_PREFIX,
      };
    }
    if (options.memory) config.memory = {};
    await writeFile(this.configPath, JSON.stringify(config), { mode: 0o600 });
  }

  /** The index file exists. */
  get hasIndex(): boolean {
    return existsSync(this.indexPath);
  }

  /** The permission bits of the index file. */
  get indexMode(): number {
    return statSync(this.indexPath).mode & 0o777;
  }

  /** Deletes the directory and everything in it. */
  async remove(): Promise<void> {
    await rm(this.dir, { recursive: true, force: true });
  }
}

/** The result of one `logseq_find_blocks` call, as the server sent it. */
export interface FindResult {
  results: Json;
  meta: Json;
  isError: boolean;
  /** The first content block's text, for an error result. */
  text: string;
}

/** A server process over `SemanticDir`'s config. */
export class SemanticServer {
  private readonly stderrChunks: string[] = [];

  private constructor(readonly mcp: Client, private readonly transport: StdioClientTransport, readonly dir: SemanticDir) {
    transport.stderr?.on('data', chunk => this.stderrChunks.push(String(chunk)));
  }

  /** Starts the Rust server on `dir`'s config, in `dir` when it is a made-up repository and in the checkout otherwise. */
  static async start(dir: SemanticDir, options: { cwd?: string } = {}): Promise<SemanticServer> {
    requireRustBinary();
    const transport = new StdioClientTransport({
      command: rustBinaryPath(),
      args: [],
      env: serverEnv(dir.configPath, dir.home, { tips: false }),
      cwd: options.cwd ?? repoRoot,
      stderr: 'pipe',
    });
    const mcp = new Client({ name: 'logseq-integration-semantic', version: '1.0.0' }, { capabilities: {} });
    await mcp.connect(transport);
    return new SemanticServer(mcp, transport, dir);
  }

  /** The server's process id, for a test that suspends it with a signal. */
  get pid(): number {
    const pid = this.transport.pid;
    // Never 0 or null to `process.kill`: 0 would signal the whole process group
    if (!pid) throw new Error('The semantic server has no process id.');
    return pid;
  }

  /** What the server wrote to stderr so far, one entry per line. */
  get stderrLines(): string[] {
    return this.stderrChunks.join('').split('\n').filter(line => line.length > 0);
  }

  /** `logseq_find_blocks` with these arguments (full results, not slim: the suites read the whole block). */
  async findBlocks(args: Record<string, unknown>): Promise<FindResult> {
    const result = (await this.mcp.callTool(
      { name: 'logseq_find_blocks', arguments: { slim_results: false, ...args } },
      undefined,
      { timeout: 170_000 }
    )) as { content: Array<{ type: string; text: string }>; isError?: boolean };
    const text = result.content[0]?.text ?? '';
    if (result.isError) return { results: null, meta: null, isError: true, text };
    const second = result.content[1]?.text;
    return {
      results: JSON.parse(text) as Json,
      meta: second === undefined ? null : (JSON.parse(second) as { meta: Json }).meta,
      isError: false,
      text,
    };
  }

  /** Waits, bounded, until a stderr line of the server matches; fails with the lines it has. Stderr arrives a little after the status it reports. */
  async waitForStderr(pattern: RegExp, timeoutMs = 30_000): Promise<string> {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const found = this.stderrLines.find(line => pattern.test(line));
      if (found) return found;
      if (Date.now() > deadline) throw new Error(`No stderr line matching ${pattern} within the bound. Lines: ${JSON.stringify(this.stderrLines)}.\n${SETUP_POINTER}`);
      await new Promise(done => setTimeout(done, 100));
    }
  }

  /**
   * Closes the server's stdin and waits for it to exit by itself, as a client that shuts down cleanly does, so the server runs
   * its own shutdown and releases the writer lease. `close` sends SIGTERM at once (the MCP SDK aborts the process), which skips
   * that. Fails loud if the process is not there or does not exit with code 0 within the bound.
   */
  async exitCleanly(timeoutMs = 10_000): Promise<void> {
    // The SDK keeps the child private and offers no way to close only its stdin
    const child = (this.transport as unknown as { _process?: ChildProcess })._process;
    if (!child?.stdin) throw new Error(`The semantic server has no process to close. ${SETUP_POINTER}`);
    const exited = once(child, 'exit', { signal: AbortSignal.timeout(timeoutMs) });
    child.stdin.end();
    const [code, signal] = await exited.catch((error: unknown) => {
      throw new Error(
        `The semantic server did not exit within ${timeoutMs} ms of its stdin closing. Last stderr lines: ${this.stderrLines.slice(-5).join(' | ')}. ${SETUP_POINTER}`,
        { cause: error }
      );
    });
    if (code !== 0) throw new Error(`The semantic server did not exit cleanly (code ${code}, signal ${signal}). ${SETUP_POINTER}`);
    await this.close();
  }

  /** Stops the process. */
  async close(): Promise<void> {
    await this.mcp.close().catch(() => undefined);
  }
}

/** The warnings of a result's meta, by code. */
export function warningCodes(meta: Json): string[] {
  return ((meta?.warnings ?? []) as Array<{ code: string }>).map(warning => warning.code);
}

/** The message of the warning with this code. */
export function warningMessage(meta: Json, code: string): string {
  const found = ((meta?.warnings ?? []) as Array<{ code: string; message: string }>).find(warning => warning.code === code);
  if (!found) throw new Error(`No ${code} warning in ${JSON.stringify(meta?.warnings ?? [])}`);
  return found.message;
}

const SETUP_POINTER = 'See "Semantic search suite" in tests/integration/setup.md.';

/**
 * Polls `query` until the index is ready, which `meta.ranking.index` says: `state` is `idle` (the reconciler's pass is over) and no
 * `index_partial` warning is on the result. A bounded poll, never a sleep: it fails with the last status it saw.
 *
 * @returns the ready result
 */
export async function waitUntilReady(server: SemanticServer, query: string, options: { timeoutMs?: number; intervalMs?: number } = {}): Promise<FindResult> {
  const deadline = Date.now() + (options.timeoutMs ?? 90_000);
  const interval = options.intervalMs ?? 250;
  let last = 'no answer yet';
  for (;;) {
    const found = await server.findBlocks({ query });
    if (found.isError) {
      last = `an error result: ${found.text.slice(0, 200)}`;
    } else {
      const index = found.meta?.ranking?.index;
      last = index
        ? `meta.ranking.index ${JSON.stringify(index)}, warnings ${JSON.stringify(warningCodes(found.meta))}`
        : `no meta.ranking (warnings ${JSON.stringify(warningCodes(found.meta))}); server stderr: ${server.stderrLines.slice(-5).join(' | ')}`;
      if (index?.state === 'idle' && !warningCodes(found.meta).includes('index_partial')) return found;
    }
    if (Date.now() > deadline) {
      throw new Error(`The semantic index was not ready within the bound. Last status: ${last}.\n${SETUP_POINTER}`);
    }
    await new Promise(done => setTimeout(done, interval));
  }
}

/**
 * Polls `query` until the result carries a `semantic_unavailable` warning whose message matches `cause`, failing with the last message
 * seen. For a state the server reaches by itself after boot (the warning of "still starting" comes first and is not matched).
 */
export async function waitForFallback(server: SemanticServer, query: string, cause: RegExp, options: { timeoutMs?: number } = {}): Promise<FindResult> {
  const deadline = Date.now() + (options.timeoutMs ?? 30_000);
  let last = '';
  for (;;) {
    const found = await server.findBlocks({ query });
    last = found.isError ? `an error result: ${found.text.slice(0, 200)}` : (warningCodes(found.meta).includes('semantic_unavailable') ? warningMessage(found.meta, 'semantic_unavailable') : 'no semantic_unavailable warning');
    if (!found.isError && cause.test(last)) return found;
    if (Date.now() > deadline) throw new Error(`No fallback matching ${cause} within the bound. Last: ${last.slice(0, 300)}.\n${SETUP_POINTER}`);
    await new Promise(done => setTimeout(done, 250));
  }
}

export { repoRoot };
