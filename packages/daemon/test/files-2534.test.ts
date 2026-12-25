/**
 * `files.stat` and `files.read` (#2534, protocol 2.193, incubating flag `remote-files`) for artifact
 * refs, over real HTTP and the socket: the bytes, whose they are, what a protected value does to
 * them, and the refusals. Synthetic credentials and values only.
 */
import { createHash, randomBytes } from "node:crypto";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import WebSocket from "ws";
import { OrreryError, sha256, type Artifact } from "@orrery/core";
import {
  FILE_MAX_BYTES,
  FILE_METHODS,
  FILE_PIECE_MAX_BYTES,
  FilesReadResultSchema,
  FilesStatResultSchema,
  PROTOCOL_VERSION,
  type FileView,
} from "@orrery/protocol";
import { ReadModel, methodsFor } from "@orrery/daemon";
import { fileStores, type Stores } from "@orrery/store";
import { SOCKET_PROTOCOL } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";
import { harness, type Harness, type Rpc } from "./security-harness.js";

const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const SECRET = "sëcret-hunter2-value";
const cleanups: (() => Promise<unknown>)[] = [];
let h: Harness;

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "remote-files");
  h = await harness();
});
afterEach(async () => {
  await h.close();
  for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
});

/** An artifact of alice's run, unless it says otherwise. */
async function put(id: string, body: string | Uint8Array, more: Partial<Artifact> = {}, stores: Stores = h.stores) {
  const artifact: Artifact = {
    id,
    kind: "generic",
    name: id,
    mediaType: "text/plain",
    contentHash: sha256(body),
    size: Buffer.byteLength(body),
    version: 1,
    producedBy: { runId: h.runs.alice, stepRunId: "s-1", agentId: "claude" },
    parents: [],
    data: {},
    createdAt: new Date(0).toISOString(),
    ...more,
  };
  await stores.artifacts.put(artifact, body);
}

const protect = async (...secrets: unknown[]) => {
  const { execution } = h.stores;
  if (await execution.getInputs(h.runs.alice))
    return execution.addSensitivity(h.runs.alice, { sensitiveNames: [], secrets });
  await execution.putInputs({
    runId: h.runs.alice,
    workflowId: "gated",
    workflowVersion: "1",
    vars: {},
    sensitiveNames: [],
    secrets,
  });
};

const ref = (artifactId: string) => ({ kind: "artifact" as const, artifactId });
const stat = async (id: string, token = h.tokens.alice) => {
  const answer = await h.rpc(token, "files.stat", { ref: ref(id) });
  expect(answer.body.error).toBeUndefined();
  return FilesStatResultSchema.parse(answer.body.result);
};
const described = async (id: string): Promise<FileView> => {
  const { file, omitted } = await stat(id);
  expect(omitted).toBeUndefined();
  return file!;
};
const piece = (file: Pick<FileView, "ref" | "contentHash">, offset: number, length = FILE_PIECE_MAX_BYTES) =>
  h.rpc(h.tokens.alice, "files.read", { ref: file.ref, contentHash: file.contentHash, offset, length });
const bytesOf = (answer: Rpc): Buffer => {
  expect(answer.body.error).toBeUndefined();
  return Buffer.from(FilesReadResultSchema.parse(answer.body.result).data, "base64");
};
/** The whole file, as a client reads it. */
async function download(file: FileView, length = FILE_PIECE_MAX_BYTES): Promise<{ bytes: Buffer; pieces: Buffer[] }> {
  const pieces: Buffer[] = [];
  for (let offset = 0; offset < file.size;) {
    const next = bytesOf(await piece(file, offset, length));
    expect(next.length).toBe(Math.min(length, file.size - offset));
    pieces.push(next);
    offset += next.length;
  }
  return { bytes: Buffer.concat(pieces), pieces };
}

