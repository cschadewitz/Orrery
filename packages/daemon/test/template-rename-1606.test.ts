/** Renaming a prompt template and every use of it (#1606); no daemon socket or agent process. */
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ConfigApplyResult } from "@orrery/protocol";
import { ConfigModel } from "../src/config-model.js";
import { TemplateAuthoringService } from "../src/template-authoring.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
const target = { workspaceId: "workspace", instanceId: "instance" };
const authorize = async () => {};

const REVIEW = "---\n# The review step\nid: sdlc/review\nname: Review\n---\nReview the change.\n";
const SHIP = [
  "# Ship it",
  "id: ship",
  "name: Ship",
  "version: '3'",
  "start: start",
  "nodes:",
  "  start: {type: start}",
  "  review: {type: agent, agent: {role: reviewer}, template: sdlc/review} # keep me",
  "  ask:",
  "    type: agent",
  "    agent: {role: builder}",
  "    prompt: |",
  "      Build it.",
  "      {{> sdlc/review }}",
  "      {{!-- {{> sdlc/review}} stays in a comment --}}",
  "  pick:",
  "    type: decision",
  "    source: {kind: agent, agent: {role: judge}, template: sdlc/review}",
  "    options: [ship]",
  "  end: {type: end}",
  "edges:",
  "  - {from: start, to: review}",
  "  - {from: review, to: ask}",
  "  - {from: ask, to: pick}",
  "  - {from: pick, to: end}",
  "",
].join("\n");

async function fixture(options: { apply?: (dir: string) => Promise<ConfigApplyResult["outcome"] | undefined> } = {}) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-template-rename-"));
  dirs.push(dir);
  await mkdir(join(dir, "templates", "sdlc"), { recursive: true });
  await mkdir(join(dir, "workflows"));
  await writeFile(
    join(dir, "orrery.config.yaml"),
    "templates: ['templates/**/*.md']\nworkflows: ['workflows/*.yaml']\n",
  );
  await writeFile(join(dir, "templates", "sdlc", "review.md"), REVIEW);
  await writeFile(join(dir, "templates", "outer.md"), "---\nid: outer\n---\nFirst {{>sdlc/review}} then {{> other}}\n");
  await writeFile(join(dir, "templates", "other.md"), "---\nid: other\n---\nOther\n");
  await writeFile(join(dir, "workflows", "ship.yaml"), SHIP);
  const config = new ConfigModel({ configDir: dir });
  let activeGeneration = "11111111-1111-4111-8111-111111111111";
  let applies = 0;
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
      const outcome = (await options.apply?.(dir)) ?? "applied";
      if (outcome === "invalid")
        return {
          outcome,
          status: (await readConfig()).generation,
          validation: { errors: [{ path: "workflows/ship.yaml", message: "refused for the test" }] },
        };
      applies++;
      activeGeneration = `2222222${applies}-2222-4222-8222-222222222222`;
      return { outcome: "applied", status: (await readConfig()).generation, validation: { errors: [] } };
    },
  });
  return { dir, service };
}

async function renaming(f: Awaited<ReturnType<typeof fixture>>, id: string, newId: string) {
  const catalog = await f.service.read(target, authorize);
  const asset = catalog.assets.find((item) => item.id === id)!;
  return {
    target,
    expectedCatalogRevision: catalog.catalogRevision,
    expectedConfigGeneration: catalog.generation,
    key: asset.key,
    expectedSourceRevision: asset.revision,
    newId,
  };
}
const read = (dir: string, ...path: string[]) => readFile(join(dir, ...path), "utf8");

