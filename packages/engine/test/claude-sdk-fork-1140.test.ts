/**
 * Forking an earlier step's Claude Agent SDK session through a run (#1140): a step with `fork`
 * branches the session of node `from`'s completed step, at that step's start or end, in a git
 * worktree of its own; the run log says which session, step and point it branched.
 *
 * `claude` is the stand-in (agents' fixtures/claude-sdk-stand-in.mjs), which keeps each session's
 * prompts and copies a fork's transcript up to the point it names.
 */
import { execFileSync } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost, openClaudeSdkSession, type OpenSessionOptions } from "@orrery/agents";
import {
  parseOrreryConfig,
  parseWorkflow,
  TemplateRegistry,
  validateWorkflow,
  WorkflowRegistry,
  type OrreryEvent,
} from "@orrery/core";
import { GitWorktreeProvider, LocalWorkspaceProvider, Orchestrator, type WorkspaceProvider } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const STAND_IN = fileURLToPath(new URL("../../agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url));

const forking = `
id: forking
name: Forking
start: s
nodes:
  s: { type: start }
  plan: { type: agent, agent: { role: coder }, prompt: "hello plan" }
  impl: { type: agent, agent: { role: coder }, prompt: "hello impl" }
  reviewStart: { type: agent, agent: { role: coder }, prompt: "history", fork: { from: impl } }
  reviewEnd: { type: agent, agent: { role: coder }, prompt: "history", fork: { from: impl, at: end } }
  e: { type: end }
edges:
  - { from: s, to: plan }
  - { from: plan, to: impl }
  - { from: impl, to: reviewStart }
  - { from: reviewStart, to: reviewEnd }
  - { from: reviewEnd, to: e }
`;

let dir: string;
let repo: string;
let claude: string;
let log: string;
let transcripts: string;
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-fork-1140-")));
  repo = join(dir, "repo");
  claude = join(dir, "claude");
  log = join(dir, "stand-in.log");
  transcripts = join(dir, "transcripts");
  await mkdir(repo);
  await mkdir(transcripts);
  const git = (...args: string[]) => execFileSync("git", args, { cwd: repo, stdio: "ignore" });
  git("init", "-q", "-b", "main");
  git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "init");
  await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
  // Forking is incubating until verified against the real Claude Code.
  vi.stubEnv("ORRERY_INCUBATING", "session-fork");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

function orchestrator(workspaceProvider: WorkspaceProvider, workflow = forking) {
  const config = parseOrreryConfig({
    secrets: { "deploy-a": { host: "local", provider: "env", name: "DEPLOY_A" } },
    agents: [{ id: "claude", command: "unused", roles: ["coder"], sessionMode: "per-run" }],
  });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(workflow));
  const stores = memoryStores();
  const opened: OpenSessionOptions[] = [];
  const o = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(config),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider,
    secretUse: async () => {},
    sessionFactory: (options: OpenSessionOptions) => {
      opened.push(options);
      return openClaudeSdkSession({
        agent: options.agent,
        hostId: options.host.id,
        cwd: options.cwd,
        preflight: {
          executable: claude,
          env: { PATH: process.env.PATH ?? "", STAND_IN_TRANSCRIPTS: transcripts, STAND_IN_LOG: log },
        },
        startupTimeoutMs: 5_000,
        exitGraceMs: 2_000,
        ...(options.fork ? { fork: options.fork } : {}),
        ...(options.onSessionContinuity ? { onSessionContinuity: options.onSessionContinuity } : {}),
      });
    },
  });
  return { o, stores, opened };
}

const of = <T extends OrreryEvent["type"]>(events: OrreryEvent[], type: T) =>
  events.filter((e): e is Extract<OrreryEvent, { type: T }> => e.type === type);

