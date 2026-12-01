/**
 * A local agent's own device-code sign-in, run from "Connect an agent" (#1372), against
 * stand-in executables: the link and code reach the prompt, only a link on the preset's origins
 * is offered, the profile variables reach the agent, a failure says nothing the agent printed,
 * and cancelling stops the agent and what it started.
 */
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { agentPreset } from "../src/agent-presets.js";
import { signInLocalAgent } from "../src/main/local-agent-sign-in.js";

const posix = process.platform !== "win32";
let dir: string;

beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "orca-local-sign-in-"));
});
afterAll(async () => {
  await rm(dir, { recursive: true, force: true });
});

async function script(name: string, body: string): Promise<string> {
  const path = join(dir, name);
  await writeFile(path, `#!/bin/sh\n${body}\n`);
  await chmod(path, 0o755);
  return path;
}

/** Running, and not a zombie waiting to be reaped. */
async function alive(pid: number): Promise<boolean> {
  try {
    process.kill(pid, 0);
  } catch {
    return false;
  }
  const stat = await readFile(`/proc/${pid}/stat`, "utf8").catch(() => "");
  return !/^\d+ \(.*\) Z/.test(stat);
}

describe.runIf(posix)("local agent sign-in", () => {
  it("shows Copilot's link and code, gives it its profile, and resolves once it succeeds", async () => {
    const copilot = await script(
      "copilot",
      [
        'echo "$@" > "$COPILOT_HOME/args"',
        'printf "\\033[1mOpen https://github.com/login/device and enter ABCD-1234\\033[0m\\n"',
        'echo "Also see https://evil.example/login/device" >&2',
        // As a real sign-in does, it ends well after printing its prompt.
        "sleep 0.3",
        "exit 0",
      ].join("\n"),
    );
    const home = await mkdtemp(join(dir, "copilot-home-"));
    const prompts: unknown[] = [];
    await signInLocalAgent(
      { preset: agentPreset("copilot"), command: copilot, values: { COPILOT_HOME: home } },
      (prompt) => prompts.push(prompt),
      new AbortController().signal,
    );
    expect(prompts).toEqual([{ url: "https://github.com/login/device", code: "ABCD-1234" }]);
    expect((await readFile(join(home, "args"), "utf8")).trim()).toBe("login --device-code");
  });

  it("runs codex beside codex-acp for Codex, and never offers a link elsewhere", async () => {
    const bin = await mkdtemp(join(dir, "codex-bin-"));
    await writeFile(join(bin, "codex-acp"), "#!/bin/sh\nexit 1\n");
    await chmod(join(bin, "codex-acp"), 0o755);
    await writeFile(
      join(bin, "codex"),
      [
        "#!/bin/sh",
        '[ "$*" = "login --device-auth" ] || exit 3',
        "echo 'Go to https://evil.example/codex/device'",
        "echo 'then https://auth.openai.com/codex/device with code WXYZ-12345'",
        "sleep 0.3",
      ].join("\n"),
    );
    await chmod(join(bin, "codex"), 0o755);
    const prompts: unknown[] = [];
    await signInLocalAgent(
      { preset: agentPreset("codex"), command: join(bin, "codex-acp"), values: {} },
      (prompt) => prompts.push(prompt),
      new AbortController().signal,
    );
    expect(prompts).toEqual([{ url: "https://auth.openai.com/codex/device", code: "WXYZ-12345" }]);
  });

  it("says the sign-in failed without repeating what the agent printed", async () => {
    const copilot = await script("copilot-fails", "echo 'token gho_not-for-anyone'; exit 1");
    const home = await mkdtemp(join(dir, "copilot-home-"));
    const failed = signInLocalAgent(
      { preset: agentPreset("copilot"), command: copilot, values: { COPILOT_HOME: home } },
      () => {},
      new AbortController().signal,
    );
    await expect(failed).rejects.toThrow(/GitHub Copilot CLI was not signed in/);
    await expect(failed).rejects.not.toThrow(/gho_/);
  });

  it("stops the agent and what it started when cancelled", async () => {
    const pids = join(dir, "pids");
    const copilot = await script(
      "copilot-waits",
      [
        "sleep 60 &",
        `echo $$ $! > '${pids}'`,
        "echo 'Open https://github.com/login/device and enter QRST-5678'",
        "wait",
      ].join("\n"),
    );
    const home = await mkdtemp(join(dir, "copilot-home-"));
    const controller = new AbortController();
    const running = signInLocalAgent(
      { preset: agentPreset("copilot"), command: copilot, values: { COPILOT_HOME: home } },
      () => controller.abort(),
      controller.signal,
    );
    await expect(running).rejects.toThrow(/sign-in was cancelled/);
    const [shell, sleeper] = (await readFile(pids, "utf8")).trim().split(" ").map(Number);
    await expect.poll(async () => (await alive(shell!)) || (await alive(sleeper!)), { timeout: 10_000 }).toBe(false);
  });

  it("gives up when the sign-in is not approved in time", async () => {
    const copilot = await script("copilot-slow", "exec sleep 60");
    const home = await mkdtemp(join(dir, "copilot-home-"));
    await expect(
      signInLocalAgent(
        { preset: agentPreset("copilot"), command: copilot, values: { COPILOT_HOME: home } },
        () => {},
        new AbortController().signal,
        { timeoutMs: 200 },
      ),
    ).rejects.toThrow(/not approved in time/);
  });

  it("starts nothing for a profile that could not be saved, a missing program or a preset without one", async () => {
    const signal = new AbortController().signal;
    const copilot = agentPreset("copilot");
    await expect(
      signInLocalAgent({ preset: copilot, command: "copilot", values: { COPILOT_HOME: "/h" } }, () => {}, signal),
    ).rejects.toThrow(/absolute path/);
    await expect(
      signInLocalAgent(
        { preset: copilot, command: join(dir, "no-such-copilot"), values: { COPILOT_HOME: "/h" } },
        () => {},
        signal,
      ),
    ).rejects.toThrow(/was not found on this computer/);
    await expect(
      signInLocalAgent({ preset: agentPreset("claude"), command: "claude-agent-acp", values: {} }, () => {}, signal),
    ).rejects.toThrow(/run yourself/);
    const cancelled = new AbortController();
    cancelled.abort();
    const ok = await script("copilot-ok", "exit 0");
    await expect(
      signInLocalAgent({ preset: copilot, command: ok, values: { COPILOT_HOME: "/h" } }, () => {}, cancelled.signal),
    ).rejects.toThrow(/cancelled/);
  });

  it("reports an executable that could not be started", async () => {
    const copilot = await script("copilot-spawn", "exit 0");
    await expect(
      signInLocalAgent(
        { preset: agentPreset("copilot"), command: copilot, values: { COPILOT_HOME: "/h" } },
        () => {},
        new AbortController().signal,
        {
          spawn: () => {
            throw Object.assign(new Error("spawn EACCES"), { code: "EACCES" });
          },
        },
      ),
    ).rejects.toThrow(/could not be started/);
  });
});
