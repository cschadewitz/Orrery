/**
 * Agent-designed UI's first two reads over the daemon (#1965): `ui.catalog` and
 * `ui.views.validate` through the real transports and guard, behind the incubating flag
 * `agent-ui` and the permission `ui.read`. Synthetic credentials only.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import {
  DISCOVERY_ADDED_AFTER_2_36,
  PROTOCOL_VERSION,
  UI_CATALOG_METHOD,
  UI_DATA_SOURCES,
  UI_EXAMPLE_SPEC,
  UI_LIMITS,
  UI_CATALOG_METHODS,
  UI_VIEWS_VALIDATE_METHOD,
  UiCatalogResultSchema,
  UiViewsValidateResultSchema,
  legacyOperations,
  uiCatalog,
  validateUiSpec,
} from "@orrery/protocol";
import { ControlModel, methodsFor, ReadModel, startDaemon } from "@orrery/daemon";
import {
  CredentialStore,
  OPERATIONS,
  OwnershipStore,
  PRESETS,
  UI_PERMISSIONS,
  WORKSPACE_PERMISSIONS,
  CredentialRecordSchema,
  grantedPermissions,
  orchestratorResolver,
  ownerPresetPermissions,
} from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; message?: string };
};

const fixture = (file: string): unknown =>
  JSON.parse(
    readFileSync(fileURLToPath(new URL(`../../protocol/fixtures/agent-ui-v1/${file}`, import.meta.url)), "utf8"),
  );

const closers: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(options: { flag?: boolean; readOnly?: boolean } = {}) {
  // The flag decides what an owner credential is issued with, so it is set before any is.
  vi.stubEnv("ORRERY_EXPERIMENTAL", options.flag === false ? "" : "agent-ui");
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const preset = async (principal: string, name: "owner" | "operator" | "viewer" | "client") =>
    (await credentials.issue({ principal, preset: name })).token;
  const tokens = {
    owner: await preset("laptop", "owner"),
    operator: await preset("ops", "operator"),
    viewer: await preset("viewer", "viewer"),
    client: await preset("bot", "client"),
    // The view grant by name on a restricted scope: an outside agent that may read nothing else.
    designer: (
      await credentials.issue({
        principal: "designer",
        permissions: ["ui.read"],
        scope: { workflows: ["build"], runs: "owned" },
      })
    ).token,
  };
  const daemon = await startDaemon({
    capabilities: ["runs.read", ...(options.readOnly ? [] : ["runs.control" as const])],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator: orc, reads }) }),
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(() => daemon.close());
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const methodsOf = async (token: string) =>
    (await call(token, "hello", { client: "test", protocol: PROTOCOL_VERSION })).result!.methods as string[];
  /** One request over the socket transport. */
  const overSocket = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    closers.push(() => socket.close());
    await new Promise<void>((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("error", reject);
    });
    return new Promise<Answer>((resolve) => {
      socket.on("message", (bytes: Buffer) => {
        const frame = JSON.parse(bytes.toString("utf8")) as Answer & { kind: string; id?: number };
        if (frame.kind === "response" && frame.id === 7) resolve(frame);
      });
      socket.send(JSON.stringify({ kind: "request", id: 7, method, params }));
    });
  };
  return { call, methodsOf, overSocket, tokens, credentials };
}

