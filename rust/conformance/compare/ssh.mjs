/**
 * Machines that a daemon reaches over SSH. All of them are this one: a scenario has an `sshd` of its own on
 * loopback, and the real `ssh` signs in there. Both ends of a connection can then be killed or stopped.
 */
import { execFileSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { delimiter, join } from "node:path";
import { loopbackSshd } from "../../../packages/testing/dist/two-daemons.js";
import { wait } from "./agents.mjs";

export const SSHD = "/usr/sbin/sshd";

/** The programs that a host with little on it still has. */
const FEW = ["bash", "cat", "env", "git", "mkdir"];

/** `path` as one word of a shell. The usual ones stay as they are. */
const word = (path) => (/^[\w/.:-]+$/.test(path) ? path : `'${path.replaceAll("'", "'\\''")}'`);

/** Where `name` is on this machine. */
const which = (name) => {
  const found = process.env.PATH.split(delimiter).map((dir) => join(dir, name));
  return found.find((file) => existsSync(file));
};

/**
 * Starts the servers and resolves with the hosts for a configuration, and `close`:
 * `box` has files over SFTP and every program, `bare` has no SFTP and few programs, and nothing answers at `gone`.
 * `quiet` is `box` without what `ssh` prints as a connection breaks: whether a daemon has read that by the time it
 * notices the end is a matter of speed.
 *
 * What is new in each play, a port and a key, is in files that `close` takes away. The configuration only names a
 * program that runs `ssh` with them.
 */
export async function startHosts(home) {
  const servers = [];
  const sshTo = async (name, options) => {
    const server = await loopbackSshd({ commands: true, ...options });
    servers.push(server);
    const program = join(home, `ssh-${name}`);
    copyFileSync(server.sshArgs[1], `${program}.config`);
    writeFileSync(program, '#!/bin/sh\nexec ssh -F "$0.config" "$@"\n');
    chmodSync(program, 0o755);
    return program;
  };
  const [box, bare, quiet] = [await sshTo("box", { sftp: true }), await sshTo("bare", {}), join(home, "ssh-quiet")];
  writeFileSync(quiet, `#!/bin/sh\nexec ${word(box)} "$@" 2>/dev/null\n`, { mode: 0o755 });
  const few = join(home, "few-programs");
  mkdirSync(few);
  for (const name of FEW) symlinkSync(which(name), join(few, name));
  const host = (id, sshBinary, more = {}) => ({ id, type: "ssh", host: "127.0.0.1", sshBinary, ...more });
  return {
    hosts: [
      { id: "local", type: "local" },
      host("box", box, { remoteShell: `env HOME=${word(home)} bash -lc` }),
      host("quiet", quiet, { remoteShell: `env HOME=${word(home)} bash -lc` }),
      host("bare", bare, { remoteShell: `env -i HOME=${word(home)} PATH=${word(few)} bash -c`, workspaceRoot: home }),
      host("gone", box, { port: 1 }),
    ],
    async close() {
      for (const server of servers) await server.close();
      for (const program of [box, bare]) rmSync(`${program}.config`, { force: true });
    },
  };
}

/** The processes of this machine that are told `text`, as `{ pid, parent, args }`. */
export function processes(text) {
  // Without /proc there is `ps`, which does not say where an argument ends. None of ours has a space in it.
  if (process.platform !== "linux")
    return execFileSync("ps", ["-axww", "-o", "pid=,ppid=,args="], { encoding: "utf8" })
      .split("\n")
      .map((line) => /^\s*(\d+)\s+(\d+)\s+(.*)$/.exec(line) ?? [])
      .filter(([, , , args]) => args?.includes(text))
      .map(([, pid, parent, args]) => ({ pid: Number(pid), parent: Number(parent), args: args.split(" ") }));
  const found = [];
  for (const name of readdirSync("/proc")) {
    if (!/^\d+$/.test(name)) continue;
    try {
      const args = readFileSync(`/proc/${name}/cmdline`, "utf8").split("\0");
      const stat = readFileSync(`/proc/${name}/stat`, "utf8");
      const parent = Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]);
      if (args.join(" ").includes(text)) found.push({ pid: Number(name), parent, args });
    } catch {
      // It ended meanwhile.
    }
  }
  return found;
}

/** An agent's own process, which runs `program`: not `ssh`, a shell or the daemon, whose arguments name it too. */
const runs =
  (...programs) =>
  ({ args }) =>
    args[0] === process.execPath && programs.includes(args[1]);

/** Both ends of the connection that carries the agent whose program is `program` and whose arguments have `text`. */
export function connection(program, text = program) {
  const all = processes(text);
  const client = all.find(({ args }) => args[0] === "ssh");
  const agent = all.find(runs(program));
  return { client: client?.pid, agent: agent?.pid, server: agent?.parent };
}

/** The agents of `programs` with `text` in their arguments that are still there after `ms`. They are ended then. */
export async function leftAfter(ms, text, programs) {
  const running = () => processes(text).filter(runs(...programs));
  for (let left = ms; left > 0 && running().length > 0; left -= 100) await wait(100);
  const still = running();
  for (const { pid } of still) process.kill(pid, "SIGKILL");
  return still.map(({ args }) => args);
}
