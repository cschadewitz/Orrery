/**
 * A run's files on a paired phone (#2548, protocol 2.198), over real HTTP: whose they are, what a
 * phone without the owner's grant is told, what changes in the middle of a file, how often one phone
 * may ask, and that with either flag off none of it exists. Synthetic values only.
 */
import { randomBytes } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { newId, sha256, type Artifact } from "@orrery/core";
import {
  MOBILE_ERROR_MESSAGES,
  MOBILE_ERROR_RETRYABLE,
  MOBILE_FILE_METHODS,
  MOBILE_FILE_PIECE_BYTES,
  MobileFilePieceResultSchema,
  MobileFileStatResultSchema,
  type FileRef,
  type MobileAttentionPacket,
  type MobileErrorCode,
  type MobileFilePieceResult,
  type MobileFiles,
  type MobileFileStatResult,
  type MobileRunsPacket,
  type MobileSessionPacket,
} from "@orrery/protocol";
import { DeviceRegistry, type DeviceRecord } from "../src/auth/devices.js";
import type { Principal, ResourceScope } from "../src/auth/principal.js";
import { MOBILE_RATE_LIMITS, MobileFacade, type MobileReadAuthority, type MobileViewer } from "../src/mobile-facade.js";
import { FilesModel, type FileResolvers } from "../src/files/model.js";
import { PreparedBodies } from "../src/files/prepared-bodies.js";
import { MobileFileMethods } from "../src/mobile-files.js";
import { FakePushProvider } from "../src/push/fake.js";
import { harness, type Harness } from "./security-harness.js";

const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const SECRET = "hunter2-synthetic-value";
const ALL: ResourceScope = { workflows: "*", runs: "all" };
const GRANTED: DeviceRecord["policy"] = { mode: "read-only", artifactBodies: "allowlisted" };
const NAMES_ONLY: DeviceRecord["policy"] = { mode: "read-only" };

interface Reply {
  ok: boolean;
  result?: unknown;
  error?: { code: string; message: string; details?: unknown };
}
interface Device {
  token: string;
  enrollmentId: string;
  credentialId: string;
}

let dir: string;
let h: Harness;
let registry: DeviceRegistry;
let provider: FakePushProvider;
let enrolled = 0;

async function start(flags: string): Promise<void> {
  vi.stubEnv("ORRERY_INCUBATING", flags);
  dir = await mkdtemp(join(tmpdir(), "orrery-mobile-files-"));
  registry = new DeviceRegistry({ file: join(dir, "devices.json") });
  provider = new FakePushProvider();
  h = await harness({}, undefined, ({ stores, reads }) => ({
    workspaceId: "11111111-1111-4111-8111-111111111111",
    devicesSource: {
      registry,
      pushFile: join(dir, "device-push.json"),
      push: { provider, tickMs: 3_600_000, now: () => new Date(h.clock.now()) },
    },
    operatorSources: {
      events: stores.events,
      leases: stores.leases,
      artifactRun: async (id) => (await stores.artifacts.get(id))?.producedBy.runId,
      artifact: (_runId, artifactId, maxBytes) => reads.artifactsGet({ artifactId, maxBytes }),
    },
  }));
}
beforeEach(() => start("mobile-companion,remote-files"));
afterEach(async () => {
  await h.close();
  await rm(dir, { recursive: true, force: true });
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
});

/** A device as pairing leaves it: a `mobile.read` credential and the enrollment that names it. */
async function enroll(policy = GRANTED, scope = ALL, principal = "owner"): Promise<Device> {
  const enrollmentId = `enrollment-${String(++enrolled).padStart(4, "0")}`;
  const issued = await h.credentials.issue({
    principal,
    scope,
    device: { enrollmentId, audience: "mobile" },
    mobilePermissions: ["mobile.read"],
    ttlMs: 600_000,
  });
  const at = new Date();
  await registry.transaction((draft) => {
    draft.devices.push({
      enrollmentId,
      principal,
      credentialId: issued.credential.id,
      deviceKey: "synthetic-key",
      label: "phone",
      platform: "ios",
      appVersion: "1.0.0",
      scope,
      policy,
      policyRevision: "policy-0001",
      createdAt: at.toISOString(),
      lastSeenAt: at.toISOString(),
      expiresAt: new Date(at.getTime() + 600_000).toISOString(),
    });
  });
  return { token: issued.token, enrollmentId, credentialId: issued.credential.id };
}
const change = (device: Device, edit: (record: DeviceRecord) => void) =>
  registry.transaction((draft) => edit(draft.devices.find((d) => d.enrollmentId === device.enrollmentId)!));

