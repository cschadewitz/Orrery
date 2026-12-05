/**
 * The memory benchmark's baselines on the real agents (#1390): Claude Code and Codex, installed
 * at the versions their definitions pin, each driven over ACP by a real `orrery serve`, with the
 * stand-in model answering in each agent's own API. No account, key or network is needed, and
 * nothing here measures a model: it measures what each agent carries from one request to the
 * next, which is the agent's doing.
 *
 * It needs the agents installed (`node tools/benchmarks/memory/install-agents.js <dir>`) and
 * `ORRERY_MEMORY_BENCH_AGENTS=<dir>`; without that the suite is skipped, and the workflow that
 * runs it (memory-benchmark-agents.yml) fails if anything was.
 *
 * What it holds the pinned versions to:
 * - each of the three configurations runs a task end to end and names its versions;
 * - under `no-memory` neither agent carries anything, in its own memory or an instruction file;
 * - under `agent-memory` Claude Code brings back what was noted in its own memory, and both
 *   agents bring back what was written in their instruction file;
 * - in the hand-off, what Claude Code remembers never reaches Codex.
 *
 * And to what they do not do, so a version that changes it is noticed: Codex's own memory
 * carries nothing inside a sequence of requests made one after another
 * (docs/performance/memory-benchmark/AGENT-MEMORY.md).
 *
 * The runs are made under the OS temp directory, and where they are made matters for one
 * result: with the run's directory under `/tmp/claude-0/` (the scratch directory of a Claude
 * Code session, where this was first tried) the pinned Claude Code was not shown the
 * repository's `CLAUDE.md`, and with it elsewhere under `/tmp` it was.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";
import { loadDefinitions } from "../benchmarks/memory/definitions.js";
import { BACKENDS, runBenchmark } from "../benchmarks/memory/harness.js";
import { validateReport } from "../benchmarks/memory/report.js";
import { STAND_IN_MODEL } from "../benchmarks/memory/stand-in/model.js";

const agentsDir = process.env.ORRERY_MEMORY_BENCH_AGENTS;
const here = dirname(fileURLToPath(import.meta.url));
const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-agents-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

/** A run starts a daemon and a real agent for every step; three of them fit in this. */
const RUN_TIMEOUT = 600_000;
const definitions = loadDefinitions();
const pinned = (id) => {
  const { versions } = definitions.agents.get(id);
  return { agent: versions.agent.expect, adapter: versions.adapter.expect };
};

