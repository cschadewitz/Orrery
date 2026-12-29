/**
 * A plugin that comes with an installed release, which its launcher vouches for: a run keeps what the plugin
 * recorded of itself, and the next daemon, of either language, restores the plugin's steps from that. Another
 * release is refused the run. Every second daemon is the one under comparison.
 */
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { composePluginRelease } from "../../../../tools/plugin-release.js";
import { everyFeature } from "../features.mjs";
import { comesTo, rests, takeUp } from "./plugins-handover.mjs";

export const about = "runs that a daemon restores with the plugin of an installed release";
export const env = everyFeature;

const EXAMPLE = fileURLToPath(new URL("../../../../examples/m10-plugin/", import.meta.url));
const COMMANDS = new URL("../../../../packages/cli/dist/index.js", import.meta.url).href;

const TURNS = [
  { by: "node", end: "SIGKILL", release: "first", model: "old-model" },
  // The Rust daemon is its launcher's child, and ends in good order when that is killed.
  { by: undefined, end: "SIGTERM", release: "first", model: "new-model" },
  { by: "node", end: "SIGTERM", release: "first", model: "old-model" },
  // A terminal, and systemd for a service, signal every process of theirs. It may close all the same.
  { by: undefined, end: "SIGTERM", release: "second", model: "new-model", everyone: true },
  { by: "node", end: "SIGTERM", release: "first", model: "new-model" },
];

/** What starts a daemon with a release. By this name `serve-witness.mjs` knows it, where it has to be told. */
const launcherOf = (workspace, release) => join(workspace, release, "operator-launch.mjs");

export async function prepare(workspace) {
  mkdirSync(join(workspace, "plugins"));
  const second = join(workspace, "second.mjs");
  writeFileSync(second, readFileSync(join(EXAMPLE, "plugin.mjs"), "utf8").replaceAll("m10-owned-v1", "m10-owned-v2"));
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^workflows:\n/m, `workflows:\n  - ${join(EXAMPLE, "workflow.yaml")}\n`)
      .replace(/^plugins: \[\]\n/m, `plugins: ["./plugins/m10-owned.mjs"]\n`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n"),
  );
  for (const [name, entry] of Object.entries({ first: join(EXAMPLE, "plugin.mjs"), second })) {
    const release = await composePluginRelease({ plugins: [{ entry, id: "m10-owned", schemaVersion: 1 }] });
    writeFileSync(join(workspace, `${name}-bundle.mjs`), release.bundles[0].bytes);
    writeFileSync(join(workspace, `${name}-release.json`), release.manifestBytes);
    const reference = {
      root: workspace,
      manifestPath: `${name}-release.json`,
      manifestSha256: createHash("sha256").update(release.manifestBytes).digest("hex"),
    };
    const context = { cwd: workspace, configPath: config, flags: { host: "127.0.0.1", port: "0" }, positionals: [] };
    mkdirSync(join(workspace, name));
    writeFileSync(
      launcherOf(workspace, name),
      `import { spawnSync } from "node:child_process";
import { serveWithInstalledPluginRelease } from ${JSON.stringify(COMMANDS)};
if (process.env.M10_SIGNALS_EVERYONE)
  process.once("SIGTERM", () => {
    const daemon = spawnSync("pgrep", ["-P", String(process.pid), "orrery-daemon"], { encoding: "utf8" }).stdout;
    if (daemon) process.kill(Number(daemon), "SIGTERM");
  });
const print = (stream) => (line) => void stream.write(line + "\\n");
const context = { ...${JSON.stringify(context)}, out: print(process.stdout), err: print(process.stderr) };
process.exitCode = await serveWithInstalledPluginRelease(context, ${JSON.stringify(reference)});
`,
    );
  }
}

export async function session({ workspace, start }) {
  let left;
  for (const [at, { by, end, release, model, everyone }] of TURNS.entries()) {
    writeFileSync(
      join(workspace, "plugins/m10-owned.mjs"),
      readFileSync(join(workspace, `${release}-bundle.mjs`), "utf8"),
    );
    const env = { ORRERY_M10_VALUE: model, ...(everyone && { M10_SIGNALS_EVERYONE: "1" }) };
    const daemon = await start({ by, launcher: launcherOf(workspace, release), env });
    const begin = async (key) => {
      const { runId } = await daemon.must("runs.admit", { workflowId: "m10-owned", idempotencyKey: `${key}-${at}` });
      await comesTo(daemon, runId, rests);
      return runId;
    };
    if (left) await takeUp(daemon, left, "go");
    await takeUp(daemon, await begin("whole"), "go");
    left = await begin("left");
    await daemon.stop(end);
  }
}
