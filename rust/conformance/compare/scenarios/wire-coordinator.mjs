/** Whose a coordinator thread is, how its pages go, turns that are stopped or cut off, and mandates and watches ended. */
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { prepareCoordinator } from "../coordinating.mjs";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf, withWorkflows } from "./wire-auth.mjs";

export const about = "coordinator threads by principal, pages, stopped and interrupted turns, ends of mandates";
export const env = everyFeature;

/**
 * The agent repeats what a tool told it, as text. How long a run took is measured, and in a text nothing would
 * know that, so there it says 0.
 */
export function steady(home) {
  const module = join(home, "steady.mjs");
  const says = String.raw`text.replace(/(\\+"(?:duration|waiting|elapsed|age|latency)Ms\\+":)\d+/g, (_, key) => key + 0)`;
  writeFileSync(
    module,
    `const write = process.stdout.write.bind(process.stdout);
process.stdout.write = (text, ...more) => write(typeof text === "string" ? ${says} : text, ...more);
`,
  );
  const claude = join(home, "claude");
  const start = `exec '${process.execPath}'`;
  writeFileSync(claude, readFileSync(claude, "utf8").replace(start, `${start} --import '${module}'`));
}

/** Beside the home that is compared: the agent and the daemon make up ids of their own for what they say. */
export const logOf = (home) => join(dirname(home), "heard");

