/**
 * `files.stat` and `files.read` of a `media` ref (#2536, protocol 2.194) over real HTTP: the bytes,
 * whose they are, and what a value protected later does to them. Synthetic values only.
 */
import { randomBytes } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { newId, sha256 } from "@orrery/core";
import { FILE_PIECE_MAX_BYTES } from "@orrery/protocol";
import { harness, type Harness } from "./security-harness.js";

const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const SECRET = "hunter2-synthetic-value";
let h: Harness;

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "remote-files");
  h = await harness();
});
afterEach(async () => {
  await h.close();
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
});

/** Keeps `bytes` as media that an update of `runId` names. */
async function keep(runId: string, bytes: Uint8Array, name?: string) {
  const contentHash = await h.stores.media!.put(bytes);
  const media = {
    id: newId("med"),
    mediaType: "image/png",
    size: bytes.length,
    contentHash,
    ...(name ? { name } : {}),
  };
  await h.stores.events.append({
    type: "agent.update",
    runId,
    payload: { stepRunId: "s1", sessionId: "a1", update: { kind: "tool_call_update", media: [media] } },
  });
  return { ...media, ref: { kind: "media" as const, runId, mediaId: media.id } };
}

const protect = (...secrets: string[]) =>
  h.stores.execution.addSensitivity(h.runs.alice, { sensitiveNames: [], secrets });
const stat = (ref: unknown, token = h.tokens.alice) => h.rpc(token, "files.stat", { ref });
const read = (ref: unknown, contentHash: string, offset = 0, token = h.tokens.alice) =>
  h.rpc(token, "files.read", { ref, contentHash, offset, length: FILE_PIECE_MAX_BYTES });

describe("media an agent returned", () => {
  it("is described and read back byte for byte, and its log is searched once for all the pieces", async () => {
    const picture = Buffer.concat([PNG, randomBytes(FILE_PIECE_MAX_BYTES + 100)]);
    const { ref, contentHash } = await keep(h.runs.alice, picture, "../shots/plot.png");
    const store = vi.spyOn(h.stores.media!, "read");
    expect((await stat(ref)).body.result).toEqual({
      file: { ref, name: "plot.png", mediaType: "image/png", size: picture.length, contentHash: sha256(picture) },
    });
    const pieces = [];
    for (const offset of [0, FILE_PIECE_MAX_BYTES]) {
      const { result } = (await read(ref, contentHash, offset)).body as { result: { data: string } };
      pieces.push(Buffer.from(result.data, "base64"));
    }
    expect(Buffer.concat(pieces).equals(picture)).toBe(true);
    expect(store).toHaveBeenCalledTimes(1);
  });

  it("of a run the caller cannot see answers as a run that does not exist", async () => {
    const { ref, contentHash } = await keep(h.runs.alice, PNG);
    // Held in memory from here on: that must not help the next caller.
    expect((await stat(ref)).body.error).toBeUndefined();
    const nowhere = { ...ref, runId: "run_none" };
    for (const call of [
      (r: typeof ref) => stat(r, h.tokens.bob),
      (r: typeof ref) => read(r, contentHash, 0, h.tokens.bob),
    ]) {
      const [hidden, missing] = [await call(ref), await call(nowhere)];
      expect(hidden.body.error).toMatchObject({ code: "ARTIFACT_MISSING" });
      expect(hidden.status).toBe(missing.status);
      expect(JSON.stringify(hidden.body.error).replaceAll(ref.runId, "run_none")).toBe(
        JSON.stringify(missing.body.error),
      );
    }
  });

  it("is not reached through another run, for the owner either, though both kept the same bytes", async () => {
    const mine = await keep(h.runs.alice, PNG);
    const theirs = await keep(h.runs.bob, PNG);
    expect(mine.contentHash).toBe(theirs.contentHash);
    for (const token of [h.tokens.alice, h.tokens.owner])
      expect((await stat({ ...mine.ref, mediaId: theirs.id }, token)).body.error).toMatchObject({
        code: "ARTIFACT_MISSING",
      });
    for (const runId of ["../runs/x", "run_none"])
      expect((await stat({ ...mine.ref, runId }, h.tokens.owner)).body.error).toMatchObject({
        code: "ARTIFACT_MISSING",
      });
  });

  it("is withheld once a value in it is protected, without quoting the value", async () => {
    const { ref, contentHash } = await keep(h.runs.alice, Buffer.concat([PNG, Buffer.from(SECRET)]));
    expect((await read(ref, contentHash)).body.error).toBeUndefined();
    await protect(SECRET);
    const after = await stat(ref);
    expect(after.body.result).toMatchObject({ omitted: { reason: "protected" } });
    const refused = await read(ref, contentHash);
    expect(refused.body.error).toMatchObject({ code: "FILE_CHANGED" });
    expect(JSON.stringify([after.body, refused.body])).not.toContain(SECRET);
  });

  it("is not read on once the credential is revoked, though it is held in memory", async () => {
    const { ref, contentHash } = await keep(h.runs.alice, PNG);
    expect((await read(ref, contentHash)).body.error).toBeUndefined();
    await h.credentials.revoke(h.ids.alice);
    for (const refused of [await read(ref, contentHash, 1), await stat(ref)]) {
      expect(refused.body.error).toMatchObject({ code: "AUTH_INVALID" });
      expect(refused.body.result).toBeUndefined();
    }
  });

  it("whose bytes are gone from the store is said to be gone", async () => {
    const { ref, contentHash } = await keep(h.runs.alice, PNG);
    // Held in memory by then, which must not stand in for the file.
    expect((await read(ref, contentHash)).body.error).toBeUndefined();
    await h.stores.media!.remove(contentHash, Number.MAX_SAFE_INTEGER);
    expect((await read(ref, contentHash)).body.error).toMatchObject({ code: "FILE_CHANGED" });
    expect((await stat(ref)).body.result).toMatchObject({ omitted: { reason: "gone" } });
  });
});
