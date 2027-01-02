/** Starts the daemons that are measured, and says what they use. */
import { spawn, spawnSync } from "node:child_process";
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

/** On Windows something has to stand between that can be ended, to tell the daemon to close (launcher.mjs). */
const LAUNCHER = fileURLToPath(new URL("./launcher.mjs", import.meta.url));

/**
 * End the daemon at once. On Windows that is each process `of` the daemon with all that it started: once the launcher
 * was told to end, the daemon is no longer found below it.
 */
function killed(child, of = []) {
  if (WINDOWS)
    for (const pid of [child.pid, ...of]) spawnSync("taskkill", ["/t", "/f", "/pid", String(pid)], { stdio: "ignore" });
  return child.kill("SIGKILL");
}

const running = new Set();
process.once("exit", () => {
  for (const child of running) killed(child);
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
    const child = spawn(process.execPath, WINDOWS ? [LAUNCHER, ...args] : args, {
      cwd: workspace,
      env: {
        PATH: process.env.PATH,
        LANG: "C.UTF-8",
        ...env,
        ...homeEnv(home),
        // On macOS and Windows the TypeScript daemon creates files with this addon, as in a release.
        ...(process.env.ORRERY_OWNED_FS_ADDON && { ORRERY_OWNED_FS_ADDON: process.env.ORRERY_OWNED_FS_ADDON }),
        ...(WINDOWS && { ORRERY_STOP_WITH_LAUNCHER: "1" }),
        ...(impl !== "node" && {
          ORRERY_INCUBATING: "rust-daemon",
          ORRERY_DAEMON_IMPL: "rust",
          ORRERY_DAEMON_BIN: impl,
        }),
      },
      stdio: ["ignore", "pipe", "pipe"],
    });
    running.add(child);
    let output = "";
    const launched = () => [/^launched (\d+)$/m.exec(output)?.[1]].filter(Boolean);
    const exited = new Promise((end) => child.once("close", end)).finally(() => running.delete(child));
    const until = began + patience * 1000;
    await new Promise((ready, reject) => {
      const timer = setTimeout(() => {
        killed(child, launched());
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
    const { usage, end } = usageOf(child.pid);
    exited.finally(end);
    return {
      ...client,
      start,
      pid: child.pid,
      usage,
      /** Gives how long it took to end, or nothing if it had to be killed. */
      async stop() {
        client.close();
        const since = performance.now();
        child.kill("SIGTERM");
        let late = false;
        const timer = setTimeout(() => {
          late = true;
          killed(child, launched());
        }, patience * 1000);
        await exited;
        clearTimeout(timer);
        return late ? undefined : performance.now() - since;
      },
      /** End it in the middle of its work. Its store is not used again. */
      async kill() {
        client.close();
        killed(child, launched());
        await exited;
      },
    };
  };
