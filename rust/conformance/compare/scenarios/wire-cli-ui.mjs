/** `orrery ui` beside a daemon that serves: views saved from files, revised, proposed and deleted, and by whom. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { credentialsOf } from "./wire-auth.mjs";
import { commandsOf, idIn } from "./wire-cli.mjs";

export const about = "orrery ui against a daemon: the catalog, views from files, revisions, refusals with their paths";
export const env = everyFeature;

const VIEWS = fileURLToPath(new URL("../../../../packages/protocol/fixtures/agent-ui-v1/", import.meta.url));
const view = (name) => join(VIEWS, name);

export async function session({ start, workspace, home, cli }) {
  const off = { ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" };
  let daemon = await start();
  const { line } = commandsOf(daemon, cli);
  const { issue } = credentialsOf(daemon, env);
  const viewer = await issue("viewer", { preset: "viewer" });
  const everything = { workflows: "*", runs: "all" };
  const proposer = await issue("proposer", { permissions: ["ui.read", "ui.propose"], scope: everything });
  await line(["ui", "catalog"]);
  const viewId = idIn(await line(["ui", "save", view("valid/active-work.json")]), "view");
  const at = (revision) => ["--view", viewId, "--expected", revision];
  for (const args of [
    ["list"],
    ["show", viewId, "--json"],
    ["save", view("valid/minimal.json"), ...at("1"), "--note", "Smaller."],
    ["show", viewId],
  ])
    await line(["ui", ...args]);

  // An agent may propose the next one; to delete, or to begin without its rights, it may not.
  await line(["ui", "save", view("valid/plan-board.json"), ...at("2"), "--note", "Look\u001b[2J \u202eout."], {
    as: proposer.token,
  });
  await line(["ui", "delete", viewId, "--yes"], { as: proposer.token });
  await line(["ui", "save", view("valid/minimal.json")], { as: viewer.token });
  const titled = join(home, "titled.json");
  const spec = JSON.parse(readFileSync(view("valid/minimal.json"), "utf8"));
  writeFileSync(titled, JSON.stringify({ ...spec, title: "A title\u009b2J\u2066 to mind" }));
  for (const args of [
    ["show", viewId],
    ["save", titled],
    ["save", view("valid/plan-board.json"), ...at("1")],
    ["validate", view("invalid/pass-through-link-handler-markup.json")],
    ["save", view("invalid/pass-through-link-handler-markup.json")],
    ["delete", viewId, "--yes"],
    ["list"],
  ])
    await line(["ui", ...args]);
  await daemon.stop();

  // On where the configuration says so, with nothing in the environment.
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8");
  writeFileSync(config, `${text}\nexperimental: { agent-ui: true }\n`);
  daemon = await start({ env: off });
  await cli(["ui", "list"], off);
  await daemon.stop();
  writeFileSync(config, text);

  // A daemon without it does not offer it, and one that only reads says what it lacks.
  daemon = await start({ env: off });
  await commandsOf(daemon, cli).line(["ui", "catalog"]);
  await daemon.stop();
  daemon = await start({ args: ["--read-only"] });
  const reading = commandsOf(daemon, cli);
  await reading.line(["ui", "save", view("valid/minimal.json")]);
  await reading.line(["ui", "list"]);
  await daemon.stop();
}