describe("with the agent-ui flag off", () => {
  it("lists neither method, and answers neither, even to the owner", async () => {
    const { call, methodsOf, tokens } = await setup({ flag: false });
    const methods = await methodsOf(tokens.owner);
    for (const method of UI_CATALOG_METHODS) expect(methods).not.toContain(method);
    // The owner credential was issued without the grant, so the guard refuses before dispatch.
    for (const method of UI_CATALOG_METHODS) {
      const answer = await call(tokens.owner, method, method === UI_VIEWS_VALIDATE_METHOD ? { spec: {} } : {});
      expect(answer.ok).toBe(false);
      expect(answer.error!.code).toBe("AUTH_FORBIDDEN");
    }
  });

  it("answers an unknown method to a credential that holds the grant by name", async () => {
    const { call, methodsOf, tokens } = await setup({ flag: false });
    expect(await methodsOf(tokens.designer)).not.toContain(UI_CATALOG_METHOD);
    const answer = await call(tokens.designer, UI_CATALOG_METHOD);
    expect(answer.ok).toBe(false);
    expect(answer.error!.code).toBe("PROTOCOL_METHOD");
  });

  it("issues an owner credential without the grant", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    expect(ownerPresetPermissions()).not.toContain("ui.read");
    vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui");
    expect(ownerPresetPermissions()).toContain("ui.read");
    // Another feature's flag does not bring it, nor does the incubating switch since promotion.
    vi.stubEnv("ORRERY_EXPERIMENTAL", "tailnet-hosts");
    vi.stubEnv("ORRERY_INCUBATING", "agent-ui");
    expect(ownerPresetPermissions()).not.toContain("ui.read");
    // No preset holds it as written: only the owner's, as issued with the flag on.
    for (const name of ["owner", "operator", "viewer", "client"] as const)
      expect(PRESETS[name].permissions).not.toContain("ui.read");
  });
});

describe("ui.catalog", () => {
  it("answers the owner with the registries this build enforces", async () => {
    const { call, methodsOf, tokens } = await setup();
    expect(await methodsOf(tokens.owner)).toEqual(expect.arrayContaining([...UI_CATALOG_METHODS]));
    const answer = await call(tokens.owner, UI_CATALOG_METHOD);
    expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
    const catalog = UiCatalogResultSchema.parse(answer.result);
    const { asOf, ...body } = catalog;
    expect(Number.isNaN(Date.parse(asOf))).toBe(false);
    expect(body).toEqual(JSON.parse(JSON.stringify(uiCatalog())));
    expect(catalog.limits).toEqual(UI_LIMITS);
    expect(catalog.sources.map((source) => source.id).sort()).toEqual(Object.keys(UI_DATA_SOURCES).sort());
    // The example it hands an agent is a spec it would accept.
    expect(validateUiSpec(catalog.example)).toMatchObject({ ok: true, warnings: [] });
    expect(catalog.example).toEqual(UI_EXAMPLE_SPEC);
  });

  it("answers the same over the socket", async () => {
    const { call, overSocket, tokens } = await setup();
    const http = await call(tokens.owner, UI_CATALOG_METHOD);
    const socket = await overSocket(tokens.owner, UI_CATALOG_METHOD);
    expect(socket.ok).toBe(true);
    const strip = ({ asOf: _asOf, ...rest }: Record<string, unknown>) => rest;
    expect(strip(socket.result!)).toEqual(strip(http.result!));
  });

  it("refuses params it does not take", async () => {
    const { call, tokens } = await setup();
    const answer = await call(tokens.owner, UI_CATALOG_METHOD, { verbose: true });
    expect(answer.ok).toBe(false);
    expect(answer.error!.code).toBe("PROTOCOL_MESSAGE");
  });

  it("is refused to a credential without ui.read, and no bounded preset holds it", async () => {
    const { call, methodsOf, tokens } = await setup();
    for (const token of [tokens.operator, tokens.viewer, tokens.client]) {
      const methods = await methodsOf(token);
      for (const method of UI_CATALOG_METHODS) expect(methods).not.toContain(method);
      const answer = await call(token, UI_CATALOG_METHOD);
      expect(answer.ok).toBe(false);
      expect(answer.error!.code).toBe("AUTH_FORBIDDEN");
      const validate = await call(token, UI_VIEWS_VALIDATE_METHOD, { spec: UI_EXAMPLE_SPEC });
      expect(validate.error!.code).toBe("AUTH_FORBIDDEN");
    }
  });

  it("answers a restricted credential that holds ui.read by name, and nothing more", async () => {
    const { call, methodsOf, tokens } = await setup();
    const methods = await methodsOf(tokens.designer);
    expect(methods).toEqual(expect.arrayContaining([...UI_CATALOG_METHODS]));
    expect((await call(tokens.designer, UI_CATALOG_METHOD)).ok).toBe(true);
    // The grant reads no run, plan or agent: every source's own method stays refused.
    for (const source of Object.values(UI_DATA_SOURCES)) {
      expect(methods, source.method).not.toContain(source.method);
      const answer = await call(tokens.designer, source.method, {});
      expect(answer.ok, source.method).toBe(false);
      expect(answer.error!.code, source.method).toBe("AUTH_FORBIDDEN");
    }
  });

  it("is answered by a read-only daemon", async () => {
    const { call, methodsOf, tokens } = await setup({ readOnly: true });
    expect(await methodsOf(tokens.owner)).toEqual(expect.arrayContaining([...UI_CATALOG_METHODS]));
    expect((await call(tokens.owner, UI_CATALOG_METHOD)).ok).toBe(true);
    expect((await call(tokens.owner, UI_VIEWS_VALIDATE_METHOD, { spec: UI_EXAMPLE_SPEC })).ok).toBe(true);
  });
});

