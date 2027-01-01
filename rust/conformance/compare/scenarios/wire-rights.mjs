/**
 * Whose key it is: runs and requests admitted, looked up, gone on with and taken up after a restart by the same person
 * with another credential, with less of a right each time, and by somebody else. Over HTTP and over a socket.
 */
import { HELLO, auditOf, credentialsOf, editCredential, prepare } from "./wire-auth.mjs";

export const about = "admissions, continuations, requests, parked runs and dry runs by right, across a restart";
export { prepare };

const COMMAND = { workflowId: "wire-gate", vars: { topic: { slug: "keys", title: "Keys" } } };

export async function session({ start, workspace }) {
  let daemon = await start();
  const { issue, revoke } = credentialsOf(daemon);
  const audit = auditOf(daemon);
  const own = { workflows: "*", runs: "owned" };
  const all = { workflows: "*", runs: "all" };
  const people = {};
  for (const [name, principal, options] of [
    ["alice", "alice", { preset: "client", scope: own }],
    ["alice again", "alice", { preset: "client", scope: own }],
    ["bob", "bob", { preset: "client", scope: own }],
    ["alice without starting", "alice", { permissions: ["runs.read", "runs.control", "inputs.answer"], scope: own }],
    ["alice without control", "alice", { permissions: ["runs.read", "runs.start"], scope: own }],
    ["alice elsewhere", "alice", { preset: "client", scope: { workflows: ["wire-parent"], runs: "owned" } }],
    ["alice who reads", "alice", { permissions: ["runs.read"], scope: own }],
    ["carol", "carol", { preset: "owner" }],
    // Requests are the plan's, which is the whole workspace's: nobody asks for one with a right to their own runs alone.
    ["alice who asks", "alice", { permissions: ["runs.read", "runs.start", "plan.write"], scope: all }],
    ["alice who asks again", "alice", { permissions: ["runs.read", "runs.start", "plan.write"], scope: all }],
    ["alice who plans", "alice", { permissions: ["runs.read", "plan.write"], scope: all }],
    ["bob who asks", "bob", { permissions: ["runs.read", "runs.start", "plan.write"], scope: all }],
    ["editor", "editor", { permissions: ["config.read", "config.write", "runs.read", "runs.start"], scope: all }],
  ])
    people[name] = await issue(principal, options);
  const asking = ["alice who asks", "alice who asks again", "alice who plans", "bob who asks", "alice"];
  const names = Object.keys(people).filter(
    (name) => name === "alice" || !["carol", "editor", ...asking].includes(name),
  );

  /** The list of admissions is locked for a moment now and then: a client that is told so asks again. */
  const patient = async (ask) => {
    for (let tries = 1; ; tries++) {
      const answer = await ask();
      if (answer?.error?.code !== "STORE_LOCK_TIMEOUT" || tries === 20) return answer;
      await new Promise((next) => setTimeout(next, 200));
    }
  };
  const as = async (name, method, params = {}) => {
    const answer = await patient(() => daemon.call(method, params, { as: people[name].token, quiet: true }));
    daemon.record(`${name}: ${method} ${JSON.stringify(params)}`, answer);
    return answer;
  };
  const until = (method, params, done) => daemon.until(method, params, done);
  /** The same by a socket, whose answers come in the same shape. */
  const socketOf = async (name) => {
    const socket = await daemon.socket(`${name} opens a socket`, {
      headers: { authorization: `Bearer ${people[name].token}` },
    });
    let id = 0;
    return {
      ask: async (method, params = {}) => {
        const answer = await patient(() => socket.request(++id, method, params));
        socket.messages.length = 0;
        const { ok, result, error } = answer ?? {};
        daemon.record(`${name}, by socket: ${method} ${JSON.stringify(params)}`, { ok, result, error });
        return answer;
      },
      close: () => socket.close(),
    };
  };
  const rest = (runId) => until("runs.get", { runId }, ({ run }) => ["succeeded", "cancelled"].includes(run.status));
  const asked = async (runId) =>
    (await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result.inputs[0];

  // One key is one run for one person, whichever way it is said and by whichever of their credentials.
  const alices = await socketOf("alice");
  const bobs = await socketOf("bob");
  const key = { idempotencyKey: "one" };
  const first = (await as("alice", "runs.admit", { ...COMMAND, ...key })).result;
  const { runId, operationId } = first;
  await asked(runId);
  await alices.ask("runs.admit", { ...COMMAND, ...key });
  for (const name of names) await as(name, "runs.admit", { ...COMMAND, ...key });
  await as("alice again", "runs.start", { ...COMMAND, ...key });
  await alices.ask("runs.start", { ...COMMAND, ...key });
  await as("alice", "runs.admit", { ...COMMAND, vars: {}, ...key });
  await as("alice", "runs.start", { ...COMMAND, vars: {}, ...key });

  // What came of it, for whoever may look; the others hear the same as of one there never was.
  for (const name of names) {
    await as(name, "admissions.get", { operationId });
    await as(name, "admissions.reconcile", { operationId });
    await as(name, "runs.get", { runId });
  }
  await alices.ask("admissions.get", { operationId });
  await bobs.ask("admissions.get", { operationId });
  await as("bob", "admissions.get", { operationId: "retry_00000000-0000-4000-8000-000000000000" });

  // An answer that leaves the run where it is, and the place from which one goes on, told to who may.
  const decision = async (of, by = "alice") => {
    const input = await asked(of);
    await as(by, "inputs.answer", { requestId: input.id, optionId: "ship", resume: false });
    const { result } = await as(by, "runs.get", { runId: of });
    return result.continuation?.expectedBoundary ?? "none";
  };
  const expectedBoundary = await decision(runId);
  for (const name of names.slice(1)) await as(name, "runs.get", { runId });
  const going = (more = {}, retry = { idempotencyKey: "go" }) => ({
    command: { runId, expectedBoundary, ...more },
    retry,
  });
  for (const params of [
    {},
    { command: { runId } },
    going({ expectedBoundary: "none" }, { idempotencyKey: "stale" }),
    going({ runId: "run_none" }, { idempotencyKey: "nothing" }),
  ])
    for (const name of ["alice", "bob", "alice who reads"]) await as(name, "runs.continue", params);
  for (const name of names.slice(2)) await as(name, "runs.continue", going());
  const { result: gone } = await alices.ask("runs.continue", going());
  const continuationId = gone?.result?.continuationId ?? "ct_00000000-0000-4000-8000-000000000000";
  // It is told to alice alone, so nobody else can wait for it.
  for (const end = Date.now() + 60_000; Date.now() < end; await new Promise((next) => setTimeout(next, 100))) {
    const { result } = await daemon.call(
      "continuations.get",
      { continuationId },
      { as: people.alice.token, quiet: true },
    );
    if (["settled", "blocked"].includes(result?.state)) break;
  }
  // After it, as that it is settled is the last thing written of the run.
  await rest(runId);
  await as("alice again", "runs.continue", going());
  await as("alice", "runs.continue", going({ expectedBoundary: "none" }));
  await as("alice", "runs.continue", going({}, { idempotencyKey: "go again" }));
  for (const name of names)
    for (const method of ["continuations.get", "continuations.reconcile"]) await as(name, method, { continuationId });
  await alices.ask("continuations.get", { continuationId });
  await bobs.ask("continuations.reconcile", { continuationId });
  await as("alice", "runs.events", { runId });

  // Who may ask for something, and what they are told of it.
  const request = { title: "Tidy up", body: "All of it.", labels: ["compare"], ...COMMAND };
  const asker = await socketOf("alice who asks");
  for (const name of ["alice", "alice who plans"])
    await as(name, "requests.submit", { ...request, idempotencyKey: "a request" });
  const { result: requested } = await as("alice who asks", "requests.submit", {
    ...request,
    idempotencyKey: "a request",
  });
  const { admissionId, runId: wanted } = requested;
  await asker.ask("requests.submit", { ...request, idempotencyKey: "a request" });
  await as("alice who asks again", "requests.submit", { ...request, idempotencyKey: "a request" });
  await as("alice who asks again", "requests.submit", { ...request, title: "Other", idempotencyKey: "a request" });
  await as("bob who asks", "requests.submit", { ...request, idempotencyKey: "a request" });
  for (const name of ["alice who asks", "alice"]) await as(name, "requests.submit", { title: 7 });
  for (const name of asking)
    for (const [method, params] of [
      ["requests.admission", { admissionId }],
      ["requests.reconcile", { admissionId }],
      ["requests.admissions", {}],
    ])
      await as(name, method, params);
  await decision(wanted);

  // A draft is tried by who may change the workspace, and what it leaves is theirs.
  const draft = { workflowId: "wire-gate" };
  const { result: opened } = await as("editor", "workflowDrafts.open", draft);
  const trial = { ...draft, expectedRevision: opened?.revision ?? 0, fixtures: { choices: { ask: ["ship"] } } };
  await as("alice", "workflowDrafts.dryRun", trial);
  const { result: tried } = await as("editor", "workflowDrafts.dryRun", trial);
  const dry = tried?.runId ?? "run_none";
  await until("runs.get", { runId: dry }, ({ run }) => run.status !== "running");
  const reading = async () => {
    for (const name of ["editor", "alice", "carol"]) {
      await as(name, "runs.dryRunReport", { runId: dry });
      await as(name, "runs.list", { limit: 3 });
    }
  };
  await reading();

  // Two runs are left with an answer and nobody to go on, one of them a request's. The daemon starts again.
  const { result: parked } = await as("alice", "runs.admit", { ...COMMAND, idempotencyKey: "parked" });
  await decision(parked.runId);
  const { result: third } = await as("alice", "runs.admit", { ...COMMAND, idempotencyKey: "another" });
  await decision(third.runId);
  await audit("one key, several people");
  for (const socket of [alices, bobs, asker]) socket.close();
  await daemon.stop();
  daemon = await start();
  for (const name of names.slice(2)) await as(name, "runs.resume", { runId: wanted });
  for (const name of names.slice(2))
    if (name !== "alice without starting") await as(name, "runs.resume", { runId: parked.runId });
  for (const name of ["alice who asks again", "alice who plans", "bob who asks"])
    await as(name, "requests.reconcile", { admissionId });
  await as("alice", "runs.resume", { runId: wanted });
  await rest(wanted);
  // The credential that began it is gone, and its other one has every right it needs.
  await revoke(people.alice.id);
  await as("alice", "runs.resume", { runId: parked.runId });
  await as("alice", "admissions.get", { operationId });
  await as("alice again", "admissions.get", { operationId });
  await as("alice again", "runs.resume", { runId: parked.runId });
  await rest(parked.runId);
  await as("alice again", "runs.resume", { runId: parked.runId });
  editCredential(workspace, people["alice again"].id, (credential) => (credential.scope.workflows = ["wire-parent"]));
  await as("alice again", "runs.resume", { runId: third.runId });
  await as("alice again", "runs.get", { runId: third.runId });
  // Not even who may do everything goes on with it, as it runs by the right of the person who started it.
  await as("carol", "runs.resume", { runId: third.runId });
  await as("carol", "runs.get", { runId: third.runId });
  await reading();
  await audit("taken up again");
  await daemon.stop();

  // What of all this there is, by how the daemon was started.
  for (const [step, args] of [
    ["that only reads", ["--read-only"]],
    ["that knows nobody", ["--unauthenticated-loopback"]],
    ["that knows nobody and only reads", ["--unauthenticated-loopback", "--read-only"]],
  ]) {
    daemon = await start({ args });
    const { result } = await daemon.call("hello", HELLO, { quiet: true });
    daemon.record(
      `what is offered by a daemon ${step}`,
      result.methods.filter((method) => /^(requests|admissions|continuations|runs|inputs)\./.test(method)),
    );
    await daemon.call("requests.submit", request);
    await daemon.call("runs.continue", going());
    await daemon.call("runs.admit", { ...COMMAND, idempotencyKey: "nobody" });
    await daemon.stop();
  }
}
