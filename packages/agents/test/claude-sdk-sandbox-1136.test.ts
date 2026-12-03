/**
 * Claude Code's command sandbox, configured per agent by ORCA on the Claude Agent SDK route
 * (#1136): the agent's write paths and network allowlist reach Claude Code's `sandbox` option
 * beside ORCA's protected paths, write paths that touch those are refused, a sandbox that cannot
 * start here refuses the session, and Claude Code's network asks (`SandboxNetworkAccess`) reach
 * ORCA's policy, where only a person may allow a host. What the real Claude Code does with them
 * is observed in `packages/cli/test/claude-sdk-acceptance-1120.test.ts`.
 */
import { chmod, mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentSpecSchema, silentLogger, type ConfiguredPermissionPolicy } from "@orca/core";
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
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orca-claude-sandbox-1136-")));
  ws = join(dir, "ws");
  store = join(dir, "cfg", ".orca");
  auth = join(dir, "cfg", "auth");
  await mkdir(ws, { recursive: true });
  await mkdir(join(store, "work"), { recursive: true });
  await mkdir(auth, { recursive: true });
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const guards = () => ({
  readOnly: [join(dir, "cfg", "orca.config.yaml"), store],
  noAccess: [auth],
  agentAreas: [join(store, "work")],
});

const parse = (claudeCode: unknown) =>
  AgentSpecSchema.safeParse({ id: "c", driver: "claude-agent-sdk", command: "claude", claudeCode });

describe("the agent's sandbox rules (#1136)", () => {
  it("are accepted in config as rules that turn the sandbox on, with settingSources: []", () => {
    const rules = {
      writePaths: ["/var/cache/build"],
      network: { allowedDomains: ["registry.npmjs.org", "*.github.com"], unknownHosts: "deny" },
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
  });

  it("reach Claude Code's sandbox beside ORCA's protected paths, every command still asked", () => {
    const settings = claudeSandboxSettings(guards(), {
      writePaths: ["/var/cache/build"],
      network: {
        allowedDomains: ["registry.npmjs.org"],
        unknownHosts: "deny",
        allowUnixSockets: ["/var/run/docker.sock"],
      },
    });
    expect(settings).toEqual({
      enabled: true,
      failIfUnavailable: true,
      autoAllowBashIfSandboxed: false,
      allowUnsandboxedCommands: false,
      filesystem: {
        allowWrite: ["/var/cache/build"],
        denyRead: [auth],
        denyWrite: [join(dir, "cfg", "orca.config.yaml"), store, auth],
      },
      network: {
        allowedDomains: ["registry.npmjs.org"],
        strictAllowlist: true,
        allowUnixSockets: ["/var/run/docker.sock"],
      },
    });
    // Unknown hosts are asked about by default: no strict allowlist.
    expect(claudeSandboxSettings(undefined, { network: { allowedDomains: ["a.com"] } })).toMatchObject({
      network: { allowedDomains: ["a.com"] },
    });
    expect(claudeSandboxSettings(undefined, { network: { unknownHosts: "ask" } })).not.toHaveProperty("network");
    // The rules on the SDK route are the same settings.
    expect(
      claudeSdkSettingOptions({ settingSources: [], sandbox: { network: { allowedDomains: ["a.com"] } } }, guards()),
    ).toEqual({
      settingSources: [],
      sandbox: claudeSandboxSettings(guards(), { network: { allowedDomains: ["a.com"] } }),
    });
  });

  it("refuse write paths that are, lie inside or hold ORCA's protected paths, links followed", async () => {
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

  it("is refused on a platform ORCA does not run it on", () => {
    expect(claudeSandboxAvailability("win32", "")).toEqual({
      available: false,
      reason: "ORCA does not run Claude Code's sandbox on win32",
    });
  });
});

describe("Claude Code's network asks reach ORCA's policy (#1136)", () => {
  const ctx = (toolUseID: string) => ({ signal: new AbortController().signal, toolUseID, suggestions: [] }) as never;

  function bridge(permissions: ConfiguredPermissionPolicy, answer?: string) {
    const asked: { title: string; options: string[] }[] = [];
    const b = claudeSdkPermissionBridge({
      agent: { id: "claude-sdk", permissions },
      sessionId: "sess_x",
      cwd: ws,
      protectedPaths: guards(),
      liveTurn: () => ({ id: "turn-1", signal: new AbortController().signal }),
      parentOf: () => undefined,
      logger: silentLogger,
      ...(answer !== undefined
        ? {
            askPermission: async (req) => {
              asked.push({ title: req.toolCall.title ?? "", options: req.options.map((o) => o.name) });
              return answer;
            },
          }
        : {}),
    });
    return { ...b, asked };
  }

  it("a rule's deny refuses the host before anyone is asked", async () => {
    const b = bridge(
      { rules: [{ match: { kind: "fetch", titlePattern: "^Connect to .*\\.evil\\.example$" }, decision: "deny" }] },
      "allow",
    );
    const out = await b.canUseTool(CLAUDE_SANDBOX_NETWORK_ASK, { host: "x.evil.example" }, ctx("n1"));
    expect(out).toMatchObject({ behavior: "deny", message: CLAUDE_SDK_DENIALS.policy });
    expect(b.asked).toEqual([]);
  });

  it("a rule's allow does not allow a host: a person decides, and is told the allow lasts the session", async () => {
    const permissions: ConfiguredPermissionPolicy = {
      default: "allow",
      rules: [{ match: { kind: "fetch" }, decision: "allow" }],
    };
    // Nobody to ask: refused.
    expect(
      await bridge(permissions).canUseTool(CLAUDE_SANDBOX_NETWORK_ASK, { host: "a.com" }, ctx("n2")),
    ).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.noAnswerer,
    });
    // A person allows it, for this ask, with nothing for Claude Code to remember from ORCA.
    const yes = bridge(permissions, "allow");
    const out = await yes.canUseTool(CLAUDE_SANDBOX_NETWORK_ASK, { host: "a.com" }, ctx("n3"));
    expect(out).toEqual({ behavior: "allow", updatedInput: { host: "a.com" }, toolUseID: "n3" });
    // Titled as Claude's ACP adapter titles it, so one rule reads it alike on both routes; the
    // host is in the call's input and in Claude Code's own description on the card.
    expect(yes.asked).toEqual([
      { title: "SandboxNetworkAccess", options: ["Allow this host for the session", "Reject"] },
    ]);
    // A person declines it.
    const no = bridge(permissions, "reject");
    expect(await no.canUseTool(CLAUDE_SANDBOX_NETWORK_ASK, { host: "a.com" }, ctx("n4"))).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.declined,
    });
  });
});