describe("the bytes", () => {
  it("of a PNG in a store on disk arrive whole over HTTP, in pieces of 1 MiB, and match their hash", async () => {
    await h.close();
    const dir = await mkdtemp(join(tmpdir(), "orrery-files-"));
    cleanups.push(() => rm(dir, { recursive: true, force: true }));
    h = await harness({}, fileStores(dir));
    const picture = Buffer.concat([PNG, randomBytes(2 * FILE_PIECE_MAX_BYTES + 12_345)]);
    await put("shot", picture, { mediaType: "image/png", path: "/work/out/shot.png" });

    const file = await described("shot");
    expect(file).toEqual({
      ref: ref("shot"),
      name: "shot.png",
      mediaType: "image/png",
      size: picture.length,
      contentHash: sha256(picture),
    });
    const { bytes, pieces } = await download(file);
    expect(pieces.map((p) => p.length)).toEqual([FILE_PIECE_MAX_BYTES, FILE_PIECE_MAX_BYTES, 12_345 + PNG.length]);
    expect(bytes.equals(picture)).toBe(true);
    expect(createHash("sha256").update(bytes).digest("hex")).toBe(file.contentHash);
  });

  it("of a whole 1 MiB piece fit in one answer on /rpc and in one frame on /socket", async () => {
    const body = Buffer.concat([PNG, randomBytes(FILE_PIECE_MAX_BYTES)]);
    await put("shot", body, { mediaType: "image/png" });
    const file = await described("shot");
    const request = {
      kind: "request",
      id: 1,
      method: "files.read",
      params: { ref: file.ref, contentHash: file.contentHash, offset: 0, length: FILE_PIECE_MAX_BYTES },
    };
    const first = body.subarray(0, FILE_PIECE_MAX_BYTES).toString("base64");

    const res = await fetch(`${h.daemon.url}/rpc`, {
      method: "POST",
      headers: { authorization: `Bearer ${h.tokens.alice}` },
      body: JSON.stringify(request),
    });
    const text = await res.text();
    expect(text.length).toBeGreaterThan(1_398_000);
    expect((JSON.parse(text) as { result: { data: string } }).result.data).toBe(first);

    const ws = new WebSocket(h.daemon.socketUrl!, [SOCKET_PROTOCOL], {
      headers: { authorization: `Bearer ${h.tokens.alice}` },
    });
    cleanups.push(async () => ws.terminate());
    const frame = await new Promise<string>((resolve, reject) => {
      ws.on("error", reject);
      ws.on("open", () => ws.send(JSON.stringify(request)));
      ws.on("message", (data: Buffer) => resolve(data.toString("utf8")));
    });
    expect((JSON.parse(frame) as { result: { data: string } }).result.data).toBe(first);
  });

  it("the caller has already are not described again, and any others are (#2545)", async () => {
    await put("shot", PNG, { mediaType: "image/png" });
    const file = await described("shot");
    const ask = async (knownHash: string) =>
      (await h.rpc(h.tokens.alice, "files.stat", { ref: file.ref, knownHash })).body.result;
    expect(await ask(file.contentHash)).toEqual({ unchanged: true, contentHash: file.contentHash });
    expect(await ask(sha256("another"))).toEqual({ file });
  });

  it("of text come as stored, and an empty file is one empty piece", async () => {
    // Not valid UTF-8: decoding and encoding it again would change it.
    const latin = Buffer.from("caf\xe9\r\n", "latin1");
    await put("latin", latin);
    await put("empty", "");
    expect((await download(await described("latin"))).bytes.equals(latin)).toBe(true);
    const empty = await described("empty");
    expect(empty).toMatchObject({ size: 0, contentHash: sha256("") });
    expect(bytesOf(await piece(empty, 0))).toHaveLength(0);
  });

  it("are not called what they are not: a type a client displays is held to the first bytes", async () => {
    await put("fake", "<script>alert(1)</script>", { mediaType: "image/png", path: "fake.png" });
    await put("drawing", "<svg xmlns='http://www.w3.org/2000/svg'/>", { mediaType: "image/svg+xml" });
    expect(await described("fake")).toMatchObject({ mediaType: "application/octet-stream", name: "fake.png" });
    expect(await described("drawing")).toMatchObject({ mediaType: "image/svg+xml", name: "drawing.svg" });
  });

  it("are read, hashed and redacted once for all the pieces, while the checks run for each", async () => {
    await protect(SECRET);
    await put("log", `${"line\n".repeat(200)}${SECRET}\n`);
    const bytes = vi.spyOn(h.stores.artifacts, "bytes");
    const file = await described("log");
    await download(file, 100);
    expect(bytes).toHaveBeenCalledTimes(1);

    // A protected store withholds a run whose history still needs migration: the held body too.
    vi.spyOn(h.stores.events, "readRange").mockRejectedValue(new OrreryError("RUN_STATE", "history is withheld"));
    expect((await piece(file, 0)).body.error?.code).toBe("RUN_STATE");
    expect((await h.rpc(h.tokens.alice, "files.stat", { ref: file.ref })).body.error?.code).toBe("RUN_STATE");
  });
});

