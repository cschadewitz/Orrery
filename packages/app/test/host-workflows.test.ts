/**
 * This computer's workflows offered to the connected managed server (#1235), in main: what the
 * server has decides each offer, and a copy is refused before anything is sent whenever the
 * flag, the connection, the bytes here or the server's side are not what was offered.
 */
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { HostWorkflows, type HostWorkflowsDeps } from "../src/main/host-workflows.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
const sha = (text: string) => createHash("sha256").update(text).digest("hex");
const ROOT = "/home/a/.local/share/orrery-server";

const BUILD = `id: build
name: Build
start: make
nodes:
  make: { type: agent, agent: { role: builder }, template: build/make }
  done: { type: end }
edges: [{ from: make, to: done }]
`;
const SHIP = `id: ship
name: Ship
start: run
nodes:
  run: { type: subworkflow, workflow: build }
  done: { type: end }
edges: [{ from: run, to: done }]
`;
const MAKE = "---\nid: build/make\n---\nMake it.\n";

function workspace() {
  const dir = mkdtempSync(join(tmpdir(), "orrery-app-host-workflows-"));
  dirs.push(dir);
  mkdirSync(join(dir, "workflows"));
  mkdirSync(join(dir, "templates"));
  writeFileSync(join(dir, "workflows/build.yaml"), BUILD);
  writeFileSync(join(dir, "workflows/ship.yaml"), SHIP);
  writeFileSync(join(dir, "templates/make.md"), MAKE);
  return dir;
}

function rig(options: Partial<HostWorkflowsDeps> = {}) {
  const dir = workspace();
  let focus: { epoch: number; profileId?: string } = { epoch: 1, profileId: "lab" };
  const copy = vi.fn(async (_id: string, files: { dest: string }[]) => ({
    installed: files.map((file) => file.dest),
    notInstalled: [] as { dest: string; reason: string }[],
  }));
  const deps: HostWorkflowsDeps = {
    enabled: () => true,
    focus: () => focus,
    localConfig: async () => ({ path: join(dir, "orrery.config.yaml"), parsed: {} }),
    serverWorkflows: async () => [],
    serverTemplates: async () => new Map(),
    serverRoot: async () => ROOT,
    copy,
    ...options,
  };
  return {
    dir,
    copy,
    workflows: new HostWorkflows(deps),
    move: (next: { epoch: number; profileId?: string }) => {
      focus = next;
    },
  };
}

const buildPath = `${ROOT}/copied/workflows/build.${sha(BUILD).slice(0, 16)}.yaml`;
const makePath = `${ROOT}/copied/templates/build_make.${sha(MAKE).slice(0, 16)}.md`;

describe("the offer", () => {
  it("lists each workflow with where its copy goes and how the server stands with what it uses", async () => {
    const { workflows } = rig({ serverWorkflows: async () => ["build"] });
    await expect(workflows.offer("lab")).resolves.toEqual({
      root: ROOT,
      workflows: [
        {
          id: "build",
          name: "Build",
          version: "1",
          sha256: sha(BUILD),
          path: buildPath,
          onServer: true,
          templates: [{ id: "build/make", state: "copy", path: makePath }],
          workflows: [],
        },
        {
          id: "ship",
          name: "Ship",
          version: "1",
          sha256: sha(SHIP),
          path: `${ROOT}/copied/workflows/ship.${sha(SHIP).slice(0, 16)}.yaml`,
          onServer: false,
          templates: [],
          workflows: [{ id: "build", onServer: true, path: buildPath }],
        },
      ],
    });
  });

  it("compares templates the server has by their bytes, and fails closed when it will not show them", async () => {
    const state = async (templates: Map<string, string | null> | undefined) =>
      (await rig({ serverTemplates: async () => templates }).workflows.offer("lab")).workflows[0]!.templates[0]!.state;
    expect(await state(new Map([["build/make", sha(MAKE)]]))).toBe("same");
    expect(await state(new Map([["build/make", sha("other")]]))).toBe("different");
    expect(await state(new Map([["build/make", null]]))).toBe("unreadable");
    expect(await state(undefined)).toBe("unreadable");
  });

  it("is refused with the flag off, off the profile's connection, without a local workspace, or if the connection moves", async () => {
    await expect(rig({ enabled: () => false }).workflows.offer("lab")).rejects.toThrow(
      /turned off\. Turn on Tailnet hosts/,
    );
    await expect(rig().workflows.offer("other")).rejects.toThrow(/Connect to that profile's server first/);
    await expect(rig({ localConfig: async () => undefined }).workflows.offer("lab")).rejects.toThrow(
      /own workspace is not running/,
    );
    const moving = rig({
      serverRoot: async () => {
        moving.move({ epoch: 2, profileId: "lab" });
        return ROOT;
      },
    });
    await expect(moving.workflows.offer("lab")).rejects.toThrow(/connection changed/);
  });
});

describe("a copy", () => {
  const request = { workflow: "build", sha256: sha(BUILD), paths: [buildPath, makePath] };

  it("sends the workflow and the templates the server lacks, exactly as offered", async () => {
    const { workflows, copy, dir } = rig();
    await expect(workflows.copy("lab", request)).resolves.toEqual({
      installed: [buildPath, makePath],
      notInstalled: [],
    });
    expect(copy).toHaveBeenCalledWith("lab", [
      { file: join(dir, "workflows/build.yaml"), sha256: sha(BUILD), dest: buildPath },
      { file: join(dir, "templates/make.md"), sha256: sha(MAKE), dest: makePath },
    ]);
  });

  it("is refused before anything is sent when the server already has the workflow, whatever it holds", async () => {
    const { workflows, copy } = rig({ serverWorkflows: async () => ["build"] });
    await expect(workflows.copy("lab", request)).rejects.toThrow(
      /already has a workflow called build. Orrery does not copy over it/,
    );
    expect(copy).not.toHaveBeenCalled();
  });

  it("is refused before anything is sent for a template the server has with other bytes or will not show", async () => {
    for (const templates of [new Map([["build/make", sha("other")]]), undefined]) {
      const { workflows, copy } = rig({ serverTemplates: async () => templates });
      await expect(workflows.copy("lab", request)).rejects.toThrow(/uses the template build\/make/);
      expect(copy).not.toHaveBeenCalled();
    }
  });

  it("is refused before anything is sent when the file here changed, or what it needs differs from the offer", async () => {
    const changed = rig();
    writeFileSync(join(changed.dir, "workflows/build.yaml"), `${BUILD}# edited\n`);
    await expect(changed.workflows.copy("lab", request)).rejects.toThrow(/changed on this computer/);
    const same = rig({ serverTemplates: async () => new Map([["build/make", sha(MAKE)]]) });
    // The server has the template now: the offer the click was made on is not this one.
    await expect(same.workflows.copy("lab", request)).rejects.toThrow(/changed since it was listed/);
    expect([...changed.copy.mock.calls, ...same.copy.mock.calls]).toEqual([]);
  });

  it("is refused before anything is sent when the connection moved while it was checked", async () => {
    const moving = rig({
      serverRoot: async () => {
        moving.move({ epoch: 2, profileId: "lab" });
        return ROOT;
      },
    });
    await expect(moving.workflows.copy("lab", request)).rejects.toThrow(/connection changed.*Nothing was copied/);
    expect(moving.copy).not.toHaveBeenCalled();
    const off = rig({ enabled: () => false });
    await expect(off.workflows.copy("lab", request)).rejects.toThrow(/turned off/);
    expect(off.copy).not.toHaveBeenCalled();
  });
});
