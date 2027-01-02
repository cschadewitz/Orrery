/**
 * #1933: hooks in `orrery.config.yaml`, in workflows and on nodes; the configuration version, the
 * workflow marker and the incubating flag; per-scope validation; the hooks a run uses.
 */
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { parse as parseYaml } from "yaml";
import {
  CONFIG_HOOKS_VERSION,
  CapabilityScopeSchema,
  HOOKS_FLAG_OFF_MESSAGE,
  OrreryConfigSchema,
  WorkflowDefinitionSchema,
  formatHookIssuePath,
  formatValidationIssues,
  hookRef,
  hookSourceId,
  parseHookRef,
  parseOrreryConfig,
  runHooks,
  type HookOrigin,
  setProcessOptIns,
} from "@orrery/core";

const flag = (on: boolean) => vi.stubEnv("ORRERY_EXPERIMENTAL", on ? "hooks" : "");
afterEach(() => {
  vi.unstubAllEnvs();
});

const repo = join(import.meta.dirname, "../../..");

const notify = {
  id: "notify-failures",
  event: "run.finished",
  match: { outcome: ["failure", "cancelled"] },
  http: { url: "https://hooks.example.com/orrery", signingKey: { secret: "hook-signing" } },
  timeout: 10,
};
const denyPsql = {
  id: "no-prod-psql",
  event: "tool.pre",
  match: { kind: "execute", tool: "*psql*" },
  command: { program: "${ORRERY_HOOKS_DIR}/deny-prod.mjs", interpreter: "node" },
  timeout: 5,
};
const page = {
  id: "page-on-ask",
  event: "input.opened",
  match: { kind: "permission" },
  command: { program: "${ORRERY_HOOKS_DIR}/page.sh" },
  env: { PAGER_TOKEN: { secret: "pager-token" } },
};
const secrets = {
  "hook-signing": { host: "local", provider: "env", name: "HOOK_SIGNING" },
  "pager-token": { host: "local", provider: "env", name: "PAGER_TOKEN" },
};
const hooksConfig = (list: unknown[], extra: Record<string, unknown> = {}) => ({
  version: CONFIG_HOOKS_VERSION,
  secrets,
  hooks: {
    sources: ["daemon", "workflow", "node"],
    limits: { maxConcurrent: 16, queuePerHook: 1000, retainDays: 30 },
    http: { allowedUrls: ["https://hooks.example.com/*"] },
    list,
    ...extra,
  },
});

/** Each issue of a refused configuration, as `orrery validate` prints it. */
function configIssues(raw: unknown): { path: string; message: string }[] {
  const parsed = OrreryConfigSchema.safeParse(raw);
  return parsed.success ? [] : formatValidationIssues(parsed.error)!;
}

const WORKFLOW = {
  id: "ai-sdlc",
  name: "AI SDLC",
  version: "3",
  start: "start",
  nodes: {
    start: { type: "start" },
    review: { type: "agent", agent: { role: "reviewer" }, prompt: "review" },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "review" },
    { from: "review", to: "done" },
  ],
};
const reviewNeedsTests = {
  id: "review-needs-tests",
  event: "step.completing",
  match: { node: "review", artifactKind: "review" },
  command: { program: "${ORRERY_HOOKS_DIR}/review-has-tests.py", interpreter: "python3" },
  onFailure: "continue",
};
const buildContext = { id: "build-context", event: "prompt.pre", command: { program: "/opt/hooks/build-context.sh" } };
const withHooks = (extra: Record<string, unknown> = {}) => ({
  ...WORKFLOW,
  capabilities: { hooks: true },
  hooks: [reviewNeedsTests],
  nodes: { ...WORKFLOW.nodes, review: { ...WORKFLOW.nodes.review, hooks: [buildContext] } },
  ...extra,
});
function workflowIssues(raw: unknown): { path: string; message: string }[] {
  const parsed = WorkflowDefinitionSchema.safeParse(raw);
  return parsed.success ? [] : formatValidationIssues(parsed.error)!;
}

