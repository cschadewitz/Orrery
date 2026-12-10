/**
 * #1934: the `hooks.trust` permission, the trust and revoke acts it allows, their audit lines,
 * trust granted with a reviewed save, and the attention items for untrusted hooks.
 */
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import { daemonHooks, parseOrreryConfig, type Logger, type OrreryConfig, type WorkflowDefinition } from "@orrery/core";
import { InMemoryWorkflowVersionStore, openHookTrustStore, type HookTrustStore } from "@orrery/store";
import { ConfigurationGenerations, type GenerationSnapshot } from "../../engine/src/configuration-generation.js";
import { ConfigModel, type HookTrustActor } from "../src/config-model.js";
import {
  changedDaemonHooks,
  CredentialStore,
  FileAuditSink,
  HookTrustAttention,
  holds,
  hookTrustContext,
  MemoryAuditSink,
  ownerPresetPermissions,
  PERMISSIONS,
  PRESETS,
  revokeHookAs,
  trustAppliedHooks,
  trustHookAs,
  UNRESTRICTED,
  type HookTrustActs,
  type Permission,
  type Principal,
} from "../src/index.js";

const posixOnly = it.skipIf(process.platform === "win32");
let base: string;
let configDir: string;
let workspace: string;
let store: HookTrustStore;
let audit: MemoryAuditSink;
let acts: HookTrustActs;

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-trust-daemon-")));
  configDir = join(base, "config");
  workspace = join(base, "workspace");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await mkdir(workspace);
  await program("notify.sh", "#!/bin/sh\necho notify\n");
  await program("audit.sh", "#!/bin/sh\necho audit\n");
  store = openHookTrustStore(join(base, "store"));
  audit = new MemoryAuditSink();
  acts = { store, audit, transport: "socket", now: () => new Date("2026-12-10T00:00:00.000Z") };
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true });
});

async function program(name: string, text: string): Promise<void> {
  await writeFile(join(configDir, "hooks", name), text);
  await chmod(join(configDir, "hooks", name), 0o755);
}

function config(hooks: unknown[]): OrreryConfig {
  return parseOrreryConfig({
    version: 3,
    workspace: { provider: "local", root: workspace },
    hooks: { list: hooks },
  });
}

const notify = {
  id: "notify",
  event: "run.finished",
  command: { program: "${ORRERY_HOOKS_DIR}/notify.sh", interpreter: "/bin/sh", args: ["--secret-arg-canary"] },
  env: { TOKEN_CANARY: "literal-env-canary" },
};
const auditHook = { id: "audit", event: "run.started", command: { program: "${ORRERY_HOOKS_DIR}/audit.sh" } };

function principal(permissions: readonly Permission[], scope = UNRESTRICTED): Principal {
  return { id: "laptop", kind: "credential", credentialId: "cred12345678", permissions: new Set(permissions), scope };
}

function request(cfg: OrreryConfig, index = 0) {
  return { hook: daemonHooks(cfg)[index]!, ...hookTrustContext(cfg, configDir) };
}

