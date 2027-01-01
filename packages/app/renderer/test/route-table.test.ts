/**
 * The route table: the URLs docs/design/10-information-architecture.md lists, the two
 * corrections this unit makes to that list, and the round trip that keeps **Copy link**
 * honest — every URL the app emits must resolve to the object it was emitted for.
 */
import { describe, expect, it } from "vitest";
import {
  agentPermissionsUrl,
  settingsUrl,
  agentUrl,
  connectAgentUrl,
  artifactUrl,
  configUrl,
  counterpartUrl,
  describeRoute,
  evalUrl,
  evalsEditUrl,
  evalsUrl,
  resolveRoute,
  runUrl,
  stepUrl,
  urlForCrumb,
  viewUrl,
  memoryUrl,
  workflowEditUrl,
  workflowNodeUrl,
  workflowUrl,
} from "../src/route-table.js";
import type { Crumb } from "../src/ui/index.js";

describe("resolveRoute", () => {
  it("does not resolve a link written before the rename", () => {
    expect(resolveRoute("orca://run/7f3a2c/step/build.2")).toBeUndefined(); // rename-keep: a link written before the rename
  });

  it("resolves the table the information architecture lists", () => {
    expect(resolveRoute("orrery://run/7f3a2c")).toEqual({ kind: "run", surface: "runs", runId: "7f3a2c" });
    expect(resolveRoute("orrery://run/7f3a2c/step/build.2")).toEqual({
      kind: "run",
      surface: "runs",
      runId: "7f3a2c",
      step: { nodeId: "build", attempt: 2 },
    });
    expect(resolveRoute("orrery://gate/91c4")).toEqual({ kind: "gate", surface: "attention", inputId: "91c4" });
  });

  it("lands an item on Plan and a workflow on Workflows, with the id in hand", () => {
    // Plan is v0.5.0; the workflow viewer v0.6.0, on the Workflows surface since the editor
    // (#181). Each selects its surface and opens the object it names.
    expect(resolveRoute("orrery://item/auth-sso-epic")).toEqual({
      kind: "item",
      surface: "plan",
      itemId: "auth-sso-epic",
    });
    expect(resolveRoute("orrery://workflow/ai-sdlc?run=7f3a2c")).toEqual({
      kind: "workflow",
      surface: "workflows",
      workflowId: "ai-sdlc",
      runId: "7f3a2c",
    });
  });

  it("opens the editor on a workflow's draft with ?edit, and builds that link", () => {
    expect(resolveRoute(workflowEditUrl("ai-sdlc"))).toEqual({
      kind: "workflow",
      surface: "workflows",
      workflowId: "ai-sdlc",
      edit: true,
    });
    expect(resolveRoute("orrery://workflow/ai-sdlc")).not.toHaveProperty("edit");
    expect(resolveRoute(workflowNodeUrl("ai-sdlc", "build & test"))).toEqual({
      kind: "workflow",
      surface: "workflows",
      workflowId: "ai-sdlc",
      nodeId: "build & test",
    });
    expect(resolveRoute("orrery://workflow/ai-sdlc?node=")).not.toHaveProperty("nodeId");
  });

  it("carries the run an artifact belongs to, because a version alone names nothing", () => {
    // Versions are monotonic per (run, name): `spec.md@v3` on its own names as many
    // artifacts as there are runs that produced one.
    expect(resolveRoute("orrery://artifact/spec.md@v3?run=7f3a2c")).toEqual({
      kind: "artifact",
      surface: "runs",
      name: "spec.md",
      version: 3,
      runId: "7f3a2c",
    });
    // The bare form still resolves — it is what a palette search offers — but names no run.
    expect(resolveRoute("orrery://artifact/spec.md")).toEqual({ kind: "artifact", surface: "runs", name: "spec.md" });
  });

  it("keeps a node id that has dots of its own, and only reads a trailing integer as an attempt", () => {
    expect(resolveRoute("orrery://run/r1/step/deploy.eu-west")).toMatchObject({ step: { nodeId: "deploy.eu-west" } });
    expect(resolveRoute("orrery://run/r1/step/deploy.eu-west.2")).toMatchObject({
      step: { nodeId: "deploy.eu-west", attempt: 2 },
    });
    // No attempt named at all is "whichever is current", not attempt zero.
    expect(resolveRoute("orrery://run/r1/step/build")).toMatchObject({ step: { nodeId: "build" } });
  });

  it("resolves an agent, which the surface shipped before the URL table caught up", () => {
    expect(resolveRoute("orrery://agent/claude-local")).toEqual({
      kind: "agent",
      surface: "agents",
      agentId: "claude-local",
    });
  });

  it("opens Connect an agent on the Agents surface (#1371), and nothing under it", () => {
    expect(resolveRoute(connectAgentUrl())).toEqual({ kind: "connect", surface: "agents" });
    expect(resolveRoute("orrery://connect/claude")).toBeUndefined();
    expect(describeRoute(resolveRoute("orrery://connect")!)).toEqual({ type: "agent", id: "connect an agent" });
  });

  it("resolves the Config surface's two documents, the YAML being the bare URL", () => {
    // "The configuration" means the YAML to everybody not thinking about ADR 0009; the
    // sidecar is a different object and names itself (#175, #266).
    expect(resolveRoute("orrery://config")).toEqual({ kind: "config", surface: "config", document: "config" });
    expect(resolveRoute("orrery://config/permissions")).toEqual({
      kind: "config",
      surface: "config",
      document: "permissions",
    });
    // Not a document: somebody expecting a link into the file, which this app does not have.
    expect(resolveRoute("orrery://config/agents")).toBeUndefined();
  });

  it("resolves the settings form and an agent's permissions, the places a setting is changed (#1365)", () => {
    expect(resolveRoute(settingsUrl())).toEqual({ kind: "config", surface: "config", document: "config", form: true });
    expect(resolveRoute(agentPermissionsUrl("claude local"))).toEqual({
      kind: "agent",
      surface: "agents",
      agentId: "claude local",
      permissions: true,
    });
    expect(resolveRoute("orrery://agent/claude/claims")).toBeUndefined();
    expect(resolveRoute("orrery://config/settings/agents")).toBeUndefined();
  });

  it("answers nothing for a URL it does not know, rather than guessing a surface", () => {
    expect(resolveRoute("https://example.test/run/7f3a2c")).toBeUndefined();
    expect(resolveRoute("orrery://nonsense/1")).toBeUndefined();
    expect(resolveRoute("orrery://run")).toBeUndefined();
    expect(resolveRoute("not a url at all")).toBeUndefined();
  });

  it("round-trips every URL the app emits", () => {
    expect(resolveRoute(runUrl("run_1"))).toMatchObject({ runId: "run_1" });
    expect(resolveRoute(stepUrl("run_1", "build", 2))).toMatchObject({ step: { nodeId: "build", attempt: 2 } });
    expect(resolveRoute(stepUrl("run_1", "build"))).toMatchObject({ step: { nodeId: "build" } });
    expect(resolveRoute(artifactUrl("run_1", "spec.md", 3))).toMatchObject({
      name: "spec.md",
      version: 3,
      runId: "run_1",
    });
    expect(resolveRoute(artifactUrl("run_1", "spec.md"))).toMatchObject({ name: "spec.md", runId: "run_1" });
    expect(resolveRoute(workflowUrl("ai-sdlc"))).toMatchObject({ workflowId: "ai-sdlc" });
    expect(resolveRoute(agentUrl("claude-local"))).toMatchObject({ agentId: "claude-local" });
    expect(resolveRoute(configUrl())).toMatchObject({ document: "config" });
    expect(resolveRoute(configUrl("permissions"))).toMatchObject({ document: "permissions" });
  });

  it("survives an id with a slash or a space in it", () => {
    const url = artifactUrl("run_1", "docs/plan v2.md", 1);
    expect(resolveRoute(url)).toMatchObject({ name: "docs/plan v2.md", version: 1, runId: "run_1" });
  });
});

