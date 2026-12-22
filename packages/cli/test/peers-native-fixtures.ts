/**
 * The machinery around the native peer qualification (#1856, `peers-native-1856.test.ts`) that is not
 * about peers: a TCP link the test can cut and restore (the delegation tunnel's SSH connection runs
 * through it), the CLI run without blocking this process (the link lives in it), and the agent
 * processes that carry a marker in their environment, found as a same-user process would find them
 * and matched to the fixture's own daemon by the process tree.
 */
import { spawn } from "node:child_process";
import { readFileSync, readdirSync } from "node:fs";
import { connect, createServer, type Server, type Socket } from "node:net";
import { join } from "node:path";
import { CLI_ENTRY, type TestDaemon } from "@orrery/testing/two-daemons";

/** A loopback TCP link to `port` that the test can cut (every stream dropped, new ones refused) and restore. */
export interface CuttableLink {
  readonly port: number;
  /** Streams opened through the link so far. */
  readonly opened: () => number;
  cut(): void;
  restore(): void;
  close(): Promise<void>;
}

export async function cuttableLink(port: number): Promise<CuttableLink> {
  const live = new Set<Socket>();
  const state = { down: false, opened: 0 };
  const server: Server = createServer((client) => {
    if (state.down) return void client.destroy();
    state.opened++;
    live.add(client);
    const upstream = connect(port, "127.0.0.1");
    client.pipe(upstream);
    upstream.pipe(client);
    const end = () => {
      live.delete(client);
      client.destroy();
      upstream.destroy();
    };
    upstream.on("close", end);
    upstream.on("error", end);
    client.on("close", end);
    client.on("error", end);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    port: (server.address() as { port: number }).port,
    opened: () => state.opened,
    cut() {
      state.down = true;
      for (const socket of live) socket.destroy();
    },
    restore() {
      state.down = false;
    },
    close: () =>
      new Promise<void>((resolve) => {
        for (const socket of live) socket.destroy();
        server.close(() => resolve());
      }),
  };
}

/**
 * The CLI in a daemon's directory, as its owner runs it there, without blocking this process: the
 * cuttable link above is served from it, and an SSH connection through it would stall.
 */
export function cli(
  daemon: Pick<TestDaemon, "dir">,
  args: readonly string[],
  env: Readonly<Record<string, string>> = {},
): Promise<{ status: number | null; stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [CLI_ENTRY, ...args], {
      cwd: daemon.dir,
      env: { PATH: process.env.PATH ?? "", HOME: join(daemon.dir, "..", "home"), ...env },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk: Buffer) => (stdout += chunk.toString()));
    child.stderr.on("data", (chunk: Buffer) => (stderr += chunk.toString()));
    child.once("error", reject);
    child.once("exit", (status) => resolve({ status, stdout, stderr }));
  });
}

/** The parent of `pid` (Linux, from `/proc/<pid>/stat`), or undefined when it is gone. */
function parentOf(pid: number): number | undefined {
  try {
    // `pid (comm) state ppid ...`: comm may hold spaces and parentheses, so read after the last `)`.
    const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
    const ppid = Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]);
    return Number.isInteger(ppid) && ppid > 0 ? ppid : undefined;
  } catch {
    return undefined;
  }
}

/** Whether `ancestor` is `pid` or one of its parents, by the process tree as it is now (Linux). */
export function descendsFrom(pid: number, ancestor: number): boolean {
  for (let at: number | undefined = pid, hops = 0; at !== undefined && hops < 64; at = parentOf(at), hops++)
    if (at === ancestor) return true;
  return false;
}

/**
 * The processes whose environment holds `entry` (`NAME=value`), as another process of this user sees
 * them (Linux), each with whether it descends from `ancestor`. Give `entry` a value unique to the
 * fixture (another invocation on the same machine has its own), and signal only what descends from
 * the fixture's own daemon.
 */
export function processesWith(
  entry: string,
  ancestor: number | undefined,
): { pid: number; command: string; ours: boolean }[] {
  const found: { pid: number; command: string; ours: boolean }[] = [];
  for (const name of readdirSync("/proc").filter((n) => /^\d+$/.test(n))) {
    try {
      if (!readFileSync(`/proc/${name}/environ`, "utf8").split("\0").includes(entry)) continue;
      const pid = Number(name);
      found.push({
        pid,
        command: readFileSync(`/proc/${name}/cmdline`, "utf8").replace(/\0/g, " "),
        ours: ancestor !== undefined && descendsFrom(pid, ancestor),
      });
    } catch {
      // Gone, or not ours to read.
    }
  }
  return found;
}
