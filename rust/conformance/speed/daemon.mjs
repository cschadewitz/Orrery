/** Starts the daemons that are measured, and says what they use. */
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { homeEnv } from "../compare/workspace.mjs";
import { clientOf } from "./client.mjs";
import { usageOf } from "./usage.mjs";

const CLI = fileURLToPath(new URL("../../../packages/cli/dist/main.js", import.meta.url));

export const HELLO = { protocol: { major: 2, minor: 0 }, client: "speed/1.0.0" };

const WINDOWS = process.platform === "win32";

/** The Rust daemon, if `--bin` does not say another. */
export const RELEASE = fileURLToPath(
  new URL(`../../target/release/orrery-daemon${WINDOWS ? ".exe" : ""}`, import.meta.url),
);

/**
 * What ends the daemon `child`, which `exited` says has ended, with its exit code. Only the process that was started is
 * ever acted on, by the handle that Node holds of it: a process id could be another program's by then.
 *
 * Windows has no signals. There the daemon is told to close by the end of its standard input, as the desktop app does
 * (ORRERY_STOP_WITH_OWNER, packages/cli/src/launcher-watch.ts), and ends itself with a failure if that takes it
 * more than five seconds. A Rust daemon ends with the command line that started it, and the pipe ends with this program.
 */
export function endsOf(child, { exited, patience, windows = WINDOWS }) {
  return {
    /** Tell it to close. Gives how long that took, and whether it was `forced` in the end. */
    async stop() {
      const since = performance.now();
      let forced = false;
      const timer = setTimeout(() => (forced = child.kill("SIGKILL")), patience * 1000);
      if (windows) child.stdin.end();
      else child.kill("SIGTERM");
      const code = await exited;
      clearTimeout(timer);
      return { ms: performance.now() - since, forced: forced || (windows && code !== 0) };
    },
    /** End it in the middle of its work. Its store is not used again. */
    async kill() {
      child.kill("SIGKILL");
      await exited;
    },
  };
}

const running = new Set();
process.once("exit", () => {
  for (const child of running) child.kill("SIGKILL");
});
for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => process.exit(1));

/**
 * Gives what serves a store with the daemon `impl` ("node", or the path of a Rust one). It gives back what asks the
 * daemon, with how long it took to answer first. Starting and stopping end after `patience` seconds.
 */
export const serveWith =
  ({ patience, atOnce, env = {} }) =>
  async ({ workspace, home }, impl) => {
    const began = performance.now();
    const args = [CLI, "serve", "--port", "0", "--cwd", workspace];
    const child = spawn(process.execPath, args, {
      cwd: workspace,
      env: {
        PATH: process.env.PATH,
        LANG: "C.UTF-8",
        ...env,
        ...homeEnv(home),
        // On macOS and Windows the TypeScript daemon creates files with this addon, as in a release.
        ...(process.env.ORRERY_OWNED_FS_ADDON && { ORRERY_OWNED_FS_ADDON: process.env.ORRERY_OWNED_FS_ADDON }),
        ...(WINDOWS && { ORRERY_STOP_WITH_OWNER: "1" }),
        ...(impl !== "node" && {
          ORRERY_INCUBATING: "rust-daemon",
          ORRERY_DAEMON_IMPL: "rust",
          ORRERY_DAEMON_BIN: impl,
        }),
      },
      stdio: [WINDOWS ? "pipe" : "ignore", "pipe", "pipe"],
    });
    running.add(child);
    let output = "";
    // It may end before it reads that it is to.
    child.stdin?.on("error", () => {});
    const exited = new Promise((end) => child.once("close", end)).finally(() => running.delete(child));
    const until = began + patience * 1000;
    await new Promise((ready, reject) => {
      const timer = setTimeout(() => {
        child.kill("SIGKILL");
        reject(new Error(`the daemon did not start in ${patience} s:\n${output}`));
      }, patience * 1000);
      exited.finally(() => clearTimeout(timer));
      child.stdout.setEncoding("utf8").on("data", (text) => {
        output += text;
        if (/listening on \S+/.test(output) && /local token file: .+\n/.test(output)) {
          clearTimeout(timer);
          ready();
        }
      });
      child.stderr.setEncoding("utf8").on("data", (text) => (output += text));
      exited.then((code) => reject(new Error(`the daemon ended with ${code}:\n${output}`)));
    });
    const { hostname, port } = new URL(/listening on (\S+)/.exec(output)[1]);
    const token = readFileSync(/local token file: (.+)/.exec(output)[1].trim(), "utf8").trim();
    const headers = { "content-type": "application/json", authorization: `Bearer ${token}` };

    const client = clientOf({ hostname, port, headers, atOnce });
    await client.must("hello", HELLO, until);
    const start = performance.now() - began;
    const ends = endsOf(child, { exited, patience });
    const { usage, end } = usageOf(child.pid);
    exited.finally(end);
    return {
      ...client,
      start,
      pid: child.pid,
      usage,
      async stop() {
        client.close();
        return ends.stop();
      },
      async kill() {
        client.close();
        await ends.kill();
      },
    };
  };
