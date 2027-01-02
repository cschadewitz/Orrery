/**
 * Can a model write a whole workflow graph in one piece? (#2441, step 1 of one-off workflows,
 * #2440.) A session gets six plain tasks, one at a time, the graph format, and one tool that checks
 * a complete graph. It has two tries at each. `docs/one-off-graphs.md` holds the result.
 *
 * Three ways, over the same code (`one-off-graph-authoring.ts`):
 *
 * - **Always**: the check over the hand-written graphs and the six tasks with a scripted
 *   session. No Claude Code, key or network.
 * - **Stand-in**, with `ORRERY_CLAUDE_SDK_CLAUDE` naming a Claude Code: the coordinator's real
 *   route (the Claude Agent SDK opened tool-only, #1904) and the capped proxy, before a scripted
 *   local model. No key, no spend. `memory-live-acceptance.yml` runs it on pull requests.
 * - **Live**, with `ORRERY_ONE_OFF_GRAPHS_LIVE=1` as well: the same against a real model. It runs
 *   only behind the capped proxy (`live-model-proxy.ts`), so without a key file
 *   (`ORRERY_ONE_OFF_GRAPHS_LIVE_KEY_FILE`, read and removed at once) it fails before any agent
 *   starts. `ORRERY_ONE_OFF_GRAPHS_LIVE_MODEL` names the model (`claude-haiku-5-5`), `_MAX_CALLS`
 *   (30) and `_MAX_USD` ($3, the proxy's own estimate at Claude Opus 5.5's list prices) bound it,
 *   `_USAGE_FILE` gets what it spent, `_RECORD_FILE` every graph with its problems, as JSON, and
 *   `_SUMMARY_FILE` the table. It fails if fewer than five of the six graphs pass (valid, with the
 *   structure the task asks for) by the second try, after writing those.
 */
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer, type Server } from "node:http";
import { homedir, hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LocalHost } from "@orrery/agents";
import { AgentSpecSchema, consoleLogger, ONE_OFF_GRAPH_FORMAT, oneOffDefinition } from "@orrery/core";
import { startDryRun } from "@orrery/engine";
import { scriptedCoordinatorFactory } from "@orrery/testing";
import { makeSessionFactory } from "../src/bootstrap.js";
import { harness } from "../../engine/test/helpers.js";
import { redactionProblems } from "../../daemon/test/coordinator-views-recording.js";
import { listen, liveProxy, liveUsageLine, readBody, readLiveKeyFile, spentUsd } from "./live-model-proxy.js";
import { authorGraphs, CHECK_SERVER, CHECK_TOOL, summaryTable, tally } from "./one-off-graph-authoring.js";
import { checkOneOffGraph } from "./one-off-graph-check.js";
import { ONE_OFF_TASKS, TASK_CONTEXT } from "./one-off-graph-tasks.js";

const LIVE = process.env.ORRERY_ONE_OFF_GRAPHS_LIVE === "1";
const CLAUDE = process.env.ORRERY_CLAUDE_SDK_CLAUDE;
const LIVE_MODEL = process.env.ORRERY_ONE_OFF_GRAPHS_LIVE_MODEL ?? "claude-haiku-5-5";
const LIVE_MAX_CALLS = Number(process.env.ORRERY_ONE_OFF_GRAPHS_LIVE_MAX_CALLS ?? "30");
const LIVE_MAX_USD = Number(process.env.ORRERY_ONE_OFF_GRAPHS_LIVE_MAX_USD ?? "3");
/** A whole graph is one tool call, so an answer is longer than the other live cases' 4096. */
const LIVE_MAX_TOKENS = 8192;
const LIVE_UPSTREAM = process.env.ORRERY_ONE_OFF_GRAPHS_LIVE_UPSTREAM ?? "https://api.anthropic.com";

type Graph = { nodes: Record<string, Record<string, unknown>>; edges: Record<string, unknown>[] };
const example = (id: string) =>
  structuredClone(ONE_OFF_TASKS.find((t) => t.id === id)!.example) as unknown as Graph & Record<string, unknown>;
const problems = (graph: unknown) => checkOneOffGraph(graph, TASK_CONTEXT).problems;

