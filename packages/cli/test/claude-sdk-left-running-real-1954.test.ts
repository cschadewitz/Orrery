/**
 * What a real Claude Code leaves running, and what Orrery then stops (#1954, #1953), on the Claude
 * Agent SDK route: the compiled daemon with a scripted local stand-in for the model, so no account, key
 * or spend is involved. `claude-sdk-acceptance.yml` names the pinned Claude Code in
 * `ORRERY_CLAUDE_SDK_CLAUDE`; without it there is nothing to run. Linux only: what is observed is read
 * from `/proc`. Needs the compiled daemon (`pnpm exec tsc -b tsconfig.build.json`).
 *
 * Observed:
 * - Claude Code starts a Bash command in a session of its own, outside its process group;
 * - a daemon killed in the middle of a turn leaves Claude Code and the command running, and the next
 *   daemon on that store stops Claude Code before it serves, and says so; asked to stop with SIGTERM,
 *   Claude Code ends the command it was running itself;
 * - one that no longer answers when its turn is cancelled is killed with every command it started, one
 *   that took a session of its own included;
 * - after a normal close, a command left in the background keeps running (#1951).
 */
import { randomUUID } from "node:crypto";
import { mkdir, mkdtemp, readdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { modelStandIn } from "./claude-model-stand-in.js";

const CLAUDE = process.env["ORRERY_CLAUDE_SDK_CLAUDE"];
const WAIT = { timeout: 30_000, interval: 100 };

interface Running {
  pid: number;
  group: number;
  session: number;
  command: string;
}

/** The processes whose environment holds `mark`, which this test gives to the agent only. */
async function marked(mark: string): Promise<Running[]> {
  const found: Running[] = [];
  for (const name of await readdir("/proc")) {
    if (!/^\d+$/.test(name)) continue;
    const read = (file: string) => readFile(`/proc/${name}/${file}`, "latin1").catch(() => "");
    if (!(await read("environ")).includes(mark)) continue;
    const stat = await read("stat");
    const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
    if (!fields[3] || fields[0] === "Z") continue;
    const command = (await read("cmdline")).split("\0").join(" ").trim();
    found.push({ pid: Number(name), group: Number(fields[2]), session: Number(fields[3]), command });
  }
  return found;
}

describe.runIf(CLAUDE !== undefined && process.platform === "linux")(
  "what a real Claude Code leaves running (#1954, #1953)",
  () => {
    const ending: (() => Promise<unknown>)[] = [];
    afterEach(async () => {
      for (const end of ending.splice(0).reverse()) await end();
    });

    /** A daemon whose one agent runs `prompt`, started on it; `claude` and `sleeps` say what runs. */
    async function started(prompt: string): Promise<{
      daemon: TestDaemon;
      runId: string;
      claude: () => Promise<Running | undefined>;
      sleeps: () => Promise<Running[]>;
    }> {
      const mark = `orrery-1954-${randomUUID()}`;
      const model = await modelStandIn();
      ending.push(async () => model.server.close());
      const work = await realpath(await mkdtemp(join(tmpdir(), "orrery-1954-work-")));
      ending.push(() => rm(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }));
      const daemon = await startTestDaemon({
        name: "claude-left-1954",
        env: { ORRERY_EXPERIMENTAL: "claude-agent-sdk" },
        prepare: async (dir) => {
          await mkdir(join(dir, "workflows"));
          await writeFile(
            join(dir, "workflows", "one.yaml"),
            `id: one\nname: one\nstart: s\nnodes:\n  s: { type: start }\n  work: { type: agent, agent: { id: claude }, prompt: ${JSON.stringify(prompt)} }\n  done: { type: end }\nedges: [{ from: s, to: work }, { from: work, to: done }]\n`,
          );
          await writeFile(
            join(dir, "orrery.config.yaml"),
            JSON.stringify({
              version: 1,
              workflows: [join(dir, "workflows", "*.yaml")],
              templates: [],
              agents: [
                {
                  id: "claude",
                  driver: "claude-agent-sdk",
                  command: CLAUDE,
                  cancelGraceMs: 100,
                  permissions: { default: "allow" },
                  env: {
                    ANTHROPIC_BASE_URL: model.url,
                    ANTHROPIC_API_KEY: "sk-orrery-1954-test",
                    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
                    ORRERY_1954_MARK: mark,
                  },
                },
              ],
              workspace: { provider: "local", root: work },
            }),
          );
        },
      });
      ending.push(() => daemon.close());
      // Whatever a failed case left: only what carries this case's own mark.
      ending.push(async () => {
        for (const { pid } of await marked(mark))
          try {
            process.kill(pid, "SIGKILL");
          } catch {
            // Already gone.
          }
      });
      const answer = await daemon.call("runs.admit", { workflowId: "one", vars: {}, idempotencyKey: randomUUID() });
      if (!answer.ok) throw new Error(JSON.stringify(answer.error));
      return {
        daemon,
        runId: (answer.result as { runId: string }).runId,
        claude: async () => (await marked(mark)).find((p) => p.command.startsWith(CLAUDE!)),
        sleeps: async () => (await marked(mark)).filter((p) => p.command.startsWith("sleep ")),
      };
    }
    const bash = (command: string, more = {}) =>
      `CALL:${JSON.stringify({ name: "Bash", input: { command, description: "m", ...more } })}`;
    const status = async (daemon: TestDaemon, runId: string) => {
      const got = await daemon.call("runs.get", { runId });
      return got.ok ? (got.result as { run: { status: string } }).run.status : undefined;
    };

    it("a crashed daemon leaves Claude Code running, and the next one stops it", async () => {
      const { daemon, claude, sleeps } = await started(bash("sleep 1954 & setsid sleep 1955 & sleep 1956"));
      await vi.waitFor(async () => expect(await sleeps()).toHaveLength(3), WAIT);
      const left = (await claude())!;
      // Claude Code leads its own group, and none of its command's processes is in it.
      expect(left.group).toBe(left.pid);
      for (const sleep of await sleeps()) expect([sleep.group, sleep.session]).not.toContain(left.pid);

      process.kill(daemon.pid!, "SIGKILL");
      await daemon.stop();
      expect((await claude())?.pid).toBe(left.pid);
      expect(await sleeps()).toHaveLength(3);

      await daemon.start();
      // Stopped before the daemon says it is serving, which is what `start` waits for.
      expect(await claude()).toBeUndefined();
      expect(daemon.output).toContain("stopped a Claude Code that an Orrery process left running");
      expect(daemon.output).toContain(`"pid":${left.pid}`);
      await vi.waitFor(async () => expect(await sleeps()).toEqual([]), WAIT);
    }, 120_000);

    it("a Claude Code that no longer answers is killed with every command it started", async () => {
      const { daemon, runId, claude, sleeps } = await started(
        bash("sleep 1957 & setsid sleep 1958 & sleep 1959", { timeout: 600_000 }),
      );
      await vi.waitFor(async () => expect(await sleeps()).toHaveLength(3), WAIT);
      // Frozen, it can neither end its turn nor clean up after itself, so only Orrery's kill is left.
      process.kill((await claude())!.pid, "SIGSTOP");
      expect((await daemon.call("runs.cancel", { runId })).ok).toBe(true);
      await vi.waitFor(async () => expect([await claude(), await sleeps()]).toEqual([undefined, []]), WAIT);
    }, 120_000);

    it("a normal close leaves what Claude started in the background", async () => {
      const { daemon, runId, claude, sleeps } = await started(bash("setsid nohup sleep 1960 >/dev/null 2>&1 &"));
      await vi.waitFor(async () => expect(await status(daemon, runId)).toBe("succeeded"), WAIT);
      await vi.waitFor(async () => expect(await claude()).toBeUndefined(), WAIT);
      expect(await sleeps()).toHaveLength(1);
    }, 120_000);
  },
);
