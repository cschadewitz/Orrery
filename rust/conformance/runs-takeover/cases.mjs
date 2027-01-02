/**
 * What is in the middle when the daemon changes. Each case works with
 *
 * - `daemon`: the first one, as compare/daemon.mjs gives it;
 * - `change()`: end the daemon, let the agents that start from now on finish, and serve with the other
 *   language. Resolves with that daemon;
 * - `beside()`: serve with the other language while the first goes on.
 *
 * What is asked before the change is not recorded: it only waits for the point where the change comes.
 */
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../compare/features.mjs";
import { configure, hookProgram, letFinish, repositoryAt, trustHook } from "./workspace.mjs";

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
export const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// ---------------------------------------------------------------- before the change

/** The answer to a call that is not recorded, or an error that says what was refused. */
export async function ask(daemon, method, params) {
  const answer = await daemon.call(method, params, { quiet: true });
  if (!answer.ok) throw new Error(`${method} was refused: ${JSON.stringify(answer.error ?? answer)}`);
  return answer.result;
}

export async function wait(what, done, timeoutMs = 30_000) {
  for (const end = Date.now() + timeoutMs; ; await pause(50)) {
    const found = await done();
    if (found) return found;
    if (Date.now() > end) throw new Error(`waited too long for ${what}`);
  }
}

const events = async (daemon, runId) => (await ask(daemon, "runs.events", { runId, limit: 500 })).events;
/** Admit a run, which answers at once; `runs.start` answers when the run rests. */
export const start = async (daemon, workflowId, vars = {}) =>
  (await ask(daemon, "runs.admit", { workflowId, vars })).runId;

/**
 * Wait until the run's log has every one of `types` and has said nothing for a while: what an agent says at
 * the start of its turn comes in pieces.
 */
export async function reaches(daemon, runId, ...types) {
  let [length, since] = [0, Date.now()];
  return wait(`${types} of ${runId}`, async () => {
    const log = await events(daemon, runId);
    if (log.length !== length) [length, since] = [log.length, Date.now()];
    const missing = [...types];
    for (const { type } of log) if (missing[0] === type) missing.shift();
    return missing.length === 0 && Date.now() - since > 500 && log;
  });
}

export const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

/** Wait until the run has ended, and the last thing that is noted of it is noted. */
export async function ends(daemon, runId) {
  await wait(`the end of ${runId}`, async () => settled(await ask(daemon, "runs.get", { runId })));
  await reaches(daemon, runId);
}

/** How many deliveries of hooks the journals in the store say were `what`: "started", "retried" and so on. */
function attempts(workspace, what) {
  const dir = join(workspace, ".orrery/hook-journal");
  const names = existsSync(dir) ? readdirSync(dir).filter((name) => name.endsWith(".jsonl")) : [];
  const journals = names.map((name) => readFileSync(join(dir, name), "utf8"));
  return [...journals.join("").matchAll(new RegExp(`"type":"hook.delivery.${what}"`, "g"))].length;
}

/** What a client that answers with a retry key says it has seen of a run that rests. */
export const boundary = async (daemon, runId) =>
  (await ask(daemon, "runs.get", { runId })).continuation.expectedBoundary;

/** The run of each item, by its key, when `count` of them have begun. */
const begun = (daemon, runId, count) =>
  wait(`${count} items of ${runId}`, async () => {
    const notes = (await events(daemon, runId)).filter(({ type }) => type === "child.spawned");
    const runs = Object.fromEntries(notes.map(({ payload }) => [payload.branch, payload.childRunId]));
    return Object.keys(runs).length === count && runs;
  });

/** The open question of a run, or of a child of it. */
export const question = (daemon, runId) =>
  wait(`a question of ${runId}`, async () => (await ask(daemon, "inputs.list", { runId })).inputs[0]);

// ----------------------------------------------------------------- after the change

const asks = ({ inputs }) => inputs.length > 0;

