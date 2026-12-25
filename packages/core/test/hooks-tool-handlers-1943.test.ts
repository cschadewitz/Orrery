/**
 * #1943: the `mcp` and `orrery` handlers' definitions. An `orrery` hook names only a read tool, or
 * `cancel_run` (and `pause`, once the registry has it) on the run that triggered it: any other run
 * or mutate tool, a run tool on an event without a run, and a `runId` that is not the triggering
 * run are refused at validation. An `mcp` hook names a catalog server, checked where configuration
 * is validated. Templates take whole envelope fields and literals; nothing is interpolated.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  ActorViaSchema,
  CONFIG_HOOKS_VERSION,
  HookDefinitionSchema,
  hookHandlerKind,
  hookLoadIssues,
  hookTrustHash,
  isHookVia,
  OrreryConfigSchema,
  parseOrreryConfig,
  resolveHookTemplate,
  RunActorSchema,
  WorkflowDefinitionSchema,
} from "@orrery/core";

afterEach(() => {
  vi.unstubAllEnvs();
});

const parse = (definition: Record<string, unknown>) => HookDefinitionSchema.safeParse({ id: "h", ...definition });
const messages = (definition: Record<string, unknown>) =>
  (parse(definition).error?.issues ?? []).map((issue) => `${issue.path.join(".")}: ${issue.message}`);

describe("orrery hooks are refused at validation unless the tool is allowed (#1943)", () => {
  it.each(["start_workflow", "submit_request", "continue_run", "resume_run", "reconcile_admission"])(
    "refuses the run tool %s",
    (tool) => {
      expect(messages({ event: "step.finished", orrery: { tool } })).toEqual([
        expect.stringMatching(/^orrery\.tool: an orrery hook calls only a read tool, or cancel_run or pause/),
      ]);
    },
  );

  it.each([
    "respond_to_approval",
    "revise_input",
    "publish_workflow_draft",
    "create_workflow_draft",
    "message_agent",
    "set_session_control",
  ])("refuses the mutate or message tool %s", (tool) => {
    expect(parse({ event: "step.finished", orrery: { tool } }).success).toBe(false);
  });

  it("refuses pause until the registry has it, and a name no registry has", () => {
    expect(messages({ event: "step.finished", orrery: { tool: "pause" } })).toEqual([
      "orrery.tool: 'pause' is not in this daemon's operator registry yet",
    ]);
    expect(parse({ event: "step.finished", orrery: { tool: "drop_tables" } }).success).toBe(false);
  });

  it("takes a read tool anywhere, and cancel_run only where a run exists", () => {
    expect(parse({ event: "daemon.started", orrery: { tool: "list_runs" } }).success).toBe(true);
    expect(parse({ event: ["step.finished", "tool.pre"], orrery: { tool: "cancel_run" } }).success).toBe(true);
    for (const event of ["daemon.started", "plan.changed", "run.admit"])
      expect(messages({ event, orrery: { tool: "cancel_run" } })).toEqual([
        expect.stringContaining(`cancel_run acts on the run that triggered the hook, and ${event} has no run`),
      ]);
  });

  it("acts only on the triggering run: runId is { field: run.id } or absent, never another", () => {
    expect(
      parse({ event: "step.finished", orrery: { tool: "list_steps", input: { runId: { field: "run.id" } } } }).success,
    ).toBe(true);
    for (const runId of ["run_01JF8Z6W3K2M4N5P6Q7R8S9T0X", { field: "run.rootRunId" }, { field: "step.id" }])
      expect(parse({ event: "step.finished", orrery: { tool: "cancel_run", input: { runId } } }).success).toBe(false);
    expect(
      parse({ event: "step.finished", orrery: { tool: "list_runs", input: { parent: { field: "run.rootRunId" } } } })
        .success,
    ).toBe(false);
    // Orrery fills in the daemon targeted.
    expect(parse({ event: "step.finished", orrery: { tool: "list_runs", input: { target: "x" } } }).success).toBe(
      false,
    );
  });
});

describe("mcp hooks and templates (#1943)", () => {
  it("takes a server, a tool and a template of literals and envelope fields", () => {
    const parsed = parse({
      event: "run.finished",
      mcp: { server: "pager", tool: "page", input: { run: { field: "run.id" }, severity: "high", n: 2 } },
    });
    expect(parsed.success).toBe(true);
    expect(hookHandlerKind(parsed.data!)).toBe("mcp");
  });

  it("never interpolates: a literal holding a reference is refused, as is a payload field", () => {
    expect(
      parse({ event: "run.finished", mcp: { server: "pager", tool: "page", input: { text: "run ${run.id}" } } })
        .success,
    ).toBe(false);
    expect(
      parse({ event: "run.finished", mcp: { server: "pager", tool: "page", input: { text: "{{payload.title}}" } } })
        .success,
    ).toBe(false);
    expect(
      parse({ event: "tool.post", mcp: { server: "pager", tool: "page", input: { t: { field: "payload.title" } } } })
        .success,
    ).toBe(false);
  });

  it("refuses a field the event never has", () => {
    expect(
      messages({ event: "daemon.started", mcp: { server: "pager", tool: "page", input: { r: { field: "run.id" } } } }),
    ).toEqual(["mcp.input.r: daemon.started has no run.id"]);
    expect(
      messages({ event: "run.finished", mcp: { server: "pager", tool: "page", input: { s: { field: "step.id" } } } }),
    ).toEqual(["mcp.input.s: run.finished has no step.id"]);
  });

  it("names exactly one handler", () => {
    expect(
      messages({ event: "run.finished", mcp: { server: "p", tool: "t" }, orrery: { tool: "list_runs" } }),
    ).toContain(": name exactly one handler");
  });

  it("resolves a template from the envelope whole, and says which field is missing", () => {
    const envelope = { hookId: "h", run: { id: "run_1" }, step: { attempt: 2 } };
    expect(
      resolveHookTemplate({ r: { field: "run.id" }, a: { field: "step.attempt" }, lit: "x", no: null }, envelope),
    ).toEqual({ ok: true, input: { r: "run_1", a: 2, lit: "x", no: null } });
    expect(resolveHookTemplate({ h: { field: "step.hostId" } }, envelope)).toEqual({ ok: false, field: "step.hostId" });
  });

  it("covers the server or tool and the template in the trust hash", () => {
    const origin = { scope: "daemon" } as const;
    const hash = (definition: Record<string, unknown>, server = "m1:a") =>
      hookTrustHash({
        origin,
        definition: HookDefinitionSchema.parse({ id: "h", event: "run.finished", ...definition }),
        ...("mcp" in definition && server ? { serverDefinition: server } : {}),
      });
    const base = hash({ mcp: { server: "pager", tool: "page", input: { a: "1" } } });
    expect(hash({ mcp: { server: "pager2", tool: "page", input: { a: "1" } } })).not.toBe(base);
    expect(hash({ mcp: { server: "pager", tool: "page2", input: { a: "1" } } })).not.toBe(base);
    expect(hash({ mcp: { server: "pager", tool: "page", input: { a: "2" } } })).not.toBe(base);
    // What the server is counts too: an mcp hook is never trusted without it.
    expect(hash({ mcp: { server: "pager", tool: "page", input: { a: "1" } } }, "m1:b")).not.toBe(base);
    expect(() => hash({ mcp: { server: "pager", tool: "page" } }, "")).toThrow(TypeError);
    expect(hash({ orrery: { tool: "list_runs" } })).not.toBe(hash({ orrery: { tool: "list_agents" } }));
  });

  it("refuses at validation an mcp server that is not in the capability catalog", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    const daemon = (mcpServers: Record<string, unknown>) =>
      OrreryConfigSchema.safeParse({
        version: CONFIG_HOOKS_VERSION,
        capabilities: { mcpServers },
        hooks: { list: [{ id: "page", event: "run.finished", mcp: { server: "pager", tool: "page" } }] },
      });
    const refused = daemon({});
    expect(refused.success).toBe(false);
    expect(refused.error!.issues).toContainEqual(
      expect.objectContaining({ path: ["hooks", "list", 0, "mcp", "server"] }),
    );
    expect(daemon({ pager: { command: "/usr/local/bin/pager-mcp" } }).success).toBe(true);

    const config = parseOrreryConfig({ version: CONFIG_HOOKS_VERSION });
    const workflow = WorkflowDefinitionSchema.parse({
      id: "flow",
      name: "Flow",
      version: "1",
      start: "start",
      capabilities: { hooks: true },
      hooks: [{ id: "page", event: "run.finished", mcp: { server: "pager", tool: "page" } }],
      nodes: { start: { type: "start" }, done: { type: "end" } },
      edges: [{ from: "start", to: "done" }],
    });
    expect(await hookLoadIssues({ config, workflows: [workflow], configDir: "/tmp" })).toEqual([
      { path: "workflows.flow.hooks[0].mcp.server", message: expect.stringContaining("capability catalog") },
    ]);
  });
});

describe("via has a hook variant (#1943)", () => {
  it("parses a hook's via and a coordinator's, and tells them apart", () => {
    const hook = { hook: "daemon/stop-on-fail", delivery: "hd_0123456789ABCDEFGHJKMNPQRS" };
    const coordinator = { coordinator: "thr_0123456789ABCDEFGHJKMNPQRS", action: "ca_1" };
    expect(ActorViaSchema.parse(hook)).toEqual(hook);
    expect(ActorViaSchema.parse(coordinator)).toEqual(coordinator);
    expect(isHookVia(ActorViaSchema.parse(hook))).toBe(true);
    expect(isHookVia(ActorViaSchema.parse(coordinator))).toBe(false);
    expect(RunActorSchema.parse({ principalId: "owner", via: hook })).toEqual({ principalId: "owner", via: hook });
    expect(ActorViaSchema.safeParse({ hook: "not a ref", delivery: "x" }).success).toBe(false);
  });
});
