/**
 * The contract for a run's files on a phone (#2548, protocol 2.198) against the shared fixtures
 * `files.json` and `file-cases.json`, which the Swift package decodes too: what a file is, a piece,
 * an omitted file, a refused device and a file that changed.
 */
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { z } from "zod";
import {
  decodeMobileJson,
  decodeMobilePacket,
  FILE_OMITTED_REASONS,
  MOBILE_CAPABILITIES,
  MOBILE_ERROR_MESSAGES,
  MOBILE_ERROR_RETRYABLE,
  MOBILE_FILE_BODIES_CAPABILITY,
  MOBILE_FILE_METHODS,
  MOBILE_FILE_PIECE_BYTES,
  MOBILE_FILE_PIECE_REPLY_BYTES,
  MOBILE_FILE_PIECES_PER_MINUTE,
  MOBILE_FILE_STATES,
  MOBILE_FILE_TYPES,
  MOBILE_FILES_CAPABILITY,
  MOBILE_METHODS,
  MOBILE_PACKET_BYTES,
  MobileFilePieceParamsSchema,
  MobileFilePieceResultSchema,
  MobileFileStatParamsSchema,
  MobileFileStatResultSchema,
  parseMobilePacket,
  PROTOCOL_VERSION,
  type MobileErrorCode,
} from "../src/index.js";

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Json = any;
interface Case {
  id: string;
  base: string;
  schema: "stat" | "piece" | "runs" | "attention";
  changes: { path: string; value?: unknown; remove?: boolean }[];
  decode: "accept" | "reject";
  reason?: "invalid";
  path?: string;
}
const read = (name: string): Json =>
  JSON.parse(readFileSync(new URL(`../fixtures/mobile-v1/${name}`, import.meta.url), "utf8"));
const files: Record<string, Json> = read("files.json");
const cases: Case[] = read("file-cases.json");

const bytesOf = (value: unknown): Uint8Array => new TextEncoder().encode(JSON.stringify(value));

/** Decode a body as a consumer does: size and form first, then the shape its method answers. */
function decode(schema: Case["schema"], body: unknown): { ok: boolean; value?: unknown; path?: string | undefined } {
  if (schema === "runs" || schema === "attention") return decodeMobilePacket(bytesOf(body), schema);
  const json = decodeMobileJson(bytesOf(body), schema === "piece" ? MOBILE_FILE_PIECE_REPLY_BYTES : undefined);
  if (!json.ok) return { ok: false, path: json.reason };
  const shape: z.ZodType = schema === "stat" ? MobileFileStatResultSchema : MobileFilePieceResultSchema;
  const parsed = shape.safeParse(json.value);
  return parsed.success
    ? { ok: true, value: parsed.data }
    : { ok: false, path: parsed.error.issues[0]?.path.join(".") };
}

/** The fixtures' patch dialect (README.md, "Cases") over a files.json entry. */
function materialize(entry: Case): Json {
  const result = structuredClone(files[entry.base]);
  for (const change of entry.changes) {
    const parts = change.path.slice(1).split("/");
    const last = parts.pop()!;
    const target = parts.reduce((at, part) => at[part], result);
    if (change.remove) delete target[last];
    else target[last] = structuredClone(change.value);
  }
  return result;
}

