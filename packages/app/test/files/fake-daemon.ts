/**
 * A small daemon for the tests of remote files (#2537): `hello`, the push stream, `files.stat`
 * and `files.read`, with the protocol's own schemas, over real HTTP. A test can make it slow,
 * wrong, forgetful or absent, and can see exactly which pieces it was asked for.
 */
import { createHash, randomUUID } from "node:crypto";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import {
  ARTIFACTS_LIST_METHOD,
  type ArtifactView,
  FILE_PIECE_MAX_BYTES,
  FILES_READ_METHOD,
  FILES_STAT_METHOD,
  type FileRef,
  FilesReadParamsSchema,
  FilesStatParamsSchema,
  PROTOCOL_VERSION,
  RUNS_LIST_METHOD,
  type RunSummaryView,
  type FileOmitted,
  type FileView,
} from "@orrery/protocol";
import { WebSocketServer } from "ws";
import type { PartSize } from "../../src/main/files/pace.js";

export interface FakeFile {
  name: string;
  mediaType: string;
  bytes: Buffer;
  omitted?: FileOmitted;
}

export const sha256 = (bytes: Uint8Array): string => createHash("sha256").update(bytes).digest("hex");

/**
 * In place of the measured pace (#2781), for tests that count calls: each one asks for a whole piece,
 * however long this machine takes.
 */
export const wholePieces = (): PartSize => ({ bytes: FILE_PIECE_MAX_BYTES, answered: () => undefined });

export class FakeDaemon {
  /** By artifact id, or by `<run id>/<media id>`. Replace an entry's `bytes` to change the file. */
  readonly files = new Map<string, FakeFile>();
  /** The offset of every `files.read` that was answered with its piece, in order. */
  readonly served: number[] = [];
  /** The offset of every `files.read` that arrived, answered or not. */
  readonly asked: number[] = [];
  /** How many bytes each of those asked for. */
  readonly lengths: number[] = [];
  stats = 0;
  /** The `knownHash` of each `files.stat` (#2545). Refused unless `fileFields` lists it. */
  readonly known: (string | undefined)[] = [];
  /** `hello.fileFields`. */
  fileFields: string[] | undefined;
  /** Runs before a file is described: wait here to be slow, or throw a `Refusal`. */
  beforeStat: () => Promise<unknown> | void = () => undefined;
  /** What `runs.list` and `artifacts.list` answer (#2546): by run id. */
  readonly runs = new Map<string, Partial<RunSummaryView>>();
  readonly artifacts = new Map<string, ArtifactView[]>();
  /** Other methods a test answers itself. Name them in `methods` as well, before a client says hello. */
  readonly answers = new Map<string, (params: unknown) => unknown>();
  /** Every call that arrived, by method, `hello` and the ones that were refused included. */
  readonly calls: string[] = [];
  /** The file each `files.stat` asked about. */
  readonly described: string[] = [];
  /** Whom the caller is, for a daemon without a token. */
  principal: string | undefined;
  /** `files.*` calls being answered now, and the most there ever were at once. */
  busy = 0;
  mostBusy = 0;
  /** What the caller's credential holds (#2540). Absent: whatever it takes, and nothing is said of it. */
  permissions: string[] | undefined;
  /** Requests without this bearer token are refused. */
  token: string | undefined;
  methods = [FILES_STAT_METHOD, FILES_READ_METHOD, "operator.discover"];
  /** Runs before a piece is answered: wait here to be slow. */
  beforePiece: (offset: number) => Promise<unknown> | void = () => undefined;
  /** The bytes to send instead of the piece, or `undefined` for the right ones. */
  tamper: (offset: number, piece: Buffer) => Buffer | undefined = () => undefined;
  /** Cut the connection halfway through the answer to this piece. */
  cut: (offset: number) => boolean = () => false;
  identity = { workspaceId: randomUUID(), instanceId: randomUUID() };
  private listening = 0;
  private readonly server = createServer((request, response) => void this.handle(request, response));
  private readonly sockets = new WebSocketServer({
    server: this.server,
    path: "/socket",
    handleProtocols: (offered) => (offered.has("orrery.v1") ? "orrery.v1" : false),
    verifyClient: ({ req }: { req: IncomingMessage }) =>
      !this.token || (req.headers["sec-websocket-protocol"] ?? "").includes(`orrery.bearer.${this.token}`),
  });

