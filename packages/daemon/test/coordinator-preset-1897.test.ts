/**
 * The `coordinator` preset and the coordinator enrollment purpose (#1897, C4.1; incubating flag
 * `coordinator`). The preset is read-only: no start, control or answer until the member can check
 * an approved action itself (#1898, #1899), and no configuration, standing-rule, secret, memory or
 * maintenance grant, and nothing a release from before it would read as more; the enrollment is its own
 * credential generation beside delegation's, proven to be exactly the preset, and revocable
 * without touching delegation (and the reverse).
 *
 * The remote is a real in-process daemon with token authentication. The ssh hop is a stand-in
 * tunnel: its stream is a loopback socket to that daemon, and the remote CLI's `auth issue|list|
 * revoke` act on the daemon's own credential store, as `orrery auth` there would. Synthetic
 * credentials only.
 */
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { isOrreryError, RemoteDaemonSpecSchema } from "@orrery/core";
import { OperatorDiscoverySchema, discoveredOperations } from "@orrery/protocol";
import type { RemoteResult, SshTunnel } from "@orrery/protocol/remote-access";
import {
  ControlModel,
  ReadModel,
  enrollmentFile,
  enrollRemote,
  pendingRevokeFile,
  readEnrollment,
  readPendingRevokes,
  remoteProfile,
  startDaemon,
  tokenFileName,
  unenrollRemote,
} from "@orrery/daemon";
import {
  availablePresetNames,
  CredentialStore,
  holds,
  OPERATIONS,
  OwnershipStore,
  orchestratorResolver,
  PERMISSIONS,
  PRESETS,
  type Permission,
} from "../src/auth/index.js";
import { COORDINATOR_ACTION_PERMISSIONS, COORDINATOR_READ_PERMISSIONS } from "../src/coordinator/gateway.js";
import { emptyFixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "coordinator-remote");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

/** The write grants the preset does not hold until the member enforces an approved action itself. */
const WRITES: readonly Permission[] = ["runs.start", "runs.control", "inputs.answer"];

/** What the preset must never hold: writes, configuration, standing rules, secrets, memory, maintenance and the rest. */
const NEVER: readonly Permission[] = [
  ...WRITES,
  "config.read",
  "config.write",
  "permissions.grant",
  "secrets.read",
  "secrets.use",
  "capabilities.use",
  "memory.read",
  "memory.write",
  "daemon.maintenance",
  "coordinator.use",
  "triggers.read",
  "triggers.manage",
  "host.telemetry.read",
  "plan.write",
  "claims.release",
  "agents.ping",
];

