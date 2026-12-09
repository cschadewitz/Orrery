/**
 * The Claude Agent SDK driver's launch boundary (#1118): the person's own `claude`, their own
 * login, and no credential Orrery did not get from the agent's config.
 *
 * Every `claude` here is a small shell script standing in for the CLI, so no account is needed.
 */
import { execFileSync } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentSpecSchema, OrreryError, type AgentSpec } from "@orrery/core";
import {
  claudeSdkEnvironment,
  claudeSdkPreflight,
  claudeSdkRequested,
  isClaudeCredentialVariable,
  openAcpSession,
  parseAuthStatus,
  resolveClaudeExecutable,
  LocalHost,
} from "../src/index.js";

const posix = process.platform !== "win32";

function agent(extra: Record<string, unknown> = {}): AgentSpec {
  return AgentSpecSchema.parse({ id: "claude-sdk", driver: "claude-agent-sdk", ...extra });
}

let dir: string;
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-")));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

/** A stand-in `claude` that answers `--version` and `auth status --json` from a script body. */
async function fakeClaude(path: string, authStatus: string, extra = ""): Promise<string> {
  await mkdir(join(path, ".."), { recursive: true });
  await writeFile(
    path,
    `#!/bin/sh
${extra}
if [ "$1" = "--version" ]; then echo "2.1.337 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then
${authStatus}
fi
exit 9
`,
  );
  await chmod(path, 0o755);
  return path;
}

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

const LOGGED_IN = `echo '{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}'; exit 0`;

describe("config (#1118)", () => {
  it("takes driver: claude-agent-sdk without a command, and leaves the ACP route as it was", () => {
    const a = agent();
    expect(a.command).toBe("");
    expect(claudeSdkRequested(a)).toBe(true);
    const acp = AgentSpecSchema.parse({ id: "x", command: "claude-agent-acp" });
    expect(acp.driver).toBeUndefined();
    expect(claudeSdkRequested(acp)).toBe(false);
    expect(AgentSpecSchema.safeParse({ id: "x" }).success).toBe(false);
  });

  it("refuses args, the Codex gate and orrery-daemon with the SDK driver, and takes nativeToolHook (#1123)", () => {
    const issues = (extra: Record<string, unknown>) => {
      const r = AgentSpecSchema.safeParse({ id: "c", driver: "claude-agent-sdk", ...extra });
      return r.success ? [] : r.error.issues.map((i) => i.path.join("."));
    };
    expect(issues({ args: ["--dangerously-skip-permissions"] })).toContain("args");
    expect(issues({ codexExecGate: "experimental" })).toContain("codexExecGate");
    expect(issues({ type: "orrery-daemon", profile: "p", workflow: "w" })).toContain("driver");
    expect(issues({ nativeToolHook: "off" })).toEqual([]);
    expect(issues({ nativeToolHook: "experimental" })).toEqual([]);
    expect(issues({ nativeToolHook: "on" })).toEqual([]); // refused when the session opens
  });
});

