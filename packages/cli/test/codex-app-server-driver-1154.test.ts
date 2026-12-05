/**
 * The Codex app-server driver option (#1154): `driver: codex-app-server` is accepted by config
 * only where it can mean something, the session factory opens it on Orrery's own machine only
 * (logged as experimental and not qualified), the ACP launch and delegation refuse it before
 * anything starts, the launch finds
 * the user's own Codex CLI and passes the agent's environment through unchanged, and the login
 * check maps Codex's `account/read` answer onto "run `codex login`".
 */
import { chmod, mkdir, mkdtemp, realpath, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger, type OrreryError } from "@orrery/core";
import {
  CODEX_ACCOUNT_READ_PARAMS,
  codexAccountKind,
  codexAppServerLaunch,
  codexAppServerRefused,
  codexAppServerRequested,
  codexLoginRefused,
  LocalHost,
  openAcpSession,
  type AgentHost,
} from "@orrery/agents";
import { delegatingSessionFactory } from "@orrery/daemon";
import { makeSessionFactory } from "../src/bootstrap.js";

let root: string;
beforeEach(async () => {
  root = await realpath(await mkdtemp(join(tmpdir(), "orrery-1154-")));
});
afterEach(async () => {
  await rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
});

/** A host that records whether anything asked it to start an agent. */
function watchedHost(): { host: AgentHost; spawned: ReturnType<typeof vi.fn> } {
  const host: AgentHost = new LocalHost({ id: "local", type: "local" });
  const spawned = vi.fn(async () => {
    throw new Error("an agent was started");
  });
  host.spawnAgent = spawned;
  return { host, spawned };
}

const codex = (more: Record<string, unknown> = {}) =>
  AgentSpecSchema.parse({ id: "codex", command: "codex", driver: "codex-app-server", ...more });

const issuesOf = (spec: Record<string, unknown>): string[] => {
  const parsed = AgentSpecSchema.safeParse(spec);
  return parsed.success ? [] : parsed.error.issues.map((i) => `${i.path.join(".")}: ${i.message}`);
};

describe("the option as config sees it", () => {
  it("is ACP unless asked for, and accepted on an ACP-type agent", () => {
    expect(codexAppServerRequested(codex())).toBe(true);
    expect(codexAppServerRequested(codex({ driver: "acp" }))).toBe(false);
    expect(codexAppServerRequested(AgentSpecSchema.parse({ id: "codex", command: "codex-acp" }))).toBe(false);
    expect(AgentSpecSchema.parse({ id: "codex", command: "codex-acp" }).driver).toBeUndefined();
  });

  it("refuses an unknown driver, a missing command, a remote daemon, and the hook route", () => {
    expect(issuesOf({ id: "c", command: "codex", driver: "codex-sdk" })).not.toEqual([]);
    expect(issuesOf({ id: "c", driver: "codex-app-server" })).toEqual([
      "command: driver: codex-app-server needs the Codex CLI to start (codex, or a path to it)",
    ]);
    expect(issuesOf({ id: "c", type: "orrery-daemon", profile: "p", workflow: "w", driver: "codex-app-server" })).toEqual(
      [
        "driver: an orrery-daemon agent runs the remote daemon's own agents; the Codex app-server driver does not apply to it",
      ],
    );
    expect(issuesOf({ id: "c", command: "codex", driver: "codex-app-server", nativeToolHook: "experimental" })).toEqual(
      ["driver: driver: codex-app-server does not take nativeToolHook yet (#1161); an agent takes one of them"],
    );
    // With the gate it is the exec gate route (#1171), which the schema takes and the factory refuses.
    expect(issuesOf({ id: "c", command: "codex", driver: "codex-app-server", codexExecGate: "experimental" })).toEqual(
      [],
    );
    expect(
      issuesOf({
        id: "c",
        command: "codex",
        driver: "codex-app-server",
        codexExecGate: "experimental",
        nativeToolHook: "experimental",
      }),
    ).not.toEqual([]);
    // Claude Code's own settings would be dropped on this route, so they are refused.
    expect(
      issuesOf({ id: "c", command: "codex", driver: "codex-app-server", claudeCode: { settingSources: [] } }),
    ).toEqual(["claudeCode: claudeCode applies only to the Claude ACP adapter, not to driver: codex-app-server"]);
    // The hook and gate settings that mean "off" stay compatible.
    expect(issuesOf({ id: "c", command: "codex", driver: "codex-app-server", nativeToolHook: "off" })).toEqual([]);
    expect(issuesOf({ id: "c", command: "codex", driver: "codex-app-server", codexExecGate: "off" })).toEqual([]);
  });
});

