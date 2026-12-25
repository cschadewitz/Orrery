/**
 * A run that failed, for each who may see it: what of it can be used again, who may say so and begin anew, and what of
 * all this an older client or one without a right to what runs make is told.
 */
import { prepare } from "./runs-recovery.mjs";
import { rest, seen } from "./runs-nodes.mjs";
import { HELLO, auditOf, credentialsOf, editCredential } from "./wire-auth.mjs";

export const about =
  "recovery by right: another's run, reads alone, artifacts withheld, older clients, a right that went";
export { prepare };

const METHODS = ["runs.recovery", "runs.reviewEffect", "runs.restoreFiles", "runs.recover"];

export async function session({ start, workspace, record }) {
  let daemon = await start();
  const { issue } = credentialsOf(daemon);
  const audit = auditOf(daemon);
  const own = { workflows: "*", runs: "owned" };
  const all = { workflows: "*", runs: "all" };
  const people = {};
  for (const [name, principal, options] of [
    ["alice", "alice", { preset: "client", scope: own }],
    ["alice again", "alice", { preset: "client", scope: own }],
    ["bob", "bob", { preset: "client", scope: own }],
    ["carol", "carol", { permissions: ["runs.read", "artifacts.read", "runs.start", "runs.control"], scope: all }],
    ["reader", "reader", { permissions: ["runs.read"], scope: all }],
    ["starter", "alice", { permissions: ["runs.read", "artifacts.read", "runs.start"], scope: own }],
    ["elsewhere", "alice", { preset: "client", scope: { workflows: ["holding"], runs: "owned" } }],
  ])
    people[name] = await issue(principal, options);
  /** The list of admissions is locked for a moment now and then: a client that is told so asks again. */
  const as = async (name, method, params = {}) => {
    for (let tries = 1; ; tries++) {
      const answer = await daemon.call(method, params, { as: people[name].token, quiet: true });
      if (answer.error?.code !== "STORE_LOCK_TIMEOUT" || tries === 20) {
        record(`${name}: ${method} ${JSON.stringify(params)}`, answer);
        return answer;
      }
      await new Promise((next) => setTimeout(next, 200));
    }
  };
  const names = Object.keys(people);
  const offered = async (step) => {
    for (const name of ["alice", "carol", "reader", "starter"]) {
      const { result } = await daemon.call("hello", HELLO, { as: people[name].token, quiet: true });
      record(
        `what ${name} may ask ${step}`,
        METHODS.filter((method) => result.methods.includes(method)),
      );
    }
  };
  await offered("");

  const go = async (runId) => {
    const { result } = await as("alice", "inputs.list", { runId });
    await as("alice", "inputs.answer", { requestId: result?.inputs[0]?.id ?? "none", optionId: "on" });
  };
  const { result: admitted } = await as("alice", "runs.admit", {
    workflowId: "falling",
    vars: {},
    idempotencyKey: "falling",
  });
  const { runId: failed } = admitted;
  await rest(daemon, failed);
  await go(failed);
  await seen(daemon, failed, (events) => events.at(-1)?.type === "run.failed");

  // Everybody who may see the run hears why it stopped; what it made is named to who may read it.
  const listen = {};
  for (const [name, who, minor] of [
    ["alice's client", "alice", 160],
    ["alice's older client", "alice", 4],
    ["the reader's client", "reader", 160],
    ["bob's client", "bob", 160],
  ]) {
    const headers = { authorization: `Bearer ${people[who].token}` };
    listen[name] = await daemon.socket(`${name} opens a socket`, { headers });
    const answer = await listen[name].request("told", "subscribe", {
      methods: ["event.appended"],
      protocol: { major: 2, minor },
    });
    record(`${name} wants to know`, { ok: answer.ok, error: answer.error });
  }
  let assessment;
  for (const name of names) {
    const { result } = await as(name, "runs.recovery", { runId: failed });
    if (name === "alice") ({ assessment } = result);
  }
  const { stepRunId: reusable } = assessment.checkpoints[0];
  const uncertain = assessment.uncertain?.[0]?.stepRunId ?? "none";
  for (const name of names) await as(name, "runs.recovery", { runId: failed, checkpoint: "first" });
  await as("bob", "runs.recovery", { runId: "run_none" });

  // Who may say that a step may run again, and who may begin anew.
  const again = (more = {}) => ({ runId: failed, checkpoint: "first", idempotencyKey: "again", ...more });
  for (const name of names.filter((one) => !one.startsWith("alice"))) {
    await as(name, "runs.reviewEffect", { runId: failed, stepRunId: uncertain, decision: "run-again" });
    await as(name, "runs.restoreFiles", { runId: failed, stepRunId: uncertain });
    await as(name, "runs.recover", again());
  }
  await as("alice", "runs.reviewEffect", { runId: failed, stepRunId: reusable, decision: "run-again" });
  await as("alice", "runs.reviewEffect", {
    runId: failed,
    stepRunId: uncertain,
    decision: "run-again",
    note: "Nothing was done.",
  });
  const { result: anew } = await as("alice", "runs.recover", again());
  const attempt = anew?.runId ?? "none";
  await rest(daemon, attempt);
  await as("alice again", "runs.recover", again());
  await as("alice again", "runs.recover", again({ checkpoint: "ask" }));
  await as("carol", "runs.recover", again());
  const operationId = anew?.operationId ?? "none";
  for (const name of ["alice again", "bob", "carol", "reader", "starter", "elsewhere"])
    for (const [method, params] of [
      ["admissions.get", { operationId }],
      ["admissions.reconcile", { operationId }],
      ["admissions.reconcile", { operationId, kind: "run.recover" }],
    ])
      await as(name, method, params);
  // A receipt of another kind is not taken for one of these.
  await as("alice", "admissions.reconcile", { operationId: admitted.operationId, kind: "run.recover" });

  // The attempt, what it took over, and the review, as each client may read them.
  for (const name of ["alice", "reader", "bob"]) await as(name, "runs.get", { runId: attempt });
  for (const minor of [4, 5])
    for (const runId of [failed, attempt])
      await as("alice", "runs.events", { runId, protocol: { major: 2, minor }, limit: 200 });
  await as("reader", "runs.events", { runId: attempt, protocol: { major: 2, minor: 160 } });
  await go(attempt);
  await seen(daemon, attempt, (events) => ["run.failed", "run.completed"].includes(events.at(-1)?.type));
  const ended = ({ params }) => params?.runId === attempt && /^run\.(failed|completed)$/.test(params.event?.type);
  for (const [name, socket] of Object.entries(listen)) {
    if (name !== "bob's client") await socket.wait(ended);
    await socket.request("done", "hello", HELLO);
    const told = socket.messages.splice(0).filter(({ method }) => method === "event.appended");
    // Two runs may take turns in any order; one run's messages may not.
    for (const [of, runId] of Object.entries({ "the run that failed": failed, "the attempt": attempt }))
      record(
        `what ${name} was told of ${of}`,
        told.filter(({ params }) => params.runId === runId),
      );
    socket.close();
  }

  // The right to its workflow goes, and with it the right to begin it anew.
  editCredential(workspace, people["alice again"].id, (credential) => (credential.scope.workflows = ["holding"]));
  await as("alice again", "runs.recovery", { runId: attempt });
  await as("alice again", "runs.recover", { runId: attempt, idempotencyKey: "gone" });
  await as("alice again", "admissions.get", { operationId });
  await audit("recoveries");
  await daemon.stop();

  // A daemon that only reads says what there is, and begins nothing.
  daemon = await start({ args: ["--read-only"] });
  await offered("of a daemon that only reads");
  await as("alice", "runs.recovery", { runId: attempt });
  await as("alice", "runs.reviewEffect", { runId: attempt, stepRunId: uncertain, decision: "run-again" });
  await as("alice", "runs.recover", { runId: attempt, idempotencyKey: "nobody" });
  await daemon.stop();
}
