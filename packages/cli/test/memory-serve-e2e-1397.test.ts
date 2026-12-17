/**
 * Project memory through a real `orrery serve` (#1395 callers, #1397 end to end). The compiled
 * CLI is the daemon and the client, a scripted ACP agent logs every prompt it is given, and every
 * entry is stated with `orrery memory`, so each caller of the memory service is the one that ships:
 * the daemon's methods decide the person from the credential, the brief decides it from the root
 * run's sealed actor (children included), and nothing a caller sends can name one.
 *
 * Needs `pnpm run build` first, as every `startTestDaemon` suite does.
 */
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { CLIENT_PROTOCOL, MEMORY_CHANGED, socketUrlFor } from "@orrery/protocol";
import { CLI_ENTRY, startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const FLAG = { ORRERY_EXPERIMENTAL: "project-memory" };

const SHARED = "Run pnpm lint before committing.";
const OWN = "Casey-style answers: short, no headings.";
const NOT_A_PERSON = "A bounded client's note.";

let daemon: TestDaemon;
let work: string;
let promptLog: string;
let botToken: string;

/** The compiled CLI, in the daemon's workspace and with its HOME, so it finds the local token. */
function cli(args: string[], env: Record<string, string> = {}): { status: number; stdout: string; stderr: string } {
  const out = spawnSync(process.execPath, [CLI_ENTRY, ...args], {
    cwd: daemon.dir,
    encoding: "utf8",
    env: {
      PATH: process.env.PATH ?? "",
      HOME: join(daemon.dir, "..", "home"),
      ORRERY_DAEMON_URL: daemon.url,
      ...FLAG,
      ...env,
    },
    timeout: 30_000,
  });
  return { status: out.status ?? -1, stdout: out.stdout, stderr: out.stderr };
}

async function call(method: string, params: unknown, token?: string): Promise<Record<string, unknown>> {
  const answer = await daemon.call(method, params, token);
  if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as Record<string, unknown>;
}

/** Every prompt the scripted agent was given, oldest first. */
function prompts(): string[] {
  if (!existsSync(promptLog)) return [];
  return readFileSync(promptLog, "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => (JSON.parse(line) as { text: string }).text);
}

/** Start `workflowId` as `token`'s principal and wait for it to finish; the prompts it gave. */
async function runAs(workflowId: string, token?: string, vars: Record<string, unknown> = {}): Promise<string[]> {
  const before = prompts().length;
  const { runId } = (await call("runs.start", { workflowId, vars }, token)) as { runId: string };
  for (let i = 0; i < 300; i++) {
    const { run } = (await call("runs.get", { runId })) as { run: { status: string } };
    if (["succeeded", "failed", "cancelled"].includes(run.status)) {
      expect(run.status).toBe("succeeded");
      return prompts().slice(before);
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`${workflowId} did not finish`);
}

const agentWorkflow = (id: string) => `
id: ${id}
name: ${id}
version: "1"
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { id: scripted }
    prompt: "Write the note."
    produces:
      - { kind: note, name: note, path: "out/${id}.md" }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
`;

beforeAll(async () => {
  work = await mkdtemp(join(tmpdir(), "orrery-memory-e2e-"));
  promptLog = join(work, "prompts.jsonl");
  writeFileSync(join(work, "direct.yaml"), agentWorkflow("direct"));
  writeFileSync(join(work, "child.yaml"), agentWorkflow("child"));
  // A root run whose only agent step is a grandchild's: parent -> middle -> child.
  for (const [id, next] of [
    ["parent", "middle"],
    ["middle", "child"],
  ] as const)
    writeFileSync(
      join(work, `${id}.yaml`),
      `
id: ${id}
name: ${id}
version: "1"
start: s
nodes:
  s: { type: start }
  sub: { type: subworkflow, workflow: ${next} }
  done: { type: end }
edges:
  - { from: s, to: sub }
  - { from: sub, to: done }
`,
    );
  const agent = {
    id: "scripted",
    command: process.execPath,
    args: [SCRIPTED, "--log", promptLog],
    env: { ORRERY_PLAYBOOK_JSON: JSON.stringify({ kinds: { note: [{ data: { status: "done" }, body: "ok" }] } }) },
    permissions: { default: "allow" },
  };
  daemon = await startTestDaemon({
    name: "memory",
    env: FLAG,
    config: JSON.stringify({
      version: 1,
      workflows: [join(work, "*.yaml")],
      templates: [],
      agents: [agent],
      // Entries are private unless said otherwise; this workspace may give them to its sessions.
      memory: { privateEntries: true },
    }),
  });
  const issued = cli(["auth", "issue", "build-bot", "--preset", "client", "--json"]);
  expect(issued.status, issued.stderr).toBe(0);
  botToken = (JSON.parse(issued.stdout) as { token: string }).token;
}, 60_000);

afterAll(async () => {
  await daemon?.close();
  await rm(work, { recursive: true, force: true });
});

describe("project memory through orrery serve", () => {
  let sharedId: string;
  let ownId: string;

  it("states a shared entry and the owner's own from the CLI", () => {
    const shared = cli(["memory", "add", SHARED, "--kind", "convention"]);
    expect(shared.status, shared.stderr).toBe(0);
    expect(shared.stdout).toMatch(/^remembered mem_\S+ +active L1 convention stated shared project/);
    sharedId = /mem_\S+/.exec(shared.stdout)![0];

    const own = cli(["memory", "add", OWN, "--kind", "preference", "--mine", "--place", "everywhere"]);
    expect(own.status, own.stderr).toBe(0);
    expect(own.stdout).toMatch(/^remembered mem_\S+ +active L1 preference stated yours everywhere/);
    ownId = /mem_\S+/.exec(own.stdout)![0];

    const list = cli(["memory", "list"]);
    expect(list.status, list.stderr).toBe(0);
    expect(list.stdout).toContain(sharedId);
    expect(list.stdout).toContain(ownId);
  });

  it("the owner's next session is briefed with both", async () => {
    const [prompt] = await runAs("direct");
    expect(prompt).toContain(SHARED);
    expect(prompt).toContain(OWN);
  });

  it("a grandchild run works for the root run's person", async () => {
    const [prompt] = await runAs("parent");
    expect(prompt).toContain(SHARED);
    expect(prompt).toContain(OWN);
  });

  it("a bounded client's run gets shared entries only, whatever its vars claim", async () => {
    const [prompt] = await runAs("direct", botToken, { person: "owner", actor: "local-owner", owner: "user" });
    expect(prompt).toContain(SHARED);
    expect(prompt).not.toContain(OWN);
    // And its child runs inherit that: nobody.
    const [child] = await runAs("parent", botToken);
    expect(child).toContain(SHARED);
    expect(child).not.toContain(OWN);
  });

  it("a bounded client can neither read the memory methods nor write through them", async () => {
    for (const [method, params] of [
      ["memory.list", {}],
      ["memory.add", { kind: "lesson", text: NOT_A_PERSON, owner: "user" }],
    ] as const) {
      const answer = await daemon.call(method, params, botToken);
      expect(answer.ok).toBe(false);
      if (!answer.ok) expect(answer.error.code).toBe("AUTH_FORBIDDEN");
    }
  });

  it("an older client's store-wide stream takes memory.changed without losing its run notifications", async () => {
    // A client on the oldest minor this build's clients offer, as a desktop from before 2.15
    // does: it subscribes store-wide with no `methods`, so it is sent `memory.changed` too, and
    // must still get every run notification after it.
    const socketUrl = socketUrlFor(daemon.url);
    // A browser-style socket, as the desktop's renderer has: the token rides as a subprotocol.
    const socket = new WebSocket(socketUrl, ["orrery.v1", `orrery.bearer.${daemon.token}`]);
    await new Promise<void>((resolve, reject) => {
      socket.addEventListener("open", () => resolve(), { once: true });
      socket.addEventListener("error", () => reject(new Error("socket failed")), { once: true });
    });
    const methods: string[] = [];
    const answered = new Promise<void>((resolve) =>
      socket.addEventListener("message", (event: MessageEvent) => {
        const frame = JSON.parse(String(event.data)) as { kind: string; id?: number; method?: string };
        if (frame.kind === "response" && frame.id === 2) resolve();
        if (frame.kind === "notification") methods.push(frame.method!);
      }),
    );
    socket.send(
      JSON.stringify({ kind: "request", id: 1, method: "hello", params: { client: "old", protocol: CLIENT_PROTOCOL } }),
    );
    socket.send(JSON.stringify({ kind: "request", id: 2, method: "subscribe", params: { protocol: CLIENT_PROTOCOL } }));
    await answered;
    try {
      const pinned = cli(["memory", "pin", sharedId]);
      expect(pinned.status, pinned.stderr).toBe(0);
      await runAs("direct");
      await expect.poll(() => methods.includes(MEMORY_CHANGED)).toBe(true);
      const after = methods.slice(methods.indexOf(MEMORY_CHANGED));
      expect(after.some((m) => m.startsWith("run."))).toBe(true);
    } finally {
      socket.close();
    }
  });

  it("after forget, the next session is not briefed with it", async () => {
    const forget = cli(["memory", "forget", sharedId, "--yes"]);
    expect(forget.status, forget.stderr).toBe(0);
    expect(forget.stdout).toMatch(new RegExp(`^forgot ${sharedId}; purged`));
    const [prompt] = await runAs("direct");
    expect(prompt).not.toContain(SHARED);
    expect(prompt).toContain(OWN);
    const show = cli(["memory", "show", sharedId]);
    expect(show.status).not.toBe(0);
  });
});

describe("orrery memory against a daemon without project memory", () => {
  it("says so, and an ordinary command still works", async () => {
    const off = await startTestDaemon({ name: "memory-off", config: "workflows: []\ntemplates: []\n" });
    try {
      const out = spawnSync(process.execPath, [CLI_ENTRY, "memory", "list"], {
        cwd: off.dir,
        encoding: "utf8",
        env: { PATH: process.env.PATH ?? "", HOME: join(off.dir, "..", "home"), ORRERY_DAEMON_URL: off.url, ...FLAG },
      });
      expect(out.status).not.toBe(0);
      expect(out.stderr).toMatch(/keeps no project memory/);
    } finally {
      await off.close();
    }
  }, 30_000);
});
