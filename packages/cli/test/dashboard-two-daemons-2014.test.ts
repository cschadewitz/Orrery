/**
 * #2014: the hub's acceptance matrix between real daemons. A hub and its members are each the
 * compiled CLI's `orrery serve` in its own process, with its own store, port and credentials
 * (`packages/testing/src/two-daemons.ts`); every member is reached through a throwaway loopback
 * sshd and enrolled with `orrery remote enroll <id> --dashboard`, the member's own CLI issuing the
 * read-only credential over the pinned ssh, as in dashboard-enrollment-2011.
 *
 * The hub serves the dashboard on loopback, and the matrix reads its fleet as a browser does: a
 * session signed in with the hub's owner credential, `dashboard.fleet` over `POST
 * /dashboard/api/rpc`, and an open `GET /dashboard/api/events` stream, which also makes the hub
 * poll its members at the watched interval. Each row waits for the hub to show the change within
 * the bound the hub's own constants give it (`hub.ts`), and fails if it does not:
 *
 * - a member is read at the watched interval (`HUB_WATCHED_POLL_MS`) and each read has
 *   `HUB_READ_DEADLINE_MS`, so a change the member makes is shown within their sum;
 * - after a failure it is read again on a backoff that doubles up to `HUB_BACKOFF_MAX_MS`, so a
 *   member that comes back is shown within that plus one read.
 *
 * Not here: a real tailnet or a second physical machine (the tailnet-bound link is
 * `remote-tailnet-binding-1229` with a stand-in resolver, not run between daemons yet), Windows or
 * macOS members, and the Fleet screen in a real browser.
 *
 * Skipped where sshd is not installed, unless `ORRERY_REQUIRE_SSHD=1` (the two-daemons CI job
 * sets it), which makes a missing sshd fail. Needs `pnpm run build`: it runs the compiled CLI.
 */
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { request, type IncomingMessage } from "node:http";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  DASHBOARD_EVENTS_PATH,
  DashboardFleetMemberSchema,
  type DashboardFleetMember,
  type DashboardMemberReason,
  type DashboardMemberState,
} from "@orrery/protocol";
import { HUB_BACKOFF_MAX_MS, HUB_READ_DEADLINE_MS, HUB_WATCHED_POLL_MS } from "@orrery/daemon";
import {
  CLI_ENTRY,
  loopbackSshd,
  startTestDaemon,
  type LoopbackSshd,
  type TestDaemon,
} from "@orrery/testing/two-daemons";

const FLAG = "daemon-dashboard";
/** A change a member makes is on the hub's fleet within one watched poll and one read. */
const CHANGE_BOUND_MS = HUB_WATCHED_POLL_MS + HUB_READ_DEADLINE_MS;
/** A member that comes back is on the fleet within the longest backoff and one read. */
const RETURN_BOUND_MS = HUB_BACKOFF_MAX_MS + HUB_READ_DEADLINE_MS;
const dirs: string[] = [];

afterAll(async () => {
  for (const dir of dirs) await rm(dir, { recursive: true, force: true });
});

/** A browser signed in to the hub's dashboard on loopback. */
class Browser {
  private cookie = "";
  private stream: IncomingMessage | undefined;
  /** Every event-stream frame received, across reconnects. */
  frames = "";

  constructor(private readonly hub: TestDaemon) {}

  private page(): Record<string, string> {
    return {
      origin: this.hub.url,
      "x-orrery-dashboard": "1",
      "content-type": "application/json",
      "sec-fetch-site": "same-origin",
      ...(this.cookie ? { cookie: this.cookie } : {}),
    };
  }

  private send(
    method: string,
    path: string,
    body?: string,
  ): Promise<{ status: number; headers: IncomingMessage["headers"]; text: string }> {
    return new Promise((resolve, reject) => {
      const req = request(new URL(path, this.hub.url), { method, headers: this.page(), agent: false }, (res) => {
        const chunks: Buffer[] = [];
        res.on("data", (c: Buffer) => chunks.push(c));
        res.on("end", () =>
          resolve({ status: res.statusCode ?? 0, headers: res.headers, text: Buffer.concat(chunks).toString("utf8") }),
        );
      });
      req.on("error", reject);
      req.end(body);
    });
  }

