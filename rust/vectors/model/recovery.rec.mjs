// What can be done about a failed step, from packages/core/src/model/recovery.ts.
import { assessRecovery, fileRestoreRefusal, mayHaveActed } from "../../../packages/core/src/model/recovery.js";

const at = "2026-11-22T00:00:00.000Z";
const step = (id, nodeId, status, extra = {}) => ({
  id,
  runId: "run",
  nodeId,
  nodeType: "agent",
  attempt: 1,
  status,
  inputArtifactIds: [],
  childRunIds: [],
  children: [],
  skippedBranches: [],
  scheduledAt: at,
  ...(status === "scheduled" ? {} : { startedAt: at }),
  ...(status === "completed" ? { result: { artifactIds: [], data: {} } } : {}),
  ...extra,
});
const state = (status, steps, run = {}, humanInputs = {}) => {
  // A paused run paused on its open step, as the reducer records it.
  if (status === "paused")
    for (const s of steps) if (["scheduled", "running", "waiting"].includes(s.status)) s.parked = true;
  return {
    run: {
      id: "run",
      workflowId: "wf",
      workflowVersion: "1",
      status,
      workspace: { hostId: "h", cwd: "/" },
      vars: {},
      createdAt: at,
      ...run,
    },
    steps: Object.fromEntries(steps.map((s) => [s.id, s])),
    stepOrder: steps.map((s) => s.id),
    artifacts: {},
    humanInputs,
    lastSeq: 0,
  };
};
const facts = (status, steps, extra = {}, run = {}, humanInputs = {}) => ({
  state: state(status, steps, run, humanInputs),
  workflowStored: true,
  workflowReadable: true,
  executionInputsAvailable: true,
  revision: "not-recorded",
  generation: "not-recorded",
  leased: false,
  missing: [],
  ...extra,
});
const asked = (stepRunId, answer) => ({
  req: {
    id: "req",
    runId: "run",
    stepRunId,
    kind: "decision",
    question: "Ship?",
    options: [],
    context: {},
    requestedAt: at,
    ...(answer ? { answer } : {}),
  },
});
const loop = () => [
  step("s1", "a", "completed"),
  step("s2", "b", "completed"),
  step("s3", "a", "completed", { attempt: 2 }),
  step("s4", "c", "failed"),
];
const pick = (random, list) => list[Math.floor(random() * list.length)];

