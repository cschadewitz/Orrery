/**
 * Enrollment purposes (#2011, protocol 2.95): a remote is enrolled once per purpose, each with
 * its own credential on the remote, its own record and generation file, and its own pending-revoke
 * journal. `dashboard` is a hub's read-only credential on a member.
 *
 * The member here is scripted in this process: a real `CredentialStore` behind a stand-in for its
 * `orrery auth` CLI and for its daemon's workspace proof, `hello` and `operator.discover`, reached through the
 * enrolling tunnel's test seam. So every refusal can be made on cue, and each test can say what
 * the member was sent. The same enrollment over a real sshd, against real `orrery serve`
 * processes and the real CLI, is `packages/cli/test/dashboard-enrollment-2011.test.ts`.
 */
import { spawnSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  linkSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { createServer, type Server } from "node:http";
import { connect, type AddressInfo } from "node:net";
import { hostname, tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import { AgentSpecSchema, RemoteDaemonSpecSchema, type OrreryConfig, type RemoteDaemonSpec } from "@orrery/core";
import { LocalHost } from "@orrery/agents";
import {
  LINK_PROOF_PATH,
  PROTOCOL_VERSION,
  REMOTE_ENROLLMENT_PURPOSES,
  RemotesEnrollParamsSchema,
  RemotesListResultSchema,
} from "@orrery/protocol";
import { pinState, tunnelKeyIdentity, TunnelRefusal, type SshTunnel } from "@orrery/protocol/remote-access";
import {
  delegatingSessionFactory,
  DELEGATION_METHODS,
  enrolledLink,
  enrollmentFile,
  enrollRemote,
  issuingPrincipal,
  purposeEnrollmentFile,
  PURPOSES,
  readEnrollment,
  readPendingRevokes,
  RemoteDaemonClient,
  type RemoteChange,
  remoteProfile,
  remotesModel,
  verifyLinkedDaemon,
  withLinkedDaemon,
  type EnrollmentPurpose,
  type EnrollOptions,
  type RemotesSource,
  enrollmentInProgress,
} from "../src/index.js";
import {
  Authorizer,
  CredentialStore,
  MemoryAuditSink,
  OPERATIONS,
  OwnershipStore,
  PERMISSIONS,
  PRESETS,
  answerLinkProof,
  bindPrincipal,
  type Principal,
  type ResourceResolver,
} from "../src/auth/index.js";
import type { MethodContext, MethodTable } from "../src/methods.js";

vi.mock("node:fs", async (original) => {
  const fs = await original<typeof import("node:fs")>();
  return { ...fs, linkSync: vi.fn(fs.linkSync) };
});

const dirs: string[] = [];
const members: Member[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  for (const member of members.splice(0)) await member.close();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const WORKSPACE = "11111111-1111-4111-8111-111111111111";
const OTHER_WORKSPACE = "33333333-3333-4333-8333-333333333333";
const HUB_WORKSPACE = "44444444-4444-4444-8444-444444444444";
const DAY = 24 * 60 * 60 * 1000;

type CliResult = { code: number; stdout: string; serverLines: string[] };

/** A member daemon, scripted: its credential store, its `orrery auth` CLI and its daemon's answers. */
class Member {
  readonly credentials = new CredentialStore();
  /** A host key, as a known_hosts line would hold it. */
  readonly hostKey = `ssh-ed25519 ${randomBytes(51).toString("base64")}`;
  workspaceId = WORKSPACE;
  /** `before-dashboard`: its release has no `dashboard` preset. `flag-off`: its CLI runs without the flag. */
  release: "current" | "before-dashboard" | "flag-off" = "current";
  /** Issue from this preset whatever was asked for: a member that hands out more than a read. */
  issuesAs: keyof typeof PRESETS | undefined;
  /** What the ssh user's shell prints before every command's output. */
  shellNoise = "";
  /** The connection is lost under `auth issue`, before the member has issued anything. */
  losesIssue = false;
  /** Refuse `auth revoke`. */
  refusesRevoke = false;
  /** Every `auth` command its CLI was run with. */
  readonly commands: string[][] = [];
  /** Every call its daemon received, with the public id of the credential it carried. */
  readonly calls: { method: string; credentialId: string | undefined }[] = [];
  /**
   * Every request its daemon received, on any path: the public id of the credential it carried,
   * if it carried one, and the connection it came on (the peer's port).
   */
  readonly requests: { path: string; credentialId: string | undefined; connection: number | undefined }[] = [];
  /**
   * How its daemon answers the workspace proof. `none`: the path is not found, as on a release
   * from before the proof or one without the flag. `replays`: the first proof it ever gave,
   * again. `garbage`: an answer of the right shape and no meaning. `closes`: the proof, and then
   * the connection is closed.
   */
  proof: "current" | "none" | "replays" | "garbage" | "closes" = "current";
  private replayed: string | undefined;
  /** Permissions its daemon grants every credential beyond what the record holds: widened after issue. */
  alsoHolds: string[] = [];
  /** Methods its daemon lists as callable by every credential, whatever its permissions. */
  alsoAnswers: string[] = [];
  private server!: Server;

  get port(): number {
    return (this.server.address() as AddressInfo).port;
  }
  get fingerprint(): string {
    const key = Buffer.from(this.hostKey.split(" ")[1]!, "base64");
    return `SHA256:${createHash("sha256").update(key).digest("base64").replace(/=+$/, "")}`;
  }

  async start(): Promise<this> {
    this.server = createServer((req, res) => {
      const bearer = /^Bearer (.+)$/.exec(req.headers.authorization ?? "")?.[1];
      this.requests.push({
        path: req.url ?? "",
        credentialId: bearer?.split(".")[1],
        connection: req.socket.remotePort,
      });
      if (req.url === LINK_PROOF_PATH) {
        req.resume();
        res.setHeader("content-type", "application/json");
        const answer =
          this.proof === "none"
            ? ({ status: 404 } as const)
            : answerLinkProof(req.headers, { prover: this.credentials, workspaceId: this.workspaceId });
        res.statusCode = answer.status;
        if (answer.status !== 200) return res.end(JSON.stringify({ kind: "response", id: 0, ok: false }));
        this.replayed ??= answer.body.proof;
        if (this.proof === "closes") res.setHeader("connection", "close");
        return res.end(
          JSON.stringify({
            proof:
              this.proof === "replays"
                ? this.replayed
                : this.proof === "garbage"
                  ? randomBytes(32).toString("base64url")
                  : answer.body.proof,
          }),
        );
      }
      const chunks: Buffer[] = [];
      req.on("data", (chunk: Buffer) => chunks.push(chunk));
      req.on("end", () => {
        const { id, method } = JSON.parse(Buffer.concat(chunks).toString("utf8")) as { id: number; method: string };
        const token = bearer ?? "";
        this.calls.push({ method, credentialId: token.split(".")[1] });
        const answer = (body: Record<string, unknown>) => {
          res.setHeader("content-type", "application/json");
          res.end(JSON.stringify({ kind: "response", id, ...body }));
        };
        const check = this.credentials.authenticate(token);
        if (!check.ok) return answer({ ok: false, error: { code: "AUTH_INVALID", message: "invalid credential" } });
        const principal = check.principal;
        const holds = new Set<string>([...principal.permissions, ...this.alsoHolds]);
        const identity = { workspaceId: this.workspaceId, instanceId: "22222222-2222-4222-8222-222222222222" };
        if (method === "hello")
          return answer({
            ok: true,
            result: {
              protocol: PROTOCOL_VERSION,
              orreryVersion: "0.0.0",
              capabilities: [],
              methods: ["hello", "operator.discover", ...DELEGATION_METHODS],
              identity,
            },
          });
        if (method === "operator.discover") {
          const operations = Object.entries(OPERATIONS)
            .filter(
              ([name, spec]) =>
                this.alsoAnswers.includes(name) ||
                // A mobile operation is a device credential's alone (`permittedMethods`), never listed here.
                (spec.mobile === undefined &&
                  [spec.permission, ...(spec.additionalPermissions ?? [])].every((p) => p === null || holds.has(p))),
            )
            .map(([name]) => name);
          return answer({
            ok: true,
            result: {
              target: identity,
              protocol: PROTOCOL_VERSION,
              orreryVersion: "0.0.0",
              principalId: principal.id,
              authentication: "credential",
              scope: { ...principal.scope, permissions: [...holds].slice(0, 32) },
              operations: operations.slice(0, 100),
              allOperations: operations,
              collections: [],
              asOf: new Date().toISOString(),
            },
          });
        }
        return answer({ ok: false, error: { code: "PROTOCOL_METHOD", message: `unknown method ${method}` } });
      });
    });
    await new Promise<void>((resolve) => this.server.listen(0, "127.0.0.1", resolve));
    members.push(this);
    return this;
  }

  close(): Promise<void> {
    return new Promise((resolve) => {
      this.server.closeAllConnections();
      this.server.close(() => resolve());
    });
  }

  /** What `orrery auth …` over ssh would answer. */
  async cli(command: readonly string[]): Promise<CliResult> {
    this.commands.push([...command]);
    const [, group, verb, ...rest] = command;
    const refused = (line: string): CliResult => ({ code: 1, stdout: "", serverLines: [line] });
    if (group !== "auth") return refused("unknown command");
    const value = (flag: string) => (rest.includes(flag) ? rest[rest.indexOf(flag) + 1] : undefined);
    if (verb === "issue") {
      const asked = value("--preset") as keyof typeof PRESETS;
      if (asked === "dashboard" && this.release === "before-dashboard")
        return refused("CONFIG_INVALID: --preset must be one of owner, operator, viewer, client");
      if (asked === "dashboard" && this.release === "flag-off")
        return refused(
          "CONFIG_INVALID: --preset dashboard needs the experimental 'daemon-dashboard' flag: set experimental: { daemon-dashboard: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=daemon-dashboard",
        );
      const preset = this.issuesAs ?? asked;
      const workflows = rest.flatMap((word, i) => (word === "--workflow-scope" ? [rest[i + 1]!] : []));
      const expires = value("--expires-at");
      const issued = await this.credentials.issue({
        principal: rest[0]!,
        preset,
        label: value("--label"),
        scope: {
          workflows: workflows.length ? workflows : PRESETS[preset].scope.workflows,
          runs: PRESETS[preset].scope.runs,
        },
        ...(expires !== undefined ? { expiresAt: new Date(expires) } : {}),
      });
      return { code: 0, stdout: JSON.stringify(issued), serverLines: [] };
    }
    if (verb === "list") return { code: 0, stdout: JSON.stringify(this.credentials.list()), serverLines: [] };
    if (verb === "revoke") {
      if (this.refusesRevoke) return refused("refused");
      return (await this.credentials.revoke(rest.at(-1)!)) ? { code: 0, stdout: "{}", serverLines: [] } : refused("no");
    }
    return refused("unknown command");
  }

  issuedTo(credentialId: string) {
    return this.credentials.list().find((c) => c.id === credentialId);
  }
}

/** The enrolling tunnel's seam: pins the member's key on first use, and reaches its CLI and daemon. */
function tunnelTo(member: Member) {
  return (pinFile: string, pinnedOnly: boolean): SshTunnel => {
    let sealed: string | undefined;
    return {
      get pinnedKeys() {
        return sealed;
      },
      get state() {
        return { phase: "open" };
      },
      open: async () => {
        if (pinState(pinFile) === "none") {
          if (pinnedOnly) throw new TunnelRefusal("host-key-missing");
          mkdirSync(dirname(pinFile), { recursive: true });
          writeFileSync(pinFile, `member.example ${member.hostKey}\n`);
        }
        sealed = tunnelKeyIdentity(pinFile, false);
        return "http://127.0.0.1:1";
      },
      connect: () => connect(member.port, "127.0.0.1"),
      exec: async (command: readonly string[]) => {
        if (member.losesIssue && command[2] === "issue") return { code: 255, stdout: "", serverLines: [] };
        const result = await member.cli(command);
        return { ...result, stdout: member.shellNoise + result.stdout };
      },
      close: async () => undefined,
    } as unknown as SshTunnel;
  };
}

const spec = (over: Record<string, unknown> = {}): RemoteDaemonSpec =>
  RemoteDaemonSpecSchema.parse({
    id: "member",
    name: "Member",
    destination: "ops@member.example",
    serverCommand: "orrery",
    ...over,
  });

function hub() {
  const dir = mkdtempSync(join(tmpdir(), "orrery-purposes-"));
  dirs.push(dir);
  const remotes = join(dir, "auth", "remotes");
  return {
    dir,
    remotes,
    files: () => (existsSync(remotes) ? readdirSync(remotes).sort() : []),
    read: (name: string) => readFileSync(join(remotes, name), "utf8"),
  };
}

const principalFor = (purpose: EnrollmentPurpose) =>
  issuingPrincipal(purpose, { workspaceId: HUB_WORKSPACE, machineName: "hub-box.example" });

/** Enroll the member for a purpose, as `orrery remote enroll` and `remotes.enroll` do. */
function enroll(
  at: ReturnType<typeof hub>,
  member: Member,
  purpose: EnrollmentPurpose,
  over: Partial<EnrollOptions> & { rotate?: boolean; expiresAt?: Date; warnings?: string[] } = {},
) {
  const { rotate, expiresAt, warnings, ...options } = over;
  const remote = options.remote ?? spec();
  return enrollRemote({
    remote,
    profile: remoteProfile(remote),
    purpose,
    knownHostsFile: join(at.remotes, `${remote.id}.known_hosts`),
    file: purposeEnrollmentFile(at.dir, remote.id, purpose),
    workflows: purpose === "delegation" ? ["build"] : [],
    receiptsDir: join(at.dir, ".orrery", "delegations"),
    issue: {
      principal: principalFor(purpose),
      ...(rotate ? { rotate } : {}),
      ...(expiresAt ? { expiresAt } : {}),
    },
    hostKeys: [member.fingerprint],
    tunnel: tunnelTo(member),
    warn: (message) => warnings?.push(message),
    ...options,
  });
}

/**
 * Whether a reader of `purpose` on this hub is let through to the member, as a hub's reader would
 * be: the link, then one connection on which `reads` are asked once both checks have passed.
 */
async function read(
  at: ReturnType<typeof hub>,
  member: Member,
  purpose: EnrollmentPurpose,
  remote = spec(),
  reads: readonly string[] = [],
) {
  const link = enrolledLink(at.dir, remote, remoteProfile(remote), purpose);
  return withLinkedDaemon(
    link,
    () => connect(member.port, "127.0.0.1"),
    async (call, proved) => {
      for (const method of reads) await call(method, {}).catch(() => undefined);
      return proved;
    },
  );
}

describe("the purposes", () => {
  it("has a spec for every purpose the protocol names, and delegation is the default", () => {
    // The protocol's purposes, the coordinator's (#1897) among them since #1898 (protocol 2.89).
    expect(Object.keys(PURPOSES).sort()).toEqual([...REMOTE_ENROLLMENT_PURPOSES].sort());
    expect(REMOTE_ENROLLMENT_PURPOSES).toContain("coordinator");
    expect(PURPOSES.coordinator).toMatchObject({
      preset: "coordinator",
      takesSaved: false,
      flag: "coordinator-remote",
      needs: ["coordinator"],
    });
    expect(RemotesEnrollParamsSchema.parse({ id: "member" }).purpose).toBeUndefined();
    expect(PURPOSES.delegation).toMatchObject({ takesSaved: true, bindsDelegations: true });
    expect(PURPOSES.delegation.flag).toBeUndefined();
    expect(PURPOSES.dashboard).toMatchObject({ preset: "dashboard", takesSaved: false, flag: "daemon-dashboard" });
  });

  it("keeps delegation's files where they were, and gives every other purpose its own", () => {
    expect(purposeEnrollmentFile("/c", "member", "delegation")).toBe(enrollmentFile("/c", "member"));
    expect(purposeEnrollmentFile("/c", "member", "dashboard")).toBe(
      join("/c", "auth", "remotes", "member.dashboard.json"),
    );
  });

  it("names the purpose, this machine and the workspace in the principal, within a principal's limits", () => {
    expect(principalFor("delegation")).toBe(`delegate-${HUB_WORKSPACE}`);
    expect(principalFor("dashboard")).toBe(`dashboard-hub-box-${HUB_WORKSPACE}`);
    const long = issuingPrincipal("dashboard", { workspaceId: HUB_WORKSPACE, machineName: `${"h".repeat(80)}.lan` });
    expect(long).toMatch(/^[A-Za-z0-9][A-Za-z0-9._@-]{0,63}$/);
    expect(long.endsWith(`-${HUB_WORKSPACE}`)).toBe(true);
    // Nothing but what a remote command word allows, whatever the machine is called.
    const odd = issuingPrincipal("dashboard", { workspaceId: HUB_WORKSPACE, machineName: "Büro PC (2)" });
    expect(odd).toMatch(/^[A-Za-z0-9._:/-]{1,64}$/);
  });

  it("trims a machine name's dashes in linear time, as the regexes it replaced did (CodeQL 79)", () => {
    // What the principal was before the hand trim, kept here as the oracle for short names.
    const before = (machineName: string): string => {
      const room = 64 - "dashboard".length - HUB_WORKSPACE.length - 2;
      const name = machineName
        .split(".")[0]!
        .replace(/[^A-Za-z0-9-]+/g, "-")
        .replace(/^-+|-+$/g, "")
        .slice(0, Math.max(room, 0))
        .replace(/-+$/, "");
      return name ? `dashboard-${name}-${HUB_WORKSPACE}` : `dashboard-${HUB_WORKSPACE}`;
    };
    const principal = (machineName: string) =>
      issuingPrincipal("dashboard", { workspaceId: HUB_WORKSPACE, machineName });
    for (const name of [
      "hub-box",
      "-hub-box-",
      "---",
      "",
      ".lan",
      "a-b--c",
      "--a--.lan",
      "!!hub!!",
      "a-------------------------------b",
      "abcdefghijklmnop-qrstu",
      "abcdefghijklmnopq-rstu",
      "Büro PC (2)",
      "-".repeat(40),
      `x${"-".repeat(40)}y`,
    ])
      expect(principal(name), name).toBe(before(name));

    // A long run of dashes (and of what turns into dashes) is the adversarial case: each must
    // come back at once, with the answer the regexes gave.
    const run = "-".repeat(200_000);
    const started = performance.now();
    expect(principal(run)).toBe(`dashboard-${HUB_WORKSPACE}`);
    expect(principal(`${run}x`)).toBe(`dashboard-x-${HUB_WORKSPACE}`);
    expect(principal(`a${run}b`)).toBe(`dashboard-a-${HUB_WORKSPACE}`);
    expect(principal(`a${run}!`)).toBe(`dashboard-a-${HUB_WORKSPACE}`);
    expect(principal(`${"-!".repeat(100_000)}.lan`)).toBe(`dashboard-${HUB_WORKSPACE}`);
    expect(principal(`hub${"-".repeat(100_000)}box`)).toBe(`dashboard-hub-${HUB_WORKSPACE}`);
    expect(performance.now() - started).toBeLessThan(1_000);
  });
});

describe("what a dashboard credential may do on the member", () => {
  const resolver: ResourceResolver = {
    run: async () => undefined,
    inputRun: async () => undefined,
    artifactRun: async () => undefined,
    claimRun: async () => undefined,
    workflowExists: () => false,
  };
  const reads: ReadonlySet<string> = new Set(PRESETS.dashboard.permissions);
  const beyondReads = (method: string) => {
    const operation = OPERATIONS[method]!;
    return (
      operation.audit !== undefined ||
      [operation.permission, ...(operation.additionalPermissions ?? [])].some((p) => p !== null && !reads.has(p))
    );
  };

  it("holds only reads: no permission that changes, configures, grants or answers anything", () => {
    for (const permission of PRESETS.dashboard.permissions) expect(permission).toMatch(/\.read$/);
    expect(PRESETS.dashboard.permissions).not.toContain("config.read");
  });

  it("is refused every mutation, decision and configuration method, in a walk over OPERATIONS", async () => {
    const member = new Member();
    const issued = await member.credentials.issue({
      principal: principalFor("dashboard"),
      preset: "dashboard",
      expiresAt: new Date(Date.now() + DAY),
    });
    const check = member.credentials.authenticate(issued.token);
    if (!check.ok) throw new Error("the credential was not accepted");
    const authorizer = new Authorizer({ resolver, ownership: new OwnershipStore(), audit: new MemoryAuditSink() });
    const allowed: string[] = [];
    const refused: string[] = [];
    for (const method of Object.keys(OPERATIONS)) {
      try {
        authorizer.checkOperation(check.principal, method, true, { transport: "http" });
        allowed.push(method);
      } catch (error) {
        expect(error, method).toMatchObject({ code: "AUTH_FORBIDDEN" });
        refused.push(method);
      }
    }
    // Everything it may call is a read: never audited as a mutation or a decision, never behind
    // a permission outside the preset.
    for (const method of allowed) expect(beyondReads(method), method).toBe(false);
    // And every mutation, decision and configuration method is among the refused.
    const writes = Object.entries(OPERATIONS)
      .filter(([, operation]) => operation.audit !== undefined)
      .map(([method]) => method);
    expect(writes.length).toBeGreaterThan(40);
    for (const method of writes) expect(refused, method).toContain(method);
    for (const [method, operation] of Object.entries(OPERATIONS))
      if (operation.permission?.startsWith("config.") || operation.permission?.endsWith(".write"))
        expect(refused, method).toContain(method);
    for (const method of ["remotes.enroll", "remotes.list", "runs.admit", "runs.cancel", "inputs.answer", "config.set"])
      expect(refused, method).toContain(method);
    for (const method of ["hello", "operator.discover", "dashboard.overview", "dashboard.runs", "runs.list"])
      expect(allowed, method).toContain(method);
  });
});

describe("enrolling a member for the dashboard", () => {
  it.skipIf(process.platform === "win32")(
    "creates auth/ and auth/remotes/ readable by this user alone, whatever the umask",
    async () => {
      const at = hub();
      const member = await new Member().start();
      // Ubuntu's default user umask leaves new directories group-writable (0775). The dashboard's
      // LAN listener then refuses a key under auth/, so enrollment must not create them that way.
      const previous = process.umask(0o002);
      try {
        await enroll(at, member, "dashboard");
      } finally {
        process.umask(previous);
      }
      expect(statSync(join(at.dir, "auth")).mode & 0o777).toBe(0o700);
      expect(statSync(at.remotes).mode & 0o777).toBe(0o700);
    },
  );

  it("has the member issue a read-only, expiring credential into the purpose's own files", async () => {
    const at = hub();
    const member = await new Member().start();
    const before = Date.now();
    const record = await enroll(at, member, "dashboard");

    expect(record).toMatchObject({
      purpose: "dashboard",
      profile: "member",
      workspaceId: WORKSPACE,
      principalId: principalFor("dashboard"),
      issued: true,
      tokenFile: `member.dashboard.${record.credentialId}.token`,
      label: expect.stringMatching(/^orrery-dashboard-member-[0-9a-f]{16}$/),
    });
    // About ninety days, as the member recorded it.
    const lifetime = Date.parse(record.expiresAt!) - before;
    expect(lifetime).toBeGreaterThan(89 * DAY);
    expect(lifetime).toBeLessThan(91 * DAY);
    // Its own record and generation file, readable by this user alone; no delegation record.
    expect(at.files()).toEqual(
      [
        `member.dashboard.${record.credentialId}.token`,
        "member.dashboard.json",
        "member.known_hosts",
        "member.known_hosts.enrolled",
      ].sort(),
    );
    if (process.platform !== "win32") expect(statSync(join(at.remotes, record.tokenFile!)).mode & 0o777).toBe(0o600);
    expect(readEnrollment(enrollmentFile(at.dir, "member"))).toBeUndefined();
    // The record names the credential by id only.
    const secret = at.read(record.tokenFile!).trim().split(".")[2]!;
    expect(at.read("member.dashboard.json")).not.toContain(secret);

    // On the member: the dashboard preset, nothing else, under the label and with the expiry.
    expect(member.issuedTo(record.credentialId)).toMatchObject({
      principal: principalFor("dashboard"),
      label: record.label,
      permissions: [...PRESETS.dashboard.permissions],
      scope: { workflows: "*", runs: "all" },
      expiresAt: record.expiresAt,
    });
    expect(member.commands[0]).toEqual([
      "orrery",
      "auth",
      "issue",
      principalFor("dashboard"),
      "--preset",
      "dashboard",
      "--expires-at",
      record.expiresAt,
      "--label",
      record.label,
      "--json",
    ]);
    // The daemon was asked who the credential is, and nothing else.
    expect(member.calls.map((c) => c.method)).toEqual(["hello", "operator.discover"]);
  });

  it("verifies the hops as delegation does: no key nobody vouched for, and the pins are shared", async () => {
    const at = hub();
    const member = await new Member().start();
    await expect(enroll(at, member, "dashboard", { hostKeys: [] })).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      message: expect.stringContaining("no pinned host key"),
    });
    await expect(enroll(at, member, "dashboard", { hostKeys: [`SHA256:${"A".repeat(43)}`] })).rejects.toMatchObject({
      message: expect.stringContaining("not a fingerprint you gave"),
    });
    expect(member.commands).toEqual([]);
    expect(member.calls).toEqual([]);
    expect(at.files()).toEqual([]);

    // Pinned by the delegation enrollment: the dashboard's then needs no fingerprint.
    await enroll(at, member, "delegation");
    const pins = at.read("member.known_hosts");
    await enroll(at, member, "dashboard", { hostKeys: [] });
    expect(at.read("member.known_hosts")).toBe(pins);
    // And a key other than the pinned one is still refused for it.
    await expect(
      enroll(at, member, "dashboard", { hostKeys: [`SHA256:${"B".repeat(43)}`], rotate: true }),
    ).rejects.toMatchObject({ message: expect.stringContaining("is not the one given") });
  });

  it("refuses a credential a person saved or pasted, before anything is sent", async () => {
    const at = hub();
    const member = await new Member().start();
    const owner = await member.credentials.issue({ principal: "someone", preset: "owner" });
    for (const taken of [{ token: owner.token, saveToken: true }, { stored: { configured: () => owner.token } }])
      await expect(enroll(at, member, "dashboard", { issue: undefined, ...taken } as never)).rejects.toMatchObject({
        code: "DELEGATION_REFUSED",
        message: expect.stringContaining("issued by the remote during enrollment"),
      });
    expect(member.calls).toEqual([]);
    expect(at.files()).toEqual([]);
  });

  it.each([
    ["has no dashboard preset", "before-dashboard", /has no `dashboard` preset\. Update Orrery/],
    ["runs its CLI without the flag", "flag-off", /without the 'daemon-dashboard' flag/],
  ] as const)("fails with a clear refusal when the member %s, and saves nothing", async (_, release, says) => {
    const at = hub();
    const member = await new Member().start();
    member.release = release;
    const warnings: string[] = [];
    await expect(enroll(at, member, "dashboard", { warnings })).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      message: expect.stringMatching(says),
      details: { reason: "credential-missing", profile: "member", purpose: "dashboard" },
    });
    // No record, no credential file, no journal entry, no pin, no lock: nothing to tidy.
    expect(at.files()).toEqual([]);
    expect(warnings).toEqual([]);
    expect(member.credentials.list()).toEqual([]);
    // The daemon there was never sent anything.
    expect(member.calls).toEqual([]);
  });

  it("refuses and revokes a credential that holds more than reads, and keeps nothing", async () => {
    const at = hub();
    const member = await new Member().start();
    member.issuesAs = "operator";
    await expect(enroll(at, member, "dashboard")).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      message: expect.stringMatching(/holds .*runs\.start.*which a read-only credential must not/),
    });
    // It never reached the member's daemon, and the member was told to take it back.
    expect(member.calls).toEqual([]);
    const [issued] = member.credentials.list();
    expect(issued?.revokedAt).toBeTruthy();
    expect(at.files()).toEqual([]);
  });

  it("leaves a credential it could not take back in its own journal, never in delegation's", async () => {
    const at = hub();
    const member = await new Member().start();
    await enroll(at, member, "delegation");
    member.issuesAs = "operator";
    member.refusesRevoke = true;
    const warnings: string[] = [];
    await expect(enroll(at, member, "dashboard", { hostKeys: [], warnings })).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
    });
    expect(warnings.join("\n")).toContain("member.dashboard.json.pending-revoke");
    const journal = readPendingRevokes(purposeEnrollmentFile(at.dir, "member", "dashboard"), "dashboard");
    expect(journal).toHaveLength(1);
    expect(journal[0]).toMatchObject({ label: expect.stringMatching(/^orrery-dashboard-member-/) });
    expect(readPendingRevokes(enrollmentFile(at.dir, "member"))).toEqual([]);
    expect(existsSync(join(at.remotes, "member.json.pending-revoke"))).toBe(false);
    // The next enrollment settles it, once the member revokes again.
    member.issuesAs = undefined;
    member.refusesRevoke = false;
    await enroll(at, member, "dashboard", { hostKeys: [] });
    expect(existsSync(join(at.remotes, "member.dashboard.json.pending-revoke"))).toBe(false);
    expect(member.credentials.list().filter((c) => c.permissions.includes("runs.start") && !c.revokedAt)).toEqual(
      // Only delegation's own client credential still starts runs there.
      [expect.objectContaining({ principal: principalFor("delegation") })],
    );
  });

  it.each(["delegation", "dashboard"] as const)(
    "takes back what a %s enrollment issued when the shell prints text around the answer",
    async (purpose) => {
      const at = hub();
      const member = await new Member().start();
      member.shellNoise = "Welcome\n";
      for (let i = 0; i < 2; i++) await expect(enroll(at, member, purpose)).rejects.toThrow(/not a credential/);
      expect(member.credentials.list()).toHaveLength(2);
      expect(member.credentials.list().filter((c) => !c.revokedAt)).toEqual([]);
      expect(at.files().filter((name) => name.endsWith(".pending-revoke"))).toEqual([]);
    },
  );

  it("keeps looking for a credential whose issue was lost, as the member may still issue it", async () => {
    const at = hub();
    const member = await new Member().start();
    const journal = () => readPendingRevokes(purposeEnrollmentFile(at.dir, "member", "dashboard"), "dashboard");
    const warnings: string[] = [];
    member.losesIssue = true;
    await expect(enroll(at, member, "dashboard", { warnings })).rejects.toThrow(/exited 255/);
    const [lost, ...more] = journal();
    expect(more).toEqual([]);
    expect(warnings.join("\n")).toContain("holds nothing under its label");
    // The command there goes on, and ends after the member's list was read.
    const { principal, label } = lost!;
    const late = await member.credentials.issue({ principal, preset: "dashboard", label });
    member.losesIssue = false;
    const enrolled = await enroll(at, member, "dashboard");
    expect(member.issuedTo(late.credential.id)?.revokedAt).toBeTruthy();
    expect(member.issuedTo(enrolled.credentialId)?.revokedAt).toBeUndefined();
    expect(journal()).toEqual([]);
  });

  it("renews before the expiry by enrolling again, and reuses the credential until then", async () => {
    const at = hub();
    const member = await new Member().start();
    const first = await enroll(at, member, "dashboard");
    // Far from its expiry: the same credential, nothing new on the member.
    const again = await enroll(at, member, "dashboard", { hostKeys: [] });
    expect(again.credentialId).toBe(first.credentialId);
    expect(member.credentials.list()).toHaveLength(1);

    // A date asked for is always a new credential; the one it replaces is revoked there.
    const soon = new Date(Date.now() + 10 * DAY);
    const dated = await enroll(at, member, "dashboard", { hostKeys: [], expiresAt: soon });
    expect(dated.credentialId).not.toBe(first.credentialId);
    expect(dated.expiresAt).toBe(soon.toISOString());
    expect(member.issuedTo(first.credentialId)?.revokedAt).toBeTruthy();
    expect(existsSync(join(at.remotes, first.tokenFile!))).toBe(false);

    // Within the renewal window: the next plain enrollment issues a fresh one for the full term.
    const renewed = await enroll(at, member, "dashboard", { hostKeys: [] });
    expect(renewed.credentialId).not.toBe(dated.credentialId);
    expect(Date.parse(renewed.expiresAt!) - Date.now()).toBeGreaterThan(89 * DAY);
    expect(member.issuedTo(dated.credentialId)?.revokedAt).toBeTruthy();
    expect(member.issuedTo(renewed.credentialId)?.revokedAt).toBeUndefined();
    expect(at.files()).toEqual(
      [
        `member.dashboard.${renewed.credentialId}.token`,
        "member.dashboard.json",
        "member.known_hosts",
        "member.known_hosts.enrolled",
      ].sort(),
    );

    // `--issue` replaces it at once.
    const rotated = await enroll(at, member, "dashboard", { hostKeys: [], rotate: true });
    expect(rotated.credentialId).not.toBe(renewed.credentialId);
    expect(member.issuedTo(renewed.credentialId)?.revokedAt).toBeTruthy();
  });

  it("refuses an expiry in the past, and an expiry for a credential that does not expire", async () => {
    const at = hub();
    const member = await new Member().start();
    await expect(enroll(at, member, "dashboard", { expiresAt: new Date(Date.now() - 1000) })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    await expect(enroll(at, member, "delegation", { expiresAt: new Date(Date.now() + DAY) })).rejects.toThrow(
      /does not expire/,
    );
    expect(member.commands).toEqual([]);
  });
});