  /** Sign in with the hub's owner credential and open the event stream: the hub now polls at the watched interval. */
  async open(): Promise<void> {
    this.cookie = "";
    const signed = await this.send("POST", "/dashboard/api/session", JSON.stringify({ credential: this.hub.token }));
    expect(signed.status, signed.text).toBe(200);
    this.cookie = (signed.headers["set-cookie"]?.[0] ?? "").split(";")[0]!;
    this.stream = await new Promise<IncomingMessage>((resolve, reject) => {
      const req = request(
        new URL(DASHBOARD_EVENTS_PATH, this.hub.url),
        { headers: this.page(), agent: false },
        resolve,
      );
      req.on("error", reject);
      req.end();
    });
    expect(this.stream.statusCode).toBe(200);
    this.stream.setEncoding("utf8");
    this.stream.on("data", (chunk: string) => (this.frames += chunk));
    this.stream.on("error", () => undefined);
  }

  close(): void {
    this.stream?.destroy();
    this.stream = undefined;
  }

  /** The hub's fleet as the browser reads it. */
  async fleet(): Promise<DashboardFleetMember[]> {
    const reply = await this.send(
      "POST",
      "/dashboard/api/rpc",
      JSON.stringify({ kind: "request", id: 1, method: "dashboard.fleet", params: {} }),
    );
    const body = JSON.parse(reply.text) as { ok: boolean; result?: { data: { members: unknown[] } }; error?: unknown };
    if (!body.ok) throw new Error(`dashboard.fleet: ${JSON.stringify(body.error)}`);
    return body.result!.data.members.map((m) => DashboardFleetMemberSchema.parse(m));
  }

  /** The fleet invalidations the stream has carried. */
  fleetEvents(): number {
    return (this.frames.match(/"collection":"fleet"/g) ?? []).length;
  }
}

