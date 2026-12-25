/**
 * Words and settings for an agent at work, by the operator's methods and by the coordinator's tools: what reaches
 * its session, what waits for its next prompt, and what the coordinator is told of how that came out.
 */
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf } from "./wire-auth.mjs";
import { agentOf } from "./wire-coordinator.mjs";
import { heardOf, prepareHeard } from "./wire-coordinator-watches.mjs";

export const about = "messages and settings for a working agent, by operator.* and by the coordinator's tools";
export const env = everyFeature;

const SCRIPTED = fileURLToPath(new URL("../../../../packages/testing/dist/scripted-agent/main.js", import.meta.url));

const line = (id, nodes) => {
  const names = ["start", ...Object.keys(nodes), "done"];
  return {
    id,
    name: id,
    version: "1",
    start: "start",
    nodes: { start: { type: "start" }, ...nodes, done: { type: "end" } },
    edges: names.slice(1).map((to, index) => ({ from: names[index], to })),
  };
};
const step = (kind) => ({
  type: "agent",
  agent: { id: "guide" },
  prompt: `Write ${kind}.`,
  produces: [{ kind, name: kind, path: `.orrery/guided/${kind}.md` }],
  completion: { maxFollowUps: 1 },
});
const GUIDED = line("wire-guided", { heard: step("heard"), unheard: step("unheard") });
const LIVE = line("wire-live", { work: { type: "agent", agent: { id: "live" }, prompt: "Work until you may go." } });

/**
 * The scripted agent, but each of its turns ends a while after the last thing it did: what became of the words is noted
 * at the end of a turn, and what the agent did a little after it was done. For the same reason it asks for a permission
 * a while after it said what for.
 */
const SLOW_TO_END = `import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
const agent = spawn(process.execPath, [${JSON.stringify(SCRIPTED)}], { stdio: ["pipe", "pipe", "inherit"] });
process.stdin.pipe(agent.stdin);
createInterface({ input: agent.stdout }).on("line", (line) => {
  const pass = () => process.stdout.write(line + "\\n");
  const { method, result } = JSON.parse(line);
  if (result?.stopReason) setTimeout(pass, 2000);
  else if (method === "session/request_permission") setTimeout(pass, 700);
  else pass();
});
agent.once("exit", (code) => process.exit(code ?? 1));
`;

/** The file that lets the agent with settings end its turn. */
const goOf = (home) => join(home, "go");

export function prepare(workspace, home) {
  prepareHeard(workspace, home);
  rmSync(goOf(home), { force: true });
  // The same stand-in as the coordinator's agent, with a play of its own.
  const live = join(home, "claude-live");
  const [from, to] = [join(home, "script"), join(home, "script-live")];
  writeFileSync(to, `steerable ${goOf(home)} notool`);
  const own = readFileSync(join(home, "claude"), "utf8")
    .replaceAll(`'${from}'`, `'${to}'`)
    .replace(/STAND_IN_LOG='[^']*' /, "");
  writeFileSync(live, own, { mode: 0o755 });
  const asks = { askPermission: true, permissionPath: "/elsewhere/guided.md" };
  const kinds = {
    // Refused once, so that there is a next prompt for the words to go with.
    heard: [{ ...asks, body: "The prompt was:\n\n{prompt}\n" }],
    unheard: [{ ...asks, body: "Written at once." }],
  };
  const guide = join(home, "guide.mjs");
  writeFileSync(guide, SLOW_TO_END);
  const agents = [
    {
      id: "guide",
      command: process.execPath,
      args: [guide],
      env: { ORRERY_PLAYBOOK_JSON: JSON.stringify({ kinds }) },
    },
    { id: "live", type: "acp", driver: "claude-agent-sdk", command: live },
  ];
  const file = join(workspace, "orrery.config.yaml");
  let text = readFileSync(file, "utf8").replace(
    /^agents:\n/m,
    `agents:\n${agents.map((agent) => `  - ${JSON.stringify(agent)}\n`).join("")}`,
  );
  for (const workflow of [GUIDED, LIVE]) {
    const path = join(workspace, `${workflow.id}.yaml`);
    writeFileSync(path, JSON.stringify(workflow));
    text = text.replace(/^workflows:\n/m, `workflows:\n  - ${path}\n`);
  }
  writeFileSync(file, text);
}