describe("urlForCrumb", () => {
  const crumbs: readonly Crumb[] = [
    { type: "item", id: "wi-1", label: "Add the SSO callback" },
    { type: "run", id: "run-1", label: "SSO rollout" },
    { type: "step", id: "s-build-1", label: "build", current: true },
  ];

  it("addresses a step by node within its run, never by the opaque step run id", () => {
    expect(urlForCrumb(crumbs, crumbs[2]!)).toBe("orrery://run/run-1/step/build");
    expect(urlForCrumb(crumbs, crumbs[1]!)).toBe("orrery://run/run-1");
    expect(urlForCrumb(crumbs, crumbs[0]!)).toBe("orrery://item/wi-1");
  });

  it("addresses a config crumb by its document, which is what the Config surface shows", () => {
    /* The crumb's id is an absolute path and would differ between two checkouts of one
       repo, so the URL names the *document* instead — and the label is what says which. */
    expect(urlForCrumb(crumbs, { type: "config", id: "/w/orrery.config.yaml", label: "orrery.config.yaml" })).toBe(
      "orrery://config",
    );
    expect(
      urlForCrumb(crumbs, { type: "config", id: "/w/orrery.permissions.json", label: "orrery.permissions.json" }),
    ).toBe("orrery://config/permissions");
  });

  it("answers nothing for a crumb type with no canonical form yet", () => {
    expect(urlForCrumb(crumbs, { type: "request", id: "req-1", label: "req-1" })).toBeUndefined();
    // A step with no run above it in the trail cannot be addressed at all.
    expect(urlForCrumb([], { type: "step", id: "s-1", label: "build" })).toBeUndefined();
  });
});

