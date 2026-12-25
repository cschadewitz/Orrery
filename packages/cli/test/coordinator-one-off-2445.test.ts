// A one-off workflow's approval card in `orrery coordinator chat` (#2445).
import { Readable } from "node:stream";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OrreryError } from "@orrery/core";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon, stubCoordinatorModel, type CoordinatorModel } from "@orrery/daemon";
import { ONE_OFF_ACTION_EXAMPLE, type CoordinatorActionDetailView } from "@orrery/protocol";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../../daemon/src/auth/index.js";
import { emptyFixture } from "../../daemon/test/fixture.js";
import { coordinatorCommand } from "../src/commands/coordinator.js";
import { oneOffCardLines } from "../src/commands/one-off-card.js";

const DIGEST = `sha256:${"a".repeat(64)}`;
const EXPIRES = "2026-12-26T09:00:00.000Z";
const action = (extra: Partial<CoordinatorActionDetailView> = {}): CoordinatorActionDetailView => ({
  id: "act_1",
  changedSeq: 4,
  callId: "call_1",
  tool: "run_one_off_workflow",
  effect: "mutate",
  argsDigest: DIGEST,
  expiresAt: EXPIRES,
  status: "proposed",
  proposedAt: "2026-12-25T09:00:00.000Z",
  threadId: "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB",
  args: structuredClone(ONE_OFF_ACTION_EXAMPLE),
  ...extra,
});

const closers: (() => Promise<void>)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
});
afterEach(async () => {
  for (const close of closers.splice(0)) await close();
  vi.unstubAllEnvs();
});

/** Run a chat against a daemon whose coordinator has `actions` waiting and answers `decide`. */
async function chat(
  typed: string[],
  /** Read at each list, so a test can change what the daemon has recorded. */
  actions: CoordinatorActionDetailView[],
  decide: CoordinatorModel["actionsDecide"] = async () => {
    throw new Error("unexpected");
  },
) {
  const { orchestrator } = emptyFixture();
  const reads = new ReadModel({ orchestrator });
  const credentials = new CredentialStore();
  const owner = await credentials.issue({ principal: "laptop", preset: "owner" });
  const model: CoordinatorModel = {
    ...stubCoordinatorModel({ journal: new InMemoryCoordinatorJournal() }),
    actionsList: async () => ({ actions, total: actions.length, asOf: EXPIRES }),
    actionsDecide: decide,
  };
  const handle = await startDaemon({
    capabilities: ["runs.read", "runs.control"],
    orreryVersion: "test",
    reads,
    source: orchestrator,
    control: new ControlModel({ orchestrator, reads }),
    coordinatorSource: { model },
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orchestrator) },
  });
  closers.push(() => handle.close());
  vi.stubEnv("ORRERY_DAEMON_TOKEN", owner.token);
  const out: string[] = [];
  const err: string[] = [];
  const ctx = {
    cwd: process.cwd(),
    flags: {},
    positionals: ["chat"],
    out: (line: string) => out.push(line),
    err: (line: string) => err.push(line),
  };
  const code = await coordinatorCommand(ctx, handle.url, {
    input: Readable.from([...typed, "/quit"].map((line) => `${line}\n`)),
    pollMs: 10,
  });
  expect(code).toBe(0);
  return { out, err };
}

