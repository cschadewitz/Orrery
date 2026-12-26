/**
 * The client as courier for a host with no internet access (#1234): fetching exactly what the
 * host would have, checking every digest it can, caching, and pushing into a scratch directory.
 */
import { createHash, randomBytes } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { commandArgs } from "../src/remote-access.js";
import {
  BUNDLE_REPOSITORY,
  COSIGN_PINS,
  COSIGN_VERSION,
  dropCourier,
  prepareCourier,
  pushCourier,
  TRUSTED_ROOT_FILE,
  TRUSTED_ROOT_PINS,
  WINDOWS_COSIGN_PIN,
  type CourierTransport,
} from "../src/server-courier.js";
import { setupCommand } from "../src/server-setup.js";
import { windowsInvocation } from "../src/windows-remote.js";
import { fakeRelease, windowsCourierHost } from "./courier-fakes.js";

const sha = (data: Buffer | string) => createHash("sha256").update(data).digest("hex");
const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
const tmp = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-courier-"));
  dirs.push(dir);
  return dir;
};

const VERSION = "0.9.0";
const linux = fakeRelease(VERSION);
const [archive, manifest, signature] = linux.names;

describe("the courier's pins", () => {
  it("match the host's adapter exactly", () => {
    const adapter = readFileSync(new URL("../../../tools/deploy/orrery-release.py", import.meta.url), "utf8");
    expect(adapter).toContain(`BUNDLE_REPOSITORY = "${BUNDLE_REPOSITORY}"`);
    expect(adapter).toContain(`COSIGN_VERSION = "${COSIGN_VERSION}"`);
    expect(adapter).toContain(`PUSHED_TRUSTED_ROOT = "${TRUSTED_ROOT_FILE}"`);
    for (const [machine, pin] of Object.entries(COSIGN_PINS))
      expect(adapter).toContain(`"${machine}": ("${pin.name}", "${pin.sha256}")`);
    const pinned = /TRUSTED_ROOT_SHA256 = \(([^)]*)\)/.exec(adapter)![1]!;
    expect([...pinned.matchAll(/"([0-9a-f]{64})"/g)].map((match) => match[1])).toEqual([...TRUSTED_ROOT_PINS]);
  });

  it("match the Windows setup exactly (#1812)", () => {
    const setup = readFileSync(new URL("../../../tools/deploy/orrery-server-setup.ps1", import.meta.url), "utf8");
    expect(setup).toContain(`$CosignVersion = "${COSIGN_VERSION}"`);
    expect(setup).toContain(`$CosignName = "${WINDOWS_COSIGN_PIN.name}"`);
    expect(setup).toContain(`$CosignSha256 = "${WINDOWS_COSIGN_PIN.sha256}"`);
    expect(setup).toContain(`$PushedTrustedRoot = "${TRUSTED_ROOT_FILE}"`);
    const pinned = /\$TrustedRootSha256 = @\(([^)]*)\)/.exec(setup)![1]!;
    expect([...pinned.matchAll(/"([0-9a-f]{64})"/g)].map((match) => match[1])).toEqual([...TRUSTED_ROOT_PINS]);
  });
});

