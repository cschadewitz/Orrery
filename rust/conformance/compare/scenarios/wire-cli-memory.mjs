/** `orrery memory` beside a daemon that serves: what is stated, shown, pinned and forgotten, and by whom. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { credentialsOf } from "./wire-auth.mjs";
import { commandsOf, idIn } from "./wire-cli.mjs";

export const about = "orrery memory against a daemon: entries by the command line, asked twice before one is forgotten";
export const env = everyFeature;

export async function session({ start, workspace, cli }) {
  const off = { ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" };
  const add = ["memory", "add", "x", "--kind", "lesson"];
  let daemon = await start();
  const { line, typed } = commandsOf(daemon, cli);
  const { issue } = credentialsOf(daemon, env);
  const viewer = await issue("viewer", { preset: "viewer" });
  const entry = idIn(await line(["memory", "add", "Run", "lint", "first.", "--kind", "convention"]), "mem");
  await line(["memory", "add", "Mind\u001b[2J the \u202egap.", "--kind", "lesson"]);
  for (const args of [
    ["list"],
    ["show", entry],
    ["pin", entry],
    ["unpin", entry],
    ["digest"],
    ["decline-pin", entry],
    ["show", "mem_01HZZZZZZZZZZZZZZZZZZZZZZZ"],
  ])
    await line(["memory", ...args]);
  await typed("a person says no", ["memory", "forget", entry], { input: "n\n" });
  await line(["memory", "forget", entry, "--yes"]);
  await line(["memory", "show", entry]);
  await line(add, { as: viewer.token });
  await daemon.stop();

  // On where the configuration says so, with nothing in the environment.
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8");
  writeFileSync(config, `${text}\nexperimental: { project-memory: true }\n`);
  daemon = await start({ env: off });
  await cli(["memory", "list"], off);
  await daemon.stop();
  writeFileSync(config, text);

  // A daemon without it does not offer it, and one that only reads says what it lacks.
  daemon = await start({ env: off });
  await commandsOf(daemon, cli).line(add);
  await daemon.stop();
  daemon = await start({ args: ["--read-only"] });
  await commandsOf(daemon, cli).line(add);
  await daemon.stop();
}