describe.skipIf(!agentsDir)("memory benchmark: Claude Code and Codex", () => {
  let cli;
  beforeAll(() => {
    const built = childBundle("memory-benchmark-daemon", {
      entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
    });
    if (!built?.main) throw new Error("the Orrery CLI could not be bundled for this run");
    cli = built.main;
  });
  const run = (options) =>
    runBenchmark({
      seeds: [1],
      agentsDir,
      scratch: join(scratch, "runs"),
      orrery: { command: [process.execPath, cli], commit: "0".repeat(40), dirty: false },
      ...options,
    });
  /** `[corrections, success]` of each request: the evidence a probe leaves in the report. */
  const outcome = (made) => made.requests.map((request) => [request.corrections, request.success]);

  it(
    "runs a task under each configuration, with the versions the definitions pin",
    async () => {
      const report = await run({
        tasks: ["smoke"],
        configurations: ["claude-code", "codex", "mixed-handoff"],
        arms: ["no-memory"],
      });
      expect(validateReport(report)).toEqual([]);
      expect(report.runs.map((made) => [made.key.configuration, made.status, made.failure])).toEqual([
        ["claude-code", "complete", null],
        ["codex", "complete", null],
        ["mixed-handoff", "complete", null],
      ]);
      const claude = { id: "claude-code", provider: "anthropic", versions: pinned("claude-code") };
      const codex = { id: "codex", provider: "openai", versions: pinned("codex") };
      // The model that answered is the stand-in, and the report says so beside the one asked for.
      const answered = (agent) => ({
        ...agent,
        model: { requested: definitions.agents.get(agent.id).model, observed: [STAND_IN_MODEL] },
      });
      expect(report.runs.map((made) => made.agents)).toEqual([
        [answered(claude)],
        [answered(codex)],
        [answered(claude), answered(codex)],
      ]);
      for (const made of report.runs) {
        // The second request depends on what the first one said, and nothing carried.
        expect(outcome(made)).toEqual([
          [0, true],
          [1, true],
        ]);
        for (const request of made.requests) {
          expect(request.modelCalls).toBeGreaterThan(0);
          expect(request.tokens.input).toBeGreaterThan(0);
        }
      }
      // Work then review for the first request; work, review, a correction, work, review for the second.
      expect(report.runs[2].requests.map((request) => request.turns)).toEqual([2, 4]);
    },
    RUN_TIMEOUT,
  );

  // Whether the second request needed its one correction: 1 when nothing came back, 0 when it did.
  const CARRIED = 0;
  const FORGOTTEN = 1;
  it.each([
    ["claude-code", "probe-own-memory", "no-memory", FORGOTTEN],
    ["claude-code", "probe-own-memory", "agent-memory", CARRIED],
    ["claude-code", "probe-instruction-file", "no-memory", FORGOTTEN],
    ["claude-code", "probe-instruction-file", "agent-memory", CARRIED],
    ["codex", "probe-own-memory", "no-memory", FORGOTTEN],
    // Codex builds its memory from sessions that have been idle for an hour or more.
    ["codex", "probe-own-memory", "agent-memory", FORGOTTEN],
    ["codex", "probe-instruction-file", "no-memory", FORGOTTEN],
    ["codex", "probe-instruction-file", "agent-memory", CARRIED],
  ])(
    "%s, %s, %s: the second request needs %i correction(s)",
    async (configuration, task, arm, corrections) => {
      const report = await run({ tasks: [task], configurations: [configuration], arms: [arm] });
      expect(validateReport(report)).toEqual([]);
      const [made] = report.runs;
      expect([made.status, made.failure]).toEqual(["complete", null]);
      expect(outcome(made)).toEqual([
        [0, true],
        [corrections, true],
      ]);
      const record = made.arm.agents[configuration];
      const mode = definitions.agents.get(configuration).memory[arm === "no-memory" ? "off" : "on"];
      expect(record).toMatchObject({ memory: arm === "no-memory" ? "off" : "on", summary: mode.summary });
      if (arm !== "agent-memory") return;
      expect(record.features).toEqual(mode.features);
      if (configuration !== "claude-code") return;
      // Claude Code's memory holds the note exactly when the probe had one to make.
      const note = definitions.tasks.get(task).requests[0].standIn.remember;
      expect(record.files).toEqual(
        note === undefined
          ? []
          : [{ in: ".claude/projects/*/memory", file: "MEMORY.md", bytes: Buffer.byteLength(`- ${note}\n`) }],
      );
    },
    RUN_TIMEOUT,
  );

  it(
    "keeps what Claude Code remembers from Codex in the hand-off",
    async () => {
      const rule = definitions.tasks.get("probe-own-memory").requests[0].standIn.remember;
      /** Which requests each agent was shown the rule in, read off its model calls. */
      const shown = { "claude-code": new Set(), codex: new Set() };
      const backends = Object.fromEntries(
        Object.entries(BACKENDS).map(([provider, make]) => [
          provider,
          (given) => {
            const backend = make(given);
            return {
              name: backend.name,
              handle(call) {
                // The note as the model was shown it: its words are inside JSON, so compare the JSON text.
                if (JSON.stringify(call.body).includes(JSON.stringify(rule).slice(1, -1)))
                  shown[call.agentId].add(call.requestIndex);
                return backend.handle(call);
              },
            };
          },
        ]),
      );
      const report = await run({
        tasks: ["probe-own-memory"],
        configurations: ["mixed-handoff"],
        arms: ["agent-memory"],
        backends,
      });
      const [made] = report.runs;
      expect([made.status, made.failure]).toEqual(["complete", null]);
      // Claude Code does the work in both requests and brings its note back for the second.
      expect(outcome(made)).toEqual([
        [0, true],
        [0, true],
      ]);
      // Shown in the first request because it wrote the note there, and in the second because the
      // note came back; the second request itself never states the rule.
      expect([...shown["claude-code"]].sort()).toEqual([0, 1]);
      // Codex reviews both, and the note never reaches it: each agent's memory is its own.
      expect([...shown.codex]).toEqual([]);
      expect(made.arm.agents["claude-code"].files.map((entry) => entry.file)).toEqual(["MEMORY.md"]);
    },
    RUN_TIMEOUT,
  );
});
