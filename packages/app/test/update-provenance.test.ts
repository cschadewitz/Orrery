import { createHash } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  fileSha512,
  knownGoodProvenance,
  promoteKnownGood,
  pruneProvenance,
  readProvenance,
  recordVerifiedDownload,
} from "../src/main/update-provenance.js";

let root: string;
let records: string;
let installer: string;
let digest: string;
const at = (iso: string) => () => new Date(iso);
const download = (patch: Record<string, string> = {}) => ({
  appVersion: "0.9.1",
  arch: "x64",
  sha512: digest,
  feedUrl: "https://feed.example/ring/latest-x64.yml",
  file: installer,
  ...patch,
});

beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "orrery-provenance-"));
  records = join(root, "provenance");
  installer = join(root, "Orrery-0.9.1-win-x64.exe");
  writeFileSync(installer, "synthetic installer bytes");
  digest = createHash("sha512").update("synthetic installer bytes").digest("base64");
});
afterEach(() => rmSync(root, { recursive: true, force: true }));

describe("installer provenance (#995)", () => {
  it("records a verified download as pending, with the feed's origin only", async () => {
    expect(await fileSha512(installer)).toBe(digest);
    expect(await recordVerifiedDownload(records, download(), at("2026-12-07T16:00:00Z"))).toBe("recorded");
    expect(await readProvenance(records, "0.9.1", "x64")).toEqual({
      version: 1,
      kind: "orrery-installer-provenance",
      appVersion: "0.9.1",
      arch: "x64",
      sha512: digest,
      size: "synthetic installer bytes".length,
      origin: "https://feed.example",
      state: "pending",
      recordedAt: "2026-12-07T16:00:00.000Z",
    });
    // Pending binds nothing yet.
    expect(await knownGoodProvenance(records, "0.9.1", "x64")).toBeUndefined();
    // Nothing temporary is left behind.
    expect(readdirSync(records)).toEqual(["0.9.1-x64.json"]);
  });

  it("refuses a file whose bytes are not the metadata's", async () => {
    writeFileSync(installer, "other bytes");
    expect(await recordVerifiedDownload(records, download())).toBe("refused");
    expect(await readProvenance(records, "0.9.1", "x64")).toBeUndefined();
  });

  it.each([
    ["an unknown arch", { arch: "ia32" }],
    ["a version that is not a version", { appVersion: "../0.9.1" }],
    ["a malformed digest", { sha512: "abc" }],
    ["a feed that is not HTTPS", { feedUrl: "http://feed.example/" }],
    ["a feed URL with a credential", { feedUrl: "https://user:secret@feed.example/" }],
  ])("refuses %s", async (_name, patch) => {
    expect(await recordVerifiedDownload(records, download(patch))).toBe("refused");
  });

  it("promotes only the running version, once, and keeps the first time", async () => {
    expect(await promoteKnownGood(records, "0.9.1", "x64")).toBeUndefined(); // installed by hand: nothing to bind
    await recordVerifiedDownload(records, download(), at("2026-12-07T16:00:00Z"));
    const promoted = await promoteKnownGood(records, "0.9.1", "x64", at("2026-12-07T17:00:00Z"));
    expect(promoted).toMatchObject({ state: "known-good", knownGoodAt: "2026-12-07T17:00:00.000Z" });
    expect(await promoteKnownGood(records, "0.9.1", "x64", at("2026-12-08T00:00:00Z"))).toEqual(promoted);
    expect(await knownGoodProvenance(records, "0.9.1", "x64")).toEqual(promoted);
    expect(await knownGoodProvenance(records, "0.9.1", "arm64")).toBeUndefined();
  });

  it("never replaces a known-good record with other bytes", async () => {
    await recordVerifiedDownload(records, download());
    const good = await promoteKnownGood(records, "0.9.1", "x64");
    expect(await recordVerifiedDownload(records, download())).toBe("unchanged");
    writeFileSync(installer, "replacement bytes");
    const other = createHash("sha512").update("replacement bytes").digest("base64");
    expect(await recordVerifiedDownload(records, download({ sha512: other }))).toBe("refused");
    expect(await knownGoodProvenance(records, "0.9.1", "x64")).toEqual(good);
  });

  it("binds nothing from a record whose name and content disagree, or that does not parse", async () => {
    await recordVerifiedDownload(records, download());
    await promoteKnownGood(records, "0.9.1", "x64");
    writeFileSync(join(records, "0.9.0-x64.json"), readFileSync(join(records, "0.9.1-x64.json")));
    expect(await knownGoodProvenance(records, "0.9.0", "x64")).toBeUndefined();
    writeFileSync(join(records, "0.9.1-x64.json"), "{");
    expect(await knownGoodProvenance(records, "0.9.1", "x64")).toBeUndefined();
  });

  it("prunes everything but the running version and the ones asked for", async () => {
    for (const [version, text] of [
      ["0.8.2", "a"],
      ["0.9.0", "b"],
      ["0.9.1", "c"],
    ] as const) {
      writeFileSync(installer, text);
      const sha = createHash("sha512").update(text).digest("base64");
      await recordVerifiedDownload(records, download({ appVersion: version, sha512: sha }));
    }
    writeFileSync(join(records, "stray.txt"), "x");
    await pruneProvenance(records, "0.9.0", ["0.9.1"]);
    expect(readdirSync(records).sort()).toEqual(["0.9.0-x64.json", "0.9.1-x64.json"]);
    await pruneProvenance(join(root, "missing"), "0.9.0"); // nothing there is not an error
  });
});