describe("who may read", () => {
  it("answers a run the caller cannot see exactly as an artifact that does not exist", async () => {
    await put("art-alice", PNG, { mediaType: "image/png" });
    const contentHash = sha256(PNG);
    const errors = async (token: string, id: string) =>
      Promise.all(
        [
          h.rpc(token, "files.stat", { ref: ref(id) }),
          h.rpc(token, "files.read", { ref: ref(id), contentHash, offset: 0, length: 8 }),
        ].map(async (answer) => JSON.stringify((await answer).body).replaceAll(id, "ID")),
      );
    const theirs = await errors(h.tokens.bob, "art-alice");
    expect(theirs).toEqual(await errors(h.tokens.bob, "art-nope"));
    // The owner's not-found is the same words, so the guard's and the resolver's cannot drift apart.
    expect(theirs).toEqual(await errors(h.tokens.owner, "art-nope"));
    expect(theirs[0]).toContain("ARTIFACT_MISSING");
    expect(h.audit.records).toContainEqual(
      expect.objectContaining({ reason: "file-not-visible", target: { artifactId: "art-alice" } }),
    );
    expect((await stat("art-alice", h.tokens.owner)).file?.contentHash).toBe(contentHash);
  });

  it("needs artifacts.read, before the params are looked at", async () => {
    await put("art-alice", PNG, { mediaType: "image/png" });
    for (const method of FILE_METHODS)
      for (const params of [{ ref: ref("art-alice") }, { ref: 7 }])
        expect((await h.rpc(h.tokens.runsOnly, method, params)).body.error).toEqual({
          code: "AUTH_FORBIDDEN",
          message: "not permitted",
        });
  });

  it("stops a read at the next piece when the credential is revoked in between", async () => {
    await put("shot", Buffer.concat([PNG, randomBytes(64)]), { mediaType: "image/png" });
    const file = await described("shot");
    expect(bytesOf(await piece(file, 0, 32))).toHaveLength(32);
    await h.credentials.revoke(h.ids.alice);
    const refused = await piece(file, 32, 32);
    expect(refused.status).toBe(401);
    expect(refused.body.error?.code).toBe("AUTH_INVALID");
    expect(refused.body.result).toBeUndefined();
  });
});

