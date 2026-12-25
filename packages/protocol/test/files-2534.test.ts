/**
 * The wire shapes of a file's bytes (#2534, protocol 2.193): what a ref names, what `files.stat`
 * answers and what one `files.read` may ask for. What the daemon does with them is tested where it
 * lives (packages/daemon/test/files-2534.test.ts).
 */
import { describe, expect, it } from "vitest";
import {
  FILE_METHODS,
  FILE_OMITTED_REASONS,
  FILE_PIECE_MAX_BYTES,
  FileRefSchema,
  FilesReadParamsSchema,
  FilesReadResultSchema,
  FilesStatParamsSchema,
  FilesStatResultSchema,
  PROTOCOL_VERSION,
  READ_METHODS,
  legacyOperations,
} from "@orrery/protocol";

const ref = { kind: "artifact", artifactId: "art-1" };
const contentHash = "ab".repeat(32);
const file = { ref, name: "shot.png", mediaType: "image/png", size: 10, contentHash };
const accepts = (schema: { safeParse(value: unknown): { success: boolean } }, value: unknown) =>
  schema.safeParse(value).success;

describe("the file methods", () => {
  it("are two, found by name: in no list a daemon without the flag answers, nor one for earlier clients", () => {
    expect([...FILE_METHODS]).toEqual(["files.stat", "files.read"]);
    for (const method of FILE_METHODS) expect(READ_METHODS as readonly string[]).not.toContain(method);
    expect(legacyOperations(["runs.list", ...FILE_METHODS])).toEqual(["runs.list"]);
    expect(PROTOCOL_VERSION.major).toBe(2);
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(193);
  });
});

describe("a file ref", () => {
  it("names an artifact by id and nothing else: no path, no kind this build does not know", () => {
    expect(FileRefSchema.parse(ref)).toEqual(ref);
    for (const refused of [
      "art-1",
      { artifactId: "art-1" },
      { kind: "artifact" },
      { kind: "artifact", artifactId: "" },
      { ...ref, path: "/etc/passwd" },
      { kind: "path", path: "/etc/passwd" },
    ]) {
      expect(accepts(FileRefSchema, refused), JSON.stringify(refused)).toBe(false);
      expect(accepts(FilesStatParamsSchema, { ref: refused }), JSON.stringify(refused)).toBe(false);
    }
  });
});

describe("files.stat", () => {
  it("answers a file or why it is not sent, never both and never neither", () => {
    expect(accepts(FilesStatResultSchema, { file })).toBe(true);
    expect(accepts(FilesStatResultSchema, { file: { ...file, redacted: true } })).toBe(true);
    expect(accepts(FilesStatResultSchema, { file: { ...file, redacted: false } })).toBe(false);
    for (const reason of FILE_OMITTED_REASONS)
      expect(accepts(FilesStatResultSchema, { omitted: { reason, detail: "why" } })).toBe(true);
    expect(accepts(FilesStatResultSchema, {})).toBe(false);
    expect(accepts(FilesStatResultSchema, { file, omitted: { reason: "gone", detail: "why" } })).toBe(false);
  });
});

describe("files.read", () => {
  it("asks for 1 byte to 1 MiB of one version, from an offset", () => {
    const params = { ref, contentHash, offset: 0, length: FILE_PIECE_MAX_BYTES };
    expect(accepts(FilesReadParamsSchema, params)).toBe(true);
    for (const wrong of [
      { length: FILE_PIECE_MAX_BYTES + 1 },
      { length: 0 },
      { length: 1.5 },
      { offset: -1 },
      { contentHash: undefined },
      { contentHash: contentHash.toUpperCase() },
      { contentHash: `sha256:${contentHash}` },
      { path: "shot.png" },
    ])
      expect(accepts(FilesReadParamsSchema, { ...params, ...wrong }), JSON.stringify(wrong)).toBe(false);
  });

  it("answers base64 with the whole file's size, also for an empty piece", () => {
    const result = { contentHash, offset: 10, size: 10 };
    expect(accepts(FilesReadResultSchema, { ...result, data: "" })).toBe(true);
    expect(accepts(FilesReadResultSchema, { ...result, offset: 0, data: Buffer.alloc(10).toString("base64") })).toBe(
      true,
    );
    expect(accepts(FilesReadResultSchema, { ...result, data: "not base64!" })).toBe(false);
  });
});