describe("the coordinator preset (#1897)", () => {
  it("reads runs, artifacts, workflows, plans and agents, and nothing else: no start, control or answer", () => {
    expect([...PRESETS.coordinator.permissions].sort()).toEqual(
      ["agents.read", "artifacts.read", "plan.read", "runs.read", "workflows.read"].sort(),
    );
    for (const p of NEVER) expect(PRESETS.coordinator.permissions as readonly string[]).not.toContain(p);
    expect(PRESETS.coordinator.scope).toEqual({ workflows: "*", runs: "all" });
    expect("secrets" in PRESETS.coordinator).toBe(false);
    expect("capabilities" in PRESETS.coordinator).toBe(false);
  });

  it("is exactly a coordinator's reads, and none of its action ceiling", () => {
    // But `ui.read` (#1974): views are designed only on the thread's own daemon, never routed to a
    // linked one, so the credential a linked daemon issues for the coordinator reads none there.
    expect([...PRESETS.coordinator.permissions].sort()).toEqual(
      COORDINATOR_READ_PERMISSIONS.filter((p) => p !== "ui.read").sort(),
    );
    for (const p of COORDINATOR_ACTION_PERMISSIONS)
      expect(PRESETS.coordinator.permissions as readonly string[]).not.toContain(p);
  });

  it("refuses every configuration, standing-rule, secret, memory and maintenance method", async () => {
    const store = new CredentialStore();
    const issued = await store.issue({ principal: "coordinator-ws", preset: "coordinator" });
    const current = store.current(issued.credential.id);
    if (!current.ok) throw new Error("not issued");
    for (const p of NEVER) expect(holds(current.principal, p)).toBe(false);
    const refused = Object.entries(OPERATIONS).filter(([, spec]) =>
      [spec.permission, ...(spec.additionalPermissions ?? [])].some((p) => p !== null && NEVER.includes(p)),
    );
    // Every config.*, secrets.*, memory.*, standing-rule and maintenance method is in that list...
    const names = refused.map(([name]) => name);
    for (const method of ["config.get", "config.set", "secrets.list", "memory.list", "memory.add"])
      expect(names).toContain(method);
    // ...and needs a grant the coordinator principal does not hold.
    for (const [, spec] of refused)
      expect(
        [spec.permission, ...(spec.additionalPermissions ?? [])].every(
          (p) => p === null || holds(current.principal, p),
        ),
      ).toBe(false);
  });

  it("is stored as permissions a release from before it already knows, and nothing beside them", async () => {
    const store = new CredentialStore();
    const issued = await store.issue({ principal: "coordinator-ws", preset: "coordinator" });
    const record = issued.credential as Record<string, unknown>;
    expect([...(record.permissions as string[])].sort()).toEqual([...PRESETS.coordinator.permissions].sort());
    for (const field of [
      "planPermissions",
      "memoryPermissions",
      "coordinatorPermissions",
      "triggerPermissions",
      "secrets",
      "capabilities",
      "disclosures",
      "feedbackSecrets",
    ])
      expect(record[field]).toBeUndefined();
    // Each name was a permission before the coordinator workstream's flagged grants.
    const flagged: readonly string[] = [
      "coordinator.use",
      "memory.read",
      "memory.write",
      "triggers.read",
      "triggers.manage",
    ];
    for (const p of record.permissions as string[]) {
      expect(PERMISSIONS as readonly string[]).toContain(p);
      expect(flagged).not.toContain(p);
    }
  });

  it("is offered only with the coordinator flag on", () => {
    expect(availablePresetNames()).toContain("coordinator");
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    expect(availablePresetNames()).toEqual(["owner", "operator", "viewer", "client"]);
  });
});

/** A remote daemon with token authentication, and an ssh stand-in that reaches it. */
async function remote() {
  const f = emptyFixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const workspaceId = randomUUID();
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity: { workspaceId, instanceId: randomUUID() },
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
    },
  });
  closers.push(() => daemon.close());
  const port = Number(new URL(daemon.url).port);
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  /**
   * How the remote's `auth issue` answers; by default as `orrery auth issue` there would, with
   * `--permission` naming exactly what to hold. A preset name issues that preset as it is; synthetic
   * `{ permissions }` issues exactly those under the coordinator preset's scope, whatever was asked
   * (a release that ignores `--permission`); `{ preset }` expands to `preset` but honours
   * `--permission` as this CLI does (an older release whose preset means more).
   */
  type IssueAs =
    "coordinator" | "client" | "operator" | "refuse" | { permissions: Permission[] } | { preset: Permission[] };
  let issueAs: (preset: string) => IssueAs = (preset) => (preset === "coordinator" ? "coordinator" : "client");
  const commands: string[][] = [];
  let reachable = true;
  const ok = (value: unknown): RemoteResult => ({ code: 0, stdout: JSON.stringify(value), serverLines: [] });
  const tunnel = () =>
    ({
      open: async () => {
        if (!reachable) throw new Error("connection refused");
        return "";
      },
      pinnedKeys: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureKeyFixtureKeyFixtureKeyFixtureKey0",
      connect: () => connect(port, "127.0.0.1"),
      exec: async (argv: readonly string[]): Promise<RemoteResult> => {
        commands.push([...argv]);
        const args = argv.slice(1);
        const after = (flag: string) => args[args.indexOf(flag) + 1];
        if (args[0] !== "auth") return { code: 2, stdout: "", serverLines: [] };
        if (args[1] === "issue") {
          const preset = after("--preset")!;
          const as = issueAs(preset);
          if (as === "refuse") return { code: 2, stdout: "", serverLines: ["--preset must be one of …"] };
          const workflows = args.flatMap((a, i) => (args[i - 1] === "--workflow-scope" ? [a] : []));
          const named = args.flatMap((a, i) => (args[i - 1] === "--permission" ? [a as Permission] : []));
          if (typeof as === "object")
            return ok(
              await credentials.issue({
                principal: args[2]!,
                permissions: "permissions" in as ? as.permissions : named.length ? named : as.preset,
                scope: { workflows: "*", runs: "all" },
                label: after("--label"),
                ...(args.includes("--expires-at") ? { expiresAt: new Date(after("--expires-at")!) } : {}),
              }),
            );
          const issued = await credentials.issue({
            principal: args[2]!,
            preset: as,
            label: after("--label"),
            ...(args.includes("--expires-at") ? { expiresAt: new Date(after("--expires-at")!) } : {}),
            ...(as === "coordinator" && named.length ? { permissions: named } : {}),
            ...(workflows.length ? { scope: { workflows, runs: "owned" as const } } : {}),
          });
          return ok(issued);
        }
        if (args[1] === "list") return ok(credentials.list());
        if (args[1] === "revoke") {
          const id = args[args.indexOf("--") + 1]!;
          return (await credentials.revoke(id)) ? ok({ id, revoked: true }) : { code: 2, stdout: "", serverLines: [] };
        }
        return { code: 2, stdout: "", serverLines: [] };
      },
      close: async () => undefined,
    }) as unknown as SshTunnel;
  return {
    workspaceId,
    credentials,
    call,
    tunnel,
    commands,
    issueAs: (fn: typeof issueAs) => (issueAs = fn),
    reachable: (value: boolean) => (reachable = value),
  };
}

