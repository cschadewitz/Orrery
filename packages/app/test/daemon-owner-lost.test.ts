/** The app's own daemon ends with the app, also when the app is killed: the real bundle, started by a real process. */
import { execFile, spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const OWNER = fileURLToPath(new URL("./fixtures/daemon-owner.ts", import.meta.url));
const BUILD_DAEMON = fileURLToPath(new URL("../scripts/build-daemon.js", import.meta.url));

/** An ACP agent whose turn does not end, also not with its stdin; it says its process id once that turn began. */
const AGENT = `
const { writeFileSync } = require("node:fs");
setInterval(() => {}, 1000);
const send = (message) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\\n");
require("node:readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method } = JSON.parse(line);
  if (id === undefined || !method) return;
  if (method === "session/prompt") return writeFileSync(process.argv[2], String(process.pid));
  const results = {
    initialize: { protocolVersion: 1, agentCapabilities: {} },
    "session/new": { sessionId: "stand-in" },
  };
  send({ id, result: results[method] ?? {} });
});
`;

interface Said {
  pid: number;
  url?: string;
  tokenFile?: string;
  /** Where this very process said that it listens. */
  listening?: string;
}

const pids: number[] = [];
let dir: string;
let entry: string;
let turn: string;
beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-owner-"));
  entry = join(dir, "bundle", "orrery-daemon.mjs");
  turn = join(dir, "turn-began");
  await promisify(execFile)(process.execPath, [BUILD_DAEMON, "--outfile", entry]);
  writeFileSync(join(dir, "agent.cjs"), AGENT);
  writeFileSync(
    join(dir, "slow.json"),
    JSON.stringify({
      id: "slow",
      name: "Slow",
      version: "1",
      start: "start",
      nodes: {
        start: { type: "start" },
        work: { type: "agent", role: "coder", agent: "stand-in", prompt: "work" },
        end: { type: "end", outcome: "success" },
      },
      edges: [
        { from: "start", to: "work" },
        { from: "work", to: "end" },
      ],
    }),
  );
  writeFileSync(
    join(dir, "orrery.config.yaml"),
    JSON.stringify({
      version: 1,
      workspace: { provider: "local", root: "." },
      workflows: ["slow.json"],
      agents: [{ id: "stand-in", command: process.execPath, args: [join(dir, "agent.cjs"), turn], roles: ["coder"] }],
    }),
  );
}, 60_000);
afterEach(() => {
  for (const pid of pids.splice(0)) if (alive(pid)) process.kill(pid, "SIGKILL");
  rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
});

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

/**
 * Open "the app"; `spawned` is its daemon's process, `serving` the daemon once it answers, with the processes of
 * `failed` starts before it. The first `taken` starts get a port that is not free.
 */
function open(taken = 0) {
  const app = spawn(process.execPath, ["--import", "tsx", OWNER, entry, dir, String(taken)], {
    env: { ...process.env, HOME: dir },
    stdio: ["ignore", "pipe", "inherit"],
  });
  pids.push(app.pid!);
  const lines = createInterface({ input: app.stdout })[Symbol.asyncIterator]();
  const said = async () => {
    const { value } = (await lines.next()) as { value?: string };
    if (value === undefined) throw new Error("the app ended");
    return JSON.parse(value) as Said;
  };
  const spawned = said().then(({ pid }) => (pids.push(pid), pid));
  const serving = async () => {
    const started = [await spawned];
    let line = await said();
    // The app tries a failed start again, up to three in all, and then ends.
    for (; line.url === undefined; line = await said()) {
      pids.push(line.pid);
      started.push(line.pid);
    }
    const { pid, url, tokenFile, listening } = line;
    const failed = started.slice(0, -1);
    // The daemon is the process started last, it is what listens there, and none of the others is left.
    expect({ pid, listening }).toEqual({ pid: started.at(-1), listening: url });
    expect(failed.filter(alive)).toEqual([]);
    expect(tokenFile).toBe(join(dir, "auth", "local-client.token"));
    const token = readFileSync(tokenFile!, "utf8").trim();
    const call = async (method: string, params: object = {}) => {
      const response = await fetch(`${url}/rpc`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
        body: JSON.stringify({ kind: "request", id: 1, method, params }),
      });
      const { result, error } = (await response.json()) as { result: any; error?: unknown };
      expect(error).toBeUndefined();
      return result;
    };
    return { pid, failed, url, token, tokenFile: tokenFile!, call };
  };
  const quit = () => new Promise((resolve) => (app.once("exit", resolve), app.kill("SIGTERM")));
  return { crash: () => app.kill("SIGKILL"), quit, spawned, serving };
}

