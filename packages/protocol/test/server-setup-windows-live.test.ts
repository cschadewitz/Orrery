/**
 * A Windows server's setup (#1238) over a real Windows OpenSSH server: the client tells it is
 * Windows, sends `tools/deploy/orrery-server-setup.ps1` through cmd.exe to Windows PowerShell on
 * standard input, and reads its lines, with the confirmed account and directory carried into the
 * script exactly. Runs when `ORRERY_SSH_TUNNEL_TEST` names a Windows sshd (the SSH tunnel check's
 * Windows job; see remote-access.test.ts). The setup's own behaviour on Windows is the Windows
 * server bundle check's (tools/deploy/tests/windows-setup/run.ps1). On any Windows, also the line
 * that turns a Windows machine's OpenSSH Server on: it runs exactly the bytes it checked, or none.
 */
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { afterAll, describe, expect, it } from "vitest";
import { ConnectionProfileSchema, SshTunnel } from "../src/remote-access.js";
import { dropCourier, prepareCourier, pushCourier } from "../src/server-courier.js";
import {
  discoverServer,
  dropDiscovery,
  inspectInvocation,
  readSetup,
  serverOs,
  setupInvocation,
  windowsUpdateInvocation,
  type Inspected,
  WINDOWS_SSH_SCRIPT,
  windowsSshBootstrap,
} from "../src/server-setup.js";

const live = process.env.ORRERY_SSH_TUNNEL_TEST
  ? (JSON.parse(process.env.ORRERY_SSH_TUNNEL_TEST) as { destination: string; sshPort?: number; identity: string })
  : undefined;
const DEPLOY = fileURLToPath(new URL("../../../tools/deploy/", import.meta.url));