/** A mistake a model could make: the gate's edges test `condition`, which is not a field. */
function brokenGate() {
  const graph = example("gate");
  graph.edges = graph.edges.map(({ when, ...rest }) => (when === undefined ? rest : { ...rest, condition: when }));
  return graph;
}

describe("the one-off graph check (#2441)", () => {
  it.each(ONE_OFF_TASKS.map((t) => [t.id, t] as const))("takes the hand-written graph for %s", (_, task) => {
    const { graph, ...rest } = checkOneOffGraph(task.example, TASK_CONTEXT);
    expect(rest).toEqual({ problems: [], warnings: [] });
    expect(task.shaped(graph!)).toBe(true);
  });

  it("lets a model name the workflow, which Orrery does itself", () => {
    const named = { ...example("straight"), id: "Mine!", version: 2, name: "Mine", description: "x" };
    expect(problems(named)).toEqual([]);
  });

  it("takes the example the format shows", () => {
    const shown = ONE_OFF_GRAPH_FORMAT.slice(ONE_OFF_GRAPH_FORMAT.lastIndexOf("\n") + 1);
    expect(problems(JSON.parse(shown))).toEqual([]);
  });

  // Listing a file is not enough for the agent to get it (#2770), so this reads what would be sent.
  it("shows a later step the file an earlier one made, in the example the format shows", async () => {
    const shown = ONE_OFF_GRAPH_FORMAT.slice(ONE_OFF_GRAPH_FORMAT.lastIndexOf("\n") + 1);
    const { graph } = checkOneOffGraph(JSON.parse(shown), TASK_CONTEXT);
    const { dir, orchestrator } = await harness({ turns: [] } as never);
    closers.push(() => rm(dir, { recursive: true, force: true }));
    const run = await startDryRun(orchestrator, { definition: oneOffDefinition(graph!, { id: "example", task: "x" }) });
    await run.done;
    const check = run.simulatedPrompts().prompts.find((prompt) => prompt.nodeId === "check")!;
    expect(check.text).toContain("Dry-run placeholder for the generic of step 'tidy'");
  });

  it("names the field a step got wrong, inside a loop's body too", () => {
    const graph = example("review-loop") as unknown as {
      nodes: { rounds: { body: { graph: Graph } } & Record<string, unknown> };
    };
    delete graph.nodes.rounds.body.graph.nodes.build!.agent;
    graph.nodes.rounds.body.graph.nodes.check!.type = "task";
    expect(problems(graph)).toEqual([
      { path: "graph.nodes.rounds.body.graph.nodes.build.agent", message: expect.stringMatching(/./) },
      {
        path: "graph.nodes.rounds.body.graph.nodes.check.type",
        message: expect.stringContaining("agent, decision, gate"),
      },
    ]);
  });

  it("refuses a field that would be ignored, rather than run something else", () => {
    expect(problems(brokenGate())).toContainEqual({
      path: "graph.edges[2].condition",
      message: "is not a field Orrery reads here",
    });
  });

  it("refuses an agent, role or published workflow that does not exist", () => {
    const graph = example("published");
    graph.nodes.typos!.agent = { role: "typist" };
    graph.nodes.notes!.workflow = "notes";
    expect(problems(graph).map((p) => p.path)).toEqual(["graph.nodes.typos.agent", "graph.nodes.notes.workflow"]);
  });

  it.each([
    ["a plugin step", { type: "custom:plan-register" }, "graph.nodes.typos.type"],
    [
      "a command step",
      { type: "agent", agent: { role: "builder" }, command: { run: ["ls"] } },
      "graph.nodes.typos.command",
    ],
    [
      "a code review step",
      { type: "agent", agent: { role: "builder" }, review: { target: "uncommitted-changes" } },
      "graph.nodes.typos.review",
    ],
    [
      "a secret",
      { type: "agent", agent: { role: "builder" }, prompt: "x", secretEnv: { TOKEN: "token" } },
      "graph.nodes.typos.secretEnv",
    ],
    [
      "a workflow picked while the run goes",
      { type: "parallel", forEach: { items: "vars.list", workflow: "item.workflow" } },
      "graph.nodes.typos.forEach.workflow",
    ],
  ])("refuses %s", (_, node, path) => {
    const graph = example("published");
    graph.nodes.typos = node;
    expect(problems(graph)).toContainEqual({
      path,
      message: expect.stringContaining("a one-off workflow cannot"),
    });
  });

  it.each([["text"], [null], [undefined], [[]], [{}], [{ start: "s", nodes: [], edges: {} }]])(
    "answers %j with problems, never an error",
    (graph) => expect(problems(graph).length).toBeGreaterThan(0),
  );
});

