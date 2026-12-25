/**
 * Codex's own memory under project memory (#1399), against the real Codex ACP adapter and the
 * real Codex it depends on, with a scripted local stand-in for the model (an OpenAI Responses
 * endpoint), so no account, key or model spend is involved. `codex-hook-acceptance.yml`
 * installs the pinned adapter and runs this with `ORRERY_CODEX_ADAPTER` set to its entry point;
 * without it there is nothing to run.
 *
 * The probe: Codex's home already holds a memory summary with a canary
 * (`memories_v2/memory_summary.md`, which Codex's own memories write between sessions), and the
 * workspace's AGENTS.md holds another. A session opened through Orrery's session factory gets one
 * prompt, and what Codex sent the model is searched for both canaries.
 *
 * What is observed:
 * - with project memory off, the session starts as Codex is configured: its `config.toml`
 *   switches memories on here, and the summary reaches the model;
 * - with it on, the summary does not, over that `config.toml`; AGENTS.md still reaches the model;
 * - in every case the adapter asks no model for a title; with the memories off, the session's own
 *   request is the only one (with them on, Codex also asks a model to consolidate them);
 * - with `ownMemory: on`, the summary reaches the model, although memories ship off.
 */
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { once } from "node:events";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import { LocalHost, OWN_MEMORY_ACCEPTANCE_PAIRS, openAcpSession } from "@orrery/agents";
import { makeSessionFactory } from "../src/bootstrap.js";
import { modelStandIn, script, type ModelStandIn } from "./codex-model-stand-in.js";

const ADAPTER = process.env["ORRERY_CODEX_ADAPTER"];
const MEMORY_CANARY = "orrery-1399-remembered-3f9b";
/** From the adapter's instructions to the model it asks for a title. */
const TITLE_REQUEST = "generate a very short title";
const INSTRUCTION_CANARY = "orrery-1399-instruction-a41c";

describe.skipIf(ADAPTER === undefined)("Codex's own memory under project memory (#1399)", () => {
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let codexHome: string;

  beforeAll(async () => {
    model = await modelStandIn();
  });

  afterAll(async () => {
    model.server.close();
    await once(model.server, "close").catch(() => undefined);
  });

  beforeEach(async () => {
    vi.unstubAllEnvs();
    model.requests.length = 0;
    root = await mkdtemp(join(tmpdir(), "orrery-1399-codex-"));
    workspace = join(root, "work");
    codexHome = join(root, "codex-home");
    await mkdir(workspace);
    await writeFile(join(workspace, "AGENTS.md"), `Project instruction: ${INSTRUCTION_CANARY}\n`);
    await mkdir(join(codexHome, "memories_v2"), { recursive: true });
    await writeFile(
      join(codexHome, "memories_v2", "memory_summary.md"),
      `## User preferences\n- The user's codename is ${MEMORY_CANARY}.\n`,
    );
    // Codex may still be writing its home as the session closes.
    return () => rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  /** Opens one session through the session factory, prompts it once, and returns what reached the model. */
  async function probe(opts: { flag: boolean; agent?: Record<string, unknown> }) {
    vi.stubEnv("ORRERY_EXPERIMENTAL", opts.flag ? "project-memory" : "");
    const session = await makeSessionFactory(
      { configDir: root, storeDir: ".orrery" },
      openAcpSession,
    )({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: process.execPath,
        args: [ADAPTER],
        env: {
          CODEX_HOME: codexHome,
          CODEX_CONFIG: JSON.stringify({
            model: "gpt-5.5",
            model_provider: "standin",
            model_providers: {
              standin: { name: "standin", base_url: model.url, wire_api: "responses", env_key: "ORRERY_1399_KEY" },
            },
            sandbox_mode: "danger-full-access",
            approval_policy: "never",
          }),
          INITIAL_AGENT_MODE: "agent-full-access",
          ORRERY_1399_KEY: "sk-orrery-1399-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        ...opts.agent,
      }),
      cwd: workspace,
      askPermission: async (req) => req.options.find((o) => o.kind === "reject_once")?.optionId,
      logger: silentLogger,
      handshakeTimeoutMs: 60_000,
    });
    try {
      await session.prompt(script());
      // The adapter would ask a model for a title beside or after the turn, in a thread the switch
      // does not reach; Orrery names the session so that it does not (#1807). Give it time to.
      await new Promise((resolve) => setTimeout(resolve, 1_500));
    } finally {
      await session.close();
    }
    const sent = model.requests.join("\n");
    expect(model.requests.length).toBeGreaterThan(0);
    expect(sent).not.toContain(TITLE_REQUEST);
    return {
      models: model.requests.map((body) => (JSON.parse(body) as { model: string }).model),
      record: session.ownMemory,
      remembered: sent.includes(MEMORY_CANARY),
      instructions: sent.includes(INSTRUCTION_CANARY),
    };
  }

  it("runs an adapter version in the acceptance pairs", async () => {
    const pkg = JSON.parse(await readFile(join(ADAPTER!, "..", "..", "package.json"), "utf8")) as {
      name: string;
      version: string;
    };
    expect(OWN_MEMORY_ACCEPTANCE_PAIRS).toContainEqual(
      expect.objectContaining({ adapter: pkg.name, version: pkg.version }),
    );
  });

  it("with project memory off, starts Codex as configured: its memories on reach the model", async () => {
    await writeFile(join(codexHome, "config.toml"), "[features]\nmemories = true\n");
    expect(await probe({ flag: false })).toMatchObject({ record: undefined, remembered: true, instructions: true });
  });

  it("with project memory on, switches Codex's memories off over its config.toml and still reads AGENTS.md", async () => {
    await writeFile(join(codexHome, "config.toml"), "[features]\nmemories = true\n");
    const seen = await probe({ flag: true });
    expect(seen).toMatchObject({ models: ["gpt-5.5"], remembered: false, instructions: true });
    expect(seen.record).toMatchObject({
      asked: "off",
      switch: "codex-config",
      sent: "off",
      effect: "unknown",
      acceptanceCoveredAdapter: true,
    });
  });

  it("with ownMemory: on, switches them on although they ship off", async () => {
    const seen = await probe({ flag: true, agent: { ownMemory: "on" } });
    expect(seen).toMatchObject({ remembered: true, instructions: true });
    expect(seen.record).toMatchObject({
      asked: "on",
      switch: "codex-config",
      sent: "on",
      effect: "unknown",
      acceptanceCoveredAdapter: true,
    });
  });
});