describe("ui.views.validate", () => {
  it("accepts every valid fixture and answers the spec it read", async () => {
    const { call, tokens } = await setup();
    const manifest = fixture("manifest.json") as { valid: { file: string; warnings: string[] }[] };
    for (const { file, warnings } of manifest.valid) {
      const spec = fixture(file);
      const answer = await call(tokens.owner, UI_VIEWS_VALIDATE_METHOD, { spec });
      expect(answer.ok, file).toBe(true);
      const result = UiViewsValidateResultSchema.parse(answer.result);
      expect(result.valid, file).toBe(true);
      if (!result.valid) continue;
      expect(result.spec, file).toEqual(spec);
      expect(result.warnings.map((warning) => warning.code).sort(), file).toEqual([...warnings].sort());
    }
  });

  it("answers every invalid fixture with its issue codes, as a result and not an error", async () => {
    const { call, tokens } = await setup();
    const manifest = fixture("manifest.json") as { invalid: { file: string; codes: string[] }[] };
    expect(manifest.invalid.length).toBeGreaterThan(40);
    for (const { file, codes } of manifest.invalid) {
      const answer = await call(tokens.owner, UI_VIEWS_VALIDATE_METHOD, { spec: fixture(file) });
      expect(answer.ok, file).toBe(true);
      const result = UiViewsValidateResultSchema.parse(answer.result);
      expect(result.valid, file).toBe(false);
      if (result.valid) continue;
      expect([...new Set(result.issues.map((issue) => issue.code))].sort(), file).toEqual([...new Set(codes)].sort());
      for (const issue of result.issues) expect(issue.message.length, file).toBeGreaterThan(0);
    }
  });

  it("answers the same over the socket", async () => {
    const { overSocket, tokens } = await setup();
    const good = await overSocket(tokens.owner, UI_VIEWS_VALIDATE_METHOD, { spec: UI_EXAMPLE_SPEC });
    expect(UiViewsValidateResultSchema.parse(good.result)).toMatchObject({ valid: true, warnings: [] });
    const bad = await overSocket(tokens.owner, UI_VIEWS_VALIDATE_METHOD, {
      spec: fixture("invalid/unknown-kind-button.json"),
    });
    expect(UiViewsValidateResultSchema.parse(bad.result)).toMatchObject({ valid: false });
  });

  it("treats what it is given as data: a spec that is not one is an answer", async () => {
    const { call, tokens } = await setup();
    for (const spec of [null, 7, "{}", [], { root: { kind: "script", src: "https://example.invalid/x.js" } }]) {
      const answer = await call(tokens.owner, UI_VIEWS_VALIDATE_METHOD, { spec });
      expect(answer.ok, JSON.stringify(spec)).toBe(true);
      expect(UiViewsValidateResultSchema.parse(answer.result).valid, JSON.stringify(spec)).toBe(false);
    }
    // A spec past the size limit is refused by the limit, without its content being read back.
    const big = { ...(UI_EXAMPLE_SPEC as object), summary: "x".repeat(UI_LIMITS.specBytes) };
    const answer = await call(tokens.owner, UI_VIEWS_VALIDATE_METHOD, { spec: big });
    const result = UiViewsValidateResultSchema.parse(answer.result);
    expect(result).toMatchObject({ valid: false, issues: [{ code: "too-large" }] });
    expect(JSON.stringify(result).length).toBeLessThan(1000);
  });

  it("refuses params beside the spec", async () => {
    const { call, tokens } = await setup();
    const answer = await call(tokens.owner, UI_VIEWS_VALIDATE_METHOD, { spec: UI_EXAMPLE_SPEC, save: true });
    expect(answer.ok).toBe(false);
    expect(answer.error!.code).toBe("PROTOCOL_MESSAGE");
  });
});