describe("the two credentials are independent", () => {
  const delegates = (at: ReturnType<typeof hub>, member: Member) => {
    const remote = spec();
    const factory = delegatingSessionFactory(
      async () => {
        throw new Error("not a delegated agent");
      },
      {
        remotes: () => [remote],
        configDir: at.dir,
        receiptsDir: join(at.dir, ".orrery", "delegations"),
        tunnel: (_profile, files) => tunnelTo(member)(files.knownHostsFile, true),
      },
    );
    // The delegation session's own open: the enrolled record and credential, the member's
    // `hello` and discovery, and its authority to start runs there.
    return factory({
      agent: AgentSpecSchema.parse({ id: "remote", type: "orrery-daemon", profile: "member", workflow: "build" }),
      host: new LocalHost({ id: "local", type: "local" }),
      cwd: at.dir,
    }).then((session) => session.close());
  };

  it("asks for delegation's preset and no more, and changes nothing until a person enrolls again (#2540)", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const at = hub();
    const member = await new Member().start();
    const before = await enroll(at, member, "delegation");
    const asked = member.commands.length;
    expect(member.issuedTo(before.credentialId)).not.toHaveProperty("filePermissions");

    // The member can give `files.read` now. Delegating to it asks for nothing, so nothing changes.
    vi.stubEnv("ORRERY_INCUBATING", "remote-files");
    await expect(read(at, member, "delegation")).resolves.toBeTruthy();
    expect(member.commands).toHaveLength(asked);
    expect(member.credentials.list()).toHaveLength(1);
    expect(member.issuedTo(before.credentialId)).not.toHaveProperty("filePermissions");

    // Enrolled again, it is what the member's own `client` preset is by then, for the same runs.
    const after = await enroll(at, member, "delegation", { hostKeys: [], rotate: true });
    const [issue] = member.commands.slice(asked).filter((command) => command[2] === "issue");
    expect(issue).toEqual([
      ...["orrery", "auth", "issue", principalFor("delegation"), "--preset", "client", "--workflow-scope", "build"],
      ...["--label", expect.any(String), "--json"],
    ]);
    expect(member.issuedTo(after.credentialId)).toMatchObject({
      filePermissions: ["files.read"],
      scope: { workflows: ["build"], runs: "owned" },
    });
    expect(member.issuedTo(before.credentialId)?.revokedAt).toBeDefined();
  });

  it("revoking the dashboard credential on the member leaves delegation working", async () => {
    const at = hub();
    const member = await new Member().start();
    const delegation = await enroll(at, member, "delegation");
    const dashboard = await enroll(at, member, "dashboard", { hostKeys: [] });
    expect(dashboard.credentialId).not.toBe(delegation.credentialId);
    await expect(read(at, member, "dashboard")).resolves.toBeTruthy();
    await delegates(at, member);

    await member.credentials.revoke(dashboard.credentialId);
    await expect(read(at, member, "dashboard")).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      details: { reason: "auth", purpose: "dashboard" },
    });
    await delegates(at, member);
    await expect(read(at, member, "delegation")).resolves.toBeTruthy();
    expect(member.issuedTo(delegation.credentialId)?.revokedAt).toBeUndefined();
  });

  it("revoking the delegation credential on the member leaves the dashboard reading", async () => {
    const at = hub();
    const member = await new Member().start();
    const delegation = await enroll(at, member, "delegation");
    const dashboard = await enroll(at, member, "dashboard", { hostKeys: [] });

    await member.credentials.revoke(delegation.credentialId);
    await expect(delegates(at, member)).rejects.toMatchObject({ code: "DELEGATION_REFUSED" });
    await expect(read(at, member, "dashboard")).resolves.toMatchObject({
      discovery: { principalId: principalFor("dashboard") },
    });
    expect(member.issuedTo(dashboard.credentialId)?.revokedAt).toBeUndefined();
  });

  it("re-enrolling or rotating one never touches the other's record, credential or journal", async () => {
    const at = hub();
    const member = await new Member().start();
    const delegation = await enroll(at, member, "delegation");
    const dashboard = await enroll(at, member, "dashboard", { hostKeys: [] });
    const delegationFiles = () => [at.read("member.json"), at.read(delegation.tokenFile!)];
    const dashboardFiles = () => [at.read("member.dashboard.json"), at.read(dashboard.tokenFile!)];

    const keptDelegation = delegationFiles();
    await enroll(at, member, "dashboard", { hostKeys: [], rotate: true });
    expect(delegationFiles()).toEqual(keptDelegation);
    expect(member.issuedTo(delegation.credentialId)?.revokedAt).toBeUndefined();
    await delegates(at, member);

    const rotatedDashboard = readEnrollment(purposeEnrollmentFile(at.dir, "member", "dashboard"), "dashboard")!;
    const keptDashboard = [at.read("member.dashboard.json"), at.read(rotatedDashboard.tokenFile!)];
    await enroll(at, member, "delegation", { hostKeys: [], rotate: true });
    expect([at.read("member.dashboard.json"), at.read(rotatedDashboard.tokenFile!)]).toEqual(keptDashboard);
    expect(member.issuedTo(rotatedDashboard.credentialId)?.revokedAt).toBeUndefined();
    await expect(read(at, member, "dashboard")).resolves.toBeTruthy();
    expect(dashboardFiles).toThrow(); // the first dashboard generation's file went with its rotation
  });

  it("takes one enrollment of a remote at a time, whatever the purpose", async () => {
    const at = hub();
    const member = await new Member().start();
    let second: Promise<unknown> | undefined;
    await enroll(at, member, "delegation", {
      beforeCommit: () => {
        second = enroll(at, member, "dashboard", { hostKeys: [] }).catch((error: unknown) => error);
      },
    });
    expect(await second).toMatchObject({ code: "DELEGATION_REFUSED", details: { reason: "enrollment-in-progress" } });
    expect(existsSync(join(at.remotes, "member.dashboard.json"))).toBe(false);
  });
});