describe("a protected value", () => {
  it("is replaced in text, also where it crosses a piece boundary, and the size and hash are of what is sent", async () => {
    await protect(SECRET);
    const straddling = `${"a".repeat(FILE_PIECE_MAX_BYTES - 7)}${SECRET}${"b".repeat(FILE_PIECE_MAX_BYTES)}${SECRET}\n`;
    await put("log", straddling, { mediaType: "text/markdown" });
    const sent = Buffer.from(straddling.replaceAll(SECRET, "[REDACTED]"));

    const file = await described("log");
    expect(file).toMatchObject({ size: sent.length, contentHash: sha256(sent), redacted: true, name: "log.md" });
    const { bytes, pieces } = await download(file);
    expect(pieces.length).toBe(3);
    expect(bytes.equals(sent)).toBe(true);
    expect(bytes.includes("hunter2")).toBe(false);

    await put("clean", "nothing to hide");
    expect(await described("clean")).not.toHaveProperty("redacted");
  });

  it("withholds a file that is not text, without quoting the value", async () => {
    await protect(SECRET);
    for (const [id, mediaType] of [
      ["picture", "image/png"],
      // Said to be text, and not: it cannot be redacted either.
      ["latin", "text/plain"],
    ] as const) {
      const body = Buffer.concat([PNG, Buffer.from([0xff]), Buffer.from(SECRET), randomBytes(16)]);
      await put(id, body, { mediaType });
      const { omitted } = await stat(id);
      expect(omitted?.reason).toBe("protected");
      const read = await piece({ ref: ref(id), contentHash: sha256(body) }, 0);
      expect(read.body.error).toMatchObject({ code: "FILE_CHANGED" });
      expect(read.body.error).not.toHaveProperty("details");
      for (const said of [omitted!.detail, JSON.stringify(read.body)]) expect(said).not.toContain("hunter2");
    }
  });

  it("is kept out of the name", async () => {
    await protect(SECRET);
    await put("named", "text", { name: `report ${SECRET}`, mediaType: "text/markdown" });
    expect((await described("named")).name).toBe("report [REDACTED].md");
  });

  it("added between two pieces changes the version, so an earlier body is not sent again", async () => {
    await protect("another-value");
    const text = `start ${SECRET} end`;
    const picture = Buffer.concat([PNG, Buffer.from(SECRET)]);
    await put("log", text);
    await put("shot", picture, { mediaType: "image/png" });
    const [log, shot] = [await described("log"), await described("shot")];
    expect(bytesOf(await piece(log, 0, 6)).toString()).toBe("start ");
    expect(bytesOf(await piece(shot, 0, 8)).equals(PNG)).toBe(true);

    await protect(SECRET);
    const now = Buffer.from("start [REDACTED] end");
    const refused = await piece(log, 6);
    expect(refused.body.error).toMatchObject({ code: "FILE_CHANGED", details: { contentHash: sha256(now) } });
    expect(JSON.stringify(refused.body)).not.toContain("hunter2");
    expect(await described("log")).toMatchObject({ contentHash: sha256(now), redacted: true });
    expect((await piece(shot, 8)).body.error?.code).toBe("FILE_CHANGED");
    expect((await stat("shot")).omitted?.reason).toBe("protected");
  });

  it("added while a body is being prepared is not in what that call answers", async () => {
    await protect("another-value");
    await put("log", `start ${SECRET} end`);
    const read = h.stores.artifacts.bytes.bind(h.stores.artifacts);
    vi.spyOn(h.stores.artifacts, "bytes").mockImplementationOnce(async (id) => {
      const bytes = await read(id);
      await protect(SECRET);
      return bytes;
    });
    expect(await described("log")).toMatchObject({ contentHash: sha256("start [REDACTED] end"), redacted: true });
  });
});

