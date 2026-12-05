/**
 * The Codex app-server driver on an SSH host (#1166): only `codex app-server` runs there,
 * started over the host's SSH configuration, checked and bound by the host before Orrery speaks
 * to it, owned by a supervisor there and stopped with a confirmation.
 *
 * `ssh` here is a stand-in that records its arguments, drops everything up to `--` and runs the
 * remote command line with the local shell and nothing of the daemon's environment beyond `PATH`
 * and `HOME` (as a login shell on another machine would start). The "Codex" there is a package
 * whose `bin/codex` is a copy of bash running the app-server stand-in
 * (fixtures/codex-app-server-stand-in.mjs) as a child, so the host's image checks and binding run
 * for real against pins the tests set; no account and no model are involved.
 */
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, readdirSync, realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentSpecSchema, HostSpecSchema, OrreryError, silentLogger } from "@orrery/core";
import {
  CODEX_SSH_LAUNCH_VARIABLE,
  SshHost,
  codexSshLaunch,
  codexSshRemoteScript,
  codexSshReportLine,
  codexSshSeparation,
  codexSshVerdict,
  openCodexAppServerSession,
  type AgentSession,
  type CodexSshPins,
  type CodexSshReport,
} from "../src/index.js";
import { CONFIG_ANSWERS, WRITE_SANDBOX, configRead } from "./codex-config-fixture.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/codex-app-server-stand-in.mjs", import.meta.url));
const TARGET = `linux-${process.arch}`;
const BASH = ["/usr/bin/bash", "/bin/bash"].find((p) => existsSync(p))!;

let dir: string;
let ws: string;
let sshLog: string;
let standInLog: string;
let codexBin: string;
let pins: CodexSshPins;
let host: SshHost;
const sessions: AgentSession[] = [];

const sha = (path: string) => createHash("sha256").update(readFileSync(path)).digest("hex");

/** A Codex package there: `bin/codex` (bash) running the stand-in, and a pinned package file. */
async function remotePackage(): Promise<void> {
  const root = join(dir, "remote-codex");
  await mkdir(join(root, "bin"), { recursive: true });
  codexBin = join(root, "bin", "codex");
  await copyFile(BASH, codexBin);
  await chmod(codexBin, 0o755);
  await writeFile(join(root, "codex-package.json"), '{"name":"stand-in"}\n');
  await writeFile(join(root, "stand-in.sh"), `"${process.execPath}" "${STAND_IN}" "$@"\nexit $?\n`);
  pins = {
    images: { "0.171.0": { [TARGET]: sha(codexBin) } },
    packageFiles: { "0.171.0": { [TARGET]: { "codex-package.json": sha(join(root, "codex-package.json")) } } },
  };
}

beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-codex-ssh-")));
  ws = join(dir, "remote-ws");
  await mkdir(ws);
  await mkdir(join(dir, "remote-bin"));
  sshLog = join(dir, "ssh.log");
  standInLog = join(dir, "stand-in.log");
  await remotePackage();
  const answers = {
    initialize: {
      userAgent: "orrery/0.171.0 (test)",
      codexHome: join(dir, ".codex"),
      platformFamily: "unix",
      platformOs: "linux",
    },
    ...Object.fromEntries(Object.entries(CONFIG_ANSWERS).map(([k, f]) => [k, f()])),
    "account/read": { account: { type: "apiKey" }, userId: null, requiresOpenaiAuth: true },
    "thread/start": {
      thread: { id: "thr_1" },
      model: "gpt-5.5",
      modelProvider: "openai",
      serviceTier: null,
      disabledPluginIds: [],
      cwd: ws,
      instructionSources: [],
      approvalPolicy: "on-request",
      approvalsReviewer: "user",
      sandbox: WRITE_SANDBOX,
      reasoningEffort: "low",
    },
    "model/list": { data: [], nextCursor: null },
    "thread/unsubscribe": { status: "unsubscribed" },
  };
  await writeFile(join(dir, "answers.json"), JSON.stringify(answers));
  const ssh = join(dir, "ssh");
  // Like ssh, it holds the only ends of Orrery's pipes: when it dies the connection is gone,
  // while what it started there runs on.
  await writeFile(
    ssh,
    `#!${process.execPath}
const { appendFileSync, existsSync } = require("node:fs");
const { spawn } = require("node:child_process");
const args = process.argv.slice(2);
const line = args.join(" ");
appendFileSync(${JSON.stringify(sshLog)}, line.replace(/\\n/g, " ") + "\\n");
if (!line.includes("orrery_relay") && line.includes("orrery_stop") && existsSync(${JSON.stringify(join(dir, "no-stop"))})) process.exit(255);
const remote = args.slice(args.indexOf("--") + 1).join(" ");
const child = spawn("bash", ["-c", remote], {
  env: { PATH: ${JSON.stringify(`${join(dir, "remote-bin")}:/usr/bin:/bin`)}, HOME: ${JSON.stringify(dir)} },
  stdio: ["pipe", "pipe", "inherit"],
});
process.stdin.pipe(child.stdin);
child.stdin.on("error", () => {});
child.stdout.pipe(process.stdout);
child.on("close", (code) => process.exit(code ?? 255));
`,
  );
  await chmod(ssh, 0o755);
  host = new SshHost(
    HostSpecSchema.parse({
      id: "build-box",
      type: "ssh",
      host: "build-box.invalid",
      sshBinary: ssh,
      remoteShell: "bash -c",
    }) as never,
  );
});
afterEach(async () => {
  await rm(join(dir, "no-stop"), { force: true });
  await Promise.all(sessions.splice(0).map((s) => s.close().catch(() => undefined)));
  // A failed case must not leave a stand-in behind for the next one to find.
  for (const pid of marked())
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      /* gone */
    }
  await rm(dir, { recursive: true, force: true });
});

const SECRET_VALUE = "sk-orrery-1166-it's $HOME";

const agent = (more: Record<string, unknown> = {}) =>
  AgentSpecSchema.parse({
    id: "codex",
    command: codexBin,
    args: [join(dir, "remote-codex", "stand-in.sh")],
    driver: "codex-app-server",
    hostId: "build-box",
    env: {
      ORRERY_STAND_IN_ANSWERS: join(dir, "answers.json"),
      ORRERY_STAND_IN_LOG: standInLog,
      ORRERY_STAND_IN_ECHO: "ORRERY_1166_KEY",
      ORRERY_1166_KEY: SECRET_VALUE,
    },
    ...more,
  });

const open = async (more: Partial<Parameters<typeof openCodexAppServerSession>[0]> = {}) => {
  const session = await openCodexAppServerSession({
    host,
    agent: agent(),
    cwd: ws,
    thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
    logger: silentLogger,
    remotePins: pins,
    ...more,
  });
  sessions.push(session);
  return session;
};

/** Every process on this machine that carries a Codex launch marker. */
function marked(): number[] {
  const pids: number[] = [];
  for (const entry of readdirSync("/proc")) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      if (readFileSync(`/proc/${entry}/environ`, "utf8").includes(`${CODEX_SSH_LAUNCH_VARIABLE}=`))
        pids.push(Number(entry));
    } catch {
      /* gone, or not ours */
    }
  }
  return pids;
}

const standInEntries = async (): Promise<Record<string, unknown>[]> =>
  existsSync(standInLog)
    ? (await readFile(standInLog, "utf8"))
        .split("\n")
        .filter(Boolean)
        .map((l) => JSON.parse(l) as Record<string, unknown>)
    : [];

const errorOf = async (p: Promise<unknown>) =>
  (await p.then(
    () => undefined,
    (e: unknown) => e,
  )) as OrreryError;

