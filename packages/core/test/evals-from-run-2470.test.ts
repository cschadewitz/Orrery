// An eval case from a finished run (#2470): what is copied, what is only named, and what is refused.
import { describe, expect, it } from "vitest";
import { parse } from "yaml";
import {
  evalCaseFromRun,
  OrreryError,
  OrreryEventSchema,
  parseEvalSuite,
  parseWorkflow,
  validateEvalSuite,
  type EvalCaseFromRunInput,
  type EvalSuite,
  type OrreryEvent,
  type WorkflowDefinition,
} from "../src/index.js";

const RUN = "run_01JABCDEFGHJKMNPQRST5M579G";
const COMMIT = "a".repeat(40);
const AT = "2026-12-25T00:00:00.000Z";

const WORKFLOW = parseWorkflow(`
id: quick-review
name: Quick review
version: "3"
start: start
vars: { style: brief }
inputSchema:
  unknown: reject
  fields:
    diff: { type: string, required: true }
    depth: { type: integer, default: 2 }
    token: { type: string, sensitive: true }
    key: { type: secret, sensitive: true }
nodes:
  start: { type: start }
  review:
    type: agent
    agent: { role: reviewer }
    prompt: "Review {{ vars.diff }}"
    produces: [{ kind: review, path: review.md }]
  Verdict_Check:
    type: decision
    source: { kind: artifact, artifact: review, field: verdict }
    options: [approve, changes-requested]
    defaultOption: approve
  done: { type: end, outcome: success }
edges:
  - { from: start, to: review }
  - { from: review, to: Verdict_Check }
  - { from: Verdict_Check, to: done }
`);

type Created = Extract<OrreryEvent, { type: "run.created" }>["payload"];
type Part = { type: string; payload: unknown };

const decided = (raw: unknown, choice = String(raw), n = 1): Part[] => [
  {
    type: "step.scheduled",
    payload: { stepRunId: `step_${n}`, nodeId: "Verdict_Check", nodeType: "decision", attempt: 1 },
  },
  { type: "decision.resolved", payload: { stepRunId: `step_${n}`, choice, source: "artifact:review.verdict", raw } },
];
const review = (verdict: unknown, version = 1): Part => ({
  type: "artifact.recorded",
  payload: {
    stepRunId: "step_review",
    artifact: {
      id: `art_${version}`,
      kind: "review",
      name: "review",
      contentHash: "x",
      size: 1,
      version,
      producedBy: { runId: RUN },
      data: { verdict },
      createdAt: `2026-12-25T00:00:0${version}.000Z`,
    },
  },
});
const completed: Part = { type: "run.completed", payload: { outcome: "success" } };

const log = (created: Partial<Created> = {}, parts: Part[] = [completed]): OrreryEvent[] =>
  [
    {
      type: "run.created",
      payload: {
        workflowId: "quick-review",
        workflowVersion: "3",
        workspace: { hostId: "local", cwd: "/w", rootProvisioning: { runId: RUN, baseCommit: COMMIT } },
        vars: { diff: "- if (x) y()", depth: 2, style: "brief" },
        ...created,
      },
    },
    ...parts,
  ].map((e, seq) => OrreryEventSchema.parse({ ...e, id: `evt_${seq}`, runId: RUN, seq, at: AT }));

const suiteWith = (text: string, extra = ""): EvalSuite =>
  parseEvalSuite(`id: s\ntarget: { workflow: quick-review }\n${extra}\ncases:\n${text}`);
const check = (suite: EvalSuite, definition: WorkflowDefinition = WORKFLOW) =>
  validateEvalSuite(suite, { workflow: () => definition });
const make = (events: OrreryEvent[], rest: Partial<EvalCaseFromRunInput> = {}) =>
  evalCaseFromRun({ events, definition: WORKFLOW, ...rest });