/** The owner's opt-in (`experimental: { codex-app-server: true }`). */
const ON = () => ({ "codex-app-server": true });

describe("the experimental codex-app-server flag (#1168)", () => {
  it("refuses the agent while the flag is off, before anything starts, and names the opt-in", async () => {
    const open = vi.fn();
    const { host, spawned } = watchedHost();
    const factory = makeSessionFactory({ configDir: root, storeDir: ".orrery", experimental: () => ({}) }, open);
    const opened = factory({ host, agent: codex(), cwd: root, logger: silentLogger });
    await expect(opened).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      details: { agentId: "codex", feature: "codex-app-server" },
    });
    await expect(opened).rejects.toThrow(/experimental: \{ codex-app-server: true \}/);
    expect(open).not.toHaveBeenCalled();
    expect(spawned).not.toHaveBeenCalled();
  });

  it("leaves an agent on the ACP route alone with the flag off", async () => {
    const open = vi.fn(async () => {
      throw new Error("ACP opened");
    });
    const factory = makeSessionFactory({ configDir: root, storeDir: ".orrery" }, open);
    await expect(
      factory({
        host: new LocalHost({ id: "local", type: "local" }),
        agent: AgentSpecSchema.parse({ id: "codex", command: "codex-acp" }),
        cwd: root,
        logger: silentLogger,
      }),
    ).rejects.toThrow("ACP opened");
  });
});