describe.skipIf(process.platform !== "linux")("Codex app-server on an SSH host (#1166)", () => {
  it("runs a turn there, with the environment over stdin and nothing of it in any argument list", async () => {
    const session = await open();
    expect(session.acpSessionId).toBe("thr_1");
    const texts: string[] = [];
    session.onUpdate((e) => {
      if (e.summary.kind === "agent_message_chunk" && e.summary.text) texts.push(e.summary.text);
    });
    await expect(session.prompt("hi")).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(texts.join("")).toContain("hello from the host");
    const [started] = await standInEntries();
    // The host started the checked file with Orrery's policy as session flags, then app-server,
    // in the working directory there, with the agent's variable from stdin.
    expect(started).toMatchObject({
      argv: expect.arrayContaining(["-c", 'approval_policy="on-request"', "app-server"]) as unknown,
      env: { ORRERY_1166_KEY: SECRET_VALUE },
      cwd: ws,
    });
    expect(await readFile(sshLog, "utf8")).not.toContain("sk-orrery-1166");
    expect(marked()).not.toHaveLength(0);
    await session.close();
    await session.terminated;
    // Closed means stopped there: nothing of the launch runs, confirmed over its own connection.
    expect(marked()).toEqual([]);
    const lines = (await readFile(sshLog, "utf8")).trim().split("\n");
    expect(lines.some((l) => l.includes("orrery_relay"))).toBe(true);
    expect(lines.filter((l) => !l.includes("orrery_relay") && l.includes("orrery_stop")).length).toBeGreaterThan(0);
  });

  it("reaps what the app-server left there when the connection is lost, and confirms it", async () => {
    const launch = codexSshLaunch({
      host,
      agentId: "codex",
      command: codexBin,
      args: [join(dir, "remote-codex", "stand-in.sh"), "app-server"],
      cwd: ws,
      env: { ...agent().env, ORRERY_STAND_IN_CHILD: "1" },
      imageRefusal: (_t, why) => new OrreryError("NOT_SUPPORTED", why),
      pins,
    });
    await launch.ready;
    await expect.poll(async () => (await standInEntries()).some((e) => "child" in e)).toBe(true);
    expect(marked().length).toBeGreaterThanOrEqual(2);
    // ssh dies as a lost connection would end it
    launch.handle.kill("SIGKILL");
    await launch.handle.exited;
    expect(marked()).toEqual([]);
  });

  it("does not count the app-server stopped when the host cannot confirm it", async () => {
    await writeFile(join(dir, "no-stop"), "");
    const session = await open();
    const error = await errorOf(session.close());
    expect(error).toMatchObject({ code: "AGENT_TRANSPORT", details: { reason: "remote-cleanup-unconfirmed" } });
    await rm(join(dir, "no-stop"));
    // the host's own watchdog (heartbeat gone, input ended) is what remains; here Orrery retries
    const launch = codexSshLaunch({
      host,
      agentId: "codex",
      command: codexBin,
      args: [join(dir, "remote-codex", "stand-in.sh")],
      cwd: ws,
      env: agent().env as Record<string, string>,
      imageRefusal: (_t, why) => new OrreryError("NOT_SUPPORTED", why),
      pins,
    });
    await launch.ready;
    await launch.cleanup();
    await launch.handle.exited;
  });

  it("checks the roots against Orrery's protected paths where the host shares this machine's view of its files", async () => {
    const error = await errorOf(open({ protectedPaths: [join(ws, ".orrery")] }));
    expect(error.message).toContain(
      `the thread could write ${ws}, which overlaps Orrery's protected ${join(ws, ".orrery")}`,
    );
    // apart from the roots (this test's directory is under /tmp, itself a root): the session opens
    await (await open({ protectedPaths: ["/orrery-1166-nowhere/config"] })).close();
  });

  it("refuses when it cannot tell the roots apart from Orrery's protected paths", async () => {
    const local = () => ({
      bootId: readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim(),
      mntNs: "mnt:[0]",
    });
    const error = await errorOf(open({ protectedPaths: ["/orrery-1166-nowhere/config"], remoteLocalView: local }));
    expect(error.message).toContain(
      "Orrery cannot establish that the thread's writable roots on host build-box are apart from its protected files (host build-box runs on Orrery's own kernel in another mount namespace",
    );
    expect(marked()).toEqual([]);
  });

  it("refuses a session that can write on another kernel, and opens a read-only one there", async () => {
    // A synthetic host on another kernel: its storage could be anything, so nothing tells its
    // roots apart from Orrery's protected files.
    const elsewhere = () => ({ bootId: "another-kernel", mntNs: "mnt:[1]" });
    const error = await errorOf(open({ protectedPaths: ["/orrery-1166-nowhere/config"], remoteLocalView: elsewhere }));
    expect(error.message).toContain(
      "Orrery cannot establish that the thread's writable roots on host build-box are apart from its protected files (host build-box runs another kernel",
    );
    expect(marked()).toEqual([]);
    const answers = JSON.parse(await readFile(join(dir, "answers.json"), "utf8")) as {
      "thread/start": { sandbox: unknown };
      "config/read": unknown;
    };
    answers["thread/start"].sandbox = { type: "readOnly" };
    answers["config/read"] = configRead({ sandbox_mode: "read-only" });
    await writeFile(join(dir, "answers.json"), JSON.stringify(answers));
    const session = await open({
      protectedPaths: ["/orrery-1166-nowhere/config"],
      remoteLocalView: elsewhere,
      thread: { approvalPolicy: "on-request", sandbox: "read-only" },
    });
    await session.close();
  });

  it("keeps a launch fenced while ssh is gone and the host cannot confirm the stop", async () => {
    const launch = codexSshLaunch({
      host,
      agentId: "codex",
      command: codexBin,
      args: [join(dir, "remote-codex", "stand-in.sh")],
      cwd: ws,
      env: agent().env as Record<string, string>,
      imageRefusal: (_t, why) => new OrreryError("NOT_SUPPORTED", why),
      pins,
    });
    await launch.ready;
    await writeFile(join(dir, "no-stop"), "");
    launch.handle.kill("SIGKILL");
    let settled = false;
    void launch.handle.exited.then(() => (settled = true));
    await expect(launch.cleanup()).rejects.toMatchObject({ details: { reason: "remote-cleanup-unconfirmed" } });
    await new Promise((r) => setTimeout(r, 300));
    // ssh here is gone, yet the launch is not counted ended
    expect(settled).toBe(false);
    await rm(join(dir, "no-stop"));
    await launch.cleanup();
    await launch.handle.exited;
    expect(marked()).toEqual([]);
  });

  it("starts no replacement while the lost app-server's stop is unconfirmed, and ends the session", async () => {
    const session = await open({
      agent: agent({ env: { ...agent().env, ORRERY_STAND_IN_LINGER: "1" } }),
      remoteHeartbeat: { intervalMs: 500, timeoutS: 2, graceS: 1 },
    });
    // The connection is lost as a dropped network would lose it: ssh here dies, Codex there runs on.
    const sshPid = readdirSync("/proc")
      .filter((e) => /^\d+$/.test(e))
      .find((e) => {
        try {
          const cmd = readFileSync(`/proc/${e}/cmdline`, "utf8");
          return cmd.includes(join(dir, "ssh")) && cmd.includes("orrery_relay");
        } catch {
          return false;
        }
      });
    await writeFile(join(dir, "no-stop"), "");
    process.kill(Number(sshPid), "SIGKILL");
    // A prompt in flight as the connection drops fails with it; the next one would restart Codex.
    await errorOf(session.prompt("again"));
    const error = await errorOf(session.prompt("and again"));
    expect(error).toBeInstanceOf(OrreryError);
    expect(error.message).toContain("could not be confirmed gone, so Orrery does not start another on its thread");
    expect((await standInEntries()).filter((e) => "argv" in e)).toHaveLength(1);
    expect(marked().length).toBeGreaterThan(0);
    await rm(join(dir, "no-stop"));
    // What Orrery could not stop, the host's own watchdog does once the input ended.
    await expect.poll(() => marked(), { timeout: 15_000 }).toEqual([]);
  });

  describe("refuses before Codex starts", () => {
    it("a Codex there that is not a pinned build", async () => {
      const error = await errorOf(
        open({ remotePins: { ...pins, images: { "0.171.0": { [TARGET]: "0".repeat(64) } } } }),
      );
      expect(error).toMatchObject({ code: "NOT_SUPPORTED", details: { reason: "codex-image-unverified" } });
      expect(error.message).toContain("on host build-box is not a build Orrery verified");
      expect(await standInEntries()).toEqual([]);
      expect(marked()).toEqual([]);
    });

    it("a package file that is not the pinned one", async () => {
      await writeFile(join(dir, "remote-codex", "codex-package.json"), "{}\n");
      const error = await errorOf(open());
      expect(error.message).toContain(
        "the package's codex-package.json on host build-box is not the file Orrery verified",
      );
      expect(await standInEntries()).toEqual([]);
    });

    it("a bubblewrap on Codex's PATH there that is not root's alone", async () => {
      await writeFile(join(dir, "remote-bin", "bwrap"), "#!/bin/sh\n");
      await chmod(join(dir, "remote-bin", "bwrap"), 0o755);
      const error = await errorOf(open());
      expect(error.message).toContain(`Codex would run the bubblewrap at ${join(dir, "remote-bin", "bwrap")}`);
      expect(await standInEntries()).toEqual([]);
    });

    it("a process that does not run the file the host checked (bound after the start)", async () => {
      // A script is checked as a file, but the kernel runs its interpreter.
      const script = join(dir, "remote-codex", "bin", "codex");
      await rm(script);
      await writeFile(script, `#!${BASH}\n"${process.execPath}" "${STAND_IN}" "$@"\n`);
      await chmod(script, 0o755);
      const error = await errorOf(open({ remotePins: { ...pins, images: { "0.171.0": { [TARGET]: sha(script) } } } }));
      expect(error.message).toContain("does not run the Codex file the host checked before starting it");
      // killed before Orrery said anything to it
      expect((await standInEntries()).filter((e) => "method" in e)).toEqual([]);
      expect(marked()).toEqual([]);
    });

    it("a Codex missing there, naming the host", async () => {
      const error = await errorOf(open({ agent: agent({ command: "codex-not-installed" }) }));
      expect(error).toMatchObject({ code: "AGENT_NOT_FOUND" });
      expect(error.message).toContain("host build-box has no Codex CLI");
    });

    it("a working directory that is not there", async () => {
      const error = await errorOf(open({ cwd: join(dir, "nowhere") }));
      expect(error).toMatchObject({ code: "CONFIG_INVALID" });
    });

    it("Orrery's hook, before ssh runs", async () => {
      const hook = { sessionFlags: [], command: "x", admit: async () => undefined } as never;
      const error = await errorOf(open({ nativeToolHook: hook }));
      expect(error).toMatchObject({ code: "NOT_SUPPORTED", details: { reason: "codex-remote-hook" } });
      expect(existsSync(sshLog)).toBe(false);
    });

    it("a secret reference, before ssh runs", async () => {
      const error = await errorOf(
        open({
          agent: agent({ env: { TOKEN: { secret: "tok" } } }),
          secrets: { tok: { host: "build-box", provider: "env", name: "TOKEN_SRC" } } as never,
        }),
      );
      expect(error).toMatchObject({ code: "NOT_SUPPORTED", details: { reason: "codex-remote-secret" } });
      expect(existsSync(sshLog)).toBe(false);
    });
  });
});