describe("a case from a run", () => {
  it("is valid against the run's workflow, as data and as the text added to a suite", () => {
    const made = make(log({}, [review("changes-requested"), ...decided("changes-requested"), completed]));
    expect(made.case).toMatchObject({
      id: "run-5m579g",
      vars: { diff: "- if (x) y()" },
      graders: [
        { id: "outcome", type: "outcome", expect: "success" },
        {
          id: "decision-verdict-check",
          type: "field",
          artifact: "review",
          field: "verdict",
          equals: "changes-requested",
        },
      ],
    });
    expect(made.missing).toEqual([]);
    const suite = suiteWith(made.text);
    expect(suite.cases).toEqual([made.case]);
    expect(check(suite)).toEqual({ ok: true, errors: [], warnings: [] });
  });

  it("marks suggested graders in the text and on each grader", () => {
    const made = make(log());
    expect(made.text).toMatch(/# Suggested from what a run did, which may have been wrong\. Check it\.\n\s+graders:/);
    for (const g of made.case.graders) expect(g.description).toMatch(/^Suggested/);
  });

  it("copies what the caller gave and leaves the workflow's own values to the workflow", () => {
    // Without a record of who gave what, a value equal to the workflow's own is taken as its own.
    expect(make(log({ vars: { diff: "d", depth: 5, style: "brief" } })).case.vars).toEqual({ diff: "d", depth: 5 });
    const input = (name: string, source: "caller" | "workflow") => ({ name, source, value: "[REDACTED]" as const });
    const provenance: Created["provenance"] = {
      configGeneration: "g",
      workflow: { id: "quick-review", version: "3", revision: "r" },
      inputs: [input("diff", "caller"), input("depth", "caller"), input("style", "workflow")],
      selections: [],
    };
    expect(make(log({ provenance })).case.vars).toEqual({ diff: "- if (x) y()", depth: 2 });
  });

  it("takes the inputs of the launch, not what a step set later", () => {
    const events = log({}, [{ type: "vars.set", payload: { vars: { diff: "later", more: 1 } } }, completed]);
    expect(make(events).case.vars).toEqual({ diff: "- if (x) y()" });
  });

  it("keeps awkward values and names intact in the text", () => {
    const vars = { diff: "a: b\n# not a comment\n  - x\n", "x\n- id: evil": "2026-01-01", list: [null, true, "yes"] };
    const definition = { ...WORKFLOW, inputSchema: undefined } as WorkflowDefinition;
    const made = make(log({ vars }), { definition });
    expect((parse(made.text) as unknown[])[0]).toMatchObject({ vars });
    expect(suiteWith(made.text).cases).toEqual([made.case]);
  });
});

describe("protected inputs", () => {
  it("are named, with no value in any output", () => {
    const made = make(
      log({ vars: { diff: "use [REDACTED] here", token: "[REDACTED]", key: "[REDACTED]" } }, [
        review("[REDACTED]"),
        ...decided("[REDACTED]", "approve"),
        completed,
      ]),
    );
    expect(made.case.vars).toEqual({});
    expect(made.missing).toMatchObject([
      { name: "diff", why: "redacted", writable: true },
      { name: "token", why: "protected", writable: false },
      { name: "key", why: "protected", writable: true },
    ]);
    for (const { name } of made.missing) expect(made.text).toContain(`# Not copied: "${name}"`);
    expect(JSON.stringify(made)).not.toContain("[REDACTED]");
  });

  it("are not taken from a private log", () => {
    const events = log({ vars: { diff: "d", token: "hunter2" } });
    expect(() => make(events)).toThrow(/public one/);
    expect(() => make(events)).not.toThrow(/hunter2/);
  });

  it("say so when a workflow that requires one cannot be tested", () => {
    const definition = structuredClone(WORKFLOW);
    definition.inputSchema!.fields.token!.required = true;
    const made = make(log({ vars: { diff: "d", token: "[REDACTED]" } }), { definition });
    expect(made.missing[0]!.message).toMatch(/no trial can start/);
    expect(check(suiteWith(made.text), definition).errors.map((e) => e.path)).toEqual(["cases.0.vars.token"]);
  });
});

describe("suggested graders", () => {
  const fields = (parts: Part[], rest: Partial<EvalCaseFromRunInput> = {}) =>
    make(log({}, [...parts, completed]), rest).case.graders.filter((g) => g.type === "field");

  it("use the last decision, and keep the value's own type", () => {
    expect(fields([...decided("changes-requested"), ...decided("approve", "approve", 2)])).toMatchObject([
      { equals: "approve" },
    ]);
    const definition = structuredClone(WORKFLOW);
    definition.nodes["Verdict_Check"] = {
      ...definition.nodes["Verdict_Check"],
      options: [{ id: "true", label: "true" }],
    } as WorkflowDefinition["nodes"][string];
    expect(fields(decided(true), { definition })).toMatchObject([{ equals: true }]);
  });

  it("leave out a default, and a field that changed after the decision", () => {
    expect(fields(decided(undefined, "approve"))).toEqual([]);
    expect(fields(decided("maybe", "approve"))).toEqual([]);
    expect(fields([review("changes-requested"), ...decided("changes-requested"), review("approve", 2)])).toEqual([]);
  });

  it.each<[string, Part]>([
    ["failed", { type: "run.failed", payload: { error: { code: "X", message: "boom" } } }],
    ["cancelled", { type: "run.cancelled", payload: {} }],
  ])("leave the outcome out for a %s run, and say a grader is needed before it can run", (_name, end) => {
    const made = make(log({}, [end]));
    expect(made.case.graders).toEqual([]);
    expect(made.text).toMatch(/# The run .*so no check of its outcome/);
    expect(made.text).toMatch(/# .*Add a required grader/);
    expect(check(suiteWith(made.text)).errors.map((e) => e.path)).toEqual(["cases.0.graders"]);

    // A suite that has one is enough, and then nothing is asked for.
    const graders = "graders: [{ id: finished, type: outcome }]";
    const suite = suiteWith("  - { id: a }", graders);
    const fitted = make(log({}, [end]), { suite });
    expect(fitted.text).not.toMatch(/Add a required grader/);
    expect(check(suiteWith(fitted.text, graders)).errors).toEqual([]);
  });

  it("leave out what the suite already checks, and avoid its ids", () => {
    const suite = suiteWith(
      "  - { id: run-5m579g }",
      "graders: [{ id: o, type: outcome }, { id: decision-verdict-check, type: outcome }]",
    );
    const made = make(log({}, [...decided("approve"), completed]), { suite });
    expect(made.case.id).toBe("run-5m579g-2");
    expect(made.case.graders.map((g) => g.id)).toEqual(["decision-verdict-check-2"]);
  });
});

describe("where the run started", () => {
  const from = (ref?: string) =>
    log({
      workspace: {
        hostId: "local",
        cwd: "/w",
        rootProvisioning: { runId: RUN, baseCommit: COMMIT, ...(ref ? { ref } : {}) },
      },
    });

  it("copies a branch or tag, and names the commit a case cannot hold", () => {
    const branch = make(from("refs/heads/main"));
    expect(branch).toMatchObject({ commit: COMMIT, case: { gitRef: "refs/heads/main" } });
    expect(branch.text).toContain(COMMIT);
    // A tag is no proof either: it may have been moved since.
    const tag = make(from("refs/tags/v1"));
    expect(tag).toMatchObject({ commit: COMMIT, case: { gitRef: "refs/tags/v1" } });
    expect(tag.text).toMatch(new RegExp(`# .*${COMMIT}.*Check that refs/tags/v1 still names it`));
    expect(make(from()).case.gitRef).toBeUndefined();
  });

  it("gives a shared suite no branch, which it would refuse", () => {
    const suite = suiteWith("  - { id: a }", "workspace: shared");
    expect(make(from("refs/heads/main"), { suite }).case.gitRef).toBeUndefined();
  });

  it("says when the run recorded no commit", () => {
    const made = make(log({ workspace: { hostId: "local", cwd: "/w" } }));
    expect(made.commit).toBeUndefined();
    expect(made.notes.join()).toMatch(/did not record the commit/);
  });
});

describe("runs that are refused", () => {
  const origin = {
    workspaceId: "0b0e7a3c-1111-4222-8333-444455556666",
    runId: "run_01JABCDEFGHJKMNPQRSTVWXYZ0",
  };
  const dryRun = { definitionRevision: "r", fixtures: "f", capabilities: "c" };
  it.each<[string, Partial<Created>, Part[], string]>([
    ["a dry run", { dryRun }, [completed], "dry-run"],
    ["a delegated run", { origin }, [completed], "child-run"],
    ["a child run", { parentRunId: "run_parent" }, [completed], "child-run"],
    ["a running run", {}, [{ type: "run.started", payload: {} }], "unfinished"],
    ["a paused run", {}, [{ type: "run.paused", payload: {} }], "unfinished"],
    ["another version's definition", { workflowVersion: "2" }, [completed], "definition"],
  ])("%s", (_name, created, parts, reason) => {
    let thrown: unknown;
    try {
      make(log(created, parts));
    } catch (e) {
      thrown = e;
    }
    expect(thrown).toBeInstanceOf(OrreryError);
    expect(thrown).toMatchObject({ code: "RUN_STATE", details: { reason } });
  });
});
