/**
 * A coordinator that watches runs on another daemon, which it reaches over SSH, while either of the two is replaced by
 * the other kind, or is away. A daemon looks at such runs as it starts, and then every half minute.
 */
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { connect, createServer } from "node:net";
import { userInfo } from "node:os";
import { join } from "node:path";
import { loopbackSshd } from "../../../../packages/testing/dist/two-daemons.js";
import { heard, person, prepareCoordinator, quiet, talk, withoutExtras } from "../coordinating.mjs";
import { CLI } from "../daemon.mjs";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";

export const about = "a coordinator's watches on another daemon that is replaced, away and back";
export const programs = ["/usr/sbin/sshd"];
export const env = everyFeature;

const HOLD = {
  id: "hold",
  name: "Hold",
  start: "start",
  nodes: {
    start: { type: "start" },
    ask: { type: "gate", question: "Ship it?", options: ["ship", "hold"] },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "ask" },
    { from: "ask", to: "done" },
  ],
};

const freePort = () =>
  new Promise((resolve, reject) => {
    const server = createServer().once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });

/** The network in front of a daemon: it passes on what comes to the port `from`, until it is `down`. */
function passage(from, to) {
  const sockets = new Set();
  const server = createServer((client) => {
    const daemon = connect(to, "127.0.0.1");
    const end = () => [client, daemon].forEach((socket) => socket.destroy());
    for (const socket of [client, daemon]) sockets.add(socket.on("error", end).on("close", end));
    client.pipe(daemon).pipe(client);
  });
  return {
    up: () => new Promise((resolve) => server.listen(from, "127.0.0.1", resolve)),
    down: () =>
      new Promise((resolve) => {
        server.close(resolve);
        for (const socket of sockets) socket.destroy();
        sockets.clear();
      }),
  };
}

/** Both plays are given the same server and ports, which the configuration names. */
let network;
const placeOf = (home) => ({ workspace: join(home, "box", "workspace"), home: join(home, "box", "home") });

export async function prepare(workspace, home) {
  needsPosix("it needs an sshd and shell scripts behind it");
  const box = placeOf(home);
  for (const dir of [box.workspace, box.home]) mkdirSync(dir, { recursive: true });
  // The server runs what a client asked for, as a login shell does.
  const shell = join(home, "box", "shell");
  writeFileSync(shell, '#!/bin/sh\n[ -n "$SSH_ORIGINAL_COMMAND" ] || exit 0\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"\n', { mode: 0o755 }); // prettier-ignore
  if (!network) {
    const [port, boxPort] = [await freePort(), await freePort()];
    network = { plays: 0, port, boxPort, sshd: await loopbackSshd({ forcedCommand: shell }) };
  }
  writeFileSync(join(box.workspace, "hold.yaml"), JSON.stringify(HOLD));
  const config = join(box.workspace, "orrery.config.yaml");
  writeFileSync(config, JSON.stringify({ version: 1, workflows: ["hold.yaml"], templates: [] }));
  const serverCommand = join(home, "box", "orrery");
  const settings = Object.entries({ ...env, HOME: box.home }).map(([name, value]) => `${name}='${value}'`);
  writeFileSync(serverCommand, `#!/bin/sh\n${settings.join(" ")} exec '${process.execPath}' '${CLI}' "$@"\n`, { mode: 0o755 }); // prettier-ignore

  prepareCoordinator(workspace, home, { linkedDaemons: ["box"] });
  const { sshd, port } = network;
  const remote = {
    id: "box",
    name: "Build box",
    destination: `${userInfo().username}@127.0.0.1`,
    sshPort: sshd.port,
    identityFile: sshd.identity,
    remotePort: port,
    serverCommand,
    serverConfig: config,
  };
  const own = join(workspace, "orrery.config.yaml");
  writeFileSync(own, readFileSync(own, "utf8").replace(/^remotes: \[\]$/m, `remotes: ${JSON.stringify([remote])}`));
}

