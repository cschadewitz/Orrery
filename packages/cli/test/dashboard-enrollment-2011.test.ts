/**
 * `orrery remote enroll <id> --dashboard` (#2011), end to end: two real `orrery serve` processes
 * and a throwaway loopback sshd, as in delegation-883. The hub enrolls the member twice, once for
 * delegation and once for the dashboard, each with a credential the member's own CLI issues over
 * the pinned ssh; the two are then revoked, renewed and used independently.
 *
 * Skipped where sshd is not installed (CI has it). What needs no ssh is covered without it in
 * `packages/daemon/test/enrollment-purposes-2011.test.ts`.
 *
 * Needs `pnpm run build` (it runs the compiled CLI); CI builds before it tests.
 */
import { spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { RemoteDaemonSpecSchema } from "@orrery/core";
import { helloOffer } from "@orrery/protocol";
import {
  enrolledLink,
  linkTunnel,
  OPERATIONS,
  PRESETS,
  RemoteDaemonClient,
  remoteProfile,
  verifyLinkedDaemon,
  type EnrollmentPurpose,
} from "@orrery/daemon";
import {
  CLI_ENTRY,
  loopbackSshd,
  startTestDaemon,
  type LoopbackSshd,
  type TestDaemon,
} from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const FLAG = "daemon-dashboard";
const DAY = 24 * 60 * 60 * 1000;
const dirs: string[] = [];

afterAll(async () => {
  for (const dir of dirs) await rm(dir, { recursive: true, force: true });
});

async function call(daemon: TestDaemon, method: string, params: unknown): Promise<Record<string, unknown>> {
  const answer = await daemon.call(method, params);
  if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as Record<string, unknown>;
}

async function until<T>(what: string, read: () => Promise<T | undefined>, ms = 60_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    // A read that races a write to the run's log is refused with RUN_STATE; read again.
    const value = await read().catch((error: unknown) => {
      if (String(error).includes("RUN_STATE")) return undefined;
      throw error;
    });
    if (value !== undefined) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 200));
  }
}

/** Start a run, sending the same admission again while the admission catalog is busy (#1018). */
async function admit(daemon: TestDaemon, workflowId: string, vars: Record<string, unknown>): Promise<string> {
  const params = { workflowId, vars, idempotencyKey: randomUUID() };
  for (let attempt = 1; ; attempt++) {
    const answer = await daemon.call("runs.admit", params);
    if (!answer.ok && answer.error.code === "STORE_LOCK_TIMEOUT" && attempt < 20) {
      await new Promise((r) => setTimeout(r, 100 * attempt));
      continue;
    }
    if (!answer.ok) throw new Error(`runs.admit: ${answer.error.code}: ${answer.error.message}`);
    return (answer.result as { runId: string }).runId;
  }
}

type Run = { status: string; error?: { code?: string; message?: string } };
const finished = (daemon: TestDaemon, runId: string) =>
  until(`run ${runId} to finish`, async () => {
    const { run } = (await call(daemon, "runs.get", { runId })) as unknown as { run: Run };
    return ["succeeded", "failed", "cancelled"].includes(run.status) ? run : undefined;
  });

type Record_ = {
  credentialId: string;
  principalId: string;
  workspaceId: string;
  tokenFile: string;
  label: string;
  issued?: boolean;
  purpose?: string;
  expiresAt?: string;
};
type RemoteCredential = {
  id: string;
  principal: string;
  label?: string;
  revokedAt?: string;
  expiresAt?: string;
  permissions: string[];
  scope: { workflows: string[] | "*"; runs: string };
};

