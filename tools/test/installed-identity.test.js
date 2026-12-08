/** installed-identity.js: the build's installed identity in its feed channel file (#995 stage 3). */
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { createRequire } from "node:module";
import * as goBack from "@orrery/protocol/update-go-back";
import { channelFile, record, verify, withInstalledIdentity } from "../packaged-windows/installed-identity.js";
import { parseChannel } from "../deploy/feed-watchdog.js";

const { parse } = createRequire(new URL("../../packages/app/package.json", import.meta.url))("yaml");
const protocol = async () => goBack;
const KEYS = goBack.INSTALLED_IDENTITY_FEED_KEYS;
const CHANNEL =
  "version: 0.9.1\nfiles:\n  - url: Orrery-0.9.1-win-x64.exe\n    sha512: abc==\n    size: 3\npath: Orrery-0.9.1-win-x64.exe\nsha512: abc==\nreleaseDate: '2026-12-08T00:00:00.000Z'\n";
const IDENTITY = { sha512: `${"A".repeat(86)}==`, files: 120 };

let roots = [];
const scratch = () => {
  const root = mkdtempSync(join(tmpdir(), "orrery-installed-identity-"));
  roots.push(root);
  return root;
};
afterEach(() => {
  for (const root of roots) rmSync(root, { recursive: true, force: true });
  roots = [];
});

/** An unpacked build beside its channel file, as electron-builder leaves them. */
const release = (arch = "x64", channel = "latest") => {
  const root = scratch();
  const unpacked = join(root, arch === "x64" ? "win-unpacked" : "win-arm64-unpacked");
  mkdirSync(join(unpacked, "resources"), { recursive: true });
  writeFileSync(join(unpacked, "Orrery.exe"), "app");
  writeFileSync(join(unpacked, "resources", "app.asar"), "asar");
  writeFileSync(join(root, `${channel}-${arch}.yml`), CHANNEL.replaceAll("x64", arch));
  return { root, unpacked };
};

describe("withInstalledIdentity", () => {
  it("appends the two flat keys and leaves everything before them as it was", () => {
    const text = withInstalledIdentity(CHANNEL, IDENTITY, KEYS);
    expect(text.startsWith(CHANNEL)).toBe(true);
    expect(goBack.feedInstalledIdentity(parse(text))).toEqual(IDENTITY);
  });

  it.each([
    ["a malformed digest", { sha512: "x", files: 1 }],
    ["no files", { sha512: IDENTITY.sha512, files: 0 }],
    ["a fractional count", { sha512: IDENTITY.sha512, files: 1.5 }],
  ])("refuses %s", (_name, identity) => {
    expect(() => withInstalledIdentity(CHANNEL, identity, KEYS)).toThrow("Not an installed identity");
  });

  it("refuses a channel file that already carries one, or is not a channel file", () => {
    const once = withInstalledIdentity(CHANNEL, IDENTITY, KEYS);
    expect(() => withInstalledIdentity(once, IDENTITY, KEYS)).toThrow("already has");
    expect(() => withInstalledIdentity("- a\n", IDENTITY, KEYS)).toThrow("Not a channel file");
  });
});

describe("record and verify", () => {
  it.each([
    ["x64", "latest"],
    ["arm64", "prerelease"],
  ])("records the unpacked %s build's identity in its %s channel file", async (arch, channel) => {
    const { root, unpacked } = release(arch, channel);
    const { file, identity } = await record(root, arch, protocol);
    expect(file).toBe(join(root, `${channel}-${arch}.yml`));
    expect(identity).toEqual(await goBack.installedIdentity(unpacked));
    expect(identity.files).toBe(2);
    // An installed copy of the same files, plus the uninstaller NSIS writes, matches.
    const installed = scratch();
    mkdirSync(join(installed, "resources"));
    writeFileSync(join(installed, "Orrery.exe"), "app");
    writeFileSync(join(installed, "resources", "app.asar"), "asar");
    writeFileSync(join(installed, "Uninstall Orrery.exe"), "uninstaller");
    expect(await verify(installed, file, protocol)).toEqual(identity);
    // One changed byte is another build.
    writeFileSync(join(installed, "resources", "app.asar"), "asaR");
    await expect(verify(installed, file, protocol)).rejects.toThrow("is not the build");
  });

  it("keeps the channel file within what the strict pre-publication parser allows", async () => {
    const { root } = release();
    const { file } = await record(root, "x64", protocol);
    expect(parseChannel(readFileSync(file, "utf8"))).toMatchObject({
      [KEYS.sha512]: expect.any(String),
      [KEYS.files]: "2",
    });
  });

  it("refuses an unknown architecture, a missing build, or an ambiguous channel file", async () => {
    await expect(record(release().root, "ia32", protocol)).rejects.toThrow("Unknown architecture");
    const { root, unpacked } = release();
    rmSync(unpacked, { recursive: true });
    await expect(record(root, "x64", protocol)).rejects.toThrow("No installed identity");
    const both = release();
    writeFileSync(join(both.root, "prerelease-x64.yml"), CHANNEL);
    expect(() => channelFile(both.root, "x64")).toThrow("found 2");
  });

  it("refuses to verify against a channel file without an identity", async () => {
    const { root, unpacked } = release();
    await expect(verify(unpacked, join(root, "latest-x64.yml"), protocol)).rejects.toThrow("has no installed identity");
  });
});
