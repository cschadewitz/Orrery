/** Starting in other ways, stopping by each signal, and a workspace nobody has used yet. */
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";

export const about = "other ways to start and stop, and a new workspace";

export async function session({ workspace, attempt, start }) {
  const store = join(workspace, ".orrery");
  for (const args of [["--read-only"], ["--unauthenticated-loopback"], ["--host", "localhost"]]) {
    const daemon = await start({ args });
    await daemon.call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
    for (const method of ["runs.start", "requests.submit", "runs.admit", "runs.continue"])
      await daemon.call(method, {});
    await daemon.call("runs.list", { limit: 1 }, { as: null });
    await daemon.stop();
  }
  for (const signal of ["SIGINT", "SIGHUP", "SIGKILL"]) await (await start()).stop(signal);

  // A workspace nobody has used yet.
  rmSync(store, { recursive: true });
  rmSync(join(workspace, "auth"), { recursive: true });
  const fresh = await start();
  await fresh.call("runs.list", {});
  await fresh.stop();
  const bare = join(workspace, "bare");
  mkdirSync(bare);
  await attempt("serve without a configuration", ["--port", "0", "--cwd", bare]);
  // Whether this computer has IPv6 decides which it is.
  await attempt("serve on ::1", ["--port", "0", "--cwd", workspace, "--host", "::1"]);
}