describe("environment (#1118)", () => {
  it("takes no Claude or Anthropic variable from the daemon or from Orrery, only from the agent's env", () => {
    const env = claudeSdkEnvironment(
      agent({ env: { ANTHROPIC_API_KEY: "from-agent-config", FOO: "bar" } }),
      {
        PATH: "/usr/bin",
        HOME: "/home/x",
        CLAUDE_CONFIG_DIR: "/home/x/.claude-work",
        ANTHROPIC_API_KEY: "daemon-key",
        ANTHROPIC_AUTH_TOKEN: "daemon-token",
        ANTHROPIC_BASE_URL: "https://proxy.example",
        CLAUDE_CODE_OAUTH_TOKEN: "daemon-oauth",
        CLAUDE_CODE_USE_BEDROCK: "1",
        AWS_BEARER_TOKEN_BEDROCK: "bedrock",
        CLAUDECODE: "1",
        CLAUDE_SESSION_INGRESS_TOKEN_FILE: "/run/token",
        // Claude overrides that change what it runs or loads (#1126).
        CLAUDE_ENV_FILE: "/tmp/env.sh",
        CLAUDE_EFFORT: "max",
        claude_after_last_compact: "1",
      },
      { CLAUDE_CODE_OAUTH_TOKEN: "orrery-must-not", ORRERY_X: "1" },
    );
    expect(env).toEqual({
      PATH: "/usr/bin",
      HOME: "/home/x",
      CLAUDE_CONFIG_DIR: "/home/x/.claude-work",
      ORRERY_X: "1",
      ANTHROPIC_API_KEY: "from-agent-config",
      FOO: "bar",
    });
  });

  it("names the credential variables, and keeps the config dir that chooses the login", () => {
    for (const name of [
      "ANTHROPIC_API_KEY",
      "anthropic_auth_token",
      "CLAUDE_CODE_OAUTH_TOKEN",
      "CLAUDE_CODE_USE_VERTEX",
      "CLAUDE_ENV_FILE",
      "CLAUDE_PID",
    ])
      expect(isClaudeCredentialVariable(name)).toBe(true);
    for (const name of ["CLAUDE_CONFIG_DIR", "PATH", "HOME", "AWS_PROFILE"])
      expect(isClaudeCredentialVariable(name)).toBe(false);
  });

  it("fills a secret reference only from what was delivered, and withholds its source (#1126)", () => {
    const withSecret = agent({ env: { ANTHROPIC_API_KEY: { secret: "k" }, FOO: "bar" } });
    expect(() => claudeSdkEnvironment(withSecret, {})).toThrow(/not delivered to this session/);
    const env = claudeSdkEnvironment(
      withSecret,
      { PATH: "/usr/bin", ORRERY_KEY_SOURCE: "the-value", ANTHROPIC_API_KEY: "daemon-key" },
      { FOO: "from-orrery" },
      { env: { ANTHROPIC_API_KEY: "the-value" }, withheld: ["ORRERY_KEY_SOURCE"] },
    );
    expect(env).toEqual({ PATH: "/usr/bin", FOO: "bar", ANTHROPIC_API_KEY: "the-value" });
  });

  it("withholds a secret's source from what Orrery adds as well, and keeps what the agent sets (#1308 review)", () => {
    const env = claudeSdkEnvironment(
      agent({ env: { TOKEN: { secret: "t" }, EXPLICIT_SOURCE: "agent-set" } }),
      { PATH: "/usr/bin" },
      {
        ORRERY_SOURCE: "orrery-added",
        orrery_source_lower: "orrery-added",
        EXPLICIT_SOURCE: "orrery-added",
        ORRERY_OK: "1",
      },
      { env: { TOKEN: "delivered" }, withheld: ["ORRERY_SOURCE", "ORRERY_SOURCE_LOWER", "EXPLICIT_SOURCE"] },
    );
    expect(env).toEqual({ PATH: "/usr/bin", ORRERY_OK: "1", EXPLICIT_SOURCE: "agent-set", TOKEN: "delivered" });
  });
});

describe.runIf(posix)("executable (#1118)", () => {
  it("finds claude on PATH by real path when command is left out", async () => {
    const bin = await fakeClaude(join(dir, "bin", "claude"), LOGGED_IN);
    expect(await resolveClaudeExecutable(agent(), { PATH: `relative:${join(dir, "bin")}` }, dir)).toBe(bin);
  });

  it("refuses the SDK's bundled CLI, even through a symlink", async () => {
    const bundled = await fakeClaude(
      join(dir, "node_modules", "@anthropic-ai", "claude-agent-sdk-linux-x64", "claude"),
      LOGGED_IN,
    );
    execFileSync("ln", ["-s", bundled, join(dir, "claude-link")]);
    await expect(resolveClaudeExecutable(agent({ command: join(dir, "claude-link") }), {}, dir)).rejects.toThrow(
      /bundled CLI/,
    );
  });

  it("says to install Claude Code when nothing runs", async () => {
    await expect(resolveClaudeExecutable(agent(), { PATH: join(dir, "nowhere") }, dir)).rejects.toThrow(
      /not an executable on PATH.*claude auth login/,
    );
    await writeFile(join(dir, "not-exec"), "#!/bin/sh\n");
    await expect(resolveClaudeExecutable(agent({ command: join(dir, "not-exec") }), {}, dir)).rejects.toThrow(
      /not an executable file/,
    );
  });
});

