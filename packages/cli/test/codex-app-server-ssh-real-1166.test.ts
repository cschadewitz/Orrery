/**
 * The Codex app-server driver on an SSH host (#1166) against the real pinned `codex app-server`
 * (ORRERY_CODEX_BIN) and the shared model stand-in, over a real SSH connection: a throwaway
 * loopback sshd, the real `ssh` client and the default `bash -lc` remote shell. Both ends are on
 * this machine, so the "host" checks the real Codex package against Orrery's own pins, and a
 * process the remote side started can be checked gone. Skipped without ORRERY_CODEX_BIN, or without
 * `/usr/sbin/sshd` unless ORRERY_REQUIRE_SSHD=1 (the acceptance workflow sets both).
 */
import { mkdir, mkdtemp, readdir, realpath, rm, writeFile } from "node:fs/promises";
import { readFileSync, readdirSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, HostSpecSchema, silentLogger } from "@orrery/core";
import { CODEX_SSH_LAUNCH_VARIABLE, SshHost, openCodexAppServerSession } from "@orrery/agents";
import { loopbackSshd, type LoopbackSshd } from "@orrery/testing/two-daemons";
import { modelStandIn, script, type ModelStandIn } from "./codex-model-stand-in.js";

const CODEX = process.env.ORRERY_CODEX_BIN;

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

describe.skipIf(!CODEX || process.platform !== "linux")("the driver on an SSH host, real Codex (#1166)", () => {
  let sshd: LoopbackSshd | undefined;
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let codexHome: string;
  let host: SshHost;
  beforeAll(async () => {
    sshd = await loopbackSshd({ commands: true });
    model = await modelStandIn();
    // Under $HOME, as a user's workspace would be: a workspace-write sandbox may always write /tmp.
    root = await realpath(await mkdtemp(join(homedir(), ".orrery-1166-")));
    workspace = join(root, "work");
    codexHome = join(root, "codex-home");
    await mkdir(workspace);
    await mkdir(codexHome);
    await writeFile(
      join(codexHome, "config.toml"),
      [
        `model = "gpt-5.5"`,
        `model_provider = "standin"`,
        `[model_providers.standin]`,
        `name = "standin"`,
        `base_url = "${model.url}"`,
        `wire_api = "responses"`,
        `env_key = "ORRERY_1166_KEY"`,
      ].join("\n") + "\n",
    );
    if (sshd)
      host = new SshHost(
        HostSpecSchema.parse({
          id: "loopback",
          type: "ssh",
          host: "127.0.0.1",
          user: sshd.user,
          sshArgs: sshd.sshArgs.slice(0, -1),
        }) as never,
        { sftp: false },
      );
  }, 60_000);
  afterAll(async () => {
    model?.server.close();
    await sshd?.close();
    if (root) await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });

  const open = () =>
    openCodexAppServerSession({
      host,
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1166_KEY: "sk-orrery-1166-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        permissions: { default: "allow" },
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      // As the factory gives them: this "host" shares Orrery's view of its files, so the roots
      // there are checked against them as on Orrery's own machine.
      protectedPaths: [join(root, "orrery-config")],
      logger: silentLogger,
    });

  it("runs a scripted turn there on the person's own Codex login, and leaves nothing running", async () => {
    // Without sshd there is nothing to run; the workflow requires it (ORRERY_REQUIRE_SSHD=1).
    if (!sshd) return;
    const session = await open();
    try {
      const texts: string[] = [];
      session.onUpdate((e) => {
        if (e.summary.kind === "agent_message_chunk" && e.summary.text) texts.push(e.summary.text);
      });
      const result = await session.prompt(script(), { timeoutMs: 60_000 });
      expect(result.stopReason).toBe("end_turn");
      expect(texts.join("")).toBe("done");
      expect(marked().length).toBeGreaterThan(0);
    } finally {
      await session.close();
    }
    await session.terminated;
    expect(marked()).toEqual([]);
  }, 120_000);

  it("clears the workspace there of what a cancelled command's sandbox left (#1068)", async () => {
    if (!sshd) return;
    const files = async () => (await readdir(workspace)).sort();
    const session = await open();
    try {
      const cmd = "echo started > started.txt; sleep 30";
      const turn = session.prompt(script({ tool: "exec_command", args: { cmd, yield_time_ms: 25_000 } }));
      void turn.catch(() => undefined);
      await vi.waitFor(async () => expect(await files()).toContain("started.txt"), 30_000);
      expect(await files()).toEqual(expect.arrayContaining([".agents", ".aws", ".codex", ".git"]));
      await session.cancel();
      await turn.catch(() => undefined);
    } finally {
      await session.close();
    }
    expect(await files()).toEqual(["started.txt"]);
  }, 120_000);
});
