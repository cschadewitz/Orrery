/**
 * A local agent's own device-code sign-in, run from "Connect an agent" (#1372), against
 * stand-in executables:
 * - what the renderer sends cannot make main run anything: only a preset with a device sign-in
 *   (Copilot CLI, and Codex with the Codex its adapter runs), only its own fields, only a pinned build, only after
 *   the person's confirmation of that very executable, and then only a private copy whose own
 *   bytes hash to the pin, so a file changed after the check is refused;
 * - the profile the sign-in writes to is named in the confirmation, must be an existing private
 *   folder of the person's on a path no one else can change (the app creates none), must be the
 *   same folder right before the spawn, and is the only one the agent is given;
 * - the link and code reach the prompt, only a link on the preset's origins is offered, the
 *   profile variables reach the agent, and a failure says nothing the agent printed;
 * - cancelling or the timeout stops the agent and what it started, a process that ignores
 *   SIGTERM is killed, the attempt settles even if no exit is ever reported, and nothing
 *   printed once stopping began reaches the prompt.
 */
import { EventEmitter } from "node:events";
import { createHash } from "node:crypto";
import {
  chmod,
  chown,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  rename,
  rm,
  stat,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import type { ChildProcess } from "node:child_process";
import { agentPreset } from "../src/agent-presets.js";
import {
  parseLocalSignInRequest,
  signInLocalAgent,
  checkProfile,
  stageExecutable,
  type LocalSignInOptions,
  type LocalSignInPlan,
} from "../src/main/local-agent-sign-in.js";

const posix = process.platform !== "win32";
let dir: string;
let stageRoot: string;

beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-local-sign-in-"));
  stageRoot = join(dir, "stage");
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

/** A Linux x64 computer where the person says yes. */
function options(over: Partial<LocalSignInOptions> = {}): LocalSignInOptions & { plans: LocalSignInPlan[] } {
  const plans: LocalSignInPlan[] = [];
  return {
    plans,
    confirm: async (plan) => {
      plans.push(plan);
      return true;
    },
    platform: "linux",
    arch: "x64",
    stageRoot,
    ...over,
  };
}

const sha256 = async (path: string) =>
  createHash("sha256")
    .update(await readFile(path))
    .digest("hex");

/** Copilot CLI, with the stand-in at `path` as its pinned Linux x64 build. */
async function pinnedCopilot(path: string) {
  const copilot = agentPreset("copilot");
  return {
    ...copilot,
    deviceSignIn: { ...copilot.deviceSignIn!, verifiedSha256: { "linux-x64": await sha256(path) } },
  };
}

const copilotRequest = async (path: string) => ({
  preset: await pinnedCopilot(path),
  command: path,
  values: { COPILOT_HOME: await mkdtemp(join(dir, "copilot-home-")) },
});

/** Every verified copy is gone once an attempt has ended. */
const staged = async () => (await readdir(stageRoot).catch(() => [])).length;

const ghostProcess = (pid: number | undefined): ChildProcess =>
  Object.assign(new EventEmitter(), {
    pid,
    stdout: null,
    stderr: null,
    exitCode: null,
    signalCode: null,
  }) as unknown as ChildProcess;

describe("what the renderer sends", () => {
  it("names a preset with a device sign-in, and passes only that preset's fields as plain strings", () => {
    expect(
      parseLocalSignInRequest({ kind: "copilot", command: "/c", values: { COPILOT_HOME: "/h", PATH: "/evil" } }),
    ).toEqual({ preset: agentPreset("copilot"), command: "/c", values: { COPILOT_HOME: "/h" } });
    for (const params of [
      undefined,
      "codex",
      { kind: "claude", command: "claude-agent-acp" },
      { kind: "custom", command: "/bin/sh" },
      { kind: "copilot", command: 42 },
      { kind: "copilot", command: "/c\0" },
      { kind: "copilot", command: "x".repeat(4097) },
    ])
      expect(parseLocalSignInRequest(params)).toEqual({ refused: "This agent cannot be signed in from the app." });
    expect(
      parseLocalSignInRequest({
        kind: "codex",
        command: "codex-acp",
        values: { CODEX_HOME: "/h", CODEX_PATH: "/x/codex", PATH: "/evil" },
      }),
    ).toEqual({
      preset: agentPreset("codex"),
      command: "codex-acp",
      values: { CODEX_HOME: "/h", CODEX_PATH: "/x/codex" },
    });
    expect(parseLocalSignInRequest({ kind: "copilot", command: "/c", values: { COPILOT_HOME: ["/h"] } })).toEqual({
      refused: "Copilot profile is not a usable value.",
    });
  });
});

describe.runIf(posix)("local agent sign-in", () => {
  it("runs nothing the person did not confirm, nor a Copilot that is not the pinned build", async () => {
    const marker = join(dir, "ran");
    const copilot = await script("copilot-never", `touch '${marker}'`);
    const spawn = vi.fn();
    const signal = new AbortController().signal;
    await expect(
      signInLocalAgent(await copilotRequest(copilot), () => {}, signal, options({ confirm: async () => false })),
    ).rejects.toThrow(/sign-in was not run/);
    const confirm = vi.fn(async () => true);
    // The real pin, which a stand-in does not hash to; no pin for this computer; Windows.
    const real = { ...(await copilotRequest(copilot)), preset: agentPreset("copilot") };
    await expect(signInLocalAgent(real, () => {}, signal, options({ confirm, spawn }))).rejects.toThrow(
      /is not the GitHub Copilot CLI build Orrery verified/,
    );
    await expect(
      signInLocalAgent(await copilotRequest(copilot), () => {}, signal, options({ confirm, spawn, arch: "riscv64" })),
    ).rejects.toThrow(/is not the GitHub Copilot CLI build Orrery verified/);
    await expect(
      signInLocalAgent(await copilotRequest(copilot), () => {}, signal, options({ confirm, spawn, platform: "win32" })),
    ).rejects.toThrow(/not offered on Windows/);
    expect(confirm).not.toHaveBeenCalled();
    expect(spawn).not.toHaveBeenCalled();
    await expect(readFile(marker)).rejects.toThrow();
    expect(await staged()).toBe(0);
  });

  it("refuses an executable changed after the check, even during the person's yes", async () => {
    const marker = join(dir, "swapped-ran");
    const copilot = await script("copilot-swapped", "exit 0");
    const request = await copilotRequest(copilot);
    const spawn = vi.fn();
    await expect(
      signInLocalAgent(
        request,
        () => {},
        new AbortController().signal,
        options({
          spawn,
          confirm: async () => {
            await writeFile(copilot, `#!/bin/sh\ntouch '${marker}'\n`);
            return true;
          },
        }),
      ),
    ).rejects.toThrow(/is not the GitHub Copilot CLI build Orrery verified/);
    expect(spawn).not.toHaveBeenCalled();
    await expect(readFile(marker)).rejects.toThrow();
    expect(await staged()).toBe(0);
  });

  it("refuses a profile that is not private to the person, before asking", async () => {
    const copilot = await script("copilot-profile", `touch '${join(dir, "profile-ran")}'`);
    const preset = await pinnedCopilot(copilot);
    const confirm = vi.fn(async () => true);
    const spawn = vi.fn();
    const attempt = (home: string) =>
      signInLocalAgent(
        { preset, command: copilot, values: { COPILOT_HOME: home } },
        () => {},
        new AbortController().signal,
        options({ confirm, spawn }),
      );
    const base = await mkdtemp(join(dir, "profiles-"));
    await expect(attempt(`${base}/x/../shared`)).rejects.toThrow(/plain absolute path/);
    const open = join(base, "open");
    await mkdir(open, { mode: 0o755 });
    await chmod(open, 0o755);
    await expect(attempt(open)).rejects.toThrow(/can be opened by other users/);
    await mkdir(join(open, "inside"), { mode: 0o700 });
    await symlink(open, join(base, "link"));
    await expect(attempt(join(base, "link"))).rejects.toThrow(/is a link/);
    await expect(attempt(join(base, "link", "inside"))).rejects.toThrow(/on the way to .* is a link/);
    const shared = join(base, "shared");
    await mkdir(shared);
    await chmod(shared, 0o777);
    await mkdir(join(shared, "profile"), { mode: 0o700 });
    await expect(attempt(join(shared, "profile"))).rejects.toThrow(/can be changed by other users/);
    await writeFile(join(base, "file"), "");
    await expect(attempt(join(base, "file"))).rejects.toThrow(/is not a folder/);
    // A missing profile is not created by the app: the person makes it private themselves.
    const missing = join(base, "missing", "profile");
    await expect(attempt(missing)).rejects.toThrow(/does not exist\. Create that folder yourself, private to you/);
    await expect(stat(join(base, "missing"))).rejects.toThrow();
    if (process.getuid?.() === 0) {
      const theirs = join(base, "theirs");
      await mkdir(join(theirs, "profile"), { recursive: true, mode: 0o700 });
      await chown(theirs, 4321, 4321);
      await expect(attempt(theirs)).rejects.toThrow(/belongs to another user/);
      await expect(attempt(join(theirs, "profile"))).rejects.toThrow(/belongs to another user/);
    }
    expect(confirm).not.toHaveBeenCalled();
    expect(spawn).not.toHaveBeenCalled();
    await expect(readFile(join(dir, "profile-ran"))).rejects.toThrow();
  });

  it("refuses a profile swapped for another folder while the person was deciding", async () => {
    const copilot = await script("copilot-swapped-profile", "exit 0");
    const request = await copilotRequest(copilot);
    const spawn = vi.fn();
    await expect(
      signInLocalAgent(
        request,
        () => {},
        new AbortController().signal,
        options({
          spawn,
          confirm: async () => {
            await rename(request.values.COPILOT_HOME, `${request.values.COPILOT_HOME}-moved`);
            await mkdir(request.values.COPILOT_HOME, { mode: 0o700 });
            return true;
          },
        }),
      ),
    ).rejects.toThrow(/changed after it was checked/);
    expect(spawn).not.toHaveBeenCalled();
    expect(await staged()).toBe(0);
  });

  it("starts nothing when cancelled during the last profile check before the spawn", async () => {
    const copilot = await script("copilot-late-cancel", "exit 0");
    const request = await copilotRequest(copilot);
    const controller = new AbortController();
    const spawn = vi.fn();
    let checks = 0;
    await expect(
      signInLocalAgent(
        request,
        () => {},
        controller.signal,
        options({
          spawn,
          checkProfile: async (path, label) => {
            const result = await checkProfile(path, label);
            // The second check is the one right before the spawn.
            if (++checks === 2) controller.abort();
            return result;
          },
        }),
      ),
    ).rejects.toThrow(/sign-in was cancelled/);
    expect(checks).toBe(2);
    expect(spawn).not.toHaveBeenCalled();
    expect(await staged()).toBe(0);
  });

  it("names the confirmed profile, and gives the agent only that one", async () => {
    const seen = join(dir, "seen-home");
    const copilot = await script("copilot-own-profile", `echo "$COPILOT_HOME" > '${seen}'`);
    const home = await mkdtemp(join(dir, "own-profile-"));
    const opts = options();
    const previous = process.env.COPILOT_HOME;
    process.env.COPILOT_HOME = join(dir, "not-this-one");
    try {
      await signInLocalAgent(
        { preset: await pinnedCopilot(copilot), command: copilot, values: { COPILOT_HOME: ` ${home} ` } },
        () => {},
        new AbortController().signal,
        opts,
      );
    } finally {
      if (previous === undefined) delete process.env.COPILOT_HOME;
      else process.env.COPILOT_HOME = previous;
    }
    expect(opts.plans.map((plan) => plan.profile)).toEqual([{ variable: "COPILOT_HOME", path: home }]);
    expect((await readFile(seen, "utf8")).trim()).toBe(home);
  });

  it("makes a private copy of the verified bytes, and removes it", async () => {
    const source = await script("copilot-copied", "exit 0");
    const copy = await stageExecutable(source, stageRoot);
    expect(copy.sha256).toBe(await sha256(source));
    expect(await readFile(copy.path)).toEqual(await readFile(source));
    expect((await stat(join(copy.path, ".."))).mode & 0o777).toBe(0o700);
    expect((await stat(stageRoot)).mode & 0o777).toBe(0o700);
    expect((await stat(copy.path)).mode & 0o077).toBe(0);
    await copy.dispose();
    expect(await staged()).toBe(0);
    await expect(stageExecutable(join(dir, "no-such-file"), stageRoot)).rejects.toThrow();
    expect(await staged()).toBe(0);
  });

  it("asks about the resolved executable, shows Copilot's link and code, and gives it its profile", async () => {
    const copilot = await script(
      "copilot",
      [
        'echo "$@" > "$COPILOT_HOME/args"',
        'echo "$0" > "$COPILOT_HOME/ran-from"',
        'printf "\\033[1mOpen https://github.com/login/device and enter ABCD-1234\\033[0m\\n"',
        'echo "Also see https://evil.example/login/device" >&2',
        // As a real sign-in does, it ends well after printing its prompt.
        "sleep 0.3",
        "exit 0",
      ].join("\n"),
    );
    const request = await copilotRequest(copilot);
    const prompts: unknown[] = [];
    const opts = options();
    await signInLocalAgent(request, (prompt) => prompts.push(prompt), new AbortController().signal, opts);
    expect(opts.plans).toEqual([
      {
        label: "GitHub Copilot CLI",
        program: copilot,
        args: ["login", "--device-code"],
        profile: { variable: "COPILOT_HOME", path: request.values.COPILOT_HOME },
      },
    ]);
    expect(prompts).toEqual([{ url: "https://github.com/login/device", code: "ABCD-1234" }]);
    expect((await readFile(join(request.values.COPILOT_HOME, "args"), "utf8")).trim()).toBe("login --device-code");
    // The verified copy ran, not the file at the path the person confirmed, and it is gone.
    const ranFrom = (await readFile(join(request.values.COPILOT_HOME, "ran-from"), "utf8")).trim();
    expect(ranFrom.startsWith(`${stageRoot}/`)).toBe(true);
    expect(await staged()).toBe(0);
  });

  it("signs Codex in with the pinned Codex its home names, never the adapter it launches", async () => {
    const adapterRan = join(dir, "codex-acp-ran");
    const adapter = await script("codex-acp", `touch '${adapterRan}'`);
    const codex = await script(
      "codex",
      [
        'echo "$@" > "$CODEX_HOME/args"',
        'echo "$0" > "$CODEX_HOME/ran-from"',
        'echo "1. Open this link in your browser and sign in to your account"',
        'echo "   https://auth.openai.com/codex/device"',
        'echo "2. Enter this one-time code (expires in 15 minutes)"',
        'echo "   ABCD-EFGHI"',
        "sleep 0.3",
        "exit 0",
      ].join("\n"),
    );
    const real = agentPreset("codex");
    const preset = {
      ...real,
      deviceSignIn: { ...real.deviceSignIn!, verifiedSha256: { "linux-x64": await sha256(codex) } },
    };
    const home = await mkdtemp(join(dir, "codex-home-"));
    const prompts: unknown[] = [];
    const opts = options();
    await signInLocalAgent(
      { preset, command: adapter, values: { CODEX_HOME: home, CODEX_PATH: codex } },
      (prompt) => prompts.push(prompt),
      new AbortController().signal,
      opts,
    );
    expect(opts.plans).toEqual([
      {
        label: "Codex",
        program: codex,
        args: ["-c", 'cli_auth_credentials_store="file"', "login", "--device-auth"],
        profile: { variable: "CODEX_HOME", path: home },
      },
    ]);
    expect(prompts.at(-1)).toEqual({ url: "https://auth.openai.com/codex/device", code: "ABCD-EFGHI" });
    expect((await readFile(join(home, "args"), "utf8")).trim()).toBe(
      '-c cli_auth_credentials_store="file" login --device-auth',
    );
    expect((await readFile(join(home, "ran-from"), "utf8")).trim().startsWith(`${stageRoot}/`)).toBe(true);
    await expect(readFile(adapterRan)).rejects.toThrow();
    expect(await staged()).toBe(0);

    // Without its executable or home it is not started, nor when the executable is not the pin.
    const confirm = vi.fn(async () => true);
    const spawn = vi.fn();
    const signal = new AbortController().signal;
    await expect(
      signInLocalAgent(
        { preset, command: adapter, values: { CODEX_HOME: home } },
        () => {},
        signal,
        options({ confirm, spawn }),
      ),
    ).rejects.toThrow("Codex executable is needed to sign in from the app.");
    await expect(
      signInLocalAgent(
        { preset, command: adapter, values: { CODEX_PATH: codex } },
        () => {},
        signal,
        options({ confirm, spawn }),
      ),
    ).rejects.toThrow("Codex home is needed to sign in from the app.");
    await expect(
      signInLocalAgent(
        { preset: real, command: adapter, values: { CODEX_HOME: home, CODEX_PATH: codex } },
        () => {},
        signal,
        options({ confirm, spawn }),
      ),
    ).rejects.toThrow(/is not the Codex build Orrery verified/);
    // Only Linux x64 is pinned.
    await expect(
      signInLocalAgent(
        { preset, command: adapter, values: { CODEX_HOME: home, CODEX_PATH: codex } },
        () => {},
        signal,
        options({ confirm, spawn, platform: "darwin", arch: "arm64" }),
      ),
    ).rejects.toThrow(/is not the Codex build Orrery verified/);
    expect(confirm).not.toHaveBeenCalled();
    expect(spawn).not.toHaveBeenCalled();
  });

  it("signs Codex in only to an empty home, so a cancelled or failed sign-in signs nothing out", async () => {
    // As Codex's own login does, the stand-in signs out the home first, then waits or fails.
    const codex = await script(
      "codex-signs-out",
      [
        'rm -f "$CODEX_HOME/auth.json"',
        'echo "https://auth.openai.com/codex/device"',
        'echo "WXYZ-ABCDE"',
        '[ "$FAIL" = 1 ] && exit 1',
        "sleep 30",
      ].join("\n"),
    );
    const real = agentPreset("codex");
    const preset = {
      ...real,
      deviceSignIn: { ...real.deviceSignIn!, verifiedSha256: { "linux-x64": await sha256(codex) } },
    };
    const request = (home: string) => ({
      preset,
      command: "codex-acp",
      values: { CODEX_HOME: home, CODEX_PATH: codex },
    });
    const signedIn = '{"auth_mode":"chatgpt"}';

    // An existing sign-in, or anything else in the home: refused before asking, nothing runs.
    const confirm = vi.fn(async () => true);
    const spawn = vi.fn();
    const existing = await mkdtemp(join(dir, "codex-signed-in-"));
    await writeFile(join(existing, "auth.json"), signedIn);
    const other = await mkdtemp(join(dir, "codex-configured-"));
    await writeFile(join(other, "config.toml"), "");
    for (const home of [existing, other])
      await expect(
        signInLocalAgent(request(home), () => {}, new AbortController().signal, options({ confirm, spawn })),
      ).rejects.toThrow(/is not empty\. Its sign-in starts by signing out whatever the folder holds/);
    expect(confirm).not.toHaveBeenCalled();
    expect(spawn).not.toHaveBeenCalled();
    expect(await readFile(join(existing, "auth.json"), "utf8")).toBe(signedIn);

    // A sign-in that appears while the person decides is refused right before the spawn.
    const filled = await mkdtemp(join(dir, "codex-filled-"));
    await expect(
      signInLocalAgent(
        request(filled),
        () => {},
        new AbortController().signal,
        options({
          spawn,
          confirm: async () => {
            await writeFile(join(filled, "auth.json"), signedIn);
            return true;
          },
        }),
      ),
    ).rejects.toThrow(/changed after it was checked/);
    expect(spawn).not.toHaveBeenCalled();
    expect(await readFile(join(filled, "auth.json"), "utf8")).toBe(signedIn);

    // On an empty home, cancelling or a failure leaves it as it was: nothing to sign out.
    const fresh = await mkdtemp(join(dir, "codex-fresh-"));
    const controller = new AbortController();
    await expect(
      signInLocalAgent(request(fresh), () => controller.abort(), controller.signal, options({ graceMs: 100 })),
    ).rejects.toThrow(/sign-in was cancelled/);
    process.env.FAIL = "1";
    try {
      await expect(signInLocalAgent(request(fresh), () => {}, new AbortController().signal, options())).rejects.toThrow(
        /Codex was not signed in/,
      );
    } finally {
      delete process.env.FAIL;
    }
    expect(await readdir(fresh)).toEqual([]);
    expect(await staged()).toBe(0);
  });

  it("says the sign-in failed without repeating what the agent printed", async () => {
    const copilot = await script("copilot-fails", "echo 'token gho_not-for-anyone'; exit 1");
    const failed = signInLocalAgent(await copilotRequest(copilot), () => {}, new AbortController().signal, options());
    await expect(failed).rejects.toThrow(/GitHub Copilot CLI was not signed in/);
    await expect(failed).rejects.not.toThrow(/gho_/);
  });

  it("stops the agent and what it started when cancelled, and shows nothing it prints after", async () => {
    const pids = join(dir, "pids");
    const copilot = await script(
      "copilot-waits",
      [
        // On SIGTERM it prints another code: that must not reach the prompt.
        "trap 'echo \"enter ZZZZ-9999\"; exit 0' TERM",
        "sleep 60 &",
        `echo $$ $! > '${pids}'`,
        "echo 'Open https://github.com/login/device and enter QRST-5678'",
        "wait",
      ].join("\n"),
    );
    const controller = new AbortController();
    const prompts: unknown[] = [];
    const running = signInLocalAgent(
      await copilotRequest(copilot),
      (prompt) => {
        prompts.push(prompt);
        controller.abort();
      },
      controller.signal,
      options(),
    );
    await expect(running).rejects.toThrow(/sign-in was cancelled/);
    expect(prompts).toEqual([{ url: "https://github.com/login/device", code: "QRST-5678" }]);
    const [shell, sleeper] = (await readFile(pids, "utf8")).trim().split(" ").map(Number);
    await expect.poll(async () => (await alive(shell!)) || (await alive(sleeper!)), { timeout: 10_000 }).toBe(false);
  });

  it("kills a sign-in that ignores SIGTERM, within the grace period", async () => {
    const pids = join(dir, "stubborn.pids");
    const copilot = await script(
      "copilot-stubborn",
      ["trap '' TERM", `echo $$ > '${pids}'`, "echo 'enter ABCD-0000'", "while true; do sleep 0.1; done"].join("\n"),
    );
    const controller = new AbortController();
    const started = Date.now();
    await expect(
      signInLocalAgent(
        await copilotRequest(copilot),
        () => controller.abort(),
        controller.signal,
        options({ graceMs: 300 }),
      ),
    ).rejects.toThrow(/cancelled/);
    expect(Date.now() - started).toBeLessThan(5_000);
    const pid = Number((await readFile(pids, "utf8")).trim());
    await expect.poll(() => alive(pid), { timeout: 10_000 }).toBe(false);
  });

  it("settles a cancelled attempt even when the process never reports an exit", async () => {
    const copilot = await script("copilot-ghost", "exit 0");
    const controller = new AbortController();
    const running = signInLocalAgent(
      await copilotRequest(copilot),
      () => {},
      controller.signal,
      // A pid no process has, and no exit ever reported.
      options({ spawn: () => ghostProcess(2 ** 22 + 12_345), graceMs: 100 }),
    );
    await new Promise((resolve) => setTimeout(resolve, 50));
    controller.abort();
    await expect(running).rejects.toThrow(/cancelled/);
  });

  it("gives up when the sign-in is not approved in time, and shows nothing it prints while stopping", async () => {
    const copilot = await script(
      "copilot-slow",
      [
        "trap 'echo \"enter LATE-0000\"; sleep 0.2; exit 0' TERM",
        "echo 'Open https://github.com/login/device and enter SLOW-1234'",
        "while true; do sleep 0.05; done",
      ].join("\n"),
    );
    const prompts: unknown[] = [];
    await expect(
      signInLocalAgent(
        await copilotRequest(copilot),
        (prompt) => prompts.push(prompt),
        new AbortController().signal,
        options({ timeoutMs: 500 }),
      ),
    ).rejects.toThrow(/not approved in time/);
    expect(prompts).toEqual([{ url: "https://github.com/login/device", code: "SLOW-1234" }]);
    expect(await staged()).toBe(0);
  });

  it("starts nothing for a profile that could not be saved, a missing program or a preset without one", async () => {
    const signal = new AbortController().signal;
    const copilot = agentPreset("copilot");
    const values = { COPILOT_HOME: "/h" };
    await expect(
      signInLocalAgent({ preset: copilot, command: "copilot", values }, () => {}, signal, options()),
    ).rejects.toThrow(/absolute path/);
    await expect(
      signInLocalAgent({ preset: copilot, command: join(dir, "no-such-copilot"), values }, () => {}, signal, options()),
    ).rejects.toThrow(/was not found on this computer/);
    await expect(
      signInLocalAgent(
        { preset: agentPreset("claude"), command: "claude-agent-acp", values: {} },
        () => {},
        signal,
        options(),
      ),
    ).rejects.toThrow(/run yourself/);
    const cancelled = new AbortController();
    cancelled.abort();
    const ok = await script("copilot-ok", "exit 0");
    const pinned = await pinnedCopilot(ok);
    const own = { COPILOT_HOME: await mkdtemp(join(dir, "copilot-home-")) };
    await expect(
      signInLocalAgent({ preset: pinned, command: ok, values: own }, () => {}, cancelled.signal, options()),
    ).rejects.toThrow(/cancelled/);
    // Cancelled while the person was still deciding: nothing runs after their yes.
    const spawn = vi.fn();
    const deciding = new AbortController();
    await expect(
      signInLocalAgent(
        { preset: pinned, command: ok, values: own },
        () => {},
        deciding.signal,
        options({
          spawn,
          confirm: async () => {
            deciding.abort();
            return true;
          },
        }),
      ),
    ).rejects.toThrow(/cancelled/);
    expect(spawn).not.toHaveBeenCalled();
  });

  it("reports an executable that could not be started", async () => {
    const copilot = await script("copilot-spawn", "exit 0");
    await expect(
      signInLocalAgent(
        await copilotRequest(copilot),
        () => {},
        new AbortController().signal,
        options({
          spawn: () => {
            throw Object.assign(new Error("spawn EACCES"), { code: "EACCES" });
          },
        }),
      ),
    ).rejects.toThrow(/could not be started/);
    const failing = ghostProcess(undefined);
    const running = signInLocalAgent(
      await copilotRequest(copilot),
      () => {},
      new AbortController().signal,
      options({
        spawn: () => {
          // Only once it was spawned: on a busy machine the checks before that can outlast any fixed wait.
          setImmediate(() => failing.emit("error", new Error("spawn ENOENT")));
          return failing;
        },
      }),
    );
    await expect(running).rejects.toThrow(/could not be started/);
  });
});
