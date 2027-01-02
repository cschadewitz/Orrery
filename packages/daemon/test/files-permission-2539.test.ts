/**
 * Who may read a file of a run's workspace (#2539, incubating flag `remote-files`): `files.read`
 * beside seeing the run, where an artifact or a recording needs `artifacts.read` as before. The grant
 * is in three presets while the flag is on, is never added to a credential that is there already, and
 * is kept so that a release from before it still loads the file.
 */
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import { LocalHost } from "@orrery/agents";
import { featuresAt } from "@orrery/core";
import { discoveredPermissions, FILE_METHODS, legacyPermissions, type FileRef } from "@orrery/protocol";
import { Snapshots, type MethodTable } from "@orrery/daemon";
import {
  Authorizer,
  CredentialError,
  CredentialStore,
  holds,
  MemoryAuditSink,
  OwnershipStore,
  PERMISSIONS,
  PRESETS,
  presetPermissions,
  type Permission,
  type PresetName,
  type Principal,
} from "../src/auth/index.js";
import { bindPrincipal } from "../src/auth/guard.js";
import { grantedPermissions } from "../src/auth/credentials.js";
import { MOBILE_OPERATIONS, OPERATIONS } from "../src/auth/operations.js";
import { harness, putArtifact, type Harness } from "./security-harness.js";

const FLAG = "remote-files";
const on = () => vi.stubEnv("ORRERY_INCUBATING", FLAG);
const off = () => vi.stubEnv("ORRERY_INCUBATING", "");