/** Ask until it is so, and fail the case where that takes too long. Resolves with the result. */
export async function until(daemon, method, params, done, timeoutMs = 20_000) {
  const { result } = await daemon.until(method, params, done, timeoutMs);
  if (daemon.transcript.at(-1).value.timedOut) throw new Error(`${method} never answered what was waited for`);
  return result;
}

/** Everything a client can read of a run. */
export async function story(daemon, runId) {
  await daemon.call("runs.get", { runId, operations: true });
  await daemon.call("runs.events", { runId, limit: 500 });
  await daemon.call("artifacts.list", { runId });
  await daemon.call("inputs.list", { runId });
  await daemon.call("runs.recovery", { runId });
}

/** Resume a run as a person does who has seen that each interrupted step did no harm. */
export async function goOn(daemon, runId, resume = () => daemon.call("runs.resume", { runId })) {
  for (let reviews = 0; reviews < 5; reviews++) {
    const answer = await resume();
    const { code, details } = answer.error ?? {};
    if (code !== "EFFECT_REVIEW_REQUIRED") return answer;
    const { runId: held = runId, stepRunId } = details;
    await daemon.call("runs.reviewEffect", { runId: held, stepRunId, decision: "run-again", note: "It did nothing." });
  }
  throw new Error(`${runId} asks for one review after another`);
}

/** Answer the open question. A daemon that did not start the run records it, and leaves going on to a person. */
export async function answers(daemon, runId, optionId = "approve") {
  const { inputs } = await until(daemon, "inputs.list", { runId }, asks);
  const [{ id: requestId, runId: asked }] = inputs;
  const answer = await daemon.call("inputs.answer", { requestId, optionId });
  if (answer.error?.details?.answerRecorded) await goOn(daemon, asked);
}

/** A run that was interrupted: what is read of it, that it goes on, and what is read at its end. */
export async function finishes(daemon, runId) {
  await story(daemon, runId);
  await goOn(daemon, runId);
  await ends(daemon, runId);
  await story(daemon, runId);
}

// ------------------------------------------------------------------------ the cases

/** One hook, which the owner has trusted, for the start of every run. */
function withHook(workspace, home, text) {
  const command = { program: hookProgram(home, text), interpreter: "/bin/sh" };
  configure(workspace, (config) => {
    config.version = 3;
    config.hooks = { list: [{ id: "observer", event: ["run.started"], command }] };
  });
  trustHook(workspace, home, "daemon/observer");
}

const plan = async (daemon) => {
  const [{ id: planId }] = (await daemon.must("plans.list", {})).plans;
  await daemon.call("plan.get", { planId });
  await daemon.call("items.list", { planId });
  await daemon.call("claims.list", {});
};