describe("prepareCourier", () => {
  const { internet, withPins } = linux;

  it("gathers the bundle, cosign and the trusted root, and reuses the cache", async () => {
    const cacheDir = tmp();
    const net = internet();
    const pkg = await withPins(() => prepareCourier({ version: VERSION, cacheDir, fetch: net.get }));
    expect(pkg.files.map((file) => file.name)).toEqual([
      archive,
      manifest,
      signature,
      "cosign-linux-amd64",
      TRUSTED_ROOT_FILE,
    ]);
    for (const file of pkg.files) expect(sha(readFileSync(file.path))).toBe(file.sha256);
    const first = net.calls.length;
    await withPins(() => prepareCourier({ version: VERSION, cacheDir, fetch: net.get }));
    // Only the record and Sigstore's metadata again: every file came from the cache.
    expect(net.calls.slice(first).filter((url) => url.includes("/releases/download/"))).toEqual([]);
  });

  it("refuses a cosign that is not the pinned one", async () => {
    const net = internet();
    await expect(prepareCourier({ version: VERSION, cacheDir: tmp(), fetch: net.get })).rejects.toThrow(
      /cosign-linux-amd64 is not the recorded file/,
    );
  });

  it("gathers a Windows server's own bundle and cosign, by its own release record (#1812)", async () => {
    const windows = fakeRelease(VERSION, "windows");
    const pkg = await windows.withPins(() =>
      prepareCourier({ version: VERSION, os: "windows", cacheDir: tmp(), fetch: windows.internet().get }),
    );
    expect(pkg.files.map((file) => file.name)).toEqual([
      `orrery-server-${VERSION}-win-x64.zip`,
      `orrery-server-${VERSION}-win-x64.manifest.json`,
      `orrery-server-${VERSION}-win-x64.manifest.json.sigstore.json`,
      "cosign-windows-amd64.exe",
      TRUSTED_ROOT_FILE,
    ]);
    for (const file of pkg.files) expect(sha(readFileSync(file.path))).toBe(file.sha256);
    // A release with only the Linux record has no Windows bundle, and the other way round.
    await expect(
      prepareCourier({ version: VERSION, os: "windows", cacheDir: tmp(), fetch: linux.internet().get }),
    ).rejects.toThrow(/no complete Windows server bundle/);
    await expect(prepareCourier({ version: VERSION, cacheDir: tmp(), fetch: windows.internet().get })).rejects.toThrow(
      /no complete server bundle/,
    );
  });

  it("replaces a cached file that no longer matches", async () => {
    const cacheDir = tmp();
    const net = internet();
    const pkg = await withPins(() => prepareCourier({ version: VERSION, cacheDir, fetch: net.get }));
    writeFileSync(pkg.files[0]!.path, "tampered");
    const again = await withPins(() => prepareCourier({ version: VERSION, cacheDir, fetch: net.get }));
    expect(readFileSync(again.files[0]!.path)).toEqual(linux.files[archive]);
  });

  it.each([
    ["a draft", { draft: true }, /not a published release/],
    ["a prerelease flag that disagrees", { prerelease: true }, /not a published release/],
    ["another tag", { tag_name: "v0.9.1" }, /not a published release/],
    ["no bundle record yet", { body: "notes" }, /no complete server bundle/],
    ["an asset that is not the recorded one", { assets: [] }, /missing or not the recorded one/],
  ])("refuses %s", async (_, record, message) => {
    await expect(
      withPins(() => prepareCourier({ version: VERSION, cacheDir: tmp(), fetch: internet({ record }).get })),
    ).rejects.toThrow(message);
  });

  it("refuses to carry a trusted root this version does not pin, before fetching it", async () => {
    const net = internet();
    await expect(
      withPins(
        () => prepareCourier({ version: VERSION, cacheDir: tmp(), fetch: net.get }),
        Buffer.from("another root"),
      ),
    ).rejects.toThrow(/does not pin yet/);
    expect(net.calls.some((url) => url.includes("/targets/"))).toBe(false);
  });

  it("refuses a trusted root that is not the one Sigstore's targets list", async () => {
    await expect(
      withPins(() =>
        prepareCourier({ version: VERSION, cacheDir: tmp(), fetch: internet({ root: Buffer.from("{}") }).get }),
      ),
    ).rejects.toThrow(/not the listed length|trusted_root.json is not the recorded file/);
  });

  it("refuses anything but a linux-x64 host and a release version", async () => {
    await expect(prepareCourier({ version: VERSION, machine: "aarch64", cacheDir: tmp() })).rejects.toThrow(
      /linux-x64/,
    );
    await expect(prepareCourier({ version: "latest", cacheDir: tmp() })).rejects.toThrow(/Not a release version/);
  });
});

