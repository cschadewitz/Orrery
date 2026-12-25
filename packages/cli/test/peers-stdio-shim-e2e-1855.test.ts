/**
 * The peer tools' stdio shim end to end (#1855), through a real `orrery serve`: the compiled CLI is
 * the daemon, and two scripted ACP agents that do not offer MCP over ACP start the
 * `orrery mcp --toolset peers` server `session/new` hands them, as such an agent does. One sends,
 * the other waits, reads and acknowledges, each through its own shim and the daemon's
 * `/session-rpc`, under the owner's explicit opt-in (`experimental: { peer-stdio-shim: true }`).
 *
 * It also holds the credential boundary to what docs/peer-collaboration.md says of it. On Linux,
 * the test plays a same-user process that reads the shims' environments while they run (the
 * exposure the boundary accepts) and checks that the tokens it finds were never on any command
 * line, reach nothing but their own toolset, are written to no file and no log, are audited by id
 * from issue to revocation, and are refused once the run is over. Without the opt-in no shim is
 * offered at all.
 *
 * Needs `pnpm run build` first, as every `startTestDaemon` suite does. Synthetic values only.
 */
import { existsSync, readFileSync, readdirSync, readlinkSync, realpathSync, statSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { SESSION_RPC_PATH, SESSION_TOOLS_LIST_METHOD } from "@orrery/protocol";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const FLAG = { ORRERY_EXPERIMENTAL: "peer-collaboration" };
const BODY = "Synthetic note from the writer: the schema is v2.";
const TOKEN_VAR = "ORRERY_SESSION_TOKEN=";
const linux = process.platform === "linux";

/** The program `daemon` runs as, which its shims are too: this Node, or the Rust daemon in its place (#2519). */
const programOf = (daemon: TestDaemon) => {
  if (linux) return readlinkSync(`/proc/${daemon.pid}/exe`);
  // `ORRERY_CONFORMANCE_BIN` is the program itself where a script starts it (rust/conformance/program.mjs).
  const { ORRERY_DAEMON_IMPL: impl, ORRERY_DAEMON_BIN: bin, ORRERY_CONFORMANCE_BIN: own = bin } = process.env;
  return impl === "rust" ? realpathSync(own!) : process.execPath;
};

const branch = (key: string, node: string, can: string) => `
      ${key}:
        graph:
          start: start
          nodes:
            start: { type: start }
            ${node}:
              type: agent
              name: ${node}
              agent: { id: ${node} }
              prompt: "Work with your peer."
              produces:
                - { kind: note, name: note, path: "out/${node}.md" }
              collaboration: { group: build-team, can: [${can}], inboxTurns: 0 }
            done: { type: end }
          edges:
            - { from: start, to: ${node} }
            - { from: ${node}, to: done }`;

const WORKFLOW = `
id: shim
name: shim
version: "1"
start: s
nodes:
  s: { type: start }
  fan:
    type: parallel
    branches:${branch("w", "writer", "discover, send, receive")}${branch("r", "reader", "receive")}
  done: { type: end }
edges:
  - { from: s, to: fan }
  - { from: fan, to: done }
`;

interface Logged {
  mcpCall?: { tool: string; isError?: boolean; error?: unknown; json?: Record<string, unknown> };
}

let work: string;

function agent(id: string, playbook: unknown) {
  return {
    id,
    command: process.execPath,
    args: [SCRIPTED, "--log", join(work, `${id}.prompts.jsonl`)],
    env: {
      ORRERY_PLAYBOOK_JSON: JSON.stringify(playbook),
      ORRERY_SESSION_LOG: join(work, `${id}.sessions.jsonl`),
    },
    permissions: { default: "allow" },
  };
}

const lines = <T>(file: string): T[] =>
  existsSync(file)
    ? readFileSync(file, "utf8")
        .split("\n")
        .filter(Boolean)
        .map((line) => JSON.parse(line) as T)
    : [];

const calls = (id: string) =>
  lines<Logged>(join(work, `${id}.prompts.jsonl`)).flatMap((entry) => (entry.mcpCall ? [entry.mcpCall] : []));

const sessions = (id: string) =>
  lines<{ mcpServers: { name: string; command?: string; args?: string[]; env?: string[] }[] }>(
    join(work, `${id}.sessions.jsonl`),
  );

async function config(dir: string, optIn: boolean): Promise<string> {
  const workflow = join(dir, "shim.yaml");
  await writeFile(workflow, WORKFLOW);
  return JSON.stringify({
    version: 1,
    workflows: [workflow],
    templates: [],
    agents: [
      agent("writer", {
        stdioMcp: true,
        mcpTrace: "full",
        // The reader's session opens beside this one: the list is asked again until it waits for
        // messages. Sent before its turn began, this one would go with its prompt instead.
        // The pause keeps the writer's session open long enough for the test's process scan.
        kinds: {
          note: [
            {
              delayMs: 1_000,
              body: "sent",
              mcpCalls: [
                { tool: "peers_list", untilPeer: "reader", untilPresence: "listening", stopOnError: true },
                { tool: "peer_send", arguments: { to: ["{peer:reader}"], body: BODY }, stopOnError: true },
              ],
            },
          ],
        },
      }),
      agent("reader", {
        stdioMcp: true,
        mcpTrace: "full",
        turnCalls: [
          [
            { tool: "inbox_wait", arguments: { timeout_ms: 60_000 } },
            { tool: "inbox_read" },
            { tool: "inbox_ack", arguments: { message_ids: "{received}", receipt: "{receipt}" } },
          ],
        ],
        kinds: { note: [{ body: "read" }] },
      }),
    ],
    collaboration: { groups: { "build-team": {} } },
    ...(optIn ? { experimental: { "peer-stdio-shim": true } } : {}),
  });
}

/** What a same-user process can see of every other: each command line, and the session tokens in environments. */
function scanProcesses(seen: { cmdlines: Set<string>; tokens: Set<string> }): void {
  for (const pid of readdirSync("/proc").filter((name) => /^\d+$/.test(name))) {
    try {
      seen.cmdlines.add(readFileSync(`/proc/${pid}/cmdline`, "utf8"));
      for (const entry of readFileSync(`/proc/${pid}/environ`, "utf8").split("\0"))
        if (entry.startsWith(TOKEN_VAR)) seen.tokens.add(entry.slice(TOKEN_VAR.length));
    } catch {
      // Gone, or not ours to read.
    }
  }
}

async function sessionRpc(
  daemon: TestDaemon,
  token: string,
  path = SESSION_RPC_PATH,
  method = SESSION_TOOLS_LIST_METHOD,
) {
  const response = await fetch(`${daemon.url}${path}`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
    body: JSON.stringify({ kind: "request", id: 1, method, params: {} }),
  });
  const body = (await response.json()) as { ok: boolean; result?: { tools?: { name: string }[] } };
  return { status: response.status, body };
}

