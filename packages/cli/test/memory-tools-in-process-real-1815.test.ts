/**
 * Project memory's tools as a real Claude Code (Claude Agent SDK route) and a real Codex (app-server
 * route) meet them (#1815): the compiled daemon with project memory and both drivers on, notes written
 * over its own RPC, runs admitted as the app admits them, and a scripted local stand-in for each
 * model, so no account, key or spend is involved. `ORRERY_CLAUDE_SDK_CLAUDE` names the pinned Claude
 * Code (`claude-sdk-acceptance.yml`) and `ORRERY_CODEX_BIN` the pinned Codex
 * (`codex-app-server-protocol.yml`); each route runs where its program is named. Needs the compiled
 * daemon (`pnpm exec tsc -b tsconfig.build.json`).
 *
 * What is observed, from what the agent program actually sent its model:
 * - `memory_search` is offered from the start under the shipped default policy, and runs without
 *   asking anyone;
 * - a note the brief left out for its budget is found by a phrase in it, while a note of another
 *   repository with the same phrase, and a private one, are not;
 * - the call is recorded on the step as `orrery-memory: memory_search`;
 * - a rule that denies it refuses it, in words an empty search does not use;
 * - with `memory.search` off the tool is not offered.
 */
import { randomUUID } from "node:crypto";
import { cp, mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { MEMORY_TOOL_POLICY_REFUSALS } from "@orrery/agents";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { modelStandIn as claudeModel } from "./claude-model-stand-in.js";
import { modelStandIn as codexModel } from "./codex-model-stand-in.js";

const CLAUDE = process.env["ORRERY_CLAUDE_SDK_CLAUDE"];
const CODEX = process.env["ORRERY_CODEX_BIN"];
const RUN_MS = 120_000;

const tag = randomUUID().slice(0, 8);
const PINNED = `pinned-canary-${tag}`;
const FOUND = `found-canary-${tag}`;
const OTHER_REPO = `other-repo-canary-${tag}`;
const PRIVATE = `private-canary-${tag}`;
const PHRASE = "heliotrope release codename";
/** Too long for the brief's budget below, so only a search can find the note that holds it. */
const FILLER = "This note is long on purpose so that it cannot fit the brief's budget. ".repeat(8);
const REPO_A = "https://github.com/acme/memory-1815-a";
const REPO_B = "https://github.com/acme/memory-1815-b";

/** One route's model, as the cases use it. */
interface Model {
  /** The agent's spec, without its permissions. */
  agent: Record<string, unknown>;
  /** The step's prompt, for a model that calls `memory_search` once with `PHRASE`. */
  prompt: string;
  /** Everything the program sent the model since `reset`, as text. */
  sent: () => string;
  /** Whether the first turn's request offered the tool by its own name. */
  offered: () => boolean;
  reset: () => void;
  close: () => void;
}

async function claude(): Promise<Model> {
  const model = await claudeModel();
  const tool = "mcp__orrery__memory_search";
  return {
    agent: {
      driver: "claude-agent-sdk",
      command: CLAUDE,
      env: {
        ANTHROPIC_BASE_URL: model.url,
        ANTHROPIC_API_KEY: "sk-orrery-1815-test",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
      },
    },
    prompt: `CALL:${JSON.stringify({ name: tool, input: { query: PHRASE } })}`,
    sent: () => JSON.stringify(model.requests),
    offered: () => model.requests[0]?.tools?.some((t) => t.name === tool) === true,
    reset: () => void (model.requests.length = 0),
    close: () => model.server.close(),
  };
}

async function codex(): Promise<Model> {
  const model = await codexModel();
  // The brief follows the prompt in one message, so the script is not read from the prompt.
  model.unscripted = [{ tool: "memory_search", namespace: "orrery", args: { query: PHRASE } }];
  const home = await mkdtemp(join(tmpdir(), "orrery-1815-codex-"));
  await writeFile(
    join(home, "config.toml"),
    [
      `model = "gpt-5.5"`,
      `model_provider = "standin"`,
      `[model_providers.standin]`,
      `name = "standin"`,
      `base_url = "${model.url}"`,
      `wire_api = "responses"`,
      `env_key = "ORRERY_1815_KEY"`,
      // The daemon's own files are under the temporary directory here, which Codex could otherwise write.
      `[sandbox_workspace_write]`,
      `exclude_slash_tmp = true`,
      `exclude_tmpdir_env_var = true`,
    ].join("\n") + "\n",
  );
  type Offered = { tools?: { type: string; name?: string; tools?: { name: string }[] }[] };
  return {
    agent: {
      driver: "codex-app-server",
      command: CODEX,
      env: { CODEX_HOME: home, ORRERY_1815_KEY: "sk-orrery-1815-test", NO_PROXY: "127.0.0.1", no_proxy: "127.0.0.1" },
    },
    prompt: "Look up the release codename.",
    sent: () => model.requests.join("\n"),
    offered: () =>
      (JSON.parse(model.requests[0] ?? "{}") as Offered).tools?.some(
        (t) => t.type === "namespace" && t.name === "orrery" && t.tools?.some((x) => x.name === "memory_search"),
      ) === true,
    reset: () => void (model.requests.length = 0),
    close: () => {
      model.server.close();
      void rm(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    },
  };
}

const workflow = (id: string, prompt: string) =>
  `id: ${id}\nname: ${id}\nstart: s\nnodes:\n  s: { type: start }\n  work: { type: agent, agent: { id: ${id} }, prompt: ${JSON.stringify(prompt)} }\n  done: { type: end }\nedges: [{ from: s, to: work }, { from: work, to: done }]\n`;

const start = (model: Model, o: { repo: string; search: boolean; work: string; from?: string }): Promise<TestDaemon> =>
  startTestDaemon({
    name: "memory-1815",
    env: { ORRERY_EXPERIMENTAL: "project-memory,claude-agent-sdk,codex-app-server" },
    prepare: async (dir) => {
      if (o.from) await cp(o.from, dir, { recursive: true, filter: (src) => !src.endsWith("orrery.config.yaml") });
      const wf = join(dir, "workflows");
      await mkdir(wf, { recursive: true });
      for (const id of ["defaulted", "denied"]) await writeFile(join(wf, `${id}.yaml`), workflow(id, model.prompt));
      const deny = { match: { kind: "other", titlePattern: "^orrery-memory: memory_search$" }, decision: "deny" };
      await writeFile(
        join(dir, "orrery.config.yaml"),
        JSON.stringify({
          version: 1,
          workflows: [join(wf, "*.yaml")],
          templates: [],
          agents: [
            // The shipped default policy: the agent says nothing about permissions.
            { id: "defaulted", ...model.agent },
            { id: "denied", ...model.agent, permissions: { rules: [deny] } },
          ],
          // Outside the daemon's own directory, which Codex's sandbox may not write.
          workspace: { provider: "local", root: o.work },
          memory: { search: o.search, briefTokens: 120, repo: o.repo },
        }),
      );
    },
  });

async function call(daemon: TestDaemon, method: string, params: unknown): Promise<Record<string, unknown>> {
  const answer = await daemon.call(method, params);
  if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as Record<string, unknown>;
}

/** Runs `workflowId` to its end; the decisions its step recorded about the memory tool. */
async function run(daemon: TestDaemon, workflowId: string): Promise<unknown[]> {
  const receipt = await call(daemon, "runs.admit", { workflowId, vars: {}, idempotencyKey: randomUUID() });
  expect(receipt["state"], JSON.stringify(receipt)).toBe("accepted");
  const runId = receipt["runId"] as string;
  const end = Date.now() + RUN_MS;
  for (;;) {
    // A run just admitted may not be readable yet.
    const got = await call(daemon, "runs.get", { runId }).catch((error: unknown) => {
      if (String(error).includes("RUN_STATE")) return undefined;
      throw error;
    });
    const status = (got?.["run"] as { status: string } | undefined)?.status;
    if (status === "succeeded") break;
    if (status === "failed" || status === "cancelled" || Date.now() > end)
      throw new Error(`run ${runId} did not succeed: ${JSON.stringify(got?.["run"])}`);
    await new Promise((r) => setTimeout(r, 200));
  }
  const page = await call(daemon, "runs.events", { runId, limit: 200, protocol: PROTOCOL_VERSION });
  return (page["events"] as { type: string; payload?: Record<string, unknown> }[])
    .filter((e) => e.type === "agent.permission" && e.payload?.["title"] === "orrery-memory: memory_search")
    .map((e) => e.payload!["decision"]);
}

const ALL_ROUTES: { name: string; open: () => Promise<Model>; runs: boolean }[] = [
  { name: "Claude Agent SDK", open: claude, runs: !!CLAUDE && process.platform !== "win32" },
  { name: "Codex app-server", open: codex, runs: !!CODEX },
];
/**
 * Each workflow names one program and refuses a skipped test, so the other route is left out there;
 * with neither program both are reported as skipped.
 */
const NAMED = ALL_ROUTES.filter((route) => route.runs);

for (const { name, open, runs } of NAMED.length ? NAMED : ALL_ROUTES)
  describe.skipIf(!runs)(`project memory tools in a real agent on the ${name} route (#1815)`, () => {
    let model: Model;
    let daemon: TestDaemon;
    let kept: string;
    let work: string;

    /** Stops the daemon and starts it on the same store with another configuration. */
    const restart = async (o: { repo: string; search: boolean }) => {
      await rm(kept, { recursive: true, force: true });
      await cp(daemon.dir, kept, { recursive: true });
      await daemon.close();
      daemon = await start(model, { ...o, work, from: kept });
      model.reset();
    };
    const add = async (text: string, visibility: "shareable" | "private" = "shareable") =>
      (
        (await call(daemon, "memory.add", { kind: "context", text, place: "repo", visibility }))["entry"] as {
          id: string;
        }
      ).id;

    beforeAll(async () => {
      model = await open();
      kept = await mkdtemp(join(tmpdir(), "orrery-1815-store-"));
      work = await realpath(await mkdtemp(join(tmpdir(), "orrery-1815-work-")));
      daemon = await start(model, { repo: REPO_A, search: true, work });
      await add(`The ${PHRASE} is ${OTHER_REPO}. ${FILLER}`);
      await restart({ repo: REPO_B, search: true });
      await call(daemon, "memory.pin", { id: await add(`The deploy train is ${PINNED}.`) });
      await add(`The ${PHRASE} is ${FOUND}. ${FILLER}`);
      await add(`The ${PHRASE} backup is ${PRIVATE}.`, "private");
    }, 180_000);
    afterAll(async () => {
      await daemon?.close();
      model?.close();
      for (const dir of [kept, work]) if (dir) await rm(dir, { recursive: true, force: true });
    });

    it("finds the note the brief left out, and neither another repository's nor a private one", async () => {
      expect(await run(daemon, "defaulted")).toEqual(["orrery"]);
      expect(model.offered()).toBe(true);
      const sent = model.sent();
      // Both came to the model: the pinned note in the brief, the other only as the search's result.
      expect(sent).toContain(PINNED);
      expect(sent).toContain(FOUND);
      expect(sent).not.toContain(OTHER_REPO);
      expect(sent).not.toContain(PRIVATE);
      // The other repository's note is still kept: out of this run's scope, not gone.
      expect(JSON.stringify(await call(daemon, "memory.list", {}))).toContain(OTHER_REPO);
    }, 180_000);

    it("is refused by a rule that denies it, in words an empty search does not use", async () => {
      model.reset();
      expect(await run(daemon, "denied")).toEqual(["orrery:denied"]);
      expect(model.sent()).toContain(MEMORY_TOOL_POLICY_REFUSALS.denied);
      // The brief left the note out, so nothing but a search could have shown it.
      expect(model.sent()).toContain(PINNED);
      expect(model.sent()).not.toContain(FOUND);
    }, 180_000);

    it("is not offered with memory.search off", async () => {
      await restart({ repo: REPO_B, search: false });
      expect(await run(daemon, "defaulted")).not.toContain("orrery");
      expect(model.offered()).toBe(false);
      expect(model.sent()).toContain(PINNED);
      expect(model.sent()).not.toContain(FOUND);
    }, 240_000);
  });