/** The coordinator's agent, which keeps a log of all that the daemon starts it with and tells it. */
export function prepare(workspace, home) {
  withWorkflows(workspace);
  prepareCoordinator(workspace, home);
  rmSync(logOf(home), { force: true });
  const claude = join(home, "claude");
  writeFileSync(claude, readFileSync(claude, "utf8").replace(/STAND_IN_LOG='[^']*'/, `STAND_IN_LOG='${logOf(home)}'`));
  steady(home);
}

/** What the tool answered it in the last turn of `result`, which the stand-in says word by word. */
export function answerOf(result) {
  const last = result.thread.messages.findLast(({ role }) => role === "agent");
  try {
    return JSON.parse(JSON.parse(last.text).result.content[0].text);
  } catch {
    return {};
  }
}

/** The coordinator's agent in one thread, as the person that `as` is talks to it. */
export function agentOf(daemon, home, { threadId, as }) {
  let after = -1;
  const script = (text) => writeFileSync(join(home, "script"), text);
  const say = async (text, play = "hello") => {
    script(play);
    const { turnId } = await daemon.must("coordinator.send", { threadId, text }, { as });
    if (play === "slow") await spoken(text);
    return turnId;
  };
  /** What is stopped is a turn whose agent has begun to speak: before that, how far it got is a matter of speed. */
  const spoken = async (text) => {
    const end = Date.now() + 60_000;
    const heard = () => existsSync(logOf(home)) && readFileSync(logOf(home), "utf8").includes(text);
    while (!heard() && Date.now() < end) await new Promise((next) => setTimeout(next, 50));
    await new Promise((next) => setTimeout(next, 500));
  };
  /** Wait for the turn to end, and record all that the thread got since the last time. */
  const ended = async () => {
    const end = Date.now() + 60_000;
    for (;;) {
      const { result } = await daemon.call(
        "coordinator.threads.get",
        { threadId, afterSeq: after },
        { as, quiet: true },
      );
      if ((result && result.thread.runningTurn === undefined) || Date.now() > end) {
        daemon.record("the thread since", result);
        after = result?.thread.lastSeq ?? after;
        return result;
      }
      await new Promise((next) => setTimeout(next, 100));
    }
  };
  const use = async (tool, args = {}) => {
    const call = { server: "orrery-coordinator", name: tool, arguments: args };
    await say(`Use ${tool}.`, `mcpcall ${JSON.stringify(call)}`);
    return ended();
  };
  /** The one card that waits, decided. */
  const decide = async (decision, more = {}) => {
    const { actions } = await daemon.must("coordinator.actions.list", { threadId, status: ["proposed"] }, { as });
    if (!actions[0]) return;
    const { id: actionId, argsDigest } = actions[0];
    const own = decision === "approve" ? { argsDigest, ...more } : more;
    const { error } = await daemon.call("coordinator.actions.decide", { threadId, actionId, decision, ...own }, { as });
    const settled = ({ actions: all }) =>
      all.every(({ id, status }) => id !== actionId || !["proposed", "approved", "executing"].includes(status));
    const end = Date.now() + 60_000;
    // One that was not theirs to decide waits on.
    while (!error) {
      const { result } = await daemon.call("coordinator.actions.list", { threadId }, { as, quiet: true });
      if (settled(result) || Date.now() > end) break;
      await new Promise((next) => setTimeout(next, 100));
    }
    await ended();
    return actionId;
  };
  return { say, ended, use, decide, script };
}

const NEVER = "thr_01HZZZZZZZZZZZZZZZZZZZZZZZ";

export async function session({ start, home }) {
  let daemon = await start();
  const { record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const people = {};
  for (const [name, principal, options] of [
    ["carol", "carol", { preset: "owner" }],
    ["robin", "robin", { preset: "owner" }],
    ["operator", "carol", { preset: "operator" }],
    ["viewer", "carol", { preset: "viewer" }],
    ["client", "carol", { preset: "client" }],
    ["coordinator", "carol", { preset: "coordinator" }],
    ["talker", "carol", { permissions: ["coordinator.use"], scope: { workflows: "*", runs: "all" } }],
  ])
    people[name] = await issue(principal, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const must = (name, method, params = {}) => daemon.must(method, params, { as: people[name].token });
  for (const name of Object.keys(people)) {
    const { result } = await as(name, "hello", HELLO, { quiet: true });
    record(
      `what ${name} may call`,
      result.methods.filter((method) => method.startsWith("coordinator.")),
    );
  }
  const sockets = {};
  for (const name of ["carol", "robin", "talker"]) {
    const headers = { authorization: `Bearer ${people[name].token}` };
    sockets[name] = await daemon.socket(`${name} opens a socket`, { headers });
    await sockets[name].request("told", "subscribe", { methods: ["coordinator.changed"] });
    sockets[name].drain(`${name} wants to know of threads`);
  }

  // Another's thread is no thread, whatever is asked of it.
  for (const title of ["", "x".repeat(300), 7]) await as("carol", "coordinator.threads.open", { title });
  const threadId = (await must("carol", "coordinator.threads.open", { title: "Carol's" })).thread.id;
  const robins = (await must("robin", "coordinator.threads.open")).thread.id;
  const refused = ["robin", "operator", "viewer", "client", "coordinator"];
  for (const name of refused)
    for (const id of name === "robin" ? [threadId, NEVER] : [threadId])
      for (const [method, params] of [
        ["coordinator.threads.get", { threadId: id }],
        ["coordinator.threads.close", { threadId: id }],
        ["coordinator.send", { threadId: id, text: "Whose is this?" }],
        ["coordinator.cancelTurn", { threadId: id, turnId: "turn_none" }],
        ["coordinator.tools.list", { threadId: id }],
        ["coordinator.tools.call", { threadId: id, turnId: "t", callId: "c", tool: "list_runs" }],
        ["coordinator.actions.list", { threadId: id }],
        ["coordinator.actions.decide", { threadId: id, actionId: "a", decision: "deny" }],
        ["coordinator.mandates.list", { threadId: id }],
        ["coordinator.mandates.revoke", { threadId: id, mandateId: "m" }],
        ["coordinator.watches.cancel", { threadId: id, watchId: "w" }],
      ])
        await as(name, method, params);
  for (const name of Object.keys(people)) await as(name, "coordinator.threads.list");
  await audit("whose threads");

  // A tool is called by the agent's own session, and by nobody who holds a credential.
  const carol = agentOf(daemon, home, { threadId, as: people.carol.token });
  const turnId = await carol.say("Work slowly.", "slow");
  const running = async (of) => {
    const { result } = await as("carol", "coordinator.threads.get", { threadId: of }, { quiet: true });
    return result.thread.runningTurn;
  };
  for (const params of [
    { threadId, turnId, callId: "call-1", tool: "list_runs" },
    { threadId, turnId, callId: "call-2", tool: "start_workflow", arguments: { workflowId: "wire-gate" } },
    { threadId, turnId: "turn_none", callId: "call-3", tool: "list_runs" },
    { threadId, turnId, callId: "call-4", tool: "nothing_like_it" },
  ])
    for (const name of ["carol", "talker"]) await as(name, "coordinator.tools.call", params);
  record("it still works", (await running(threadId)) !== undefined);
  await as("robin", "coordinator.stop");
  record("robin's stop stopped it", (await running(threadId)) === undefined);
  await as("carol", "coordinator.cancelTurn", { threadId, turnId: "turn_none" });
  await as("carol", "coordinator.cancelTurn", { threadId, turnId });
  await carol.ended();
  await as("carol", "coordinator.cancelTurn", { threadId, turnId });
  await carol.say("Work slowly again.", "slow");
  await as("carol", "coordinator.stop");
  await carol.ended();
  await as("carol", "coordinator.stop");
  await carol.use("list_runs", { limit: 1 });

  // Pages: all of a thread by its cursor, and no further into another's.
  const whole = await must("carol", "coordinator.threads.get", { threadId, limit: 500 });
  let cursor;
  for (let page = 0; page < 40; page++) {
    const { result } = await as(
      "carol",
      "coordinator.threads.get",
      { threadId, limit: 5, ...(cursor && { cursor }) },
      { quiet: true },
    );
    record(`page ${page}`, result);
    if (!result || JSON.stringify(result.nextCursor) === JSON.stringify(cursor)) break;
    cursor = result.nextCursor;
  }
  await as("robin", "coordinator.threads.get", { threadId: robins, cursor });
  await as("robin", "coordinator.threads.get", { threadId, cursor });
  await as("carol", "coordinator.threads.get", { threadId, cursor: "nothing" });
  await as("carol", "coordinator.threads.get", { threadId, afterSeq: whole.thread.lastSeq });
  await as("carol", "coordinator.threads.get", { threadId, afterSeq: 1_000_000 });
  for (const limit of [0, 501]) await as("carol", "coordinator.threads.get", { threadId, limit });
  for (const title of ["Second", "Third"]) await must("carol", "coordinator.threads.open", { title });
  const list = await must("carol", "coordinator.threads.list", { limit: 2 });
  await as("carol", "coordinator.threads.list", { limit: 2, cursor: list.nextCursor });
  await as("robin", "coordinator.threads.list", { limit: 2, cursor: list.nextCursor });
  await as("carol", "coordinator.threads.list", { cursor: "nothing" });

  // A message too long, an empty one, and one to a thread that is closed.
  for (const text of ["", "   ", "x".repeat(100_001)]) {
    const answer = await as("carol", "coordinator.send", { threadId, text }, { quiet: true });
    record(`a message of ${text.length} characters`, answer.error ?? answer.result);
  }
  const { threads } = await must("carol", "coordinator.threads.list", { status: "open" });
  const second = threads.find(({ title }) => title === "Second").id;
  await as("carol", "coordinator.threads.close", { threadId: second, reason: "not a code" });
  await as("carol", "coordinator.threads.close", { threadId: second });
  await as("carol", "coordinator.threads.close", { threadId: second });
  await as("carol", "coordinator.send", { threadId: second, text: "Still there?" });
  await as("carol", "coordinator.tools.list", { threadId: second });
  for (const [name, socket] of Object.entries(sockets)) {
    await socket.request("done", "hello", HELLO);
    const told = socket.messages.splice(0).filter(({ method }) => method === "coordinator.changed");
    const of = (id) => told.filter(({ params }) => params.threadId === id).map(({ params }) => params.status);
    record(`the threads ${name} was told of`, {
      carol: of(threadId).length > 0,
      robin: of(robins).length > 0,
      second: of(second),
    });
  }
  await audit("turns and pages");

  // The daemon goes while a turn runs, and the credential goes while another waits.
  await carol.say("Work through the night.", "slow");
  await daemon.stop();
  daemon = await start();
  const later = agentOf(daemon, home, { threadId, as: people.carol.token });
  await later.ended();
  await later.use("list_steps", { runId: "run_none" });
  await later.say("One more.", "slow");
  await revoke(people.carol.id);
  await daemon.call("coordinator.threads.get", { threadId }, { as: people.carol.token });
  const { token } = await credentialsOf(daemon, env).issue("carol", { preset: "owner" });
  const again = agentOf(daemon, home, { threadId, as: token });
  await daemon.call("coordinator.stop", {}, { as: token });
  await again.ended();
  await daemon.stop();
}
