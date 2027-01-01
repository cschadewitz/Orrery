/**
 * Hooks acceptance (#1948, H17): one end-to-end run of a real agent with hooks. Real Claude Code on
 * the Claude Agent SDK route, opened through the session factory a shipped daemon uses, with a
 * scripted local stand-in for the model (no account, key or spend), as `claude-sdk-acceptance.yml`
 * runs it. `hooks-acceptance.yml` installs the pinned Claude Code outside the workspace and sets
 * `ORRERY_CLAUDE_SDK_CLAUDE`; without it there is nothing to run.
 *
 * The hooks are constructed here, in the test harness only: a `tool.pre` gate (`HookToolGate`) over
 * the real trust store and the real command runner, and an observe dispatcher (`HookDispatcher`)
 * on the run's lifecycle bus with a signed `http` hook through the effect outbox. Nothing is wired
 * into `orrery serve`.
 *
 * The model asks for a Bash call that writes a marker in the workspace; Orrery's policy allows it,
 * so the owner's `tool.pre` hook decides:
 * - a hook that answers `deny`: the marker never appears, the call's `agent.permission` is
 *   `gate:deny:hook` naming the hook, and `hook.ran` is in the run's log;
 * - a hook that answers `continue`: the call runs only where the hook's end counts (a pid
 *   namespace's, or a Job Object's); on any other host the answer is not counted and the call is denied (fail closed);
 * - the observe hook receives `run.finished` once, signed, and its delivery ends `succeeded`.
 */
import { createHmac } from "node:crypto";
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import {
  AgentSpecSchema,
  hookCommandVariables,
  HookDefinitionSchema,
  hookRef,
  hookSourceId,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type DeclaredHook,
  type OrreryEvent,
} from "@orrery/core";
import { AgentRegistry, hookCompletionAccepted, hookContainment, hookProcessSlots, LocalHost } from "@orrery/agents";
import {
  HookDispatcher,
  HookHttpEffects,
  HookToolGate,
  LifecycleBus,
  LocalWorkspaceProvider,
  Orchestrator,
} from "@orrery/engine";
import {
  EffectOutbox,
  HOOK_EFFECT_OUTBOX_DIR,
  HookHttpEffectRecordSchema,
  JsonlDurableInbox,
  memoryStores,
  openHookJournal,
  openHookTrustStore,
} from "@orrery/store";
import { makeSessionFactory } from "../src/bootstrap.js";

const CLAUDE = process.env["ORRERY_CLAUDE_SDK_CLAUDE"];
const HOST = hookContainment();
/** Whether a command hook's answer counts here: a pid namespace's end or a Job Object's. */
const COUNTS =
  HOST.containment !== undefined &&
  hookCompletionAccepted({ completion: HOST.containment.best, assurance: HOST.containment.assurance });