describe("a release from before purposes", () => {
  // The enrollment parser as it was before purposes (protocol 2.94), kept here word for word:
  // what a rolled-back release reads `auth/remotes/<id>.json` and its journal with.
  const PreviousRouteSchema = z
    .object({
      destination: z.string().min(1),
      sshPort: z.number().int().nullable(),
      jump: z
        .object({ destination: z.string().min(1), sshPort: z.number().int().nullable() })
        .strict()
        .nullable(),
      remotePort: z.number().int().nullable(),
      serverCommand: z.string().nullable(),
      serverConfig: z.string().nullable(),
      tailnet: z.string().min(1).optional(),
    })
    .strict();
  const PREVIOUS_LABEL = /^orrery-delegation-[a-z0-9][a-z0-9-]{0,62}-[0-9a-f]{16}$/;
  const PREVIOUS_TOKEN_FILE = /^[a-z0-9][a-z0-9-]{0,62}\.[A-Za-z0-9_-]{12}\.token$/;
  const PreviousEnrollmentSchema = z
    .object({
      version: z.literal(1),
      profile: z.string().min(1),
      route: PreviousRouteSchema,
      keys: z.string().min(1),
      workspaceId: z.string().min(1),
      principalId: z.string().min(1),
      credentialId: z.string().regex(/^[A-Za-z0-9_-]{12}$/),
      enrolledAt: z.string(),
      issued: z.literal(true).optional(),
      tokenFile: z.string().regex(PREVIOUS_TOKEN_FILE).optional(),
      label: z.string().regex(PREVIOUS_LABEL).optional(),
    })
    .strict()
    .refine(
      (r) => (r.issued === true) === (r.label !== undefined) && (r.issued !== true || r.tokenFile !== undefined),
      "issued, tokenFile and label go together",
    )
    .refine(
      (r) => r.tokenFile === undefined || r.tokenFile === `${r.profile}.${r.credentialId}.token`,
      "tokenFile names another credential",
    );
  const PreviousPendingRevokesSchema = z
    .object({
      version: z.literal(1),
      entries: z.array(
        z
          .object({
            label: z.string().regex(PREVIOUS_LABEL),
            principal: z.string().min(1),
            credentialId: z
              .string()
              .regex(/^[A-Za-z0-9_-]{12}$/)
              .optional(),
            tokenFile: z.string().regex(PREVIOUS_TOKEN_FILE).optional(),
            route: PreviousRouteSchema,
            keys: z.string().min(1),
            workspaceId: z.string().min(1).optional(),
            reason: z.string(),
            since: z.string(),
            unresolved: z.string().optional(),
          })
          .strict(),
      ),
    })
    .strict();

  it("reads the delegation enrollment files this release writes beside a dashboard enrollment, and still delegates", async () => {
    const at = hub();
    const member = await new Member().start();
    const delegation = await enroll(at, member, "delegation");
    await enroll(at, member, "dashboard", { hostKeys: [] });
    // Leave work in both journals: a delegation rotation whose old credential the member will
    // not revoke, and the same for the dashboard.
    member.refusesRevoke = true;
    const rotated = await enroll(at, member, "delegation", { hostKeys: [], rotate: true });
    await enroll(at, member, "dashboard", { hostKeys: [], rotate: true });
    expect(at.files()).toEqual(
      expect.arrayContaining(["member.json.pending-revoke", "member.dashboard.json.pending-revoke"]),
    );

    // The previous parser reads the record and the journal exactly as this release left them.
    const record = PreviousEnrollmentSchema.parse(JSON.parse(at.read("member.json")));
    expect(record).toEqual(readEnrollment(enrollmentFile(at.dir, "member")));
    expect(record.credentialId).toBe(rotated.credentialId);
    const journal = PreviousPendingRevokesSchema.parse(JSON.parse(at.read("member.json.pending-revoke")));
    expect(journal.entries.map((e) => e.credentialId)).toEqual([delegation.credentialId]);
    // The credential it would send is the one its record names, in a file it knows how to name.
    expect(at.read(record.tokenFile!).trim().split(".")[1]).toBe(record.credentialId);
    // Nothing of another purpose is in a file that release opens, or under a name it could take
    // for one of its own generation files.
    for (const name of at.files().filter((n) => n.includes(".dashboard.")))
      expect(PREVIOUS_TOKEN_FILE.test(name), name).toBe(false);
    expect(at.read("member.json")).not.toContain("dashboard");
    expect(at.read("member.json.pending-revoke")).not.toContain("dashboard");

    // And the member still takes a delegation session under that record.
    const remote = spec();
    const factory = delegatingSessionFactory(async () => Promise.reject(new Error("unused")), {
      remotes: () => [remote],
      configDir: at.dir,
      receiptsDir: join(at.dir, ".orrery", "delegations"),
      tunnel: (_profile, files) => tunnelTo(member)(files.knownHostsFile, true),
    });
    const session = await factory({
      agent: AgentSpecSchema.parse({ id: "remote", type: "orrery-daemon", profile: "member", workflow: "build" }),
      host: new LocalHost({ id: "local", type: "local" }),
      cwd: at.dir,
    });
    await session.close();
    expect(member.calls.at(-1)?.credentialId).toBe(rotated.credentialId);
  });

  it("never reads a dashboard record as a delegation one, nor a delegation record as a dashboard one", async () => {
    const at = hub();
    const member = await new Member().start();
    await enroll(at, member, "delegation");
    await enroll(at, member, "dashboard", { hostKeys: [] });
    expect(() => PreviousEnrollmentSchema.parse(JSON.parse(at.read("member.dashboard.json")))).toThrow();
    expect(() => readEnrollment(purposeEnrollmentFile(at.dir, "member", "dashboard"))).toThrow();
    expect(() => readEnrollment(enrollmentFile(at.dir, "member"), "dashboard")).toThrow();
  });
});

