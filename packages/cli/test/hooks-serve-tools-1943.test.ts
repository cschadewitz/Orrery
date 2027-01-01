/**
 * `mcp` and `orrery` hooks in a real `orrery serve` (#1943; docs/hooks.md "What `orrery serve`
 * wires"). The compiled CLI is the daemon, the scripted ACP agent is the agent and a real stdio
 * process is the MCP server. The hooks, all trusted through `hooks.trust`:
 *
 * - `ready`: `mcp` at the `step.pre` gate, which lets the step start only because the tool answered;
 * - `stop`: `orrery` `cancel_run` at `tool.pre`, which cancels the very run that asked;
 * - `page`: `mcp` on `run.finished`, with a secret in the server's `env`;
 * - `planted`: `mcp` on `run.finished`, whose server's script is in the agents' workspace.
 *
 * Needs `pnpm run build`. POSIX only: Windows has no hook trust store without the packaged boundary.
 */
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { copyFile, mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { fileStores } from "@orrery/store";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const SERVER = join(repoRoot, "packages", "agents", "test", "fixtures", "hook-runner", "mcp-server.mjs");
// Synthetic: no real credential, and a canary the fixture's tool answers with.
const TOKEN = "SYNTHETIC-TOKEN-1943-serve-q7Lm2Xv8";
const CANARY = "SYNTHETIC-CANARY";
const REFS = ["daemon/ready", "daemon/stop", "daemon/page", "daemon/planted"];
const TERMINAL = ["succeeded", "completed", "failed", "cancelled"];

const WORKFLOW = `
id: gated
name: gated
version: "1"
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { id: scripted }
    prompt: "Write the report."
    produces:
      - { kind: report, name: report, path: "out/report.md" }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
`;

interface Delivery {
  deliveryId: string;
  hookRef: string;
  state: string;
  reasonCode?: string;
  attempts: number;
}

describe.skipIf(process.platform === "win32")("mcp and orrery hooks in orrery serve (#1943)", () => {
  let base: string;
  let daemon: TestDaemon;
  const log = (name: string) => join(base, `${name}.jsonl`);
  const calls = (name: string) =>
    existsSync(log(name))
      ? readFileSync(log(name), "utf8")
          .split("\n")
          .filter(Boolean)
          .map((line) => JSON.parse(line) as { call?: unknown; env?: Record<string, string> })
      : [];

  async function call<T>(method: string, params: unknown): Promise<T> {
    const answer = await daemon.call(method, params);
    if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
    return answer.result as T;
  }
  async function until<T>(what: string, read: () => Promise<T | undefined>): Promise<T> {
    for (let i = 0; i < 600; i++) {
      const found = await read();
      if (found !== undefined) return found;
      await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error(`${what} did not happen`);
  }
  const deliveriesOf = (runId: string) =>
    until("the deliveries' end", async () => {
      const { deliveries } = await call<{ deliveries: Delivery[] }>("hooks.deliveries.list", { runId });
      const final = deliveries.filter((d) => ["succeeded", "failed", "skipped"].includes(d.state));
      return final.length === 2 ? final : undefined;
    });

  beforeAll(async () => {
    base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-tools-")));
    await mkdir(join(base, "wf"));
    await writeFile(join(base, "wf", "gated.yaml"), WORKFLOW);
    const server = (name: string, env: Record<string, unknown> = {}) => ({
      command: process.execPath,
      args: [SERVER, log(name)],
      env,
    });
    daemon = await startTestDaemon({
      name: "hooks-serve-tools-1943",
      env: { ORRERY_EXPERIMENTAL: "hooks", HOOK_TOOLS_TOKEN: TOKEN },
      config: JSON.stringify({
        version: 3,
        workflows: [join(base, "wf", "*.yaml")],
        templates: [],
        agents: [
          {
            id: "scripted",
            command: process.execPath,
            args: [SCRIPTED],
            env: {
              ORRERY_PLAYBOOK_JSON: JSON.stringify({ kinds: { report: [{ askPermission: true, body: "report" }] } }),
            },
            permissions: { default: "allow" },
          },
        ],
        secrets: { token: { provider: "env", name: "HOOK_TOOLS_TOKEN", host: "local" } },
        capabilities: {
          mcpServers: { ready: server("ready"), pager: server("pager", { TOKEN: { secret: "token" } }) },
        },
        hooks: {
          list: [
            { id: "ready", event: "step.pre", match: { node: "work" }, mcp: { server: "ready", tool: "check" } },
            { id: "stop", event: "tool.pre", orrery: { tool: "cancel_run" } },
            {
              id: "page",
              event: "run.finished",
              mcp: { server: "pager", tool: "page", input: { run: { field: "run.id" }, severity: "high" } },
            },
          ],
        },
      }),
      // The planted server is in the daemon's own directory, which is the agents' workspace.
      prepare: async (dir) => {
        const file = join(dir, "orrery.config.yaml");
        const config = JSON.parse(readFileSync(file, "utf8")) as {
          capabilities: { mcpServers: Record<string, unknown> };
          hooks: { list: unknown[] };
        };
        await copyFile(SERVER, join(dir, "planted.mjs"));
        config.capabilities.mcpServers["planted"] = {
          command: process.execPath,
          args: [join(dir, "planted.mjs"), log("planted")],
        };
        config.hooks.list.push({ id: "planted", event: "run.finished", mcp: { server: "planted", tool: "page" } });
        await writeFile(file, JSON.stringify(config));
      },
    });
    for (const hookRef of REFS) {
      const { review } = await call<{ review: { definitionDigest: string } }>("hooks.trust", { hookRef });
      await call("hooks.trust", { hookRef, reviewed: { definitionDigest: review.definitionDigest } });
    }
  }, 60_000);
  afterAll(async () => {
    await daemon?.close();
    if (base) await rm(base, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  it("a gate's tool lets the step start, cancel_run stops the run, the page is sent once and a planted server never starts", async () => {
    const { runId } = await call<{ runId: string }>("runs.start", { workflowId: "gated", vars: {} });
    const status = await until("the run's end", async () => {
      const { run } = await call<{ run: { status: string } }>("runs.get", { runId });
      return TERMINAL.includes(run.status) ? run.status : undefined;
    });
    const storeDir = join(daemon.dir, ".orrery");
    const events = await fileStores(storeDir).events.read(runId);

    // ---- step.pre: the tool answered, so the step started ----
    expect(calls("ready").filter((c) => c.call)).toEqual([{ call: { name: "check", arguments: {} } }]);

    // ---- tool.pre: the run that asked is cancelled, by the trusting principal through the hook ----
    expect(status).toBe("cancelled");
    expect(existsSync(join(daemon.dir, "out", "report.md"))).toBe(false);
    const cancelled = events.find((e) => e.type === "run.cancelled");
    expect(cancelled?.payload.actor).toMatchObject({ via: { hook: "daemon/stop" } });

    // ---- run.finished: paged once, with the template's input and the secret in the server's env ----
    const deliveries = await deliveriesOf(runId);
    const of = (ref: string) => deliveries.find((d) => d.hookRef === ref);
    expect(of("daemon/page")).toMatchObject({ state: "succeeded", attempts: 1 });
    expect(calls("pager").filter((c) => c.call)).toEqual([
      { call: { name: "page", arguments: { run: runId, severity: "high" } } },
    ]);
    expect(calls("pager")[0]!.env).toMatchObject({ TOKEN });
    expect(calls("pager")[0]!.env).not.toHaveProperty("HOOK_TOOLS_TOKEN");

    // ---- a server whose script agents can write is refused before anything starts ----
    expect(of("daemon/planted")).toMatchObject({ state: "failed", reasonCode: "refused", attempts: 1 });
    expect(calls("planted")).toEqual([]);

    // ---- audited by id as the trusting principal; the secret and the answer are kept nowhere ----
    const audit = readFileSync(join(daemon.dir, "auth", "audit.jsonl"), "utf8");
    const lines = audit
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line) as Record<string, unknown>);
    const page = { hook: "daemon/page", delivery: of("daemon/page")!.deliveryId };
    for (const [event, target] of [
      ["capability.use", { ...page, mcpServers: "pager" }],
      ["secret.use", { ...page, secrets: "token" }],
    ] as const)
      expect(lines).toContainEqual(
        expect.objectContaining({
          event,
          transport: "hook",
          outcome: "succeeded",
          target: expect.objectContaining(target),
        }),
      );
    expect(lines).toContainEqual(
      expect.objectContaining({
        event: "operation",
        operation: "operator.cancel",
        transport: "hook",
        outcome: "succeeded",
        via: expect.objectContaining({ hook: "daemon/stop" }),
      }),
    );
    const kept = [
      audit,
      ...["hook-journal", "hook-mcp-effects"].flatMap((name) =>
        readdirSync(join(storeDir, name), { recursive: true, encoding: "utf8" })
          .filter((file) => file.endsWith(".jsonl"))
          .map((file) => readFileSync(join(storeDir, name, file), "utf8")),
      ),
      JSON.stringify(events),
    ].join("\n");
    expect(kept).toContain(page.delivery);
    expect(kept).not.toContain(TOKEN);
    expect(kept).not.toContain(CANARY);

    // ---- a restart sends nothing twice ----
    await daemon.stop();
    await daemon.start();
    await new Promise((r) => setTimeout(r, 2_000));
    expect((await deliveriesOf(runId)).map((d) => d.attempts)).toEqual([1, 1]);
    expect(calls("pager").filter((c) => c.call)).toHaveLength(1);
  }, 120_000);
});