// Synthetic: no real credential.
const SIGNING = "SYNTHETIC-SIGNING-1948-e2e-q7uL2iO9lX4u";
const DAEMON = { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.131" };

type Block = { type: string; text?: string; content?: unknown };
type Message = { role: string; content: string | Block[] };

/** A Messages endpoint: a prompt line `CALL:{...}` is answered with that tool call, then "done: <result>". */
function modelStandIn(): Promise<{ server: Server; url: string }> {
  let n = 0;
  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (d: Buffer) => (body += d.toString()));
    req.on("end", () => {
      if (!req.url?.startsWith("/v1/messages") || req.url.includes("count_tokens")) {
        res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ input_tokens: 1 }));
        return;
      }
      const request = JSON.parse(body) as { model: string; messages: Message[]; tools?: unknown[] };
      const blocks = (m: Message): Block[] =>
        typeof m.content === "string" ? [{ type: "text", text: m.content }] : m.content;
      const userText = request.messages
        .filter((m) => m.role === "user")
        .flatMap(blocks)
        .filter((b) => b.type === "text")
        .map((b) => b.text ?? "")
        .join("\n");
      const main = (request.tools?.length ?? 0) > 0;
      const result = blocks(request.messages.at(-1)!).find((b) => b.type === "tool_result");
      const match = /CALL:(\{.*\})/.exec(userText);
      const call = main && !result && match ? (JSON.parse(match[1]!) as { name: string; input: unknown }) : undefined;
      const id = `msg_${++n}`;
      const events: [string, unknown][] = [
        [
          "message_start",
          {
            type: "message_start",
            message: {
              id,
              type: "message",
              role: "assistant",
              model: request.model,
              content: [],
              stop_reason: null,
              stop_sequence: null,
              usage: { input_tokens: 1, output_tokens: 1 },
            },
          },
        ],
      ];
      if (call)
        events.push(
          [
            "content_block_start",
            {
              type: "content_block_start",
              index: 0,
              content_block: { type: "tool_use", id: `toolu_${n}`, name: call.name, input: {} },
            },
          ],
          [
            "content_block_delta",
            {
              type: "content_block_delta",
              index: 0,
              delta: { type: "input_json_delta", partial_json: JSON.stringify(call.input) },
            },
          ],
        );
      else {
        const text = `done: ${result ? JSON.stringify(result.content) : ""}`.slice(0, 2000);
        events.push(
          ["content_block_start", { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } }],
          ["content_block_delta", { type: "content_block_delta", index: 0, delta: { type: "text_delta", text } }],
        );
      }
      events.push(
        ["content_block_stop", { type: "content_block_stop", index: 0 }],
        [
          "message_delta",
          {
            type: "message_delta",
            delta: { stop_reason: call ? "tool_use" : "end_turn", stop_sequence: null },
            usage: { output_tokens: 1 },
          },
        ],
        ["message_stop", { type: "message_stop" }],
      );
      res.writeHead(200, { "content-type": "text/event-stream" });
      for (const [event, data] of events) res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
      res.end();
    });
  });
  return new Promise((resolve) =>
    server.listen(0, "127.0.0.1", () =>
      resolve({ server, url: `http://127.0.0.1:${(server.address() as AddressInfo).port}` }),
    ),
  );
}