/** This daemon's side: a config dir with the remote pinned, as an earlier enrollment left it. */
async function local() {
  const configDir = await mkdtemp(join(tmpdir(), "orrery-1897-"));
  closers.push(() => rm(configDir, { recursive: true, force: true }));
  const dir = join(configDir, "auth", "remotes");
  mkdirSync(dir, { recursive: true });
  const knownHostsFile = join(dir, "box.known_hosts");
  writeFileSync(
    knownHostsFile,
    "127.0.0.1 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureKeyFixtureKeyFixtureKeyFixtureKey0\n",
  );
  const spec = RemoteDaemonSpecSchema.parse({
    id: "box",
    name: "Box",
    destination: "me@127.0.0.1",
    remotePort: 6722,
  });
  return {
    configDir,
    dir,
    knownHostsFile,
    spec,
    profile: remoteProfile(spec),
    coordinatorFile: enrollmentFile(configDir, "box", "coordinator"),
    delegationFile: enrollmentFile(configDir, "box"),
    receiptsDir: join(configDir, ".orrery", "delegations"),
  };
}

/** A method each write grant guards, on the member's own API. */
const WRITE_METHODS = ["runs.admit", "runs.cancel", "inputs.answer"] as const;

const PRINCIPAL = "coordinator-0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b";

function enrollCoordinator(
  l: Awaited<ReturnType<typeof local>>,
  r: Awaited<ReturnType<typeof remote>>,
  options: { rotate?: boolean; warn?: (m: string) => void } = {},
) {
  return enrollRemote({
    remote: l.spec,
    profile: l.profile,
    knownHostsFile: l.knownHostsFile,
    file: l.coordinatorFile,
    purpose: "coordinator",
    workflows: [],
    receiptsDir: l.receiptsDir,
    // The link's owner (#1899): the principal enrolling it here.
    issue: { principal: PRINCIPAL, enrolledBy: "owner", ...(options.rotate ? { rotate: true } : {}) },
    tunnel: () => r.tunnel(),
    ...(options.warn ? { warn: options.warn } : {}),
  });
}

