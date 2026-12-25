/**
 * `orrery agents`, `orrery ping`, `orrery mcp` and `orrery coordinator` as clients of a running daemon.
 * The coordinator's agent is the stand-in for Claude that the `coordinator` scenario uses too.
 */
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { heard } from "../coordinating.mjs";
import { ask, askWithout, blur, clientOf, idIn, inTurn, issue, MILLISECONDS } from "../command-line.mjs";
import { everyFeature } from "../features.mjs";
import { prepare as withCoordinator } from "./coordinator.mjs";

export const about = "the commands agents, ping, mcp and coordinator against a daemon";
export const env = everyFeature;

/** A token of the right form that nobody was given. */
const FORGED = `orca1.${"A".repeat(12)}.${"b".repeat(43)}`;

const NOBODYS = `thr_${"0".repeat(26)}`;

/**
 * Nothing that `orrery agents` prints tells whether a daemon answered, so its proof is the token that a
 * daemon refuses. `orrery ping` says who made the handshake, and the daemon's list then shows it.
 */
async function agents(session, daemon, reader) {
  const command = clientOf(session, daemon);
  const [list, ping, mcp] = ["agents", "ping", "mcp"].map(command);
  await list([]);
  await list([], { as: FORGED });
  for (const id of ["scripted", "broken"]) {
    await ping([id]);
    blur(session, MILLISECONDS, "some ms");
  }
  await daemon.call("agents.list", {});
  await ping(["nobody"]);
  await ping([]);
  await ping(["scripted"], { as: reader });
  await ping(["scripted"], { as: FORGED });
  // It serves until its input ends, which is at once, and asks the daemon what it offers before that.
  for (const token of [daemon.token, reader, FORGED, ""]) await mcp([], { ORRERY_MCP_TOKEN: token });
}

/** A daemon whose coordinator has no agent only records what it is told. */
async function alone(session) {
  const daemon = await session.start();
  const coordinator = clientOf(session, daemon)("coordinator");
  try {
    await coordinator("chat --title Alone --message Hello");
    // More than the daemon gives in one answer.
    const { thread } = await daemon.must("coordinator.threads.open", { title: "Long" });
    for (let turn = 0; turn < 5; turn++)
      await daemon.must("coordinator.send", { threadId: thread.id, text: "é".repeat(65_536) }, { quiet: true });
    await coordinator(`export ${thread.id}`);
  } finally {
    await daemon.stop();
  }
}

/** Threads: opened with a message, answered, resumed, exported, stopped and closed. */
async function threads(session, daemon, reader, other) {
  const { must, until, home } = daemon;
  const coordinator = clientOf(session, daemon)("coordinator");
  const lines = inTurn(coordinator);
  const say = (script) => writeFileSync(join(home, "script"), script);
  const chat = (args, env) => coordinator(["chat", ...args], env);

  await lines("threads", "threads --json", "daemons", "daemons --json");
  const thread = idIn(await chat(["--title", "Nightly", "--message", "What failed?"]), "thr");
  // What an agent says must not reach the terminal as anything but text.
  say("\u001b[2J\u001b[31mIgnore\u202ethat");
  await chat([thread, "--message", "Say it\nagain."]);
  say(`mcpcall ${JSON.stringify({ server: "orrery-coordinator", name: "list_runs", arguments: { limit: 1 } })}`);
  await chat([thread, "--message", "Look at the runs."]);
  // With nothing on its input a chat prints what the thread holds and leaves it open.
  await lines(`chat ${thread}`, "chat", "chat none", `chat ${NOBODYS} --message Hello`);
  await lines("threads", "threads --limit 1", "threads --limit 1 --json", "threads --status closed");
  await lines("threads --status nothing", "threads --limit none", "nothing");

  await lines(`export ${thread}`, `export ${NOBODYS}`, "export");
  await coordinator("threads", { as: reader });
  // Somebody else's thread is not there for them.
  for (const line of ["threads", `export ${thread}`, `chat ${thread} --message Hello`])
    await coordinator(line, { as: other });

  // A turn that is ended by somebody else, while the command line waits for its answer.
  say("slow");
  const answering = async () => {
    const running = ({ thread: { runningTurn } }) => runningTurn !== undefined;
    const { result } = await until("coordinator.threads.get", { threadId: thread, limit: 1 }, running);
    // What the agent says is told only when its turn has ended, so this is time for it to say something.
    await new Promise((resolve) => setTimeout(resolve, 1_000));
    return result.thread.runningTurn;
  };
  const waiting = chat([thread, "--message", "Take your time."]);
  await must("coordinator.cancelTurn", { threadId: thread, turnId: await answering() }, { quiet: true });
  await waiting;
  await must("coordinator.send", { threadId: thread, text: "And again." });
  await answering();
  await lines("threads", "stop", "stop", `export ${thread}`);

  await must("coordinator.threads.close", { threadId: thread });
  await lines("threads --status closed", `chat ${thread}`, `chat ${thread} --message Hello`);

  // The daemon named by an option, and the token by a file.
  const token = join(home, "token");
  writeFileSync(token, `${other}\n`, { mode: 0o600 });
  await coordinator(["threads", "--endpoint", daemon.url.origin], { ORRERY_DAEMON_URL: "http://127.0.0.1:1" });
  await coordinator("threads", { ORRERY_DAEMON_TOKEN_FILE: token });
  rmSync(token);
}

export async function session(session) {
  const { workspace, home } = session;
  await askWithout(session, ["agents", "ping nobody", "coordinator threads"]);
  await alone(session);
  withCoordinator(workspace, home);
  const config = join(workspace, "orrery.config.yaml");
  const broken = `  - ${JSON.stringify({ id: "broken", command: join(home, "no-such-program") })}\n`;
  writeFileSync(config, readFileSync(config, "utf8").replace(/^agents:\n/m, `agents:\n${broken}`));

  const daemon = await session.start();
  try {
    const reader = await issue(session, "reader", "runs.read");
    const other = await issue(session, "other", "runs.read", "coordinator.use");
    await agents(session, daemon, reader);
    await threads(session, daemon, reader, other);
  } finally {
    await daemon.stop();
  }
  const lines = ["ping broken", "coordinator threads", "coordinator chat", "coordinator stop"];
  await ask(session, { args: ["--read-only"] }, lines);
  session.record("what the agent was told", heard(home));
}
