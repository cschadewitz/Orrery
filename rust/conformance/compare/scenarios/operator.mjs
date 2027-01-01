/** Runs driven by an operator's tools: guarded, keyed commands, their receipts, revisions and continuations. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const about = "operator.*, admissions.*, continuations.* and input revisions";

/** A gate whose answer "changes" can carry a text to the step after it. */
const WORKFLOW = {
  id: "revisable",
  name: "Revisable",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    review: {
      type: "gate",
      question: "Good, {{ vars.who }}?",
      options: [
        { id: "changes", label: "Ask for changes" },
        { id: "go", label: "Go on" },
      ],
      revision: {
        actionId: "changes",
        destinationNodeId: "worker",
        payload: { kind: "text", maxBytes: 100 },
        composition: "replace-revision-slot",
      },
    },
    worker: {
      type: "agent",
      agent: { role: "builder" },
      prompt: "Work.{{#if revision}} Revised: {{ revision.revisionId }}{{/if}}",
      produces: [{ kind: "note", name: "note", path: ".orrery/revisable/{{ run.id }}.md" }],
    },
    done: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "review" },
    { from: "review", to: "worker", when: "choice == 'changes'" },
    { from: "review", to: "worker", when: "choice == 'go'" },
    { from: "worker", to: "done" },
  ],
};

