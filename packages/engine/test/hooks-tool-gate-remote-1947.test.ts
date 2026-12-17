/**
 * #1947: the `tool.pre` gate of a session whose agent runs on another host (an SSH host). The hooks
 * run here, on the daemon's host (the runner is called in this process); the call's paths are made
 * relative to the workspace on the agent's host; a path outside it is `<outside>` in every payload
 * mode, in `paths` and in the title; and the hook is given no workspace directory, since the agent's
 * is not on this host. A session on this host is as before: a `payload: full` hook keeps an outside
 * path, and the hook is told the run's workspace.
 */
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hookProcessSlots, type HookCommandRequest, type HookCommandResult, type ToolPreQuery } from "@orrery/agents";
import { hookCommandVariables, HookDefinitionSchema, hookRef, type DeclaredHook } from "@orrery/core";
import { HookToolGate, type HookToolGateOptions } from "../src/index.js";

/** The workspace on the SSH host: a path that is not on this one. */
const REMOTE_WS = "/home/builder/checkouts/app";
const DAEMON = { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.135" };

let base: string;
let configDir: string;
let pinned: string;
beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-remote-gate-")));
  configDir = join(base, "config");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await mkdir(join(base, "workspace"), { recursive: true });
  await writeFile(join(configDir, "hooks", "gate.sh"), "#!/bin/sh\n");
  pinned = join(base, "pinned-gate");
  await writeFile(pinned, "#!/bin/sh\n");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true });
});

const sha = (text: string) => `sha256:${createHash("sha256").update(text).digest("hex")}`;
const ok: HookCommandResult = {
  outcome: "ok",
  decision: "continue",
  exitCode: 0,
  signal: null,
  completion: "verified",
  stderr: "",
  scratchRemoved: true,
  durationMs: 1,
};

function gate(payload: "summary" | "full", options: Partial<HookToolGateOptions> = {}) {
  const runs: { pid: number; request: HookCommandRequest; envelope: Record<string, unknown>; text: string }[] = [];
  const declared: DeclaredHook = {
    origin: { scope: "daemon" },
    sourceId: "daemon",
    ref: hookRef({ scope: "daemon" }, "guard"),
    definition: HookDefinitionSchema.parse({
      id: "guard",
      event: "tool.pre",
      payload,
      command: { program: "${ORRERY_HOOKS_DIR}/gate.sh" },
    }),
  };
  const g = new HookToolGate({
    hooks: [declared],
    variables: hookCommandVariables(configDir, "posix"),
    context: () => ({
      run: { id: "run_1", rootRunId: "run_1", workflowId: "flow", workflowVersion: "1" },
      step: { id: "step_1", nodeId: "build", nodeType: "agent", attempt: 1, agentId: "claude", hostId: "build-box" },
      secrets: { redactSecrets: <T>(value: T): T => value },
    }),
    trust: {
      check: async (h) => ({
        trusted: true,
        ref: h.ref,
        trustHash: sha("t"),
        program: pinned,
        programDigest: sha("p"),
      }),
    },
    writableRoots: async () => [{ source: "workspace.root", path: join(base, "workspace") }],
    daemon: DAEMON,
    workspaceRoot: join(base, "workspace"),
    slots: hookProcessSlots(2),
    runner: async (request: HookCommandRequest) => {
      const text = Buffer.from(request.envelope).toString("utf8");
      runs.push({ pid: process.pid, request, envelope: JSON.parse(text) as Record<string, unknown>, text });
      return ok;
    },
    ran: async () => undefined,
    ...options,
  });
  return { g, runs };
}

const read = (path: string, title = `Read ${path}`): ToolPreQuery => ({
  toolCallId: "tc_1",
  tool: "Read",
  kind: "read",
  title,
  paths: [path],
  basis: "default",
  decision: "allow",
});
const remote = { agentHost: { kind: "remote" as const, workspaceRoot: REMOTE_WS } };
const signal = () => new AbortController().signal;

describe("tool.pre for an agent on an SSH host (#1947)", () => {
  it("runs the hook here, with paths relative to the workspace on the agent's host", async () => {
    const { g, runs } = gate("summary", remote);
    await g.toolPre(read(`${REMOTE_WS}/src/a.ts`), signal());
    expect(runs).toHaveLength(1);
    expect(runs[0]!.pid).toBe(process.pid);
    expect(runs[0]!.envelope.payload).toMatchObject({ paths: ["src/a.ts"], title: { text: "Read src/a.ts" } });
    expect(runs[0]!.request.run).toEqual({ id: "run_1", stepRunId: "step_1" });
    expect(runs[0]!.text).not.toContain(REMOTE_WS);
    expect(runs[0]!.text).not.toContain("/home/builder");
  });

  it.each(["summary", "full"] as const)("a path outside it is <outside> with payload: %s", async (payload) => {
    const { g, runs } = gate(payload, remote);
    await g.toolPre(read("/home/builder/.ssh/config"), signal());
    expect(runs[0]!.envelope.payload).toMatchObject({ paths: ["<outside>"], title: { text: "Read <outside>" } });
    expect(runs[0]!.text).not.toContain("/home/builder");
  });

  it("writes the workspace's root in a title as the paths do", async () => {
    const { g, runs } = gate("full", remote);
    await g.toolPre(read(`${REMOTE_WS}/src`, `List ${REMOTE_WS}/src and ${REMOTE_WS}`), signal());
    expect(runs[0]!.envelope.payload).toMatchObject({ paths: ["src"], title: { text: "List src and ." } });
  });

  it("on this host, as before: a payload: full hook keeps an outside path, and is told the workspace", async () => {
    const { g, runs } = gate("full");
    await g.toolPre(read("/etc/hosts"), signal());
    expect(runs[0]!.envelope.payload).toMatchObject({ paths: ["/etc/hosts"], title: { text: "Read /etc/hosts" } });
    expect(runs[0]!.request.run).toEqual({ id: "run_1", stepRunId: "step_1", workspaceDir: join(base, "workspace") });
  });
});