/** One watch on the box, as its thread shows it. */
const watching = (runId) => (thread) => (thread.watches ?? []).find((watch) => watch.runId === runId);

async function play(opened, way) {
  const { home, cli, transcript, record } = opened;
  // The link is the workspace's own person's, whose credential for this has to last longer than one daemon.
  const startHub = await person(opened, "local-owner");
  const beside = opened.beside(placeOf(home));
  const startBox = (by) => beside.start({ by, args: ["--port", `${network.boxPort}`] });

  await way.up();
  let box = await startBox("node");
  let hub = await startHub();
  await cli(["remote", "enroll", "box", "--coordinator", "--host-key", network.sshd.hostKeyFingerprint, "--json"]);
  const open = async (title) => {
    const { thread } = await hub.must("coordinator.threads.open", { title });
    return { threadId: thread.id, ...talk({ daemon: () => hub, home, threadId: thread.id, transcript }) };
  };
  let thread = await open("Two machines");
  const begin = async () => {
    const { runId } = await box.must("runs.start", { workflowId: "hold", vars: {} });
    await box.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return runId;
  };
  const use = (tool, args) => thread.use(tool, args);
  const watch = (runId) => use("watch_run", { daemon: "box", runId, until: ["finished"] });
  /** A hub looks at the runs that are watched as it starts. */
  const replaceHub = async (signal, by) => {
    await hub.stop(signal);
    thread.script("hello");
    hub = await startHub({ by });
  };
  const over = (runId) => thread.settled((now) => quiet(now) && watching(runId)(now.thread)?.state !== "armed");

  await use("list_daemons");
  await use("list_runs", { daemon: "box" });
  await thread.decide("approve");
  const first = await begin();
  await use("list_runs", { daemon: "box" });
  await use("list_runs", { daemon: "all" });
  const second = await begin();
  await use("cancel_run", { daemon: "box", runId: first });
  for (const runId of [first, second]) await watch(runId);
  await box.must("runs.cancel", { runId: first });
  await replaceHub("SIGKILL");
  await over(first);
  await use("get_events", { daemon: "box", runId: first });

  // The box is away, and a run ends meanwhile.
  await way.down();
  await replaceHub("SIGTERM", "node");
  await thread.settled((now) => quiet(now) && watching(second)(now.thread)?.link !== undefined);
  await use("list_runs", { daemon: "box" });
  await use("list_daemons");
  await box.must("runs.cancel", { runId: second });
  await way.up();
  await replaceHub("SIGKILL");
  await over(second);
  const third = await begin();
  await watch(third);
  await use("list_daemons");

  // The box serves anew, as another kind of daemon: no longer the one that this conversation may use, but a new one asks.
  await box.stop();
  box = await startBox();
  await replaceHub("SIGTERM", "node");
  await over(third);
  await use("list_runs", { daemon: "box" });
  const before = thread;
  thread = await open("Two machines again");
  await use("list_approvals", { daemon: "box" });
  await thread.decide("approve");
  const fourth = await begin();
  await watch(fourth);
  await box.must("runs.cancel", { runId: fourth });
  await replaceHub("SIGTERM", "node");
  await over(fourth);
  const fifth = await begin();
  await watch(fifth);

  // The link ends while a watch goes on.
  await cli(["remote", "unenroll", "box", "--coordinator", "--json"]);
  await replaceHub("SIGKILL");
  await over(fifth);
  await use("list_runs", { daemon: "box" });
  await use("list_daemons");
  for (const { threadId } of [before, thread]) {
    await hub.must("coordinator.threads.close", { threadId, reason: "done" });
    withoutExtras(transcript.at(-1).value.body.result);
  }
  record("what the agent was told", heard(home));
  await hub.stop();
  await box.stop();
}

export async function session(opened) {
  const way = passage(network.port, network.boxPort);
  let over = false;
  try {
    await play(opened, way);
    over = true;
  } finally {
    await way.down();
    if (++network.plays === 2 || !over) await network.sshd.close();
  }
}
