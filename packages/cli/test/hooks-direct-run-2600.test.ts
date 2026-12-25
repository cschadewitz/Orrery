/**
 * Hooks (#2600, #2601): a process that is not `orrery serve` cannot ask an owner's gate hooks. It
 * refuses a run that has one, before anything is recorded, instead of running it without the gate.
 * And trusting a hook in a new workspace leaves a store the daemon opens.
 */
import { chmod, mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { enterStoreFormat, fileStores } from "@orrery/store";
import { commands, type CommandContext } from "../src/commands/index.js";

let dir: string;
const posixOnly = it.skipIf(process.platform === "win32");

beforeEach(async () => {
  dir = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-direct-")));
  await mkdir(join(dir, "ws"));
  await mkdir(join(dir, "hooks"));
  await writeFile(join(dir, "hooks", "hook.sh"), '#!/bin/sh\necho \'{"decision":"block"}\'\n');
  await chmod(join(dir, "hooks", "hook.sh"), 0o755);
  await writeFile(
    join(dir, "ws", "gated.yaml"),
    `
id: gated
name: gated
version: "1"
start: s
nodes:
  s: { type: start }
  ok: { type: gate, question: Go on? }
  e: { type: end }
edges: [{ from: s, to: ok }, { from: ok, to: e }]
`,
  );
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

async function configure(hook: string | undefined) {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  await writeFile(
    join(dir, "ws", "orrery.config.yaml"),
    `version: 3
workflows: [./gated.yaml]
templates: []
humanInput: { mode: pause }
${hook ? `hooks:\n  list:\n    - { id: guard, ${hook}, command: { program: ${JSON.stringify(join(dir, "hooks", "hook.sh"))}, shell: sh } }\n` : ""}`,
  );
}

async function orrery(name: string, positionals: string[], flags: CommandContext["flags"] = {}) {
  const out: string[] = [];
  const code = await commands[name]!.run({
    cwd: join(dir, "ws"),
    configPath: undefined,
    positionals,
    flags: { quiet: true, ...flags },
    out: (line) => void out.push(line),
    err: () => undefined,
  } as CommandContext);
  return { code, out: out.join("\n") };
}

const runs = () => fileStores(join(dir, "ws", ".orrery")).events.listRuns();

describe("a run with a gate hook outside the daemon", () => {
  it.each([
    ["run.admit", "event: run.admit"],
    ["step.pre on one of its nodes", "event: step.pre, match: { node: ok }"],
    ["tool.pre for one tool", "event: tool.pre, match: { tool: Bash }"],
    ["its own workflow", 'event: run.admit, match: { workflow: "gat*" }'],
  ])("orrery run refuses it: %s", async (_name, hook) => {
    await configure(hook);
    await expect(orrery("run", ["gated"])).rejects.toMatchObject({
      code: "HOOK_REFUSED",
      message: expect.stringContaining("daemon/guard") as string,
      details: { workflowId: "gated", hooks: ["daemon/guard"] },
    });
    expect(await runs()).toEqual([]);
  });

  it.each([
    ["no hook", undefined],
    ["an observe hook", "event: run.finished"],
    ["a gate of another workflow", "event: run.admit, match: { workflow: other }"],
    ["a gate of a node it does not have", "event: step.pre, match: { node: deploy }"],
    ["a gate that is off", "event: run.admit, enabled: false"],
    ["a gate that objects to nothing when it fails", "event: run.admit, onFailure: continue"],
  ])("orrery run goes on with %s", async (_name, hook) => {
    await configure(hook);
    expect((await orrery("run", ["gated"])).code).toBe(3);
  });

  it("orrery answer and resume refuse it, and the question stays open", async () => {
    await configure(undefined);
    await orrery("run", ["gated"]);
    const [runId] = await runs();
    const stores = fileStores(join(dir, "ws", ".orrery"));
    const before = await stores.events.read(runId!);
    const asked = before.find((event) => event.type === "human.requested")!;
    const requestId = (asked.payload as { requestId: string }).requestId;
    // The run's own generation has no hook, so its answer goes through (docs/hooks.md, "Which hooks").
    await configure("event: step.pre");
    await orrery("run", ["gated"]).catch(() => undefined);
    expect((await orrery("answer", [requestId, "approve"])).code).toBe(0);

    // A run admitted with the hook, as the daemon would have left it waiting.
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    const { bootstrap } = await import("../src/bootstrap.js");
    const app = await bootstrap({ cwd: join(dir, "ws") });
    app.orchestrator.refuseRun = undefined;
    const parked = await app.orchestrator.startAndRun({ workflowId: "gated" });
    const events = await stores.events.read(parked.run.id);
    const [question] = await app.orchestrator.pendingInputs(parked.run.id);
    await expect(orrery("answer", [question!.id, "approve"])).rejects.toMatchObject({ code: "HOOK_REFUSED" });
    await expect(orrery("resume", [parked.run.id])).rejects.toMatchObject({ code: "HOOK_REFUSED" });
    expect(await stores.events.read(parked.run.id)).toEqual(events);
    // Only recording the answer drives nothing.
    expect((await orrery("answer", [question!.id, "approve"], { "no-resume": true })).code).toBe(0);
  });
});

posixOnly("trusting a hook before the first start leaves a store that opens (#2601)", async () => {
  await configure("event: run.admit");
  const reviewed = (await orrery("hooks", ["trust", "daemon/guard"])).out;
  const digest = (flag: string) => new RegExp(`--${flag} "?([^" ]+)"?`).exec(reviewed)![1]!;
  const trusted = await orrery("hooks", ["trust", "daemon/guard"], {
    definition: digest("definition"),
    program: digest("program"),
    interpreter: digest("interpreter"),
  });
  expect(trusted.out).toContain("trusted daemon/guard");
  // What `orrery serve` does first; it refused this store as one from before 0.7.
  await expect(
    enterStoreFormat(join(dir, "ws", ".orrery"), { appVersion: "test", mode: "write" }),
  ).resolves.toBeDefined();
});