describe("hooks.trust (#1934)", () => {
  it("is in the owner preset only, and only while the flag is on", () => {
    expect(ownerPresetPermissions()).toContain("hooks.trust");
    vi.stubEnv("ORRERY_INCUBATING", "");
    expect(ownerPresetPermissions()).not.toContain("hooks.trust");
    for (const preset of Object.values(PRESETS))
      expect(preset.permissions as readonly string[]).not.toContain("hooks.trust");
    // A workspace-wide grant: a restricted principal never holds it.
    expect(holds(principal(["hooks.trust"], { workflows: ["deploy"], runs: "owned" }), "hooks.trust")).toBe(false);
  });

  it("is refused at issue to a restricted scope", async () => {
    const credentials = new CredentialStore();
    await expect(
      credentials.issue({ principal: "bot", permissions: ["hooks.trust"], scope: { workflows: ["x"], runs: "owned" } }),
    ).rejects.toThrow("cannot be granted to a restricted scope");
  });

  it("issued with the flag on, stays out of what a release without it reads", async () => {
    const file = join(base, "credentials.json");
    const credentials = new CredentialStore({ file });
    const owner = (await credentials.issue({ principal: "laptop", preset: "owner" })).credential.id;
    const bot = (await credentials.issue({ principal: "bot", preset: "client" })).credential.id;
    const current = credentials.current(owner);
    expect(current.ok && holds(current.principal, "hooks.trust")).toBe(true);
    // This release with the flag off reads the file and the grant it holds.
    vi.stubEnv("ORRERY_INCUBATING", "");
    const flagOff = new CredentialStore({ file }).current(owner);
    expect(flagOff.ok && flagOff.principal.permissions.has("hooks.trust")).toBe(true);
    // A release from before the permission, frozen here: its list and its non-strict record schema.
    const OLD_PERMISSIONS = PERMISSIONS.filter((p) => p !== "hooks.trust") as [string, ...string[]];
    const OldFile = z.object({
      version: z.literal(1),
      credentials: z.array(
        z.object({ id: z.string(), principal: z.string(), permissions: z.array(z.enum(OLD_PERMISSIONS)) }),
      ),
    });
    const raw = JSON.parse(await readFile(file, "utf8")) as { credentials: Record<string, unknown>[] };
    const old = OldFile.parse(raw);
    expect(old.credentials.map((c) => c.id)).toEqual([owner, bot]);
    expect(raw.credentials[0]!.hookPermissions).toEqual(["hooks.trust"]);
    expect(raw.credentials[0]!.permissions).not.toContain("hooks.trust");
    expect(JSON.stringify(raw.credentials[1])).not.toContain("hooks");
  });

  posixOnly("a credential without it can neither trust nor revoke; the refusal is audited", async () => {
    const cfg = config([notify]);
    const owner = principal(["hooks.trust"]);
    await trustHookAs(owner, request(cfg), acts);
    const without = principal(PERMISSIONS.filter((p) => p !== "hooks.trust"));
    await expect(trustHookAs(without, request(cfg), acts)).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    await expect(revokeHookAs(without, "daemon/notify", acts)).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    expect((await store.records()).map((r) => r.ref)).toEqual(["daemon/notify"]);
    expect(audit.records.slice(1).map((r) => [r.event, r.operation, r.outcome, r.target])).toEqual([
      ["authz.denied", "hooks.trust", "denied", { ref: "daemon/notify" }],
      ["authz.denied", "hooks.revoke", "denied", { ref: "daemon/notify" }],
    ]);
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(trustHookAs(owner, request(cfg), acts)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });

  posixOnly("trust and revoke lines in audit.jsonl hold ids and digests only", async () => {
    const file = join(base, "auth", "audit.jsonl");
    await mkdir(join(base, "auth"));
    const sink = new FileAuditSink(file);
    const fileActs = { ...acts, audit: sink };
    const cfg = config([notify]);
    const owner = principal(["hooks.trust"]);
    const trust = await trustHookAs(owner, request(cfg), fileActs);
    expect(await revokeHookAs(owner, "daemon/notify", fileActs)).toBe(true);
    await vi.waitFor(async () => expect((await readFile(file, "utf8")).trim().split("\n")).toHaveLength(2));
    const lines = (await readFile(file, "utf8"))
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line) as Record<string, unknown>);
    expect(lines).toEqual([
      {
        at: "2026-12-10T00:00:00.000Z",
        event: "operation",
        transport: "socket",
        actor: { principal: "laptop", kind: "credential", credential: "cred12345678" },
        operation: "hooks.trust",
        target: { ref: "daemon/notify", trustHash: trust.trustHash, programDigest: trust.programDigest },
        outcome: "succeeded",
      },
      {
        at: "2026-12-10T00:00:00.000Z",
        event: "operation",
        transport: "socket",
        actor: { principal: "laptop", kind: "credential", credential: "cred12345678" },
        operation: "hooks.revoke",
        target: { ref: "daemon/notify" },
        outcome: "succeeded",
      },
    ]);
    const text = await readFile(file, "utf8");
    for (const value of [configDir, "notify.sh", "/bin/sh", "secret-arg-canary", "literal-env-canary", "TOKEN_CANARY"])
      expect(text).not.toContain(value);
  });
});

describe("trust with a reviewed save (#1934)", () => {
  posixOnly("trusts the hooks an apply added or changed, for a principal holding hooks.trust", async () => {
    const before = config([auditHook]);
    const after = config([auditHook, notify]);
    expect(changedDaemonHooks(before, after).map((h) => h.ref)).toEqual(["daemon/notify"]);
    const owner = principal(["hooks.trust"]);
    expect(await trustAppliedHooks(owner, before, after, configDir, acts)).toEqual([
      { ref: "daemon/notify", outcome: "trusted" },
    ]);
    // `audit` was not added or changed by this save: it stays untrusted until trusted explicitly.
    const { variables } = hookTrustContext(after, configDir);
    expect((await store.check(daemonHooks(after)[0]!, variables)).trusted).toBe(false);
    expect((await store.check(daemonHooks(after)[1]!, variables)).trusted).toBe(true);
    // Changing the hook again in a later save re-trusts it in the same act.
    const changed = config([auditHook, { ...notify, timeout: 5 }]);
    expect(await trustAppliedHooks(owner, after, changed, configDir, acts)).toEqual([
      { ref: "daemon/notify", outcome: "trusted" },
    ]);
  });

  posixOnly("trusts nothing for a principal without hooks.trust, and refuses what may not be trusted", async () => {
    const before = config([]);
    const after = config([notify]);
    expect(await trustAppliedHooks(principal(["config.write"]), before, after, configDir, acts)).toEqual([]);
    expect(await store.records()).toEqual([]);
    expect(audit.records).toEqual([]);
    const inside = config([{ ...auditHook, command: { program: join(workspace, "hook.sh") } }]);
    await writeFile(join(workspace, "hook.sh"), "#!/bin/sh\n");
    expect(await trustAppliedHooks(principal(["hooks.trust"]), before, inside, configDir, acts)).toEqual([
      { ref: "daemon/audit", outcome: "refused" },
    ]);
    expect(audit.records.map((r) => [r.operation, r.outcome, r.code])).toEqual([
      ["hooks.trust", "failed", "CONFIG_INVALID"],
    ]);
  });
});

