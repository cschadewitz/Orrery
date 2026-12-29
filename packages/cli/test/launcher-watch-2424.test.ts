/** A managed Windows daemon ends with the launcher its scheduled task runs (#2424, `launcher-watch.ts`). */
import { spawn, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { createServer, type AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";
import { portGivenUp, takeLauncher, takeOwner, watchLauncher, watchOwner } from "../src/launcher-watch.js";

const children: ChildProcess[] = [];
/** Daemons outlive a launcher that is ended, so a failed test must not leave one behind. */
const daemons: number[] = [];
afterEach(() => {
  for (const child of children.splice(0)) child.kill("SIGKILL");
  for (const pid of daemons.splice(0)) if (alive(pid)) process.kill(pid, "SIGKILL");
});
const node = (script: string, args: string[] = [], env: NodeJS.ProcessEnv = process.env) => {
  const child = spawn(process.execPath, ["-e", script, ...args], { env, stdio: ["ignore", "pipe", "inherit"] });
  children.push(child);
  return child;
};
const alive = (pid: number) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

describe("the owner watch", () => {
  it("is only on when the app asks, and is not passed on", () => {
    const pipe = new PassThrough();
    const env = { ORRERY_STOP_WITH_OWNER: "1", PATH: "p" };
    expect(takeOwner(env, () => pipe)).toBe(pipe);
    expect(env).toEqual({ PATH: "p" });
    // Left alone, stdin is not even opened.
    const opened = vi.fn(() => pipe);
    expect(takeOwner({}, opened)).toBeUndefined();
    expect(opened).not.toHaveBeenCalled();
  });

  it("closes a serving process once the pipe ends, and ends it when that takes too long", async () => {
    const pipe = new PassThrough();
    const [end, stop] = [vi.fn(), vi.fn()];
    watchOwner(pipe, { closeMs: 50, end }).serving(stop);
    pipe.write("not an end");
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(stop).not.toHaveBeenCalled();
    pipe.end();
    await vi.waitFor(() => expect(stop).toHaveBeenCalledOnce());
    expect(end).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(end).toHaveBeenCalledOnce());
    expect(stop).toHaveBeenCalledOnce();
  });

  it("ends a process that is still starting at once", async () => {
    const pipe = new PassThrough();
    const end = vi.fn();
    watchOwner(pipe, { closeMs: 60_000, end });
    pipe.destroy();
    await vi.waitFor(() => expect(end).toHaveBeenCalledOnce());
  });
});

describe("the launcher watch", () => {
  it("is only on when the launcher asks, and is not passed on", () => {
    const env = { ORRERY_STOP_WITH_LAUNCHER: "1", PATH: "p" };
    expect(takeLauncher(env, 42)).toBe(42);
    expect(env).toEqual({ PATH: "p" });
    expect(takeLauncher({}, 42)).toBeUndefined();
    expect(takeLauncher({ ORRERY_STOP_WITH_LAUNCHER: "0" }, 42)).toBeUndefined();
  });

  it("closes a serving process once the launcher is gone, and ends it when that takes too long", async () => {
    const launcher = node("setInterval(() => {}, 1000)");
    const end = vi.fn();
    const stop = vi.fn();
    watchLauncher(launcher.pid!, { lookMs: 10, closeMs: 50, end }).serving(stop);
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(stop).not.toHaveBeenCalled();
    launcher.kill("SIGKILL");
    await vi.waitFor(() => expect(stop).toHaveBeenCalledOnce());
    expect(end).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(end).toHaveBeenCalledOnce());
  });

  it("ends a process that is still starting at once, also when only asked to look", async () => {
    const launcher = node("setInterval(() => {}, 1000)");
    const end = vi.fn();
    const watch = watchLauncher(launcher.pid!, { lookMs: 60_000, closeMs: 60_000, end });
    watch.look();
    expect(end).not.toHaveBeenCalled();
    launcher.kill("SIGKILL");
    await once(launcher, "exit");
    watch.look();
    watch.look();
    expect(end).toHaveBeenCalledOnce();
  });

  it("waits for the port of the daemon before it, but not for ever", async () => {
    const before = createServer();
    await new Promise<void>((resolve) => before.listen(0, "127.0.0.1", resolve));
    const { port } = before.address() as AddressInfo;
    const at = Date.now();
    await portGivenUp("127.0.0.1", port, { waitMs: 100, lookMs: 10 });
    expect(Date.now() - at).toBeGreaterThanOrEqual(95);
    let free = false;
    const waiting = portGivenUp("127.0.0.1", port, { waitMs: 60_000, lookMs: 10 }).then(() => (free = true));
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(free).toBe(false);
    before.close();
    await waiting;
  });

  /** `serve` in `dir`, started by a launcher of its own as the scheduled task does it. */
  const launch = async (dir: string, port: number) => {
    const main = fileURLToPath(new URL("../src/main.ts", import.meta.url));
    const launcher = node(
      `const c = require("node:child_process").spawn(process.execPath, process.argv.slice(1), { stdio: "inherit" });
       console.log("daemon " + c.pid);`,
      ["--", "--import", "tsx", main, "--cwd", dir, "serve", "--port", String(port)],
      { ...process.env, ORRERY_STOP_WITH_LAUNCHER: "1" },
    );
    let said = "";
    launcher.stdout.on("data", (chunk) => (said += String(chunk)));
    const says = (what: RegExp) =>
      vi.waitFor(() => expect(said).toMatch(what), { timeout: 60_000, interval: 50 }).then(() => what.exec(said)!);
    const daemon = Number((await says(/daemon (\d+)/))[1]);
    daemons.push(daemon);
    return {
      says,
      said: () => said,
      stop: async () => {
        launcher.kill("SIGKILL");
        await once(launcher, "exit");
      },
      ended: () => vi.waitFor(() => expect(alive(daemon)).toBe(false), { timeout: 15_000, interval: 50 }),
    };
  };
  const workspace = async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-launcher-"));
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\nagents: []\n");
    return dir;
  };

  it("closes a serving daemon whose launcher was ended", async () => {
    const dir = await workspace();
    try {
      const daemon = await launch(dir, 0);
      await daemon.says(/listening on/);
      await daemon.stop();
      await daemon.ended();
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  }, 90_000);

  it("never starts a daemon stopped while it waits for the port, and a fresh start then works", async () => {
    const dir = await workspace();
    const before = createServer();
    try {
      await new Promise<void>((resolve) => before.listen(0, "127.0.0.1", resolve));
      const { port } = before.address() as AddressInfo;
      const stopped = await launch(dir, port);
      await stopped.says(/waiting for the daemon before this one/);
      await stopped.stop();
      await new Promise((resolve) => before.close(resolve));
      await stopped.ended();
      expect(stopped.said()).not.toMatch(/listening on/);
      // Nothing was opened in the workspace either.
      expect(await readdir(dir)).toEqual(["orrery.config.yaml"]);

      const fresh = await launch(dir, port);
      await fresh.says(/listening on/);
      await fresh.stop();
      await fresh.ended();
    } finally {
      before.close();
      await rm(dir, { recursive: true, force: true });
    }
  }, 150_000);
});
