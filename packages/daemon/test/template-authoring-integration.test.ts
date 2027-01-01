/** Production authoring contracts over a disposable authenticated daemon and the actual renderer adapter. */
import { cp, lstat, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";
import { afterEach, describe, expect, it } from "vitest";
import { loadTemplates, loadWorkflows, parseOrreryConfig, sha256 } from "@orrery/core";
import { InMemoryWorkflowVersionStore } from "@orrery/store";
import {
  TemplateCatalogSchema,
  TemplateCreateResultSchema,
  type TemplateCatalog,
  type TemplateSourceCandidate,
} from "@orrery/protocol";
import { ConfigurationGenerations, type GenerationSnapshot } from "../../engine/src/configuration-generation.js";
import { launchProvenance } from "../../engine/src/configuration-provenance.js";
import { ConfigModel } from "../src/config-model.js";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";
import { DaemonClient } from "../../app/src/client/daemon-client.js";
import { callTemplate } from "../../app/src/client/template-client.js";
import { TemplateAdapter } from "../../app/renderer/src/template-authoring/adapter.js";
import { TemplateAuthoringController } from "../../app/renderer/src/template-authoring/controller.js";
import type { OrreryBridge } from "../../app/src/bridge.js";
import type { TemplateBridge } from "../../app/src/template-bridge.js";
const dirs: string[] = [],
  stops: (() => Promise<void>)[] = [];
afterEach(async () => {
  await Promise.all(stops.splice(0).map((stop) => stop()));
  await Promise.all(dirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true })));
});
const target = {
  workspaceId: "11111111-1111-4111-8111-111111111111",
  instanceId: "22222222-2222-4222-8222-222222222222",
};
const authorize = async () => {};
const flow = `# Workflow comment\nid: review-work\nname: Review work\nversion: '1'\nstart: start\nnodes:\n  start: {type: start}\n  review: {type: agent, agent: {role: reviewer}, template: sdlc/review}\n  end: {type: end}\nedges:\n  - {from: start, to: review}\n  - {from: review, to: end}\n`;
/** The fixture's workflow with its step on another template, as a new version. */
const selecting = (template: string) =>
  flow.replace("version: '1'", "version: '2'").replace("template: sdlc/review", `template: ${template}`);
async function fixture(transport = false, readOnly = false) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-template-integration-"));
  dirs.push(dir);
  await mkdir(join(dir, "templates", "partials"), { recursive: true });
  await mkdir(join(dir, "workflows"));
  await cp(resolve("templates/sdlc/review.md"), join(dir, "templates", "review.md"));
  await cp(
    resolve("templates/partials/work-item-context.md"),
    join(dir, "templates", "partials", "work-item-context.md"),
  );
  await writeFile(join(dir, "workflows", "review.yaml"), flow);
  const configText =
    "# Config comment\nagents: [{id: worker, command: synthetic, roles: [reviewer], env: {API_TOKEN: configured-secret-canary}}]\nroles: {reviewer: worker}\n";
  await writeFile(join(dir, "orrery.config.yaml"), configText);
  const config = parseOrreryConfig({
    agents: [
      { id: "worker", command: "synthetic", roles: ["reviewer"], env: { API_TOKEN: "configured-secret-canary" } },
    ],
    roles: { reviewer: "worker" },
  });
  const records = new Map<string, GenerationSnapshot>();
  const generations = new ConfigurationGenerations({
    store: {
      getGeneration: async (id) => records.get(id),
      putGeneration: async (id, value) => {
        records.set(id, value);
      },
    },
    workflows: new InMemoryWorkflowVersionStore(),
    loadAssets: async (config) => ({
      templates: (await loadTemplates(config.templates, dir)).list(),
      workflows: (await loadWorkflows(config.workflows, dir)).list(),
    }),
    admission: { validateStartRun: async () => {}, startRun: async () => "synthetic-run" },
  });
  await generations.initialize(config, sha256(configText));
  const model = new ConfigModel({ configDir: dir, generations });
  const catalog = await model.templates.read(target, authorize);
  const source = catalog.assets.find((asset) => asset.id === "sdlc/review")!;
  const sourceText = source.source.state === "available" ? source.source.text : "";
  const candidate = (text = sourceText + "\nExtra review instruction.\n"): TemplateSourceCandidate => ({
    target,
    key: source.key,
    expectedSourceRevision: source.revision,
    expectedCatalogRevision: catalog.catalogRevision,
    expectedConfigGeneration: catalog.generation,
    draftSequence: 1,
    text,
  });
  if (!transport) return { dir, model, generations, catalog, source, sourceText, candidate };
  const { orchestrator } = emptyFixture();
  const reads = new ReadModel({ orchestrator });
  const credentials = new CredentialStore();
  const owner = await credentials.issue({ principal: "owner", preset: "owner" });
  const viewer = await credentials.issue({ principal: "viewer", preset: "viewer" });
  const daemon = await startDaemon({
    identity: target,
    config: model,
    reads,
    ...(readOnly ? {} : { control: new ControlModel({ orchestrator, reads }) }),
    orreryVersion: "test",
    capabilities: [],
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orchestrator) },
  });
  stops.push(() => daemon.close());
  let token = owner.token;
  const client = new DaemonClient(daemon.url, fetch, { auth: { read: () => token, refresh: () => false } });
  const hello = await client.hello("template-integration");
  let epoch = 1;
  let methods = hello.methods;
  const bridge = {
    daemonConnection: { read: () => ({ identity: target, epoch }) },
    connection: { read: () => ({ state: "live", methods }) },
  } as unknown as OrreryBridge;
  const rpc = {
    call: async (method: string, params: unknown) => {
      try {
        return { ok: true, result: await callTemplate(client, method as never, params) };
      } catch (error) {
        return {
          ok: false,
          error: { code: (error as { error?: { code: string } }).error?.code ?? "TRANSPORT", message: "Refused" },
        };
      }
    },
  } as TemplateBridge;
  const adapter = new TemplateAdapter({ ...target, epoch }, bridge, rpc);
  return {
    dir,
    model,
    generations,
    catalog,
    source,
    sourceText,
    candidate,
    adapter,
    client,
    credentials,
    owner,
    viewer,
    bridge,
    rpc,
    setToken: (next: string) => {
      token = next;
    },
    setEpoch: () => {
      epoch++;
    },
    revokeMethods: () => {
      methods = ["hello"];
    },
  };
}

