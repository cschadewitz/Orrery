import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  fileSha512,
  knownGoodProvenance,
  promoteKnownGood,
  pruneProvenance,
  readProvenance,
  recordLaunchReceipt,
  recordVerifiedDownload,
} from "../src/main/update-provenance.js";

let root: string;
let records: string;
let dirs: { provenance: string; launches: string; completions: string };
let installer: string;
let digest: string;
const at = (iso: string) => () => new Date(iso);
/** What the release pipeline says the 0.9.1 installer lays down. */
const identity = { sha512: createHash("sha512").update("0.9.1 manifest").digest("base64"), files: 120 };
const download = (patch: Record<string, unknown> = {}) => ({
  appVersion: "0.9.1",
  arch: "x64",
  sha512: digest,
  installedIdentity: identity as unknown,
  feedUrl: "https://feed.example/ring/latest-x64.yml",
  file: installer,
  ...patch,
});

beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "orrery-provenance-"));
  records = join(root, "provenance");
  dirs = {
    provenance: records,
    launches: join(root, "launch-receipts"),
    completions: join(root, "install-completions"),
  };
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
      installedIdentity: identity,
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
    ["metadata without an installed identity", { installedIdentity: undefined }],
    ["a malformed installed identity", { installedIdentity: { sha512: "x", files: 0 } }],
  ])("refuses %s", async (_name, patch) => {
    expect(await recordVerifiedDownload(records, download(patch))).toBe("refused");
  });

  const running = { appVersion: "0.9.1", arch: "x64", installed: identity };
  const launchFile = () => join(root, "launch-receipts", "0.9.1-x64.json");
  const completionFile = () => join(root, "install-completions", "0.9.1-x64.json");
  /** The old app's launch receipt for the exact file it launched. */
  const launched = async () => {
    expect(await recordLaunchReceipt(dirs, { appVersion: "0.9.1", arch: "x64", file: installer, from: "0.9.0" })).toBe(
      "recorded",
    );
    return JSON.parse(readFileSync(launchFile(), "utf8")) as { launchId: string; sha512: string; size: number };
  };
  /**
   * Stands in for the stage 3 producer, which does not exist yet: a completion record tying the
   * installed build to one launch.
   */
  const completed = (patch: Record<string, unknown> = {}) => {
    const launch = JSON.parse(readFileSync(launchFile(), "utf8"));
    mkdirSync(dirname(completionFile()), { recursive: true });
    writeFileSync(
      completionFile(),
      JSON.stringify({
        version: 1,
        kind: "orrery-install-completion",
        launchId: launch.launchId,
        appVersion: "0.9.1",
        arch: "x64",
        sha512: launch.sha512,
        size: launch.size,
        completedAt: "2026-12-07T16:30:00.000Z",
        ...patch,
      }),
    );
  };

  it("fails closed today: a launch receipt alone never promotes", async () => {
    expect(await promoteKnownGood(dirs, running)).toBeUndefined(); // installed by hand: nothing to bind
    await recordVerifiedDownload(records, download());
    expect(await promoteKnownGood(dirs, running)).toBeUndefined();
    await launched();
    // Same version, same arch, healthy, matching launch digest: still only a launch attempt.
    expect(await promoteKnownGood(dirs, running)).toBeUndefined();
    expect(await readProvenance(records, "0.9.1", "x64")).toMatchObject({ state: "pending" });
  });

  it("stays pending when the installed files match and the launch receipt exists, but that invocation never completed", async () => {
    await recordVerifiedDownload(records, download());
    await launched();
    // Matching bytes could already have been there: identity is not completion.
    expect(await promoteKnownGood(dirs, running)).toBeUndefined();
    expect(await readProvenance(records, "0.9.1", "x64")).toMatchObject({ state: "pending" });
  });

  it.each([
    ["not identifiable", undefined],
    ["another build", { sha512: createHash("sha512").update("other").digest("base64"), files: 120 }],
    ["a different file count", { ...identity, files: 121 }],
  ])("stays pending when the running install is %s, even with a completion", async (_name, installed) => {
    await recordVerifiedDownload(records, download());
    await launched();
    completed();
    expect(await promoteKnownGood(dirs, { ...running, installed })).toBeUndefined();
    expect(await readProvenance(records, "0.9.1", "x64")).toMatchObject({ state: "pending" });
  });

  it("promotes once a completion record ties the install to that launch and digest", async () => {
    await recordVerifiedDownload(records, download(), at("2026-12-07T16:00:00Z"));
    await launched();
    completed();
    const promoted = await promoteKnownGood(dirs, running, at("2026-12-07T17:00:00Z"));
    expect(promoted).toMatchObject({ state: "known-good", knownGoodAt: "2026-12-07T17:00:00.000Z" });
    expect(await promoteKnownGood(dirs, running, at("2026-12-08T00:00:00Z"))).toEqual(promoted);
    expect(await knownGoodProvenance(records, "0.9.1", "x64")).toEqual(promoted);
    expect(await knownGoodProvenance(records, "0.9.1", "arm64")).toBeUndefined();
  });

  it.each([
    ["another launch", { launchId: "8a6e0f3c-1d2b-4c5d-9e7f-0a1b2c3d4e5f" }],
    ["other bytes", { sha512: createHash("sha512").update("x").digest("base64") }],
    ["another size", { size: 1 }],
    ["a record that does not parse", { kind: "something-else" }],
  ])("leaves the record pending for a completion of %s", async (_name, patch) => {
    await recordVerifiedDownload(records, download());
    await launched();
    completed(patch);
    expect(await promoteKnownGood(dirs, running)).toBeUndefined();
    expect(await readProvenance(records, "0.9.1", "x64")).toMatchObject({ state: "pending" });
  });

  it("leaves the record pending when the launch receipt names other bytes or does not parse", async () => {
    await recordVerifiedDownload(records, download());
    await launched();
    completed();
    const text = readFileSync(launchFile(), "utf8");
    writeFileSync(launchFile(), text.replace(digest, createHash("sha512").update("x").digest("base64")));
    expect(await promoteKnownGood(dirs, running)).toBeUndefined();
    writeFileSync(launchFile(), "{");
    expect(await promoteKnownGood(dirs, running)).toBeUndefined();
  });

  it("refuses a launch receipt without provenance, for other bytes, or over a different receipt", async () => {
    const launch = { appVersion: "0.9.1", arch: "x64", file: installer, from: "0.9.0" };
    expect(await recordLaunchReceipt(dirs, launch)).toBe("refused"); // no provenance
    await recordVerifiedDownload(records, download());
    expect(await recordLaunchReceipt(dirs, { ...launch, from: "../x" })).toBe("refused");
    expect(await recordLaunchReceipt(dirs, { ...launch, file: join(root, "missing.exe") })).toBe("refused");
    expect(await recordLaunchReceipt(dirs, { ...launch, goBackRecordId: "not-a-uuid" })).toBe("refused");
    expect(await recordLaunchReceipt(dirs, launch)).toBe("recorded");
    const first = JSON.parse(readFileSync(launchFile(), "utf8"));
    expect(first.goBackRecordId).toBeUndefined();
    // A second launch of the same bytes is a new launch: a fresh id, naming the record prepared for it.
    const record = "0b6f8a54-6d3e-4f0a-9c2b-7e1d5a3c9f10";
    expect(await recordLaunchReceipt(dirs, { ...launch, goBackRecordId: record })).toBe("recorded");
    const second = JSON.parse(readFileSync(launchFile(), "utf8"));
    expect(second.launchId).not.toBe(first.launchId);
    expect(second.goBackRecordId).toBe(record);
    writeFileSync(installer, "swapped after the download was verified");
    expect(await recordLaunchReceipt(dirs, launch)).toBe("refused");
  });

  it("never replaces a known-good record with other bytes", async () => {
    await recordVerifiedDownload(records, download());
    await launched();
    completed();
    const good = await promoteKnownGood(dirs, running);
    expect(await recordVerifiedDownload(records, download())).toBe("unchanged");
    writeFileSync(installer, "replacement bytes");
    const other = createHash("sha512").update("replacement bytes").digest("base64");
    expect(await recordVerifiedDownload(records, download({ sha512: other }))).toBe("refused");
    expect(await knownGoodProvenance(records, "0.9.1", "x64")).toEqual(good);
  });

  it("binds nothing from a record whose name and content disagree, or that does not parse", async () => {
    await recordVerifiedDownload(records, download());
    await launched();
    completed();
    await promoteKnownGood(dirs, running);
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
