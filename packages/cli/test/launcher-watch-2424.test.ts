/** A managed Windows daemon ends with the launcher its scheduled task runs (#2424, `launcher-watch.ts`). */
import { spawn, type ChildProcess } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer, type AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";
import { launcherGone, portGivenUp, takeLauncher } from "../src/launcher-watch.js";

const children: ChildProcess[] = [];
afterEach(() => {
  for (const child of children.splice(0)) child.kill("SIGKILL");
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

describe("the launcher watch", () => {
  it("is only on when the launcher asks, and is not passed on", () => {
    const env = { ORRERY_STOP_WITH_LAUNCHER: "1", PATH: "p" };
    expect(takeLauncher(env, 42)).toBe(42);
    expect(env).toEqual({ PATH: "p" });
    expect(takeLauncher({}, 42)).toBeUndefined();
    expect(takeLauncher({ ORRERY_STOP_WITH_LAUNCHER: "0" }, 42)).toBeUndefined();
  });

  it("tells when the launcher is gone, and ends a process that does not close in time", async () => {
    const launcher = node("setInterval(() => {}, 1000)");
    const end = vi.fn();
    let gone = false;
    const watched = launcherGone(launcher.pid!, { lookMs: 10, closeMs: 50, end }).then(() => (gone = true));
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(gone).toBe(false);
    launcher.kill("SIGKILL");
    await watched;
    expect(end).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(end).toHaveBeenCalledOnce());
  });

  it("waits for the port of the daemon before it, but not for ever", async () => {
    const before = createServer();
    await new Promise<void>((resolve) => before.listen(0, "127.0.0.1", resolve));
    const { port } = before.address() as AddressInfo;
    const at = Date.now();
    await portGivenUp("127.0.0.1", port, 100, 10);
    expect(Date.now() - at).toBeGreaterThanOrEqual(95);
    let free = false;
    const waiting = portGivenUp("127.0.0.1", port, 60_000, 10).then(() => (free = true));
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(free).toBe(false);
    before.close();
    await waiting;
  });

  it("closes a serving daemon whose launcher was ended", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-launcher-"));
    try {
      await writeFile(join(dir, "orrery.config.yaml"), 'version: 1\nworkflows: []\nagents: []\n');
      const main = fileURLToPath(new URL("../src/main.ts", import.meta.url));
      const serve = ["--import", "tsx", main, "--cwd", dir, "serve", "--port", "0"];
      const launcher = node(
        `const c = require("node:child_process").spawn(process.execPath, process.argv.slice(1), { stdio: "inherit" });
         console.log("daemon " + c.pid);`,
        ["--", ...serve],
        { ...process.env, ORRERY_STOP_WITH_LAUNCHER: "1" },
      );
      let said = "";
      launcher.stdout.on("data", (chunk) => (said += String(chunk)));
      await vi.waitFor(() => expect(said).toMatch(/listening on/), { timeout: 60_000, interval: 50 });
      const daemon = Number(/daemon (\d+)/.exec(said)![1]);
      launcher.kill("SIGKILL");
      await vi.waitFor(() => expect(alive(daemon)).toBe(false), { timeout: 15_000, interval: 50 });
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  }, 90_000);
});