describe("a link is checked before the credential is sent", () => {
  async function enrolled() {
    const at = hub();
    const member = await new Member().start();
    await enroll(at, member, "delegation");
    const dashboard = await enroll(at, member, "dashboard", { hostKeys: [] });
    member.calls.length = 0;
    member.requests.length = 0;
    member.commands.length = 0;
    return { at, member, dashboard };
  }
  const refusedBeforeSending = async (
    run: () => unknown,
    member: Member,
    reason: string,
    says: RegExp = /Nothing was sent|does not send it a credential/,
  ) => {
    await expect((async () => run())()).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      message: expect.stringMatching(says),
      details: { reason, profile: "member", purpose: "dashboard" },
    });
    expect(member.calls).toEqual([]);
    expect(member.requests).toEqual([]);
    expect(member.commands).toEqual([]);
  };

  it("refuses a member that is not enrolled for the dashboard, though it is for delegation", async () => {
    const at = hub();
    const member = await new Member().start();
    await enroll(at, member, "delegation");
    member.calls.length = 0;
    member.requests.length = 0;
    member.commands.length = 0;
    await refusedBeforeSending(() => read(at, member, "dashboard"), member, "not-enrolled");
  });

  it("refuses a record that is unreadable, another purpose's or another remote's", async () => {
    const { at, member } = await enrolled();
    const file = purposeEnrollmentFile(at.dir, "member", "dashboard");
    const good = readFileSync(file, "utf8");
    // The delegation record in its place: a client credential must never be read as the hub's.
    copyFileSync(enrollmentFile(at.dir, "member"), file);
    await refusedBeforeSending(() => read(at, member, "dashboard"), member, "not-enrolled");
    writeFileSync(file, "{");
    await refusedBeforeSending(() => read(at, member, "dashboard"), member, "not-enrolled");
    writeFileSync(file, good);
    // Another remote's record and credential, copied under this remote's name.
    const other = spec({ id: "other" });
    mkdirSync(at.remotes, { recursive: true });
    copyFileSync(file, purposeEnrollmentFile(at.dir, "other", "dashboard"));
    await expect((async () => read(at, member, "dashboard", other))()).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      details: { reason: "not-enrolled" },
    });
    expect(member.calls).toEqual([]);
  });

  it("refuses a route other than the enrolled one", async () => {
    const { at, member } = await enrolled();
    const moved = spec({ destination: "ops@elsewhere.example" });
    await refusedBeforeSending(() => read(at, member, "dashboard", moved), member, "not-enrolled");
    const port = spec({ remotePort: 7000 });
    await refusedBeforeSending(() => read(at, member, "dashboard", port), member, "not-enrolled");
  });

  it("refuses a credential on file that is not the enrolled one", async () => {
    const { at, member, dashboard } = await enrolled();
    const delegation = readEnrollment(enrollmentFile(at.dir, "member"))!;
    // The delegation credential under the dashboard generation's name.
    copyFileSync(join(at.remotes, delegation.tokenFile!), join(at.remotes, dashboard.tokenFile!));
    await refusedBeforeSending(() => read(at, member, "dashboard"), member, "not-enrolled");
    rmSync(join(at.remotes, dashboard.tokenFile!));
    await refusedBeforeSending(() => read(at, member, "dashboard"), member, "credential-missing");
  });

  it("refuses an expired credential, a flag that is off and an enrollment under way", async () => {
    const { at, member, dashboard } = await enrolled();
    const remote = spec();
    const later = Date.parse(dashboard.expiresAt!) + 1;
    await refusedBeforeSending(
      () => enrolledLink(at.dir, remote, remoteProfile(remote), "dashboard", later),
      member,
      "credential-missing",
      /expired on .* Nothing was sent/,
    );
    // The remote's one lock, held by a live process: this one.
    const lock = join(at.remotes, "member.json.lock");
    writeFileSync(lock, JSON.stringify({ pid: process.pid, host: "elsewhere", since: "", nonce: "" }));
    await refusedBeforeSending(() => read(at, member, "dashboard"), member, "enrollment-in-progress");
    rmSync(lock);
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await refusedBeforeSending(() => read(at, member, "dashboard"), member, "not-enrolled", /daemon-dashboard/);
    // Delegation's link needs no flag.
    await expect(read(at, member, "delegation")).resolves.toBeTruthy();
  });

  it("asks a daemon whose first credentialed answer names a different workspace nothing else", async () => {
    const { at } = await enrolled();
    // Past the proof, the daemon's own answers are still held to the enrolled workspace.
    const verify = vi.fn(async () => ({
      protocol: PROTOCOL_VERSION,
      orreryVersion: "0",
      capabilities: [],
      identity: { workspaceId: OTHER_WORKSPACE, instanceId: "22222222-2222-4222-8222-222222222222" },
    }));
    const remote = spec();
    const link = enrolledLink(at.dir, remote, remoteProfile(remote), "dashboard");
    await expect(verifyLinkedDaemon(verify, link)).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      message: expect.stringContaining("this is not the daemon that was enrolled"),
      details: { reason: "scope-changed", purpose: "dashboard" },
    });
    // Refused on its first answer: no read was asked of it.
    expect(verify.mock.calls.map((c) => (c as unknown[])[0])).toEqual(["hello"]);
  });

  it("refuses a daemon that answers for another principal than the enrolled one", async () => {
    const { at, member, dashboard } = await enrolled();
    // The same credential id and secret, re-homed to another principal on the member.
    const record = member.issuedTo(dashboard.credentialId)!;
    (record as { principal: string }).principal = "someone-else";
    const verify = vi.fn(async (method: string) =>
      method === "hello"
        ? { protocol: PROTOCOL_VERSION, orreryVersion: "0", capabilities: [] }
        : {
            target: { workspaceId: WORKSPACE, instanceId: "22222222-2222-4222-8222-222222222222" },
            protocol: PROTOCOL_VERSION,
            orreryVersion: "0",
            principalId: "someone-else",
            authentication: "credential",
            scope: { runs: "all", workflows: "*", permissions: [] },
            operations: [],
            collections: [],
            asOf: new Date().toISOString(),
          },
    );
    const remote = spec();
    const link = enrolledLink(at.dir, remote, remoteProfile(remote), "dashboard");
    await expect(verifyLinkedDaemon(verify, link)).rejects.toMatchObject({ details: { reason: "scope-changed" } });
    expect(verify.mock.calls.map((c) => c[0])).toEqual(["hello", "operator.discover"]);
  });
});