export default {
  assess: {
    run: ({ missing, ...facts }) => assessRecovery({ ...facts, artifactPresent: (id) => !missing.includes(id) }),
    *cases({ random }) {
      for (const status of ["completed", "cancelled"])
        yield { name: `a ${status} run`, input: facts(status, [step("s1", "a", "completed")]) };
      const parent = () => facts("paused", [step("p1", "fan", "running")], {}, { id: "parent" });
      for (const [name, fault] of Object.entries({
        "a child of a paused parent": {},
        "a leased parent": { leased: true },
        "a parent without its inputs": { executionInputsAvailable: false },
        "a parent without its workflow": { workflowReadable: false },
      }))
        yield {
          name,
          input: facts(
            "paused",
            [step("s1", "a", "waiting")],
            { resumeAncestors: [{ ...parent(), ...fault }] },
            { parentRunId: "parent" },
          ),
        };
      yield {
        name: "unreadable history",
        input: facts("failed", [step("s1", "a", "completed")], {
          executionInputsAvailable: false,
          workflowReadable: false,
        }),
      };
      yield {
        name: "unreadable history of a paused run",
        input: facts("paused", [step("s1", "a", "waiting")], { executionInputsAvailable: false }),
      };
      yield {
        name: "a terminal step is not a checkpoint",
        input: facts("failed", [
          step("s1", "a", "failed"),
          step("s2", "end", "completed", { result: { outcome: "failure", artifactIds: [], data: {} } }),
        ]),
      };
      yield {
        name: "scheduled and skipped steps are not uncertain",
        input: facts("failed", [
          step("s1", "a", "completed"),
          step("s2", "b", "skipped"),
          step("s3", "c", "scheduled"),
        ]),
      };
      for (const answer of ["ship", undefined])
        yield {
          name: `a gate ${answer ? "answered" : "not answered"}`,
          input: facts(
            "paused",
            [step("s1", "a", "completed"), step("s2", "review", "running", { nodeType: "gate" })],
            {},
            {},
            asked("s2", answer),
          ),
        };
      yield {
        name: "a decision that asked nobody",
        input: facts("failed", [step("d", "route", "completed", { nodeType: "decision" })]),
      };
      for (const checkpoint of ["a", "s1", "b", "nothing", undefined])
        yield {
          name: `a loop, checkpoint ${checkpoint}`,
          input: facts("failed", loop(), checkpoint ? { checkpoint } : {}),
        };
      for (const [revision, generation] of [
        ["matches", "present"],
        ["matches", "unreadable"],
        ["matches", "missing"],
        ["mismatch", "present"],
      ])
        yield {
          name: `revision ${revision}, generation ${generation}`,
          input: facts("failed", [step("s1", "a", "completed")], { revision, generation }),
        };
      const provenance = {
        configGeneration: "g1",
        workflow: { id: "wf", version: "1", revision: "r" },
        inputs: [],
        selections: [
          { nodeId: "a", agent: { value: "claude", source: "role" }, host: { value: "local", source: "agent" } },
          { nodeId: "ship", agent: { value: "codex", source: "role" }, host: { value: "local", source: "agent" } },
        ],
      };
      const nodeTypes = ["agent", "gate", "decision", "set", "custom:deploy", "parallel"];
      const statuses = ["scheduled", "running", "waiting", "completed", "failed", "cancelled", "skipped"];
      const steps = (id) =>
        Array.from({ length: 1 + Math.floor(random() * 4) }, (_, i) =>
          step(`${id}${i}`, pick(random, ["a", "b", "ship"]), pick(random, statuses), {
            nodeType: pick(random, nodeTypes),
            attempt: i + 1,
            ...(random() < 0.5 ? { dispatched: true } : {}),
            ...(random() < 0.2 ? { parked: true } : {}),
            ...(random() < 0.2 ? { noEffect: true } : {}),
            ...(random() < 0.4 ? { effectReview: { decision: pick(random, ["run-again", "abandon"]), at } } : {}),
            ...(random() < 0.3 ? { fileCheckpoint: { id: "m", session: "n" } } : {}),
            ...(random() < 0.3
              ? {
                  filesRestore: pick(random, [
                    { state: "started", at, checkpoint: { id: "m", session: "n" }, files: [] },
                    {
                      state: "ended",
                      at,
                      outcome: pick(random, ["restored", "partial", "refused", "withdrawn"]),
                      checkpoint: { id: "m", session: "n" },
                      files: [
                        { path: "a", status: "restored" },
                        { path: "b", status: "unconfirmed" },
                      ],
                      notRestored: [],
                    },
                  ]),
                }
              : {}),
            ...(random() < 0.5 ? { result: { artifactIds: ["art1", "art2"], data: {} } } : {}),
          }),
        );
      const some = (id) => ({
        ...facts(pick(random, ["running", "paused", "failed", "failed", "completed"]), steps(id), {}, { id }),
        workflowStored: random() < 0.8,
        leased: random() < 0.2,
        generation: pick(random, ["present", "missing", "unreadable", "not-recorded"]),
      });
      for (let i = 0; i < 14; i++) {
        const input = some("run");
        input.state.run.provenance = provenance;
        if (random() < 0.3) input.state.humanInputs = asked("run0", pick(random, ["yes", undefined]));
        if (random() < 0.3) Object.assign(input, { creatorPrincipalId: "p1", principalId: pick(random, ["p1", "p2"]) });
        if (random() < 0.3) input.artifactsHidden = true;
        if (random() < 0.4) input.missing = ["art2"];
        if (random() < 0.4) input.resumeAncestors = [some("up")];
        if (random() < 0.4) input.resumeDescendants = [some("down"), some("run")];
        if (random() < 0.4)
          Object.assign(input, {
            currentWorkflowVersion: pick(random, ["1", "2"]),
            currentConfigGeneration: pick(random, ["g1", "g2"]),
          });
        yield { input };
      }
    },
  },
  restore: {
    run: ({ state, id }) => [fileRestoreRefusal(state, state.steps[id]) ?? null, mayHaveActed(state.steps[id])],
    *cases() {
      const kept = { fileCheckpoint: { id: "m", session: "n" } };
      const ended = (outcome) => ({
        filesRestore: { state: "ended", at, outcome, checkpoint: kept.fileCheckpoint, files: [], notRestored: [] },
      });
      const one = (extra, status = "failed") => ({
        state: state("failed", [step("s1", "a", status, { dispatched: true, ...extra })]),
        id: "s1",
      });
      yield { name: "no checkpoint", input: one({}) };
      yield { name: "completed", input: one(kept, "completed") };
      yield { name: "ready", input: one(kept) };
      yield {
        name: "started",
        input: one({
          ...kept,
          filesRestore: { state: "started", at, checkpoint: { id: "m", session: "n" }, files: [] },
        }),
      };
      for (const outcome of ["restored", "partial", "uncertain", "failed", "withdrawn", "refused"])
        yield { name: outcome, input: one({ ...kept, ...ended(outcome) }) };
      yield {
        name: "work after it",
        input: {
          state: state("failed", [
            step("s1", "a", "failed", { dispatched: true, ...kept }),
            step("s2", "b", "completed"),
          ]),
          id: "s1",
        },
      };
      yield {
        name: "a plugin's node that did nothing",
        input: {
          state: state("failed", [step("q", "deploy", "failed", { nodeType: "custom:deploy", noEffect: true })]),
          id: "q",
        },
      };
    },
  },
};
