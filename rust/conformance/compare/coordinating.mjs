/**
 * A coordinator whose agent is the stand-in for Claude that the TypeScript suites use, told before each turn which
 * tool to call.
 */
import { appendFileSync, existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { prepare as gated } from "./scenarios/work.mjs";
import { writeClaude } from "./stand-in-claude.mjs";

/**
 * `more` are further settings of the coordinator. Its agent keeps a log, `log`, of all that the daemon starts it
 * with and tells it, and runs `lines` first.
 */
export function prepareCoordinator(workspace, home, more = {}, { log = join(home, "heard"), lines } = {}) {
  gated(workspace);
  const [claude, script] = [join(home, "claude"), join(home, "script")];
  writeFileSync(script, "hello");
  writeClaude(claude, { STAND_IN_LOG: log, STAND_IN_SCRIPT_FILE: script }, lines);
  const agent = `  - id: standin\n    type: acp\n    driver: claude-agent-sdk\n    command: ${claude}\n`;
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace(/^agents:\n/m, `agents:\n${agent}`));
  appendFileSync(config, `\ncoordinator: ${JSON.stringify({ agent: "standin", ...more })}\n`);
}

/** Change settings of the coordinator that `prepareCoordinator` gave this workspace. */
export function coordinatorWith(workspace, more) {
  const config = join(workspace, "orrery.config.yaml");
  const changed = (_, own) => `coordinator: ${JSON.stringify({ ...JSON.parse(own), ...more })}`;
  writeFileSync(config, readFileSync(config, "utf8").replace(/^coordinator: (.*)$/m, changed));
}

/** The words of a call to a tool of the coordinator, as the stand-in takes them. */
export const calls = (tool, args = {}) =>
  `mcpcall ${JSON.stringify({ server: "orrery-coordinator", name: tool, arguments: args })}`;

/** No turn runs, and none is about to for a watch that fired. */
export const quiet = ({ thread: { runningTurn, watches = [] } }) =>
  runningTurn === undefined && watches.every(({ fires }) => fires.every(({ state }) => state !== "waiting"));
const open = ({ status }) => ["proposed", "approved", "executing"].includes(status);

/** Which fires a turn answers, and which approval covers a call: only the TypeScript says so (rust/DIFFERENCES.md). */
export function withoutExtras({ thread }) {
  for (const turn of thread.turns) delete turn.fires;
  for (const { result } of thread.toolCalls) delete result?.coveredBy;
}

/** The threads of what `say` said too early, once for each time: how often that is, is a matter of speed. */
export const saidTooEarly = [];

/**
 * Says `text` in a thread whose last turn has ended, and records the answer. The end can be read a moment before the
 * daemon, either one, lets go of that turn, and until then it takes no other.
 */
export async function say(daemon, threadId, text, options) {
  const params = { threadId, text };
  for (const end = Date.now() + 5_000; ;) {
    const answer = await daemon.call("coordinator.send", params, { ...options, quiet: true });
    if (answer.error?.details?.reason === "turn-running" && Date.now() < end) {
      saidTooEarly.push(threadId);
      await new Promise((next) => setTimeout(next, 20));
      continue;
    }
    daemon.record(`coordinator.send ${JSON.stringify(params)}`, answer);
    if (!answer.ok) throw new Error(`nothing can be said in the thread: ${JSON.stringify(answer.error)}`);
    return answer.result;
  }
}

/** What a scenario does with the thread `threadId` of `daemon()`. */
export function talk({ daemon, home, threadId, transcript }) {
  let after = -1;
  const script = (text) => writeFileSync(join(home, "script"), text);
  /** The thread from where it was read last, once `done` says so. */
  const settled = async (done = quiet) => {
    const { result } = await daemon().until("coordinator.threads.get", { threadId, afterSeq: after }, done);
    withoutExtras(transcript.at(-1).value.result);
    after = result.thread.lastSeq ?? after;
    return result.thread;
  };
  /** One turn that plays `text`. */
  const play = async (text, said = text) => {
    script(text);
    await say(daemon(), threadId, said);
    return settled();
  };
  return {
    script,
    settled,
    play,
    /** One turn, in which the agent calls `tool`. What the tool answered it is what it then says. */
    use: (tool, args) => play(calls(tool, args), `Use ${tool}.`),
    /** The one action that waits for a person, decided, and what the thread says then. Another's digest approves nothing. */
    async decide(decision) {
      const { actions } = await daemon().must("coordinator.actions.list", { threadId, status: ["proposed"] });
      const [{ id: actionId, argsDigest }] = actions;
      const other = { decision: "approve", argsDigest: `sha256:${"0".repeat(64)}` };
      await daemon().call("coordinator.actions.decide", { threadId, actionId, ...other });
      const own = decision === "approve" ? { argsDigest } : {};
      await daemon().call("coordinator.actions.decide", { threadId, actionId, decision, ...own });
      await daemon().until("coordinator.actions.list", { threadId }, ({ actions: all }) => !all.some(open));
      return settled();
    },
  };
}

/**
 * What the agent was told since this was asked last: how many sessions began, and every prompt, in the order of the
 * number that `numbered` finds in it where several threads speak at once.
 */
export function heard(home, numbered) {
  const log = join(home, "heard");
  if (!existsSync(log)) return { sessions: 0, prompts: [] };
  const lines = readFileSync(log, "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line));
  rmSync(log);
  const prompts = lines.filter(({ in: said }) => said?.type === "user").map(({ in: said }) => said.message.content);
  const number = (prompt) => Number(numbered.exec(JSON.stringify(prompt))?.[1] ?? -1);
  if (numbered) prompts.sort((a, b) => number(a) - number(b));
  return { sessions: lines.filter(({ argv }) => argv && !argv.includes("--version")).length, prompts };
}

const AT_WORK = ["blocked", "queued", "running"];
/** The runs, once each has ended or waits for somebody. */
export const still = (daemon) =>
  daemon.until("runs.list", {}, ({ runs }) => runs.every(({ status }) => !AT_WORK.includes(status)));

/**
 * A person who starts daemons and speaks to them with a credential of their own. What a watch may tell ends with the
 * credential it was set with, and that of the workspace ends with each daemon.
 */
export async function person({ cli, start }, name = "person") {
  const { token } = JSON.parse(await cli(["auth", "issue", name, "--preset", "owner", "--json"]));
  return async (options) => {
    const daemon = await start(options);
    daemon.speakAs(token);
    return daemon;
  };
}

/** What starts the workflow `compare` through the agent, about a topic of this name. */
export async function starts({ must }, slug) {
  const { identity } = await must("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const target = { workspaceId: identity.workspaceId, instanceId: identity.instanceId };
  const what = { workflowId: "compare", vars: { topic: { slug, title: slug } } };
  const checked = await must("operator.preflight", { target, purpose: "workflow", ...what });
  const { workflowVersion, expectedWorkflowRevision, expectedConfigGeneration } = checked;
  return { command: { ...what, workflowVersion, expectedWorkflowRevision, expectedConfigGeneration } };
}