  static async start(): Promise<FakeDaemon> {
    const daemon = new FakeDaemon();
    daemon.sockets.on("connection", (socket) => {
      socket.on("error", () => undefined);
      socket.on("message", (data: Buffer) => {
        const { id, method } = JSON.parse(data.toString()) as { id: number; method: string };
        const result = method === "subscribe" ? { subscriptionId: randomUUID(), replayed: 0 } : { stopped: false };
        socket.send(JSON.stringify({ kind: "response", id, ok: true, result }));
      });
    });
    await daemon.comeBack();
    daemon.listening = (daemon.server.address() as AddressInfo).port;
    return daemon;
  }

  get port(): number {
    return this.listening;
  }

  get url(): string {
    return `http://127.0.0.1:${this.port}`;
  }

  add(id: string, mediaType: string, bytes: Buffer, name = `${id}.bin`): { kind: "artifact"; artifactId: string } {
    this.files.set(id, { name, mediaType, bytes });
    return { kind: "artifact", artifactId: id };
  }

  view(id: string): FileView {
    const { name, mediaType, bytes } = this.files.get(id)!;
    return {
      ref: { kind: "artifact", artifactId: id },
      name,
      mediaType,
      size: bytes.length,
      contentHash: sha256(bytes),
    };
  }

  /** Every open connection, cut. */
  drop(): void {
    this.server.closeAllConnections();
    for (const socket of this.sockets.clients) socket.terminate();
  }

  /** Nothing listens any more, as after a cable is pulled. */
  async leave(): Promise<void> {
    const closed = new Promise((resolve) => this.server.close(resolve));
    this.drop();
    await closed;
  }

  /** On the port it had. */
  comeBack(): Promise<void> {
    return new Promise((resolve) => this.server.listen(this.listening, "127.0.0.1", resolve));
  }

  /** To every client of the push stream. */
  push(method: string, params: object): void {
    for (const socket of this.sockets.clients)
      socket.send(JSON.stringify({ kind: "notification", method, params: { subscriptionId: "all", ...params } }));
  }

  /** A run with this file as an artifact, which `artifacts.list` names from now on. */
  addTo(runId: string, id: string, mediaType: string, bytes: Buffer, createdAt = "2026-01-01T00:00:00.000Z"): FileRef {
    const ref = this.add(id, mediaType, bytes, id);
    this.artifacts.set(runId, [
      ...(this.artifacts.get(runId) ?? []),
      { id, kind: "file", name: id, version: 1, mediaType, size: bytes.length, createdAt, contentHash: sha256(bytes) },
    ]);
    return ref;
  }

  async stop(): Promise<void> {
    this.drop();
    await new Promise((resolve) => this.sockets.close(resolve));
    await new Promise((resolve) => this.server.close(resolve));
  }

  private async handle(request: IncomingMessage, response: ServerResponse): Promise<void> {
    const chunks: Buffer[] = [];
    for await (const chunk of request) chunks.push(chunk as Buffer);
    if (this.token && request.headers.authorization !== `Bearer ${this.token}`) {
      response.writeHead(401).end();
      return;
    }
    const { id, method, params } = JSON.parse(Buffer.concat(chunks).toString()) as {
      id: number;
      method: string;
      params: unknown;
    };
    this.calls.push(method);
    const files = method === FILES_STAT_METHOD || method === FILES_READ_METHOD;
    if (files) this.mostBusy = Math.max(this.mostBusy, ++this.busy);
    try {
      const result = await this.answer(method, params);
      const body = JSON.stringify({ kind: "response", id, ok: true, result });
      response.writeHead(200, { "content-type": "application/json", "content-length": Buffer.byteLength(body) });
      const { offset } = (params ?? {}) as { offset?: number };
      if (method === FILES_READ_METHOD && this.cut(offset!)) {
        response.write(body.slice(0, body.length / 2), () => response.destroy());
        return;
      }
      if (method === FILES_READ_METHOD) this.served.push(offset!);
      response.end(body);
    } catch (error) {
      const code = error instanceof Refusal ? error.code : "PROTOCOL_MESSAGE";
      response.writeHead(200, { "content-type": "application/json" });
      response.end(
        JSON.stringify({ kind: "response", id, ok: false, error: { code, message: (error as Error).message } }),
      );
    } finally {
      if (files) this.busy -= 1;
    }
  }