/** Ends a daemon and waits until it is gone. */
async function gone(processId) {
  process.kill(processId, "SIGTERM");
  for (;;) {
    try {
      process.kill(processId, 0);
    } catch {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

export async function session({ start, home, workspace, record }) {
  let daemon = await start();
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const carol = await issue("carol", { preset: "owner" });
  const viewer = await issue("carol", { preset: "viewer" });
  const client = await issue("robin", { preset: "client" });
  const everything = { workflows: "*", runs: "all" };
  const reader = await issue("robin", { permissions: ["coordinator.use", "runs.read"], scope: everything });
  const as = (who, method, params = {}, more = {}) => daemon.call(method, params, { as: who.token, ...more });
  const must = (method, params = {}) => daemon.must(method, params, { as: carol.token });
  const { identity, processId } = await must("hello", HELLO);
  const target = { workspaceId: identity.workspaceId, instanceId: identity.instanceId };
  const heard = heardOf(home);

  /** The next question of a run: its agent is in the middle of a turn, and waits. */
  const held = async (runId, last) => {
    const { result } = await daemon.until(
      "inputs.list",
      { runId },
      ({ inputs: [first] }) => first && first.id !== last?.id,
    );
    return result.inputs[0];
  };
  const answer = (input, optionId) =>
    must("inputs.answer", { requestId: input.id, optionId, live: input.live?.target });
  // A client says in which protocol it reads: one from before there were such events is not sent them.
  const controlled = async (step, runId, minor = 160) => {
    const protocol = { major: 2, minor };
    const { result } = await as(carol, "runs.events", { runId, limit: 500, protocol }, { quiet: true });
    const events = result.events.filter(({ type }) => type === "agent.session.controlled");
    record(
      `what the run notes: ${step}`,
      events.map(({ payload }) => payload),
    );
  };
  const { runId } = await must("runs.admit", { workflowId: "wire-guided", vars: {}, idempotencyKey: "guided" });
  const first = await held(runId);
  const at = { runId, stepRunId: first.stepRunId };

  // By the operator's methods: who may look, who may speak, and to which session of which daemon.
  await as(carol, "operator.liveSession", { target, ...at });
  await as(viewer, "operator.liveSession", { target, ...at });
  await as(client, "operator.liveSession", { target, ...at });
  await as(carol, "operator.liveSession", { target, runId, stepRunId: "step_none" });
  await as(carol, "operator.liveSession", { target, ...at, runId: "run_none" });
  const elsewhere = { ...target, instanceId: "00000000-0000-4000-8000-000000000001" };
  await as(carol, "operator.liveSession", { target: elsewhere, ...at });
  const say = (who, params) => as(who, "operator.controlSession", { target, ...at, ...params });
  await say(viewer, { text: "May I?" });
  await say(client, { text: "May I?" });
  await say(carol, { target: elsewhere, text: "To another daemon." });
  await say(carol, { sessionId: "sess_none", text: "To another session." });
  await say(carol, { stepRunId: "step_none", text: "To another step." });
  await say(carol, {});
  await say(carol, { text: "Both.", control: { kind: "effort", effort: "high" } });
  for (const text of ["", "   ", "é".repeat(8_193)]) {
    const { error } = await as(carol, "operator.controlSession", { target, ...at, text }, { quiet: true });
    record(`a message of ${text.length} characters`, error);
  }
  for (const control of [
    { kind: "model", model: "sonnet" },
    { kind: "effort", effort: "high" },
    { kind: "stop-task", taskId: "none" },
    { kind: "permission-mode", mode: "default" },
    { kind: "mcp-reconnect", server: "none" },
    { kind: "mcp-enabled", server: "none", enabled: false },
    { kind: "steer", text: "Smuggled." },
  ])
    await say(carol, { control });
  await controlled("refused", runId);

  // By the coordinator: shown first, sent once, as the person who allows it.
  const { thread } = await must("coordinator.threads.open", { title: "Sessions" });
  const threadId = thread.id;
  let agent = agentOf(daemon, home, { threadId, as: carol.token });
  const tools = async (who, of) => {
    const { result } = await as(who, "coordinator.tools.list", { threadId: of }, { quiet: true });
    const names = ["get_agent_session", "message_agent", "set_session_control"];
    return result.tools.filter(({ name }) => names.includes(name));
  };
  record("the tools for a session", await tools(carol, threadId));
  const robins = (await daemon.must("coordinator.threads.open", {}, { as: reader.token })).thread.id;
  record("the tools for a session, of who may only read", await tools(reader, robins));
  const robin = agentOf(daemon, home, { threadId: robins, as: reader.token });
  await robin.use("get_agent_session", at);
  await robin.use("message_agent", { ...at, text: "May I?" });
  await agent.use("get_agent_session", at);
  await agent.use("message_agent", { ...at, text: "" });
  await agent.use("message_agent", { ...at, text: "Mind the *first* thing." });
  await controlled("nobody allowed it yet", runId);
  await agent.decide("deny", { note: "Say it in other words." });
  await controlled("denied", runId);
  await agent.use("message_agent", { ...at, text: "Mind the first thing." });
  const sent = await agent.decide("approve");
  await as(carol, "coordinator.actions.decide", { threadId, actionId: sent, decision: "deny" });
  await agent.use("message_agent", { ...at, text: "And the second." });
  await agent.decide("approve");
  await controlled("held for the next prompt", runId);
  await controlled("as an older client reads it", runId, 69);
  await heard(daemon, "before the next prompt");
  await agent.use("list_steps", { runId });
  await heard(daemon, "while they wait");

  // The next prompt carries both, and only then does the coordinator hear that they went.
  await answer(first, "deny");
  const second = await held(runId, first);
  await controlled("sent with the prompt", runId);
  await agent.use("list_steps", { runId });
  await heard(daemon, "the words went");
  await as(carol, "coordinator.actions.list", { threadId });

  // Nothing comes after this one, so its words are dropped. A turn that is stopped has not told of it.
  const next = { runId, stepRunId: second.stepRunId };
  await agent.use("message_agent", { ...at, text: "To a step that has ended." });
  await agent.decide("approve");
  await agent.use("message_agent", { ...next, text: "Too late for this step." });
  await agent.decide("approve");
  await answer(second, "allow");
  const third = await held(runId, second);
  await controlled("dropped with the step", runId);
  await heard(daemon, "a step has ended");
  const prompts = () =>
    readFileSync(join(home, "..", "heard"), "utf8")
      .split("\n")
      .filter((text) => text.includes('"type":"user"')).length;
  const before = existsSync(join(home, "..", "heard")) ? prompts() : 0;
  const turnId = await agent.say("Did the step get it?", "slow");
  for (const end = Date.now() + 60_000; Date.now() < end && prompts() === before;)
    await new Promise((resolve) => setTimeout(resolve, 100));
  await must("coordinator.cancelTurn", { threadId, turnId });
  await agent.ended();
  await heard(daemon, "a turn that was stopped");
  await agent.use("list_steps", { runId });
  await heard(daemon, "told again");
  await agent.use("list_steps", { runId });
  await heard(daemon, "told once");

  // So many and no more, whoever says it.
  const last = { runId, stepRunId: third.stepRunId };
  const { result: view } = await as(carol, "operator.liveSession", { target, ...last });
  for (let note = 1; note <= 11; note++) await say(carol, { ...last, text: `Note ${note}.` });
  await as(carol, "runs.controlSession", {
    ...last,
    sessionId: view.session?.sessionId ?? "none",
    control: { kind: "steer", text: "And another." },
  });
  await agent.use("message_agent", { ...last, text: "One more." });
  await agent.decide("approve");
  await answer(third, "allow");
  await daemon.until("runs.get", { runId }, ({ run }) => run.status === "succeeded");
  await controlled("the bound", runId);
  await say(carol, { ...last, text: "To a run that has ended." });
  await as(carol, "operator.liveSession", { target, ...last });
  await audit("messages");

  // A gate has no session, and says what does work instead.
  const gated = await must("runs.start", { workflowId: "wire-gate", vars: { topic: { slug: "gate", title: "Gate" } } });
  const gate = await held(gated.runId);
  const parked = { runId: gated.runId, stepRunId: gate.stepRunId };
  await as(carol, "operator.liveSession", { target, ...parked });
  await say(carol, { ...parked, text: "Hurry up." });
  await say(carol, { ...parked, control: { kind: "effort", effort: "high" } });
  await agent.use("get_agent_session", parked);
  await agent.use("message_agent", { ...parked, text: "Hurry up." });
  await agent.decide("approve");

  // An agent whose session has settings.
  const { runId: working } = await must("runs.admit", { workflowId: "wire-live", vars: {}, idempotencyKey: "live" });
  const own = { runId: working, stepRunId: "none" };
  for (const end = Date.now() + 60_000; Date.now() < end;) {
    const { result: seen } = await as(carol, "runs.get", { runId: working }, { quiet: true });
    own.stepRunId = seen?.steps.find(({ nodeId }) => nodeId === "work")?.id ?? "none";
    const { result } = await as(carol, "operator.liveSession", { target, ...own }, { quiet: true });
    if (result?.session?.diagnostics?.turnRunning) break;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  const { result: open } = await as(carol, "operator.liveSession", { target, ...own });
  for (const control of [
    { kind: "model", model: "sonnet" },
    { kind: "model", model: "none" },
    { kind: "effort", effort: "high" },
    { kind: "stop-task", taskId: "none" },
  ])
    await say(carol, { ...own, control });
  await agent.use("get_agent_session", own);
  const set = (control) =>
    agent.use("set_session_control", { ...own, sessionId: open?.session?.sessionId ?? "none", control });
  await set({ kind: "permission-mode", mode: "default" });
  await set({ kind: "model", model: "default" });
  await agent.decide("deny");
  await set({ kind: "model", model: "default" });
  await controlled("settings so far", working);
  await agent.decide("approve");
  await as(carol, "operator.liveSession", { target, ...own });
  await controlled("settings", working);

  // Allowed ahead of time, for this run alone.
  await agent.use("request_mandate", {
    summary: "Mind the settings.",
    tools: ["set_session_control"],
    runs: [working],
    maxActions: 2,
    expiresInMinutes: 5,
  });
  await agent.decide("approve");
  await set({ kind: "model", model: "sonnet" });
  await agent.use("set_session_control", { ...parked, control: { kind: "model", model: "sonnet" } });
  await as(carol, "coordinator.mandates.list", { threadId });
  await as(carol, "coordinator.actions.list", { threadId, status: ["proposed"] });
  writeFileSync(goOf(home), "");
  await daemon.until("runs.get", { runId: working }, ({ run }) => run.status === "succeeded");
  await controlled("all settings", working);
  await say(carol, { ...own, control: { kind: "model", model: "default" } });
  await audit("settings");
  // How long that agent took to be ready is in this daemon's log, so how it ends is not recorded.
  await gone(processId);

  // Where messages are denied, the coordinator has no tool for them; without the flag there are no such methods.
  const file = join(workspace, "orrery.config.yaml");
  const text = readFileSync(file, "utf8");
  writeFileSync(
    file,
    text.replace(
      /^coordinator:\n/m,
      "coordinator:\n  approvals: { read: allow, message: deny, mutate: ask, run: ask }\n",
    ),
  );
  daemon = await start();
  agent = agentOf(daemon, home, { threadId, as: carol.token });
  record("the tools for a session, where messages are denied", await tools(carol, threadId));
  await agent.use("message_agent", { ...parked, text: "Hurry up." });
  await agent.use("get_agent_session", parked);
  await daemon.stop();
  const without = (names) => names.split(",").filter((name) => !name.startsWith("coordinator"));
  const less = Object.fromEntries(Object.entries(env).map(([name, names]) => [name, without(names).join(",")]));
  daemon = await start({ env: less });
  const { methods } = await must("hello", HELLO);
  record(
    "the methods without the flag",
    methods.filter((method) => /[lL]iveSession|controlSession/.test(method)),
  );
  await as(carol, "operator.liveSession", { target, ...parked });
  await say(carol, { ...parked, text: "Hurry up." });
  // Nor does it take a word on whose coordinator asked for a run.
  const coordinator = { workspaceId: elsewhere.instanceId, threadId, actionId: "act_linked" };
  const command = { workflowId: "wire-gate", vars: { topic: { slug: "told", title: "Told" } } };
  await as(carol, "runs.admit", { ...command, coordinator, idempotencyKey: "told" });
  await as(carol, "runs.list", { limit: 1 });
  await daemon.stop();
}