describe("six tasks with a scripted session (#2441)", () => {
  it("counts first tries, second tries, failures and tasks with no graph", async () => {
    const send = (graph: unknown) => ({ call: CHECK_TOOL, arguments: { graph } });
    const answers: Record<string, unknown[]> = {
      gate: [brokenGate(), example("gate")],
      // A third try is refused, though this graph would pass.
      parallel: [{}, {}, example("parallel")],
      decision: [],
    };
    const results = await authorGraphs((task, server) =>
      scriptedCoordinatorFactory({ turns: [(answers[task.id] ?? [task.example]).map(send)] })({
        host: new LocalHost({ id: "local", type: "local" }),
        agent: AgentSpecSchema.parse({ id: "coord", command: "scripted" }),
        cwd: tmpdir(),
        localMcpServers: [server],
      }),
    );
    expect(results.map((r) => [r.task, r.outcome, r.tries.length])).toEqual([
      ["straight", "first", 1],
      ["review-loop", "first", 1],
      ["parallel", "invalid", 2],
      ["gate", "second", 2],
      ["decision", "no-graph", 0],
      ["published", "first", 1],
    ]);
    expect(tally(results)).toEqual({ tasks: 6, first: 3, second: 1, passed: 4, valid: 4, keepFormat: false });
    expect(summaryTable(results)).toContain("Fewer than 5");
  });

  it("does not keep the format for valid graphs that are not what was asked", async () => {
    // The same straight line, valid every time, whatever the task.
    const line = example("straight");
    const results = await authorGraphs((_, server) =>
      scriptedCoordinatorFactory({ turns: [[{ call: CHECK_TOOL, arguments: { graph: line } }]] })({
        host: new LocalHost({ id: "local", type: "local" }),
        agent: AgentSpecSchema.parse({ id: "coord", command: "scripted" }),
        cwd: tmpdir(),
        localMcpServers: [server],
      }),
    );
    expect(results.map((r) => r.outcome)).toEqual(["first", ...Array<string>(5).fill("wrong-shape")]);
    expect(tally(results)).toEqual({ tasks: 6, first: 1, second: 0, passed: 1, valid: 6, keepFormat: false });
  });

  it("does not count a step the run cannot reach, or a gate whose answer changes nothing", () => {
    const shaped = (id: string, graph: unknown) => {
      const { problems: found, graph: read } = checkOneOffGraph(graph, TASK_CONTEXT);
      expect(found).toEqual([]);
      return ONE_OFF_TASKS.find((t) => t.id === id)!.shaped(read!);
    };
    const unreachable = example("gate");
    unreachable.edges = unreachable.edges.map((e) => (e.from === "plan" ? { from: "plan", to: "rename" } : e));
    expect(shaped("gate", unreachable)).toBe(false);
    const ignored = example("gate");
    ignored.edges = ignored.edges.map((e) => (e.to === "stopped" ? { ...e, to: "rename" } : e));
    expect(shaped("gate", ignored)).toBe(false);
  });

  it("ends a task whose session fails, and goes on", async () => {
    const results = await authorGraphs(() => Promise.reject(new Error("no session")));
    expect(results.map((r) => [r.outcome, r.turn])).toEqual(ONE_OFF_TASKS.map(() => ["no-graph", "failed: error"]));
  });
});

/**
 * What a live run keeps, as text. Claude Code tells the model its working directory and a graph may repeat
 * it: that is a temporary directory of this test, so it is written as `<temp>` and not taken for a leak.
 */
const keptText = (kept: string, root: string) => kept.replaceAll(root, "<temp>");

