/**
 * A small daemon for the tests of remote files (#2537): `hello`, the push stream, `files.stat`
 * and `files.read`, with the protocol's own schemas, over real HTTP. A test can make it slow,
 * wrong, forgetful or absent, and can see exactly which pieces it was asked for.
 */
import { createHash, randomUUID } from "node:crypto";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import {
  FILES_READ_METHOD,
  FILES_STAT_METHOD,
  type FileRef,
  FilesReadParamsSchema,
  FilesStatParamsSchema,
  PROTOCOL_VERSION,
  type FileOmitted,
  type FileView,
} from "@orrery/protocol";
import { WebSocketServer } from "ws";

export interface FakeFile {
  name: string;
  mediaType: string;
  bytes: Buffer;
  omitted?: FileOmitted;
}

export const sha256 = (bytes: Uint8Array): string => createHash("sha256").update(bytes).digest("hex");

export class FakeDaemon {
  /** By artifact id. Replace an entry's `bytes` to change the file. */
  readonly files = new Map<string, FakeFile>();
  /** The offset of every `files.read` that was answered with its piece, in order. */
  readonly served: number[] = [];
  /** The offset of every `files.read` that arrived, answered or not. */
  readonly asked: number[] = [];
  stats = 0;
  /** `files.*` calls being answered now, and the most there ever were at once. */
  busy = 0;
  mostBusy = 0;
  /** Requests without this bearer token are refused. */
  token: string | undefined;
  methods = [FILES_STAT_METHOD, FILES_READ_METHOD, "operator.discover"];
  /** Runs before a piece is answered: wait here to be slow. */
  beforePiece: (offset: number) => Promise<unknown> | void = () => undefined;
  /** The bytes to send instead of the piece, or `undefined` for the right ones. */
  tamper: (offset: number, piece: Buffer) => Buffer | undefined = () => undefined;
  /** Cut the connection halfway through the answer to this piece. */
  cut: (offset: number) => boolean = () => false;
  private readonly identity = { workspaceId: randomUUID(), instanceId: randomUUID() };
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
    await new Promise<void>((resolve) => daemon.server.listen(0, "127.0.0.1", resolve));
    return daemon;
  }

  get port(): number {
    return (this.server.address() as AddressInfo).port;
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
      };
    if (method === FILES_STAT_METHOD) {
      const { ref } = FilesStatParamsSchema.parse(params);
      this.stats += 1;
      const file = this.files.get(idOf(ref));
      if (!file) throw new Refusal("RUN_NOT_FOUND", "No such file");
      return file.omitted ? { omitted: file.omitted } : { file: this.view(idOf(ref)) };
    }
    if (method === FILES_READ_METHOD) {
      const { ref, contentHash, offset, length } = FilesReadParamsSchema.parse(params);
      this.asked.push(offset);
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
    if (method === "operator.discover" && this.token)
      return {
        orreryVersion: "0.0.0-test",
        protocol: PROTOCOL_VERSION,
        target: this.identity,
        principalId: "tester",
        authentication: "credential",
        scope: { runs: "all", workflows: "*", permissions: [] },
        operations: [],
        collections: [],
        asOf: new Date().toISOString(),
      };
    throw new Refusal("PROTOCOL_METHOD", `Unknown method ${method}`);
  }
}

/** This daemon knows artifacts only. */
const idOf = (ref: FileRef): string => (ref.kind === "artifact" ? ref.artifactId : "");

class Refusal extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}