describe.skipIf(!live || process.platform !== "win32")("a Windows server's setup over a real sshd", () => {
  // A function: a skipped suite's body still runs, without `live`.
  const dir = mkdtempSync(join(tmpdir(), "orrery-windows-setup-live-"));
  afterAll(() => rmSync(dir, { recursive: true, force: true }));
  const base = () => ({
    profile: ConnectionProfileSchema.parse({
      id: "winlive",
      name: "Windows live",
      destination: live!.destination,
      ...(live!.sshPort ? { sshPort: live!.sshPort } : {}),
      identityFile: live!.identity,
      remotePort: 6722,
    }),
    knownHostsFile: join(dir, "winlive"),
  });
  let inspected: Inspected | undefined;
  /** As the sshd session's account sees it: who may do what with a carried file. */
  const acl = (path: string) =>
    execFileSync(
      "powershell",
      [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        // Not Get-Acl: run from pwsh, Windows PowerShell inherits a module path it cannot load it from.
        `$p='${path}'; $acl=if([IO.Directory]::Exists($p)){[IO.Directory]::GetAccessControl($p)}else{[IO.File]::GetAccessControl($p)}; $acl.GetAccessRules($true,$true,[Security.Principal.NTAccount]) | ForEach-Object { "$($_.IdentityReference) $($_.AccessControlType) $($_.FileSystemRights)" }`,
      ],
      { encoding: "utf8" },
    );

  it("answers the probe that tells it is Windows", async () => {
    const tunnel = new SshTunnel({ ...base(), knownHostsFile: join(dir, "winlive-probe") });
    try {
      await tunnel.open();
      const probe = await tunnel.exec(["ver"], 30_000);
      expect(probe, JSON.stringify(probe)).toMatchObject({ code: 0 });
      expect(await serverOs(tunnel), JSON.stringify(probe)).toBe("windows");
      // The inspection itself, as discovery sends it, with everything it printed.
      const inspect = inspectInvocation("windows", DEPLOY, "0.0.1", 6722);
      const raw = await tunnel.exec(inspect.command, 120_000, inspect.input);
      expect(raw, JSON.stringify(raw).slice(0, 6000)).toMatchObject({ code: 0 });
    } finally {
      await tunnel.close();
    }
  }, 180_000);

  it("tells the server is Windows and inspects it read only with the Windows setup", async () => {
    const discovery = await discoverServer({
      base: base(),
      tunnel: (o) => new SshTunnel(o),
      version: "0.0.1",
      scripts: DEPLOY,
    });
    dropDiscovery(discovery);
    expect(discovery.os).toBe("windows");
    expect(discovery.outcome.kind, JSON.stringify(discovery.outcome)).toBe("inspected");
    if (discovery.outcome.kind !== "inspected") return;
    inspected = discovery.outcome.inspected;
    // The sshd session's own account and its own per-user directory, a first install.
    expect(inspected.account.split("\\")[1]?.toLowerCase()).toBe(live!.destination.split("@")[0]!.toLowerCase());
    expect(inspected.root.toLowerCase()).toBe(join(process.env.LOCALAPPDATA!, "orrery-server").toLowerCase());
    expect(inspected.current).toBeNull();
    // Read only: nothing was made there.
    expect(existsSync(inspected.root)).toBe(false);
  }, 120_000);

  it("asks for an update over the same session, refused where nothing is installed", async () => {
    expect(inspected).toBeDefined();
    const { root } = inspected!;
    const run = windowsUpdateInvocation(DEPLOY, "0.0.2", { root, current: "0.0.1" });
    const tunnel = new SshTunnel({ ...base(), knownHostsFile: join(dir, "winlive-update") });
    let outcome;
    try {
      await tunnel.open();
      outcome = readSetup(await tunnel.exec(run.command, 120_000, run.input));
    } finally {
      await tunnel.close();
    }
    expect(outcome).toMatchObject({ kind: "refused", detail: expect.stringContaining("no Orrery server") });
    expect(existsSync(root)).toBe(false);
  }, 180_000);

  /** `files` as a package to carry, written to this test's own directory. */
  const carried = (files: Record<string, Buffer>) => ({
    version: "0.0.1",
    files: Object.entries(files).map(([name, data]) => {
      const path = join(dir, name);
      writeFileSync(path, data);
      return { name, path, size: data.length, sha256: createHash("sha256").update(data).digest("hex") };
    }),
  });
  /** One open tunnel to the sshd for `run`, with a pin file of its own. */
  const overTunnel = async (name: string, run: (tunnel: SshTunnel) => Promise<void>) => {
    const tunnel = new SshTunnel({ ...base(), knownHostsFile: join(dir, name) });
    try {
      await tunnel.open();
      await run(tunnel);
    } finally {
      await tunnel.close();
    }
  };

  it("carries every byte value and an empty file as they are, private to the account, and removes them (#1812)", async () => {
    // Line ends, an end-of-file character and a byte order mark too.
    const every = Buffer.concat([
      Buffer.from("\uFEFF\r\n\x1a\x04\n"),
      Buffer.from(Uint8Array.from({ length: 256 }, (_, i) => i)),
    ]);
    await overTunnel("winlive-courier", async (tunnel) => {
      const scratch = await pushCourier(
        tunnel,
        carried({ "every.bin": every, "empty.bin": Buffer.alloc(0) }),
        "windows",
      );
      expect(scratch.path.toLowerCase()).toBe(join(process.env.LOCALAPPDATA!, scratch.relative).toLowerCase());
      expect(readFileSync(join(scratch.path, "every.bin")).equals(every)).toBe(true);
      expect(readFileSync(join(scratch.path, "empty.bin"))).toHaveLength(0);
      // The account itself may use it, not only the administrators group an elevated session's
      // files belong to, and no other user may.
      const access = acl(join(scratch.path, "every.bin"));
      expect(access.toLowerCase()).toContain(`\\${live!.destination.split("@")[0]!.toLowerCase()} allow fullcontrol`);
      expect(access).not.toMatch(/Everyone|BUILTIN\\Users|Authenticated Users/);
      await dropCourier(tunnel, scratch);
      expect(existsSync(scratch.path)).toBe(false);
    });
  }, 120_000);

  it("carries a file larger than any pipe holds (#1812)", async () => {
    const large = randomBytes(40 << 20);
    await overTunnel("winlive-courier-large", async (tunnel) => {
      const scratch = await pushCourier(tunnel, carried({ "large.bin": large }), "windows");
      expect(readFileSync(join(scratch.path, "large.bin")).equals(large)).toBe(true);
      await dropCourier(tunnel, scratch);
      expect(existsSync(scratch.path)).toBe(false);
    });
  }, 240_000);

  it("refuses a file cut short, without waiting for the rest, and leaves nothing (#1812)", async () => {
    await overTunnel("winlive-courier-short", async (tunnel) => {
      const pkg = carried({ "short.bin": Buffer.from("short") });
      pkg.files[0]!.size += 1;
      await expect(pushCourier(tunnel, pkg, "windows")).rejects.toThrow(/short\.bin is not 6 bytes/);
      expect(readdirSync(join(process.env.LOCALAPPDATA!, "orrery-courier"))).toEqual([]);
    });
  }, 60_000);

  it("closes a directory others were given access to before it carries anything, or refuses it (#1812)", async () => {
    const parent = join(process.env.LOCALAPPDATA!, "orrery-courier");
    const others = /Everyone|BUILTIN\\Users|Authenticated Users/;
    const path = join(dir, "private.bin");
    writeFileSync(path, "private");
    const sha256 = createHash("sha256").update("private").digest("hex");
    const pkg = { version: "0.0.1", files: [{ name: "private.bin", path, size: 7, sha256 }] };
    const tunnel = new SshTunnel({ ...base(), knownHostsFile: join(dir, "winlive-courier-acl") });
    const fresh = () => {
      rmSync(parent, { recursive: true, force: true });
      mkdirSync(parent);
    };
    try {
      await tunnel.open();
      // Left open to everyone, for everything made in it too.
      fresh();
      execFileSync("icacls", [parent, "/grant", "*S-1-1-0:(OI)(CI)F"]);
      expect(acl(parent)).toMatch(others);
      const scratch = await pushCourier(tunnel, pkg, "windows");
      for (const closed of [parent, scratch.path, join(scratch.path, "private.bin")])
        expect(acl(closed), closed).not.toMatch(others);
      expect(readFileSync(join(scratch.path, "private.bin"), "utf8")).toBe("private");
      await dropCourier(tunnel, scratch);
      // Another account's: it could open it up again, so nothing is made there.
      fresh();
      execFileSync("icacls", [parent, "/setowner", "*S-1-5-32-545"]);
      await expect(pushCourier(tunnel, pkg, "windows")).rejects.toThrow(/scratch directory/);
      expect(readdirSync(parent)).toEqual([]);
      // A junction to somewhere else.
      rmSync(parent, { recursive: true, force: true });
      const elsewhere = join(dir, "elsewhere");
      mkdirSync(elsewhere);
      symlinkSync(elsewhere, parent, "junction");
      await expect(pushCourier(tunnel, pkg, "windows")).rejects.toThrow(/scratch directory/);
      expect(readdirSync(elsewhere)).toEqual([]);
    } finally {
      await tunnel.close();
      rmSync(parent, { recursive: true, force: true });
    }
  }, 300_000);

  it("runs the confirmed setup as exactly that account and directory, and puts back a failed one", async () => {
    expect(inspected).toBeDefined();
    const { account, root, current } = inspected!;
    // No release 0.0.1 exists: the run gets through its checks of what was confirmed (account,
    // directory, first install) and its first writes, fails at the download, and puts back.
    const run = setupInvocation("windows", DEPLOY, "0.0.1", 6722, { account, root, current });
    const tunnel = new SshTunnel({ ...base(), knownHostsFile: join(dir, "winlive-setup") });
    let outcome;
    try {
      await tunnel.open();
      outcome = readSetup(await tunnel.exec(run.command, run.timeoutMs, run.input));
    } finally {
      await tunnel.close();
    }
    const steps = Object.fromEntries(outcome.steps.map((step) => [step.step, step.result]));
    expect(steps).toMatchObject({
      account: "ok",
      inventory: "ok",
      fence: "ok",
      confirmed: "ok",
      stage: "failed",
      cleanup: "ok",
    });
    expect(outcome).toMatchObject({ kind: "failed", step: "stage" });
    expect(outcome.kind === "failed" && outcome.detail).toMatch(/0\.0\.1/);
  }, 600_000);

  // A published release, set up from the bundle this computer carries (#1812). It installs and
  // starts a server on this machine, so only the workflow's last step asks for it, by version.
  it.skipIf(!process.env.ORRERY_PUSHED_SETUP_VERSION)(
    "sets a published release up from a carried bundle: signature checked there, daemon started",
    async () => {
      const version = process.env.ORRERY_PUSHED_SETUP_VERSION!;
      const discovery = await discoverServer({
        base: { ...base(), knownHostsFile: join(dir, "winlive-pushed") },
        tunnel: (o) => new SshTunnel(o),
        version,
        scripts: DEPLOY,
      });
      dropDiscovery(discovery);
      if (discovery.outcome.kind !== "inspected") throw new Error(JSON.stringify(discovery.outcome));
      const { account, root, current } = discovery.outcome.inspected;
      const pkg = await prepareCourier({ version, os: "windows", cacheDir: join(dir, "cache") });
      const tunnel = new SshTunnel({ ...base(), knownHostsFile: join(dir, "winlive-pushed-setup") });
      try {
        await tunnel.open();
        const scratch = await pushCourier(tunnel, pkg, "windows");
        const run = setupInvocation("windows", DEPLOY, version, 6722, { account, root, current }, scratch.path);
        const outcome = readSetup(await tunnel.exec(run.command, run.timeoutMs, run.input));
        await dropCourier(tunnel, scratch);
        expect(outcome, JSON.stringify(outcome)).toMatchObject({ kind: "ready", version });
        expect(existsSync(scratch.path)).toBe(false);
        // The receipt names the archive that was carried.
        const release = readFileSync(join(root, "releases", `v${version}`, ".orrery-release.json"), "utf8");
        expect(release).toContain(pkg.files[0]!.sha256);
      } finally {
        await tunnel.close();
      }
    },
    900_000,
  );
});

