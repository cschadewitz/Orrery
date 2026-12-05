/**
 * Claude Code's command sandbox, configured per agent by Orrery on the Claude Agent SDK route
 * (#1136): the agent's write paths and network allowlist reach Claude Code's `sandbox` option
 * beside Orrery's protected paths, write paths that touch those are refused, a sandbox that cannot
 * start here refuses the session, and Claude Code's network asks (`SandboxNetworkAccess`) reach
 * Orrery's policy, where only a person may allow a host. What the real Claude Code does with them
 * is observed in `packages/cli/test/claude-sdk-acceptance-1120.test.ts`.
 */
import { chmod, mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import {
  CLAUDE_SANDBOX_NETWORK_ASK,
  CLAUDE_SDK_DENIALS,
  claudeCodeOptions,
  claudeSandboxAvailability,
  claudeSandboxRequested,
  claudeSandboxSettings,
  claudeSandboxWritePathsProblem,
  claudeSdkPermissionBridge,
  claudeSdkSettingOptions,
} from "../src/index.js";

let dir: string;
let ws: string;
let store: string;
let auth: string;
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sandbox-1136-")));
  ws = join(dir, "ws");
  store = join(dir, "cfg", ".orrery");
  auth = join(dir, "cfg", "auth");
  await mkdir(ws, { recursive: true });
  await mkdir(join(store, "work"), { recursive: true });
  await mkdir(auth, { recursive: true });
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const guards = () => ({
  readOnly: [join(dir, "cfg", "orrery.config.yaml"), store],
  noAccess: [auth],
  agentAreas: [join(store, "work")],
});

const parse = (claudeCode: unknown) =>
  AgentSpecSchema.safeParse({ id: "c", driver: "claude-agent-sdk", command: "claude", claudeCode });

describe("the agent's sandbox rules (#1136)", () => {
  it("are accepted in config as rules that turn the sandbox on, with settingSources: []", () => {
    const rules = {
      writePaths: ["/var/cache/build"],
      network: { allowedDomains: ["registry.npmjs.org", "*.github.com"] },
    };
    const ok = parse({ settingSources: [], sandbox: rules });
    expect(ok.success).toBe(true);
    expect(claudeSandboxRequested(ok.data?.claudeCode)).toBe(true);
    // Settings files would merge their own exceptions in, as for sandbox: on.
    expect(parse({ sandbox: rules }).success).toBe(false);
    expect(parse({ settingSources: ["user"], sandbox: rules }).success).toBe(false);
    expect(claudeSandboxRequested({ sandbox: "off" })).toBe(false);
  });

  it("take hosts only: no scheme, port, path, upper case or bare wildcard", () => {
    for (const host of ["https://a.com", "a.com:443", "a.com/x", "A.com", "*", "*.", "a..com", ""])
      expect(parse({ settingSources: [], sandbox: { network: { allowedDomains: [host] } } }).success, host).toBe(false);
    for (const host of ["a.com", "*.a.com", "localhost", "10.0.0.1"])
      expect(parse({ settingSources: [], sandbox: { network: { allowedDomains: [host] } } }).success, host).toBe(true);
    expect(parse({ settingSources: [], sandbox: { writePaths: ["relative/dir"] } }).success).toBe(false);
    expect(parse({ settingSources: [], sandbox: { network: { anything: true } } }).success).toBe(false);
    // No interactive host grants on this route (#1136 review): there is no "ask" to choose.
    expect(parse({ settingSources: [], sandbox: { network: { unknownHosts: "ask" } } }).success).toBe(false);
  });

  it("reach Claude Code's sandbox beside Orrery's protected paths, every command still asked", () => {
    const settings = claudeSandboxSettings(
      guards(),
      {
        writePaths: ["/var/cache/build"],
        network: {
          allowedDomains: ["registry.npmjs.org"],
          allowUnixSockets: ["/var/run/docker.sock"],
        },
      },
      true,
    );
    expect(settings).toEqual({
      enabled: true,
      failIfUnavailable: true,
      autoAllowBashIfSandboxed: false,
      allowUnsandboxedCommands: false,
      filesystem: {
        allowWrite: ["/var/cache/build"],
        denyRead: [auth],
        denyWrite: [join(dir, "cfg", "orrery.config.yaml"), store, auth],
      },
      network: {
        allowedDomains: ["registry.npmjs.org"],
        strictAllowlist: true,
        allowUnixSockets: ["/var/run/docker.sock"],
      },
    });
    // On the SDK route every other host is refused unasked, with rules or with sandbox: on alone.
    expect(
      claudeSdkSettingOptions({ settingSources: [], sandbox: { network: { allowedDomains: ["a.com"] } } }, guards()),
    ).toEqual({
      settingSources: [],
      sandbox: claudeSandboxSettings(guards(), { network: { allowedDomains: ["a.com"] } }, true),
    });
    expect(claudeSdkSettingOptions({ settingSources: [], sandbox: "on" }, guards()).sandbox).toMatchObject({
      network: { strictAllowlist: true },
    });
    // The ACP route's sandbox: on is unchanged since #1134: no network settings of Orrery's.
    expect(claudeCodeOptions({ settingSources: [], sandbox: "on" }, guards())?.["settings"]).toEqual({
      sandbox: claudeSandboxSettings(guards()),
    });
    expect(claudeSandboxSettings(guards())).not.toHaveProperty("network");
  });

  it("refuse write paths that are, lie inside or hold Orrery's protected paths, links followed", async () => {
    const check = (writePaths: string[], remote = false) =>
      claudeSandboxWritePathsProblem({ writePaths }, guards(), remote);
    expect(check([join(dir, "elsewhere")])).toBeUndefined();
    expect(check([store])).toMatch(/protected path/);
    expect(check([join(store, "work")])).toMatch(/protected path/); // no agent-area exception here
    expect(check([join(auth, "sub")])).toMatch(/protected path/);
    expect(check([join(dir, "cfg")])).toMatch(/protected path/); // holds the store and credentials
    expect(check(["/"])).toMatch(/protected path/);
    await symlink(store, join(dir, "link"));
    expect(check([join(dir, "link")])).toMatch(/protected path/);
    // On an SSH host the paths are on another machine: refused, whatever they are.
    expect(check([join(dir, "elsewhere")], true)).toMatch(/SSH host/);
    expect(claudeSandboxWritePathsProblem({ network: {} }, guards(), true)).toBeUndefined();
    // The session's settings are refused with the reason, before anything starts.
    expect(() => claudeSdkSettingOptions({ settingSources: [], sandbox: { writePaths: [store] } }, guards())).toThrow(
      /claudeCode: sandbox writePaths .* protected path/,
    );
    expect(() =>
      claudeSdkSettingOptions({ settingSources: [], sandbox: { writePaths: ["/tmp/x"] } }, guards(), { remote: true }),
    ).toThrow(/SSH host/);
  });

  it("are the SDK route's only: the ACP route refuses them rather than drop them", () => {
    expect(() => claudeCodeOptions({ settingSources: [], sandbox: { writePaths: ["/tmp/x"] } }, guards())).toThrow(
      /need driver: claude-agent-sdk/,
    );
    expect(claudeCodeOptions({ settingSources: [], sandbox: "on" }, guards())).toMatchObject({
      settings: { sandbox: claudeSandboxSettings(guards()) },
    });
  });
});

describe("whether the sandbox can start here (#1136)", () => {
  it("on Linux needs bwrap and socat on the PATH Claude Code runs with", async () => {
    const bin = join(dir, "bin");
    await mkdir(bin);
    expect(claudeSandboxAvailability("linux", bin)).toEqual({
      available: false,
      reason: expect.stringMatching(/needs bwrap and socat/),
    });
    for (const name of ["bwrap", "socat"]) {
      await writeFile(join(bin, name), "#!/bin/sh\n");
      await chmod(join(bin, name), 0o755);
    }
    // Not executable is not there.
    await chmod(join(bin, "socat"), 0o644);
    expect(claudeSandboxAvailability("linux", bin)).toMatchObject({ reason: expect.stringMatching(/needs socat/) });
    await chmod(join(bin, "socat"), 0o755);
    expect(claudeSandboxAvailability("linux", `/nowhere:${bin}`)).toEqual({ available: true });
    expect(claudeSandboxAvailability("linux", undefined)).toMatchObject({ available: false });
  });

  it("is refused on a platform Orrery does not run it on", () => {
    expect(claudeSandboxAvailability("win32", "")).toEqual({
      available: false,
      reason: "Orrery does not run Claude Code's sandbox on win32",
    });
  });
});

describe("Claude Code's network asks are held (#1136 review)", () => {
  const ctx = (toolUseID: string) => ({ signal: new AbortController().signal, toolUseID, suggestions: [] }) as never;

  it("denies a host ask unasked, whatever a rule or the answerer would say", async () => {
    const asked: string[] = [];
    const b = claudeSdkPermissionBridge({
      agent: {
        id: "claude-sdk",
        permissions: { default: "allow", rules: [{ match: { kind: "fetch" }, decision: "allow" }] },
      },
      sessionId: "sess_x",
      cwd: ws,
      protectedPaths: guards(),
      liveTurn: () => ({ id: "turn-1", signal: new AbortController().signal }),
      parentOf: () => undefined,
      logger: silentLogger,
      askPermission: async (req) => {
        asked.push(req.toolCall.title ?? "");
        return "allow";
      },
    });
    expect(await b.canUseTool(CLAUDE_SANDBOX_NETWORK_ASK, { host: "a.com" }, ctx("n1"))).toEqual({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.sandboxNetwork,
      toolUseID: "n1",
    });
    expect(asked).toEqual([]);
  });
});