describe("the workspace is confirmed before the credential is sent", () => {
  async function enrolled() {
    const at = hub();
    const member = await new Member().start();
    const dashboard = await enroll(at, member, "dashboard");
    member.calls.length = 0;
    member.requests.length = 0;
    member.commands.length = 0;
    const remote = spec();
    const link = () => enrolledLink(at.dir, remote, remoteProfile(remote), "dashboard");
    return { at, member, dashboard, link };
  }
  /** Read through the link to whatever answers on `daemon`'s port; `reader` says whether a read was reached. */
  const through = (link: ReturnType<typeof enrolledLink>, daemon: Member, reader = vi.fn(async () => "read")) => ({
    reader,
    result: withLinkedDaemon(link, () => connect(daemon.port, "127.0.0.1"), reader),
  });
  /** No request this daemon ever received carried a credential. */
  const neverSentACredential = (daemon: Member) => {
    expect(daemon.calls).toEqual([]);
    expect(daemon.requests.filter((r) => r.credentialId !== undefined)).toEqual([]);
  };

  it("asks for the proof without the credential, then sends the credential on that same connection", async () => {
    const { member, dashboard, link } = await enrolled();
    const proved = await withLinkedDaemon(
      link(),
      () => connect(member.port, "127.0.0.1"),
      async (call, checked) => {
        await call("dashboard.overview", {}).catch(() => undefined);
        return checked;
      },
    );
    expect(proved.discovery.principalId).toBe(dashboard.principalId);
    expect(member.requests.map((r) => [r.path, r.credentialId])).toEqual([
      [LINK_PROOF_PATH, undefined],
      ["/rpc", dashboard.credentialId],
      ["/rpc", dashboard.credentialId],
      ["/rpc", dashboard.credentialId],
    ]);
    expect(member.calls.map((c) => c.method)).toEqual(["hello", "operator.discover", "dashboard.overview"]);
    // One connection: what the proof said is about the daemon the credential went to.
    expect(new Set(member.requests.map((r) => r.connection)).size).toBe(1);
  });

  it("refuses a daemon that now serves a different workspace, and never sends it the credential", async () => {
    const { member, link } = await enrolled();
    // The same machine, port and credentials file; another workspace behind them.
    member.workspaceId = OTHER_WORKSPACE;
    const { reader, result } = through(link(), member);
    await expect(result).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      message: expect.stringMatching(/did not prove it is the workspace enrolled .* The credential was not sent/),
      details: { reason: "scope-changed", profile: "member", purpose: "dashboard" },
    });
    expect(reader).not.toHaveBeenCalled();
    expect(member.requests.map((r) => r.path)).toEqual([LINK_PROOF_PATH]);
    neverSentACredential(member);
  });

  it("refuses another store behind the enrolled host and port, whatever workspace it claims", async () => {
    const { member, dashboard, link } = await enrolled();
    // A daemon that names the enrolled workspace but does not hold the credential's record.
    const other = await new Member().start();
    other.workspaceId = member.workspaceId;
    const { reader, result } = through(link(), other);
    await expect(result).rejects.toMatchObject({ details: { reason: "scope-changed", purpose: "dashboard" } });
    expect(reader).not.toHaveBeenCalled();
    neverSentACredential(other);
    // Nor one that holds a credential of the same principal under another id.
    await other.credentials.issue({ principal: dashboard.principalId, preset: "dashboard" });
    await expect(through(link(), other).result).rejects.toMatchObject({ details: { reason: "scope-changed" } });
    neverSentACredential(other);
  });

  it("refuses a daemon that cannot answer the proof: reads stay unavailable, and nothing is sent", async () => {
    const { member, link } = await enrolled();
    member.proof = "none";
    const { reader, result } = through(link(), member);
    await expect(result).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      message: expect.stringMatching(/did not answer the workspace proof \(HTTP 404\).* The credential was not sent/),
      details: { reason: "workspace-unconfirmed", profile: "member", purpose: "dashboard", status: 404 },
    });
    expect(reader).not.toHaveBeenCalled();
    neverSentACredential(member);
  });

  it("refuses a proof that was given for another request, and one that means nothing", async () => {
    const { member, link } = await enrolled();
    // It proves once, honestly; the nonce is this request's, so the same answer never serves again.
    member.proof = "replays";
    await expect(through(link(), member).result).resolves.toBe("read");
    member.calls.length = 0;
    member.requests.length = 0;
    await expect(through(link(), member).result).rejects.toMatchObject({ details: { reason: "scope-changed" } });
    neverSentACredential(member);
    member.proof = "garbage";
    await expect(through(link(), member).result).rejects.toMatchObject({ details: { reason: "scope-changed" } });
    neverSentACredential(member);
  });

  it("sends the credential only on the connection that proved: when that one closes, nothing is sent", async () => {
    const { member, link } = await enrolled();
    member.proof = "closes";
    const { reader, result } = through(link(), member);
    await expect(result).rejects.toThrow(/no answer from the remote daemon/);
    expect(reader).not.toHaveBeenCalled();
    expect(member.requests.map((r) => r.path)).toEqual([LINK_PROOF_PATH]);
    neverSentACredential(member);
  });

  it("still proves for a credential revoked on the member, which is then refused as revoked", async () => {
    const { member, dashboard, link } = await enrolled();
    await member.credentials.revoke(dashboard.credentialId);
    await expect(through(link(), member).result).rejects.toMatchObject({ details: { reason: "auth" } });
    expect(member.calls.map((c) => c.method)).toEqual(["hello"]);
  });

  it("gives a reader no credential to send itself: a link holds none, and only its own link is read through", async () => {
    const { member, dashboard, link } = await enrolled();
    const held = link();
    const token = readFileSync(join(dirname(held.files.enrollmentFile), dashboard.tokenFile!), "utf8").trim();
    expect(Object.keys(held).sort()).toEqual(["enrollment", "files", "profile", "purpose", "remote"]);
    expect(JSON.stringify(held)).not.toContain(token.split(".")[2]);
    // A copy, or a link put together by hand, is not an enrolled link.
    const { reader, result } = through({ ...held }, member);
    await expect(result).rejects.toMatchObject({ details: { reason: "not-enrolled", purpose: "dashboard" } });
    expect(reader).not.toHaveBeenCalled();
    expect(member.requests).toEqual([]);
  });

  it("re-enrolling does not send the credential on file to a daemon that is no longer the enrolled workspace", async () => {
    const { at, member, dashboard } = await enrolled();
    member.workspaceId = OTHER_WORKSPACE;
    const warnings: string[] = [];
    const again = await enroll(at, member, "dashboard", { hostKeys: [], warnings });
    expect(warnings.join("\n")).toMatch(/did not prove it is the workspace that was enrolled.*was not sent/);
    // What answers now was enrolled under a new credential; the old one was never sent to it.
    expect(again.credentialId).not.toBe(dashboard.credentialId);
    expect(again.workspaceId).toBe(OTHER_WORKSPACE);
    expect(member.requests.filter((r) => r.credentialId === dashboard.credentialId)).toEqual([]);
    // It is another workspace's now, so it is not revoked through this daemon either: it waits in
    // the purpose's journal for the workspace that issued it.
    expect(
      readPendingRevokes(purposeEnrollmentFile(at.dir, "member", "dashboard"), "dashboard").map((p) => p.credentialId),
    ).toEqual([dashboard.credentialId]);
  });

  it("re-enrolling sends the credential on file on the connection that proved, not to what takes the port next", async () => {
    const { at, member, dashboard } = await enrolled();
    // Another process on the member's machine answers every connection after the first.
    const taker = await new Member().start();
    const dialled: Member[] = [];
    const onFirstOnly = (pinFile: string, pinnedOnly: boolean): SshTunnel =>
      Object.assign(tunnelTo(member)(pinFile, pinnedOnly), {
        connect: () => {
          dialled.push(dialled.length === 0 ? member : taker);
          return connect(dialled.at(-1)!.port, "127.0.0.1");
        },
      });
    const again = await enroll(at, member, "dashboard", { hostKeys: [], tunnel: onFirstOnly });
    expect(again.credentialId).toBe(dashboard.credentialId);
    expect(taker.requests).toEqual([]);
    expect(new Set(member.requests.map((r) => r.connection)).size).toBe(1);
    // And when the connection that proved closes, the credential is sent nowhere.
    member.proof = "closes";
    member.requests.length = 0;
    dialled.length = 0;
    await expect(enroll(at, member, "dashboard", { hostKeys: [], tunnel: onFirstOnly })).rejects.toThrow(
      /no answer from the remote daemon/,
    );
    expect(taker.requests).toEqual([]);
    expect(member.requests.map((r) => [r.path, r.credentialId])).toEqual([[LINK_PROOF_PATH, undefined]]);
  });

  it("re-enrolling through a noisy shell, unproven: the credential on file is not sent, and the new one is taken back", async () => {
    const { at, member, dashboard } = await enrolled();
    member.proof = "garbage";
    member.shellNoise = "Welcome\n";
    member.requests.length = 0;
    const before = member.credentials.list().map((c) => c.id);
    await expect(enroll(at, member, "dashboard", { hostKeys: [] })).rejects.toThrow(/not a credential/);
    expect(member.requests.map((r) => r.credentialId)).toEqual([undefined]);
    const issued = member.credentials.list().filter((c) => !before.includes(c.id));
    expect(issued).toHaveLength(1);
    expect(issued[0]!.revokedAt).toBeTruthy();
    // The enrollment in use is as it was.
    expect(member.issuedTo(dashboard.credentialId)?.revokedAt).toBeUndefined();
    expect(at.files().filter((name) => /\.(tmp|lock|pending-revoke)$/.test(name))).toEqual([]);
  });

  it("re-enrolling reuses the credential on file once the daemon has proved it is the enrolled workspace", async () => {
    const { at, member, dashboard } = await enrolled();
    const again = await enroll(at, member, "dashboard", { hostKeys: [] });
    expect(again.credentialId).toBe(dashboard.credentialId);
    expect(member.requests.map((r) => [r.path, r.credentialId])).toEqual([
      [LINK_PROOF_PATH, undefined],
      ["/rpc", dashboard.credentialId],
      ["/rpc", dashboard.credentialId],
    ]);
    // Delegation's enrollment is what it was: it asks no proof of a member.
    member.requests.length = 0;
    await enroll(at, member, "delegation", { hostKeys: [] });
    await enroll(at, member, "delegation", { hostKeys: [] });
    expect(member.requests.filter((r) => r.path === LINK_PROOF_PATH)).toEqual([]);
  });
});