describe("production template authoring", () => {
  it("edits shipped review, derives a strict pack, previews fixtures, saves then explicitly Applies and is selected", async () => {
    const f = await fixture(true);
    const adapter = f.adapter!;
    const base = await adapter.read();
    const controller = new TemplateAuthoringController(base, adapter);
    const pinned = f.generations.current;
    controller.edit(f.source.key, f.sourceText + "\nReview {{workItem.title}}.\n");
    await controller.validate();
    expect(controller.getSnapshot().review?.errors).toEqual([]);
    await controller.publish();
    expect(controller.getSnapshot().edits).toEqual([]);
    expect(f.generations.current).toBe(pinned);
    await controller.createVariant(f.source.key, "strict");
    const variant = controller.getSnapshot().edits[0]!;
    expect(variant.text).toContain('id: "strict/sdlc/review"');
    controller.edit(variant.key, variant.text + "\nStrict instruction.\n");
    const fixtures = {
      values: { workItem: { title: "Synthetic request", acceptanceCriteria: [] } },
      artifacts: {
        spec: "Synthetic spec",
        implementation: "Synthetic implementation",
        "test-report": "Synthetic test report",
      },
    };
    await controller.preview("sdlc/review", "strict", fixtures);
    expect(controller.getSnapshot().preview).toMatchObject({ resolvedId: "strict/sdlc/review", fallback: false });
    expect(controller.getSnapshot().preview?.text).toContain("Synthetic spec");
    await controller.preview("sdlc/review", "missing", fixtures);
    expect(controller.getSnapshot().preview?.fallback).toBe(true);
    await controller.validate();
    await controller.publish();
    expect(controller.getSnapshot().blocked).toBeUndefined();
    await adapter.reviewPublication();
    expect(f.generations.current).toBe(pinned);
    await adapter.applyPublication();
    expect(f.generations.current).not.toBe(pinned);
    expect(pinned.templates.get("sdlc/review").body).not.toContain("Synthetic request");
    expect(pinned.templates.has("strict/sdlc/review")).toBe(false);
    const catalog = TemplateCatalogSchema.parse(await f.client!.call("templates.get", {}, TemplateCatalogSchema));
    // The template methods never write a workflow (#1810): the step is pointed at the variant in the file.
    expect(catalog.assignments[0]).toMatchObject({ nodeId: "review", templateId: "sdlc/review" });
    await writeFile(join(f.dir, "workflows", "review.yaml"), selecting("strict/sdlc/review"));
    await adapter.read();
    await adapter.reviewPublication();
    await adapter.applyPublication();
    const provenance = launchProvenance(
      f.generations.current,
      f.generations.current.workflows.get("review-work"),
      {},
      {},
    );
    expect(provenance.selections[0]!.template).toMatchObject({
      value: "strict/sdlc/review",
      revision: expect.stringMatching(/^[a-f0-9]{64}$/),
      partials: [{ id: "partials/work-item-context", revision: expect.any(String) }],
    });
    expect(JSON.stringify(provenance)).not.toContain("configured-secret-canary");
  });
  it("no longer serves templates.assign, which wrote a workflow file outside its draft (#1810)", async () => {
    const f = await fixture(true);
    const { methods } = await f.client!.hello("template-integration");
    expect(methods).toEqual(expect.arrayContaining(["templates.save", "templates.rename"]));
    expect(methods).not.toContain("templates.assign");
    const choice = f.catalog.assignments[0]!;
    await expect(
      f.client!.call(
        "templates.assign",
        {
          target,
          expectedCatalogRevision: f.catalog.catalogRevision,
          expectedConfigGeneration: f.catalog.generation,
          key: choice.key,
          expectedSourceRevision: choice.revision,
          templateId: "sdlc/review",
          version: "2",
          validateOnly: true,
        },
        TemplateCatalogSchema,
      ),
    ).rejects.toMatchObject({ error: { code: "PROTOCOL_METHOD" } });
    expect(await readFile(join(f.dir, "workflows", "review.yaml"), "utf8")).toBe(flow);
  });
  it("round-trips comments, unknown metadata and CRLF variant source without writing until Save", async () => {
    const f = await fixture();
    const text =
      "---\r\nid: sdlc/review # retain comment\r\nrequires: [spec]\r\ncustom: {nested: preserved}\r\n---\r\nBody unchanged\r\n";
    await writeFile(join(f.dir, "templates", "review.md"), text);
    const catalog = await f.model.templates.read(target, authorize);
    const source = catalog.assets.find((item) => item.id === "sdlc/review")!;
    const variant = await f.model.templates.variant(
      {
        target,
        key: source.key,
        expectedSourceRevision: source.revision,
        expectedCatalogRevision: catalog.catalogRevision,
        expectedConfigGeneration: catalog.generation,
        pack: "strict",
      },
      authorize,
    );
    expect(variant.text).toBe(text.replace("id: sdlc/review", 'id: "strict/sdlc/review"'));
    const current = await f.model.templates.read(target, authorize);
    expect(current.catalogRevision).toBe(catalog.catalogRevision);
    const candidate = {
      ...f.candidate(variant.text),
      key: variant.key,
      expectedSourceRevision: sha256(""),
      expectedCatalogRevision: catalog.catalogRevision,
    };
    const review = await f.model.templates.validate(candidate, authorize);
    await f.model.templates.save(candidate, review.candidateRevision, authorize);
    expect(await readFile(join(f.dir, "templates", "strict.review.md"), "utf8")).toBe(variant.text);
  });
  it.each(["missing-id", "duplicate-id", "missing-partial", "cyclic-partial", "broken-expression", "extra-context"])(
    "refuses %s and never saves rejected source",
    async (kind) => {
      const f = await fixture();
      const text =
        kind === "missing-id"
          ? "---\nname: Missing\n---\nBody"
          : kind === "duplicate-id"
            ? "---\nid: partials/work-item-context\n---\nBody"
            : kind === "missing-partial"
              ? f.sourceText + "{{> nonexistent}}"
              : kind === "cyclic-partial"
                ? f.sourceText + "{{> sdlc/review}}"
                : kind === "broken-expression"
                  ? f.sourceText + "{{ workItem..bad }}"
                  : f.sourceText
                      .replace("sdlc/review", "strict/sdlc/review")
                      .replace("[spec, implementation, test-report]", "[extra]");
      if (kind === "extra-context") await writeFile(join(f.dir, "templates", "base.md"), f.sourceText);
      const catalog = await f.model.templates.read(target, authorize);
      const candidate = { ...f.candidate(text), expectedCatalogRevision: catalog.catalogRevision };
      const review = await f.model.templates.validate(candidate, authorize);
      expect(review.errors.length).toBeGreaterThan(0);
      await expect(f.model.templates.save(candidate, review.candidateRevision, authorize)).rejects.toMatchObject({
        code: "CONFIG_INVALID",
      });
      expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toBe(f.sourceText);
      expect(JSON.stringify(review)).not.toContain("Body");
    },
  );
  it("rejects stale catalog, changed candidate identity, source races and changed generation", async () => {
    const f = await fixture();
    const candidate = f.candidate();
    const review = await f.model.templates.validate(candidate, authorize);
    await expect(f.model.templates.save(candidate, "changed-review", authorize)).rejects.toMatchObject({
      code: "CONFIG_STALE",
    });
    await writeFile(join(f.dir, "templates", "review.md"), f.sourceText + "\nOther writer\n");
    await expect(f.model.templates.save(candidate, review.candidateRevision, authorize)).rejects.toMatchObject({
      code: "CONFIG_STALE",
    });
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toContain("Other writer");
    await expect(
      f.model.templates.validate({ ...candidate, expectedConfigGeneration: "old-generation" }, authorize),
    ).rejects.toMatchObject({ code: "CONFIG_STALE" });
  });
  it("serializes competing source saves with one winner and digest-only history", async () => {
    const f = await fixture();
    const candidate = f.candidate();
    const review = await f.model.templates.validate(candidate, authorize);
    const results = await Promise.allSettled([
      f.model.templates.save(candidate, review.candidateRevision, authorize),
      f.model.templates.save(candidate, review.candidateRevision, authorize),
    ]);
    expect(results.filter((result) => result.status === "fulfilled")).toHaveLength(1);
    const history = await f.model.templates.history(candidate.key, target, authorize);
    expect(history.entries).toHaveLength(1);
    expect(history.entries[0]?.revision).toBe(sha256(candidate.text));
    expect(await readFile(join(f.dir, ".orrery-template-history.json"), "utf8")).not.toContain(
      "Extra review instruction",
    );
  });
  it("rechecks current authority before committing and after preview", async () => {
    const f = await fixture();
    const candidate = f.candidate();
    const review = await f.model.templates.validate(candidate, authorize);
    let reads = 0;
    const revoked = async () => {
      if (++reads >= 2) throw Object.assign(new Error("Refused"), { code: "AUTH_FORBIDDEN" });
    };
    await expect(f.model.templates.save(candidate, review.candidateRevision, revoked)).rejects.toMatchObject({
      code: "AUTH_FORBIDDEN",
    });
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toBe(f.sourceText);
    reads = 0;
    await expect(
      f.model.templates.preview(
        {
          target,
          expectedCatalogRevision: f.catalog.catalogRevision,
          expectedConfigGeneration: f.catalog.generation,
          id: "sdlc/review",
          fixtures: { values: {}, artifacts: {} },
        },
        revoked,
      ),
    ).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
  });
  it("refuses arbitrary source keys, symlink traversal and variant filename collisions", async () => {
    const f = await fixture();
    await expect(
      f.model.templates.validate({ ...f.candidate(), key: "../../outside.md" }, authorize),
    ).rejects.toMatchObject({ code: "CONFIG_STALE" });
    const collision = "---\nid: unrelated\n---\nRetain existing file\n";
    await writeFile(join(f.dir, "templates", "strict.review.md"), collision);
    const current = await f.model.templates.read(target, authorize);
    await expect(
      f.model.templates.variant(
        {
          target,
          key: f.source.key,
          expectedSourceRevision: f.source.revision,
          expectedCatalogRevision: current.catalogRevision,
          expectedConfigGeneration: current.generation,
          pack: "strict",
        },
        authorize,
      ),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringContaining("filename") });
    expect(await readFile(join(f.dir, "templates", "strict.review.md"), "utf8")).toBe(collision);
    await symlink(join(f.dir, "templates", "review.md"), join(f.dir, "templates", "link.md"));
    await expect(f.model.templates.read(target, authorize)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
  it("preview never resolves environment or agents and redacts identifiable credentials", async () => {
    const f = await fixture();
    const candidate = f.candidate(
      f.sourceText + "\n{{ env.ORRERY_TEMPLATE_TEST }} configured-secret-canary sk-abcdefghijklmnopqrstuvwxyz012345\n",
    );
    const result = await f.model.templates.preview(
      {
        candidate,
        target,
        expectedCatalogRevision: f.catalog.catalogRevision,
        expectedConfigGeneration: f.catalog.generation,
        id: "sdlc/review",
        fixtures: { values: {}, artifacts: {} },
      },
      authorize,
    );
    expect(result.text).not.toMatch(/configured-secret-canary|sk-abcdefghijklmnopqrstuvwxyz/);
    expect(result.text).toContain("[REDACTED]");
  });
  it("previews a long run of token beginnings without holding the daemon", async () => {
    const f = await fixture();
    const body = "eyJ".repeat(80_000);
    const started = performance.now();
    const result = await f.model.templates.preview(
      {
        candidate: f.candidate(f.sourceText + "\n{{ body }}\n"),
        target,
        expectedCatalogRevision: f.catalog.catalogRevision,
        expectedConfigGeneration: f.catalog.generation,
        id: "sdlc/review",
        fixtures: { values: { body }, artifacts: {} },
      },
      authorize,
    );
    expect(result.text).toContain(body);
    // Hiding tokens in this text used to take over ten seconds.
    expect(performance.now() - started).toBeLessThan(2_000);
  });
  it("a preview the renderer refuses says why (#1380)", async () => {
    const f = await fixture();
    const preview = (body: string) =>
      f.model.templates.preview(
        {
          candidate: f.candidate(f.sourceText + body),
          target,
          expectedCatalogRevision: f.catalog.catalogRevision,
          expectedConfigGeneration: f.catalog.generation,
          id: "sdlc/review",
          fixtures: { values: { secretValue: "fixture-canary" }, artifacts: {} },
        },
        authorize,
      );
    await expect(preview("\n{{ shout(secretValue) }}\n")).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: "Preview could not render: unknown function shout()",
    });
    const refused = await preview("\n{{ shout(secretValue) }}\n").catch((error: Error) => error.message);
    expect(refused).not.toContain("fixture-canary");
  });
  it("authenticated discovery withholds methods from viewers and read-only mode omits mutations", async () => {
    const f = await fixture(true, true);
    const hello = await f.client!.hello("test");
    expect(hello.methods).toContain("templates.get");
    expect(hello.methods).toContain("templates.preview");
    expect(hello.methods).not.toContain("templates.save");
    expect(hello.methods).not.toContain("templates.create");
    f.setToken!(f.viewer!.token);
    const viewer = await f.client!.hello("viewer");
    expect(viewer.methods).not.toContain("templates.get");
    await expect(
      f.client!.call("templates.get", { rejectedSecret: "secret-canary" }, TemplateCatalogSchema),
    ).rejects.toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
  });
  it("app adapter rejects target movement and retains unacknowledged source", async () => {
    const f = await fixture(true);
    const adapter = f.adapter!;
    const base = await adapter.read();
    const controller = new TemplateAuthoringController(base, adapter);
    controller.edit(f.source.key, f.sourceText + "\nDraft\n");
    await controller.validate();
    f.setEpoch!();
    await controller.publish();
    expect(controller.getSnapshot().blocked).toContain("lost");
    expect(controller.getSnapshot().edits).toHaveLength(1);
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toBe(f.sourceText);
  });
  it("does not discard a draft on a false source Save acknowledgement", async () => {
    const f = await fixture(true);
    const rpc = {
      call: async (method: string, params: unknown) =>
        method === "templates.save"
          ? {
              ok: true,
              result: {
                status: "saved",
                candidateRevision: (params as { candidateRevision: string }).candidateRevision,
                snapshot: f.catalog,
              },
            }
          : f.rpc!.call(method as never, params as never),
    } as TemplateBridge;
    const adapter = new TemplateAdapter({ ...target, epoch: 1 }, f.bridge!, rpc);
    const controller = new TemplateAuthoringController(await adapter.read(), adapter);
    controller.edit(f.source.key, f.sourceText + "\nRetained after false receipt\n");
    await controller.validate();
    await controller.publish();
    expect(controller.getSnapshot().edits).toHaveLength(1);
    expect(controller.getSnapshot().blocked).toContain("lost");
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toBe(f.sourceText);
  });
  it("keeps the newest catalog when read responses arrive out of order", async () => {
    const f = await fixture(true);
    let first: ((result: { ok: true; result: typeof f.catalog }) => void) | undefined;
    let calls = 0;
    const rpc = {
      call: () =>
        ++calls === 1
          ? new Promise<{ ok: true; result: typeof f.catalog }>((resolve) => {
              first = resolve;
            })
          : Promise.resolve({ ok: true, result: { ...f.catalog, catalogRevision: "newer-catalog" } }),
    } as TemplateBridge;
    const adapter = new TemplateAdapter({ ...target, epoch: 1 }, f.bridge!, rpc);
    const older = adapter.read().catch((error: unknown) => error);
    await adapter.read();
    first!({ ok: true, result: f.catalog });
    expect(await older).toBeInstanceOf(Error);
    expect(adapter.current?.catalogRevision).toBe("newer-catalog");
  });
  it.each(["output", "operations"])("bounds fixture %s and returns source-free errors", async (kind) => {
    const f = await fixture();
    const body =
      kind === "output"
        ? "{{#each items as item}}{{text}}{{/each}}"
        : "{{#each items as item}}{{#each items as inner}}{{/each}}{{/each}}";
    const candidate = f.candidate(`---\nid: sdlc/review\n---\n${body}`);
    const result = await f.model.templates
      .preview(
        {
          candidate,
          target,
          expectedCatalogRevision: f.catalog.catalogRevision,
          expectedConfigGeneration: f.catalog.generation,
          id: "sdlc/review",
          fixtures: {
            values: {
              items: Array(kind === "output" ? 20 : 400).fill(1),
              text: "configured-secret-canary".repeat(1000),
            },
            artifacts: {},
          },
        },
        authorize,
      )
      .catch((error: unknown) => error);
    expect(result).toMatchObject({
      code: "CONFIG_INVALID",
      message: `Preview could not render: preview ${kind === "output" ? "output" : "operation"} bound exceeded`,
    });
    expect(String(result)).not.toContain("configured-secret-canary");
  });
  it("captures decision-agent instruction digests without substituting an agent role", async () => {
    const f = await fixture();
    const decision = flow.replace(
      "{type: agent, agent: {role: reviewer}, template: sdlc/review}",
      "{type: decision, source: {kind: agent, agent: {role: reviewer}, template: sdlc/review}, options: [ship]}",
    );
    await writeFile(join(f.dir, "workflows", "review.yaml"), decision);
    const current = await f.model.templates.read(target, authorize);
    expect(current.assignments[0]).toMatchObject({ templateId: "sdlc/review", nodeId: "review" });
    await f.model.templates.publish(
      {
        target,
        expectedCatalogRevision: current.catalogRevision,
        expectedConfigRevision: current.configRevision,
        expectedConfigGeneration: current.generation,
      },
      authorize,
    );
    const provenance = launchProvenance(
      f.generations.current,
      f.generations.current.workflows.get("review-work"),
      {},
      {},
    );
    expect(provenance.selections[0]).toMatchObject({
      role: "reviewer",
      agent: { value: "worker" },
      template: { value: "sdlc/review", revision: expect.stringMatching(/^[a-f0-9]{64}$/) },
    });
  });
});