const call = async (device: Device, method: string, params: unknown = {}): Promise<Reply> =>
  (await h.rpc(device.token, method, params)).body;
async function answer<T>(device: Device, method: string, params: unknown = {}): Promise<T> {
  const reply = await call(device, method, params);
  expect(reply, `${method} ${JSON.stringify(reply.error)}`).toMatchObject({ ok: true });
  return reply.result as T;
}
/** A description, held to the contract: the schema a consumer reads it with drops nothing. */
async function stat(device: Device, ref: unknown): Promise<MobileFileStatResult> {
  const result = await answer<MobileFileStatResult>(device, "mobile.fileStat", { ref });
  expect(MobileFileStatResultSchema.parse(result)).toEqual(result);
  expect(result.context).toMatchObject({ enrollmentId: device.enrollmentId, policyRevision: expect.any(String) });
  return result;
}
const pieceOf = (ref: unknown, contentHash: string, offset = 0, length = MOBILE_FILE_PIECE_BYTES) => ({
  ref,
  contentHash,
  offset,
  length,
});
async function fetch(device: Device, ref: unknown): Promise<Buffer> {
  const described = await stat(device, ref);
  if (described.state !== "available") throw new Error(`not available: ${described.state}`);
  const pieces: Buffer[] = [];
  for (let offset = 0; offset < described.file.size; offset += MOBILE_FILE_PIECE_BYTES) {
    const params = pieceOf(ref, described.contentHash, offset);
    const piece = await answer<MobileFilePieceResult>(device, "mobile.filePiece", params);
    expect(piece).toMatchObject({ offset, size: described.file.size, contentHash: described.contentHash });
    pieces.push(Buffer.from(piece.data, "base64"));
  }
  const whole = Buffer.concat(pieces);
  expect(sha256(whole)).toBe(described.contentHash);
  return whole;
}
/** A failure, held to the contract: a listed code, its one message, and `{ retryable }`. */
function expectFixedError(reply: Reply, code: MobileErrorCode): void {
  expect(reply.ok).toBe(false);
  expect(reply.error).toEqual({
    code,
    message: MOBILE_ERROR_MESSAGES[code],
    ...(code.startsWith("AUTH_") ? {} : { details: { retryable: MOBILE_ERROR_RETRYABLE[code] } }),
  });
}

/** Keeps `bytes` as media that an update of `stepRunId` names. */
async function returned(
  runId: string,
  bytes: Uint8Array,
  { name, stepRunId = "s1", mediaType = "image/png" }: { name?: string; stepRunId?: string; mediaType?: string } = {},
) {
  const contentHash = await h.stores.media!.put(bytes);
  const media = { id: newId("med"), mediaType, size: bytes.length, contentHash, ...(name ? { name } : {}) };
  await h.append({
    type: "agent.update",
    runId,
    payload: { stepRunId, sessionId: "a1", update: { kind: "tool_call_update", media: [media] } },
  });
  return { ...media, ref: { kind: "media" as const, runId, mediaId: media.id } };
}
/** Records `bytes` as an artifact that `stepRunId` made. */
async function recorded(
  runId: string,
  bytes: Uint8Array,
  extra: Partial<Artifact> & { stepRunId?: string | undefined } = {},
) {
  const { stepRunId, ...rest } = { stepRunId: "s1", ...extra };
  const artifact: Artifact = {
    id: newId("art"),
    kind: "generic",
    name: "shot",
    mediaType: "image/png",
    contentHash: sha256(bytes),
    size: bytes.length,
    version: 1,
    producedBy: { runId, ...(stepRunId === undefined ? {} : { stepRunId }) },
    parents: [],
    data: {},
    createdAt: new Date(0).toISOString(),
    ...rest,
  };
  await h.stores.artifacts.put(artifact, bytes);
  await h.append({ type: "artifact.recorded", runId, payload: { stepRunId: stepRunId ?? "s1", artifact } });
  return { ...artifact, ref: { kind: "artifact" as const, artifactId: artifact.id } };
}
const picture = (size = 100): Buffer => Buffer.concat([PNG, randomBytes(size - PNG.length)]);
const protect = (runId: string, ...secrets: string[]) =>
  h.stores.execution.addSensitivity(runId, { sensitiveNames: [], secrets });
