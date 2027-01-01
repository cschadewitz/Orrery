/**
 * Codex's `apps` feature against the pinned real Codex (#2328). A ChatGPT sign-in turns `apps` on,
 * and Codex then starts its `codex_apps` connector server in every thread, which Orrery refuses as
 * an MCP server it did not configure (`codex-mcp-unconfigured`). Orrery starts Codex with
 * `-c features.apps=false`; these cases show the pinned binary honours that flag over a **user**
 * config that turns `apps` on.
 *
 * The pinned Codex (ORRERY_CODEX_BIN) runs `codex app-server` through Orrery's normal launch (the
 * session factory's options for this driver), with an isolated `CODEX_HOME` whose config.toml sets
 * `[features] apps = true`, against a scripted stand-in for the model: no account, key or spend.
 *
 * - **Control**: the same launch with Orrery's apps flag taken out of the process's arguments, so
 *   the user config decides. Codex starts `codex_apps` and Orrery refuses the session. This shows
 *   the user config really reaches the state the trial hit; without it the second case would
 *   prove nothing.
 * - **Orrery's launch**: unchanged. The session opens, a scripted turn completes, and Codex's own
 *   `mcpServerStatus/list` (read by the harness at the process's stdio) names no `codex_apps`.
 *
 * Skipped without ORRERY_CODEX_BIN; the Codex app-server acceptance workflow requires both cases.
 */
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { AgentSpecSchema, silentLogger, type OrreryError } from "@orrery/core";
import { CODEX_APPS_OFF_FLAGS, CODEX_APPS_SERVER, LocalHost, openCodexAppServerSession } from "@orrery/agents";
import { codexAppServerSessionOptions } from "../src/codex-app-server-factory.js";
import { modelStandIn, script, type ModelStandIn } from "./codex-model-stand-in.js";

const CODEX = process.env["ORRERY_CODEX_BIN"];
/** Port 9 (discard) on loopback, where nothing listens: a proxy a call through fails at. */
const DEAD_PROXY = "http://127.0.0.1:9";

/** Every line Codex wrote on stdout, as JSON-RPC frames the harness could parse. */
type Frame = { id?: unknown; method?: string; result?: unknown };