describe("with the flag off nothing changes (#1933)", () => {
  const configs = [join(repo, "examples/orrery.config.yaml"), join(repo, "examples/jev/orrery.config.yaml")];
  it.each(configs)("parses %s the same with the flag off and on", (file) => {
    const raw: unknown = parseYaml(readFileSync(file, "utf8"));
    flag(false);
    const off = parseOrreryConfig(raw);
    flag(true);
    expect(parseOrreryConfig(raw)).toEqual(off);
    expect(off).not.toHaveProperty("hooks");
  });

  const workflows = readdirSync(join(repo, "workflows")).map((name) => join(repo, "workflows", name));
  it.each(workflows)("parses %s the same with the flag off and on", (file) => {
    const raw: unknown = parseYaml(readFileSync(file, "utf8"));
    flag(false);
    const off = WorkflowDefinitionSchema.parse(raw);
    flag(true);
    expect(WorkflowDefinitionSchema.parse(raw)).toEqual(off);
    expect(off).not.toHaveProperty("hooks");
  });
});

describe("a configuration with hooks declares version 3 (#1933)", () => {
  it("accepts the design's example with the flag on", () => {
    flag(true);
    const config = parseOrreryConfig(hooksConfig([notify, denyPsql, page]));
    expect(config.version).toBe(3);
    expect(config.hooks?.list?.map((hook) => hook.id)).toEqual(["notify-failures", "no-prod-psql", "page-on-ask"]);
    // Definitions stay as written: no defaults are filled in.
    expect(config.hooks?.list?.[2]).toEqual(page);
  });

  it.each([1, 2])("refuses hooks under version %i, naming the version", (version) => {
    flag(true);
    const issues = configIssues({ ...hooksConfig([notify]), version });
    expect(issues).toEqual([{ path: "version", message: expect.stringContaining("version: 3") }]);
  });

  it("is refused by a release that knows only versions 1 and 2", () => {
    // The version field as releases without hooks parse it.
    const before = OrreryConfigSchema.shape.version.unwrap().options.slice(0, 2);
    expect(before.map((option) => option.value)).toEqual([1, 2]);
    expect(before.some((option) => option.safeParse(CONFIG_HOOKS_VERSION).success)).toBe(false);
  });

  it("is refused with the flag off, naming the flag; so is version 3 alone", () => {
    flag(false);
    expect(configIssues(hooksConfig([notify]))).toEqual([{ path: "hooks", message: HOOKS_FLAG_OFF_MESSAGE }]);
    expect(configIssues({ version: 3 })).toEqual([{ path: "version", message: HOOKS_FLAG_OFF_MESSAGE }]);
    expect(configIssues({ hooks: {} })).toEqual([{ path: "hooks", message: HOOKS_FLAG_OFF_MESSAGE }]);
    expect(HOOKS_FLAG_OFF_MESSAGE).toContain("ORRERY_EXPERIMENTAL=hooks");
    expect(HOOKS_FLAG_OFF_MESSAGE).toContain("experimental: { hooks: true }");
  });

  it("accepts a file that opts in itself (`experimental: { hooks: true }`) with the process's flag off (#1950)", () => {
    flag(false);
    const config = parseOrreryConfig({ ...hooksConfig([notify]), experimental: { hooks: true } });
    expect(config.hooks?.list?.map((hook) => hook.id)).toEqual(["notify-failures"]);
    // Only a `true` opts in.
    expect(configIssues({ ...hooksConfig([notify]), experimental: { hooks: false } })).toEqual([
      { path: "hooks", message: HOOKS_FLAG_OFF_MESSAGE },
    ]);
  });

  it("checks a file by its own opt-ins and the environment, never by the running process's opt-in (#1950)", () => {
    // A daemon that started from a file opting in: the file it would start with next must opt in itself.
    flag(false);
    setProcessOptIns({ hooks: true });
    try {
      expect(configIssues(hooksConfig([notify]))).toEqual([{ path: "hooks", message: HOOKS_FLAG_OFF_MESSAGE }]);
      expect(configIssues({ version: 3 })).toEqual([{ path: "version", message: HOOKS_FLAG_OFF_MESSAGE }]);
      expect(configIssues({ ...hooksConfig([notify]), experimental: { hooks: true } })).toEqual([]);
      // The environment's opt-in reaches every start, so it still counts.
      flag(true);
      expect(configIssues(hooksConfig([notify]))).toEqual([]);
    } finally {
      setProcessOptIns({});
    }
  });

  it("accepts version 3 without hooks with the flag on, and command rules under it", () => {
    flag(true);
    expect(parseOrreryConfig({ version: 3 }).version).toBe(3);
  });
});