const session = (device: Device) => answer<MobileSessionPacket>(device, "mobile.session");
const runFiles = async (device: Device, runId: string): Promise<MobileFiles | undefined> =>
  (await answer<MobileRunsPacket>(device, "mobile.run", { runId })).data.items[0]!.files;
const waiting = async (device: Device) => (await answer<MobileAttentionPacket>(device, "mobile.attention")).data.items;

describe("a phone the owner granted artifact bodies", () => {
  it("fetches a picture an agent returned and one a step recorded, piece by piece, byte for byte", async () => {
    const device = await enroll();
    expect((await session(device)).data.capabilities).toEqual([
      "runs",
      "attention",
      "artifact",
      "watch",
      "files",
      "fileBodies",
    ]);
    const bytes = picture(MOBILE_FILE_PIECE_BYTES * 2 + 77);
    const media = await returned(h.runs.alice, bytes, { name: "../shots/checkout.png" });
    const artifact = await recorded(h.runs.alice, bytes, { name: "page", path: "/tmp/x/page.png" });
    expect(await stat(device, media.ref)).toMatchObject({
      state: "available",
      ref: media.ref,
      file: { name: "checkout.png", mediaType: "image/png", size: bytes.length },
      contentHash: sha256(bytes),
    });
    for (const { ref } of [media, artifact]) expect((await fetch(device, ref)).equals(bytes)).toBe(true);
    // The end is an empty piece; past it, a longer piece or a stray parameter is refused.
    const end = await answer(device, "mobile.filePiece", pieceOf(media.ref, sha256(bytes), bytes.length));
    expect(MobileFilePieceResultSchema.parse(end).data).toBe("");
    for (const params of [
      pieceOf(media.ref, sha256(bytes), bytes.length + 1),
      pieceOf(media.ref, sha256(bytes), 0, MOBILE_FILE_PIECE_BYTES + 1),
      { ...pieceOf(media.ref, sha256(bytes)), path: "x" },
    ])
      expectFixedError(await call(device, "mobile.filePiece", params), "PROTOCOL_MESSAGE");
  });

  it("answers what the shared fixtures hold", async () => {
    const fixtures = JSON.parse(
      await readFile(new URL("../../protocol/fixtures/mobile-v1/files.json", import.meta.url), "utf8"),
    ) as Record<string, object>;
    const members = (value: object): string[] => Object.keys(value).sort();
    const device = await enroll();
    const media = await returned(h.runs.alice, picture(), { name: "checkout.png" });
    const described = await stat(device, media.ref);
    expect(members(described)).toEqual(members(fixtures.stat!));
    const piece = await answer<object>(device, "mobile.filePiece", pieceOf(media.ref, media.contentHash));
    expect(members(piece)).toEqual(members(fixtures.piece!));
    const withheld = await stat(await enroll(NAMES_ONLY), media.ref);
    expect(members(withheld)).toEqual(members(fixtures["stat-withheld"]!));
    const refused = await call(await enroll(NAMES_ONLY), "mobile.filePiece", pieceOf(media.ref, media.contentHash));
    expect(refused.error).toEqual(fixtures["piece-refused-device"]);
    const changed = await call(device, "mobile.filePiece", pieceOf(media.ref, "0".repeat(64)));
    expect(changed.error).toEqual(fixtures["piece-changed"]);
    await protect(h.runs.alice, media.contentHash);
    await h.stores.media!.remove(media.contentHash, Number.MAX_SAFE_INTEGER);
    const gone = await stat(device, media.ref);
    expect(gone.state).toBe("gone");
    expect(members(gone)).toEqual(members(fixtures["stat-omitted"]!));
    const listed = (await runFiles(device, h.runs.alice))!;
    const canonical = (fixtures.run as MobileRunsPacket).data.items[0]!.files!;
    expect(members(listed)).toEqual(members(canonical));
    expect(members(listed.items[0]!)).toEqual(members(canonical.items[0]!));
  });

  it("gets no bytes of a type phones are not sent, whatever its producer calls it", async () => {
    const device = await enroll();
    const text = await recorded(h.runs.alice, Buffer.from("# Notes"), { name: "notes.md", mediaType: "text/markdown" });
    const svg = await recorded(h.runs.alice, Buffer.from("<svg/>"), { name: "a.svg", mediaType: "image/svg+xml" });
    const page = Buffer.from("<html><script>1</script></html>");
    const fake = await recorded(h.runs.alice, page, { name: "b.png", mediaType: "image/png" });
    for (const [file, mediaType] of [
      [text, "text/markdown"],
      [svg, "image/svg+xml"],
      [fake, "application/octet-stream"],
    ] as const) {
      const described = await stat(device, file.ref);
      expect(described).toMatchObject({ state: "withheld", file: { mediaType, size: file.size } });
      expect(described).not.toHaveProperty("contentHash");
      const refused = await call(device, "mobile.filePiece", pieceOf(file.ref, file.contentHash));
      expectFixedError(refused, "AUTH_FORBIDDEN");
    }
  });
});