describe("a run's files on a phone: the contract", () => {
  it("decodes every result and packet in files.json to exactly itself", () => {
    const shapes: Record<string, Case["schema"]> = {
      stat: "stat",
      "stat-withheld": "stat",
      "stat-withheld-unnamed": "stat",
      "stat-omitted": "stat",
      "stat-changed": "stat",
      piece: "piece",
      "piece-last": "piece",
      run: "runs",
      attention: "attention",
    };
    for (const [id, schema] of Object.entries(shapes))
      expect(decode(schema, files[id]), id).toEqual({ ok: true, value: files[id] });
    for (const id of ["session", "session-refused-device"])
      expect(parseMobilePacket(files[id], "session"), id).toEqual({ ok: true, value: files[id] });
    // Nothing in the file is left out of this test.
    const others = ["session", "session-refused-device", "stat-request", "piece-request"];
    const errors = ["piece-refused-device", "piece-changed"];
    expect(Object.keys(files).sort()).toEqual([...Object.keys(shapes), ...others, ...errors].sort());
  });

  it("decodes or refuses every case in file-cases.json, naming the first path", () => {
    expect(cases.length).toBeGreaterThan(0);
    for (const entry of cases) {
      const result = decode(entry.schema, materialize(entry));
      expect(result.ok, entry.id).toBe(entry.decode === "accept");
      if (entry.decode === "reject") expect(result.path, entry.id).toBe(entry.path);
    }
  });

  it("drops what the contract does not name", () => {
    const added = cases.find((entry) => entry.id === "stat-additive-field")!;
    expect(decode("stat", materialize(added)).value).toEqual(files.stat);
    const hash = cases.find((entry) => entry.id === "stat-withheld-hash")!;
    expect(decode("stat", materialize(hash)).value).toEqual(files["stat-withheld"]);
  });

  it("holds the pieces of one file, which join to the bytes its hash names", () => {
    const joined = Buffer.concat([files.piece, files["piece-last"]].map((p) => Buffer.from(p.data, "base64")));
    expect(files["piece-last"].offset).toBe(Buffer.from(files.piece.data, "base64").length);
    expect(joined.length).toBe(files.stat.file.size);
    expect(createHash("sha256").update(joined).digest("hex")).toBe(files.stat.contentHash);
    expect(files["piece-request"].contentHash).toBe(files.stat.contentHash);
    expect(files["stat-changed"].contentHash).not.toBe(files.stat.contentHash);
  });

  it("tells a refused device names only, and refuses it a piece with a fixed error", () => {
    expect(files["session-refused-device"].data.capabilities).toContain(MOBILE_FILES_CAPABILITY);
    expect(files["session-refused-device"].data.capabilities).not.toContain(MOBILE_FILE_BODIES_CAPABILITY);
    expect(files["stat-withheld"].file).toEqual(files.stat.file);
    expect(files["stat-withheld"]).not.toHaveProperty("contentHash");
    for (const id of ["piece-refused-device", "piece-changed"]) {
      const { code, message, details } = files[id];
      expect(message).toBe(MOBILE_ERROR_MESSAGES[code as MobileErrorCode]);
      expect(details?.retryable ?? false).toBe(MOBILE_ERROR_RETRYABLE[code as MobileErrorCode]);
    }
  });

  it("takes two kinds of ref and no other", () => {
    expect(MobileFileStatParamsSchema.safeParse(files["stat-request"]).success).toBe(true);
    expect(MobileFilePieceParamsSchema.safeParse(files["piece-request"]).success).toBe(true);
    expect(MobileFileStatParamsSchema.safeParse({ ref: files["stat-omitted"].ref }).success).toBe(true);
    for (const ref of [
      { kind: "workspace", runId: "synthetic-run-waiting", path: "notes.txt" },
      { kind: "artifact", artifactId: "synthetic-artifact-review", path: "notes.txt" },
      { kind: "media", runId: "synthetic-run-waiting", mediaId: "x".repeat(513) },
      { path: "notes.txt" },
    ])
      expect(MobileFileStatParamsSchema.safeParse({ ref }).success, JSON.stringify(ref).slice(0, 80)).toBe(false);
  });

  it("asks for at most 256 KiB, and a whole piece fits its own reply cap and not a packet", () => {
    const request = files["piece-request"];
    const asks = (length: number) => MobileFilePieceParamsSchema.safeParse({ ...request, length }).success;
    expect([asks(0), asks(MOBILE_FILE_PIECE_BYTES), asks(MOBILE_FILE_PIECE_BYTES + 1)]).toEqual([false, true, false]);
    // The longest ids a context may carry, four bytes to a character.
    const id = "\u{1f5bc}".repeat(256);
    const context = { ...files.piece.context, principalId: id, enrollmentId: id, policyRevision: id };
    const whole = { ...files.piece, context, data: Buffer.alloc(MOBILE_FILE_PIECE_BYTES, 0xff).toString("base64") };
    expect(MobileFilePieceResultSchema.safeParse(whole).success).toBe(true);
    const bytes = bytesOf(whole);
    expect(decodeMobileJson(bytes, MOBILE_FILE_PIECE_REPLY_BYTES).ok).toBe(true);
    expect(bytes.byteLength).toBeGreaterThan(MOBILE_PACKET_BYTES);
    expect(decodeMobileJson(bytes)).toEqual({ ok: false, reason: "too-large" });
    const longer = Buffer.alloc(MOBILE_FILE_PIECE_BYTES + 3).toString("base64");
    expect(MobileFilePieceResultSchema.safeParse({ ...files.piece, data: longer }).success).toBe(false);
  });

  it("lets a 25 MiB file through in one full allowance", () => {
    expect((25 * 1024 * 1024) / MOBILE_FILE_PIECE_BYTES).toBe(100);
    expect(MOBILE_FILE_PIECES_PER_MINUTE).toBeGreaterThanOrEqual(100);
  });

  it("keeps its methods, capabilities and states apart from the read contract's", () => {
    expect(MOBILE_FILE_METHODS).toEqual(["mobile.fileStat", "mobile.filePiece"]);
    for (const method of MOBILE_FILE_METHODS) expect(MOBILE_METHODS).not.toContain(method);
    for (const name of [MOBILE_FILES_CAPABILITY, MOBILE_FILE_BODIES_CAPABILITY])
      expect(Object.keys(MOBILE_CAPABILITIES)).not.toContain(name);
    // Every reason `files.stat` has for sending nobody a file is a state a phone can be told.
    expect(MOBILE_FILE_STATES).toEqual(expect.arrayContaining([...FILE_OMITTED_REASONS]));
    expect(MOBILE_FILE_TYPES.filter((type) => /^text\/|svg|octet-stream|html/.test(type))).toEqual([]);
    expect(PROTOCOL_VERSION.major).toBe(2);
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(198);
  });
});