describe("the read scope is rechecked on every connection, before any read", () => {
  async function enrolled() {
    const at = hub();
    const member = await new Member().start();
    const dashboard = await enroll(at, member, "dashboard");
    member.calls.length = 0;
    member.requests.length = 0;
    return { at, member, dashboard };
  }
  const refusedBeforeAnyRead = async (at: ReturnType<typeof hub>, member: Member, says: RegExp) => {
    member.calls.length = 0;
    await expect(read(at, member, "dashboard", spec(), ["dashboard.overview"])).rejects.toMatchObject({
      code: "DELEGATION_REFUSED",
      message: expect.stringMatching(says),
      details: { reason: "scope-changed", profile: "member", purpose: "dashboard" },
    });
    // The first exchange and nothing after it: no read was asked with the credential.
    expect(member.calls.map((c) => c.method)).toEqual(["hello", "operator.discover"]);
  };

  it("refuses a credential the member widened after enrollment, and reads again once it is narrowed", async () => {
    const { at, member } = await enrolled();
    await read(at, member, "dashboard", spec(), ["dashboard.overview"]);
    expect(member.calls.map((c) => c.method)).toEqual(["hello", "operator.discover", "dashboard.overview"]);
    // The same credential id and secret; the member now grants it a control permission.
    member.alsoHolds = ["runs.control"];
    await refusedBeforeAnyRead(
      at,
      member,
      /no longer what the dashboard may hold: the credential holds runs\.control there\. Nothing was read with it/,
    );
    // Checked again on each connection, not remembered from the last one.
    await refusedBeforeAnyRead(at, member, /runs\.control/);
    member.alsoHolds = [];
    await expect(read(at, member, "dashboard", spec(), ["dashboard.overview"])).resolves.toBeTruthy();
  });

  it("refuses every permission outside the dashboard preset's reads, one at a time", async () => {
    const { at, member } = await enrolled();
    const reads = new Set<string>(PRESETS.dashboard.permissions);
    const beyond = PERMISSIONS.filter((p) => !reads.has(p));
    expect(beyond.length).toBeGreaterThan(5);
    for (const permission of beyond) {
      member.alsoHolds = [permission];
      await expect(read(at, member, "dashboard"), permission).rejects.toMatchObject({
        details: { reason: "scope-changed" },
      });
    }
  });

  it("refuses a credential the member's daemon lists a mutation for, though its permissions are unchanged", async () => {
    const { at, member } = await enrolled();
    const mutation = Object.entries(OPERATIONS).find(([, operation]) => operation.audit)![0];
    member.alsoAnswers = [mutation];
    await refusedBeforeAnyRead(at, member, new RegExp(`the credential may call .*${mutation.replace(".", "\\.")}`));
  });

  it("refuses a dashboard record whose credential was not issued by enrollment", async () => {
    const { at, member, dashboard } = await enrolled();
    const remote = spec();
    const link = enrolledLink(at.dir, remote, remoteProfile(remote), "dashboard");
    const { issued: _issued, label: _label, ...saved } = dashboard;
    const call = (method: string, params: unknown) =>
      new RemoteDaemonClient({
        connect: () => connect(member.port, "127.0.0.1"),
        token: readFileSync(join(at.remotes, dashboard.tokenFile!), "utf8").trim(),
      }).call(method, params);
    await expect(verifyLinkedDaemon(call, { ...link, enrollment: saved })).rejects.toMatchObject({
      message: expect.stringContaining("it was not issued by this enrollment"),
      details: { reason: "scope-changed" },
    });
    await expect(verifyLinkedDaemon(call, link)).resolves.toBeTruthy();
  });

  it("holds a delegation link to what delegation needs, and to exactly its workflows when they are named", async () => {
    const at = hub();
    const member = await new Member().start();
    await enroll(at, member, "delegation");
    const remote = spec();
    const link = enrolledLink(at.dir, remote, remoteProfile(remote), "delegation");
    const to = () => connect(member.port, "127.0.0.1");
    await expect(withLinkedDaemon(link, to, async () => "ok")).resolves.toBe("ok");
    await expect(withLinkedDaemon(link, to, async () => "ok", { workflows: ["build"] })).resolves.toBe("ok");
    await expect(withLinkedDaemon(link, to, async () => "ok", { workflows: ["deploy"] })).rejects.toMatchObject({
      message: expect.stringContaining("scoped to build, not deploy"),
      details: { reason: "scope-changed", profile: "member" },
    });
  });
});