describe.skipIf(process.platform !== "win32")("the Windows OpenSSH bootstrap line, in Windows PowerShell", () => {
  // In place of the tag's address, a local file: what the line fetches, checks and runs.
  const dir = mkdtempSync(join(tmpdir(), "orrery-windows-ssh-line-"));
  afterAll(() => rmSync(dir, { recursive: true, force: true }));
  const shipped = join(dir, "shipped");
  const served = join(dir, "served.ps1");
  const run = (command: string) =>
    execFileSync(
      "powershell",
      ["-NoProfile", "-NonInteractive", "-EncodedCommand", Buffer.from(command, "utf16le").toString("base64")],
      { encoding: "utf8" },
    );
  const bootstrap = (from = pathToFileURL(served).href) => windowsSshBootstrap(shipped, "0.9.0", from).command;
  const script = "Write-Host ('ran the bytes ' + 'it checked')\n";

  it("runs exactly the fetched bytes when they are the shipped copy's, writing no file", () => {
    mkdirSync(shipped);
    writeFileSync(join(shipped, WINDOWS_SSH_SCRIPT), script);
    writeFileSync(served, script);
    const before = new Set(readdirSync(tmpdir()));
    expect(run(bootstrap())).toContain("ran the bytes it checked");
    const after = readdirSync(tmpdir());
    expect(after.filter((name) => name.includes("orrery-windows-ssh") && !before.has(name))).toEqual([]);
  });

  it("runs nothing when the fetched bytes differ, or the fetch fails", () => {
    writeFileSync(served, "Write-Host 'ran other bytes'\n");
    const other = run(bootstrap());
    expect(other).toContain("Not the orrery-windows-ssh.ps1 this Orrery ships, so nothing was run.");
    expect(other).not.toContain("ran");
    const missing = run(bootstrap(pathToFileURL(join(dir, "missing.ps1")).href));
    expect(missing).toContain("Could not download orrery-windows-ssh.ps1, so nothing was run:");
    expect(missing).not.toContain("Not the orrery-windows-ssh.ps1");
  });
});
