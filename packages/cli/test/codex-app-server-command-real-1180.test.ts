/**
 * Command steps on the Codex app-server route (#1180), against the real pinned
 * `codex app-server`, when ORRERY_CODEX_BIN names the pinned Codex (skipped otherwise). No model
 * turn is involved:
 *
 * - a command Orrery's policy allows runs with Codex's `command/exec` in the thread's own sandbox,
 *   its exit code and output captured: it writes in the workspace, and a write outside the
 *   sandbox's writable roots fails;
 * - a command a rule denies, or a person declines, does not run, and only the person's ask is asked;
 * - a command only the policy's fallthrough allows does not run either: an explicit rule or a
 *   person must allow it;
 * - a command stopped by the step is terminated.
 */
import { access, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import { LocalHost, openCodexAppServerSession, type OpenCodexAppServerSessionOptions } from "@orrery/agents";
import { modelStandIn, type ModelStandIn } from "./codex-model-stand-in.js";

const CODEX = process.env.ORRERY_CODEX_BIN;

describe.skipIf(!CODEX)("command steps against the real pinned Codex", () => {
  let model: ModelStandIn;
  let root: string;
  let workspace: string;
  let outside: string;
  let codexHome: string;
  beforeAll(async () => {
    model = await modelStandIn();
  });
  afterAll(() => model?.server.close());
  beforeEach(async () => {
    root = await realpath(await mkdtemp(join(tmpdir(), "orrery-1180-")));
    workspace = join(root, "work");
    // Outside every writable root of the thread: not the workspace, and not under /tmp.
    outside = await realpath(await mkdtemp(join(homedir(), ".orrery-1180-outside-")));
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
        `env_key = "ORRERY_1180_KEY"`,
      ].join("\n") + "\n",
    );
    return async () => {
      await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
      await rm(outside, { recursive: true, force: true });
    };
  });

  const open = (more: Partial<OpenCodexAppServerSessionOptions> = {}) =>
    openCodexAppServerSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1180_KEY: "sk-orrery-1180-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        permissions: {
          rules: [
            { match: { kind: "execute", titlePattern: "^sh -c 'echo ran > denied\\.txt'$" }, decision: "deny" },
            { match: { kind: "execute", titlePattern: "^sh -c" }, decision: "allow" },
          ],
          default: "ask",
        },
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
      ...more,
    });
  const exists = (path: string) =>
    access(path).then(
      () => true,
      () => false,
    );

  it("runs an allowed command in the thread's sandbox and captures what it printed", async () => {
    const askPermission = vi.fn(async () => "accept");
    const s = await open({ askPermission });
    try {
      expect(typeof s.runCommand).toBe("function");
      const ran = await s.runCommand!(["sh", "-c", "echo hello > made.txt; cat made.txt; echo oops >&2; exit 3"]);
      expect(ran).toMatchObject({ outcome: "ran", exitCode: 3, stdout: "hello\n", stderr: "oops\n" });
      expect(await readFile(join(workspace, "made.txt"), "utf8")).toBe("hello\n");
      // The sandbox is the thread's: outside its writable roots the write fails.
      const blocked = await s.runCommand!(["sh", "-c", `echo no > ${join(outside, "escaped.txt")}`]);
      expect(blocked).toMatchObject({ outcome: "ran" });
      expect((blocked as { exitCode: number }).exitCode).not.toBe(0);
      expect(await exists(join(outside, "escaped.txt"))).toBe(false);
    } finally {
      await s.close();
    }
    // The rule allowed both: nobody was asked.
    expect(askPermission).not.toHaveBeenCalled();
  });

  it("does not run a command a rule denies or a person declines", async () => {
    const asked: string[] = [];
    const s = await open({
      askPermission: async (req) => (asked.push(req.toolCall.title ?? ""), "decline"),
    });
    try {
      await expect(s.runCommand!(["sh", "-c", "echo ran > denied.txt"])).resolves.toMatchObject({
        outcome: "denied",
        decision: "deny",
      });
      await expect(s.runCommand!(["touch", "declined.txt"])).resolves.toMatchObject({ outcome: "denied" });
    } finally {
      await s.close();
    }
    expect(asked).toEqual(["touch declined.txt"]);
    expect(await exists(join(workspace, "denied.txt"))).toBe(false);
    expect(await exists(join(workspace, "declined.txt"))).toBe(false);
  });

  it("does not run a command the policy's fallthrough alone allows", async () => {
    const s = await openCodexAppServerSession({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse({
        id: "codex",
        command: CODEX,
        driver: "codex-app-server",
        env: {
          CODEX_HOME: codexHome,
          ORRERY_1180_KEY: "sk-orrery-1180-test",
          NO_PROXY: "127.0.0.1",
          no_proxy: "127.0.0.1",
        },
        permissions: { default: "allow" },
      }),
      cwd: workspace,
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      logger: silentLogger,
    });
    try {
      await expect(s.runCommand!(["touch", "implicit.txt"])).resolves.toMatchObject({
        outcome: "denied",
        decision: "allow:not-explicit",
      });
    } finally {
      await s.close();
    }
    expect(await exists(join(workspace, "implicit.txt"))).toBe(false);
  });

  it("terminates a command the step stops, and runs the next one", async () => {
    const s = await open();
    try {
      const stop = new AbortController();
      const running = s.runCommand!(["sh", "-c", "sleep 30; echo late > late.txt"], { signal: stop.signal });
      setTimeout(() => stop.abort("stopped by the test"), 500);
      await expect(running).rejects.toMatchObject({ code: "CANCELLED", details: { cancel: "confirmed" } });
      await expect(s.runCommand!(["sh", "-c", "echo next"])).resolves.toMatchObject({
        outcome: "ran",
        stdout: "next\n",
      });
    } finally {
      await s.close();
    }
    expect(await exists(join(workspace, "late.txt"))).toBe(false);
  });
});
