/** Starts the daemons that are measured, and says what they use. */
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { clientOf } from "./client.mjs";

const CLI = fileURLToPath(new URL("../../../packages/cli/dist/main.js", import.meta.url));

export const HELLO = { protocol: { major: 2, minor: 0 }, client: "speed/1.0.0" };

/** Ticks of processor time are hundredths of a second everywhere Linux runs. */
const TICKS = 100;
function usage(pid) {
  if (process.platform !== "linux") return undefined;
  const status = readFileSync(`/proc/${pid}/status`, "utf8");
  const kilobytes = (name) => Number(new RegExp(`^${name}:\\s+(\\d+) kB`, "m").exec(status)[1]);
  // The second field is the program's name, which may hold spaces.
  const fields = readFileSync(`/proc/${pid}/stat`, "utf8").split(") ").at(-1).split(" ");
  return {
    memory: kilobytes("VmRSS") / 1024,
    peak: kilobytes("VmHWM") / 1024,
    processor: ((Number(fields[11]) + Number(fields[12])) * 1000) / TICKS,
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
  ({ patience, atOnce }) =>
  async ({ workspace, home }, impl) => {
    const began = performance.now();
    const child = spawn(process.execPath, [CLI, "serve", "--port", "0", "--cwd", workspace], {
      cwd: workspace,
      env: {
        PATH: process.env.PATH,
        LANG: "C.UTF-8",
        HOME: home,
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
    return {
      ...client,
      start,
      usage: () => usage(child.pid),
      /** Gives how long it took to end, or nothing if it had to be killed. */
      async stop() {
        client.close();
        const since = performance.now();
        child.kill("SIGTERM");
        let killed = false;
        const timer = setTimeout(() => (killed = child.kill("SIGKILL")), patience * 1000);
        await exited;
        clearTimeout(timer);
        return killed ? undefined : performance.now() - since;
      },
      /** End it in the middle of its work. Its store is not used again. */
      async kill() {
        client.close();
        child.kill("SIGKILL");
        await exited;
      },
    };
  };