describe("counterpartUrl", () => {
  const crumbs: readonly Crumb[] = [
    { type: "item", id: "wi-1", label: "Add the SSO callback" },
    { type: "run", id: "run-1", label: "SSO rollout", current: true },
  ];

  it("follows a run to the work item it claims, which is the crumb above it", () => {
    expect(counterpartUrl(crumbs, crumbs[1]!, { id: "claimed-item" })).toBe("orrery://item/wi-1");
  });

  it("follows a work item to its dependencies, which is the graph mode focused on it (#171)", () => {
    expect(counterpartUrl(crumbs, crumbs[0]!, { id: "dependencies" })).toBe("orrery://plan?mode=deps&focus=wi-1");
  });

  it("answers nothing for the queries the header cannot make", () => {
    expect(counterpartUrl(crumbs, crumbs[1]!, { id: "workflow" })).toBeUndefined();
    expect(counterpartUrl(crumbs, crumbs[0]!, { id: "runs" })).toBeUndefined();
    // And nothing when the trail has no work item to go to.
    expect(counterpartUrl([crumbs[1]!], crumbs[1]!, { id: "claimed-item" })).toBeUndefined();
  });
});

describe("describeRoute", () => {
  it("names the object a landing is holding, for every kind of route", () => {
    expect(describeRoute(resolveRoute("orrery://run/r1")!)).toEqual({ type: "run", id: "r1" });
    expect(describeRoute(resolveRoute("orrery://run/r1/step/build.2")!)).toEqual({ type: "step", id: "build.2" });
    expect(describeRoute(resolveRoute("orrery://run/r1/step/build")!)).toEqual({ type: "step", id: "build" });
    expect(describeRoute(resolveRoute("orrery://gate/g1")!)).toEqual({ type: "gate", id: "g1" });
    expect(describeRoute(resolveRoute("orrery://item/wi-1")!)).toEqual({ type: "work item", id: "wi-1" });
    expect(describeRoute(resolveRoute("orrery://artifact/spec.md@v2?run=r1")!)).toEqual({
      type: "artifact",
      id: "spec.md@v2",
    });
    expect(describeRoute(resolveRoute("orrery://artifact/spec.md")!)).toEqual({ type: "artifact", id: "spec.md" });
    expect(describeRoute(resolveRoute("orrery://workflow/ai-sdlc")!)).toEqual({ type: "workflow", id: "ai-sdlc" });
    expect(describeRoute(resolveRoute("orrery://agent/a1")!)).toEqual({ type: "agent", id: "a1" });
    expect(describeRoute(resolveRoute("orrery://config")!)).toEqual({ type: "document", id: "orrery.config.yaml" });
    expect(describeRoute(resolveRoute("orrery://config/permissions")!)).toEqual({
      type: "document",
      id: "orrery.permissions.json",
    });
  });
});

describe("a note's route (#1407)", () => {
  const id = "mem_01M4M9J2Q7T3ZC5H8XN4W6KD2B";

  it("resolves the surface, and the note a link names", () => {
    expect(resolveRoute("orrery://memory")).toEqual({ kind: "memory", surface: "memory" });
    expect(resolveRoute(memoryUrl())).toEqual({ kind: "memory", surface: "memory" });
    expect(resolveRoute(memoryUrl(id))).toEqual({ kind: "memory", surface: "memory", entryId: id });
    expect(resolveRoute(`orrery://memory/${id}/history`)).toBeUndefined();
  });

  it("is what a note's crumb copies, and names the note when it cannot be followed", () => {
    const crumb: Crumb = { type: "memory", id, label: "Run lint before pushing." };
    expect(urlForCrumb([crumb], crumb)).toBe(memoryUrl(id));
    expect(describeRoute({ kind: "memory", surface: "memory", entryId: id })).toEqual({ type: "note", id });
    expect(describeRoute({ kind: "memory", surface: "memory" })).toEqual({ type: "note", id: "memory" });
  });
});