describe("a hub and its members, end to end (#2014)", () => {
  let sshd: LoopbackSshd | undefined;
  let bin: string;
  let member: TestDaemon;
  let older: TestDaemon;
  let hub: TestDaemon;
  let browser: Browser;
  let memberSpec: Record<string, unknown>;
  /** What each row measured, for the record in the pull request. */
  const took: Record<string, number> = {};

  const memberDaemon = (name: string, port?: number, flag = true) =>
    startTestDaemon({
      name,
      ...(port === undefined ? {} : { port }),
      ...(flag ? { env: { ORRERY_INCUBATING: FLAG } } : {}),
      config: JSON.stringify({ version: 1, workflows: [], templates: [] }),
    });

  beforeAll(async () => {
    bin = await mkdtemp(join(tmpdir(), "orrery-2014-bin-"));
    dirs.push(bin);
    // The fixture key runs what the client asked for, as a login shell would: the member's CLI.
    const shell = join(bin, "shell");
    writeFileSync(
      shell,
      '#!/bin/sh\n[ -n "$SSH_ORIGINAL_COMMAND" ] || exit 0\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"\n',
      { mode: 0o755 },
    );
    writeFileSync(
      join(bin, "orrery"),
      `#!/bin/sh\nORRERY_INCUBATING=${FLAG} exec '${process.execPath}' '${CLI_ENTRY}' "$@"\n`,
      {
        mode: 0o755,
      },
    );
    sshd = await loopbackSshd({ forcedCommand: shell });
    if (!sshd) return;
    member = await memberDaemon("member");
    // A member whose daemon serves no dashboard, as a release from before it does: its CLI still
    // issues the read-only credential, and the hub must say what it is, not count it as idle.
    older = await memberDaemon("older", undefined, false);
    memberSpec = {
      id: "member-box",
      name: "Member box",
      destination: `${userInfo().username}@127.0.0.1`,
      sshPort: sshd.port,
      identityFile: sshd.identity,
      remotePort: member.port,
      serverCommand: join(bin, "orrery"),
      serverConfig: join(member.dir, "orrery.config.yaml"),
    };
    hub = await startTestDaemon({
      name: "hub",
      args: ["--dashboard"],
      env: { ORRERY_INCUBATING: FLAG },
      config: JSON.stringify({
        version: 1,
        workflows: [],
        templates: [],
        remotes: [
          memberSpec,
          {
            ...memberSpec,
            id: "older-box",
            name: "Older box",
            remotePort: older.port,
            serverConfig: join(older.dir, "orrery.config.yaml"),
          },
        ],
        dashboard: { members: ["member-box", "older-box"] },
      }),
    });
    browser = new Browser(hub);
    await browser.open();
  }, 120_000);

  afterAll(async () => {
    browser?.close();
    await hub?.close();
    await member?.close();
    await older?.close();
    await sshd?.close();
    if (Object.keys(took).length) console.warn(`#2014 matrix, ms to show on the hub: ${JSON.stringify(took)}`);
  });

  const cli = (daemon: TestDaemon, args: string[]) =>
    spawnSync(process.execPath, [CLI_ENTRY, ...args], {
      cwd: daemon.dir,
      encoding: "utf8",
      env: { ...process.env, ORRERY_INCUBATING: FLAG },
    });
  const enroll = (id: string, ...flags: string[]) => {
    const out = cli(hub, ["remote", "enroll", id, "--dashboard", "--json", ...flags]);
    expect(out.status, out.stderr).toBe(0);
    return JSON.parse(out.stdout) as { credentialId: string; workspaceId: string; expiresAt?: string };
  };
  const memberOf = async (id: string) => (await browser.fleet()).find((m) => m.id === id)!;

  /** Wait until the fleet shows member `id` as `state` (and `reason`), within `bound`; answers how long it took. */
  async function shows(
    row: string,
    id: string,
    state: DashboardMemberState,
    reason: DashboardMemberReason | undefined,
    bound: number,
  ): Promise<DashboardFleetMember> {
    const began = Date.now();
    let last: DashboardFleetMember | undefined;
    while (Date.now() - began <= bound) {
      last = await memberOf(id);
      if (last.state === state && last.reason === reason) {
        took[row] = Date.now() - began;
        return last;
      }
      await new Promise((r) => setTimeout(r, 250));
    }
    throw new Error(
      `${row}: ${id} was not ${state}${reason ? `/${reason}` : ""} within ${bound} ms; last ${JSON.stringify(last)}`,
    );
  }

  it("shows each member as not enrolled before enrollment, and counts nothing for it", async (ctx) => {
    if (!sshd) return ctx.skip();
    for (const id of ["member-box", "older-box"]) {
      const row = await shows("before enrollment", id, "refused", "not-enrolled", CHANGE_BOUND_MS);
      expect(row.overview).toBeUndefined();
      expect(row.lastHeardAt).toBeUndefined();
    }
  }, 120_000);

  it("enrolls a member with `remote enroll --dashboard` over the pinned ssh, and its overview reaches the fleet", async (ctx) => {
    if (!sshd) return ctx.skip();
    const events = browser.fleetEvents();
    const record = enroll("member-box", "--host-key", sshd.hostKeyFingerprint);
    expect(record.workspaceId).toBe(
      ((await member.call("operator.discover", {})) as { result: { target: { workspaceId: string } } }).result.target
        .workspaceId,
    );
    const row = await shows("enrolled", "member-box", "current", undefined, CHANGE_BOUND_MS);
    expect(row).toMatchObject({ id: "member-box", name: "Member box", link: "ssh" });
    expect(row.overview?.data.daemon.release).toBeDefined();
    expect(row.lastHeardAt).toBeDefined();
    // The browser's stream was told the fleet moved; what moved it is read through the rpc route.
    await expect.poll(() => browser.fleetEvents(), { timeout: CHANGE_BOUND_MS }).toBeGreaterThan(events);
    // Nothing of the link leaks into the fleet: no host, port, credential id or token.
    const text = JSON.stringify(await browser.fleet());
    for (const secret of [record.credentialId, String(member.port), String(sshd.port), member.token])
      expect(text).not.toContain(secret);
  }, 180_000);

  it("says a member whose daemon serves no dashboard is unsupported, not idle", async (ctx) => {
    if (!sshd) return ctx.skip();
    enroll("older-box", "--host-key", sshd.hostKeyFingerprint);
    const row = await shows("one release behind", "older-box", "unsupported", "no-dashboard", CHANGE_BOUND_MS);
    expect(row.overview).toBeUndefined();
    // The other member is unaffected.
    expect((await memberOf("member-box")).state).toBe("current");
  }, 180_000);

  it("keeps a stopped member's last overview, marked stale, and shows it current again when it restarts", async (ctx) => {
    if (!sshd) return ctx.skip();
    const before = await memberOf("member-box");
    await member.stop();
    const stale = await shows("member stopped", "member-box", "stale", "unreachable", CHANGE_BOUND_MS);
    // The last answer is kept and says how old it is; it is never replaced by zeros.
    expect(stale.overview?.data).toEqual(before.overview?.data);
    expect(Date.parse(stale.lastHeardAt!)).toBeGreaterThanOrEqual(Date.parse(before.lastHeardAt!));
    await member.start();
    const back = await shows("member restarted", "member-box", "current", undefined, RETURN_BOUND_MS);
    expect(Date.parse(back.lastHeardAt!)).toBeGreaterThan(Date.parse(stale.lastHeardAt!));
  }, 240_000);

  it("drops a member whose credential is revoked there, and reads it again once the credential is renewed", async (ctx) => {
    if (!sshd) return ctx.skip();
    const record = JSON.parse(readFileSync(join(hub.dir, "auth", "remotes", "member-box.dashboard.json"), "utf8")) as {
      credentialId: string;
    };
    const revoked = cli(member, ["auth", "revoke", record.credentialId]);
    expect(revoked.status, revoked.stderr).toBe(0);
    const row = await shows("credential revoked", "member-box", "refused", "credential-refused", CHANGE_BOUND_MS);
    // What only a person can fix drops what was held.
    expect(row.overview).toBeUndefined();
    expect(row.lastHeardAt).toBeUndefined();
    // Renewed: a new credential, issued over the same pinned ssh.
    const renewed = enroll("member-box", "--issue");
    expect(renewed.credentialId).not.toBe(record.credentialId);
    await shows("credential renewed after revocation", "member-box", "current", undefined, RETURN_BOUND_MS);
  }, 240_000);

  it("refuses a member whose credential expired, before connecting, and reads it again once renewed", async (ctx) => {
    if (!sshd) return ctx.skip();
    const soon = new Date(Date.now() + 20_000).toISOString();
    const brief = enroll("member-box", "--issue", "--expires-at", soon);
    expect(brief.expiresAt).toBe(soon);
    await shows("short credential read", "member-box", "current", undefined, RETURN_BOUND_MS);
    await new Promise((r) => setTimeout(r, Math.max(0, Date.parse(soon) - Date.now())));
    const row = await shows("credential expired", "member-box", "refused", "expired", CHANGE_BOUND_MS);
    expect(row.overview).toBeUndefined();
    // Enrolling again near the expiry issues a new credential and revokes the old one there.
    const renewed = enroll("member-box");
    expect(renewed.credentialId).not.toBe(brief.credentialId);
    await shows("credential renewed after expiry", "member-box", "current", undefined, RETURN_BOUND_MS);
  }, 240_000);

  it("starts every member at not read yet after a hub restart, then reads them again", async (ctx) => {
    if (!sshd) return ctx.skip();
    browser.close();
    await hub.stop();
    await hub.start();
    await browser.open();
    // Nothing was kept on disk: the first answer after the restart is never "current" from memory.
    const first = await memberOf("member-box");
    expect(["never", "current"]).toContain(first.state);
    if (first.state === "never") expect(first.reason).toBe("not-read-yet");
    await shows("hub restarted", "member-box", "current", undefined, CHANGE_BOUND_MS);
    await shows("hub restarted (older)", "older-box", "unsupported", "no-dashboard", CHANGE_BOUND_MS);
  }, 180_000);

  it("refuses a member whose store was replaced behind the same port, without sending it the credential", async (ctx) => {
    if (!sshd) return ctx.skip();
    const record = JSON.parse(readFileSync(join(hub.dir, "auth", "remotes", "member-box.dashboard.json"), "utf8")) as {
      credentialId: string;
    };
    await member.stop();
    // Another workspace, a fresh store of its own, answering on the port the hub enrolled.
    const replacement = await memberDaemon("replacement", member.port);
    try {
      const row = await shows("store replaced", "member-box", "identity-changed", "workspace-changed", RETURN_BOUND_MS);
      expect(row.overview).toBeUndefined();
      // The credential never reached the impostor: it holds no audit record naming it.
      const audit = await readFile(join(replacement.dir, "auth", "audit.jsonl"), "utf8").catch(() => "");
      expect(audit).not.toContain(`"credentialId":"${record.credentialId}"`);
      const token = readFileSync(
        join(hub.dir, "auth", "remotes", `member-box.dashboard.${record.credentialId}.token`),
        "utf8",
      )
        .trim()
        .split(".")[2]!;
      expect(audit).not.toContain(token);
    } finally {
      await replacement.close();
    }
    // The enrolled member comes back on its port and is read again.
    await member.start();
    await shows("enrolled store back", "member-box", "current", undefined, RETURN_BOUND_MS);
    expect(existsSync(join(member.dir, ".orrery"))).toBe(true);
  }, 240_000);
});