function unenrollCoordinator(l: Awaited<ReturnType<typeof local>>, r: Awaited<ReturnType<typeof remote>>) {
  return unenrollRemote({
    remote: l.spec,
    profile: l.profile,
    knownHostsFile: l.knownHostsFile,
    file: l.coordinatorFile,
    purpose: "coordinator",
    tunnel: () => r.tunnel(),
    warn: () => undefined,
  });
}

/**
 * A delegation enrollment of the same remote, as `orrery remote enroll box --issue` leaves it: a
 * client credential the remote issued under a delegation label, its own generation file and record.
 */
async function delegationEnrolled(l: Awaited<ReturnType<typeof local>>, r: Awaited<ReturnType<typeof remote>>) {
  const label = `orrery-delegation-box-${"a1".repeat(8)}`;
  const issued = await r.credentials.issue({
    principal: "delegate-ws",
    preset: "client",
    label,
    scope: { workflows: ["remote-task"], runs: "owned" },
  });
  const tokenFile = tokenFileName("box", issued.credential.id);
  writeFileSync(join(l.dir, tokenFile), `${issued.token}\n`, { mode: 0o600 });
  writeFileSync(
    l.delegationFile,
    JSON.stringify(
      {
        version: 1,
        profile: "box",
        route: {
          destination: "me@127.0.0.1",
          sshPort: null,
          jump: null,
          remotePort: 6722,
          serverCommand: null,
          serverConfig: null,
        },
        keys: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureKeyFixtureKeyFixtureKeyFixtureKey0",
        workspaceId: r.workspaceId,
        principalId: "delegate-ws",
        credentialId: issued.credential.id,
        enrolledAt: new Date().toISOString(),
        issued: true,
        tokenFile,
        label,
      },
      null,
      2,
    ),
  );
  expect(readEnrollment(l.delegationFile)?.credentialId).toBe(issued.credential.id);
  return { token: issued.token, id: issued.credential.id };
}

/** Every delegation file of the remote, by name, with its bytes. */
function delegationFiles(l: Awaited<ReturnType<typeof local>>): Record<string, string> {
  return Object.fromEntries(
    readdirSync(l.dir)
      .filter((n) => !n.includes(".coordinator.") && !n.endsWith(".known_hosts"))
      .map((n) => [n, readFileSync(join(l.dir, n), "utf8")]),
  );
}

const refusal = async (promise: Promise<unknown>) => {
  try {
    await promise;
  } catch (error) {
    if (isOrreryError(error)) return error;
    throw error;
  }
  throw new Error("expected a refusal");
};