describe("remotes.list and remotes.enroll with purposes (protocol 2.95)", () => {
  function source(at: ReturnType<typeof hub>, member: Member | undefined, remotes = [spec()]) {
    const config = {
      remotes,
      agents: [{ id: "b", type: "orrery-daemon", profile: "member", workflow: "build" }],
    } as unknown as Pick<OrreryConfig, "remotes" | "agents">;
    const asked: (EnrollmentPurpose | undefined)[] = [];
    let tunnels = 0;
    const s: RemotesSource = {
      configDir: at.dir,
      config: () => config,
      receiptsDir: join(at.dir, ".orrery", "delegations"),
      principal: async (purpose) => {
        asked.push(purpose);
        return principalFor(purpose ?? "delegation");
      },
      admitted: () => true,
      tunnel: (pinFile, pinnedOnly) => {
        tunnels++;
        if (!member) throw new Error("no tunnel may be opened");
        return tunnelTo(member)(pinFile, pinnedOnly);
      },
    };
    return { model: remotesModel(s), asked, tunnels: () => tunnels };
  }

  it("is version 2.95 or later", () => {
    expect(PROTOCOL_VERSION.major).toBe(2);
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(95);
  });

  it("with the flag off, rows are what they were and the dashboard purpose is refused by name", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const at = hub();
    const { model, asked, tunnels } = source(at, undefined);
    const listed = model.list();
    expect(Object.keys(listed.remotes[0]!)).not.toContain("purposes");
    expect(listed.remotes[0]).toEqual({
      id: "member",
      name: "Member",
      destination: "ops@member.example",
      workflows: ["build"],
      pinned: [],
      jumpPinned: [],
      credentialSaved: false,
      enrollment: { state: "none" },
    });
    await expect(model.enroll({ id: "member", purpose: "dashboard", hostKeys: ["SHA256:x"] })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("ORRERY_EXPERIMENTAL=daemon-dashboard"),
    });
    // Before the remote is looked up, any principal asked or any host contacted.
    await expect(model.enroll({ id: "nowhere", purpose: "dashboard" })).rejects.toMatchObject({
      message: expect.stringContaining("daemon-dashboard"),
    });
    expect([asked, tunnels(), at.files()]).toEqual([[], 0, []]);
  });

  it("with the purpose left out, enrolls for delegation as before, flag on or off", async () => {
    for (const flag of ["", "daemon-dashboard"]) {
      vi.stubEnv("ORRERY_EXPERIMENTAL", flag);
      const at = hub();
      const member = await new Member().start();
      const { model, asked } = source(at, member);
      const answer = await model.enroll({ id: "member", hostKeys: [member.fingerprint] });
      expect(answer.remote.enrollment).toMatchObject({ state: "enrolled", issued: true });
      expect(asked).toEqual([undefined]);
      expect(at.files().some((name) => name.includes(".dashboard."))).toBe(false);
      expect(member.commands[0]).toEqual(expect.arrayContaining(["--preset", "client", "--workflow-scope", "build"]));
    }
  });

  it("enrolls for the dashboard and reports its state on the row: credential id and expiry, never a token", async () => {
    const at = hub();
    const member = await new Member().start();
    const { model, asked } = source(at, member);
    expect(model.list().remotes[0]!.purposes).toEqual({ dashboard: { state: "none" } });
    const binding = model.binding({ id: "member" }).binding;

    const answer = await model.enroll({ id: "member", purpose: "dashboard", hostKeys: [member.fingerprint] });
    expect(asked).toEqual(["dashboard"]);
    const record = readEnrollment(purposeEnrollmentFile(at.dir, "member", "dashboard"), "dashboard")!;
    const row = RemotesListResultSchema.parse(model.list()).remotes[0]!;
    expect(row).toEqual(answer.remote);
    expect(row.purposes).toEqual({
      dashboard: {
        state: "enrolled",
        workspaceId: WORKSPACE,
        principalId: principalFor("dashboard"),
        credentialId: record.credentialId,
        enrolledAt: record.enrolledAt,
        expiresAt: record.expiresAt,
        routeCurrent: true,
      },
    });
    // Delegation's own state on the row is untouched: it was never enrolled.
    expect(row.enrollment).toEqual({ state: "none" });
    expect(row.credentialSaved).toBe(false);
    const secret = at.read(record.tokenFile!).trim().split(".")[2]!;
    expect(JSON.stringify([answer, model.list(), model.binding({ id: "member" })])).not.toContain(secret);
    // What was reviewed includes it: the binding moved.
    expect(model.binding({ id: "member" }).binding).not.toBe(binding);
  });

  it("reports a changed route and an unreadable record on the row", async () => {
    const at = hub();
    const member = await new Member().start();
    await enroll(at, member, "dashboard");
    const moved = source(at, member, [spec({ destination: "ops@elsewhere.example" })]).model.list().remotes[0]!;
    expect(moved.purposes!.dashboard).toMatchObject({ state: "enrolled", routeCurrent: false });
    writeFileSync(purposeEnrollmentFile(at.dir, "member", "dashboard"), "{");
    expect(source(at, member).model.list().remotes[0]!.purposes).toEqual({ dashboard: { state: "unreadable" } });
  });

  it("takes no pasted credential for the dashboard, and no expiry for delegation", async () => {
    const pasted = `orca1.abcdefghijkl.${"a".repeat(43)}`;
    expect(
      RemotesEnrollParamsSchema.safeParse({ id: "member", purpose: "dashboard", credential: pasted }).success,
    ).toBe(false);
    expect(RemotesEnrollParamsSchema.safeParse({ id: "member", expiresAt: "2027-06-01T00:00:00.000Z" }).success).toBe(
      false,
    );
    // The coordinator's purpose is on the wire since #1898 (2.89), and takes no pasted credential either.
    expect(RemotesEnrollParamsSchema.safeParse({ id: "member", purpose: "coordinator" }).success).toBe(true);
    expect(
      RemotesEnrollParamsSchema.safeParse({ id: "member", purpose: "coordinator", credential: pasted }).success,
    ).toBe(false);
    expect(
      RemotesEnrollParamsSchema.safeParse({ id: "member", purpose: "dashboard", expiresAt: "2027-06-01T00:00:00.000Z" })
        .success,
    ).toBe(true);
    // And the model refuses them itself, whatever parsed the request.
    const at = hub();
    const { model, tunnels } = source(at, undefined);
    await expect(
      model.enroll({ id: "member", purpose: "dashboard", credential: pasted } as never),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringContaining("issued by the remote") });
    await expect(model.enroll({ id: "member", expiresAt: "2027-06-01T00:00:00.000Z" })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("does not expire"),
    });
    expect([tunnels(), at.files()]).toEqual([0, []]);
  });

  it("holds a dashboard enrollment to the reviewed binding, contacting nothing when the remote changed", async () => {
    const at = hub();
    const member = await new Member().start();
    const remotes = [spec()];
    const { model, tunnels, asked } = source(at, member, remotes);
    const reviewed = model.binding({ id: "member" }).binding;
    remotes[0] = spec({ destination: "ops@elsewhere.example" });
    await expect(
      model.enroll({ id: "member", purpose: "dashboard", hostKeys: [member.fingerprint], expect: reviewed }),
    ).rejects.toMatchObject({ code: "DELEGATION_REFUSED", details: { reason: "remote-changed" } });
    expect([tunnels(), asked, at.files()]).toEqual([0, [], []]);
  });

  it("audits the enrollment with the remote id as its only target", async () => {
    const audit = new MemoryAuditSink();
    const resolver: ResourceResolver = {
      run: async () => undefined,
      inputRun: async () => undefined,
      artifactRun: async () => undefined,
      claimRun: async () => undefined,
      workflowExists: () => false,
    };
    const authorizer = new Authorizer({ resolver, ownership: new OwnershipStore(), audit });
    const table: MethodTable = {
      "remotes.enroll": {
        params: RemotesEnrollParamsSchema,
        handle: async () => ({ ok: true }),
      } as never,
    };
    const owner: Principal = {
      id: "owner",
      kind: "credential",
      credentialId: "cred-owner",
      permissions: new Set(PERMISSIONS),
      scope: { workflows: "*", runs: "all" },
    };
    const ctx: MethodContext = { orreryVersion: "0.0.0", capabilities: [] };
    await authorizer.guard(table)["remotes.enroll"]!.handle(
      {
        id: "member",
        purpose: "dashboard",
        hostKeys: [`SHA256:${"A".repeat(43)}`],
        jumpHostKeys: [],
        rotate: true,
        expiresAt: "2027-06-01T00:00:00.000Z",
      },
      bindPrincipal(ctx, owner, { transport: "http" }),
    );
    const record = audit.records.find((r) => r.operation === "remotes.enroll");
    expect(record).toMatchObject({ outcome: "succeeded", target: { id: "member" } });
    expect(Object.keys(record!.target!)).toEqual(["id"]);
    expect(JSON.stringify(record)).not.toMatch(/dashboard|SHA256|2027-06-01T00:00:00\.000Z/);
  });
});