describe("a phone without that grant", () => {
  it("is told names, types and sizes, and gets no hash and no bytes", async () => {
    for (const policy of [NAMES_ONLY, { ...NAMES_ONLY, artifactBodies: "none" as const }]) {
      const device = await enroll(policy);
      expect((await session(device)).data.capabilities).toEqual(["runs", "attention", "watch", "files"]);
      const media = await returned(h.runs.alice, picture(), { name: "checkout.png" });
      const described = await stat(device, media.ref);
      expect(described).toMatchObject({ state: "withheld", file: { name: "checkout.png", size: 100 } });
      const refused = await call(device, "mobile.filePiece", pieceOf(media.ref, media.contentHash));
      expectFixedError(refused, "AUTH_FORBIDDEN");
      const listed = await runFiles(device, h.runs.alice);
      expect(listed!.items.at(-1)).toEqual({
        ref: media.ref,
        stepRunId: "s1",
        name: "checkout.png",
        mediaType: "image/png",
        size: 100,
      });
      expect(JSON.stringify([described, refused, listed])).not.toContain(media.contentHash);
    }
  });

  it("is not told why nobody is sent a file", async () => {
    const media = await returned(h.runs.alice, Buffer.concat([PNG, Buffer.from(SECRET)]));
    await protect(h.runs.alice, SECRET);
    const told = await stat(await enroll(NAMES_ONLY), media.ref);
    expect(told).toEqual({ context: expect.anything(), asOf: expect.any(String), ref: media.ref, state: "withheld" });
    expect((await stat(await enroll(), media.ref)).state).toBe("protected");
  });
});

describe("which files", () => {
  it("are an artifact or a media item, and no other kind", async () => {
    const device = await enroll();
    for (const ref of [
      { kind: "workspace", runId: h.runs.alice, path: "notes.txt" },
      { kind: "artifact", artifactId: "a", path: "/etc/hosts" },
      { kind: "media", mediaId: "m" },
      { path: "/etc/hosts" },
      "x",
    ]) {
      expectFixedError(await call(device, "mobile.fileStat", { ref }), "PROTOCOL_MESSAGE");
      expectFixedError(await call(device, "mobile.filePiece", pieceOf(ref, "0".repeat(64))), "PROTOCOL_MESSAGE");
    }
  });

  it("answer the same for a run out of scope, another run's media, no step and nothing at all", async () => {
    const device = await enroll(GRANTED, { workflows: "*", runs: "owned" }, "alice");
    const mine = await returned(h.runs.alice, picture());
    const theirs = await returned(h.runs.bob, picture());
    const theirArtifact = await recorded(h.runs.bob, picture());
    const orphan = await recorded(h.runs.alice, picture(), { stepRunId: undefined });
    expect((await stat(device, mine.ref)).state).toBe("available");
    const refs: { ref: FileRef; contentHash: string }[] = [
      theirs,
      theirArtifact,
      orphan,
      { ...theirs, ref: { ...theirs.ref, runId: h.runs.alice } },
      { ...theirs, ref: { ...theirs.ref, runId: "../runs/x" } },
      { ...theirs, ref: { kind: "artifact", artifactId: "art_none" } },
    ];
    for (const { ref, contentHash } of refs) {
      expectFixedError(await call(device, "mobile.fileStat", { ref }), "ARTIFACT_MISSING");
      expectFixedError(await call(device, "mobile.filePiece", pieceOf(ref, contentHash)), "ARTIFACT_MISSING");
    }
    // The owner's phone, whose scope is everything, reads the one of the other run.
    expect((await stat(await enroll(), theirs.ref)).state).toBe("available");
  });
});