  private async answer(method: string, params: unknown): Promise<unknown> {
    if (method === "hello")
      return {
        orreryVersion: "0.0.0-test",
        protocol: PROTOCOL_VERSION,
        identity: this.identity,
        capabilities: ["runs.read", "runs.subscribe"],
        methods: ["hello", ...this.methods],
        ...(this.fileFields ? { fileFields: this.fileFields } : {}),
      };
    if (method === FILES_STAT_METHOD) {
      const { ref, knownHash } = FilesStatParamsSchema.parse(params);
      if (knownHash !== undefined && !this.fileFields?.includes("knownHash"))
        throw new Refusal("PROTOCOL_MESSAGE", "Unrecognized key: knownHash");
      if (ref.kind === "workspace" && this.permissions && !this.permissions.includes("files.read"))
        throw new Refusal("AUTH_FORBIDDEN", "missing permission files.read");
      this.stats += 1;
      this.described.push(idOf(ref));
      this.known.push(knownHash);
      await this.beforeStat();
      const file = this.files.get(idOf(ref));
      if (!file) throw new Refusal(ref.kind === "workspace" ? "FILE_NOT_FOUND" : "RUN_NOT_FOUND", "No such file");
      if (file.omitted) return { omitted: file.omitted };
      const view = { ...this.view(idOf(ref)), ref };
      return view.contentHash === knownHash ? { unchanged: true, contentHash: knownHash } : { file: view };
    }
    if (method === FILES_READ_METHOD) {
      const { ref, contentHash, offset, length } = FilesReadParamsSchema.parse(params);
      this.asked.push(offset);
      this.lengths.push(length);
      await this.beforePiece(offset);
      const file = this.files.get(idOf(ref));
      if (!file) throw new Refusal("RUN_NOT_FOUND", "No such file");
      if (this.view(idOf(ref)).contentHash !== contentHash) throw new Refusal("FILE_CHANGED", "The file changed");
      const piece = file.bytes.subarray(offset, offset + length);
      return {
        contentHash,
        offset,
        size: file.bytes.length,
        data: (this.tamper(offset, piece) ?? piece).toString("base64"),
      };
    }
    // How a client learns that its credential was accepted, not only that a daemon answered.
    if (method === "operator.discover" && (this.token || this.principal || this.permissions))
      return {
        orreryVersion: "0.0.0-test",
        protocol: PROTOCOL_VERSION,
        target: this.identity,
        principalId: this.principal ?? "tester",
        authentication: "credential",
        scope: {
          runs: "all",
          workflows: "*",
          permissions: [],
          ...(this.permissions ? { allPermissions: this.permissions } : {}),
        },
        operations: [],
        collections: [],
        asOf: new Date().toISOString(),
      };
    const asOf = new Date().toISOString();
    if (method === RUNS_LIST_METHOD) {
      const { runIds } = params as { runIds?: string[] };
      const ids = runIds ?? [...this.runs.keys()];
      const runs = ids.flatMap((id) => {
        const run = this.runs.get(id);
        if (!run) return [];
        return [{ id, name: id, workflowId: "w", workflowVersion: "1", status: "succeeded", createdAt: asOf, ...run }];
      });
      return { runs, total: runs.length, asOf };
    }
    if (method === ARTIFACTS_LIST_METHOD) {
      const artifacts = this.artifacts.get((params as { runId: string }).runId) ?? [];
      return { artifacts, total: artifacts.length, asOf };
    }
    const other = this.answers.get(method);
    if (other) return other(params);
    throw new Refusal("PROTOCOL_METHOD", `Unknown method ${method}`);
  }
}

const idOf = (ref: FileRef): string =>
  ref.kind === "artifact" ? ref.artifactId : `${ref.runId}/${ref.kind === "media" ? ref.mediaId : ref.path}`;

export class Refusal extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}