describe("pushCourier", () => {
  function host(options: { corrupt?: string; realpath?: string; sumsCode?: number; mkdirCode?: number } = {}) {
    const commands: string[][] = [];
    const uploads: [string, string][] = [];
    const remote = new Map<string, Buffer>();
    const transport: CourierTransport = {
      exec: (command) => {
        commands.push([...command]);
        if (command[0] === "mkdir" && command.length === 5)
          return Promise.resolve({ code: options.mkdirCode ?? 0, stdout: "" });
        if (command[0] === "realpath")
          return Promise.resolve({ code: 0, stdout: `${options.realpath ?? `/home/casey/${command[3]}`}\n` });
        if (command[0] === "sha256sum")
          return Promise.resolve({
            code: options.sumsCode ?? 0,
            stdout: command
              .slice(2)
              .map((path) => `${sha(remote.get(path) ?? "")}  ${path}`)
              .join("\n"),
          });
        return Promise.resolve({ code: 0, stdout: "" });
      },
      upload: (path, remotePath) => {
        uploads.push([path, remotePath]);
        remote.set(
          remotePath.replace("/home/casey/", ""),
          remotePath.endsWith(options.corrupt ?? "\0") ? Buffer.from("x") : readFileSync(path),
        );
        return Promise.resolve();
      },
    };
    return { transport, commands, uploads };
  }
  const pkg = () => {
    const dir = tmp();
    return {
      version: VERSION,
      files: ["a.tar.xz", TRUSTED_ROOT_FILE].map((name) => {
        writeFileSync(join(dir, name), name);
        return { name, path: join(dir, name), sha256: sha(name), size: name.length };
      }),
    };
  };
  const OWN = /^\.cache\/orrery-courier\/[0-9a-f]{32}$/;

  it("pushes every file into a directory it made, by a name it chose, and checks each arrived intact", async () => {
    const { transport, commands, uploads } = host();
    const scratch = await pushCourier(transport, pkg());
    expect(scratch.relative).toMatch(OWN);
    expect(scratch.path).toBe(`/home/casey/${scratch.relative}`);
    // Plain mkdir: it fails if the directory is there already, so the push owns it.
    expect(commands[1]).toEqual(["mkdir", "-m", "700", "--", scratch.relative]);
    expect(uploads.map(([, remote]) => remote)).toEqual([
      `${scratch.path}/a.tar.xz`,
      `${scratch.path}/${TRUSTED_ROOT_FILE}`,
    ]);
    expect(commands.some((command) => command[0] === "mktemp")).toBe(false);
  });

  it("refuses and removes only its own directory when a file arrives changed or the check fails", async () => {
    for (const options of [{ corrupt: "a.tar.xz" }, { sumsCode: 1 }]) {
      const { transport, commands } = host(options);
      await expect(pushCourier(transport, pkg())).rejects.toThrow(/did not arrive intact|could not check/);
      const removed = commands.at(-1)!;
      expect(removed.slice(0, 4)).toEqual(["rm", "-r", "-f", "--"]);
      expect(removed[4]).toMatch(OWN);
    }
  });

  it("refuses a directory that resolves anywhere but where it was made, and never removes a path the host printed", async () => {
    const { transport, commands, uploads } = host({ realpath: "/etc" });
    await expect(pushCourier(transport, pkg())).rejects.toThrow(/not where it was made/);
    expect(uploads).toEqual([]);
    expect(commands.at(-1)![4]).toMatch(OWN);
    expect(commands.flat()).not.toContain("/etc");
  });

  it("refuses when the directory cannot be made, before anything is copied", async () => {
    const { transport, uploads } = host({ mkdirCode: 1 });
    await expect(pushCourier(transport, pkg())).rejects.toThrow(/scratch directory/);
    expect(uploads).toEqual([]);
  });

  it("removes nothing but a directory of its own shape", async () => {
    const { transport, commands } = host();
    await dropCourier(transport, { relative: "/", path: "/" });
    await dropCourier(transport, { relative: ".cache/orrery-courier/../..", path: "/" });
    expect(commands).toEqual([]);
  });
});