describe("coordinator enrollment (#1897)", () => {
  it("has the remote issue a coordinator-preset credential, proven, in its own record and generation file", async () => {
    const r = await remote();
    const l = await local();
    const record = await enrollCoordinator(l, r);
    expect(record).toMatchObject({
      purpose: "coordinator",
      issued: true,
      principalId: PRINCIPAL,
      workspaceId: r.workspaceId,
      tokenFile: `box.coordinator.${record.credentialId}.token`,
    });
    expect(record.label).toMatch(/^orrery-coordinator-box-[0-9a-f]{16}$/);
    // The remote was asked for the coordinator preset, narrowed by name to its reads, and no workflow scope.
    const issue = r.commands.find((c) => c[1] === "auth" && c[2] === "issue")!;
    expect(issue).toEqual(expect.arrayContaining(["--preset", "coordinator", "--label", record.label!]));
    expect(issue).not.toContain("--workflow-scope");
    const named = issue.flatMap((a, i) => (issue[i - 1] === "--permission" ? [a] : []));
    expect(named.sort()).toEqual([...PRESETS.coordinator.permissions].sort());
    for (const p of WRITES) expect(issue).not.toContain(p);
    // Its own record and generation file, 0600; nothing of delegation's was written.
    expect(readEnrollment(l.coordinatorFile, "coordinator")).toEqual(record);
    const tokenPath = join(l.dir, record.tokenFile!);
    expect(statSync(tokenPath).mode & 0o777).toBe(0o600);
    expect(existsSync(l.delegationFile)).toBe(false);
    expect(existsSync(pendingRevokeFile(l.coordinatorFile))).toBe(false);
    // The remote reads it as exactly the preset: it reads runs, and refuses configuration, secrets and memory.
    const token = readFileSync(tokenPath, "utf8").trim();
    const discovery = OperatorDiscoverySchema.parse((await r.call(token, "operator.discover")).result);
    expect([...discovery.scope.permissions].sort()).toEqual([...PRESETS.coordinator.permissions].sort());
    expect(discoveredOperations(discovery)).toContain("runs.list");
    for (const method of [
      "config.get",
      "config.set",
      "secrets.list",
      "memory.list",
      "daemon.maintenance",
      ...WRITE_METHODS,
    ])
      expect(discoveredOperations(discovery)).not.toContain(method);
    expect((await r.call(token, "runs.list")).ok).toBe(true);
    for (const method of ["config.get", "secrets.list", "memory.list", ...WRITE_METHODS]) {
      const answer = await r.call(token, method);
      expect(answer.ok).toBe(false);
    }
  });

  it("asks for nothing with the coordinator flag off", async () => {
    const r = await remote();
    const l = await local();
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    const error = await refusal(enrollCoordinator(l, r));
    expect(error.code).toBe("DELEGATION_REFUSED");
    expect(r.commands).toEqual([]);
    expect(readdirSync(l.dir)).toEqual(["box.known_hosts"]);
  });

  it("refuses, and has the remote revoke, a credential the remote reads as broader than the preset", async () => {
    const r = await remote();
    const l = await local();
    // A remote whose `coordinator` means more (an operator credential): never saved, and revoked.
    r.issueAs(() => "operator");
    const error = await refusal(enrollCoordinator(l, r));
    expect(error.code).toBe("DELEGATION_REFUSED");
    expect(error.message).toMatch(/is read-only until/);
    expect(existsSync(l.coordinatorFile)).toBe(false);
    expect(readdirSync(l.dir).filter((n) => n.endsWith(".token"))).toEqual([]);
    const listed = r.credentials.list();
    expect(listed).toHaveLength(1);
    expect(listed[0]!.revokedAt).toBeDefined();
    expect(readPendingRevokes(l.coordinatorFile)).toEqual([]);
  });

  it("refuses a credential the remote reads with a non-write grant beyond the preset", async () => {
    const r = await remote();
    const l = await local();
    r.issueAs(() => ({ permissions: [...PRESETS.coordinator.permissions, "config.read"] }));
    const error = await refusal(enrollCoordinator(l, r));
    expect(error.message).toMatch(/config\.read.*not the coordinator preset/);
    expect(existsSync(l.coordinatorFile)).toBe(false);
    expect(r.credentials.list()[0]!.revokedAt).toBeDefined();
  });

  it("refuses a remote whose release has no coordinator preset, keeping its label journaled", async () => {
    const r = await remote();
    const l = await local();
    r.issueAs(() => "refuse");
    const error = await refusal(enrollCoordinator(l, r));
    expect(error.message).toMatch(/coordinator preset/);
    expect(existsSync(l.coordinatorFile)).toBe(false);
    // The answer was a refusal, so nothing holds the label; it stays listed, never assumed gone.
    const pending = readPendingRevokes(l.coordinatorFile);
    expect(pending).toHaveLength(1);
    expect(pending[0]!.label).toMatch(/^orrery-coordinator-box-/);
    expect(pending[0]!.unresolved).toBeDefined();
  });

  it("is never read as a delegation enrollment, nor the reverse", async () => {
    const r = await remote();
    const l = await local();
    await delegationEnrolled(l, r);
    await enrollCoordinator(l, r);
    expect(() => readEnrollment(l.coordinatorFile)).toThrow(/coordinator enrollment, not a delegation one/);
    expect(() => readEnrollment(l.delegationFile, "coordinator")).toThrow(
      /delegation enrollment, not a coordinator one/,
    );
  });

  it("rotates and unenrolls without touching delegation: delegation's credential keeps working", async () => {
    const r = await remote();
    const l = await local();
    const delegation = await delegationEnrolled(l, r);
    const before = delegationFiles(l);

    const first = await enrollCoordinator(l, r);
    const second = await enrollCoordinator(l, r, { rotate: true });
    expect(second.credentialId).not.toBe(first.credentialId);
    expect(r.credentials.list().find((c) => c.id === first.credentialId)?.revokedAt).toBeDefined();
    expect(existsSync(join(l.dir, first.tokenFile!))).toBe(false);
    expect(delegationFiles(l)).toEqual(before);

    const result = await unenrollCoordinator(l, r);
    expect(result.removed?.credentialId).toBe(second.credentialId);
    expect(result.pending).toEqual([]);
    expect(existsSync(l.coordinatorFile)).toBe(false);
    expect(existsSync(join(l.dir, second.tokenFile!))).toBe(false);
    expect(r.credentials.list().find((c) => c.id === second.credentialId)?.revokedAt).toBeDefined();

    // Delegation: the same files, byte for byte, and a credential the remote still accepts.
    expect(delegationFiles(l)).toEqual(before);
    expect(r.credentials.list().find((c) => c.id === delegation.id)?.revokedAt).toBeUndefined();
    expect((await r.call(delegation.token, "runs.list")).ok).toBe(true);
  });

  it("keeps the coordinator working when delegation's credential is revoked", async () => {
    const r = await remote();
    const l = await local();
    const delegation = await delegationEnrolled(l, r);
    const record = await enrollCoordinator(l, r);
    await r.credentials.revoke(delegation.id);
    expect((await r.call(delegation.token, "runs.list")).ok).toBe(false);
    const token = readFileSync(join(l.dir, record.tokenFile!), "utf8").trim();
    expect((await r.call(token, "runs.list")).ok).toBe(true);
    expect(readEnrollment(l.coordinatorFile, "coordinator")).toEqual(record);
    // And a re-enrollment reuses it as it is, proven again.
    const again = await enrollCoordinator(l, r);
    expect(again.credentialId).toBe(record.credentialId);
  });

  it("stops using the credential at once when the remote is unreachable, and revokes it once it is back", async () => {
    const r = await remote();
    const l = await local();
    const record = await enrollCoordinator(l, r);
    r.reachable(false);
    const offline = await unenrollCoordinator(l, r);
    expect(offline.removed?.credentialId).toBe(record.credentialId);
    expect(existsSync(l.coordinatorFile)).toBe(false);
    expect(offline.pending.map((p) => p.credentialId)).toEqual([record.credentialId]);
    expect(offline.pending[0]!.unresolved).toMatch(/ssh to the remote failed/);
    expect(r.credentials.list()[0]!.revokedAt).toBeUndefined();

    r.reachable(true);
    const settled = await unenrollCoordinator(l, r);
    expect(settled.removed).toBeUndefined();
    expect(settled.pending).toEqual([]);
    expect(r.credentials.list()[0]!.revokedAt).toBeDefined();
    expect(readdirSync(l.dir)).toEqual(["box.known_hosts"]);
  });
});

