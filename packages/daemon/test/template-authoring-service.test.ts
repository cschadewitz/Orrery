/** Bounded local authoring regressions; no daemon socket, credentials or agent process. */
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { sha256 } from "@orrery/core";
import { ConfigModel } from "../src/config-model.js";
import { TemplateAuthoringService } from "../src/template-authoring.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
const target = { workspaceId: "workspace", instanceId: "instance" };
const generation = "11111111-1111-4111-8111-111111111111";
const nextGeneration = "22222222-2222-4222-8222-222222222222";
const authorize = async () => {};

async function fixture(afterApply?: (dir: string) => Promise<void>) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-template-authoring-service-"));
  dirs.push(dir);
  await mkdir(join(dir, "templates"));
  await writeFile(join(dir, "orrery.config.yaml"), "templates: ['templates/**/*.md']\nworkflows: []\n");
  const source = "---\nid: sdlc/review\n---\nReviewed instruction\n";
  await writeFile(join(dir, "templates", "review.md"), source);
  const config = new ConfigModel({ configDir: dir });
  let activeGeneration = generation;
  const readConfig = async () => {
    const view = await config.get();
    return {
      ...view,
      generation: {
        savedRevision: view.config.revision,
        activeRevision: view.config.revision,
        activeGeneration,
        state: "active" as const,
        restartRequired: [],
      },
    };
  };
  const service = new TemplateAuthoringService({
    baseDir: dir,
    readConfig,
    exclusive: async (command) => command(),
    changed: async () => {},
    applyLocked: async (_params, recheck) => {
      await recheck();
      activeGeneration = nextGeneration;
      // An editor outside the Orrery writer lock can change disk immediately after activation.
      await afterApply?.(dir);
      return { outcome: "applied", status: (await readConfig()).generation, validation: { errors: [] } };
    },
  });
  return { dir, source, service };
}