describe("validation reports every invalid hook by its path and no source values (#1933)", () => {
  it("names each problem in hooks.list by path", () => {
    flag(true);
    const bad = [
      notify,
      { ...denyPsql, id: "regex", match: { tool: "^psql$" } },
      { ...denyPsql, id: "unknown-field", match: { outcome: "failure" } },
      { ...denyPsql, id: "fixed-failure", onFailure: "continue" },
      { ...denyPsql, id: "slow", timeout: 31 },
      { ...notify, id: "two-handlers", command: { program: "/opt/hooks/x" } },
      { id: "no-handler", event: "run.finished" },
      { ...page, id: "literal-env", env: { MODE: "literal-env-value-canary" } },
      { ...page, id: "unknown-secret", env: { TOKEN: { secret: "missing-secret" } } },
      { ...notify },
    ];
    const issues = configIssues(hooksConfig(bad));
    const paths = issues.map((issue) => issue.path);
    expect(paths).toContain("hooks.list[1].match.tool");
    expect(paths).toContain("hooks.list[2].match");
    expect(paths).toContain("hooks.list[3].onFailure");
    expect(paths).toContain("hooks.list[4].timeout");
    expect(paths).toContain("hooks.list[5]");
    expect(paths).toContain("hooks.list[6]");
    expect(paths).toContain("hooks.list[9].id");
    expect(paths).not.toContain("hooks.list[7].env.MODE");
    const text = JSON.stringify(issues);
    for (const value of ["^psql$", "literal-env-value-canary", "hooks.example.com", "deny-prod.mjs", "/opt/hooks/x"])
      expect(text).not.toContain(value);
  });

  it("checks secret references against secrets: defined, on the daemon's host, not pinned", () => {
    flag(true);
    const raw = {
      ...hooksConfig([
        { ...page, id: "missing", env: { A: { secret: "missing-secret" } } },
        { ...page, id: "remote", env: { A: { secret: "remote-secret" } } },
        { ...notify, id: "pinned", http: { url: "https://hooks.example.com/x", signingKey: { secret: "pinned" } } },
        {
          ...notify,
          id: "header",
          http: { url: "https://hooks.example.com/x", headers: { Authorization: { secret: "remote-secret" } } },
        },
        // A member every object has is no more configured than any other unknown id.
        { ...page, id: "inherited", env: { A: { secret: "constructor" } } },
      ]),
      hosts: [
        { id: "local", type: "local" },
        { id: "box", type: "ssh", host: "box.example" },
      ],
    };
    raw.secrets = {
      ...secrets,
      "remote-secret": { host: "box", provider: "env", name: "REMOTE" },
      pinned: { host: "local", provider: "env", name: "PINNED", destination: "https://judge.example" },
    } as typeof secrets;
    const issues = configIssues(raw);
    expect(issues.map((issue) => issue.path)).toEqual([
      "hooks.list[0].env.A",
      "hooks.list[1].env.A",
      "hooks.list[2].http.signingKey",
      "hooks.list[3].http.headers.Authorization",
      "hooks.list[4].env.A",
    ]);
    expect(issues[1]!.message).toMatch(/daemon's own host/);
  });

  it("refuses repository sources until they exist, a source twice and a bad allowed URL", () => {
    flag(true);
    const issues = configIssues(
      hooksConfig([], { sources: ["daemon", "repo"], http: { allowedUrls: ["ftp://x/*", "https://ok/*"] } }),
    );
    expect(issues.map((issue) => issue.path)).toEqual(["hooks.sources[1]", "hooks.http.allowedUrls[0]"]);
    expect(issues[0]!.message).toMatch(/not available yet/);
    expect(configIssues(hooksConfig([], { sources: ["daemon", "daemon"] })).map((issue) => issue.path)).toEqual([
      "hooks.sources",
    ]);
  });

  it("refuses unknown keys in the hooks section", () => {
    flag(true);
    expect(configIssues(hooksConfig([], { async: true })).map((issue) => issue.path)).toEqual(["hooks"]);
  });

  it("writes issue paths with list positions in brackets", () => {
    expect(formatHookIssuePath(["hooks", "list", 2, "match", "tool"])).toBe("hooks.list[2].match.tool");
    expect(formatHookIssuePath([0, "id"])).toBe("[0].id");
  });
});

describe("workflow and node hooks (#1933)", () => {
  it("accepts the design's workflow example with the marker", () => {
    flag(true);
    const def = WorkflowDefinitionSchema.parse(withHooks());
    expect(def.hooks).toEqual([reviewNeedsTests]);
    expect(def.nodes.review!.hooks).toEqual([buildContext]);
    expect(def.capabilities).toEqual({ hooks: true });
  });

  it("needs capabilities: { hooks: true }, which releases without hooks refuse as an unknown key", () => {
    flag(true);
    const { capabilities: _, ...unmarked } = withHooks();
    expect(workflowIssues(unmarked)).toEqual([
      { path: "capabilities.hooks", message: expect.stringContaining("capabilities: { hooks: true }") },
    ]);
    const nodeOnly = {
      ...WORKFLOW,
      nodes: { ...WORKFLOW.nodes, review: { ...WORKFLOW.nodes.review, hooks: [buildContext] } },
    };
    expect(workflowIssues(nodeOnly).map((issue) => issue.path)).toEqual(["capabilities.hooks"]);
    // `capabilities` as releases without hooks parse it (strict since 0.8.0) refuses the marker.
    expect(CapabilityScopeSchema.safeParse({ hooks: true }).success).toBe(false);
  });

  it("is refused with the flag off, naming the flag, wherever hooks or the marker appear", () => {
    flag(false);
    expect(workflowIssues(withHooks())).toEqual([
      { path: "capabilities.hooks", message: HOOKS_FLAG_OFF_MESSAGE },
      { path: "hooks", message: HOOKS_FLAG_OFF_MESSAGE },
      { path: "nodes.review.hooks", message: HOOKS_FLAG_OFF_MESSAGE },
    ]);
  });

  it("refuses events a scope never sees and matcher fields its scope fixes", () => {
    flag(true);
    const issues = workflowIssues(
      withHooks({
        hooks: [
          { ...reviewNeedsTests, id: "plan", event: "plan.changed", match: undefined, onFailure: undefined },
          { ...reviewNeedsTests, id: "wf", match: { workflow: "ai-sdlc" } },
        ],
        nodes: {
          ...WORKFLOW.nodes,
          review: {
            ...WORKFLOW.nodes.review,
            hooks: [
              { ...buildContext, id: "admit", event: "run.admit" },
              { ...buildContext, id: "node", match: { node: "review" } },
              buildContext,
              buildContext,
            ],
          },
        },
      }),
    );
    expect(issues.map((issue) => issue.path)).toEqual([
      "hooks[0].event",
      "hooks[1].match.workflow",
      "nodes.review.hooks[0].event",
      "nodes.review.hooks[1].match.node",
      "nodes.review.hooks[3].id",
    ]);
  });

  it("refuses hooks on a node inside an inline graph", () => {
    flag(true);
    const def = withHooks({
      nodes: {
        ...WORKFLOW.nodes,
        loop: {
          type: "loop",
          mode: "while",
          condition: "false",
          body: {
            graph: {
              start: "s",
              nodes: { s: { type: "start" }, inner: { type: "end", hooks: [buildContext] } },
              edges: [{ from: "s", to: "inner" }],
            },
          },
        },
      },
    });
    expect(workflowIssues(def).map((issue) => issue.path)).toEqual(["nodes.loop.body.graph.nodes.inner.hooks"]);
  });
});

describe("the hooks a run uses (#1933)", () => {
  it("are the generation's daemon hooks then the workflow's then its nodes', by sources", () => {
    flag(true);
    const config = parseOrreryConfig(hooksConfig([notify]));
    const workflow = WorkflowDefinitionSchema.parse(withHooks());
    expect(runHooks(config, workflow).map((hook) => hook.ref)).toEqual([
      "daemon/notify-failures",
      "workflow/ai-sdlc/review-needs-tests",
      "node/ai-sdlc/review/build-context",
    ]);
    const onlyDaemon = parseOrreryConfig(hooksConfig([notify], { sources: ["daemon"] }));
    expect(runHooks(onlyDaemon, workflow).map((hook) => hook.ref)).toEqual(["daemon/notify-failures"]);
    expect(runHooks(parseOrreryConfig({}), workflow)).toHaveLength(2);
  });

  it("names each hook by an unambiguous reference", () => {
    const origins: HookOrigin[] = [
      { scope: "daemon" },
      { scope: "workflow", workflowId: "ai-sdlc" },
      { scope: "node", workflowId: "ai-sdlc", nodeId: "re_view-1" },
    ];
    for (const origin of origins) {
      expect(parseHookRef(hookRef(origin, "my-hook"))).toEqual({ origin, id: "my-hook" });
      expect(hookRef(origin, "my-hook")).toBe(`${hookSourceId(origin)}/my-hook`);
    }
    for (const bad of ["", "daemon", "daemon/a/b", "repo/x", "workflow/a", "node/a/b", "daemon/../x", "daemon/a b"])
      expect(parseHookRef(bad), bad).toBeUndefined();
  });
});
