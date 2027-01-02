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

/**
 * How `node …args` is started. Windows has no signals: what tells a daemon there to close is that its launcher is gone
 * (packages/cli/src/launcher-watch.ts), as on a server, so `cmd.exe` starts it, and to end that is its SIGTERM.
 */
function launched(args) {
  if (!WINDOWS) return [process.execPath, args, {}];
  const line = [process.execPath, ...args].map((arg) => `"${arg}"`).join(" ");
  return [process.env.ComSpec ?? "cmd.exe", ["/d", "/s", "/c", `"${line}"`], { windowsVerbatimArguments: true }];
}
/** End it at once. On Windows that is the daemon too, and what it started: its launcher alone would leave it. */
function killed(child) {
  if (WINDOWS) spawnSync("taskkill", ["/t", "/f", "/pid", String(child.pid)], { stdio: "ignore" });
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
    const [command, args, how] = launched([CLI, "serve", "--port", "0", "--cwd", workspace]);
    const child = spawn(command, args, {
      ...how,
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
    const exited = new Promise((end) => child.once("close", end)).finally(() => running.delete(child));
    const until = began + patience * 1000;
    await new Promise((ready, reject) => {
      const timer = setTimeout(() => {
        killed(child);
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
          killed(child);
        }, patience * 1000);
        await exited;
        clearTimeout(timer);
        return late ? undefined : performance.now() - since;
      },
      /** End it in the middle of its work. Its store is not used again. */
      async kill() {
        client.close();
        killed(child);
        await exited;
      },
    };
  };
