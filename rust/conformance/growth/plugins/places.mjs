/**
 * A plugin that puts its own in place of the daemon's host for agents, the places where runs work, and the
 * person who answers. It keeps nothing of what it is given.
 */
import { spawn } from "node:child_process";
import { access, mkdir, readFile, writeFile } from "node:fs/promises";
import { posix } from "node:path";
import { createInterface } from "node:readline";

/** This machine, as a host of the plugin's: all that an agent says and is told goes through the plugin. */
const box = {
  id: "box",
  spec: { id: "box", type: "local" },
  fs: {
    readFile: (path) => readFile(path, "utf8"),
    readFileBytes: (path) => readFile(path),
    writeFile,
    exists: (path) =>
      access(path).then(
        () => true,
        () => false,
      ),
    existsMany: (paths) => Promise.all(paths.map(box.fs.exists)),
    mkdirp: async (path) => void (await mkdir(path, { recursive: true })),
  },
  joinPath: posix.join,
  exec: async () => ({ code: 1, stdout: "", stderr: "there is nothing to run here" }),
  async spawnAgent({ command, args }, { cwd, env }) {
    const agent = spawn(command, args, { cwd, env: { ...process.env, ...env }, stdio: ["pipe", "pipe", "ignore"] });
    agent.stdin.on("error", () => undefined);
    let open = true;
    const readable = new ReadableStream({
      start(control) {
        const lines = createInterface({ input: agent.stdout });
        lines.on("line", (line) => open && line && control.enqueue(JSON.parse(line)));
        lines.once("close", () => open && control.close());
      },
      cancel: () => void (open = false),
    });
    const write = (message) => void agent.stdin.write(`${JSON.stringify(message)}\n`);
    return {
      pid: agent.pid,
      exited: new Promise((resolve) => agent.once("close", (code, signal) => resolve({ code, signal }))),
      stream: { readable, writable: new WritableStream({ write }) },
      stderrTail: () => "",
      kill: (signal) => void agent.kill(signal),
    };
  },
};

const places = {
  name: "theirs",
  provision: async () => ({ hostId: "box", cwd: import.meta.dirname, provider: "theirs" }),
  checkRef: async () => "0".repeat(40),
  validate: async () => undefined,
};
/** One question it answers, the other it is asked until the run is cancelled. */
const people = {
  ask: ({ question, signal }) =>
    question === "Yes?"
      ? Promise.resolve("approve")
      : new Promise((_, refuse) => signal.addEventListener("abort", () => refuse(signal.reason))),
};

export default {
  name: "places",
  register(api) {
    api.agents.addHost(box);
    const scripted = api.agents.listAgents().find(({ id }) => id === "scripted");
    api.agents.addAgent({ ...scripted, id: "boxed", name: "In a box", roles: [], hostId: "box" });
    api.setWorkspaceProvider(places);
    api.setHumanInput(people);
  },
};
