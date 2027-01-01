/**
 * #2018: `orrery dashboard pending`, `orrery dashboard approve <code>` and `orrery dashboard deny
 * <code>` against a real daemon in-process on 127.0.0.1 under the workspace's local client
 * credential, with a browser asking over the dashboard's own routes. Synthetic data only.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  MemoryAuditSink,
  OwnershipStore,
  openAuthDirectory,
  startDaemon,
  type DaemonHandle,
  type ResourceResolver,
} from "@orrery/daemon";
import { approveSignIn, dashboardCommand, pendingSignIns } from "../src/commands/dashboard.js";
import type { CommandContext } from "../src/commands/index.js";
import { writeDashboardStatus } from "../src/dashboard.js";

const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};

describe("orrery dashboard pending, approve and deny", () => {
  let dir: string;
  let daemon: DaemonHandle | undefined;
  let clear: (() => void) | undefined;
  const lines: string[] = [];
  const errors: string[] = [];
  const ctx = (positionals: string[], flags: CommandContext["flags"] = {}): CommandContext => ({
    cwd: dir,
    flags,
    positionals,
    out: (line: string) => void lines.push(line),
    err: (line: string) => void errors.push(line),
  });

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-2018-"));
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    lines.length = 0;
    errors.length = 0;
  });
  afterEach(async () => {
    clear?.();
    clear = undefined;
    await daemon?.close();
    daemon = undefined;
    vi.unstubAllEnvs();
    await rm(dir, { recursive: true, force: true });
  });

  /** A daemon serving the dashboard on loopback, as `serve --dashboard` leaves the workspace. */
  async function serve(localPreset: "owner" | "viewer") {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    const auth = openAuthDirectory(join(dir, "auth"));
    const local = await auth.credentials.issue({ principal: "local", preset: localPreset });
    await writeFile(auth.tokenFile, `${local.token}\n`, { mode: 0o600 });
    daemon = await startDaemon({
      orreryVersion: "0",
      capabilities: [],
      control: {} as never,
      auth: {
        mode: "token",
        credentials: auth.credentials,
        ownership: new OwnershipStore(),
        resolver,
        audit: new MemoryAuditSink(),
      },
      dashboard: { assets: { get: () => undefined }, listeners: ["main"] },
    });
    clear = writeDashboardStatus(auth.dir, {
      pid: process.pid,
      startedAt: "2026-12-11T00:00:00.000Z",
      daemonUrl: daemon.url,
      listeners: [{ listener: "main", url: `${daemon.url}/dashboard/` }],
    });
    const page = (path: string, cookie?: string) =>
      fetch(`${daemon!.url}/dashboard/api/${path}`, {
        method: "POST",
        headers: {
          origin: daemon!.url,
          "x-orrery-dashboard": "1",
          "content-type": "application/json",
          "sec-fetch-site": "same-origin",
          ...(cookie ? { cookie } : {}),
        },
        body: "{}",
      });
    /** A browser that asks: its code and its pre-session cookie. */
    const ask = async () => {
      const res = await page("signin");
      expect(res.status).toBe(200);
      const { code } = (await res.json()) as { code: string };
      return { code, cookie: res.headers.get("set-cookie")!.split(";")[0]! };
    };
    return { auth, local, ask, wait: (cookie: string) => page("signin/wait", cookie) };
  }

  it("lists a waiting browser, approves it by its code, and prints no token", async () => {
    const { auth, local, ask, wait } = await serve("owner");
    const browser = await ask();
    const waiting = await pendingSignIns(ctx([]));
    expect(waiting).toEqual([expect.objectContaining({ code: browser.code, listener: "main", remote: "127.0.0.1" })]);
    expect(await dashboardCommand(ctx(["pending"]))).toBe(0);
    expect(lines[0]).toMatch(new RegExp(`^${browser.code} listener=main from=127\\.0\\.0\\.1 since=`));

    lines.length = 0;
    // Typed as a person might: lower case, no hyphen.
    expect(await dashboardCommand(ctx(["approve", browser.code.replace("-", "").toLowerCase()]))).toBe(0);
    const issued = auth.credentials.list().find((c) => c.principal.startsWith("browser-main-"))!;
    expect(issued).toBeDefined();
    expect(lines).toEqual([
      expect.stringMatching(
        new RegExp(
          `^approved ${browser.code}: credential ${issued.id} \\(${issued.principal}, dashboard\\) until .*; revoke it with 'orrery auth revoke ${issued.id}'$`,
        ),
      ),
    ]);
    expect(lines.join("\n")).not.toMatch(/orca1\./);
    expect(lines.join("\n")).not.toContain(local.token.split(".")[2]!);
    const claimed = await wait(browser.cookie);
    expect(claimed.status).toBe(200);
    expect(((await claimed.json()) as { state: string }).state).toBe("approved");
    expect(await pendingSignIns(ctx([]))).toEqual([]);
    await expect(dashboardCommand(ctx(["approve"]))).rejects.toThrow(/expects one code/);
    await expect(dashboardCommand(ctx(["approve", "not-a-code"]))).rejects.toThrow(/a sign-in code is 8 characters/);
  });

  it("approves from a viewer preset with an end, and refuses an owner preset", async () => {
    const { ask } = await serve("owner");
    const browser = await ask();
    const end = new Date(Date.now() + 3_600_000).toISOString();
    await expect(dashboardCommand(ctx(["approve", browser.code], { preset: "owner" }))).rejects.toThrow(
      /--preset must be one of dashboard, viewer/,
    );
    const result = await approveSignIn(ctx([]), browser.code, { preset: "viewer", expiresAt: end });
    expect(result).toMatchObject({ approved: true, preset: "viewer", expiresAt: end });
    await expect(dashboardCommand(ctx(["approve", "ABCD-EFGH"], { "expires-at": "soon" }))).rejects.toThrow(
      /--expires-at must be a date/,
    );
  });

  it("denies a browser, and says plainly when no browser waits with a code", async () => {
    const { ask, wait } = await serve("owner");
    const browser = await ask();
    expect(await dashboardCommand(ctx(["deny", browser.code], { json: true }))).toBe(0);
    expect(JSON.parse(lines[0]!)).toEqual({ denied: true });
    expect((await wait(browser.cookie)).status).toBe(401);
    expect(await dashboardCommand(ctx(["deny", browser.code]))).toBe(1);
    expect(await dashboardCommand(ctx(["approve", browser.code]))).toBe(1);
    expect(errors).toEqual([
      `no browser is waiting with ${browser.code}`,
      `no browser is waiting with ${browser.code} (three wrong codes void a waiting request)`,
    ]);
    lines.length = 0;
    expect(await dashboardCommand(ctx(["pending"]))).toBe(0);
    expect(lines).toEqual(["no browser is waiting to sign in"]);
  });

  it("a local credential without the owner's authority cannot approve", async () => {
    const { ask } = await serve("viewer");
    const browser = await ask();
    await expect(approveSignIn(ctx([]), browser.code)).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    await expect(pendingSignIns(ctx([]))).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
  });

  it("says plainly when no daemon serves the dashboard", async () => {
    await expect(pendingSignIns(ctx([]))).rejects.toThrow(/no daemon in this workspace was started/);
  });
});
