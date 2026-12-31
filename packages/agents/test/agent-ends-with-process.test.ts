/** An agent ends with the process that started it, also when that process exits without closing it. */
import { execFile } from "node:child_process";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { expect, it, vi } from "vitest";

const HOSTS = new URL("../src/hosts/local-host.ts", import.meta.url).href;

const alive = (pid: number) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

it("is killed when its process exits, though a closed stdin and SIGTERM do not end it", async () => {
  const agent = `process.on("SIGTERM", () => {}); setInterval(() => {}, 1000); console.log("up");`;
  const starter = `
    import { LocalHost } from ${JSON.stringify(HOSTS)};
    const host = new LocalHost({ id: "local", type: "local" });
    const agent = { id: "a", command: process.execPath, args: ["-e", ${JSON.stringify(agent)}], env: {}, roles: [] };
    const handle = await host.spawnAgent(agent, { cwd: process.cwd() });
    await new Promise((up) => handle.stdio().stdout.once("data", up));
    process.stdout.write(String(handle.pid), () => process.exit(1));
  `;
  const args = ["--import", "tsx", "--input-type=module", "-e", starter];
  const { stdout } = await promisify(execFile)(process.execPath, args, {
    cwd: fileURLToPath(new URL("..", import.meta.url)),
  }).catch((exit: { stdout: string; code: number; stderr: string }) => {
    expect(exit.stderr).toBe("");
    return exit;
  });
  const pid = Number(stdout);
  expect(pid).toBeGreaterThan(0);
  try {
    await vi.waitFor(() => expect(alive(pid)).toBe(false), 5_000);
  } finally {
    if (alive(pid)) process.kill(pid, "SIGKILL");
  }
});