describe("renaming a prompt template (#1606)", () => {
  it("reviews, then renames the template and every step and include that uses it in one change", async () => {
    const f = await fixture();
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    expect(review).toMatchObject({
      renamed: false,
      id: "sdlc/review",
      newId: "sdlc/critique",
      path: "templates/sdlc/review.md",
      newPath: "templates/sdlc/critique.md",
      unchecked: [],
      drafts: [],
    });
    expect(review.updates.sort()).toEqual(["ship:pick", "ship:review", "template:outer", "text:ship:ask"]);
    // A review writes nothing.
    expect(await read(f.dir, "workflows", "ship.yaml")).toBe(SHIP);

    const done = await f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize);
    expect(done).toMatchObject({ renamed: true, apply: { outcome: "applied" } });
    await expect(read(f.dir, "templates", "sdlc", "review.md")).rejects.toMatchObject({ code: "ENOENT" });
    expect(await read(f.dir, "templates", "sdlc", "critique.md")).toBe(
      REVIEW.replace("id: sdlc/review", 'id: "sdlc/critique"'),
    );
    expect(await read(f.dir, "templates", "outer.md")).toBe(
      "---\nid: outer\n---\nFirst {{>sdlc/critique}} then {{> other}}\n",
    );
    const ship = await read(f.dir, "workflows", "ship.yaml");
    expect(ship).toContain("# Ship it");
    expect(ship).toContain("template: sdlc/critique } # keep me");
    expect(ship).toContain("{{> sdlc/critique }}");
    expect(ship).toContain("{{!-- {{> sdlc/review}} stays in a comment --}}");
    expect(ship).toContain("source: { kind: agent, agent: { role: judge }, template: sdlc/critique }");
    expect(ship).toMatch(/version: "?'?4/);
    expect(done.snapshot.errors).toEqual([]);
    const renamed = done.snapshot.assets.find((asset) => asset.id === "sdlc/critique")!;
    expect(renamed.usedBy.sort()).toEqual(["ship:pick", "ship:review", "template:outer"]);
    expect(done.snapshot.assets.some((asset) => asset.id === "sdlc/review")).toBe(false);
  });

  it("keeps the file name when the new id's folder does not exist, and makes no folder", async () => {
    const f = await fixture();
    const params = await renaming(f, "sdlc/review", "qa/review");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    expect(review.newPath).toBe("templates/sdlc/review.md");
    await f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize);
    expect(await read(f.dir, "templates", "sdlc", "review.md")).toContain('id: "qa/review"');
    await expect(read(f.dir, "templates", "qa", "review.md")).rejects.toMatchObject({ code: "ENOENT" });
  });

  it("refuses a taken id, the same id and a stale review, writing nothing", async () => {
    const f = await fixture();
    await expect(
      f.service.rename({ ...(await renaming(f, "sdlc/review", "other")), validateOnly: true }, authorize),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringContaining("already exists") });
    await expect(
      f.service.rename({ ...(await renaming(f, "sdlc/review", "sdlc/review")), validateOnly: true }, authorize),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    await expect(f.service.rename({ ...params, reviewToken: "0".repeat(64) }, authorize)).rejects.toMatchObject({
      code: "CONFIG_STALE",
    });
    // A workflow edited after review moves the catalog: the rename names the review stale.
    await writeFile(join(f.dir, "workflows", "ship.yaml"), SHIP.replace("Build it.", "Build it now."));
    await expect(f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize)).rejects.toMatchObject({
      code: "CONFIG_STALE",
    });
    expect(await read(f.dir, "templates", "sdlc", "review.md")).toBe(REVIEW);
  });

  it("refuses while a configured workflow does not parse, naming it", async () => {
    const f = await fixture();
    await writeFile(join(f.dir, "workflows", "broken.yaml"), "id: broken\nnodes: [template: sdlc/review\n");
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    expect(review.unchecked).toEqual(["workflows/broken.yaml"]);
    await expect(f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("workflows/broken.yaml"),
    });
    expect(await read(f.dir, "workflows", "ship.yaml")).toBe(SHIP);
  });

  it("refuses a use shared through a YAML alias with other text", async () => {
    const f = await fixture();
    await writeFile(
      join(f.dir, "workflows", "ship.yaml"),
      SHIP.replace("template: sdlc/review} # keep me", "template: &t sdlc/review}").replace(
        "    agent: {role: builder}\n",
        "    agent: {role: builder}\n    vars: {who: *t}\n",
      ),
    );
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    await expect(f.service.rename({ ...params, validateOnly: true }, authorize)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("YAML alias"),
    });
  });

  it("refuses to strand or adopt a pack variant", async () => {
    const f = await fixture();
    await writeFile(join(f.dir, "templates", "strict.md"), "---\nid: strict/other\n---\nStrict\n");
    await expect(
      f.service.rename({ ...(await renaming(f, "other", "other2")), validateOnly: true }, authorize),
    ).rejects.toMatchObject({ message: expect.stringContaining("pack variant") });
    await writeFile(join(f.dir, "templates", "loose.md"), "---\nid: strict/fresh\n---\nLoose\n");
    await expect(
      f.service.rename({ ...(await renaming(f, "sdlc/review", "fresh")), validateOnly: true }, authorize),
    ).rejects.toMatchObject({ message: expect.stringContaining("pack variant") });
  });

  it("names unpublished drafts that use it and leaves them alone", async () => {
    const f = await fixture();
    await mkdir(join(f.dir, "workflows", ".drafts"));
    const draft = JSON.stringify({ v: 1, workflowId: "ship", text: SHIP });
    await writeFile(join(f.dir, "workflows", ".drafts", "ship@0123456789abcdef.json"), draft);
    await writeFile(join(f.dir, "workflows", ".drafts", "odd@0123456789abcdef.json"), "{not json");
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    expect(review.drafts).toEqual(["odd (could not be read)", "ship"]);
    await f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize);
    expect(await read(f.dir, "workflows", ".drafts", "ship@0123456789abcdef.json")).toBe(draft);
  });

  it("puts every file back when activation refuses the result", async () => {
    const f = await fixture({ apply: async () => "invalid" });
    const outer = await read(f.dir, "templates", "outer.md");
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    await expect(f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("Activation refused"),
    });
    expect(await read(f.dir, "templates", "sdlc", "review.md")).toBe(REVIEW);
    await expect(read(f.dir, "templates", "sdlc", "critique.md")).rejects.toMatchObject({ code: "ENOENT" });
    expect(await read(f.dir, "workflows", "ship.yaml")).toBe(SHIP);
    expect(await read(f.dir, "templates", "outer.md")).toBe(outer);
  });

  it("moves the template's history to its new file", async () => {
    const f = await fixture();
    const before = await f.service.read(target, authorize);
    const key = before.assets.find((asset) => asset.id === "sdlc/review")!.key;
    await writeFile(
      join(f.dir, ".orrery-template-history.json"),
      JSON.stringify([{ key, revision: "a".repeat(64), at: new Date(0).toISOString() }]) + "\n",
    );
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    const done = await f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize);
    const moved = done.snapshot.assets.find((asset) => asset.id === "sdlc/critique")!.key;
    const history = await f.service.history(moved, target, authorize);
    expect(history.entries.map((entry) => entry.revision)).toContain("a".repeat(64));
    expect(history.entries.some((entry) => entry.generation !== undefined)).toBe(true);
  });
  it("refuses when another writer edits a file after the final re-plan, and keeps that edit", async () => {
    const f = await fixture();
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    const theirs = "---\nid: outer\n---\nTheir edit {{> sdlc/review}}\n";
    // Inert race: the other writer lands just before the rename reaches outer.md's boundary check.
    const service = f.service as unknown as { present(path: string): Promise<string | undefined> };
    const present = service.present.bind(f.service);
    let raced = false;
    const spy = vi.spyOn(service, "present").mockImplementation(async (path: string) => {
      if (!raced && path.endsWith("outer.md")) {
        raced = true;
        await writeFile(join(f.dir, "templates", "outer.md"), theirs);
      }
      return present(path);
    });
    await expect(f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize)).rejects.toMatchObject({
      code: "CONFIG_STALE",
      message: expect.stringContaining("templates/outer.md changed since review"),
    });
    spy.mockRestore();
    expect(raced).toBe(true);
    expect(await read(f.dir, "templates", "outer.md")).toBe(theirs);
    // What the rename had already written is put back.
    expect(await read(f.dir, "workflows", "ship.yaml")).toBe(SHIP);
    expect(await read(f.dir, "templates", "sdlc", "review.md")).toBe(REVIEW);
  });

  it("refuses to remove the moved source once another writer has edited it", async () => {
    const f = await fixture();
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    const theirs = REVIEW.replace("Review the change.", "Their edit.");
    const service = f.service as unknown as { present(path: string): Promise<string | undefined> };
    const present = service.present.bind(f.service);
    let raced = false;
    vi.spyOn(service, "present").mockImplementation(async (path: string) => {
      if (!raced && path.endsWith(join("sdlc", "review.md"))) {
        raced = true;
        await writeFile(join(f.dir, "templates", "sdlc", "review.md"), theirs);
      }
      return present(path);
    });
    await expect(f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize)).rejects.toMatchObject({
      code: "CONFIG_STALE",
    });
    vi.restoreAllMocks();
    expect(await read(f.dir, "templates", "sdlc", "review.md")).toBe(theirs);
    await expect(read(f.dir, "templates", "sdlc", "critique.md")).rejects.toMatchObject({ code: "ENOENT" });
    expect(await read(f.dir, "workflows", "ship.yaml")).toBe(SHIP);
  });

  it("keeps another writer's edit during rollback and says the recovery was partial", async () => {
    const theirs = "---\nid: outer\n---\nTheir edit after the rename\n";
    const f = await fixture({
      apply: async (dir) => {
        await writeFile(join(dir, "templates", "outer.md"), theirs);
        return "invalid";
      },
    });
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    await expect(f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringMatching(
        /could not put back templates\/outer\.md \(another writer changed it after the rename; their edit was kept\)\. The other files were put back/,
      ),
    });
    expect(await read(f.dir, "templates", "outer.md")).toBe(theirs);
    expect(await read(f.dir, "workflows", "ship.yaml")).toBe(SHIP);
    expect(await read(f.dir, "templates", "sdlc", "review.md")).toBe(REVIEW);
    await expect(read(f.dir, "templates", "sdlc", "critique.md")).rejects.toMatchObject({ code: "ENOENT" });
  });

  it("refuses to rewrite the history file once another writer has changed it", async () => {
    const f = await fixture();
    const before = await f.service.read(target, authorize);
    const key = before.assets.find((asset) => asset.id === "sdlc/review")!.key;
    const history = join(f.dir, ".orrery-template-history.json");
    await writeFile(history, JSON.stringify([{ key, revision: "a".repeat(64), at: new Date(0).toISOString() }]) + "\n");
    const params = await renaming(f, "sdlc/review", "sdlc/critique");
    const review = await f.service.rename({ ...params, validateOnly: true }, authorize);
    const theirs = JSON.stringify([{ key, revision: "b".repeat(64), at: new Date(0).toISOString() }]) + "\n";
    const service = f.service as unknown as { present(path: string): Promise<string | undefined> };
    const present = service.present.bind(f.service);
    let calls = 0;
    vi.spyOn(service, "present").mockImplementation(async (path: string) => {
      // The second read is the boundary check, after the rekeyed text was worked out.
      if (path === history && ++calls === 2) await writeFile(history, theirs);
      return present(path);
    });
    await expect(f.service.rename({ ...params, reviewToken: review.reviewToken }, authorize)).rejects.toMatchObject({
      code: "CONFIG_STALE",
    });
    vi.restoreAllMocks();
    expect(await readFile(history, "utf8")).toBe(theirs);
    expect(await read(f.dir, "templates", "sdlc", "review.md")).toBe(REVIEW);
  });
});