let dir: string;
beforeEach(async () => {
  on();
  dir = await mkdtemp(join(tmpdir(), "orrery-file-grant-"));
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

const live = (credentials: CredentialStore, id: string) => {
  const current = credentials.current(id);
  return current.ok && holds(current.principal, "files.read");
};
const owned = { workflows: "*", runs: "owned" } as const;

describe("the files.read grant", () => {
  it("is in the owner, operator and client presets while the flag is on, and in no other", async () => {
    const credentials = new CredentialStore();
    const given: string[] = [];
    for (const preset of Object.keys(PRESETS) as PresetName[]) {
      expect(PRESETS[preset].permissions, preset).not.toContain("files.read");
      off();
      expect(presetPermissions(preset), preset).not.toContain("files.read");
      on();
      const { credential } = await credentials.issue({ principal: preset, preset });
      expect(credential.permissions, preset).not.toContain("files.read");
      expect(live(credentials, credential.id), preset).toBe(credential.filePermissions !== undefined);
      if (credential.filePermissions) given.push(preset);
    }
    expect(given.sort()).toEqual(["client", "operator", "owner"]);
  });

  it("is refused to a new credential while the flag is off", async () => {
    off();
    const credentials = new CredentialStore();
    await expect(credentials.issue({ principal: "bot", permissions: ["files.read"], scope: owned })).rejects.toThrow(
      CredentialError,
    );
    expect(credentials.list()).toEqual([]);
  });

  it("is never added to a credential that is there, by turning the flag on or by rotating it", async () => {
    off();
    const credentials = new CredentialStore();
    const { credential } = await credentials.issue({ principal: "laptop", preset: "client" });
    on();
    expect(live(credentials, credential.id)).toBe(false);
    const rotated = await credentials.rotate(credential.id);
    expect(rotated.credential.filePermissions).toBeUndefined();
    expect(live(credentials, rotated.credential.id)).toBe(false);
  });

  it("sleeps while the flag is off, and rotation carries it as it is", async () => {
    const credentials = new CredentialStore();
    const { credential } = await credentials.issue({ principal: "laptop", preset: "client" });
    expect(live(credentials, credential.id)).toBe(true);
    off();
    expect(live(credentials, credential.id)).toBe(false);
    const rotated = await credentials.rotate(credential.id);
    expect(rotated.credential.filePermissions).toEqual(["files.read"]);
    expect(live(credentials, rotated.credential.id)).toBe(false);
    on();
    expect(live(credentials, rotated.credential.id)).toBe(true);
  });

  it("is not a device's to hold, whatever its record lists", async () => {
    const credentials = new CredentialStore();
    const { credential } = await credentials.issue({ principal: "laptop", preset: "client" });
    const device = { ...credential, device: { id: "d1" } } as unknown as Parameters<typeof grantedPermissions>[0];
    expect(grantedPermissions(credential)).toContain("files.read");
    expect(grantedPermissions(device)).not.toContain("files.read");
    for (const method of FILE_METHODS) expect(Object.keys(MOBILE_OPERATIONS)).not.toContain(method);
  });

  it("is not held by the daemon that asks nobody who they are, started with the flag on", async () => {
    // What that principal holds is read once, when the module loads.
    vi.resetModules();
    const fresh = await import("../src/auth/principal.js");
    expect(fresh.ownerPresetPermissions()).toContain("files.read");
    expect(fresh.LOCAL_PRINCIPAL.permissions.has("artifacts.read")).toBe(true);
    expect(fresh.LOCAL_PRINCIPAL.permissions.has("files.read")).toBe(false);
  });

  it("stays out of what a release from before it reads", async () => {
    const file = join(dir, "credentials.json");
    await new CredentialStore({ file }).issue({ principal: "laptop", preset: "client" });
    const OldFile = z.object({
      version: z.literal(1),
      credentials: z.array(
        z.object({
          id: z.string(),
          permissions: z.array(z.enum(PERMISSIONS.filter((p) => p !== "files.read") as [string, ...string[]])),
        }),
      ),
    });
    const old = OldFile.parse(JSON.parse(await readFile(file, "utf8")));
    expect(old.credentials).toHaveLength(1);
    expect(JSON.stringify(old)).not.toContain("files.read");
    // A record with the grant where that release looks is not one this release writes or honours.
    const text = await readFile(file, "utf8");
    const forged = JSON.parse(text) as { credentials: Record<string, unknown>[] };
    delete forged.credentials[0]!.filePermissions;
    (forged.credentials[0]!.permissions as string[]).push("files.read");
    await writeFile(file, JSON.stringify(forged), { mode: 0o600 });
    const reread = new CredentialStore({ file });
    expect(live(reread, old.credentials[0]!.id)).toBe(false);
  });
});

describe("over HTTP", () => {
  let h: Harness;
  beforeEach(async () => {
    await mkdir(join(dir, "ws"));
    await writeFile(join(dir, "ws", "a.txt"), "text");
    h = await harness(
      {},
      undefined,
      {},
      {
        cwd: join(dir, "ws"),
        hosts: [new LocalHost({ id: "local", type: "local" })],
        files: { refuse: [], copies: new Snapshots(join(dir, "copies")) },
      },
    );
    await putArtifact(h.stores, "art", h.runs.alice);
  });
  afterEach(() => h.close());

  const a = (runId: string): FileRef => ({ kind: "workspace", runId, path: "a.txt" });
  const recorded: FileRef = { kind: "artifact", artifactId: "art" };
  const answer = async (token: string, ref: FileRef) => {
    const { body } = await h.rpc(token, "files.stat", { ref });
    return body.error?.code ?? "served";
  };
  const given = async (permissions: Permission[], principal = "alice") =>
    (await h.credentials.issue({ principal, permissions, scope: owned })).token;

  it("refuses a client credential from before the grant, and lets a new one read the runs it may see", async () => {
    off();
    const old = (await h.credentials.issue({ principal: "alice", preset: "client" })).token;
    on();
    expect(await answer(old, a(h.runs.alice))).toBe("AUTH_FORBIDDEN");
    // What it could read, it still can.
    expect(await answer(old, recorded)).toBe("served");
    expect(await answer(h.tokens.alice, a(h.runs.alice))).toBe("served");
    for (const run of [h.runs.bob, h.runs.legacy, "run_nothing"])
      expect(await answer(h.tokens.alice, a(run))).toBe("FILE_NOT_FOUND");
    expect(await answer(h.tokens.owner, a(h.runs.bob))).toBe("served");
    // Without the grant it is the same whether the run is there, and whose it is.
    const refused = await Promise.all(
      [h.runs.alice, h.runs.bob, "run_nothing"].map((run) => h.rpc(old, "files.stat", { ref: a(run) })),
    );
    expect(new Set(refused.map(({ status, body }) => JSON.stringify([status, body])))).toHaveLength(1);
  });

  it("asks for the grants of the kind that is named, and those only", async () => {
    const cases: [Permission[], workspace: string, artifact: string][] = [
      [["runs.read", "files.read"], "served", "AUTH_FORBIDDEN"],
      [["runs.read", "artifacts.read"], "AUTH_FORBIDDEN", "served"],
      [["files.read"], "AUTH_FORBIDDEN", "AUTH_FORBIDDEN"],
      [["files.read", "artifacts.read"], "AUTH_FORBIDDEN", "served"],
      [["runs.read"], "AUTH_FORBIDDEN", "AUTH_FORBIDDEN"],
      [["runs.read", "files.read", "artifacts.read"], "served", "served"],
    ];
    for (const [permissions, workspace, artifact] of cases) {
      const token = await given(permissions);
      expect([await answer(token, a(h.runs.alice)), await answer(token, recorded)], permissions.join()).toEqual([
        workspace,
        artifact,
      ]);
      const hello = await h.rpc(token, "hello", { client: "test", protocol: { major: 2, minor: 195 } });
      const { methods } = hello.body.result as { methods: string[] };
      expect(methods.includes("files.read"), permissions.join()).toBe([workspace, artifact].includes("served"));
    }
    expect(await answer(h.tokens.viewer, a(h.runs.legacy))).toBe("AUTH_FORBIDDEN");
  });

  it("stops at the next piece when the credential is revoked", async () => {
    const issued = await h.credentials.issue({ principal: "alice", preset: "client" });
    const { body } = await h.rpc(issued.token, "files.stat", { ref: a(h.runs.alice) });
    const { contentHash } = (body.result as { file: { contentHash: string } }).file;
    const piece = () => h.rpc(issued.token, "files.read", { ref: a(h.runs.alice), contentHash, offset: 0, length: 2 });
    expect((await piece()).body.error).toBeUndefined();
    await h.credentials.revoke(issued.credential.id);
    expect((await piece()).body.error?.code).toBe("AUTH_INVALID");
  });

  it("writes down who asked for a run they may not see, and for which", async () => {
    h.audit.records.length = 0;
    await answer(h.tokens.alice, a(h.runs.bob));
    expect(h.audit.records.filter((r) => r.operation === "files.stat")).toEqual([
      expect.objectContaining({
        event: "authz.denied",
        outcome: "denied",
        reason: "file-not-visible",
        // Not the path: nothing was looked up, so what it might give away is not known.
        target: { runId: h.runs.bob },
      }),
    ]);
  });

  it("is told to a client that asks what it holds, and left out of the list an earlier one reads", async () => {
    vi.stubEnv(
      "ORRERY_EXPERIMENTAL",
      featuresAt("experimental")
        .map((flag) => flag.name)
        .join(","),
    );
    vi.stubEnv("ORRERY_INCUBATING", "all");
    // An earlier client's schema takes 32 at most, and an owner with every flag on holds more.
    const all = presetPermissions("owner");
    expect(all.length).toBeGreaterThan(32);
    expect(legacyPermissions(all).length).toBeLessThanOrEqual(32);
    expect(
      discoveredPermissions({ scope: { ...owned, permissions: legacyPermissions(all), allPermissions: all } }),
    ).toEqual(all);
    expect(discoveredPermissions({ scope: { ...owned, permissions: ["runs.read"] } })).toEqual(["runs.read"]);
  });
});

describe("the guard on a file ref", () => {
  const principal = (permissions: Permission[]): Principal => ({
    id: "alice",
    kind: "credential",
    credentialId: "c1",
    permissions: new Set(permissions),
    scope: { workflows: "*", runs: "all" },
  });
  const everything = principal([...PERMISSIONS]);
  const asked = async (ref: unknown, transport: string, who = everything) => {
    const audit = new MemoryAuditSink();
    const handle = vi.fn(async () => ({ omitted: { reason: "gone", detail: "asked" } }));
    const authorizer = new Authorizer({
      resolver: {
        run: async () => ({ workflowId: "w" }),
        inputRun: async () => undefined,
        artifactRun: async () => undefined,
        claimRun: async () => undefined,
        workflowExists: () => true,
      },
      ownership: new OwnershipStore(),
      audit,
    });
    // A schema that lets everything through, so that only the guard decides.
    const table = { "files.stat": { params: z.any(), handle } } as unknown as MethodTable;
    const guarded = authorizer.guard(table);
    const context = bindPrincipal({ orreryVersion: "test", capabilities: [] }, who, { transport } as never);
    const outcome = await Promise.resolve()
      .then(() => guarded["files.stat"]!.handle({ ref }, context))
      .then(
        () => "asked",
        (error: { code: string }) => error.code,
      );
    expect(handle).toHaveBeenCalledTimes(outcome === "asked" ? 1 : 0);
    return [outcome, audit.records.at(-1)?.reason];
  };
  const workspace = { kind: "workspace", runId: "r", path: "a" };

  it("writes down a read and a listing again when the same credential comes from elsewhere", async () => {
    const audit = new MemoryAuditSink();
    const read = { outcome: "served", runId: "r", path: "a", contentHash: "h" };
    const table = {
      "files.stat": {
        params: z.any(),
        handle: async (_: unknown, context: { recordWorkspaceRead: (read: unknown) => void }) =>
          context.recordWorkspaceRead(read),
      },
      "files.list": { params: z.any(), handle: async () => ({ entries: [] }) },
    } as unknown as MethodTable;
    const resolver = {
      run: async () => ({ workflowId: "w" }),
      inputRun: async () => undefined,
      artifactRun: async () => undefined,
      claimRun: async () => undefined,
      workflowExists: () => true,
    };
    const guarded = new Authorizer({ resolver, ownership: new OwnershipStore(), audit }).guard(table);
    const from = async (transport: string, remote: string) => {
      const meta = { transport, remote } as never;
      const context = bindPrincipal({ orreryVersion: "test", capabilities: [] }, everything, meta);
      await guarded["files.stat"]!.handle({ ref: workspace }, context);
      await guarded["files.list"]!.handle({ runId: "r" }, context);
    };
    for (let twice = 0; twice < 2; twice += 1) {
      await from("http", "100.64.0.1");
      await from("http", "100.64.0.2");
      await from("socket", "100.64.0.2");
    }
    expect(audit.records.map(({ operation, transport, remote }) => `${operation} ${transport} ${remote}`)).toEqual([
      "files.stat http 100.64.0.1",
      "files.list http 100.64.0.1",
      "files.stat http 100.64.0.2",
      "files.list http 100.64.0.2",
      "files.stat socket 100.64.0.2",
      "files.list socket 100.64.0.2",
    ]);
  });

  it("refuses a kind that has no grants written down, whoever asks", async () => {
    for (const kind of ["host", "toString", "__proto__", undefined])
      expect(await asked({ kind, path: "/etc/passwd" }, "http")).toEqual([
        "AUTH_FORBIDDEN",
        "file-kind-not-inventoried",
      ]);
    expect(Object.keys(OPERATIONS["files.stat"]!.refPermissions!).sort()).toEqual(["artifact", "media", "workspace"]);
  });

  it("answers for a workspace over HTTP and a socket, and for no page, coordinator or other caller", async () => {
    for (const transport of ["http", "socket"]) expect((await asked(workspace, transport))[0]).toBe("asked");
    for (const transport of ["dashboard", "coordinator", "hook", "anything"])
      expect(await asked(workspace, transport)).toEqual(["AUTH_FORBIDDEN", "workspace-file-transport"]);
    expect((await asked({ kind: "artifact", artifactId: "a" }, "coordinator"))[0]).toBe("asked");
  });
});