export function prepare(workspace) {
  writeFileSync(join(workspace, "revisable.yaml"), JSON.stringify(WORKFLOW, undefined, 2));
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "revisable.yaml")}\n`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n"),
  );
}

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function run(daemon) {
  const { call, must, until } = daemon;
  const { identity } = (await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" })).result;
  const target = { workspaceId: identity.workspaceId, instanceId: identity.instanceId };
  const workflowId = WORKFLOW.id;
  await call("operator.discover", {});
  await call("operator.config", { target });
  await call("operator.hostResources", { target });
  const vars = { who: "operator" };
  const checked = await must("operator.preflight", { target, purpose: "workflow", workflowId, vars });
  await call("operator.preflight", { target, purpose: "workflow", workflowId: "none", vars });
  await call("operator.preflight", { target, purpose: "request", workflowId, request: { title: "T", body: "B" } });

  const guards = {
    workflowId,
    workflowVersion: checked.workflowVersion,
    expectedWorkflowRevision: checked.expectedWorkflowRevision,
    expectedConfigGeneration: checked.expectedConfigGeneration,
  };
  const waiting = async (runId) =>
    (await until("inputs.list", { runId }, ({ inputs }) => inputs.some((input) => input.revision || input.live))).result
      .inputs[0];
  const pages = async (step, runId) => {
    for (const collection of ["steps", "events", "inputs", "artifacts", "provenance", "choices", "children"])
      await call("operator.page", { target, collection, runId });
    daemon.record(`these were the pages of ${step}`, null);
  };

  // A run admitted twice under one key is one run; another command under that key is refused.
  const admit = (key, more = {}, own = {}) =>
    call("operator.admitRun", {
      target,
      command: { ...guards, vars, ...more },
      retry: { idempotencyKey: key },
      ...own,
    });
  const first = (await admit("first")).result;
  await admit("first");
  await admit("first", { vars: { who: "somebody else" } });
  await admit("second", { expectedWorkflowRevision: "stale" });
  await admit("second", { expectedConfigGeneration: "stale" });
  await admit("second", { workflowVersion: "7" });
  await admit("second", {}, { target: { ...target, instanceId: target.workspaceId } });
  const { operationId } = first;
  const { runId } = first.result;
  await call("operator.admission", { target, operationId });
  await call("operator.reconcileAdmission", { target, operationId });
  await call("operator.admission", { target, operationId: `retry_${target.workspaceId}` });

  const gate = await waiting(runId);
  await pages("a run that waits", runId);
  // A page of runs goes by their ids, which are random: which run comes first is chance, unless there is only one.
  const oneRun = (more) => call("operator.page", { target, collection: "runs", limit: 1, ...more }, { quiet: true });
  const { result: any } = await oneRun();
  daemon.record("operator.page of one of all runs", {
    items: any?.items.length,
    goesOn: any?.nextCursor !== undefined,
  });
  daemon.record("operator.page of the one run of a workflow", (await oneRun({ workflowId })).result?.items);
  for (const collection of ["workflows", "graph", "requests", "items", "agents", "plans", "steps"])
    await call("operator.page", { target, collection, workflowId, workflowVersion: "1" });
  await call("operator.page", { target, collection: "runs", cursor: "none" });
  await call("runs.liveSession", { runId, stepRunId: gate.stepRunId });
  const session = { runId, stepRunId: gate.stepRunId, sessionId: "none" };
  await call("runs.controlSession", { ...session, control: { kind: "steer", text: "Hello?" } });

  // The answer, as it was shown. It does not take the run on: a continuation does.
  const decision = { lifetime: "durable", runId, stepRunId: gate.stepRunId, requestId: gate.id, resume: false };
  const answer = (more, key) =>
    call("operator.answer", {
      target,
      decision: { ...decision, optionId: "go", ...more },
      ...(key && { retry: { idempotencyKey: key } }),
    });
  await answer({ optionId: "perhaps" });
  await answer({ optionId: "changes" });
  await answer({ presentationRevision: "stale" });
  await answer({ requestId: "none" });
  await call("operator.commandStatus", { target, command: "answer", idempotencyKey: "answer" });
  await answer({ presentationRevision: gate.presentationRevision, note: "Seen." }, "answer");
  await answer({ presentationRevision: gate.presentationRevision, note: "Seen." }, "answer");
  await answer({ note: "Another." }, "answer");
  await call("operator.commandStatus", { target, command: "answer", idempotencyKey: "answer" });
  await call("operator.commandStatus", { target, command: "cancel", idempotencyKey: "answer" });

  const { result: answered } = await call("runs.get", { runId });
  const expectedBoundary = answered?.continuation?.expectedBoundary ?? "none";
  const command = { runId, expectedBoundary };
  await call("operator.continueRun", {
    target,
    command: { runId, expectedBoundary: "stale" },
    retry: { idempotencyKey: "go-1" },
  });
  const going = await call("operator.continueRun", { target, command, retry: { idempotencyKey: "go-2" } });
  // What came of it is written once the run has ended and is let go. On Windows that has taken over 20 s.
  for (const end = Date.now() + 60_000; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 50))) {
    const { result } = await call("runs.events", { runId }, { quiet: true });
    if (result?.events.at(-1)?.type === "continuation.recorded") break;
  }
  await until("runs.get", { runId }, settled);
  await call("operator.continueRun", { target, command, retry: { idempotencyKey: "go-3" } });
  const continuationId = going.result?.result?.continuationId ?? `ct_${target.workspaceId}`;
  await call("operator.continuation", { target, continuationId });
  await call("operator.reconcileContinuation", { target, continuationId });
  await call("continuations.get", { continuationId });
  await call("continuations.reconcile", { continuationId });
  await call("runs.events", { runId });
  await pages("a run that ended", runId);
  const { artifacts } = await must("artifacts.list", { runId });
  for (const { id: artifactId } of artifacts) {
    await call("operator.artifact", { target, runId, artifactId });
    await call("operator.artifact", { target, runId, artifactId, maxBytes: 1 });
  }
  await call("operator.artifact", { target, runId, artifactId: "none" });

  // Cancelled with a key, and again.
  const third = (await admit("third")).result.result.runId;
  await waiting(third);
  const cancel = (key, reason) =>
    call("operator.cancel", { target, runId: third, reason, ...(key && { retry: { idempotencyKey: key } }) });
  await cancel("cancel", "Not now.");
  await cancel("cancel", "Not now.");
  await cancel("cancel", "Never.");
  await cancel(undefined, "Again.");
  await call("operator.commandStatus", { target, command: "cancel", idempotencyKey: "cancel" });
  await call("runs.events", { runId: third });

  // A revision: said, said again, replaced, and delivered to the step.
  const fourth = (await admit("fourth")).result.result.runId;
  const { revision } = await waiting(fourth);
  const revise = (more, key) =>
    call("inputs.revise", {
      command: {
        target: revision.target,
        actionId: "changes",
        payload: { kind: "text", text: "Blue, please." },
        ...more,
      },
      retry: key ? { idempotencyKey: key } : {},
    });
  await revise({ target: { ...revision.target, expectedRevision: "stale" } }, "revise-1");
  await revise({ payload: { kind: "text", text: "x".repeat(101) } }, "revise-2");
  await revise({ payload: { kind: "values", values: { a: 1 } } }, "revise-3");
  await revise({ actionId: "go" }, "revise-4");
  const said = await revise({}, "revise");
  await revise({}, "revise");
  await revise({ payload: { kind: "text", text: "Green." } }, "revise");
  const receipt = said.result?.result;
  if (receipt) {
    const pending = {
      runId: fourth,
      revisionId: receipt.revisionId,
      destinationId: receipt.target.destinationId,
      attemptId: receipt.attemptId,
    };
    const shown = await call("inputs.revisionPending", { target: pending });
    await call("inputs.revisionPending", { target: { ...pending, revisionId: "none" } });
    const replacement = {
      target: pending,
      expectedRevision: shown.result?.expectedRevision ?? "none",
      payload: { kind: "text", text: "Red — or {{ braces }}." },
    };
    await call("inputs.replaceRevision", {
      command: { ...replacement, expectedRevision: "stale" },
      retry: { idempotencyKey: "replace-1" },
    });
    await call("inputs.replaceRevision", { command: replacement, retry: { idempotencyKey: "replace" } });
    await call("inputs.replaceRevision", { command: replacement, retry: { idempotencyKey: "replace" } });
  }
  await call("inputs.list", { runId: fourth });
  await call("runs.get", { runId: fourth });
  await call("runs.resume", { runId: fourth });
  await until("runs.get", { runId: fourth }, settled);
  await call("runs.events", { runId: fourth });
  await call("operator.revise", {
    target,
    command: { target: revision.target, actionId: "changes", payload: { kind: "text", text: "Too late." } },
    retry: { idempotencyKey: "revise-5" },
  });

  // The same journal from the side of the client that keeps keys: found, fenced, reconciled.
  const expectedScope = { principalId: "local-owner", workspaceId: target.workspaceId };
  for (const idempotencyKey of ["first", "nobody's"]) await call("admissions.find", { idempotencyKey, expectedScope });
  await call("admissions.find", {
    idempotencyKey: "first",
    expectedScope: { ...expectedScope, principalId: "somebody" },
  });
  await call("admissions.fence", { idempotencyKey: "fenced", workflowId, expectedScope });
  await call("admissions.fence", { idempotencyKey: "fenced", workflowId, expectedScope });
  await call("admissions.fence", { idempotencyKey: "first", workflowId, expectedScope });
  await admit("fenced");
  await call("admissions.get", { operationId });
  await call("admissions.reconcile", { operationId });
  await call("admissions.reconcile", { operationId, kind: "run.recover" });
  const request = await call("operator.submitRequest", {
    target,
    command: { ...guards, title: "Asked by an operator", body: "All of it.", labels: ["compare"], vars },
    retry: { idempotencyKey: "request" },
  });
  const admissionId = request.result?.result?.admissionId ?? "none";
  await call("requests.admission", { admissionId });
  await call("requests.reconcile", { admissionId });
  await call("requests.admission", { admissionId: "none" });
  if (request.result?.result?.runId) await waiting(request.result.result.runId);
}
