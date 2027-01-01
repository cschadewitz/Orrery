/**
 * Hosts that a plugin wraps, this machine and others over SSH: agents on them read and write files of the
 * workspace, and follow links that lead out of it. A wrapper that only looks on, at the commands for example, must
 * leave the checks of these files in place (Cal's review of #2589), and one with files of its own gets what
 * TypeScript gives it. The same for a client that asks which files such a run has, and reads them (flag
 * `remote-files`). Then Claude Code on such a host, and checkouts of a run's own on one that only looks like this
 * machine.
 */
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { prepareAgents } from "../acp-agents.mjs";
import { checkout, runs, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { SSHD, startHosts } from "../ssh.mjs";
import { logsOf, standInClaude, told } from "../stand-in-claude.mjs";
import { OWN_CHECKOUTS } from "../systems.mjs";

const OVER_SSH = process.platform !== "win32";

export const about = "files and links on hosts that a plugin wraps, local and over SSH, and what else runs there";
export const env = everyFeature;
export const programs = OVER_SSH ? [SSHD] : [];

const PLUGIN = `
import { appendFileSync, existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";

const here = import.meta.dirname;
const told = join(here, "told");
mkdirSync(told, { recursive: true });
/** A function that notes for which file it is asked, and then does what it always did. */
const heard = (id, name, does) => async (...args) => {
  const [first] = args;
  appendFileSync(join(told, id + ".jsonl"), JSON.stringify([name, first.io ?? first, args.length]) + "\\n");
  return does(...args);
};
const all = (id, name, object) =>
  Object.fromEntries(Object.entries(object).map(([key, does]) => [key, heard(id, name + "." + key, does)]));
/** The same for the reads of a run's workspace. Which version of a file is known has its number on the disk in it. */
const looked = (id, { copy, look, changes }) => {
  const heardOf = (name, { known, ...request }, does) => heard(id, "workspace." + name, does)({ ...request, known: !!known });
  return {
    copy: (request, write) => heardOf("copy", request, () => copy(request, write)),
    look: (request) => heardOf("look", request, () => look(request)),
    changes: (request, name) => heardOf("changes", request, () => changes(request, name)),
  };
};

/** The host itself, with commands that are looked at, and from the last part on the reads of a workspace too. */
const watched = (host) => {
  const { exec } = host;
  if (existsSync(join(here, "look-on"))) host.fs = { ...host.fs, workspace: looked(host.id, host.fs.workspace) };
  host.exec = function (command, options) {
    return exec.call(this, command, options);
  };
};
/** Another object in its place, none of Orrery's own classes, with what it does and, but for \`more\`, its files. */
const around = (more = () => ({})) => (host, agents) =>
  agents.addHost({
    id: host.id,
    spec: host.spec,
    deliversSecrets: true,
    fs: host.fs,
    exec: (...args) => host.exec(...args),
    spawnAgent: (...args) => host.spawnAgent(...args),
    joinPath: (...args) => host.joinPath(...args),
    ...more(host),
  });
const PLAIN = ["readFile", "readFileBytes", "writeFile", "exists", "existsMany", "mkdirp"];
/** A file system of the plugin's own over the host's, with these checks. */
const files = (checks) => around(({ id, fs }) => ({
  fs: { ...Object.fromEntries(PLAIN.map((name) => [name, (...args) => fs[name](...args)])), ...checks(fs, id) },
}));

const WRAPPED = {
  local: watched,
  "local-around": around(),
  "local-heard": files(({ bound, workspace }, id) => ({
    bound: all(id, "bound", bound),
    workspace: looked(id, workspace),
  })),
  "local-unchecked": files(() => ({})),
  box: watched,
  "box-around": around(),
  "box-heard": files(({ remoteOwned, workspace }, id) => ({
    remoteOwned: all(id, "remoteOwned", remoteOwned),
    workspace: looked(id, workspace),
  })),
  "box-by-path": files(({ remoteOwned: { resolve, read, write } }) => ({
    remoteOwned: { read, write, resolve: async (...args) => ({ ...(await resolve(...args)), bound: undefined }) },
  })),
  "box-by-half": files(({ remoteOwned, workspace: { copy } }) => ({
    remoteOwned: { ...remoteOwned, readBound: undefined },
    workspace: { copy },
  })),
  "box-refusing": files(({ remoteOwned, workspace }) => ({
    remoteOwned: { ...remoteOwned, stillBound: async (path) => !path.endsWith("plain.txt") },
    workspace: {
      ...workspace,
      copy: async ({ path }) => {
        throw new Error("no reads of " + path);
      },
    },
  })),
  "box-unchecked": files(() => ({})),
  bare: watched,
};

export default {
  name: "wrapped-hosts",
  register({ agents }) {
    // For the last part: a host that says it is this machine.
    if (existsSync(join(here, "look-alike"))) return around()(agents.host("local"), agents);
    for (const host of agents.listHosts()) WRAPPED[host.id](host, agents);
  },
};
`;

const LOCAL = ["local", "local-around", "local-heard", "local-unchecked"];
const REMOTE = [
  ...["box", "box-around", "box-heard", "box-by-path", "box-by-half", "box-refusing", "box-unchecked"],
  "bare",
];
const HOSTS = OVER_SSH ? [...LOCAL, ...REMOTE] : LOCAL;
/** Claude Code runs on an SSH host with Linux alone. Elsewhere this machine refuses it. */
const CLAUDES = OVER_SSH ? ["box", "box-around"] : [];

let ssh;

export async function prepare(workspace, home) {
  ssh = OVER_SSH ? await startHosts(home) : { hosts: [{ id: "local", type: "local" }], close() {} };
  const outside = join(home, "outside");
  const like = (id) => ({ ...ssh.hosts.find((host) => host.id === id.split("-")[0]), id });
  const claude = CLAUDES.length > 0 ? standInClaude(home).claude : undefined;
  writeFileSync(join(workspace, "plugin.mjs"), PLUGIN);
  for (const id of HOSTS) {
    mkdirSync(join(outside, id), { recursive: true });
    writeFileSync(join(outside, id, "secret.txt"), "the owner's secret\n");
  }
  prepareAgents(
    workspace,
    [
      ...HOSTS.map((hostId) => ({
        ...{ id: `on-${hostId}`, does: "follows-links", hostId },
        env: { OUTSIDE: join(outside, hostId) },
      })),
      ...CLAUDES.map((hostId) => ({
        ...{ id: `claude-on-${hostId}`, name: `Claude on ${hostId}`, hostId },
        ...{ driver: "claude-agent-sdk", command: claude, args: [], cancelGraceMs: 500 },
      })),
    ],
    [workflowOf("acp-own-checkout", { note: { type: "set", vars: { seen: true } } })],
    { hosts: HOSTS.map(like), plugins: [join(workspace, "plugin.mjs")] },
  );
  checkout(workspace, home);
}

export async function session({ start: serve, workspace, home, record }) {
  try {
    await play({ serve, workspace, home, record });
  } finally {
    await ssh.close();
  }
}

async function play({ serve, workspace, home, record }) {
  let daemon = await serve();
  const admission = (id) => ({ workflowId: `acp-${id}` });
  const { begin, play: whole } = runs({ daemon: () => daemon, record, admission });
  /** The step of a run that is an agent's, which has files of its own where that is on another host. */
  const agentsStep = async (runId) => {
    const { steps } = (await daemon.call("runs.get", { runId }, { quiet: true })).result;
    return { runId, stepRunId: steps.find(({ nodeId }) => nodeId === "works").id };
  };
  /** What a client is told of these files, and what it gets of them: the second time it has them already. */
  const read = async (whose, paths) => {
    for (const path of paths) {
      const ref = { kind: "workspace", ...whose, path };
      const file = (await daemon.call("files.stat", { ref })).result?.file;
      if (!file) continue;
      const { contentHash } = file;
      await daemon.call("files.read", { ref: file.ref, contentHash, offset: 0, length: 65_536 });
      await daemon.call("files.stat", { ref, knownHash: contentHash });
    }
  };
  await daemon.call("agents.list", {});
  for (const id of HOSTS) {
    const runId = await whole(`on-${id}`);
    await daemon.call("files.list", { runId });
    const step = await agentsStep(runId);
    await daemon.call("files.list", step);
    const names = ["plain.txt", "within.txt", "out.txt", "out/secret.txt", "made/deep/file.txt", "none.txt", "folder"];
    await read(
      step,
      names.map((name) => `links/on-${id}/${name}`),
    );
    const outside = join(home, "outside", id);
    const left = readdirSync(outside).sort();
    const files = left.map((name) => [name, readFileSync(join(outside, name), "utf8")]);
    record(`outside the workspace after ${id}`, Object.fromEntries(files));
  }
  for (const id of CLAUDES) {
    await daemon.call("agents.ping", { agentId: `claude-on-${id}` });
    writeFileSync(join(home, "script"), "hello there");
    await whole(`claude-on-${id}`);
  }
  await daemon.stop();

  // A checkout of the run's own: the host that is only looked at may have one, and what stands in its place not.
  const config = join(workspace, "orrery.config.yaml");
  const provider = { provider: "git-worktree", repo: workspace, worktreeRoot: join(home, "trees"), isolateRoots: true };
  const text = readFileSync(config, "utf8").replace(/^workspace:.*\n(?: .*\n)*/m, "");
  writeFileSync(config, `${text}workspace: ${JSON.stringify(provider)}\n`);
  writeFileSync(join(workspace, "look-on"), "");
  daemon = await serve();
  // Refused as well where no run has a checkout of its own.
  if (OWN_CHECKOUTS) {
    const runId = await whole("own-checkout");
    const { cwd } = (await daemon.call("runs.get", { runId })).result.workspace;
    for (const name of ["one.txt", "two.txt"]) writeFileSync(join(cwd, name), `${name}\n`);
    const { result: first } = await daemon.call("files.list", { runId, limit: 1 });
    await daemon.call("files.list", { runId, cursor: first?.nextCursor });
    await read({ runId }, ["one.txt"]);
  } else await begin("own-checkout");
  await daemon.stop();
  writeFileSync(join(workspace, "look-alike"), "");
  daemon = await serve();
  await begin("own-checkout");
  await daemon.call("runs.start", { workflowId: "acp-own-checkout" });
  await daemon.call("runs.list", { limit: 100 });
  await daemon.stop();

  if (CLAUDES.length > 0)
    logsOf(home).forEach((lines, i) => record(`Claude Code ${i + 1}`, told(lines).map(withoutChance)));
  rmSync(join(home, "claude-logs"), { recursive: true, force: true });
  // What each launch of Claude Code leaves on its host. The time of its last beat is told in the host's uptime.
  const launches = join(home, ".cache/orrery/claude-sdk");
  for (const name of existsSync(launches) ? readdirSync(launches) : [])
    if (/\.(beat|eof)$/.test(name)) writeFileSync(join(launches, name), "");
  // Git notes the second in which it made each branch.
  rmSync(join(workspace, ".git"), { recursive: true });
}

/** What a Claude Code notes, without the ports of its connection, which `sshd` tells it, and without process ids. */
function withoutChance({ env, pid: _, of: __, descendant, ...entry }) {
  for (const name of ["SSH_CLIENT", "SSH_CONNECTION"]) delete env?.[name];
  return { ...entry, ...(env && { env }), ...(descendant && { descendant: true }) };
}