describe("forking a step's Claude session through a run (#1140)", () => {
  it("branches impl's session at its start and at its end, each in a worktree of its own", async () => {
    const { o, stores } = orchestrator(
      new GitWorktreeProvider({
        host: new LocalHost({ id: "local", type: "local" }),
        repo,
        worktreeRoot: join(dir, "worktrees"),
      }),
    );
    const state = await o.startAndRun({ workflowId: "forking" });
    expect(state.run.status).toBe("completed");
    const events = await stores.events.read(state.run.id);
    const stepOf = (node: string) => Object.values(state.steps).find((s) => s.nodeId === node)!;
    const impl = stepOf("impl");

    const opened = of(events, "agent.session.opened");
    // plan and impl share the run's pooled session; each fork opens one of its own.
    expect(opened).toHaveLength(3);
    const source = opened[0]!.payload;
    expect(source.acpSessionId).toEqual(expect.any(String));
    expect(source.cwd).toBe(repo);
    const turnsOf = (stepRunId: string) => ({
      started: of(events, "agent.turn.started").filter((e) => e.payload.stepRunId === stepRunId),
      completed: of(events, "agent.turn.completed").filter((e) => e.payload.stepRunId === stepRunId),
    });
    const implStart = turnsOf(impl.id).started[0]!.payload.forkPoint;
    const implEnd = turnsOf(impl.id).completed.at(-1)!.payload.forkPoint;
    expect(implStart).toEqual(expect.any(String));
    expect(implEnd).toEqual(expect.any(String));
    expect(implEnd).not.toBe(implStart);
    // The first turn of the run began with nothing to fork.
    expect(turnsOf(stepOf("plan").id).started[0]!.payload.forkPoint).toBeNull();

    const forks = opened.slice(1).map((e) => e.payload);
    expect(forks.map((f) => f.fork)).toEqual([
      { fromStepRunId: impl.id, fromSessionId: source.sessionId, at: implStart, point: "start" },
      { fromStepRunId: impl.id, fromSessionId: source.sessionId, at: implEnd, point: "end" },
    ]);
    // The run's state says which step each fork branched, for the app to draw it beside it.
    expect(stepOf("reviewStart").forkedFrom).toEqual({ stepRunId: impl.id, point: "start" });
    expect(stepOf("reviewEnd").forkedFrom).toEqual({ stepRunId: impl.id, point: "end" });
    expect(impl.forkedFrom).toBeUndefined();
    // Never the run's checkout, never each other's.
    const cwds = forks.map((f) => f.cwd);
    expect(new Set([repo, ...cwds]).size).toBe(3);
    for (const [i, f] of forks.entries()) {
      const step = stepOf(i === 0 ? "reviewStart" : "reviewEnd");
      expect(f.cwd).toBe(join(dir, "worktrees", "forks", step.id));
      expect(execFileSync("git", ["symbolic-ref", "--short", "HEAD"], { cwd: f.cwd, encoding: "utf8" }).trim()).toBe(
        `orrery/forks/${step.id}`,
      );
    }

    // What each fork's Claude Code was asked for, and what it saw.
    const launches = (await readFile(log, "utf8"))
      .split("\n")
      .filter(Boolean)
      .map((l) => JSON.parse(l) as { argv?: string[]; cwd?: string })
      .filter((l) => l.argv?.includes("--fork-session"));
    expect(launches.map((l) => l.cwd)).toEqual(cwds);
    expect(launches[0]!.argv).toContain(`--resume-session-at=${implStart}`);
    expect(launches[1]!.argv).toContain(`--resume-session-at=${implEnd}`);
    const said = (stepRunId: string) =>
      of(events, "agent.update")
        .filter((e) => e.payload.stepRunId === stepRunId && e.payload.update.kind === "agent_message_chunk")
        .map((e) => e.payload.update.text ?? "")
        .join("");
    const startSaw = said(stepOf("reviewStart").id);
    const endSaw = said(stepOf("reviewEnd").id);
    expect(startSaw).toContain("hello plan");
    expect(startSaw).not.toContain("hello impl");
    expect(endSaw).toContain("hello plan");
    expect(endSaw).toContain("hello impl");
    // Neither fork saw the other's turn.
    expect(endSaw.match(/history/g)).toHaveLength(1);
  });

  it("refuses a fork step where the workspace gives a fork no checkout of its own", async () => {
    const { o, opened } = orchestrator(new LocalWorkspaceProvider(repo));
    const state = await o.startAndRun({ workflowId: "forking" });
    expect(state.run.status).toBe("failed");
    const review = Object.values(state.steps).find((s) => s.nodeId === "reviewStart")!;
    expect(review.error).toMatchObject({ code: "NOT_SUPPORTED" });
    expect(review.error?.message).toMatch(/no checkout of its own/);
    expect(opened.some((x) => x.fork)).toBe(false);
  });

  it("opens no fork while forking is still incubating", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const { o, opened } = orchestrator(
      new GitWorktreeProvider({
        host: new LocalHost({ id: "local", type: "local" }),
        repo,
        worktreeRoot: join(dir, "worktrees"),
      }),
    );
    const state = await o.startAndRun({ workflowId: "forking" });
    expect(state.run.status).toBe("failed");
    const review = Object.values(state.steps).find((s) => s.nodeId === "reviewStart")!;
    expect(review.error).toMatchObject({ code: "NOT_SUPPORTED" });
    expect(review.error?.message).toMatch(/incubating/);
    expect(opened.some((x) => x.fork)).toBe(false);
  });

  it("holds a fork whose copied history carries a secret the forking step is not given", async () => {
    // impl had a dummy secret of its own; review has no grant, so it must not inherit impl's context.
    const secretive = forking
      .replace("id: forking", "id: forking\ninputSchema:\n  fields:\n    token: { type: secret, required: true }")
      .replace(
        'impl: { type: agent, agent: { role: coder }, prompt: "hello impl" }',
        'impl: { type: agent, agent: { role: coder }, prompt: "hello impl", secretEnv: { DEPLOY_TOKEN: token } }',
      );
    vi.stubEnv("DEPLOY_A", "dummy-not-a-real-secret");
    const { o, opened, stores } = orchestrator(
      new GitWorktreeProvider({
        host: new LocalHost({ id: "local", type: "local" }),
        repo,
        worktreeRoot: join(dir, "worktrees"),
      }),
      secretive,
    );
    const state = await o.startAndRun({ workflowId: "forking", vars: { token: "deploy-a" } });
    expect(state.run.status).toBe("failed");
    const stepOf = (node: string) => Object.values(state.steps).find((s) => s.nodeId === node)!;
    // impl's secret inputs gave it a session of its own, so forking at its start copies nothing:
    // that step opens a fresh session.
    expect(stepOf("reviewStart").status).toBe("completed");
    // Forking at its end would copy impl's turn: held, and no fork was launched for it.
    expect(stepOf("reviewEnd").error).toMatchObject({ code: "NOT_SUPPORTED" });
    expect(stepOf("reviewEnd").error?.message).toMatch(/'impl', which had secret inputs/);
    expect(opened.some((x) => x.fork)).toBe(false);
    const forkLaunches = (await readFile(log, "utf8")).split("\n").filter((l) => l.includes("--fork-session"));
    expect(forkLaunches).toHaveLength(0);
    const events = await stores.events.read(state.run.id);
    expect(of(events, "agent.session.opened").flatMap((e) => (e.payload.fork ? [e.payload.fork] : []))).toEqual([
      expect.objectContaining({ fromStepRunId: stepOf("impl").id, point: "start", empty: true }),
    ]);
    expect(JSON.stringify(events)).not.toContain("dummy-not-a-real-secret");
  });

  it("holds a fork of a session that was itself forked, whose inherited history it cannot check", async () => {
    const nested = forking
      .replace(
        "  e: { type: end }",
        '  again: { type: agent, agent: { role: coder }, prompt: "history", fork: { from: reviewEnd, at: end } }\n  e: { type: end }',
      )
      .replace("  - { from: reviewEnd, to: e }", "  - { from: reviewEnd, to: again }\n  - { from: again, to: e }");
    const { o, opened } = orchestrator(
      new GitWorktreeProvider({
        host: new LocalHost({ id: "local", type: "local" }),
        repo,
        worktreeRoot: join(dir, "worktrees"),
      }),
      nested,
    );
    const state = await o.startAndRun({ workflowId: "forking" });
    expect(state.run.status).toBe("failed");
    const again = Object.values(state.steps).find((s) => s.nodeId === "again")!;
    expect(again.error).toMatchObject({ code: "NOT_SUPPORTED" });
    expect(again.error?.message).toMatch(/inherited from another session/);
    // reviewStart and reviewEnd forked impl; the nested fork was never opened.
    expect(opened.filter((x) => x.fork)).toHaveLength(2);
    const forkLaunches = (await readFile(log, "utf8")).split("\n").filter((l) => l.includes("--fork-session"));
    expect(forkLaunches).toHaveLength(2);
  });

  it("checks fork.from when the workflow is validated", () => {
    const def = (from: string) =>
      parseWorkflow(`
id: bad
name: Bad
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, prompt: "x", fork: { from: ${from} } }
  g: { type: gate, question: "ok?", options: [yes] }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
`);
    expect(validateWorkflow(def("ghost")).errors.map((e) => e.message)).toContain(
      "fork references unknown node 'ghost'",
    );
    expect(validateWorkflow(def("a")).errors.map((e) => e.message)).toContain("a step cannot fork its own session");
    expect(validateWorkflow(def("g")).errors.map((e) => e.message)).toContain("fork.from 'g' is not an agent node");
  });
});