/**
 * A coordinator enrollment as a build that issued write grants would have left it: a credential
 * the remote holds with the reads and `runs.start`, `runs.control` and `inputs.answer`, in this
 * purpose's own record and generation file.
 */
async function writeCredentialEnrolled(l: Awaited<ReturnType<typeof local>>, r: Awaited<ReturnType<typeof remote>>) {
  const label = `orrery-coordinator-box-${"b2".repeat(8)}`;
  const issued = await r.credentials.issue({
    principal: PRINCIPAL,
    permissions: [...PRESETS.coordinator.permissions, ...WRITES],
    scope: { workflows: "*", runs: "all" },
    label,
  });
  const tokenFile = tokenFileName("box", issued.credential.id, "coordinator");
  writeFileSync(join(l.dir, tokenFile), `${issued.token}\n`, { mode: 0o600 });
  writeFileSync(
    l.coordinatorFile,
    JSON.stringify({
      version: 1,
      profile: "box",
      route: {
        destination: "me@127.0.0.1",
        sshPort: null,
        jump: null,
        remotePort: 6722,
        serverCommand: null,
        serverConfig: null,
      },
      keys: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureKeyFixtureKeyFixtureKeyFixtureKey0",
      workspaceId: r.workspaceId,
      principalId: PRINCIPAL,
      credentialId: issued.credential.id,
      enrolledAt: new Date().toISOString(),
      issued: true,
      tokenFile,
      label,
      purpose: "coordinator",
    }),
  );
  expect(readEnrollment(l.coordinatorFile, "coordinator")?.credentialId).toBe(issued.credential.id);
  return { token: issued.token, id: issued.credential.id };
}