describe("a new prompt template (#1379)", () => {
  type Fixture = Awaited<ReturnType<typeof fixture>>;
  const create = (f: Fixture, catalog: TemplateCatalog, id: string, extra: object = {}) =>
    f.model.templates.create(
      {
        target,
        expectedCatalogRevision: catalog.catalogRevision,
        expectedConfigGeneration: catalog.generation,
        id,
        name: "Security review",
        ...extra,
      },
      authorize,
    );
  const save = async (f: Fixture, catalog: TemplateCatalog, made: { key: string; text: string }, text = made.text) => {
    const candidate: TemplateSourceCandidate = {
      target,
      key: made.key,
      expectedSourceRevision: sha256(""),
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
      draftSequence: 1,
      text,
    };
    const review = await f.model.templates.validate(candidate, authorize);
    return { review, save: () => f.model.templates.save(candidate, review.candidateRevision, authorize) };
  };
  const absent = (path: string) =>
    lstat(path).then(
      () => false,
      () => true,
    );

  it("on a workspace with no template paths, names the pattern to add, then creates, saves and selects one", async () => {
    const f = await fixture();
    const configPath = join(f.dir, "orrery.config.yaml");
    const configText = await readFile(configPath, "utf8");
    await writeFile(configPath, configText + "templates: []\n");
    const empty = await f.model.templates.read(target, authorize);
    expect(empty.assets).toEqual([]);
    expect(empty.createTarget).toEqual({ folder: "templates", covered: false, pattern: "templates/**/*.md" });
    await expect(create(f, empty, "review/security")).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message:
        "templates/review/security.md is not in the configuration's templates paths: add templates/**/*.md to the configuration first.",
    });

    // What the app's "Add templates/**/*.md to the configuration" does, as config.set would.
    await writeFile(configPath, configText + "templates: ['templates/**/*.md']\n");
    const catalog = await f.model.templates.read(target, authorize);
    expect(catalog.createTarget).toEqual({ folder: "templates", covered: true });
    // A nested id saves into a folder that already exists; none is made (see below).
    await mkdir(join(f.dir, "templates", "review"));
    const made = await create(f, catalog, "review/security");
    expect(made.path).toBe("templates/review/security.md");
    expect(made.text).toMatch(/^---\nid: "review\/security"\nname: "Security review"\nversion: "1"\n/);
    // Nothing is written until Save, and the catalog has not moved.
    expect(await absent(join(f.dir, "templates", "review", "security.md"))).toBe(true);
    expect((await f.model.templates.read(target, authorize)).catalogRevision).toBe(catalog.catalogRevision);

    const body = made.text + "Check {{ workItem.title }} for injection and secrets.\n";
    const { review, save: commit } = await save(f, catalog, made, body);
    expect(review.errors).toEqual([]);
    expect(review.changes[0]).toBe("One new prompt template will be created at templates/review/security.md.");
    const saved = await commit();
    expect(await readFile(join(f.dir, "templates", "review", "security.md"), "utf8")).toBe(body);
    const asset = saved.snapshot.assets.find((item) => item.id === "review/security")!;
    expect(asset).toMatchObject({ key: made.key, version: "1" });

    // Selected on a step: the workflow validates against the saved catalog.
    await writeFile(join(f.dir, "workflows", "review.yaml"), selecting("review/security"));
    const selected = await f.model.templates.read(target, authorize);
    expect(selected.errors).toEqual([]);
    expect(selected.assignments.find((item) => item.nodeId === "review")?.templateId).toBe("review/security");
  });

  it("refuses an id in the catalog or a file at the path, naming which, and overwrites nothing", async () => {
    const f = await fixture();
    await expect(create(f, f.catalog, "sdlc/review")).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: "Template ID sdlc/review already exists in templates/review.md. Choose another ID.",
    });
    const catalog = await f.model.templates.read(target, authorize);
    await writeFile(join(f.dir, "templates", "taken.md"), "---\nid: other\n---\nKeep me\n");
    const moved = await f.model.templates.read(target, authorize);
    expect(moved.catalogRevision).not.toBe(catalog.catalogRevision);
    await expect(create(f, moved, "other")).rejects.toMatchObject({
      message: "Template ID other already exists in templates/taken.md. Choose another ID.",
    });
    // A flat pattern takes a flat id; a nested one names the recursive pattern to add.
    await writeFile(
      join(f.dir, "orrery.config.yaml"),
      (await readFile(join(f.dir, "orrery.config.yaml"), "utf8")) + "templates: ['templates/*.md']\n",
    );
    const narrow = await f.model.templates.read(target, authorize);
    expect(narrow.createTarget).toEqual({ folder: "templates", covered: true });
    expect((await create(f, narrow, "flat")).path).toBe("templates/flat.md");
    await expect(create(f, narrow, "nested/one")).rejects.toMatchObject({
      message:
        "templates/nested/one.md is not in the configuration's templates paths: add templates/**/*.md to the configuration first.",
    });
  });

  it("refuses a file that appears at the path, at create and at save", async () => {
    const f = await fixture();
    const made = await create(f, f.catalog, "fresh");
    const { save: commit } = await save(f, f.catalog, made);
    // A file the catalog does not list (wrong extension for the pattern is not possible here, so
    // the race is a file written straight to the path): the catalog moves and the save is stale.
    await writeFile(join(f.dir, "templates", "fresh.md"), "---\nid: someone-else\n---\nTheirs\n");
    await expect(commit()).rejects.toMatchObject({ code: "CONFIG_STALE" });
    expect(await readFile(join(f.dir, "templates", "fresh.md"), "utf8")).toContain("Theirs");
    const current = await f.model.templates.read(target, authorize);
    await expect(create(f, current, "fresh")).rejects.toMatchObject({
      message: "A file already exists at templates/fresh.md, and it is never overwritten. Choose another ID.",
    });
  });

  it("copies a template under the new id and name, keeping comments, metadata and body", async () => {
    const f = await fixture();
    const text =
      "---\nid: sdlc/review # keep this comment\nrequires: [spec]\ncustom: {nested: kept}\n---\nReview the spec.\n";
    await writeFile(join(f.dir, "templates", "review.md"), text);
    const catalog = await f.model.templates.read(target, authorize);
    const source = catalog.assets.find((item) => item.id === "sdlc/review")!;
    await mkdir(join(f.dir, "templates", "team"));
    const made = await create(f, catalog, "team/review", {
      name: "Team review",
      from: { key: source.key, expectedSourceRevision: source.revision },
    });
    expect(made.text).toBe(
      "---\nid: team/review # keep this comment\nrequires: [ spec ]\ncustom: { nested: kept }\nname: Team review\n---\nReview the spec.\n",
    );
    const { review, save: commit } = await save(f, catalog, made);
    expect(review.errors).toEqual([]);
    const saved = await commit();
    expect(saved.snapshot.assets.find((item) => item.id === "team/review")).toMatchObject({ requires: ["spec"] });
    await expect(
      create(f, saved.snapshot, "again", { from: { key: source.key, expectedSourceRevision: sha256("old") } }),
    ).rejects.toMatchObject({ code: "CONFIG_STALE" });
  });

  it("keeps the created id, and lapses when the catalog moves", async () => {
    const f = await fixture();
    const made = await create(f, f.catalog, "kept");
    const renamed = await save(f, f.catalog, made, made.text.replace('id: "kept"', "id: renamed"));
    expect(renamed.review.errors).toContainEqual(
      expect.objectContaining({ code: "invalid", message: expect.stringContaining("Keep the template ID kept") }),
    );
    await expect(renamed.save()).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    expect(await absent(join(f.dir, "templates", "kept.md"))).toBe(true);
    await writeFile(join(f.dir, "templates", "other.md"), "---\nid: other\n---\nMoves the catalog\n");
    const moved = await f.model.templates.read(target, authorize);
    await expect(
      f.model.templates.validate(
        {
          target,
          key: made.key,
          expectedSourceRevision: sha256(""),
          expectedCatalogRevision: moved.catalogRevision,
          expectedConfigGeneration: moved.generation,
          draftSequence: 1,
          text: made.text,
        },
        authorize,
      ),
    ).rejects.toMatchObject({
      code: "CONFIG_STALE",
      message: "The new prompt template is no longer current. Create it again from the current catalog.",
    });
  });

  it("needs the folder to exist, real and inside, and never makes one", async () => {
    const f = await fixture();
    await expect(create(f, f.catalog, "deep/inner/one")).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message:
        "The folder templates/deep/inner/ does not exist. Create it in the workspace first, or choose an id that does not need it.",
    });
    expect(await absent(join(f.dir, "templates", "deep"))).toBe(true);
    const outside = await mkdtemp(join(tmpdir(), "orrery-template-outside-"));
    dirs.push(outside);
    await symlink(outside, join(f.dir, "templates", "linked"));
    await expect(create(f, f.catalog, "linked/escape")).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: "The folder templates/linked/ is a symlink. Choose an id in a real folder of the workspace.",
    });
    await writeFile(join(f.dir, "templates", "blocker"), "a file, not a folder\n");
    await expect(create(f, await f.model.templates.read(target, authorize), "blocker/inside")).rejects.toMatchObject({
      message: "templates/blocker is a file, not a folder.",
    });
  });

  it("refuses a save whose folder was swapped for a symlink after create, writing nothing through it", async () => {
    const f = await fixture();
    await mkdir(join(f.dir, "templates", "team"));
    const made = await create(f, f.catalog, "team/one");
    const { save: commit } = await save(f, f.catalog, made);
    await rm(join(f.dir, "templates", "team"), { recursive: true });
    const outside = await mkdtemp(join(tmpdir(), "orrery-template-outside-"));
    dirs.push(outside);
    await symlink(outside, join(f.dir, "templates", "team"));
    await expect(commit()).rejects.toMatchObject({ code: expect.stringMatching(/^CONFIG_(INVALID|STALE)$/) });
    expect(await absent(join(outside, "one.md"))).toBe(true);
  });

  it("is a write over the transport: owners call it, viewers are refused", async () => {
    const f = await fixture(true);
    const hello = await f.client!.hello("test");
    expect(hello.methods).toContain("templates.create");
    const params = {
      target,
      expectedCatalogRevision: f.catalog.catalogRevision,
      expectedConfigGeneration: f.catalog.generation,
      id: "over-the-wire",
      name: "Over the wire",
    };
    const made = await f.client!.call("templates.create", params, TemplateCreateResultSchema);
    expect(made.path).toBe("templates/over-the-wire.md");
    await expect(
      f.client!.call("templates.create", { ...params, id: "../escape" }, TemplateCreateResultSchema),
    ).rejects.toMatchObject({ error: { code: "PROTOCOL_MESSAGE" } });
    f.setToken!(f.viewer!.token);
    await expect(f.client!.call("templates.create", params, TemplateCreateResultSchema)).rejects.toMatchObject({
      error: { code: "AUTH_FORBIDDEN" },
    });
  });
});