describe("a view's route (#1971)", () => {
  const id = "view_01M4M9J2Q7T3ZC5H8XN4W6KD2B";

  it("resolves the view, and the revision a link names", () => {
    expect(resolveRoute(`orrery://view/${id}`)).toEqual({ kind: "view", surface: "views", viewId: id });
    expect(resolveRoute(`orrery://view/${id}?rev=3`)).toEqual({
      kind: "view",
      surface: "views",
      viewId: id,
      revision: 3,
    });
  });

  it("opens nothing for a revision that is not a count, or for a path under the view", () => {
    for (const rev of ["0", "-1", "1.5", "two", "", "1234567890"]) {
      expect(resolveRoute(`orrery://view/${id}?rev=${rev}`)).toBeUndefined();
    }
    expect(resolveRoute(`orrery://view/${id}/revision/2`)).toBeUndefined();
    expect(resolveRoute("orrery://view")).toBeUndefined();
  });

  it("emits links that resolve to the view they were emitted for", () => {
    expect(resolveRoute(viewUrl(id))).toEqual({ kind: "view", surface: "views", viewId: id });
    expect(resolveRoute(viewUrl(id, 2))).toEqual({ kind: "view", surface: "views", viewId: id, revision: 2 });
    const crumb: Crumb = { type: "view", id, label: "Active work" };
    // A copied link names the view, never a revision: it opens whichever one the person then sees.
    expect(urlForCrumb([crumb], crumb)).toBe(viewUrl(id));
  });

  it("names the view when a link to it cannot be followed", () => {
    expect(describeRoute({ kind: "view", surface: "views", viewId: id, revision: 2 })).toEqual({ type: "view", id });
  });
});

describe("the Evals routes (#2475)", () => {
  const id = "exp_01M4M9P6D2S8YB3K7VQ1ZN5TCE";

  it("resolves the suites, one suite, and one experiment", () => {
    expect(resolveRoute(evalsUrl())).toEqual({ kind: "evals", surface: "evals" });
    expect(resolveRoute(evalsUrl("refund-answers"))).toEqual({
      kind: "evals",
      surface: "evals",
      suiteId: "refund-answers",
    });
    expect(resolveRoute(evalUrl(id))).toEqual({ kind: "eval", surface: "evals", experimentId: id });
  });

  it("opens the editor for a new suite, a file and a run, and leaves a suite called new alone (#2476)", () => {
    for (const edit of [{ create: true }, { file: "a b&c.yaml" }, { fromRun: "run_1" }] as const) {
      expect(resolveRoute(evalsEditUrl(edit))).toEqual({ kind: "evals", surface: "evals", edit });
    }
    expect(resolveRoute(evalsUrl("new"))).toEqual({ kind: "evals", surface: "evals", suiteId: "new" });
    expect(resolveRoute("orrery://evals?edit=")).toEqual({ kind: "evals", surface: "evals" });
    expect(describeRoute(resolveRoute(evalsEditUrl({ file: "a.yaml" }))!)).toEqual({
      type: "eval suite",
      id: "a.yaml",
    });
  });

  it("opens nothing for an experiment with no id, or for a path under either", () => {
    for (const url of ["orrery://eval", `${evalUrl(id)}/trial`, "orrery://evals/a/b"]) {
      expect(resolveRoute(url)).toBeUndefined();
    }
  });

  it("gives an experiment's crumbs the links they stand for, and names what cannot be opened", () => {
    const suite: Crumb = { type: "suite", id: "refund-answers", label: "Refund answers" };
    const experiment: Crumb = { type: "experiment", id, label: id };
    expect([suite, experiment].map((crumb) => urlForCrumb([suite, experiment], crumb))).toEqual([
      evalsUrl("refund-answers"),
      evalUrl(id),
    ]);
    expect(describeRoute(resolveRoute(evalUrl(id))!)).toEqual({ type: "experiment", id });
    expect(describeRoute(resolveRoute(evalsUrl())!)).toEqual({ type: "eval suite", id: "list" });
  });
});