describe("the host's report (#1166)", () => {
  const paths = ["codex-package.json"];
  const PINS: CodexSshPins = {
    images: { "0.171.0": { "linux-x64": "a".repeat(64) } },
    packageFiles: { "0.171.0": { "linux-x64": { "codex-package.json": "b".repeat(64) } } },
  };
  const b64 = (s: string) => Buffer.from(s).toString("base64");
  const read = (lines: string[]): CodexSshReport => {
    const report: CodexSshReport = { files: new Map() };
    for (const l of lines) expect(codexSshReportLine(`Orrery-CODEX-SSH ${l}`, report)).not.toBe(false);
    return report;
  };
  const good = [
    "target Linux x86_64",
    `entry ${b64("/opt/codex/bin/codex")} ${"a".repeat(64)} 64769 1162`,
    `file 0 ok ${"b".repeat(64)}`,
    "bwrap ok",
    "tmpdir -",
    `cwd ${b64("/work")}`,
    `host 0f0e-boot ${b64("mnt:[4026531841]")}`,
  ];

  it("accepts a pinned build and package, and names the version", () => {
    expect(codexSshVerdict("h", read(good), PINS, paths)).toEqual({
      version: "0.171.0",
      target: "linux-x64",
      cwd: "/work",
      view: { bootId: "0f0e-boot", mntNs: "mnt:[4026531841]" },
    });
  });

  it("refuses another machine, an unpinned build, a command outside bin, and a report that lacks a check", () => {
    const verdict = (lines: string[]) => codexSshVerdict("h", read(lines), PINS, paths);
    expect(verdict(["target Darwin arm64", ...good.slice(1)])).toMatchObject({
      refusal: "Orrery has no verified Codex build for host h (Darwin-arm64)",
    });
    expect(
      verdict([good[0]!, `entry ${b64("/opt/codex/bin/codex")} ${"c".repeat(64)} 1 2`, ...good.slice(2)]),
    ).toMatchObject({
      refusal: expect.stringContaining("is not a build Orrery verified") as unknown,
    });
    expect(
      verdict([good[0]!, `entry ${b64("/opt/codex/codex")} ${"a".repeat(64)} 1 2`, ...good.slice(2)]),
    ).toMatchObject({
      refusal: "its command on host h is not the bin/codex of a Codex package",
    });
    expect(verdict(good.filter((l) => !l.startsWith("bwrap")))).toMatchObject({
      refusal: "host h did not report every check Orrery asked for",
    });
    expect(verdict([...good.filter((l) => !l.startsWith("bwrap")), `bwrap entry ${b64("")}`])).toMatchObject({
      refusal: expect.stringContaining('has the entry ""') as unknown,
    });
  });

  it("refuses a line it does not know, a repeated one, and text that is not base64", () => {
    const report: CodexSshReport = { files: new Map() };
    expect(codexSshReportLine("hello", report)).toBe(false);
    expect(codexSshReportLine("Orrery-CODEX-SSH target Linux x86_64", report)).toBe(true);
    expect(codexSshReportLine("Orrery-CODEX-SSH target Linux x86_64", report)).toBe(false);
    expect(codexSshReportLine("Orrery-CODEX-SSH cwd not*base64", report)).toBe(false);
    expect(codexSshReportLine("Orrery-CODEX-SSH end", report)).toBe("end");
  });

  it("puts names, the directory, the command and its arguments in the script, quoted, and no value", () => {
    const script = codexSshRemoteScript({
      agentId: "a",
      hostId: "h",
      command: "/opt/co dex/bin/codex",
      args: ["-c", 'approval_policy="on-request"', "app-server"],
      cwd: "/work/o'brien",
      names: ["FOO"],
      withheld: ["TOKEN"],
      token: "0123456789abcdef0123456789abcdef",
      packagePaths: paths,
    });
    expect(script).toContain("unset TOKEN || exit 125");
    expect(script).toContain(`cd '/work/o'\\''brien' 2>/dev/null || exit 122`);
    expect(script).toContain(`command -v -- '/opt/co dex/bin/codex'`);
    expect(script).toContain(`exec "$orrery_exe" -c 'approval_policy="on-request"' app-server`);
    expect(script).toContain("case $orrery_n in FOO) ;;");
    expect(() =>
      codexSshRemoteScript({
        agentId: "a",
        hostId: "h",
        command: "codex",
        args: [],
        cwd: "/",
        names: ["BAD NAME"],
        token: "0123456789abcdef0123456789abcdef",
        packagePaths: paths,
      }),
    ).toThrow(/cannot be set on host 'h'/);
  });
});