// On Windows the bundle needs its native addons beside it, which this does not build.
const posix = it.skipIf(process.platform === "win32");

posix(
  "a crashed app's daemon ends, and the app opened at once after it has the store and its run to itself",
  async () => {
    const crashed = open();
    const first = await crashed.serving();
    // It answers when the run is over, which here it never is.
    void first.call("runs.start", { workflowId: "slow" }).catch(() => {});
    await vi.waitFor(() => expect(readFileSync(turn, "utf8")).not.toBe(""), 20_000);
    const [{ id: runId }] = (await first.call("runs.list")).runs;

    const agent = Number(readFileSync(turn, "utf8"));
    pids.push(agent);

    crashed.crash();
    // Not waiting for the first daemon: a person can open the app again at once.
    const reopened = await open().serving();
    expect(reopened.pid).not.toBe(first.pid);
    await vi.waitFor(() => expect(alive(first.pid)).toBe(false), 20_000);
    // Nor does its agent go on working beside the reopened app.
    await vi.waitFor(() => expect(alive(agent)).toBe(false), 12_000);

    // The first daemon's end took neither the credential nor the second daemon with it.
    expect(readFileSync(reopened.tokenFile, "utf8").trim()).toBe(reopened.token);
    await reopened.call("runs.cancel", { runId });
    expect((await reopened.call("runs.get", { runId })).run.status).toBe("cancelled");
  },
  90_000,
);

posix(
  "an app that quits during a run takes the run's agent with it",
  async () => {
    const app = open();
    const { pid, call } = await app.serving();
    void call("runs.start", { workflowId: "slow" }).catch(() => {});
    await vi.waitFor(() => expect(readFileSync(turn, "utf8")).not.toBe(""), 20_000);
    const agent = Number(readFileSync(turn, "utf8"));
    pids.push(agent);
    await app.quit();
    expect(alive(pid)).toBe(false);
    await vi.waitFor(() => expect(alive(agent)).toBe(false), 2_000);
  },
  60_000,
);

posix(
  "a daemon whose app crashes while it starts ends without serving",
  async () => {
    const crashed = open();
    const pid = await crashed.spawned;
    crashed.crash();
    await vi.waitFor(() => expect(alive(pid)).toBe(false), 20_000);
    expect(existsSync(join(dir, "auth", "local-client.token"))).toBe(false);
  },
  60_000,
);

posix(
  "an app whose daemon's first start fails has the second one, alone",
  async () => {
    const { pid, failed, url, call } = await open(1).serving();
    expect(failed).toHaveLength(1);
    expect(alive(pid)).toBe(true);
    expect((await call("runs.list")).runs).toEqual([]);
    const unsigned = await fetch(`${url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ kind: "request", id: 1, method: "runs.list", params: {} }),
    });
    expect(JSON.stringify(await unsigned.json())).toContain("AUTH_REQUIRED");
  },
  60_000,
);

posix(
  "an app whose daemon never starts has none",
  async () => {
    await expect(open(3).serving()).rejects.toThrow("the app ended");
    const [app, ...daemons] = pids;
    expect(daemons).toHaveLength(3);
    expect(daemons.filter(alive)).toEqual([]);
    await vi.waitFor(() => expect(alive(app!)).toBe(false));
  },
  60_000,
);