describe.runIf(CLAUDE !== undefined && process.platform === "linux")(
  `hooks end to end on a real Claude Code (#1948; ${HOST.containment?.kind ?? HOST.refusal?.code})`,
  () => {
    let root: string;
    let model: Awaited<ReturnType<typeof modelStandIn>>;
    const received: { headers: IncomingMessage["headers"]; body: Buffer }[] = [];
    let sink: Server;
    let sinkUrl: string;

    beforeAll(async () => {
      vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
      vi.stubEnv("HOOK_E2E_SIGNING", SIGNING);
      root = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-e2e-")));
      await mkdir(join(root, "claude-config"), { recursive: true });
      model = await modelStandIn();
      sink = createServer((req, res) => {
        const chunks: Buffer[] = [];
        req.on("data", (c: Buffer) => chunks.push(c));
        req.on("end", () => {
          received.push({ headers: req.headers, body: Buffer.concat(chunks) });
          res.writeHead(204).end();
        });
      });
      await new Promise<void>((resolve) => sink.listen(0, "127.0.0.1", resolve));
      sinkUrl = `http://127.0.0.1:${(sink.address() as AddressInfo).port}/hook`;
    });
    afterAll(async () => {
      vi.unstubAllEnvs();
      model.server.close();
      sink.closeAllConnections();
      sink.close();
      await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    });

    /** One run of a one-step workflow whose agent asks for a Bash call, with `answer` from the tool.pre hook. */
    async function run(answer: "deny" | "continue") {
      const dir = join(root, answer);
      const configDir = join(dir, "config");
      const storeDir = join(dir, "store");
      const workspace = join(dir, "workspace");
      await mkdir(join(configDir, "hooks"), { recursive: true });
      await mkdir(workspace, { recursive: true });
      const marker = join(workspace, "marker.txt");
      const seen = join(dir, "envelope.json");
      const program = join(configDir, "hooks", "guard.sh");
      await writeFile(program, `#!/bin/sh\ncat > "$1"\nprintf '%s' "$2"\n`);
      await chmod(program, 0o755);

      const origin = { scope: "daemon" } as const;
      const declare = (definition: Record<string, unknown>): DeclaredHook => {
        const parsed = HookDefinitionSchema.parse(definition);
        return { origin, sourceId: hookSourceId(origin), ref: hookRef(origin, parsed.id), definition: parsed };
      };
      const guard = declare({
        id: "guard",
        event: "tool.pre",
        command: {
          program: "${ORRERY_HOOKS_DIR}/guard.sh",
          interpreter: "/bin/sh",
          args: [seen, JSON.stringify({ decision: answer, ...(answer === "deny" ? { reason: "not here" } : {}) })],
        },
      });
      const notify = declare({
        id: "notify",
        event: "run.finished",
        http: { url: sinkUrl, signingKey: { secret: "sign" } },
      });
      const variables = hookCommandVariables(configDir, "posix");
      const roots = [{ source: "workspace.root" as const, path: workspace }];

      // The owner reviews and trusts both hooks: two explicit acts.
      const trust = openHookTrustStore(storeDir);
      for (const hook of [guard, notify]) {
        const subject = { hook, variables, roots };
        await trust.trust({ ...subject, reviewed: await trust.inspect(subject), by: "owner" });
      }

      const stores = memoryStores();
      const agent = AgentSpecSchema.parse({
        id: "claude",
        driver: "claude-agent-sdk",
        command: CLAUDE,
        roles: ["builder"],
        env: {
          ANTHROPIC_BASE_URL: model.url,
          ANTHROPIC_API_KEY: "sk-orrery-1948-test",
          CLAUDE_CONFIG_DIR: join(root, "claude-config"),
          CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
        },
        permissions: { rules: [{ match: { kind: "execute", titlePattern: "orrery-1948" }, decision: "allow" }] },
      });
      const call = JSON.stringify({
        name: "Bash",
        input: { command: `echo orrery-1948 > ${marker}`, description: "orrery-1948 marker" },
      });
      const workflow = parseWorkflow(`
id: gated
name: Gated
version: "1"
start: s
nodes:
  s: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: |
      Write the marker.
      CALL:${call}
  e: { type: end, outcome: success }
edges:
  - { from: s, to: build }
  - { from: build, to: e }
`);
      const ran: unknown[] = [];
      const orchestrator = new Orchestrator({
        stores,
        agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(agent),
        workflows: new WorkflowRegistry().register(workflow),
        templates: new TemplateRegistry(),
        workspaceProvider: new LocalWorkspaceProvider(workspace),
        sessionFactory: makeSessionFactory(
          { configDir: join(dir, "orrery"), storeDir: ".orrery", experimental: () => ({ "claude-agent-sdk": true }) },
          () => Promise.reject(new Error("ACP opened")),
        ),
        logger: silentLogger,
        toolHooks: ({ rc, step }) =>
          new HookToolGate({
            hooks: [guard],
            variables,
            context: () => {
              const s = step();
              return {
                run: { id: rc.id, rootRunId: rc.id, workflowId: "gated", workflowVersion: "1" },
                step: {
                  id: s.id,
                  nodeId: s.nodeId,
                  nodeType: "agent",
                  attempt: s.attempt,
                  agentId: "claude",
                  hostId: "local",
                },
                secrets: rc,
              };
            },
            trust,
            writableRoots: async () => roots,
            daemon: DAEMON,
            workspaceRoot: workspace,
            slots: hookProcessSlots(2),
            ran: async (_runId, payload) => {
              ran.push(payload);
              await rc.emit({ type: "hook.ran", payload });
            },
          }),
      });

      // The observe side: the run's lifecycle bus, and a dispatcher on it with a durable, signed http hook.
      const bus = new LifecycleBus({ events: stores.events }).start();
      const dispatcher = new HookDispatcher({
        journal: openHookJournal(storeDir),
        trust,
        scope: async (event) => ({
          hooks: [notify],
          variables,
          allowedUrls: ["http://127.0.0.1:*/*"],
          ...((event as { runId?: string }).runId
            ? {
                run: {
                  run: {
                    id: (event as { runId: string }).runId,
                    rootRunId: (event as { runId: string }).runId,
                    workflowId: "gated",
                    workflowVersion: "1",
                  },
                  secrets: { redactSecrets: <T>(v: T) => v },
                },
              }
            : {}),
        }),
        writableRoots: async () => roots,
        replay: (l) => bus.replay(l),
        daemon: DAEMON,
        workspaceRoot: workspace,
        bootId: "boot-1",
        slots: hookProcessSlots(2),
        secrets: {
          catalog: { sign: { host: "local", provider: "env", name: "HOOK_E2E_SIGNING" } },
          hostId: "local",
          authorize: async () => undefined,
        },
        http: {
          effects: new HookHttpEffects(
            new EffectOutbox(new JsonlDurableInbox(join(storeDir, HOOK_EFFECT_OUTBOX_DIR), HookHttpEffectRecordSchema)),
            () => new Date().toISOString(),
          ),
        },
      });
      bus.subscribe(dispatcher.consumer());

      const before = received.length;
      const state = await orchestrator.startAndRun({ workflowId: "gated" });
      const events = await orchestrator.events(state.run.id);
      await bus.settled();
      await dispatcher.settled();
      const journal = openHookJournal(storeDir);
      const deliveries = (await Promise.all((await journal.list()).map((id) => journal.deliveries(id)))).flat();
      await dispatcher.close();
      bus.close();
      return { state, events, ran, marker, seen, deliveries, requests: received.slice(before) };
    }

    const permissions = (events: OrreryEvent[]) =>
      events.filter((e) => e.type === "agent.permission").map((e) => e.payload as Record<string, unknown>);

    const observed = (r: Awaited<ReturnType<typeof run>>) => {
      expect(r.requests).toHaveLength(1);
      const [request] = r.requests;
      const envelope = JSON.parse(request!.body.toString("utf8")) as { event: string; deliveryId: string };
      expect(envelope.event).toBe("run.finished");
      expect(request!.headers["orrery-delivery"]).toBe(envelope.deliveryId);
      expect(request!.headers["orrery-signature"]).toBe(
        `sha256=${createHmac("sha256", SIGNING).update(request!.body).digest("hex")}`,
      );
      expect(r.deliveries.filter((d) => d.event === "run.finished")).toMatchObject([
        { state: "succeeded", attempts: 1, deliveryId: envelope.deliveryId },
      ]);
    };

    it("a hook's deny stops the real agent's call: nothing runs, the hook is named", async () => {
      const r = await run("deny");
      expect(existsSync(r.marker)).toBe(false);
      expect(permissions(r.events)).toContainEqual(
        // The SDK route decides in Claude's PreToolUse gate: `gate:deny:hook`.
        expect.objectContaining({
          decision: "gate:deny:hook",
          rule: expect.objectContaining({ hooks: [{ hookRef: "daemon/guard", hookId: "guard", decision: "deny" }] }),
        }),
      );
      expect(r.events.some((e) => e.type === "hook.ran")).toBe(true);
      if (HOST.containment) {
        // The hook read the envelope from stdin: the call, never the marker's bytes on argv.
        const envelope = JSON.parse(await readFile(r.seen, "utf8")) as { event: string; payload: { tool: string } };
        expect(envelope).toMatchObject({ event: "tool.pre", payload: { tool: "Bash" } });
      }
      observed(r);
    }, 180_000);

    it(`a hook's continue ${COUNTS ? "lets the call run (its end counts)" : "is not counted: the call is denied (its end does not)"}`, async () => {
      const r = await run("continue");
      expect(existsSync(r.marker)).toBe(COUNTS);
      const decided = permissions(r.events).map((p) => p.decision);
      expect(decided).toHaveLength(1);
      if (COUNTS) expect(decided[0]).not.toMatch(/deny/);
      else expect(decided[0]).toBe("gate:deny:hook");
      observed(r);
    }, 180_000);
  },
);