describe("where a session opens, and where it is refused before anything starts", () => {
  it("the session factory, on this machine: opens the driver, never ACP, and says it is experimental", async () => {
    const open = vi.fn();
    const factory = makeSessionFactory({ configDir: root, storeDir: ".orrery", experimental: ON }, open);
    const { host, spawned } = watchedHost();
    const warn = vi.fn();
    const logger = { ...silentLogger, warn };
    // A Codex that is not there: the driver's own launch refuses it, which shows the route ran.
    const error = (await factory({
      host,
      agent: codex({ command: join(root, "no-such-codex") }),
      cwd: root,
      logger,
    }).catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe("AGENT_NOT_FOUND");
    expect(error.message).not.toMatch(/not qualified yet/);
    expect(error.message).toMatch(/no-such-codex/);
    expect(warn).toHaveBeenCalledWith(
      "agent runs on the experimental Codex app-server driver, which is not qualified as a guard (#1165)",
      { agentId: "codex" },
    );
    expect(open).not.toHaveBeenCalled();
    expect(spawned).not.toHaveBeenCalled();
  });

  it("the session factory refuses an executor Codex would take from its environment, before any spawn or secret read (#1171 review)", async () => {
    // An inert fixture: a "codex" that exists but must never run, and a secret source that must
    // never be read. Each way Codex could be handed CODEX_EXEC_SERVER_URL or a relay setting of
    // the same family is refused on the plain local route, which passes no executor.
    const codexBin = join(root, "codex");
    const ran = join(root, "codex-ran");
    await writeFile(codexBin, `#!/bin/sh\ntouch '${ran}'\n`);
    await chmod(codexBin, 0o755);
    const secretFile = join(root, "secret-was-read");
    const open = vi.fn();
    const factory = makeSessionFactory({ configDir: root, storeDir: ".orrery", experimental: ON }, open);
    const cases: { name: string; env?: Record<string, unknown>; parent?: string }[] = [
      { name: "CODEX_EXEC_SERVER_URL", env: { CODEX_EXEC_SERVER_URL: "ws://127.0.0.1:1/" } },
      { name: "codex_exec_server_url", env: { codex_exec_server_url: "ws://127.0.0.1:1/" } },
      { name: "CODEX_EXEC_SERVER_NOISE_REGISTRY_URL", env: { CODEX_EXEC_SERVER_NOISE_REGISTRY_URL: "https://x/" } },
      { name: "CODEX_EXEC_SERVER_URL", env: { CODEX_EXEC_SERVER_URL: { secret: "exec" } } },
      { name: "CODEX_EXEC_SERVER_URL", parent: "ws://127.0.0.1:1/" },
    ];
    for (const c of cases) {
      const { host, spawned } = watchedHost();
      const before = process.env["CODEX_EXEC_SERVER_URL"];
      if (c.parent) process.env["CODEX_EXEC_SERVER_URL"] = c.parent;
      try {
        const error = (await factory({
          host,
          agent: codex({ command: codexBin, ...(c.env ? { env: c.env } : {}) }),
          cwd: root,
          secrets: { exec: { host: "local", provider: "file", path: secretFile } },
        } as never).catch((e: unknown) => e)) as OrreryError;
        expect(error.code).toBe("NOT_SUPPORTED");
        expect(error.details).toMatchObject({ reason: "codex-exec-server-override", name: c.name });
      } finally {
        if (before === undefined) delete process.env["CODEX_EXEC_SERVER_URL"];
        else process.env["CODEX_EXEC_SERVER_URL"] = before;
      }
      expect(spawned).not.toHaveBeenCalled();
    }
    expect(open).not.toHaveBeenCalled();
    await expect(stat(ran)).rejects.toThrow();
  });

  it("the session factory refuses the exec gate route (#1171) at the gate's admission, starting nothing", async () => {
    const open = vi.fn();
    const factory = makeSessionFactory({ configDir: root, storeDir: ".orrery", experimental: ON }, open);
    const { host, spawned } = watchedHost();
    await expect(factory({ host, agent: codex({ codexExecGate: "experimental" }), cwd: root })).rejects.toThrow(
      /has codexExecGate: experimental, and Orrery refuses the session/,
    );
    expect(open).not.toHaveBeenCalled();
    expect(spawned).not.toHaveBeenCalled();
  });

  it("the session factory, on an SSH host: still refused until the route is qualified (#1166)", async () => {
    const open = vi.fn();
    const factory = makeSessionFactory({ configDir: root, storeDir: ".orrery", experimental: ON }, open);
    const ssh = new LocalHost({ id: "box", type: "ssh" } as never);
    await expect(factory({ host: ssh, agent: codex(), cwd: root })).rejects.toThrow(
      /the route is not qualified yet \(#1165\)/,
    );
    expect(open).not.toHaveBeenCalled();
  });

  it("the session factory, on any other host: refused", async () => {
    const open = vi.fn();
    const factory = makeSessionFactory({ configDir: root, storeDir: ".orrery", experimental: ON }, open);
    const other = new LocalHost({ id: "pod", type: "kubernetes" } as never);
    await expect(factory({ host: other, agent: codex(), cwd: root })).rejects.toThrow(
      /runs on kubernetes host pod, and the driver runs only on Orrery's own machine or an SSH host/,
    );
    expect(open).not.toHaveBeenCalled();
  });

  it("the session factory leaves an agent on the ACP route to the ACP launch", async () => {
    const open = vi.fn(async () => {
      throw new Error("opened");
    });
    const factory = makeSessionFactory({ configDir: root, storeDir: ".orrery", experimental: ON }, open);
    await expect(
      factory({ host: watchedHost().host, agent: codex({ driver: "acp", command: "codex-acp" }), cwd: root }),
    ).rejects.toThrow("opened");
    expect(open).toHaveBeenCalledTimes(1);
  });

  it("openAcpSession starts nothing for the driver, with session metadata or without", async () => {
    const { host, spawned } = watchedHost();
    const meta = vi.fn(async () => ({}));
    for (const withMeta of [{}, { sessionMeta: meta }])
      await expect(openAcpSession({ host, agent: codex(), cwd: root, ...withMeta })).rejects.toThrow(
        /driver: codex-app-server, but Orrery's ACP launch would start the Codex CLI as an ACP agent, and this driver is not ACP/,
      );
    expect(spawned).not.toHaveBeenCalled();
    expect(meta).not.toHaveBeenCalled();
  });

  it("remote delegation refuses a spec built past the schema before any dispatch", async () => {
    const base = vi.fn();
    const remotes = vi.fn(() => []);
    const factory = delegatingSessionFactory(base, { remotes, configDir: root, receiptsDir: root });
    const agent = {
      ...AgentSpecSchema.parse({ id: "box", type: "orrery-daemon", profile: "box", workflow: "w" }),
      driver: "codex-app-server" as const,
    };
    await expect(factory({ host: watchedHost().host, agent, cwd: root })).rejects.toThrow(
      /driver: codex-app-server, but it is an orrery-daemon agent/,
    );
    expect(base).not.toHaveBeenCalled();
    expect(remotes).not.toHaveBeenCalled();
  });

  it("an agent that does not ask for the driver is refused nowhere", () => {
    const acp = AgentSpecSchema.parse({ id: "codex", command: "codex-acp" });
    for (const where of ["non-local-host", "launch", "remote-delegation"] as const)
      expect(codexAppServerRefused(acp, where)).toBeUndefined();
  });
});

describe.skipIf(process.platform === "win32")("the launch: the user's own Codex CLI", () => {
  async function fakeCodex(dir: string): Promise<string> {
    await mkdir(dir, { recursive: true });
    const file = join(dir, "codex");
    await writeFile(file, "#!/bin/sh\nexit 0\n");
    await chmod(file, 0o755);
    return file;
  }

  it("finds codex on the PATH the agent sees, and appends app-server after the agent's own arguments", async () => {
    const bin = await fakeCodex(join(root, "bin"));
    const agent = codex({ args: ["-c", "model=gpt-5"] });
    const launch = await codexAppServerLaunch(agent, { cwd: root, env: { PATH: join(root, "bin") } });
    expect(launch).toEqual({ command: bin, args: ["-c", "model=gpt-5", "app-server"], env: {} });
  });

  it("prefers the PATH in the agent's own environment, and takes a configured path as it is", async () => {
    const mine = await fakeCodex(join(root, "mine"));
    await fakeCodex(join(root, "system"));
    const agent = codex({ env: { PATH: join(root, "mine") } });
    expect((await codexAppServerLaunch(agent, { cwd: root, env: { PATH: join(root, "system") } })).command).toBe(mine);
    const pinned = await fakeCodex(join(root, "pinned"));
    expect((await codexAppServerLaunch(codex({ command: pinned }), { cwd: root, env: { PATH: "" } })).command).toBe(
      pinned,
    );
  });

  it("passes the agent's environment through exactly, CODEX_HOME and secret references included", async () => {
    await fakeCodex(join(root, "bin"));
    const env = { PATH: join(root, "bin"), CODEX_HOME: join(root, "home"), OPENAI_API_KEY: { secret: "openai" } };
    const launch = await codexAppServerLaunch(codex({ env }), { cwd: root });
    expect(launch.env).toEqual(env);
    expect(Object.keys(launch.env).sort()).toEqual(["CODEX_HOME", "OPENAI_API_KEY", "PATH"]);
  });

  it("refuses, naming what to do, when no Codex CLI is found", async () => {
    await expect(
      codexAppServerLaunch(codex(), { cwd: root, env: { PATH: join(root, "nothing") } }),
    ).rejects.toMatchObject({
      code: "AGENT_NOT_FOUND",
      message:
        'agent codex has driver: codex-app-server, but Orrery found no Codex CLI at "codex" on the agent\'s PATH. ' +
        "Install Codex (npm install -g @openai/codex) or set command to the path of its codex executable.",
    });
    const missing = join(root, "nowhere", "codex");
    await expect(codexAppServerLaunch(codex({ command: missing }), { cwd: root })).rejects.toThrow(
      `found no Codex CLI at ${JSON.stringify(missing)}. Install Codex`,
    );
  });

  it("does not take a file that is not executable", async () => {
    await mkdir(join(root, "bin"));
    await writeFile(join(root, "bin", "codex"), "not a program");
    await expect(codexAppServerLaunch(codex(), { cwd: root, env: { PATH: join(root, "bin") } })).rejects.toMatchObject({
      code: "AGENT_NOT_FOUND",
    });
  });
});

describe("the login check over account/read", () => {
  it("asks Codex for nothing beyond the account: no token refresh", () => {
    expect(CODEX_ACCOUNT_READ_PARAMS).toEqual({});
    expect(Object.isFrozen(CODEX_ACCOUNT_READ_PARAMS)).toBe(true);
  });

  it("passes every kind of account Codex 0.171.0 reports, reading only its kind", () => {
    const answers = [
      { account: { type: "apiKey" }, userId: null, requiresOpenaiAuth: true },
      {
        account: { type: "chatgpt", email: "a@example.com", planType: "plus", workspaceName: null },
        userId: "u",
        requiresOpenaiAuth: true,
      },
      {
        account: { type: "amazonBedrock", usesCodexManagedCredentials: false },
        userId: null,
        requiresOpenaiAuth: false,
      },
      { account: { type: "gcp" }, userId: null, requiresOpenaiAuth: false },
    ];
    for (const answer of answers) expect(codexLoginRefused("codex", answer)).toBeUndefined();
    expect(answers.map(codexAccountKind)).toEqual(["apiKey", "chatgpt", "amazonBedrock", "gcp"]);
  });

  it("passes a provider that needs no OpenAI sign-in", () => {
    const answer = { account: null, userId: null, requiresOpenaiAuth: false };
    expect(codexLoginRefused("codex", answer)).toBeUndefined();
    expect(codexAccountKind(answer)).toBe("none");
  });

  it("refuses a Codex that needs a login and has none, naming codex login", () => {
    const error = codexLoginRefused("codex", { account: null, userId: null, requiresOpenaiAuth: true });
    expect(error?.code).toBe("NOT_SUPPORTED");
    expect(error?.details).toEqual({ agentId: "codex", reason: "codex-login-required" });
    expect(error?.message).toBe(
      "agent codex: Codex is not signed in. Run `codex login` as the account Orrery runs Codex as " +
        "(with the same CODEX_HOME), then start the run again. Orrery does not sign in to Codex itself.",
    );
  });

  it("refuses an answer of any other shape, rather than guess", () => {
    for (const answer of [
      undefined,
      null,
      [],
      "signed in",
      {},
      { account: null },
      { account: null, requiresOpenaiAuth: "yes" },
      { account: { type: "oauth" }, requiresOpenaiAuth: true },
      { account: {}, requiresOpenaiAuth: true },
      { account: [], requiresOpenaiAuth: false },
      { account: "apiKey", requiresOpenaiAuth: false },
    ]) {
      expect(codexLoginRefused("codex", answer)?.code, JSON.stringify(answer)).toBe("AGENT_PROTOCOL");
      expect(codexAccountKind(answer)).toBeUndefined();
    }
  });
});