describe("refusals", () => {
  it("name an offset past the end, a wrong hash and a length over 1 MiB", async () => {
    await put("note", "0123456789");
    const file = await described("note");
    expect((await piece(file, 11)).body.error).toEqual({
      code: "PROTOCOL_MESSAGE",
      message: "offset 11 is past the end of the file, which is 10 bytes",
      details: { offset: 11, size: 10 },
    });
    expect(bytesOf(await piece(file, 10))).toHaveLength(0);
    expect(bytesOf(await piece(file, 8, 100)).toString()).toBe("89");

    expect((await piece({ ...file, contentHash: "0".repeat(64) }, 0)).body.error).toMatchObject({
      code: "FILE_CHANGED",
      details: { contentHash: file.contentHash },
    });
    const long = await piece(file, 0, FILE_PIECE_MAX_BYTES + 1);
    expect(long.body.error).toMatchObject({
      code: "PROTOCOL_MESSAGE",
      details: { issues: [expect.objectContaining({ path: ["length"], maximum: FILE_PIECE_MAX_BYTES })] },
    });
  });

  it("refuse a kind of ref this daemon does not know, and a path beside an id", async () => {
    for (const unknown of [
      { kind: "host", runId: h.runs.alice, path: "/etc/passwd" },
      { kind: "artifact", artifactId: "note", path: "/etc/passwd" },
    ])
      expect((await h.rpc(h.tokens.owner, "files.stat", { ref: unknown })).body.error?.code).toBe("PROTOCOL_MESSAGE");
  });

  it("say why a file is not sent: too large, or gone from the store", async () => {
    await put("huge", "small in truth", { size: FILE_MAX_BYTES + 1 });
    await put("lost", "was here");
    const bytes = vi
      .spyOn(h.stores.artifacts, "bytes")
      .mockRejectedValue(new OrreryError("ARTIFACT_MISSING", "artifact lost blob is missing"));
    expect((await stat("huge")).omitted).toMatchObject({
      reason: "tooLarge",
      detail: expect.stringContaining(String(FILE_MAX_BYTES)) as string,
    });
    // Its bytes are not read to find that out.
    expect(bytes).not.toHaveBeenCalled();
    expect((await stat("lost")).omitted?.reason).toBe("gone");
    // Found again once they are back: that a file is gone is not remembered.
    bytes.mockRestore();
    expect((await stat("lost")).file?.size).toBe(8);
  });

  it("send no byte from memory once the store has lost the file, and check one that was replaced", async () => {
    await h.close();
    const dir = await mkdtemp(join(tmpdir(), "orrery-files-"));
    cleanups.push(() => rm(dir, { recursive: true, force: true }));
    h = await harness({}, fileStores(dir));
    const picture = Buffer.concat([PNG, randomBytes(1000)]);
    await put("shot", picture, { mediaType: "image/png" });
    const file = await described("shot");
    expect(bytesOf(await piece(file, 0, 100))).toHaveLength(100);

    const blob = join(dir, "artifacts", "blobs", sha256(picture));
    await rm(blob);
    const refused = await piece(file, 100, 100);
    expect(refused.body.result).toBeUndefined();
    expect(refused.body.error?.code).toBe("FILE_CHANGED");
    expect((await stat("shot")).omitted?.reason).toBe("gone");

    // Another file of that name is not taken for the one that was checked.
    await writeFile(blob, randomBytes(picture.length));
    expect((await piece(file, 100, 100)).body.error?.code).toBe("ARTIFACT_INVALID");
    await writeFile(blob, picture);
    expect(bytesOf(await piece(file, 100, 100)).equals(picture.subarray(100, 200))).toBe(true);
  });

  it("answer damaged contents as an error that does not name the file", async () => {
    await protect(SECRET);
    await put("damaged", "text", { name: SECRET });
    vi.spyOn(h.stores.artifacts, "bytes").mockRejectedValue(
      new OrreryError("ARTIFACT_INVALID", "content does not match its SHA-256 hash", { name: SECRET }),
    );
    const { error } = (await h.rpc(h.tokens.alice, "files.stat", { ref: ref("damaged") })).body;
    expect(error).toMatchObject({ code: "ARTIFACT_INVALID", details: { artifactId: "damaged" } });
    expect(JSON.stringify(error)).not.toContain("hunter2");
  });
});

describe("the flag", () => {
  const methodsOf = async (token: string) =>
    (
      (await h.rpc(token, "hello", { client: "t/1", protocol: PROTOCOL_VERSION })).body.result as {
        methods: string[];
      }
    ).methods;

  it("on, lists both methods to a caller who may use them", async () => {
    for (const token of [h.tokens.owner, h.tokens.alice, h.tokens.viewer])
      expect(await methodsOf(token)).toEqual(expect.arrayContaining([...FILE_METHODS]));
    for (const method of FILE_METHODS) expect(await methodsOf(h.tokens.runsOnly)).not.toContain(method);
  });

  it("off, leaves both out of hello and answers them as unknown methods", async () => {
    await h.close();
    vi.stubEnv("ORRERY_INCUBATING", "");
    h = await harness();
    await put("note", "text");
    for (const method of FILE_METHODS) {
      expect(await methodsOf(h.tokens.owner)).not.toContain(method);
      expect((await h.rpc(h.tokens.owner, method, { ref: ref("note") })).body.error).toEqual({
        code: "PROTOCOL_METHOD",
        message: `unknown method '${method}'`,
      });
    }
  });

  it("needs nothing that writes: a read-only daemon has both", () => {
    const reads = new ReadModel({ orchestrator: emptyFixture().orchestrator });
    const context = { orreryVersion: "0.0.0", capabilities: [] };
    expect(Object.keys(methodsFor({ ...context, reads }))).toEqual(expect.arrayContaining([...FILE_METHODS]));
    for (const method of FILE_METHODS) expect(Object.keys(methodsFor(context))).not.toContain(method);
  });
});