describe("bounded template authoring service", () => {
  it("refuses whitespace-only declared IDs before review or Save", async () => {
    const f = await fixture();
    const text = "---\nid: '   '\n---\nRejected instruction\n";
    await writeFile(join(f.dir, "templates", "review.md"), text);
    const catalog = await f.service.read(target, authorize);
    expect(catalog.errors.map((error) => error.code)).toEqual(["missing-id"]);
    const source = catalog.assets[0]!;
    const candidate = {
      target,
      key: source.key,
      expectedSourceRevision: source.revision,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
      draftSequence: 1,
      text,
    };
    const review = await f.service.validate(candidate, authorize);
    expect(review.errors.map((error) => error.code)).toEqual(["missing-id"]);
    await expect(f.service.save(candidate, review.candidateRevision, authorize)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toBe(text);
  });

  it("attributes activation history to reviewed source rather than a later disk replacement", async () => {
    const f = await fixture(async (dir) => {
      await writeFile(join(dir, "templates", "review.md"), "---\nid: sdlc/review\n---\nLater disk instruction\n");
    });
    const catalog = await f.service.read(target, authorize);
    await f.service.publish(
      {
        target,
        expectedCatalogRevision: catalog.catalogRevision,
        expectedConfigRevision: catalog.configRevision,
        expectedConfigGeneration: catalog.generation,
      },
      authorize,
    );
    const key = catalog.assets[0]!.key;
    const history = await f.service.history(key, target, authorize);
    expect(history.entries).toEqual([
      { at: expect.any(String), revision: sha256(f.source), generation: nextGeneration },
    ]);
    const current = await f.service.read(target, authorize);
    expect(current.assets[0]!.revision).not.toBe(history.entries[0]!.revision);
    expect(await readFile(join(f.dir, ".orrery-template-history.json"), "utf8")).not.toContain("instruction");
  });

  describe("with another file that is not right (#2685)", () => {
    /** An edit of the review prompt, as the app sends it. */
    async function edit(f: Awaited<ReturnType<typeof fixture>>, text: string) {
      const catalog = await f.service.read(target, authorize);
      const source = catalog.assets.find((asset) => asset.id === "sdlc/review")!;
      const candidate = {
        target,
        key: source.key,
        expectedSourceRevision: source.revision,
        expectedCatalogRevision: catalog.catalogRevision,
        expectedConfigGeneration: catalog.generation,
        draftSequence: 1,
        text,
      };
      const review = await f.service.validate(candidate, authorize);
      return { catalog, candidate, review, save: () => f.service.save(candidate, review.candidateRevision, authorize) };
    }
    const publish = async (f: Awaited<ReturnType<typeof fixture>>) => {
      const catalog = await f.service.read(target, authorize);
      return f.service.publish(
        {
          target,
          expectedCatalogRevision: catalog.catalogRevision,
          expectedConfigRevision: catalog.configRevision,
          expectedConfigGeneration: catalog.generation,
        },
        authorize,
      );
    };
    const BROKEN = "---\nname: No ID\n---\nText\n";

    it("takes a README for no template: it stops neither Save, Apply nor a delete", async () => {
      const f = await fixture();
      await writeFile(join(f.dir, "templates", "README.md"), "# Our prompts\n\nUse {{ with care.\n");
      const { catalog, review, save } = await edit(f, `${f.source}More.\n`);
      expect(catalog.errors).toEqual([]);
      expect(catalog.assets.map((asset) => asset.id)).toEqual(["sdlc/review"]);
      expect(review.errors).toEqual([]);
      await save();
      expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toContain("More.");
      await publish(f);
      const now = await f.service.read(target, authorize);
      const mine = now.assets.find((asset) => asset.id === "sdlc/review")!;
      const check = await f.service.remove(
        {
          target,
          key: mine.key,
          expectedSourceRevision: mine.revision,
          expectedCatalogRevision: now.catalogRevision,
          expectedConfigGeneration: now.generation,
          validateOnly: true,
        },
        authorize,
      );
      expect(check.unchecked).toEqual([]);
    });

    it("refuses to take the front matter off the prompt that is edited, and names its file", async () => {
      const f = await fixture();
      const { review, save } = await edit(f, "Only text\n");
      expect(review.errors.map((error) => error.code)).toEqual(["front-matter"]);
      await expect(save()).rejects.toThrow("templates/review.md: Declare a valid ID");
    });

    it("saves and previews beside a broken template, which Apply names", async () => {
      const f = await fixture();
      await writeFile(join(f.dir, "templates", "broken.md"), BROKEN);
      const { catalog, candidate, review, save } = await edit(f, `${f.source}More.\n`);
      expect(catalog.errors.map((error) => error.message)).toEqual([
        expect.stringMatching(/^templates\/broken\.md: Declare a valid ID/),
      ]);
      expect(review.errors).toEqual([]);
      const view = {
        target,
        id: "sdlc/review",
        fixtures: { values: {}, artifacts: {} },
        expectedCatalogRevision: catalog.catalogRevision,
        expectedConfigGeneration: catalog.generation,
      };
      expect((await f.service.preview(view, authorize)).text).toBe("Reviewed instruction");
      expect((await f.service.preview({ ...view, candidate }, authorize)).text).toContain("More.");
      await save();
      await expect(publish(f)).rejects.toThrow("templates/broken.md: Declare a valid ID");
    });

    it("refuses a prompt that includes a broken one, also through another", async () => {
      const f = await fixture();
      await writeFile(join(f.dir, "templates", "broken.md"), BROKEN);
      await writeFile(join(f.dir, "templates", "middle.md"), "---\nid: middle\n---\n{{> broken}}\n");
      const direct = await edit(f, `${f.source}{{> broken}}\n`);
      expect(direct.review.errors.map((error) => error.message)).toEqual([
        expect.stringMatching(/^templates\/review\.md: An exact-ID partial is missing/),
      ]);
      const through = await edit(f, `${f.source}{{> middle}}\n`);
      expect(through.review.errors.map((error) => error.message)).toEqual([
        expect.stringMatching(/^templates\/middle\.md: An exact-ID partial is missing/),
      ]);
      expect((await edit(f, `${f.source}More.\n`)).review.errors).toEqual([]);
    });

    it("still refuses what the edit itself breaks elsewhere", async () => {
      const f = await fixture();
      await writeFile(join(f.dir, "templates", "broken.md"), BROKEN);
      await writeFile(join(f.dir, "templates", "user.md"), "---\nid: user\n---\n{{> sdlc/review}}\n");
      const { review } = await edit(f, "---\nid: sdlc/renamed\n---\nReviewed instruction\n");
      expect(review.errors.map((error) => error.message)).toEqual([
        expect.stringMatching(/^templates\/user\.md: An exact-ID partial is missing/),
      ]);
    });
  });

  it("reports exact-ID template partial consumers alongside catalog use sites", async () => {
    const f = await fixture();
    await writeFile(join(f.dir, "templates", "review.md"), f.source + "{{> partials/context}}\n");
    await writeFile(join(f.dir, "templates", "context.md"), "---\nid: partials/context\n---\nContext\n");
    await writeFile(
      join(f.dir, "templates", "strict-context.md"),
      "---\nid: strict/partials/context\n---\nStrict context\n",
    );
    const catalog = await f.service.read(target, authorize);
    expect(catalog.errors).toEqual([]);
    expect(catalog.assets.find((asset) => asset.id === "partials/context")?.usedBy).toEqual(["template:sdlc/review"]);
    expect(catalog.assets.find((asset) => asset.id === "strict/partials/context")?.usedBy).toEqual([]);
  });

  it("does not attribute inline prompts to malformed template sources", async () => {
    const f = await fixture();
    await writeFile(
      join(f.dir, "orrery.config.yaml"),
      "templates: ['templates/**/*.md']\nworkflows: [workflow.yaml]\n",
    );
    await writeFile(join(f.dir, "templates", "review.md"), "---\nname: Missing ID\n---\nMalformed instruction\n");
    await writeFile(
      join(f.dir, "workflow.yaml"),
      "id: inline\nname: Inline\nversion: '1'\nstart: start\nnodes:\n  start: {type: start}\n  review: {type: agent, agent: synthetic, prompt: Inline instruction}\n  end: {type: end}\nedges:\n  - {from: start, to: review}\n  - {from: review, to: end}\n",
    );
    const catalog = await f.service.read(target, authorize);
    expect(catalog.errors).toHaveLength(1);
    expect(catalog.assignments.some((assignment) => assignment.templateId === undefined)).toBe(true);
    expect(catalog.assets[0]!.usedBy).toEqual([]);
  });

  it("reads a managed server's shipped templates through ${ORRERY_RELEASE}, but writes and other variables still refuse (#1235)", async () => {
    const f = await fixture();
    const release = await mkdtemp(join(tmpdir(), "orrery-template-release-"));
    dirs.push(release);
    await mkdir(join(release, "templates"));
    const shipped = "---\nid: sdlc/design\n---\nShipped instruction\n";
    await writeFile(join(release, "templates", "design.md"), shipped);
    await writeFile(
      join(f.dir, "orrery.config.yaml"),
      "templates: ['${ORRERY_RELEASE}/templates/**/*.md']\nworkflows: []\n",
    );
    vi.stubEnv("ORRERY_RELEASE", release);
    try {
      const catalog = await f.service.read(target, authorize);
      expect(catalog.assets.map((asset) => [asset.id, asset.source])).toEqual([
        ["sdlc/design", { state: "available", text: shipped }],
      ]);
      expect(catalog.assets[0]!.key).toBe(sha256(join(await realpath(release), "templates", "design.md")));
      // Read-only: authoring against the shipped release still refuses.
      const candidate = {
        target,
        key: catalog.assets[0]!.key,
        expectedSourceRevision: catalog.assets[0]!.revision,
        expectedCatalogRevision: catalog.catalogRevision,
        expectedConfigGeneration: catalog.generation,
        draftSequence: 1,
        text: shipped,
      };
      await expect(f.service.validate(candidate, authorize)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });

      await writeFile(join(f.dir, "orrery.config.yaml"), "templates: ['${HOME}/templates/**/*.md']\nworkflows: []\n");
      await expect(f.service.read(target, authorize)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
      await writeFile(
        join(f.dir, "orrery.config.yaml"),
        "templates: ['${ORRERY_RELEASE}/templates/**/*.md']\nworkflows: ['${ORRERY_RELEASE}/${OTHER}/*.yaml']\n",
      );
      await expect(f.service.read(target, authorize)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
      vi.stubEnv("ORRERY_RELEASE", "");
      await writeFile(
        join(f.dir, "orrery.config.yaml"),
        "templates: ['${ORRERY_RELEASE}/templates/**/*.md']\nworkflows: []\n",
      );
      await expect(f.service.read(target, authorize)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    } finally {
      vi.unstubAllEnvs();
    }
  });
});

describe("deleting a prompt template (#1378)", () => {
  async function deleting(f: Awaited<ReturnType<typeof fixture>>, id: string) {
    const catalog = await f.service.read(target, authorize);
    const asset = catalog.assets.find((item) => item.id === id)!;
    return {
      catalog,
      asset,
      params: {
        target,
        expectedCatalogRevision: catalog.catalogRevision,
        expectedConfigGeneration: catalog.generation,
        key: asset.key,
        expectedSourceRevision: asset.revision,
      },
    };
  }

  it("reviews then deletes a template nothing uses, and the catalog no longer lists it", async () => {
    const f = await fixture();
    const { params } = await deleting(f, "sdlc/review");
    const review = await f.service.remove({ ...params, validateOnly: true }, authorize);
    expect(review).toMatchObject({ written: false, path: "templates/review.md", usedBy: [], unchecked: [] });
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toBe(f.source);
    const done = await f.service.remove(params, authorize);
    expect(done).toMatchObject({ written: true, path: "templates/review.md", usedBy: [] });
    expect(done.snapshot.assets).toEqual([]);
    await expect(readFile(join(f.dir, "templates", "review.md"))).rejects.toMatchObject({ code: "ENOENT" });
  });

  it("refuses to delete a template a step or another template uses, naming them, and deletes nothing", async () => {
    const f = await fixture();
    await writeFile(
      join(f.dir, "orrery.config.yaml"),
      "templates: ['templates/**/*.md']\nworkflows: ['workflows/*.yaml']\n",
    );
    await mkdir(join(f.dir, "workflows"));
    await writeFile(
      join(f.dir, "workflows", "ship.yaml"),
      "id: ship\nname: Ship\nversion: '1'\nstart: start\nnodes:\n  start: {type: start}\n  build: {type: agent, agent: {role: builder}, template: sdlc/review}\n  end: {type: end}\nedges:\n  - {from: start, to: build}\n  - {from: build, to: end}\n",
    );
    await writeFile(join(f.dir, "templates", "outer.md"), "---\nid: outer\n---\n{{> sdlc/review}}\n");
    const { params, asset } = await deleting(f, "sdlc/review");
    expect(asset.usedBy.sort()).toEqual(["ship:build", "template:outer"]);
    const review = await f.service.remove({ ...params, validateOnly: true }, authorize);
    expect(review.usedBy.sort()).toEqual(["ship:build", "template:outer"]);
    await expect(f.service.remove(params, authorize)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringMatching(
        /used by (step build of workflow ship, template outer|template outer, step build of workflow ship)\./,
      ),
    });
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toBe(f.source);
  });

  it("fails closed when a configured workflow cannot be parsed: no safe review, and the template stays", async () => {
    const f = await fixture();
    await writeFile(
      join(f.dir, "orrery.config.yaml"),
      "templates: ['templates/**/*.md']\nworkflows: ['workflows/*.yaml']\n",
    );
    await mkdir(join(f.dir, "workflows"));
    // Might name sdlc/review, but nobody can tell: it does not parse.
    await writeFile(join(f.dir, "workflows", "broken.yaml"), "id: broken\nnodes: [template: sdlc/review\n");
    const { params } = await deleting(f, "sdlc/review");
    const review = await f.service.remove({ ...params, validateOnly: true }, authorize);
    expect(review).toMatchObject({ written: false, usedBy: [], unchecked: ["workflows/broken.yaml"] });
    await expect(f.service.remove(params, authorize)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("Could not check workflows/broken.yaml for uses"),
    });
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toBe(f.source);
  });

  it("fails closed when another template cannot be parsed, since it may include this one", async () => {
    const f = await fixture();
    await writeFile(join(f.dir, "templates", "broken.md"), "---\nid: [unterminated\n---\n{{> sdlc/review}}\n");
    const { params } = await deleting(f, "sdlc/review");
    const review = await f.service.remove({ ...params, validateOnly: true }, authorize);
    expect(review.unchecked).toEqual(["templates/broken.md"]);
    await expect(f.service.remove(params, authorize)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toBe(f.source);
  });

  it("refuses a delete reviewed against older bytes, and keeps the file", async () => {
    const f = await fixture();
    const { params } = await deleting(f, "sdlc/review");
    await writeFile(join(f.dir, "templates", "review.md"), "---\nid: sdlc/review\n---\nEdited since\n");
    await expect(f.service.remove(params, authorize)).rejects.toMatchObject({ code: "CONFIG_STALE" });
    expect(await readFile(join(f.dir, "templates", "review.md"), "utf8")).toContain("Edited since");
  });
});