describe.skipIf(CODEX === undefined)("Codex's apps feature with the pinned Codex (#2328)", () => {
  let model: ModelStandIn;
  let root: string;

  beforeAll(async () => {
    model = await modelStandIn();
    root = await realpath(await mkdtemp(join(tmpdir(), "orrery-2328-")));
  });
  afterAll(async () => {
    model.server.close();
    await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  /** A session opened through the factory's options, with a user config that turns `apps` on. */
  const open = async (id: string, launch: { dropAppsFlag: boolean }) => {
    const base = join(root, id);
    const workspace = join(base, "work");
    const codexHome = join(base, "codex-home");
    await mkdir(workspace, { recursive: true });
    await mkdir(codexHome, { recursive: true });
    await writeFile(
      join(codexHome, "config.toml"),
      [
        `model = "gpt-5"`,
        `model_provider = "standin"`,
        // Root keys, before the first table: the sign-in's ChatGPT backend is the loopback stand-in
        // too, and the sign-in is read from auth.json.
        `chatgpt_base_url = "${model.url}"`,
        `cli_auth_credentials_store = "file"`,
        `[model_providers.standin]`,
        `name = "standin"`,
        `base_url = "${model.url}"`,
        `wire_api = "responses"`,
        `env_key = "ORRERY_2328_KEY"`,
        `[features]`,
        `apps = true`,
      ].join("\n") + "\n",
    );
    await writeFile(join(codexHome, "auth.json"), JSON.stringify(chatgptSignIn()), { mode: 0o600 });
    const host = new LocalHost({ id: "local", type: "local" });
    const args: string[][] = [];
    const frames: Frame[] = [];
    const spawnAgent = host.spawnAgent.bind(host);
    host.spawnAgent = async (spec, ...rest) => {
      const flags = launch.dropAppsFlag ? withoutAppsFlag(spec.args) : spec.args;
      args.push(flags);
      const handle = await spawnAgent({ ...spec, args: flags }, ...rest);
      // Read what Codex writes, as the harness's own copy of its stdout (Orrery reads the other).
      const stdio = handle.stdio?.bind(handle);
      if (stdio)
        handle.stdio = () => {
          const { stdin, stdout } = stdio();
          const toOrrery = new PassThrough();
          let buffered = "";
          stdout.on("data", (chunk: Buffer) => {
            buffered += chunk.toString("utf8");
            let at: number;
            while ((at = buffered.indexOf("\n")) !== -1) {
              const line = buffered.slice(0, at);
              buffered = buffered.slice(at + 1);
              try {
                frames.push(JSON.parse(line) as Frame);
              } catch {
                // not a frame
              }
            }
          });
          stdout.pipe(toOrrery);
          return { stdin, stdout: toOrrery };
        };
      return handle;
    };
    const agent = AgentSpecSchema.parse({
      id: "codex",
      command: CODEX,
      driver: "codex-app-server",
      env: {
        CODEX_HOME: codexHome,
        ORRERY_2328_KEY: "sk-orrery-2328-test",
        // A precaution, not network isolation: Codex may also call ChatGPT hosts its config does
        // not move. Clients that honour these variables send those calls to a proxy nothing
        // listens on, so the made-up tokens are not sent out; loopback (the stand-in) is exempt.
        HTTPS_PROXY: DEAD_PROXY,
        HTTP_PROXY: DEAD_PROXY,
        ALL_PROXY: DEAD_PROXY,
        https_proxy: DEAD_PROXY,
        http_proxy: DEAD_PROXY,
        all_proxy: DEAD_PROXY,
        NO_PROXY: "127.0.0.1",
        no_proxy: "127.0.0.1",
      },
      permissions: { default: "ask", rules: [] },
    });
    const options = codexAppServerSessionOptions(
      { host, agent, cwd: workspace, askPermission: async () => "decline", logger: silentLogger },
      "0.0.0-2328",
    );
    return { opened: openCodexAppServerSession(options), args, frames };
  };

  /** The MCP server names in every `mcpServerStatus/list` answer Codex sent. */
  const listedServers = (frames: Frame[]): string[] =>
    frames.flatMap((f) => {
      const data = (f.result as { data?: unknown } | undefined)?.data;
      return Array.isArray(data) && data.every((s) => typeof (s as { name?: unknown }).name === "string")
        ? (data as { name: string }[]).map((s) => s.name)
        : [];
    });

  it("control: with Orrery's flag taken out, the user config starts codex_apps and Orrery refuses", async () => {
    const s = await open("control", { dropAppsFlag: true });
    const error = (await s.opened.then(
      async (session) => {
        await session.close();
        return undefined;
      },
      (e: unknown) => e,
    )) as OrreryError | undefined;
    expect(s.args[0]).not.toContain(CODEX_APPS_OFF_FLAGS[1]);
    expect(error?.details).toMatchObject({ reason: "codex-mcp-unconfigured", servers: [CODEX_APPS_SERVER] });
  }, 120_000);

  it("Orrery's launch: the flag keeps codex_apps from starting, and the session opens and runs a turn", async () => {
    const s = await open("orrery", { dropAppsFlag: false });
    const session = await s.opened;
    try {
      expect(s.args[0]).toEqual(expect.arrayContaining([...CODEX_APPS_OFF_FLAGS]));
      await expect(session.prompt(script(), { timeoutMs: 90_000 })).resolves.toMatchObject({ stopReason: "end_turn" });
      // Codex answered Orrery's server list, and named no codex_apps in it.
      expect(s.frames.some((f) => Array.isArray((f.result as { data?: unknown } | undefined)?.data))).toBe(true);
      expect(listedServers(s.frames)).not.toContain(CODEX_APPS_SERVER);
    } finally {
      await session.close();
    }
  }, 120_000);
});

/** `args` without Orrery's `-c features.apps=false` pair, for the control case only. */
function withoutAppsFlag(args: readonly string[]): string[] {
  const out: string[] = [];
  for (let i = 0; i < args.length; i++) {
    if (args[i] === CODEX_APPS_OFF_FLAGS[0] && args[i + 1] === CODEX_APPS_OFF_FLAGS[1]) {
      i++;
      continue;
    }
    out.push(args[i]!);
  }
  return out;
}

/**
 * A ChatGPT sign-in as Codex stores it, with made-up tokens: Codex reads the id token's claims
 * without checking a signature, and treats the login as ChatGPT, which turns `apps` on by default.
 * The model calls go to the stand-in provider by its own key.
 */
function chatgptSignIn() {
  const b64 = (v: unknown) => Buffer.from(JSON.stringify(v)).toString("base64url");
  const exp = Math.floor(Date.now() / 1000) + 3600;
  const claims = {
    email: "orrery-2328@example.invalid",
    exp,
    "https://api.openai.com/auth": {
      chatgpt_plan_type: "plus",
      chatgpt_account_id: "acct-orrery-2328",
      chatgpt_user_id: "user-orrery-2328",
    },
  };
  const jwt = `${b64({ alg: "none", typ: "JWT" })}.${b64(claims)}.c2ln`;
  return {
    auth_mode: "chatgpt",
    OPENAI_API_KEY: null,
    tokens: { id_token: jwt, access_token: jwt, refresh_token: "orrery-2328-refresh", account_id: "acct-orrery-2328" },
    last_refresh: new Date().toISOString(),
  };
}