describe("the ui.read grant", () => {
  it("is what both methods need, and writes nothing", () => {
    for (const method of UI_CATALOG_METHODS) {
      expect(OPERATIONS[method], method).toEqual({ permission: "ui.read", resource: "none" });
      expect(DISCOVERY_ADDED_AFTER_2_36, method).toContain(method);
    }
    expect(legacyOperations([...UI_CATALOG_METHODS, "runs.list"])).toEqual(["runs.list"]);
    expect(UI_PERMISSIONS).toContain("ui.read");
    // Not workspace-wide: it shows nothing of the workspace, so a restricted scope may hold it.
    for (const permission of UI_PERMISSIONS) expect(WORKSPACE_PERMISSIONS).not.toContain(permission);
  });

  it("names, for every data source, a method the daemon guards under the same permission", () => {
    for (const [id, source] of Object.entries(UI_DATA_SOURCES)) {
      const operation = OPERATIONS[source.method];
      expect(operation, id).toBeDefined();
      expect(operation!.permission, id).toBe(source.permission);
      // A view reads; no source goes through a method the daemon audits as a change.
      expect(operation!.audit, id).toBeUndefined();
    }
  });

  it("is kept apart from a record's permissions, so an earlier release still reads the file", async () => {
    const { credentials } = await setup();
    const records = credentials.list();
    const owner = records.find((record) => record.principal === "laptop")!;
    const designer = records.find((record) => record.principal === "designer")!;
    for (const record of [owner, designer]) {
      expect(record.permissions).not.toContain("ui.read");
      expect(record.uiPermissions).toContain("ui.read");
      expect(grantedPermissions(record)).toContain("ui.read");
    }
    expect(designer.uiPermissions).toEqual(["ui.read"]);
    // A record that names it only in `permissions` (hand-edited) grants nothing by it.
    // (Only the ui grant is asserted: with other flags on, the owner's other grant fields stay.)
    const handEdited = grantedPermissions({
      ...owner,
      permissions: ["runs.read", "ui.read"],
      uiPermissions: undefined,
    });
    expect(handEdited).toContain("runs.read");
    expect(handEdited).not.toContain("ui.read");
    const viewer = records.find((record) => record.principal === "viewer")!;
    expect(viewer.uiPermissions).toBeUndefined();
    expect(grantedPermissions(viewer)).not.toContain("ui.read");
  });

  it("reads a record that names a ui grant this build does not know as holding none by it", () => {
    // What a build before the grants were split wrote for an owner: `ui.write` is no longer a name.
    const stored = {
      id: "old000000001",
      principal: "laptop",
      secretSha256: "0".repeat(64),
      permissions: ["runs.read"],
      scope: { workflows: "*", runs: "all" },
      uiPermissions: ["ui.read", "ui.write", "ui.everything"],
      createdAt: "2026-12-01T00:00:00.000Z",
    };
    const parsed = CredentialRecordSchema.safeParse(stored);
    // The file is still read, and the unknown names grant nothing: no write of any kind.
    expect(parsed.success).toBe(true);
    if (!parsed.success) return;
    expect(parsed.data.uiPermissions).toEqual(["ui.read"]);
    expect(grantedPermissions(parsed.data)).toEqual(["runs.read", "ui.read"]);
  });

  it("mounts nothing on a daemon without reads", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui");
    expect(Object.keys(methodsFor({ orreryVersion: "0.0.0", capabilities: [] }))).toEqual(["hello"]);
  });
});