describe("a coordinator credential is read-only until the member enforces an approved action (#1897 review)", () => {
  it("guards each write grant with a method the member refuses the credential", () => {
    expect(WRITE_METHODS.map((m) => OPERATIONS[m]!.permission)).toEqual(WRITES);
  });

  it.each<[string, Permission[]]>([
    ["the old write set", [...PRESETS.coordinator.permissions, ...WRITES]],
    ...WRITES.map((p): [string, Permission[]] => [`the reads and ${p}`, [...PRESETS.coordinator.permissions, p]]),
  ])("refuses, and has the remote revoke, a credential an older member issues with %s", async (_, permissions) => {
    const r = await remote();
    const l = await local();
    // Synthetic grants: a member that ignores `--permission` and issues writes under the preset.
    r.issueAs(() => ({ permissions: [...permissions] }));
    const error = await refusal(enrollCoordinator(l, r));
    expect(error.code).toBe("DELEGATION_REFUSED");
    expect(error.message).toMatch(/is read-only until the remote can check an approved action itself/);
    for (const p of permissions.filter((p) => WRITES.includes(p))) expect(error.message).toContain(p);
    // Never saved, and the member no longer accepts it.
    expect(existsSync(l.coordinatorFile)).toBe(false);
    expect(readdirSync(l.dir).filter((n) => n.endsWith(".token"))).toEqual([]);
    const listed = r.credentials.list();
    expect(listed).toHaveLength(1);
    expect(listed[0]!.revokedAt).toBeDefined();
    expect(readPendingRevokes(l.coordinatorFile)).toEqual([]);
  });

  it("has an older member whose coordinator preset holds writes issue only the reads, which its own API enforces", async () => {
    const r = await remote();
    const l = await local();
    // That member's `--preset coordinator` alone would mean the writes too; `--permission` narrows it.
    r.issueAs(() => ({ preset: [...PRESETS.coordinator.permissions, ...WRITES] }));
    const record = await enrollCoordinator(l, r);
    const token = readFileSync(join(l.dir, record.tokenFile!), "utf8").trim();
    const held = r.credentials.list().find((c) => c.id === record.credentialId)!;
    expect([...held.permissions].sort()).toEqual([...PRESETS.coordinator.permissions].sort());
    // The member's own API, not a promise on this side, refuses every write.
    for (const method of WRITE_METHODS) {
      const answer = await r.call(token, method, {});
      expect(answer.ok).toBe(false);
      expect(answer.error?.code).toMatch(/^AUTH_/);
    }
    expect((await r.call(token, "runs.list")).ok).toBe(true);
  });

  it("does not reuse a write credential an earlier enrollment saved: it issues a read-only one and revokes the old", async () => {
    const r = await remote();
    const l = await local();
    const old = await writeCredentialEnrolled(l, r);
    const warnings: string[] = [];
    const record = await enrollCoordinator(l, r, { warn: (m) => warnings.push(m) });
    expect(record.credentialId).not.toBe(old.id);
    // Not reused at all (#1898): a coordinator credential with no recorded expiry is always replaced.
    expect(warnings.join("\n")).toMatch(/has no recorded expiry; issuing a new one/);
    expect(r.credentials.list().find((c) => c.id === old.id)?.revokedAt).toBeDefined();
    expect((await r.call(old.token, "runs.list")).ok).toBe(false);
    const held = r.credentials.list().find((c) => c.id === record.credentialId)!;
    expect([...held.permissions].sort()).toEqual([...PRESETS.coordinator.permissions].sort());
  });
});