export const cases = {
  "agent turn": {
    about: "an agent in the middle of its turn, one step done and one not begun",
    async play({ daemon, change }) {
      const runId = await start(daemon, "turn", { topic: "a turn" });
      await reaches(daemon, runId, "step.completed", "agent.turn.started", "step.completed", "agent.turn.started");
      const next = await change();
      await next.call("runs.list", {});
      await finishes(next, runId);
    },
  },
  "follow-up": {
    about: "an agent that is asked again for a deliverable it did not write",
    async play({ daemon, change }) {
      const runId = await start(daemon, "follow-up", { topic: "what is missing" });
      await reaches(daemon, runId, "agent.turn.started", "agent.turn.started");
      const next = await change();
      await finishes(next, runId);
    },
  },
  question: {
    about: "a run that waits for a person, who answers after the change, or refuses",
    async play({ daemon, change }) {
      const asking = async (topic) => {
        const runId = await start(daemon, "asking", { topic });
        await reaches(daemon, runId, "run.paused");
        return runId;
      };
      // One after another, so that they ask in the same order each time.
      const [accepted, refused, cancelled] = [await asking("this"), await asking("that"), await asking("neither")];
      const next = await change();
      await next.call("inputs.list", {});
      await story(next, accepted);
      await answers(next, accepted);
      await ends(next, accepted);
      await answers(next, refused, "reject");
      await ends(next, refused);
      await next.call("runs.cancel", { runId: cancelled, reason: "No longer needed." });
      await ends(next, cancelled);
      for (const runId of [accepted, refused, cancelled]) await story(next, runId);
    },
  },
  "hook retry": {
    about: "a hook that failed twice and waits for its next attempt",
    env: everyFeature,
    prepare: (workspace, home) => withHook(workspace, home, "echo broken >&2; exit 3"),
    async play({ daemon, change, workspace }) {
      const runId = await start(daemon, "quick", { topic: "a hook" });
      // Tried again after 1, 4 and 16 seconds: the change comes while it waits for the third attempt.
      await wait("two attempts", () => attempts(workspace, "retried") === 2);
      await ends(daemon, runId);
      const next = await change();
      await wait("the third attempt", () => attempts(workspace, "retried") === 3);
      await story(next, runId);
    },
  },
  "hook under way": {
    about: "a hook whose process runs when the daemon ends, and is run once more",
    env: everyFeature,
    prepare: (workspace, home) =>
      withHook(workspace, home, `cat >/dev/null; [ -e "${workspace}/ready" ] || exec sleep 600`),
    async play({ daemon, change, workspace }) {
      const runId = await start(daemon, "quick", { topic: "a hook" });
      await wait("the first attempt", () => attempts(workspace, "started") === 1);
      await ends(daemon, runId);
      writeFileSync(join(workspace, "ready"), "");
      const next = await change();
      await wait("the second attempt", () => attempts(workspace, "started") === 2);
      await wait("its end", () => attempts(workspace, "(?!opened|started)\\w+") > 0);
      await story(next, runId);
    },
  },
  "hook repaired": {
    about: "a hook that failed, whose program is another one after the change, until its owner trusts that",
    env: everyFeature,
    prepare: (workspace, home) => withHook(workspace, home, "echo broken >&2; exit 3"),
    async play({ daemon, change, workspace, home }) {
      const runId = await start(daemon, "quick", { topic: "a hook" });
      await wait("two attempts", () => attempts(workspace, "retried") === 2);
      await ends(daemon, runId);
      hookProgram(home, "cat >/dev/null");
      const next = await change();
      const over = ({ deliveries: [one] }) => one && one.state !== "pending" && one.state !== "running";
      const { deliveries } = await until(next, "hooks.deliveries.list", { runId }, over);
      await next.call("hooks.list", {});
      const hookRef = "daemon/observer";
      const { review } = await next.must("hooks.trust", { hookRef });
      const { definitionDigest, programDigest, interpreterPath } = review;
      await next.call("hooks.trust", { hookRef, reviewed: { definitionDigest, programDigest, interpreterPath } });
      await next.call("hooks.deliveries.retry", { deliveryId: deliveries[0].deliveryId });
      const again = await start(next, "quick", { topic: "the repaired hook" });
      await until(next, "hooks.deliveries.list", { runId: again }, over);
      await ends(next, again);
      for (const run of [runId, again]) await story(next, run);
    },
  },
  "parallel items": {
    about: "items side by side: one done, two with an agent in its turn, one that has not begun",
    async play({ daemon, change }) {
      const items = ["quick", "turn", "turn", "quick"].map((workflow, i) => ({ key: `item-${i}`, workflow }));
      const runId = await start(daemon, "each", { items, topic: "every item" });
      const children = Object.entries(await begun(daemon, runId, 3)).sort(([a], [b]) => (a < b ? -1 : 1));
      for (const [, child] of children.slice(1))
        await reaches(daemon, child, "step.completed", "agent.turn.started", "step.completed", "agent.turn.started");
      await reaches(daemon, runId, "child.finished");
      const next = await change();
      for (const [, child] of children) await story(next, child);
      await finishes(next, runId);
      const all = Object.entries(await begun(next, runId, 4)).sort(([a], [b]) => (a < b ? -1 : 1));
      for (const [, child] of all) await story(next, child);
    },
  },
  loop: {
    about: "items one after another: one done, one that waits for a person, one that has not begun",
    async play({ daemon, change }) {
      const runId = await start(daemon, "loop", { items: ["the first", "the second", "the third"] });
      await reaches(daemon, runId, "run.paused");
      await ask(daemon, "inputs.answer", { requestId: (await question(daemon, runId)).id, optionId: "approve" });
      const { 1: second } = await begun(daemon, runId, 2);
      await reaches(daemon, second, "run.paused");
      await reaches(daemon, runId, "run.paused");
      const next = await change();
      await story(next, runId);
      for (let item = 0; item < 2; item++) await answers(next, runId);
      await ends(next, runId);
      await story(next, runId);
    },
  },
  "child run": {
    about: "a run whose child has an agent in its turn",
    async play({ daemon, change }) {
      const runId = await start(daemon, "nested", { topic: "a child" });
      const [child] = Object.values(await begun(daemon, runId, 1));
      await reaches(daemon, child, "step.completed", "agent.turn.started", "step.completed", "agent.turn.started");
      const next = await change();
      await story(next, child);
      await finishes(next, runId);
      await story(next, child);
    },
  },
  queue: {
    about: "an agent that takes one session at a time: a run has it and another waits for it",
    async play({ daemon, change }) {
      const first = await start(daemon, "narrow", { topic: "what is first" });
      await reaches(daemon, first, "agent.turn.started");
      const second = await start(daemon, "narrow", { topic: "what waits" });
      await reaches(daemon, second, "step.started");
      const next = await change();
      await next.call("runs.list", {});
      await finishes(next, second);
      await finishes(next, first);
    },
  },
  cancel: {
    about: "a cancel that the agent has not obeyed yet",
    async play({ daemon, change }) {
      const runId = await start(daemon, "stubborn", { topic: "what nobody wants" });
      await reaches(daemon, runId, "agent.turn.started");
      const asked = daemon.call("runs.cancel", { runId, reason: "Changed my mind." }, { quiet: true });
      await pause(700);
      const next = await change();
      await asked;
      await story(next, runId);
      await next.call("runs.cancel", { runId, reason: "Once more." });
      await ends(next, runId);
      await goOn(next, runId);
      await story(next, runId);
    },
  },
  worktree: {
    about: "work items in git worktrees of their own, which the run finds again",
    prepare(workspace) {
      repositoryAt(join(workspace, "repository"));
      configure(workspace, (config) => {
        config.workspace = {
          provider: "git-worktree",
          repo: join(workspace, "repository"),
          worktreeRoot: join(workspace, "worktrees"),
        };
        config.program.itemWorkflow = "asking";
      });
    },
    play: (stage) => program(stage),
  },
  program: {
    about: "a request in three pieces: one done, one that waits for a person, one that waits for the first",
    play: (stage) => program(stage),
  },
  "sealed inputs": {
    about: "launch inputs kept encrypted, used by a step after the change",
    async play({ daemon, change }) {
      const vars = { topic: "a secret word", word: "xyzzy", nested: { word: "plugh" } };
      const runId = await start(daemon, "sealed", vars);
      await question(daemon, runId);
      await reaches(daemon, runId, "run.paused");
      const next = await change();
      await story(next, runId);
      await answers(next, runId);
      await ends(next, runId);
      await story(next, runId);
    },
  },
  "retry keys": {
    about: "runs, requests and answers with an idempotency key, sent again after the change",
    async play({ daemon, change }) {
      await ask(daemon, "hello", HELLO);
      const run = { workflowId: "asking", vars: { topic: "once" }, idempotencyKey: "a run" };
      const request = {
        title: "Once",
        body: "Only once.",
        labels: [],
        workflowId: "quick",
        idempotencyKey: "a request",
      };
      const { runId, operationId } = await ask(daemon, "runs.admit", run);
      // The run has done its first step before the request's run starts, so their notes keep one order.
      const { id: requestId } = await question(daemon, runId);
      await reaches(daemon, runId, "run.paused");
      const { runId: requested } = await ask(daemon, "requests.submit", request);
      const expectedBoundary = await boundary(daemon, runId);
      await wait("the request's run", async () => settled(await ask(daemon, "runs.get", { runId: requested })));
      const next = await change();
      await next.call("runs.admit", run);
      await next.call("runs.admit", { ...run, vars: { topic: "twice" } });
      await next.call("admissions.get", { operationId });
      await next.call("admissions.find", { idempotencyKey: "a run" });
      await next.call("admissions.reconcile", { operationId });
      await next.call("requests.submit", request);
      await next.call("requests.submit", { ...request, title: "Twice" });
      await next.call("requests.admissions", {});
      const command = { runId, expectedBoundary, decision: { requestId, optionId: "approve" } };
      const answer = await next.call("runs.continue", { command, retry: { idempotencyKey: "an answer" } });
      await next.call("runs.continue", { command, retry: { idempotencyKey: "an answer" } });
      await ends(next, runId);
      const { continuationId } = answer.result?.result ?? {};
      await until(next, "continuations.get", { continuationId }, ({ state }) => state === "settled", 15_000);
      await story(next, runId);
      const last = await change();
      await last.call("runs.admit", run);
      await last.call("runs.continue", { command, retry: { idempotencyKey: "an answer" } });
      await last.call("continuations.get", { continuationId });
      await last.call("requests.submit", request);
      await last.call("runs.list", {});
    },
  },
  "answered as it dies": {
    about: "an answer with a retry key whose run is in an agent's turn when the daemon changes",
    async play({ daemon, change }) {
      const { runId } = await ask(daemon, "runs.admit", {
        workflowId: "answered",
        vars: { topic: "an answer" },
        idempotencyKey: "a run",
      });
      const { id: requestId } = await question(daemon, runId);
      await reaches(daemon, runId, "run.paused");
      const expectedBoundary = await boundary(daemon, runId);
      const command = { runId, expectedBoundary, decision: { requestId, optionId: "approve" } };
      const given = await ask(daemon, "runs.continue", { command, retry: { idempotencyKey: "an answer" } });
      await reaches(daemon, runId, "run.paused", "agent.turn.started");
      const next = await change();
      const { continuationId } = given.result;
      const rests = ({ state }) => state === "settled" || state === "blocked";
      await until(next, "continuations.get", { continuationId }, rests, 15_000);
      await next.call("runs.continue", { command, retry: { idempotencyKey: "an answer" } });
      // The daemon itself tries again from time to time, and has the run for that moment.
      const between = async (method, params) => {
        let answer;
        await wait("a moment between two attempts", async () => {
          answer = await next.call(method, params, { quiet: true });
          return !["RUN_LEASED", "RUN_LEASED_ELSEWHERE"].includes(answer.error?.code);
        });
        next.record(method, answer);
        return answer;
      };
      await between("continuations.reconcile", { continuationId });
      await goOn(next, runId, () => between("runs.resume", { runId }));
      await ends(next, runId);
      await story(next, runId);
      await until(next, "continuations.get", { continuationId }, rests, 15_000);
    },
  },
  "client's cursor": {
    about: "a client that watched a run over a socket and goes on where it was",
    async play({ daemon, change }) {
      const socket = await daemon.socket("a socket", {});
      const runId = await start(daemon, "gates");
      await socket.request(1, "subscribe", { runId });
      await question(daemon, runId);
      await reaches(daemon, runId, "run.paused");
      const seen = ({ method, params }) => method === "event.appended" && params.event.type === "run.paused";
      const last = await socket.wait(seen, 5_000);
      const since = last.params.event.seq;
      const next = await change();
      const again = await next.socket("another socket", {});
      await again.request(1, "subscribe", { runId, since: since - 2 });
      await again.request(2, "subscribe", { runId, since });
      await again.request(3, "subscribe", { runId, since: since + 1_000 });
      again.drain("subscribed where it was");
      await answers(next, runId);
      await until(next, "inputs.list", { runId }, ({ inputs }) => inputs[0]?.nodeId === "two");
      await pause(500);
      // Each event is told to one subscription after another, in the order in which they began.
      again.drain("what it hears after the change");
      await next.call("runs.cancel", { runId });
      again.close();
      await story(next, runId);
    },
  },
  checkpoint: {
    about: "a failed run, started again from a good step after the change, and changed again in that attempt",
    async play({ daemon, change }) {
      const runId = await start(daemon, "failing", { topic: "a failure" });
      await wait("the failure", async () => settled(await ask(daemon, "runs.get", { runId })));
      const next = await change();
      await story(next, runId);
      const command = { runId, checkpoint: "first", idempotencyKey: "again" };
      const { steps } = await next.must("runs.get", { runId });
      const { id: stepRunId } = steps.find(({ nodeId }) => nodeId === "broken");
      await next.call("runs.recover", command);
      await next.call("runs.reviewEffect", { runId, stepRunId, decision: "run-again", note: "It did nothing." });
      const attempt = await next.call("runs.recover", command);
      await next.call("runs.recover", command);
      const attemptId = attempt.result?.runId;
      await until(next, "inputs.list", { runId: attemptId }, asks);
      await reaches(next, attemptId, "run.paused");
      const last = await change();
      await last.call("runs.recover", command);
      await answers(last, attemptId);
      await ends(last, attemptId);
      await story(last, attemptId);
      await story(last, runId);
    },
  },
  "changed over and over": {
    about: "one run through five daemons, each of which takes it a step further",
    async play({ daemon, change }) {
      const runId = await start(daemon, "gates");
      await question(daemon, runId);
      await reaches(daemon, runId, "run.paused");
      for (const name of ["two", "three", "four"]) {
        const next = await change();
        await story(next, runId);
        await answers(next, runId);
        await until(next, "inputs.list", { runId }, ({ inputs }) => inputs[0]?.nodeId === name);
        await reaches(next, runId, "run.paused", "run.resumed", "run.paused");
      }
      const last = await change();
      await answers(last, runId);
      await ends(last, runId);
      await story(last, runId);
      await last.call("runs.list", {});
    },
  },
  "two at once": {
    about: "the second daemon starts while the first still drives a run, and then the first ends",
    async play({ daemon, beside, end, workspace }) {
      const held = await start(daemon, "turn", { topic: "what the first holds" });
      await reaches(daemon, held, "step.completed", "agent.turn.started", "step.completed", "agent.turn.started");
      const waits = await start(daemon, "asking", { topic: "what anybody may answer" });
      await question(daemon, waits);
      await reaches(daemon, waits, "run.paused");
      const next = await beside();
      await story(next, held);
      await next.call("runs.resume", { runId: held });
      await next.call("runs.cancel", { runId: held });
      const { events: log } = await next.must("runs.events", { runId: held, limit: 500 });
      const open = log.findLast(({ type }) => type === "step.started").payload.stepRunId;
      await next.call("runs.reviewEffect", { runId: held, stepRunId: open, decision: "abandon" });
      // A run at rest belongs to whoever answers.
      await answers(next, waits);
      await ends(next, waits);
      await daemon.call("runs.get", { runId: waits, operations: true });
      await end(daemon);
      letFinish(workspace);
      await finishes(next, held);
      await story(next, waits);
    },
  },
};

async function program({ daemon, change }) {
  const request = { title: "Three pieces", body: "Do all three.", labels: [], workflowId: "program" };
  const { runId } = await ask(daemon, "requests.submit", request);
  const { first, second } = await begun(daemon, runId, 2);
  for (const run of [first, second, runId]) await reaches(daemon, run, "run.paused");
  await ask(daemon, "inputs.answer", { requestId: (await question(daemon, first)).id, optionId: "approve" });
  const { third } = await begun(daemon, runId, 3);
  for (const run of [third, runId]) await reaches(daemon, run, "run.paused");
  const next = await change();
  await plan(next);
  await story(next, runId);
  for (const run of [second, third]) {
    await answers(next, run);
    await ends(next, run);
  }
  await until(next, "runs.get", { runId }, settled, 30_000);
  for (const run of [runId, first, second, third]) await story(next, run);
  await plan(next);
  await next.call("requests.admissions", {});
}