describe("telling an SSH host's writable roots apart from Orrery's protected files (#1166)", () => {
  const here = { bootId: "here", mntNs: "mnt:[1]" };

  it("is the same view on this kernel in this mount namespace: the local check applies", () => {
    expect(codexSshSeparation("h", { bootId: "here", mntNs: "mnt:[1]" }, here)).toBe("same-view");
  });

  it("is unknown on this kernel in another mount namespace, such as a container, or one it did not name", () => {
    expect(codexSshSeparation("h", { bootId: "here", mntNs: "mnt:[2]" }, here)).toEqual({
      problem: expect.stringContaining("another mount namespace") as unknown,
    });
    expect(codexSshSeparation("h", { bootId: "here", mntNs: "" }, { bootId: "here", mntNs: "" })).toEqual({
      problem: expect.stringContaining("another mount namespace") as unknown,
    });
  });

  it("is never separate on another kernel: Orrery has no trusted evidence of where that storage is", () => {
    expect(codexSshSeparation("h", { bootId: "there", mntNs: "mnt:[1]" }, here)).toEqual({
      problem: expect.stringContaining("runs another kernel") as unknown,
    });
  });

  it("is unknown when Orrery cannot read its own machine's view", () => {
    expect(codexSshSeparation("h", { bootId: "here", mntNs: "mnt:[1]" }, undefined)).toMatchObject({
      problem: expect.stringContaining("cannot read its own machine") as unknown,
    });
  });
});