/**
 * Start the workflow as the owner and wait for it to end. With `seen` (Linux), every process is
 * scanned meanwhile, as another process of the same user could, and each session token found in an
 * environment is tried at once, while its session still lives.
 */
async function run(daemon: TestDaemon, seen?: { cmdlines: Set<string>; tokens: Set<string> }) {
  const live: Promise<{ status: number; tools: string[]; rpc: number }>[] = [];
  const probe = async (token: string) => {
    // Used by another process while its session lives: it lists that participant's tools here,
    // and is refused on /rpc.
    const listed = await sessionRpc(daemon, token);
    const rpc = await sessionRpc(daemon, token, "/rpc", "runs.list");
    return { status: listed.status, tools: (listed.body.result?.tools ?? []).map((t) => t.name), rpc: rpc.status };
  };
  const scanner =
    seen && linux
      ? setInterval(() => {
          const before = new Set(seen.tokens);
          scanProcesses(seen);
          for (const token of seen.tokens) if (!before.has(token)) live.push(probe(token));
        }, 20)
      : undefined;
  try {
    // `runs.start` answers once the run is under way, which here is most of it: a longer wait than
    // the harness's own call allows on a loaded machine.
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${daemon.token}` },
      body: JSON.stringify({ kind: "request", id: 1, method: "runs.start", params: { workflowId: "shim", vars: {} } }),
      signal: AbortSignal.timeout(90_000),
    });
    const started = (await response.json()) as { ok: boolean; result?: { runId: string }; error?: unknown };
    if (!started.ok) throw new Error(`runs.start: ${JSON.stringify(started.error)}`);
    const { runId } = started.result!;
    for (let i = 0; i < 600; i++) {
      const got = await daemon.call("runs.get", { runId });
      const status = got.ok ? (got.result as { run: { status: string } }).run.status : "unknown";
      if (["succeeded", "failed", "cancelled"].includes(status))
        return { runId, status, live: await Promise.all(live) };
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    throw new Error("the run did not finish");
  } finally {
    if (scanner) clearInterval(scanner);
  }
}

/** Every file under `dir`, as text. */
function filesUnder(dir: string): { path: string; text: string }[] {
  const out: { path: string; text: string }[] = [];
  for (const name of readdirSync(dir, { recursive: true }) as string[]) {
    const path = join(dir, name);
    try {
      if (statSync(path).isFile()) out.push({ path, text: readFileSync(path, "latin1") });
    } catch {
      // Removed meanwhile.
    }
  }
  return out;
}

beforeAll(async () => {
  work = await mkdtemp(join(tmpdir(), "orrery-peer-shim-e2e-"));
});
afterAll(async () => {
  await rm(work, { recursive: true, force: true });
});

describe("the peer tools' stdio shim through orrery serve (#1855)", () => {
  let daemon: TestDaemon | undefined;
  afterAll(async () => daemon?.close());

  it("lets two agents without MCP over ACP send and read through their shims, and holds the token to its boundary", async () => {
    daemon = await startTestDaemon({
      name: "peer-shim",
      env: FLAG,
      prepare: async (dir) => writeFile(join(dir, "orrery.config.yaml"), await config(dir, true)),
    });
    const seen = { cmdlines: new Set<string>(), tokens: new Set<string>() };
    const { status, live } = await run(daemon, seen);
    expect(status).toBe("succeeded");

    // Each agent was handed the shim in `session/new`: the CLI, `mcp --toolset peers`, and the
    // token by name in its environment, never on its command line.
    for (const id of ["writer", "reader"]) {
      const [session] = sessions(id);
      const server = session!.mcpServers.find((s) => s.name === "orrery-peers");
      expect(server).toMatchObject({
        command: programOf(daemon),
        env: expect.arrayContaining(["ORRERY_SESSION_TOKEN"]),
      });
      expect(server!.args!.slice(-3)).toEqual(["mcp", "--toolset", "peers"]);
      expect(server!.args!.join(" ")).not.toContain("orsess1.");
    }

    // The writer found the reader and sent; the reader waited, read it from the writer and acknowledged.
    const writer = calls("writer");
    expect(writer.map((c) => [c.tool, c.isError === true || c.error !== undefined])).toEqual([
      ["peers_list", false],
      ["peer_send", false],
    ]);
    const peers = (writer[0]!.json as { peers: { id: string; label: string }[] }).peers;
    const reader = calls("reader");
    expect(reader.map((c) => [c.tool, c.isError === true || c.error !== undefined])).toEqual([
      ["inbox_wait", false],
      ["inbox_read", false],
      ["inbox_ack", false],
    ]);
    const read = reader[1]!.json as { messages: { from: { id: string }; body: string }[] };
    expect(read.messages).toHaveLength(1);
    expect(read.messages[0]!.body).toBe(BODY);
    // The sender is the writer's participant: its token spoke for it and nobody else.
    const readerId = peers.find((p) => p.label === "reader")!.id;
    expect(read.messages[0]!.from.id).not.toBe(readerId);

    if (!linux) return;
    // Two shims ran, and the test read both tokens out of their environments while they lived.
    expect(seen.tokens.size).toBe(2);
    const tokens = [...seen.tokens];
    // A leaked token reached exactly its participant's tools while its session lived, and nothing on /rpc.
    expect(live.map((l) => [l.status, l.rpc]).sort()).toEqual([
      [200, 401],
      [200, 401],
    ]);
    expect(live.map((l) => l.tools.sort().join(",")).sort()).toEqual([
      "inbox_ack,inbox_read,inbox_wait",
      "inbox_ack,inbox_read,inbox_wait,peer_send,peers_list",
    ]);
    // Never on a command line any process had.
    for (const cmdline of seen.cmdlines) for (const token of tokens) expect(cmdline).not.toContain(token);
    // The run is over: every token is refused, the same as an unknown one.
    for (const token of tokens) {
      const after = await sessionRpc(daemon, token);
      expect(after.status).toBe(401);
    }
    // Written nowhere: not the store, the audit log, the workspace or the agents' own logs, and
    // not the daemon's output.
    const files = [...filesUnder(daemon.dir), ...filesUnder(work)];
    for (const token of tokens) {
      const secret = token.split(".")[2]!;
      expect(files.filter((f) => f.text.includes(secret)).map((f) => f.path)).toEqual([]);
      expect(daemon.output).not.toContain(secret);
    }
    // Audited by id from issue to end: provisional, bound to the generation its session took, and
    // revoked when the step put the session back.
    const audit = lines<{ event: string; operation?: string; target?: Record<string, string>; reason?: string }>(
      join(daemon.dir, "auth", "audit.jsonl"),
    ).filter((r) => r.event === "session.token");
    for (const token of tokens) {
      const tokenId = token.split(".")[1]!;
      const own = audit.filter((r) => r.target?.tokenId === tokenId);
      expect(own.map((r) => [r.operation, r.target?.generation, r.reason])).toEqual([
        ["session.token.issue", "0", undefined],
        ["session.token.bind", "1", undefined],
        ["session.token.revoke", "1", "subject-ended"],
      ]);
    }
  }, 120_000);

  it("offers no shim without the owner's opt-in: the agent is never handed a token", async () => {
    const plain = await startTestDaemon({
      name: "peer-shim-off",
      env: FLAG,
      prepare: async (dir) => writeFile(join(dir, "orrery.config.yaml"), await config(dir, false)),
    });
    try {
      const before = { writer: sessions("writer").length, reader: sessions("reader").length };
      const { status } = await run(plain);
      // The writer may send, which needs tools: with no route to them its step is refused.
      expect(status).toBe("failed");
      for (const id of ["writer", "reader"] as const)
        for (const session of sessions(id).slice(before[id]))
          expect(session.mcpServers.filter((s) => s.name === "orrery-peers")).toEqual([]);
      expect(sessions("writer").length).toBeGreaterThan(before.writer);
    } finally {
      await plain.close();
    }
  }, 120_000);
});