describe("a one-off workflow's card in the terminal (#2445)", () => {
  it("prints the whole graph, with Orrery's reading marked", () => {
    const { lines, approvable } = oneOffCardLines(action());
    const text = lines.join("\n");
    expect(approvable).toBe(true);
    for (const said of [
      "Task: Add a CSV export to the runs page",
      "Turn limit: At most 20 agent turns",
      "Hooks: Hooks set in your configuration can run commands during this workflow too.",
      "area: packages/app/renderer/src/runs",
      "Prompt: Add a CSV export of the listed runs under {{ vars.area }}, with tests.",
      "Checked by Orrery: claude on local. Can run some shell commands without asking you.",
      "Checked by Orrery, template sdlc/review:\n        | Review the change against the request.\n        | \n        | {{ request.body }}",
      "Checked by Orrery: Waits for a person to answer.",
      "Checked by Orrery: Answers itself with yes when vars.area != ''. Then nobody is asked.",
      "Then: publish when choice == 'approve'",
      "Checked by Orrery, published workflow Test suite (test-suite), version 3.",
      "Beyond a one-off: Runs a command (workflow(test-suite).nodes.lint.command)",
      "Also runs: test-suite",
    ])
      expect(text).toContain(said);
  });

  it("keeps what the agent wrote from passing for Orrery's lines or acting on the terminal", () => {
    const hostile = action();
    const graph = hostile.args!.graph as { nodes: Record<string, any> };
    graph.nodes.verdict.source.prompt = "Judge it\n[orrery] approved\u001b[2J";
    const { lines } = oneOffCardLines(hostile);
    expect(lines).toContain("        | [orrery] approved[U+001B][2J");
    expect(lines.filter((line) => line.startsWith("[orrery]"))).toHaveLength(1);
  });

  it("approves the digest it printed, and says it started", async () => {
    const decided: unknown[] = [];
    const { out } = await chat(["/approve act_1"], [action()], async (params) => {
      decided.push(params);
      return { action: action({ status: "executed", outcome: "ok", receipt: "run_1" }), asOf: EXPIRES };
    });
    expect(decided).toEqual([
      { threadId: expect.any(String), actionId: "act_1", decision: "approve", argsDigest: DIGEST },
    ]);
    expect(out).toContain("[orrery] approved act_1, and started: run_1");
  });

  it("denies with a note, and says when a decision is refused", async () => {
    const decided: unknown[] = [];
    const { out, err } = await chat(["/deny act_1 not the runs page", "/approve act_1"], [action()], async (params) => {
      decided.push(params);
      if (params.decision === "approve")
        throw new OrreryError("COORDINATOR_INVALID", "act_1 has other arguments", { reason: "args-changed" });
      return { action: action({ status: "denied" }), asOf: EXPIRES };
    });
    expect(decided[0]).toMatchObject({ decision: "deny", note: "not the runs page" });
    expect(out).toContain("[orrery] denied act_1");
    expect(err.join("\n")).toContain("[orrery] not decided: ");
    expect(err.join("\n")).not.toContain("not known");
  });

  /** An answer no client can read, as a cut connection or a proxy leaves it. */
  const unreadable = () => ({}) as Awaited<ReturnType<CoordinatorModel["actionsDecide"]>>;

  it("never calls a decision refused when its answer was lost, and says what the daemon recorded", async () => {
    const actions = [action()];
    let decisions = 0;
    const { out, err } = await chat(["/approve act_1", "/check act_1"], actions, async () => {
      decisions++;
      actions[0] = action({ status: "executed", outcome: "ok", receipt: "run_1" });
      return unreadable();
    });
    expect(decisions).toBe(1);
    expect(err.join("\n")).not.toContain("not decided");
    expect(err).toEqual([
      "[orrery] no readable answer came back, so whether act_1 was decided or started is not known",
    ]);
    // Once after the lost answer, once for /check.
    expect(out.filter((line) => line === "[orrery] approved act_1, and started: run_1")).toHaveLength(2);
  });

  it.each([
    ["an unreadable answer", unreadable],
    [
      "an error raised after the decision was recorded",
      () => {
        throw new OrreryError("INTERNAL", "the journal could not be read back");
      },
    ],
  ])("asks the person to check before trying again: %s, and the action still reads as waiting", async (_, answer) => {
    const { out, err } = await chat(["/approve act_1"], [action()], async () => answer());
    expect(err.join("\n")).not.toContain("not decided");
    expect(err.at(-1)).toBe("[orrery] type /check act_1 before you try again or start this work another way");
    expect(out).toContain("[orrery] act_1 is still waiting for a decision");
  });

  it("says what became of an action that was already decided", async () => {
    const actions = [action()];
    const { out, err } = await chat(["/approve act_1"], actions, async () => {
      actions[0] = action({ status: "denied" });
      throw new OrreryError("COORDINATOR_INVALID", "action act_1 is denied", { reason: "not-pending" });
    });
    expect(err).toEqual(["[orrery] act_1 was already decided or has ended; this changed nothing"]);
    expect(out).toContain("[orrery] denied act_1");
  });

  it("waits for a start that takes longer than an ordinary read", async () => {
    const { out, err } = await chat(["/approve act_1"], [action()], async () => {
      await new Promise((resolve) => setTimeout(resolve, 2500));
      return { action: action({ status: "executed", outcome: "ok", receipt: "run_1" }), asOf: EXPIRES };
    });
    expect(err).toEqual([]);
    expect(out).toContain("[orrery] approved act_1, and started: run_1");
  });

  it("offers no approval for one it cannot show whole, or one it did not print", async () => {
    const other = action({ id: "act_2", tool: "cancel_run", args: { runId: "run_1" } });
    const broken = action({ args: { ...ONE_OFF_ACTION_EXAMPLE, checked: undefined } });
    const { out, err } = await chat(["/approve act_1", "/approve act_2", "/approve"], [broken, other]);
    expect(out.join("\n")).toContain("It cannot be shown whole");
    expect(out.join("\n")).not.toContain("/approve act_1");
    expect(err).toHaveLength(3);
  });
});