describe("what a live run keeps (#2441)", () => {
  const secrets = { key: "sk-orrery-2441-key", root: "/tmp/orrery-2441-x", home: "/home/someone" };
  const kept = (prompt: string) => keptText(JSON.stringify({ prompt }), secrets.root);

  it("writes the test's own directory as <temp>", () => {
    const text = kept(`Write ${secrets.root}/straight/summary.md.`);
    expect(text).toBe('{"prompt":"Write <temp>/straight/summary.md."}');
    expect(redactionProblems(text, secrets)).toEqual([]);
  });

  it("still finds the key and the home directory", () => {
    expect(redactionProblems(kept(`${secrets.key} ${secrets.home}`), secrets)).toEqual(["key", "home"]);
  });
});

/** A local model that answers each task with its hand-written graph, the gate's only after a broken one. */
async function graphModel(): Promise<{ server: Server; url: string; formats: string[] }> {
  const formats: string[] = [];
  let n = 0;
  const server = createServer((req, res) => {
    void readBody(req).then((body) => {
      const request = JSON.parse(body) as {
        model: string;
        messages: { role: string; content: unknown }[];
        tools?: { name: string; input_schema?: { properties?: { graph?: { description?: string } } } }[];
      };
      const tool = request.tools?.find((t) => t.name === `mcp__${CHECK_SERVER}__${CHECK_TOOL}`);
      const said = JSON.stringify(request.messages);
      const task = ONE_OFF_TASKS.find((t) => said.includes(JSON.stringify(t.ask).slice(1, -1)));
      const answered = said.split('"tool_result"').length - 1;
      if (tool) formats.push(tool.input_schema?.properties?.graph?.description ?? "");
      const broken = task?.id === "gate" && answered === 0;
      const graph = !tool || !task || answered > (task.id === "gate" ? 1 : 0) ? undefined : task.example;
      const events: [string, Record<string, unknown>][] = [
        [
          "message_start",
          {
            message: {
              id: `msg_${++n}`,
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
        [
          "content_block_start",
          {
            index: 0,
            content_block: graph
              ? { type: "tool_use", id: `toolu_${n}`, name: tool!.name, input: {} }
              : { type: "text", text: "" },
          },
        ],
        [
          "content_block_delta",
          {
            index: 0,
            delta: graph
              ? { type: "input_json_delta", partial_json: JSON.stringify({ graph: broken ? brokenGate() : graph }) }
              : { type: "text_delta", text: "Checked." },
          },
        ],
        ["content_block_stop", { index: 0 }],
        [
          "message_delta",
          { delta: { stop_reason: graph ? "tool_use" : "end_turn", stop_sequence: null }, usage: { output_tokens: 1 } },
        ],
        ["message_stop", {}],
      ];
      res.writeHead(200, { "content-type": "text/event-stream" });
      for (const [type, data] of events) res.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`);
      res.end();
    });
  });
  return { server, url: await listen(server), formats };
}

const closers: (() => Promise<unknown> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator,claude-agent-sdk");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

/** The six tasks on the coordinator's route: Claude Code, tool-only, talking only to the capped proxy. */
async function onClaudeCode(key: string, upstream: string) {
  const root = await mkdtemp(join(tmpdir(), "orrery-2441-"));
  closers.push(() => rm(root, { recursive: true, force: true }));
  const proxy = await liveProxy(key, {
    maxCalls: LIVE_MAX_CALLS,
    maxUsd: LIVE_MAX_USD,
    maxTokens: LIVE_MAX_TOKENS,
    upstream,
  });
  closers.push(() => void proxy.server.close());
  const claudeConfig = join(root, "claude-config");
  await mkdir(claudeConfig);
  const agent = AgentSpecSchema.parse({
    id: "coord",
    driver: "claude-agent-sdk",
    command: CLAUDE,
    permissions: { default: "deny", rules: [] },
    env: {
      ANTHROPIC_BASE_URL: proxy.url,
      ANTHROPIC_API_KEY: "sk-orrery-2441-placeholder",
      CLAUDE_CONFIG_DIR: claudeConfig,
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
      ANTHROPIC_MODEL: LIVE_MODEL,
      ANTHROPIC_SMALL_FAST_MODEL: LIVE_MODEL,
    },
  });
  const sessions = makeSessionFactory({
    configDir: root,
    storeDir: ".orrery",
    experimental: () => ({ "claude-agent-sdk": true }),
  });
  const results = await authorGraphs(async (task, server) => {
    const cwd = join(root, task.id);
    await mkdir(cwd);
    return sessions({
      host: new LocalHost({ id: "local", type: "local" }),
      agent,
      cwd,
      ownTools: "none",
      localMcpServers: [server],
      askPermission: async () => undefined,
      logger: consoleLogger("warn"),
    });
  });
  return { results, usage: proxy.usage, secrets: { key, proxy: proxy.url, root, home: homedir(), host: hostname() } };
}

const hasClaude = CLAUDE !== undefined && process.platform !== "win32";

describe.runIf(hasClaude && !LIVE)("six tasks on Claude Code with a stand-in model (#2441)", () => {
  it("shows the model the whole format and takes a graph on the second try", { timeout: 5 * 60_000 }, async () => {
    const model = await graphModel();
    closers.push(() => void model.server.close());
    const { results, usage } = await onClaudeCode("stand-in", model.url);
    expect(results.map((r) => [r.task, r.outcome, r.turn])).toEqual(
      ONE_OFF_TASKS.map((t) => [t.id, t.id === "gate" ? "second" : "first", "end_turn"]),
    );
    // Claude Code passes the whole format on.
    expect(new Set(model.formats)).toEqual(new Set([ONE_OFF_GRAPH_FORMAT]));
    expect([usage.refusals, usage.breaches]).toEqual([[], []]);
    console.warn(liveUsageLine(LIVE_MODEL, usage));
  });
});

describe.runIf(LIVE)("six tasks with a real Claude (#2441, opt-in)", () => {
  it("writes at least five of six graphs that pass by the second try", { timeout: 25 * 60_000 }, async () => {
    let key: string | undefined;
    try {
      key = readLiveKeyFile(process.env.ORRERY_ONE_OFF_GRAPHS_LIVE_KEY_FILE);
    } catch {
      // Said below, without the file's path or contents.
    }
    if (key === undefined) throw new Error("the live case runs only behind its capped proxy: it needs a key file");
    if (!hasClaude) throw new Error("ORRERY_CLAUDE_SDK_CLAUDE must name a Claude Code, on Linux or macOS");
    const { results, usage, secrets } = await onClaudeCode(key, LIVE_UPSTREAM);
    const counts = tally(results);
    const write = async (variable: string, text: string) => {
      const out = process.env[`ORRERY_ONE_OFF_GRAPHS_LIVE_${variable}`];
      if (out) await writeFile(out, text);
    };
    await write("USAGE_FILE", liveUsageLine(LIVE_MODEL, usage));
    // Numbers only, and said first: a record that may not be kept must not take the result with it.
    console.warn(liveUsageLine(LIVE_MODEL, usage), JSON.stringify(counts));
    const table = keptText(summaryTable(results), secrets.root);
    const record = {
      issue: 2441,
      recordedAt: new Date().toISOString(),
      model: LIVE_MODEL,
      claudeCode: process.env.CLAUDE_CODE_VERSION,
      format: ONE_OFF_GRAPH_FORMAT,
      counts,
      results,
      usage: { calls: usage.calls, refused: usage.refused, usd: spentUsd(usage) },
    };
    const text = keptText(`${JSON.stringify(record, null, 2)}\n`, secrets.root);
    expect(redactionProblems(text + table, secrets), "what the record would give away").toEqual([]);
    await write("RECORD_FILE", text);
    await write("SUMMARY_FILE", table);
    console.warn(table);
    // A refused or failed call says nothing about what the model can write.
    expect([usage.refusals, usage.breaches], liveUsageLine(LIVE_MODEL, usage)).toEqual([[], []]);
    expect(results.map((r) => r.turn)).toEqual(ONE_OFF_TASKS.map(() => "end_turn"));
    expect(counts.keepFormat, table).toBe(true);
  });
});