describe("pushCourier to a Windows server (#1812)", () => {
  const pkg = (data = randomBytes(3_000_000)) => {
    const path = join(tmp(), "a.zip");
    writeFileSync(path, data);
    return { version: VERSION, files: [{ name: "a.zip", path, sha256: sha(data), size: data.length }] };
  };

  it("carries each file's exact bytes into a directory it made, with words no remote shell reads", async () => {
    const host = windowsCourierHost();
    const carried = pkg();
    const scratch = await pushCourier(host.transport, carried, "windows");
    expect(scratch.relative).toMatch(/^orrery-courier\\[0-9a-f]{32}$/);
    expect(scratch.path).toBe(`${host.home}\\${scratch.relative}`);
    expect(sha(host.files.get(`${scratch.path}\\a.zip`)!)).toBe(carried.files[0]!.sha256);
    const hop = { knownHostsFile: join(tmp(), "pins"), hostKeyAlias: "lab", target: "lab" };
    for (const command of host.commands) expect(() => commandArgs(hop, command)).not.toThrow();
    await dropCourier(host.transport, scratch);
    expect(host.files.size).toBe(0);
    expect(host.directories.size).toBe(0);
  });

  it.each([
    ["arrives changed", { corrupt: true }, /did not arrive intact/],
    ["cannot be written", { fail: "FileStream" }, /could not be copied/],
    ["cannot be checked", { fail: "Get-FileHash" }, /could not check/],
    ["would go to another directory", { path: "C:\\Windows" }, /not where it was made/],
    ["would go up from its directory", { path: "C:\\Users\\.." }, /not where it was made/],
  ])("refuses, and removes only its own directory, when a file %s", async (_, options, message) => {
    const host = windowsCourierHost(options);
    await expect(pushCourier(host.transport, pkg(), "windows")).rejects.toThrow(message);
    expect(host.programs.at(-1)).toMatch(/\[IO\.Directory\]::Delete\(\$dir/);
    expect(host.programs.join("\n")).not.toContain("C:\\Windows");
    expect(host.directories.size).toBe(0);
  });

  it("refuses a local file that is no longer the size it was, instead of waiting for the rest", async () => {
    for (const by of [1, -1]) {
      const host = windowsCourierHost();
      const changed = pkg();
      changed.files[0]!.size += by;
      await expect(pushCourier(host.transport, changed, "windows")).rejects.toThrow(/a\.zip is not \d+ bytes/);
      expect(host.directories.size).toBe(0);
    }
  });

  it("refuses when the directory cannot be made, and a name PowerShell could read, before anything is copied", async () => {
    const unmade = windowsCourierHost({ fail: "CreateDirectory($dir," });
    await expect(pushCourier(unmade.transport, pkg(), "windows")).rejects.toThrow(/scratch directory/);
    expect(unmade.programs).toHaveLength(1);
    const host = windowsCourierHost();
    for (const name of ["a'b.zip", "..\\a.zip", "$(x)", ""]) {
      const bad = pkg();
      bad.files[0]!.name = name;
      await expect(pushCourier(host.transport, bad, "windows")).rejects.toThrow(/cannot be carried/);
    }
    expect(host.programs).toEqual([]);
  });

  it("keeps the command to remote words whatever the program's length, counted in bytes", () => {
    const hop = { knownHostsFile: join(tmp(), "pins"), hostKeyAlias: "lab", target: "lab" };
    for (const length of [0, 1, 2, 98, 99, 9_999, 100_000]) {
      const { command, input } = windowsInvocation("é".repeat(length));
      expect(() => commandArgs(hop, command)).not.toThrow();
      const bootstrap = Buffer.from(command.at(-1)!, "base64").toString("utf16le");
      expect(bootstrap).toContain(`byte[] ${Buffer.byteLength(input)};`);
    }
  });

  it("removes nothing but a directory of its own shape", async () => {
    const host = windowsCourierHost();
    for (const relative of ["orrery-courier", "orrery-courier\\..", `orrery-courier\\${"a".repeat(32)}\\..`])
      await dropCourier(host.transport, { relative, path: "C:\\" });
    expect(host.programs).toEqual([]);
  });
});

describe("setupCommand with a pushed bundle", () => {
  const confirmed = { account: "casey", root: "/home/casey/.local/share/orrery-server", current: null };
  it("passes the scratch directory as an offline --bundle, and refuses anything else", () => {
    expect(setupCommand(VERSION, 6722, confirmed, "/tmp/tmp.Ab12Cd").slice(-3)).toEqual([
      "--bundle",
      "/tmp/tmp.Ab12Cd",
      "--offline-bundle",
    ]);
    expect(setupCommand(VERSION, 6722, confirmed)).not.toContain("--bundle");
    expect(() => setupCommand(VERSION, 6722, confirmed, "/tmp/../etc")).toThrow(/bundle directory/);
    expect(() => setupCommand(VERSION, 6722, confirmed, "relative")).toThrow(/bundle directory/);
  });
});