describe("a remote's changes as the daemon's remote.changed record (#1947)", () => {
  it("tells reachability when it changes and every refused step, by fixed code and ids only", async () => {
    const at = hub();
    const member = await new Member().start();
    const delegation = await enroll(at, member, "delegation");
    const changes: RemoteChange[] = [];
    let down = false;
    const remote = spec();
    const factory = delegatingSessionFactory(
      async () => {
        throw new Error("not a delegated agent");
      },
      {
        remotes: () => [remote],
        configDir: at.dir,
        receiptsDir: join(at.dir, ".orrery", "delegations"),
        tunnel: (_profile, files) => {
          const tunnel = tunnelTo(member)(files.knownHostsFile, true);
          if (!down) return tunnel;
          return Object.assign(Object.create(tunnel) as SshTunnel, {
            open: async () => {
              throw new Error("ssh: connect to host member.example port 22: Connection refused");
            },
            close: async () => undefined,
          });
        },
        onRemoteChanged: (change) => void changes.push(change),
      },
    );
    const open = (profile = "member") =>
      factory({
        agent: AgentSpecSchema.parse({ id: "remote", type: "orrery-daemon", profile, workflow: "build" }),
        host: new LocalHost({ id: "local", type: "local" }),
        cwd: at.dir,
        origin: { runId: "run_parent" },
      }).then((session) => session.close());

    await open();
    await open(); // still reachable: not told again
    down = true;
    await expect(open()).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
    await expect(open()).rejects.toMatchObject({ code: "AGENT_TRANSPORT" });
    down = false;
    await open();
    await member.credentials.revoke(delegation.credentialId);
    await expect(open()).rejects.toMatchObject({ code: "DELEGATION_REFUSED" });
    await expect(open("nowhere")).rejects.toMatchObject({ code: "DELEGATION_REFUSED" });
    expect(changes).toEqual([
      { remoteId: "member", state: "reachable" },
      { remoteId: "member", state: "unreachable", reasonCode: "ssh-failed" },
      { remoteId: "member", state: "reachable" },
      { remoteId: "member", state: "refused", reasonCode: "auth", runId: "run_parent" },
      { remoteId: "nowhere", state: "refused", reasonCode: "profile-invalid", runId: "run_parent" },
    ]);
    // Nothing of an address, a message or what the remote said.
    const text = JSON.stringify(changes);
    for (const word of ["member.example", "ops@", "Connection refused", "credential"]) expect(text).not.toContain(word);
  });

  it("a listener that throws changes nothing about the open", async () => {
    const at = hub();
    const member = await new Member().start();
    await enroll(at, member, "delegation");
    const factory = delegatingSessionFactory(async () => Promise.reject(new Error("unused")), {
      remotes: () => [spec()],
      configDir: at.dir,
      receiptsDir: join(at.dir, ".orrery", "delegations"),
      tunnel: (_profile, files) => tunnelTo(member)(files.knownHostsFile, true),
      onRemoteChanged: () => {
        throw new Error("listener failed");
      },
    });
    const session = await factory({
      agent: AgentSpecSchema.parse({ id: "remote", type: "orrery-daemon", profile: "member", workflow: "build" }),
      host: new LocalHost({ id: "local", type: "local" }),
      cwd: at.dir,
    });
    await session.close();
  });
});

describe("what an enrollment that was killed leaves behind", () => {
  const ASIDE = "3f2b8a52-6f0e-4c4e-9f7b-0d6f1c1e2a3b.tmp";

  it("is cleared by the next one: a copy of a credential, for this remote only", async () => {
    const at = hub();
    const member = await new Member().start();
    await enroll(at, member, "delegation");
    const left = [`member.AAAAAAAAAAAA.token.${ASIDE}`, `member.dashboard.json.${ASIDE}`];
    // A credential id may begin like a purpose.
    left.push(`member.dashboardABC.token.${ASIDE}`, `member.dashboard.delegationAB.token.${ASIDE}`);
    const kept = [`member-2.AAAAAAAAAAAA.token.${ASIDE}`, "member.notes.tmp", `member.dashboardABC.json.${ASIDE}`];
    for (const name of [...left, ...kept]) writeFileSync(join(at.remotes, name), "secret");
    await enroll(at, member, "delegation", { hostKeys: [] });
    for (const name of left) expect(at.files()).not.toContain(name);
    for (const name of kept) expect(at.files()).toContain(name);
  });

  it("holds no copy of what could not be put in place", async () => {
    const at = hub();
    const member = await new Member().start();
    // The rename that publishes the record fails: a folder stands where the record goes by then.
    const beforeCommit = async () => {
      mkdirSync(join(at.remotes, "member.dashboard.json", "in-the-way"), { recursive: true });
    };
    await expect(enroll(at, member, "dashboard", { beforeCommit })).rejects.toThrow(/member\.dashboard\.json/);
    expect(at.files().filter((name) => name.endsWith(".tmp"))).toEqual([]);
  });

  it("does not take over a lock this process does hold", async () => {
    const at = hub();
    const member = await new Member().start();
    let second: Promise<unknown> | undefined;
    await enroll(at, member, "delegation", {
      beforeCommit: async () => {
        expect(enrollmentInProgress(join(at.remotes, "member.json"))).toBe(true);
        second = enroll(at, member, "dashboard");
        await expect(second).rejects.toMatchObject({ details: { reason: "enrollment-in-progress" } });
      },
    });
    expect(second).toBeDefined();
  });

  it("takes over a lock only when its process on this host is gone", async () => {
    const at = hub();
    const member = await new Member().start();
    mkdirSync(at.remotes, { recursive: true });
    const lock = join(at.remotes, "member.json.lock");
    const since = new Date().toISOString();
    const gone = spawnSync(process.execPath, ["-e", ""]).pid;
    const old = new Date(Date.now() - 24 * 60 * 60_000);
    for (const held of [
      // Whoever made one that names nobody may only be suspended, however old it is.
      "",
      '{"pid":12',
      JSON.stringify({ pid: process.ppid, host: hostname(), since, nonce: "live" }),
      // This process's own id: another container with the same host name can have it too.
      JSON.stringify({ pid: process.pid, host: hostname(), since, nonce: "not-ours" }),
      JSON.stringify({ pid: gone, host: "elsewhere", since, nonce: "another-host" }),
    ]) {
      writeFileSync(lock, held);
      utimesSync(lock, old, old);
      expect(enrollmentInProgress(join(at.remotes, "member.json")), held).toBe(true);
      await expect(enroll(at, member, "delegation"), held).rejects.toMatchObject({
        details: { reason: "enrollment-in-progress" },
        message: expect.stringContaining(`remove ${lock}`) as string,
      });
      expect(readFileSync(lock, "utf8")).toBe(held);
      rmSync(lock);
    }
    expect(member.credentials.list()).toEqual([]);
    writeFileSync(lock, JSON.stringify({ pid: gone, host: hostname(), since, nonce: "gone" }));
    expect(enrollmentInProgress(join(at.remotes, "member.json"))).toBe(false);
    await enroll(at, member, "delegation");
    expect(at.files().filter((name) => name.includes(".lock"))).toEqual([]);
  });

  it("counts a lock it cannot read as held: nothing is sent", async () => {
    const at = hub();
    const member = await new Member().start();
    const lock = join(at.remotes, "member.json.lock");
    expect(enrollmentInProgress(join(at.remotes, "member.json"))).toBe(false);
    mkdirSync(lock, { recursive: true });
    expect(enrollmentInProgress(join(at.remotes, "member.json"))).toBe(true);
    await expect(enroll(at, member, "delegation")).rejects.toMatchObject({
      details: { reason: "enrollment-in-progress" },
    });
    expect(member.requests).toEqual([]);
    expect(member.credentials.list()).toEqual([]);
  });

  it("never shows a lock without its owner, and refuses one whose writer was held up before publishing it", async () => {
    const at = hub();
    const member = await new Member().start();
    const lock = join(at.remotes, "member.json.lock");
    const other = JSON.stringify({ pid: process.ppid, host: hostname(), since: "", nonce: "the-other" });
    const { linkSync: link } = await vi.importActual<typeof import("node:fs")>("node:fs");
    vi.mocked(linkSync).mockImplementationOnce((from, to) => {
      // Held up here: its lock is written but not in place yet, and another process's enrollment starts.
      expect(to).toBe(lock);
      expect(existsSync(lock)).toBe(false);
      expect(JSON.parse(readFileSync(from, "utf8"))).toMatchObject({ pid: process.pid, host: hostname() });
      writeFileSync(lock, other);
      link(from, to);
    });
    await expect(enroll(at, member, "delegation")).rejects.toMatchObject({
      details: { reason: "enrollment-in-progress" },
    });
    // Refused before any credential work, and the other's lock is untouched.
    expect(member.credentials.list()).toEqual([]);
    expect(at.files()).toEqual(["member.json.lock"]);
    expect(readFileSync(lock, "utf8")).toBe(other);
  });

  it("locks just as exclusively where the file system has no hard links", async () => {
    const at = hub();
    const member = await new Member().start();
    const none = () => {
      throw Object.assign(new Error("operation not permitted"), { code: "EPERM" });
    };
    vi.mocked(linkSync).mockImplementationOnce(none).mockImplementationOnce(none);
    await enroll(at, member, "delegation", {
      beforeCommit: async () => {
        await expect(enroll(at, member, "dashboard")).rejects.toMatchObject({
          details: { reason: "enrollment-in-progress" },
        });
      },
    });
    expect(at.files().filter((name) => /\.(lock|tmp)/.test(name))).toEqual([]);
  });
});