describe.runIf(posix)("login (#1118)", () => {
  it("passes a signed-in claude, and never opens the credentials file", async () => {
    const config = join(dir, "claude-config");
    await mkdir(config);
    // Opening a FIFO for reading blocks until a writer comes: if anything in the preflight
    // opened Claude's credentials, this test would time out instead of passing.
    execFileSync("mkfifo", [join(config, ".credentials.json")]);
    const envLog = join(dir, "env.log");
    const bin = await fakeClaude(join(dir, "bin", "claude"), LOGGED_IN, `env > "${envLog}"`);
    const result = await claudeSdkPreflight({
      agent: agent({ command: bin }),
      cwd: dir,
      baseEnv: { PATH: "/usr/bin:/bin", CLAUDE_CONFIG_DIR: config, ANTHROPIC_API_KEY: "daemon-key" },
      orreryEnv: { ANTHROPIC_AUTH_TOKEN: "orrery-token" },
    });
    expect(result).toMatchObject({
      executable: bin,
      version: "2.1.337",
      authMethod: "oauth_token",
      apiProvider: "firstParty",
    });
    const seen = await readFile(envLog, "utf8");
    expect(seen).toContain(`CLAUDE_CONFIG_DIR=${config}`);
    expect(seen).not.toMatch(/^ANTHROPIC_/m);
    expect(seen).not.toMatch(/^CLAUDE_CODE_/m);
  });

  it("fails an unauthenticated claude with the claude auth login guidance", async () => {
    const bin = await fakeClaude(join(dir, "claude"), `echo '{"loggedIn":false}'; exit 1`);
    const error = await claudeSdkPreflight({ agent: agent({ command: bin }), cwd: dir, baseEnv: {} }).catch(
      (e: unknown) => e,
    );
    expect(error).toBeInstanceOf(OrreryError);
    expect((error as OrreryError).message).toMatch(/not signed in.*Run `claude auth login`/);
    expect((error as OrreryError).details).toMatchObject({ reason: "claude-not-logged-in" });
  });

  it("fails, never passes, a claude that hangs or answers something else", async () => {
    const hang = await fakeClaude(join(dir, "hang"), `exec sleep 30`);
    const started = Date.now();
    await expect(
      claudeSdkPreflight({ agent: agent({ command: hang }), cwd: dir, baseEnv: {}, timeoutMs: 300 }),
    ).rejects.toThrow(/did not answer in time/);
    expect(Date.now() - started).toBeLessThan(10_000);
    const prose = await fakeClaude(join(dir, "prose"), `echo "Logged in"; exit 0`);
    await expect(claudeSdkPreflight({ agent: agent({ command: prose }), cwd: dir, baseEnv: {} })).rejects.toThrow(
      /gave no answer Orrery can read/,
    );
  });

  it("never takes signed in from a probe that failed or was interrupted", async () => {
    const SIGNED_IN = `echo '{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}'`;
    const cases: [string, string, RegExp][] = [
      ["nonzero", `${SIGNED_IN}; exit 3`, /said signed in but exited with 3/],
      ["hang", `${SIGNED_IN}; exec sleep 30`, /did not answer in time/],
      ["signal", `${SIGNED_IN}; kill -9 $$`, /was ended by SIGKILL/],
      ["flood", `${SIGNED_IN}; yes x | head -c 200000`, /printed more than Orrery reads/],
    ];
    for (const [name, body, message] of cases) {
      const bin = await fakeClaude(join(dir, name), body);
      const error = await claudeSdkPreflight({
        agent: agent({ command: bin }),
        cwd: dir,
        baseEnv: {},
        timeoutMs: 1_000,
      }).catch((e: unknown) => e);
      expect(error, name).toBeInstanceOf(OrreryError);
      expect((error as OrreryError).message, name).toMatch(message);
      expect((error as OrreryError).details, name).not.toHaveProperty("reason");
    }
    const cancelled = await fakeClaude(join(dir, "cancelled"), `${SIGNED_IN}; exec sleep 30`);
    const controller = new AbortController();
    setTimeout(() => controller.abort(), 200);
    await expect(
      claudeSdkPreflight({ agent: agent({ command: cancelled }), cwd: dir, baseEnv: {}, signal: controller.signal }),
    ).rejects.toThrow(/was cancelled/);
  });

  it("settles a killed probe in bounded time even when a descendant holds its output open", async () => {
    const pidFile = join(dir, "descendant.pid");
    const SIGNED_IN = `echo '{"loggedIn":true}'`;
    // The descendant inherits standard output, so the pipe stays open after the probe dies.
    const holder = await fakeClaude(
      join(dir, "holder"),
      `${SIGNED_IN}; sleep 30 & echo $! > "${pidFile}"; exec sleep 30`,
    );
    for (const how of ["deadline", "cancel"] as const) {
      const controller = new AbortController();
      if (how === "cancel") setTimeout(() => controller.abort(), 300);
      const started = Date.now();
      await expect(
        claudeSdkPreflight({
          agent: agent({ command: holder }),
          cwd: dir,
          baseEnv: {},
          timeoutMs: how === "deadline" ? 300 : 20_000,
          signal: controller.signal,
        }),
        how,
      ).rejects.toThrow(how === "deadline" ? /did not answer in time/ : /was cancelled/);
      expect(Date.now() - started, how).toBeLessThan(5_000);
      // The probe's own process group was killed, the descendant with it.
      const pid = Number((await readFile(pidFile, "utf8")).trim());
      await expect.poll(() => alive(pid), { timeout: 3_000 }).toBe(false);
    }
  });

  it("spawns nothing for an already-cancelled signal", async () => {
    const marker = join(dir, "started");
    const bin = await fakeClaude(join(dir, "claude"), LOGGED_IN, `touch "${marker}"`);
    const controller = new AbortController();
    controller.abort();
    await expect(
      claudeSdkPreflight({ agent: agent({ command: bin }), cwd: dir, baseEnv: {}, signal: controller.signal }),
    ).rejects.toThrow(/--version was cancelled/);
    await expect(readFile(marker)).rejects.toThrow();
  });

  it("requires --version to exit 0", async () => {
    const bin = await fakeClaude(
      join(dir, "claude"),
      LOGGED_IN,
      `if [ "$1" = "--version" ]; then echo "2.1.337 (Claude Code)"; exit 1; fi`,
    );
    await expect(claudeSdkPreflight({ agent: agent({ command: bin }), cwd: dir, baseEnv: {} })).rejects.toThrow(
      /--version exited with 1/,
    );
  });

  it("keeps none of the CLI's own text in an error or the result", async () => {
    const SENTINEL = "SENTINEL-7f3a-do-not-disclose";
    const noisy = await fakeClaude(
      join(dir, "noisy"),
      `echo "${SENTINEL} diagnostic" >&2; echo "${SENTINEL} not json"; exit 2`,
      `if [ "$1" = "--version" ]; then echo "2.1.337 (Claude Code) ${SENTINEL}"; echo "${SENTINEL}" >&2; exit 0; fi`,
    );
    const error = await claudeSdkPreflight({ agent: agent({ command: noisy }), cwd: dir, baseEnv: {} }).catch(
      (e: unknown) => e,
    );
    expect(error).toBeInstanceOf(OrreryError);
    const e = error as OrreryError;
    expect(e.message + JSON.stringify(e.details)).not.toContain(SENTINEL);
    expect(e.details).toMatchObject({ exitCode: 2 });

    const odd = await fakeClaude(
      join(dir, "odd"),
      `echo '{"loggedIn":true,"authMethod":"${SENTINEL} x","apiProvider":"firstParty"}'; exit 0`,
      `if [ "$1" = "--version" ]; then echo "2.1.337 (Claude Code) ${SENTINEL}"; exit 0; fi`,
    );
    const ok = await claudeSdkPreflight({ agent: agent({ command: odd }), cwd: dir, baseEnv: {} });
    expect(ok).toMatchObject({ version: "2.1.337", authMethod: "unknown", apiProvider: "firstParty" });
    expect(JSON.stringify(ok)).not.toContain(SENTINEL);

    const noVersion = await fakeClaude(
      join(dir, "noversion"),
      LOGGED_IN,
      `if [ "$1" = "--version" ]; then echo "${SENTINEL}"; exit 0; fi`,
    );
    const versionError = (await claudeSdkPreflight({
      agent: agent({ command: noVersion }),
      cwd: dir,
      baseEnv: {},
    }).then(
      () => undefined,
      (x: unknown) => x,
    )) as OrreryError;
    expect(versionError.message).toMatch(/printed no Claude Code version/);
    expect(versionError.message + JSON.stringify(versionError.details)).not.toContain(SENTINEL);
  });
});

describe("auth status parsing (#1118)", () => {
  it("reads only a JSON object with a boolean loggedIn", () => {
    expect(parseAuthStatus('{"loggedIn":true}')).toEqual({ loggedIn: true });
    expect(parseAuthStatus('{"loggedIn":"yes"}')).toBeUndefined();
    expect(parseAuthStatus("[true]")).toBeUndefined();
    expect(parseAuthStatus("")).toBeUndefined();
    expect(parseAuthStatus("{nope")).toBeUndefined();
  });
});

describe("ACP route (#1118)", () => {
  it("never opens a driver: claude-agent-sdk agent over ACP", async () => {
    await expect(
      openAcpSession({
        agent: agent({ command: "/bin/true" }),
        host: new LocalHost({ id: "local", type: "local" }),
        cwd: dir,
      }),
    ).rejects.toThrow(/not ACP/);
  });
});