describe("config.apply grants trust in the same act (#1934)", () => {
  async function model(hookTrust: HookTrustActs) {
    const records = new Map<string, GenerationSnapshot>();
    const assets = { workflows: [], templates: [], workspaceInputs: { configDir } };
    const generations = new ConfigurationGenerations({
      store: {
        getGeneration: async (id) => records.get(id),
        putGeneration: async (id, value) => {
          records.set(id, value);
        },
      },
      workflows: new InMemoryWorkflowVersionStore(),
      loadAssets: async () => assets,
      admission: { validateStartRun: async () => {}, startRun: async () => "unused" },
    });
    // The same workspace and version as the save: only `hooks` changes, which is reloadable.
    await generations.initialize(config([]), "", assets);
    return new ConfigModel({
      configDir,
      generations,
      hookTrust: (previous, next, actor) =>
        trustAppliedHooks(actor.principal, previous, next, configDir, { ...hookTrust, transport: actor.transport }),
    });
  }
  const yaml = `version: 3
workspace: { provider: local, root: ${JSON.stringify("WORKSPACE")} }
hooks:
  list:
    - id: notify
      event: run.finished
      command: { program: "\${ORRERY_HOOKS_DIR}/notify.sh", interpreter: /bin/sh }
`;

  posixOnly(
    "trusts the applied hooks for the applying principal; validating, or no principal, trusts nothing",
    async () => {
      const configModel = await model(acts);
      const text = yaml.replace("WORKSPACE", workspace);
      const read = await configModel.get();
      const saved = await configModel.set({ document: "config", expectedRevision: "", text });
      const params = {
        expectedRevision: saved.document.revision,
        expectedGeneration: read.generation!.activeGeneration,
      };
      const owner: HookTrustActor = { principal: principal(["config.write", "hooks.trust"]), transport: "http" };
      expect((await configModel.apply({ ...params, validateOnly: true }, undefined, () => owner)).outcome).toBe(
        "validated",
      );
      expect(await store.records()).toEqual([]);
      expect((await configModel.apply(params, undefined, () => owner)).outcome).toBe("applied");
      expect((await store.records()).map((r) => [r.ref, r.by])).toEqual([["daemon/notify", "laptop"]]);
      expect(audit.records.map((r) => [r.operation, r.transport, r.outcome])).toEqual([
        ["hooks.trust", "http", "succeeded"],
      ]);
    },
  );

  posixOnly("a save applied by a principal without hooks.trust leaves its hooks untrusted", async () => {
    const configModel = await model(acts);
    const read = await configModel.get();
    const saved = await configModel.set({
      document: "config",
      expectedRevision: "",
      text: yaml.replace("WORKSPACE", workspace),
    });
    const params = { expectedRevision: saved.document.revision, expectedGeneration: read.generation!.activeGeneration };
    const editor: HookTrustActor = { principal: principal(["config.write"]), transport: "socket" };
    expect((await configModel.apply(params, undefined, () => editor)).outcome).toBe("applied");
    expect(await store.records()).toEqual([]);
    expect(audit.records).toEqual([]);
  });
});

describe("untrusted hook attention (#1934)", () => {
  posixOnly("re-hashes originals on each load; an edited program is an attention item, logged once", async () => {
    const warnings: string[] = [];
    const logger = { warn: (message: string) => warnings.push(message) } as unknown as Logger;
    const attention = new HookTrustAttention({ store, configDir, logger });
    const cfg = config([notify, { ...auditHook, enabled: false }]);
    const workflows: WorkflowDefinition[] = [];
    expect(await attention.review({ config: cfg, workflows })).toEqual([{ ref: "daemon/notify", reason: "untrusted" }]);
    await trustHookAs(principal(["hooks.trust"]), request(cfg), acts);
    expect(await attention.review({ config: cfg, workflows })).toEqual([]);
    await program("notify.sh", "#!/bin/sh\necho edited by an agent\n");
    expect(await attention.review({ config: cfg, workflows })).toEqual([
      { ref: "daemon/notify", reason: "program-changed" },
    ]);
    await attention.review({ config: cfg, workflows });
    expect(attention.items()).toEqual([{ ref: "daemon/notify", reason: "program-changed" }]);
    expect(warnings).toEqual([
      "hook daemon/notify is not trusted (untrusted); it will not run until the owner trusts it with orrery hooks trust daemon/notify",
      "hook daemon/notify is not trusted (program-changed); it will not run until the owner trusts it with orrery hooks trust daemon/notify",
    ]);
  });
});