describe("enrolling a member for the dashboard over SSH (#2011)", () => {
  let sshd: LoopbackSshd | undefined;
  let member: TestDaemon;
  let hub: TestDaemon;
  let memberSpec: Record<string, unknown>;

  beforeAll(async () => {
    const bin = await mkdtemp(join(tmpdir(), "orrery-2011-bin-"));
    dirs.push(bin);
    // The fixture key runs what the client asked for, as a login shell would: the member's CLI.
    const shell = join(bin, "shell");
    writeFileSync(
      shell,
      '#!/bin/sh\n[ -n "$SSH_ORIGINAL_COMMAND" ] || exit 0\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"\n',
      { mode: 0o755 },
    );
    const node = `'${process.execPath}' '${CLI_ENTRY}'`;
    // The member's CLI with the incubating flag on, as its daemon runs.
    writeFileSync(join(bin, "orrery"), `#!/bin/sh\nORRERY_INCUBATING=${FLAG} exec ${node} "$@"\n`, { mode: 0o755 });
    // The same CLI without the flag.
    writeFileSync(join(bin, "orrery-noflag"), `#!/bin/sh\nunset ORRERY_INCUBATING\nexec ${node} "$@"\n`, {
      mode: 0o755,
    });
    // A release from before the dashboard preset: it refuses the name as that release does, and
    // is the current CLI for everything else.
    writeFileSync(
      join(bin, "orrery-old"),
      `#!/bin/sh\nfor word in "$@"; do\n  if [ "$word" = dashboard ]; then\n    echo "error [CONFIG_INVALID]: --preset must be one of owner, operator, viewer, client" >&2\n    exit 1\n  fi\ndone\nexec ${node} "$@"\n`,
      { mode: 0o755 },
    );
    sshd = await loopbackSshd({ forcedCommand: shell });
    if (!sshd) return;

    const wf = await mkdtemp(join(tmpdir(), "orrery-2011-wf-"));
    dirs.push(wf);
    writeFileSync(
      join(wf, "remote-auto.yaml"),
      `
id: remote-auto
name: remote auto
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { id: scripted }
    prompt: "{{ vars.prompt }}"
    produces:
      - { kind: report, name: report, path: "out/report.md" }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
`,
    );
    writeFileSync(
      join(wf, "delegate-auto.yaml"),
      `
id: delegate-auto
name: delegate-auto
start: s
nodes:
  s: { type: start }
  hand:
    type: agent
    agent: { id: remote-auto }
    prompt: "Summarize the weather for {{ vars.city }}"
    produces:
      - { kind: report, name: report, path: "delegated/report.md" }
  done: { type: end }
edges:
  - { from: s, to: hand }
  - { from: hand, to: done }
`,
    );
    const playbook = { kinds: { report: [{ data: { status: "done" }, body: "Remote report for: {prompt}" }] } };
    member = await startTestDaemon({
      name: "member",
      env: { ORRERY_INCUBATING: FLAG },
      config: JSON.stringify({
        version: 1,
        workflows: [join(wf, "remote-auto.yaml")],
        templates: [],
        agents: [
          {
            id: "scripted",
            command: process.execPath,
            args: [SCRIPTED],
            env: { ORRERY_PLAYBOOK_JSON: JSON.stringify(playbook) },
            permissions: { default: "allow" },
          },
        ],
      }),
    });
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
      env: { ORRERY_INCUBATING: FLAG },
      config: JSON.stringify({
        version: 1,
        workflows: [join(wf, "delegate-auto.yaml")],
        templates: [],
        remotes: [
          memberSpec,
          { ...memberSpec, id: "old-box", name: "Old box", serverCommand: join(bin, "orrery-old") },
          { ...memberSpec, id: "noflag-box", name: "No flag box", serverCommand: join(bin, "orrery-noflag") },
        ],
        agents: [{ id: "remote-auto", type: "orrery-daemon", profile: "member-box", workflow: "remote-auto" }],
      }),
    });
  }, 120_000);

  afterAll(async () => {
    await hub?.close();
    await member?.close();
    await sshd?.close();
  });

  /** The hub's CLI, with the incubating flag on unless `flag` is false. */
  const cli = (daemon: TestDaemon, args: string[], flag = true) => {
    const env: NodeJS.ProcessEnv = { ...process.env };
    if (flag) env.ORRERY_INCUBATING = FLAG;
    else delete env.ORRERY_INCUBATING;
    return spawnSync(process.execPath, [CLI_ENTRY, ...args], { cwd: daemon.dir, encoding: "utf8", env });
  };
  const remotesDir = () => join(hub.dir, "auth", "remotes");
  const files = () => (existsSync(remotesDir()) ? readdirSync(remotesDir()).sort() : []);
  const record = (name: string) => JSON.parse(readFileSync(join(remotesDir(), name), "utf8")) as Record_;
  const memberCredentials = () => {
    const out = cli(member, ["auth", "list", "--json"]);
    expect(out.status, out.stderr).toBe(0);
    return JSON.parse(out.stdout) as RemoteCredential[];
  };
  const onMember = (id: string) => memberCredentials().find((c) => c.id === id);
  const auditLength = async () =>
    (await readFile(join(member.dir, "auth", "audit.jsonl"), "utf8").catch(() => "")).length;
  const enroll = (id: string, ...flags: string[]) => {
    const out = cli(hub, ["remote", "enroll", id, "--json", ...flags]);
    expect(out.status, out.stderr).toBe(0);
    return JSON.parse(out.stdout) as Record_;
  };
  const delegates = async (city: string) =>
    expect(await finished(hub, await admit(hub, "delegate-auto", { city }))).toMatchObject({ status: "succeeded" });

  /**
   * Read the member through the hub's enrolled link for a purpose, as the hub's reader will:
   * the checks before any connection, ssh to the pinned host with the enrolled keys, and the
   * first exchange. For the dashboard, one dashboard read on the same connection.
   */
  async function readThrough(purpose: EnrollmentPurpose, id = "member-box") {
    const remote = RemoteDaemonSpecSchema.parse({ ...memberSpec, id });
    vi.stubEnv("ORRERY_INCUBATING", FLAG);
    try {
      const link = enrolledLink(hub.dir, remote, remoteProfile(remote), purpose);
      const tunnel = linkTunnel(link);
      await tunnel.open();
      const client = new RemoteDaemonClient({ connect: () => tunnel.connect(), token: link.token });
      try {
        return await client.onOneConnection(async (send) => {
          const proved = await verifyLinkedDaemon(send, link);
          const overview = purpose === "dashboard" ? await send("dashboard.overview", {}) : undefined;
          return { ...proved, overview };
        });
      } finally {
        client.close();
        await tunnel.close();
      }
    } finally {
      vi.unstubAllEnvs();
    }
  }

  it("is refused without the incubating flag, by name, before anything is read or sent", async (ctx) => {
    if (!sshd) return ctx.skip();
    const before = await auditLength();
    const out = cli(
      hub,
      ["remote", "enroll", "member-box", "--dashboard", "--host-key", sshd.hostKeyFingerprint],
      false,
    );
    expect(out.status).not.toBe(0);
    expect(out.stderr).toContain(`ORRERY_INCUBATING=${FLAG}`);
    expect(files()).toEqual([]);
    expect(await auditLength()).toBe(before);
  }, 60_000);

  it("verifies the host as delegation does: no key nobody vouched for", async (ctx) => {
    if (!sshd) return ctx.skip();
    const before = await auditLength();
    const blind = cli(hub, ["remote", "enroll", "member-box", "--dashboard"]);
    expect(blind.status).not.toBe(0);
    expect(blind.stderr).toContain("--host-key");
    const wrong = cli(hub, ["remote", "enroll", "member-box", "--dashboard", "--host-key", `SHA256:${"A".repeat(43)}`]);
    expect(wrong.status).not.toBe(0);
    expect(wrong.stderr).toContain("not a fingerprint you gave");
    expect(files()).toEqual([]);
    expect(memberCredentials().some((c) => c.label?.startsWith("orrery-dashboard-"))).toBe(false);
    expect(await auditLength()).toBe(before);
  }, 60_000);

  it("issues a separate, read-only, expiring credential beside the delegation one", async (ctx) => {
    if (!sshd) return ctx.skip();
    const delegation = enroll("member-box", "--host-key", sshd.hostKeyFingerprint);
    expect(delegation).toMatchObject({ issued: true, tokenFile: `member-box.${delegation.credentialId}.token` });
    await delegates("Oslo");
    const delegationRecord = readFileSync(join(remotesDir(), "member-box.json"), "utf8");
    const pins = readFileSync(join(remotesDir(), "member-box.known_hosts"), "utf8");

    // Already pinned: the hops are verified against the existing pins, with no fingerprint.
    const before = Date.now();
    const dashboard = enroll("member-box", "--dashboard");
    const hubWorkspace = ((await call(hub, "operator.discover", {})).target as { workspaceId: string }).workspaceId;
    const memberWorkspace = ((await call(member, "operator.discover", {})).target as { workspaceId: string })
      .workspaceId;
    expect(dashboard).toMatchObject({
      purpose: "dashboard",
      issued: true,
      workspaceId: memberWorkspace,
      tokenFile: `member-box.dashboard.${dashboard.credentialId}.token`,
      label: expect.stringMatching(/^orrery-dashboard-member-box-[0-9a-f]{16}$/),
    });
    expect(dashboard.principalId).toMatch(new RegExp(`^dashboard-(.+-)?${hubWorkspace}$`));
    expect(dashboard.credentialId).not.toBe(delegation.credentialId);
    const lifetime = Date.parse(dashboard.expiresAt!) - before;
    expect(lifetime).toBeGreaterThan(89 * DAY);
    expect(lifetime).toBeLessThan(91 * DAY);
    // Saved for this user alone, in its own generation file; the record names it by id only.
    const tokenFile = join(remotesDir(), dashboard.tokenFile);
    expect(statSync(tokenFile).mode & 0o777).toBe(0o600);
    const token = readFileSync(tokenFile, "utf8").trim();
    expect(token.split(".")[1]).toBe(dashboard.credentialId);
    expect(readFileSync(join(remotesDir(), "member-box.dashboard.json"), "utf8")).not.toContain(token.split(".")[2]);
    // Delegation's record and the shared pins are byte for byte what they were.
    expect(readFileSync(join(remotesDir(), "member-box.json"), "utf8")).toBe(delegationRecord);
    expect(readFileSync(join(remotesDir(), "member-box.known_hosts"), "utf8")).toBe(pins);

    // On the member: the dashboard preset and nothing else, expiring when the record says.
    expect(onMember(dashboard.credentialId)).toMatchObject({
      principal: dashboard.principalId,
      label: dashboard.label,
      permissions: [...PRESETS.dashboard.permissions],
      scope: { workflows: "*", runs: "all" },
      expiresAt: dashboard.expiresAt,
    });
    expect(onMember(dashboard.credentialId)?.revokedAt).toBeUndefined();

    // The hub's daemon reports it on the row: the credential's id and expiry, never the token.
    const listed = await call(hub, "remotes.list", {});
    const row = (listed.remotes as { id: string; purposes?: Record<string, unknown>; enrollment: unknown }[]).find(
      (r) => r.id === "member-box",
    )!;
    expect(row.purposes).toEqual({
      dashboard: {
        state: "enrolled",
        workspaceId: memberWorkspace,
        principalId: dashboard.principalId,
        credentialId: dashboard.credentialId,
        enrolledAt: expect.any(String),
        expiresAt: dashboard.expiresAt,
        routeCurrent: true,
      },
    });
    expect(row.enrollment).toMatchObject({ state: "enrolled", credentialId: delegation.credentialId });
    expect(JSON.stringify(listed)).not.toContain(token.split(".")[2]);

    // Enrolling again far from the expiry reuses it, and says so without printing it.
    const again = cli(hub, ["remote", "enroll", "member-box", "--dashboard"]);
    expect(again.status, again.stderr).toBe(0);
    expect(again.stdout).toContain(`read-only credential ${dashboard.credentialId}`);
    expect(again.stdout + again.stderr).not.toContain(token.split(".")[2]);
    expect(memberCredentials().filter((c) => c.label?.startsWith("orrery-dashboard-"))).toHaveLength(1);
  }, 180_000);

  it("used directly against the member, the dashboard credential reads and cannot change or configure anything", async (ctx) => {
    if (!sshd) return ctx.skip();
    const token = readFileSync(join(remotesDir(), record("member-box.dashboard.json").tokenFile), "utf8").trim();
    // It reads what it is for.
    expect((await member.call("dashboard.overview", {}, token)).ok).toBe(true);
    const discovery = await member.call("operator.discover", {}, token);
    if (!discovery.ok) throw new Error(discovery.error.message);
    const may = new Set(
      (discovery.result as { allOperations?: string[]; operations: string[] }).allOperations ??
        (discovery.result as { operations: string[] }).operations,
    );
    const mounted = new Set((await call(member, "hello", { client: "test", ...helloOffer() })).methods as string[]);
    const reads: ReadonlySet<string> = new Set(PRESETS.dashboard.permissions);
    let walked = 0;
    let refusedMounted = 0;
    for (const [method, operation] of Object.entries(OPERATIONS)) {
      const beyond =
        operation.audit !== undefined ||
        [operation.permission, ...(operation.additionalPermissions ?? [])].some((p) => p !== null && !reads.has(p));
      if (!beyond) continue;
      walked++;
      // The member does not list it as callable, and refuses it when called anyway.
      expect(may.has(method), method).toBe(false);
      const answer = await member.call(method, {}, token);
      expect(answer.ok, method).toBe(false);
      if (!answer.ok && mounted.has(method)) {
        expect(answer.error.code, method).toBe("AUTH_FORBIDDEN");
        refusedMounted++;
      }
    }
    // Every mutation, decision and configuration method there is, and the mounted ones by name.
    expect(walked).toBeGreaterThan(80);
    expect(refusedMounted).toBeGreaterThan(40);
    for (const method of ["runs.admit", "runs.cancel", "inputs.answer", "config.set", "config.get", "remotes.enroll"])
      expect(mounted.has(method) && !may.has(method), method).toBe(true);
    // The member is as it was: nothing was started there by any of that.
    await delegates("Bergen");
  }, 180_000);

  it("revoking the dashboard credential on the member leaves delegation working", async (ctx) => {
    if (!sshd) return ctx.skip();
    const dashboard = record("member-box.dashboard.json");
    await expect(readThrough("dashboard")).resolves.toMatchObject({
      discovery: { principalId: dashboard.principalId },
      overview: expect.anything(),
    });
    const revoked = cli(member, ["auth", "revoke", dashboard.credentialId]);
    expect(revoked.status, revoked.stderr).toBe(0);

    await expect(readThrough("dashboard")).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      details: { reason: "auth", purpose: "dashboard" },
    });
    await delegates("Tromso");

    // `--issue` replaces the revoked one; the delegation credential is not touched.
    const delegation = record("member-box.json");
    const replaced = enroll("member-box", "--dashboard", "--issue");
    expect(replaced.credentialId).not.toBe(dashboard.credentialId);
    expect(record("member-box.json")).toEqual(delegation);
    expect(files().filter((name) => name.endsWith(".pending-revoke"))).toEqual([]);
    expect(existsSync(join(remotesDir(), dashboard.tokenFile))).toBe(false);
    await expect(readThrough("dashboard")).resolves.toBeTruthy();
  }, 180_000);

  it("revoking the delegation credential on the member leaves the dashboard reading", async (ctx) => {
    if (!sshd) return ctx.skip();
    const delegation = record("member-box.json");
    const dashboard = record("member-box.dashboard.json");
    const revoked = cli(member, ["auth", "revoke", delegation.credentialId]);
    expect(revoked.status, revoked.stderr).toBe(0);

    expect(await finished(hub, await admit(hub, "delegate-auto", { city: "Nowhere" }))).toMatchObject({
      status: "failed",
      error: { code: "DELEGATION_REFUSED" },
    });
    await expect(readThrough("dashboard")).resolves.toMatchObject({ overview: expect.anything() });
    expect(onMember(dashboard.credentialId)?.revokedAt).toBeUndefined();

    // Delegation is enrolled again on its own, and the dashboard enrollment is what it was.
    const again = enroll("member-box", "--issue");
    expect(again.credentialId).not.toBe(delegation.credentialId);
    expect(record("member-box.dashboard.json")).toEqual(dashboard);
    await delegates("Bodo");
    await expect(readThrough("dashboard")).resolves.toBeTruthy();
  }, 240_000);

  it("renews before the expiry over the same path, revoking what it replaces", async (ctx) => {
    if (!sshd) return ctx.skip();
    const first = record("member-box.dashboard.json");
    const soon = new Date(Date.now() + 10 * DAY).toISOString();
    const dated = enroll("member-box", "--dashboard", "--expires-at", soon);
    expect(dated.credentialId).not.toBe(first.credentialId);
    expect(dated.expiresAt).toBe(soon);
    expect(onMember(dated.credentialId)?.expiresAt).toBe(soon);
    expect(onMember(first.credentialId)?.revokedAt).toBeTruthy();

    // Ten days from its expiry: a plain enrollment renews it for the full term.
    const renewed = enroll("member-box", "--dashboard");
    expect(renewed.credentialId).not.toBe(dated.credentialId);
    expect(Date.parse(renewed.expiresAt!) - Date.now()).toBeGreaterThan(89 * DAY);
    expect(onMember(dated.credentialId)?.revokedAt).toBeTruthy();
    // And then it is reused.
    expect(enroll("member-box", "--dashboard").credentialId).toBe(renewed.credentialId);

    // One live dashboard credential on the member, one generation file here, nothing pending.
    expect(memberCredentials().filter((c) => c.label?.startsWith("orrery-dashboard-") && !c.revokedAt)).toHaveLength(1);
    expect(files().filter((name) => name.includes(".dashboard."))).toEqual(
      [`member-box.dashboard.${renewed.credentialId}.token`, "member-box.dashboard.json"].sort(),
    );
    await expect(readThrough("dashboard")).resolves.toBeTruthy();
    await delegates("Vardo");
  }, 240_000);

  for (const [what, id, says] of [
    ["has no dashboard preset", "old-box", "has no `dashboard` preset"],
    ["runs its CLI without the flag", "noflag-box", `without the incubating '${FLAG}' flag`],
  ] as const)
    it(`fails with a clear refusal when the member ${what}, and saves nothing`, async (ctx) => {
      if (!sshd) return ctx.skip();
      const before = files();
      const credentials = memberCredentials().length;
      const out = cli(hub, ["remote", "enroll", id, "--dashboard", "--host-key", sshd.hostKeyFingerprint]);
      expect(out.status).not.toBe(0);
      expect(out.stderr).toContain(says);
      expect(out.stderr).toContain("Nothing was saved here");
      // No record, credential, journal entry, pin or lock for it; nothing issued on the member.
      expect(files()).toEqual(before);
      expect(files().some((name) => name.startsWith(`${id}.`))).toBe(false);
      expect(memberCredentials()).toHaveLength(credentials);
      // So the hub has no link to it, and sends it nothing.
      const audit = await auditLength();
      await expect(readThrough("dashboard", id)).rejects.toMatchObject({
        code: "DELEGATION_REFUSED",
        details: { reason: "not-enrolled", purpose: "dashboard" },
      });
      expect(await auditLength()).toBe(audit);
    }, 120_000);
});