describe("in the middle of a file", () => {
  const begin = async () => {
    const device = await enroll();
    const media = await returned(h.runs.alice, Buffer.concat([picture(MOBILE_FILE_PIECE_BYTES), Buffer.from(SECRET)]));
    const first = pieceOf(media.ref, media.contentHash);
    await stat(device, media.ref);
    await answer(device, "mobile.filePiece", first);
    return { device, media, next: { ...first, offset: MOBILE_FILE_PIECE_BYTES } };
  };

  it("a file that is not sent any more ends it, and describing it again says so", async () => {
    const { device, media, next } = await begin();
    await protect(h.runs.alice, SECRET);
    const refused = await call(device, "mobile.filePiece", next);
    expectFixedError(refused, "ARTIFACT_MISSING");
    const again = await stat(device, media.ref);
    expect(again).toEqual({ context: expect.anything(), asOf: expect.any(String), ref: media.ref, state: "protected" });
    expect(JSON.stringify([refused, again])).not.toContain(SECRET);
  });

  it("a revoked credential, a revoked enrollment, a withdrawn grant and a run taken away each end it", async () => {
    const one = await begin();
    await h.credentials.revoke(one.device.credentialId);
    expect((await call(one.device, "mobile.filePiece", one.next)).error?.code).toBe("AUTH_INVALID");

    const two = await begin();
    await change(two.device, (record) => (record.revokedAt = new Date().toISOString()));
    expectFixedError(await call(two.device, "mobile.filePiece", two.next), "AUTH_FORBIDDEN");

    const three = await begin();
    await change(three.device, (record) => (record.policy = NAMES_ONLY));
    expectFixedError(await call(three.device, "mobile.filePiece", three.next), "AUTH_FORBIDDEN");
    expect((await stat(three.device, three.media.ref)).state).toBe("withheld");
  });

  /**
   * The two methods over the real facade and the real cache of prepared files, which has room for one
   * file here, with a device and a run that a test changes at will.
   */
  function unit(during: (state: { viewer: MobileViewer; allowed: boolean }) => void, limits = {}) {
    let now = Date.parse("2026-10-04T10:00:00Z");
    const principal = { id: "owner", credentialId: "c1", scope: ALL } as Principal;
    const state = {
      viewer: {
        principal,
        enrollmentId: "e1",
        policyRevision: "p1",
        artifactBodies: "allowlisted" as const,
        credentialExpiresAt: "2026-11-04T10:00:00Z",
      } as MobileViewer,
      allowed: true,
    };
    const allowsRun = async () => state.allowed;
    const facade = new MobileFacade({
      identity: {
        workspaceId: "11111111-1111-4111-8111-111111111111",
        instanceId: "22222222-2222-4222-8222-222222222222",
      },
      protocol: { major: 2, minor: 198 },
      source: {
        runs: { list: async () => [], head: async () => undefined, detail: async () => undefined },
        attention: [],
      },
      allowsRun,
      now: () => new Date(now),
      limits,
    });
    const bodies = new PreparedBodies(4);
    const contents = (n: number) => Buffer.from(String(n).padStart(4, "0"));
    const prepared = vi.fn((artifactId: string) => {
      const bytes = contents(Number(artifactId.slice(1)));
      return { bytes, contentHash: sha256(bytes), mediaType: "image/png" };
    });
    const read = vi.fn((bytes: Buffer, offset: number, length: number) => {
      during(state);
      return bytes.subarray(offset, offset + length);
    });
    const artifact: FileResolvers["artifact"] = async ({ artifactId }, { beforePrepare }) => {
      const body = await bodies.get(artifactId, "r1", async () => {
        beforePrepare?.();
        return prepared(artifactId);
      });
      if ("omitted" in body) return body;
      const { bytes, contentHash, mediaType } = body;
      return {
        file: { name: "a.png", mediaType, size: 4, contentHash, read: (from, length) => read(bytes, from, length) },
      };
    };
    const methods = new MobileFileMethods({
      facade,
      allowsRun,
      index: { owner: async () => "run_1" },
      files: new FilesModel({ artifact } as FileResolvers),
    });
    const phone = (enrollmentId: string): MobileReadAuthority => ({
      current: () => ({ ...state.viewer, enrollmentId }),
    });
    const authority = phone("e1");
    const params = (n: number) => pieceOf({ kind: "artifact" as const, artifactId: `a${n}` }, sha256(contents(n)));
    const code = (work: Promise<unknown>) =>
      work.then(
        () => "ok",
        (error: { code: string }) => error.code,
      );
    return {
      facade,
      authority,
      read,
      prepared,
      piece: (n: number, from = "e1") => code(methods.piece(params(n), phone(from))),
      stat: (n: number) => code(methods.stat({ ref: params(n).ref }, authority)),
      wait: (ms: number) => (now += ms),
    };
  }

  it("a change while the piece is being read keeps the piece on the daemon", async () => {
    expect(await unit(() => {}).piece(1)).toBe("ok");
    expect(await unit((state) => (state.allowed = false)).piece(1)).toBe("ARTIFACT_MISSING");
    for (const edit of [
      (viewer: MobileViewer) => (viewer.artifactBodies = "none"),
      (viewer: MobileViewer) => (viewer.policyRevision = "p2"),
      (viewer: MobileViewer) => (viewer.principal = { ...viewer.principal, scope: { workflows: "*", runs: "owned" } }),
    ]) {
      const changed = unit((state) => edit(state.viewer));
      expect(await changed.piece(1)).toBe("AUTH_FORBIDDEN");
      expect(changed.read).toHaveBeenCalledTimes(1);
    }
  });

  it("spends an allowance of its own: 120 pieces, then two a second, and the other reads keep theirs", async () => {
    const phone = unit(() => {});
    expect(await phone.stat(1)).toBe("ok");
    for (let n = 0; n < MOBILE_RATE_LIMITS.pieces; n++) expect(await phone.piece(1)).toBe("ok");
    expect(await phone.piece(1)).toBe("MOBILE_RATE_LIMITED");
    phone.wait(1_000);
    expect([await phone.piece(1), await phone.piece(1), await phone.piece(1)]).toEqual([
      "ok",
      "ok",
      "MOBILE_RATE_LIMITED",
    ]);
    // The description spent one read and one artifact read, and no piece spent another: that one
    // artifact read is back after three seconds, a twentieth of a minute.
    phone.wait(2_000);
    for (let n = 0; n < MOBILE_RATE_LIMITS.reads; n++) phone.facade.admitDevice(phone.authority, ["reads"]);
    for (let n = 0; n < MOBILE_RATE_LIMITS.artifacts; n++) phone.facade.admitDevice(phone.authority, ["artifacts"]);
    expect(MOBILE_RATE_LIMITS).toMatchObject({ reads: 120, artifacts: 20 });
  });

  it("does not let pieces of many files past the artifact allowance", async () => {
    const phone = unit(() => {});
    // Alternating between two files that do not fit together has one prepared each time.
    for (let n = 0; n < MOBILE_RATE_LIMITS.artifacts; n++) expect(await phone.piece(n % 2)).toBe("ok");
    expect(await phone.piece(0)).toBe("MOBILE_RATE_LIMITED");
    expect(await phone.stat(0)).toBe("MOBILE_RATE_LIMITED");
    // The file in hand goes on: it was the last one prepared.
    expect(await phone.piece(1)).toBe("ok");
    expect(phone.read).toHaveBeenCalledTimes(MOBILE_RATE_LIMITS.artifacts + 1);
    expect(phone.prepared).toHaveBeenCalledTimes(MOBILE_RATE_LIMITS.artifacts);
  });

  it("does not let two phones have each other's file prepared again and again", async () => {
    const both = unit(() => {});
    const answers = { e1: [] as string[], e2: [] as string[] };
    // Each reads on in the one file it named first, and each piece pushes the other's file out.
    for (let n = 0; n < 60; n++)
      for (const [i, from] of (["e1", "e2"] as const).entries()) answers[from].push(await both.piece(i, from));
    expect(both.prepared).toHaveBeenCalledTimes(2 * MOBILE_RATE_LIMITS.artifacts);
    // Then one waits, and its file pushes out the other's no more.
    expect(answers.e1.slice(MOBILE_RATE_LIMITS.artifacts).every((given) => given === "MOBILE_RATE_LIMITED")).toBe(true);
    expect(answers.e2.every((given) => given === "ok")).toBe(true);
    // What is held costs nobody anything.
    expect(await both.piece(1, "e1")).toBe("ok");
    both.wait(3_000);
    expect(await both.piece(0, "e1")).toBe("ok");
    expect(both.prepared).toHaveBeenCalledTimes(2 * MOBILE_RATE_LIMITS.artifacts + 1);
  });

  it("fetches 25 MiB in one go, with the reads the app makes beside it", async () => {
    const device = await enroll();
    const bytes = Buffer.concat([PNG, Buffer.alloc(25 * 1024 * 1024 - PNG.length, 7)]);
    const media = await returned(h.runs.alice, bytes);
    const whole = await fetch(device, media.ref);
    expect(whole.equals(bytes)).toBe(true);
    expect((await call(device, "mobile.runs")).ok).toBe(true);
  }, 60_000);
});

