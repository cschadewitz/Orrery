/**
 * #2017: `orrery dashboard status` reads `dashboard.status`, and `orrery dashboard sessions
 * [revoke <id>]` lists and revokes browser sessions, against a real daemon in-process on
 * 127.0.0.1 under the workspace's local client credential. Synthetic data only.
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
import { dashboardCommand, dashboardSessions, dashboardStatus } from "../src/commands/dashboard.js";
import type { CommandContext } from "../src/commands/index.js";
import { writeDashboardStatus } from "../src/dashboard.js";

const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};

describe("orrery dashboard sessions", () => {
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
    dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-2017-"));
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
    const viewer = await auth.credentials.issue({ principal: "phone", preset: "viewer" });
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
    const signIn = async () => {
      const res = await fetch(`${daemon!.url}/dashboard/api/session`, {
        method: "POST",
        headers: {
          origin: daemon!.url,
          "x-orrery-dashboard": "1",
          "content-type": "application/json",
          "sec-fetch-site": "same-origin",
        },
        body: JSON.stringify({ credential: viewer.token }),
      });
      expect(res.status).toBe(200);
      return res.headers.get("set-cookie")!.split(";")[0]!;
    };
    return { local, viewer, signIn };
  }

  it("lists sessions by public id, revokes one, and prints no cookie or token", async () => {
    const { local, viewer, signIn } = await serve("owner");
    const cookie = await signIn();
    const rows = await dashboardSessions(ctx([]));
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ principal: "phone", credentialId: viewer.credential.id, listener: "main" });

    expect(await dashboardCommand(ctx(["sessions"]))).toBe(0);
    expect(await dashboardCommand(ctx(["sessions"], { json: true }))).toBe(0);
    expect(lines[0]).toMatch(
      new RegExp(`^${rows[0]!.id} phone credential=${viewer.credential.id} listener=main from=127\\.0\\.0\\.1 `),
    );
    const printed = lines.join("\n");
    expect(printed).not.toContain(cookie.split("=")[1]!);
    for (const token of [local.token, viewer.token]) expect(printed).not.toContain(token.split(".")[2]!);

    lines.length = 0;
    expect(await dashboardCommand(ctx(["sessions", "revoke", rows[0]!.id]))).toBe(0);
    expect(lines).toEqual([
      `revoked ${rows[0]!.id}; its credential still signs in (revoke that with 'orrery auth revoke')`,
    ]);
    expect(await dashboardSessions(ctx([]))).toEqual([]);
    // Again: nothing is open by that id, said on stderr with a failing exit.
    expect(await dashboardCommand(ctx(["sessions", "revoke", rows[0]!.id]))).toBe(1);
    expect(errors).toEqual([`no open browser session is ${rows[0]!.id}`]);
    // A cookie value is never taken for an id; nothing is sent for one.
    await expect(dashboardCommand(ctx(["sessions", "revoke", cookie.split("=")[1]!]))).rejects.toThrow(
      /a dashboard session id is ds_/,
    );
    await expect(dashboardCommand(ctx(["sessions", "nope"]))).rejects.toThrow(/expects nothing, or revoke <id>/);
  });

  it("status reads dashboard.status: listeners, role and the open session count", async () => {
    const { signIn } = await serve("owner");
    await signIn();
    const status = await dashboardStatus(ctx([]));
    expect(status).toMatchObject({
      on: true,
      role: "standalone",
      listeners: [{ listener: "main", url: `${daemon!.url}/dashboard/` }],
      sessions: { open: 1, max: 32 },
      members: [],
    });
    expect(await dashboardCommand(ctx(["status"]))).toBe(0);
    expect(lines).toContain("browser sessions: 1 of 32");
  });

  it("status says a restart is needed when dashboard.members changed since the daemon started (#2331)", async () => {
    await serve("owner");
    expect((await dashboardStatus(ctx([]))).restartNeeded).toBeUndefined();
    // A member added to the configuration while the daemon runs: it read the list at start.
    await writeFile(
      join(dir, "orrery.config.yaml"),
      [
        "version: 1",
        "workflows: []",
        "templates: []",
        "remotes:",
        "  - id: build-box",
        "    destination: ci@build-box.example",
        "dashboard:",
        "  members: [build-box]",
        "",
      ].join("\n"),
      "utf8",
    );
    const status = await dashboardStatus(ctx([]));
    expect(status).toMatchObject({ role: "standalone", members: [] });
    expect(status.restartNeeded).toEqual({ configured: ["build-box"], running: [] });
    expect(await dashboardCommand(ctx(["status"]))).toBe(0);
    expect(lines).toContain(
      "restart needed: dashboard.members lists build-box, but this daemon reads none; it reads the list when it starts, so restart 'orrery serve --dashboard' to apply it",
    );
  });

  it("a local credential without config.read cannot list, and status falls back to the role", async () => {
    await serve("viewer");
    await expect(dashboardSessions(ctx([]))).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    const status = await dashboardStatus(ctx([]));
    expect(status.sessions).toBeUndefined();
    expect(status.on).toBe(true);
  });

  it("says plainly when no daemon serves the dashboard", async () => {
    await expect(dashboardSessions(ctx([]))).rejects.toThrow(/no daemon in this workspace was started/);
  });
});