describe("the files a phone sees listed", () => {
  it("are a run's own, oldest first, with the step that made each and protected values out of the name", async () => {
    const device = await enroll();
    const first = await recorded(h.runs.alice, picture(), { name: `${SECRET} plan`, mediaType: "image/png" });
    const second = await returned(h.runs.alice, picture(), { name: "a.png", stepRunId: "s2" });
    const third = await returned(h.runs.alice, Buffer.from("x"), { mediaType: "audio/mpeg" });
    await returned(h.runs.bob, picture(), { name: "not-mine.png" });
    await protect(h.runs.alice, SECRET);
    const files = await runFiles(device, h.runs.alice);
    expect(files).toEqual({
      completeness: "complete",
      items: [
        { ref: first.ref, stepRunId: "s1", name: "[REDACTED] plan.png", mediaType: "image/png", size: 100 },
        { ref: second.ref, stepRunId: "s2", name: "a.png", mediaType: "image/png", size: 100 },
        { ref: third.ref, stepRunId: "s1", name: "audio.mp3", mediaType: "audio/mpeg", size: 1 },
      ],
    });
    // The page of runs stays a page of runs.
    const page = await answer<MobileRunsPacket>(device, "mobile.runs");
    for (const item of page.data.items) expect(item).not.toHaveProperty("files");
  });

  it("are the latest hundred of a run with more, and say so", async () => {
    const device = await enroll();
    for (let n = 0; n < 101; n++) await returned(h.runs.alice, PNG, { name: `${n}.png` });
    const files = (await runFiles(device, h.runs.alice))!;
    expect(files.completeness).toBe("truncated");
    expect(files.items).toHaveLength(100);
    expect([files.items[0]!.name, files.items.at(-1)!.name]).toEqual(["1.png", "100.png"]);
  });

  it("are a gate's evidence and an asking step's own, by id, and can be fetched from there", async () => {
    const device = await enroll();
    const gate = (await h.orchestrator.pendingInputs(h.runs.alice))[0]!;
    const shot = await recorded(h.runs.alice, picture(), { name: "checkout" });
    await recorded(h.runs.alice, picture(), { name: "unrelated" });
    await h.append({
      type: "step.inputs",
      runId: h.runs.alice,
      payload: { stepRunId: gate.stepRunId, artifactIds: [shot.id] },
    });
    for (const stepRunId of ["s1", "ask-step"]) {
      await h.append({
        type: "step.scheduled",
        runId: h.runs.bob,
        payload: { stepRunId, nodeId: "n", nodeType: "agent", attempt: 1 },
      });
      await h.append({ type: "step.waiting", runId: h.runs.bob, payload: { stepRunId, on: "human" } });
    }
    const before = await returned(h.runs.bob, picture(), { name: "other-step.png", stepRunId: "s1" });
    const asked = await returned(h.runs.bob, picture(), { name: "login.png", stepRunId: "ask-step" });
    await h.append({
      type: "human.requested",
      runId: h.runs.bob,
      payload: {
        stepRunId: "ask-step",
        requestId: "ask-1",
        kind: "permission",
        question: "?",
        options: [],
        context: {},
      },
    });
    await h.append({
      type: "human.requested",
      runId: h.runs.bob,
      payload: { stepRunId: "s1", requestId: "ask-2", kind: "question", question: "?", options: [], context: {} },
    });
    const items = await waiting(device);
    const find = (requestId: string) => items.find((item) => "requestId" in item && item.requestId === requestId);
    expect(find(gate.id)).toMatchObject({
      evidence: { completeness: "complete", artifactIds: [shot.id] },
      files: { completeness: "complete", items: [{ ref: shot.ref, name: "checkout.png" }] },
    });
    expect(find("ask-1")).toMatchObject({
      source: "permission",
      files: { completeness: "complete", items: [{ ref: asked.ref, stepRunId: "ask-step", name: "login.png" }] },
    });
    expect(JSON.stringify(items)).not.toContain(before.id);
    // A source this contract does not know stays a generic row.
    const question = items.find((item) => item.source === "question")!;
    expect(question).not.toHaveProperty("files");
    const seen = (find(gate.id) as { files: MobileFiles }).files.items[0]!;
    expect(sha256(await fetch(device, seen.ref))).toBe(shot.contentHash);
  });

  it("stay out of an alert", async () => {
    const device = await enroll();
    const topic = { token: "ab".repeat(32), environment: "sandbox", topic: "com.example.orrery" };
    expect((await call(device, "mobile.pushRegister", topic)).ok).toBe(true);
    const gate = (await h.orchestrator.pendingInputs(h.runs.alice))[0]!;
    const shot = await recorded(h.runs.alice, picture(), { name: "CANARY-NAME" });
    await h.append({
      type: "step.inputs",
      runId: h.runs.alice,
      payload: { stepRunId: gate.stepRunId, artifactIds: [shot.id] },
    });
    expect(JSON.stringify(await waiting(device))).toContain("CANARY-NAME");
    h.clock.advance(3_600_000);
    await h.daemon.mobileOutbox!.reconcile();
    h.clock.advance(3_600_000);
    await h.daemon.mobileOutbox!.reconcile();
    expect(provider.sent.length).toBeGreaterThan(0);
    const sent = JSON.stringify(provider.sent);
    for (const text of ["CANARY-NAME", shot.id, shot.contentHash, "image/png"]) expect(sent).not.toContain(text);
  });
});

describe("with a flag off", () => {
  it("neither method exists, no capability is listed and no packet names a file", async () => {
    await h.close();
    await rm(dir, { recursive: true, force: true });
    await start("mobile-companion");
    const device = await enroll();
    await returned(h.runs.alice, picture());
    await recorded(h.runs.alice, picture());
    for (const method of MOBILE_FILE_METHODS)
      expect((await call(device, method, {})).error).toMatchObject({ code: "PROTOCOL_METHOD" });
    expect((await session(device)).data.capabilities).toEqual(["runs", "attention", "artifact", "watch"]);
    const { items } = (await answer<MobileRunsPacket>(device, "mobile.run", { runId: h.runs.alice })).data;
    expect(items[0]!.artifacts).toHaveLength(1);
    expect(items[0]).not.toHaveProperty("files");
    for (const item of await waiting(device)) expect(item).not.toHaveProperty("files");
  });
});
