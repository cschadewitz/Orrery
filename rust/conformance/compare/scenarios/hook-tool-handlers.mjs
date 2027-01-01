/**
 * Hooks (the `hooks` flag) that call a tool: one of a catalog server, started for the call, and one of Orrery's
 * own, called as the principal that trusted the hook. At gates and watching, with servers that fail in each way.
 */
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { caseWorkflows, hooked, hookedEnv, runToItsEnd, set, trustHooks, writeHooks } from "../hooked.mjs";

export const about = "hooks that call a tool of a catalog server or one of Orrery's own";
export const env = hookedEnv;

const SERVER = fileURLToPath(
  new URL("../../../../packages/agents/test/fixtures/hook-runner/mcp-server.mjs", import.meta.url),
);

const mcp = (server, input) => ({ mcp: { server, tool: "page", ...(input && { input }) } });
const orrery = (tool, input) => ({ orrery: { tool, ...(input && { input }) } });
const RUN_ID = { runId: { field: "run.id" } };

/** At a gate a tool that answers is no objection, and anything else is what the hook says of its failure. */
const CASES = {
  "admit-called": { event: "run.admit", ...mcp("ok", { flow: { field: "run.workflowId" }, n: 7, none: null }) },
  "admit-reads": { event: "run.admit", ...orrery("list_workflows") },
  "admit-errors": { event: "run.admit", ...mcp("error") },
  "step-called": { event: "step.pre", ...mcp("ok", { ...RUN_ID, node: { field: "step.nodeId" } }) },
  "step-errors": { event: "step.pre", ...mcp("error") },
  "step-errors-open": { event: "step.pre", ...mcp("error"), onFailure: "continue" },
  "step-hangs": { event: "step.pre", ...mcp("hang") },
  "step-planted": { event: "step.pre", ...mcp("planted") },
  "step-cancels": { event: "step.pre", ...orrery("cancel_run", { reason: "A hook says so." }) },
  "step-reads": { event: "step.pre", ...orrery("list_steps", RUN_ID) },
  "step-reads-nothing": { event: "step.pre", ...orrery("get_artifact", { ...RUN_ID, artifactId: "none" }) },
  "step-asks-wrongly": { event: "step.pre", ...orrery("list_steps", { ...RUN_ID, limit: "many" }) },
  "prompt-called": { event: "prompt.pre", ...mcp("ok") },
  "tool-called": { event: "tool.pre", ...mcp("ok"), tool: "allowed" },
  "tool-refused": { event: "tool.pre", ...mcp("refuse"), tool: "allowed" },
  "request-called": { event: "permission.request", ...mcp("ok"), tool: "asked" },
  "request-dies": { event: "permission.request", ...mcp("die"), tool: "asked" },
};

const at = { event: "run.finished" };
/** What is final at once, and what is tried again: each of these fails before the tool is called. */
const FINAL = {
  told: { ...at, ...mcp("secret", { ...RUN_ID, event: { field: "event" }, say: "a word" }) },
  errs: { ...at, ...mcp("error") },
  refuses: { ...at, ...mcp("refuse") },
  floods: { ...at, ...mcp("flood") },
  planted: { ...at, ...mcp("planted") },
  relative: { ...at, ...mcp("relative") },
  undefined: { ...at, ...mcp("undefined") },
  lists: { ...at, ...orrery("list_runs", { limit: 5 }) },
  "cancels-late": { ...at, ...orrery("cancel_run") },
};
const AGAIN = {
  exits: { ...at, ...mcp("exit") },
  missing: { ...at, ...mcp("missing") },
  unread: { ...at, ...mcp("unread") },
};
const DAEMON_HOOKS = [
  { id: "notes", event: "memory.changed", ...mcp("ok", { note: { field: "event" } }) },
  { id: "notes-list", event: "memory.changed", ...orrery("list_workflows") },
];

const watching = (id, hooks) =>
  hooked(
    id,
    { it: set },
    Object.entries(hooks).map(([hook, its]) => ({ id: hook, ...its })),
  );
const workflows = (home) => [...caseWorkflows(home, CASES), watching("watched", FINAL), watching("tried", AGAIN)];

/** Where the servers write what they see, each in a file of its own. */
const seenBy = (home, name) => join(home, "servers", `${name}.jsonl`);

export function prepare(workspace, home) {
  mkdirSync(join(home, "servers"));
  const server = (name, mode = name, more = {}) => ({
    command: process.execPath,
    args: [SERVER, seenBy(home, name), mode],
    ...more,
  });
  const planted = join(workspace, "planted.mjs");
  copyFileSync(SERVER, planted);
  const word = { secret: "hook-word" };
  const servers = {
    ...Object.fromEntries(
      ["ok", "error", "refuse", "die", "hang", "flood", "exit"].map((mode) => [mode, server(mode)]),
    ),
    secret: server("secret", "ok", { env: { PLAIN: "as it is", WORD: word } }),
    unread: server("unread", "ok", { env: { WORD: { secret: "no-such-word" } } }),
    planted: { command: process.execPath, args: [planted, seenBy(home, "planted")] },
    relative: { command: "./server", args: [] },
    missing: { command: "no-such-server-for-the-comparison", args: [] },
    undefined: server("undefined", "ok", { env: { WORD: { secret: "hook-word" }, OTHER: word } }),
  };
  writeHooks(workspace, home, { workflows: workflows(home), hooks: DAEMON_HOOKS, servers });
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8").replace(
      /^secrets:\n/m,
      "secrets:\n  no-such-word: { host: local, provider: env, name: NO_SUCH_WORD }\n",
    ),
  );
}

/** What a server saw, without what is new each time it starts. */
function seen(home, name) {
  const file = seenBy(home, name);
  if (!existsSync(file)) return [];
  const lines = readFileSync(file, "utf8").split("\n").filter(Boolean);
  return lines.map((line) => {
    const { started, cwd, env: its, ...rest } = JSON.parse(line);
    if (started === undefined) return rest;
    // macOS says of its `/tmp` that it is `/private/tmp`, where the daemon gave the name without that.
    const names = cwd ? [cwd, cwd.replace(/^\/private(?=\/)/, "")] : [];
    const scratch = (text) => names.reduce((said, name) => said.replaceAll(name, "the scratch directory"), text);
    return {
      started: true,
      env: Object.fromEntries(
        Object.entries(its)
          .map(([key, value]) => [key, scratch(value)])
          .sort(),
      ),
    };
  });
}

/** By hook: several watch the same end of a run, and which is quicker is a matter of speed. */
const byHook = (lines, hookOf) => {
  const named = lines.filter((line) => hookOf(line) !== undefined);
  const hooks = [...new Set(named.map(hookOf))].sort();
  return hooks.map((hook) => named.filter((line) => hookOf(line) === hook));
};

const settled = ({ state }) => state !== "pending" && state !== "running";

export async function session({ start, home, workspace, record, cli, transcript }) {
  const stop = async (daemon) => {
    await daemon.stop();
    const { value } = transcript.at(-1);
    const hookOf = ({ line, fields }) => (/ mcp hook: /.test(line) ? fields?.hookRef : undefined);
    const said = byHook(value.stderr, hookOf);
    value.stderr = value.stderr.filter((line) => hookOf(line) === undefined);
    record("what it said of the servers of hooks", said);
  };
  const tell = (step) => {
    const names = ["ok", "error", "refuse", "die", "hang", "flood", "exit", "secret", "unread", "planted", "undefined"];
    record(`the servers saw: ${step}`, Object.fromEntries(names.map((name) => [name, seen(home, name)])));
  };
  let daemon = await start();
  await trustHooks(daemon);
  for (const id of Object.keys(CASES)) await runToItsEnd(daemon, id, { log: !/^(tool|request)/.test(id) });
  tell("the gates");

  const deliveries = (runId, hookRef, done = settled) =>
    daemon.until(
      "hooks.deliveries.list",
      { runId, hookRef },
      ({ deliveries: all }) => all.length > 0 && all.every(done),
      30_000,
    );
  const watched = await runToItsEnd(daemon, "watched");
  for (const id of Object.keys(FINAL)) await deliveries(watched, `workflow/watched/${id}`);
  await daemon.must("memory.add", { kind: "convention", text: "Gulls first." });
  for (const { id } of DAEMON_HOOKS) await deliveries(undefined, `daemon/${id}`);
  tell("those that watch");
  await daemon.call("hooks.test", { hookRef: "daemon/notes", recorded: { runId: watched, seq: 1 } });
  await stop(daemon);

  // Another program under the same name is another hook to trust.
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace('ok.jsonl","ok"]', 'ok.jsonl","ok","more"]'));
  daemon = await start();
  await daemon.call("hooks.list", {});
  await runToItsEnd(daemon, "step-called", { key: "changed" });
  await runToItsEnd(daemon, "step-errors-open", { key: "unchanged" });
  tell("a server that was changed");

  // Trusted by somebody whose credential then goes.
  const { token } = JSON.parse(await cli(["auth", "issue", "somebody", "--preset", "owner", "--json"]));
  for (const hookRef of ["workflow/step-errors-open/step-errors-open", "workflow/step-reads/step-reads"]) {
    const { definitionDigest } = (await daemon.must("hooks.trust", { hookRef }, { as: token })).review;
    await daemon.must("hooks.trust", { hookRef, reviewed: { definitionDigest } }, { as: token });
  }
  await runToItsEnd(daemon, "step-reads", { key: "somebody" });
  const listed = JSON.parse(await cli(["auth", "list", "--json"]));
  const theirs = (listed.credentials ?? listed).find(({ principal }) => principal === "somebody");
  await cli(["auth", "revoke", theirs.id]);
  await runToItsEnd(daemon, "step-reads", { key: "nobody" });
  await runToItsEnd(daemon, "step-errors-open", { key: "nobody" });
  tell("a principal that is gone");

  // Tried again after 1, 4 and 16 seconds: after two the daemon stops.
  const tried = await runToItsEnd(daemon, "tried");
  const rests = (one) => settled(one) || (one.state === "pending" && one.attempts === 2);
  for (const id of Object.keys(AGAIN)) await deliveries(tried, `workflow/tried/${id}`, rests);
  await stop(daemon);
  tell("those that are tried again");
  // What is new each time a server starts is in its own words.
  rmSync(join(home, "servers"), { recursive: true });

  const audit = readFileSync(join(workspace, "auth", "audit.jsonl"), "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line))
    .filter(({ transport }) => transport === "hook");
  record(
    "what the audit log says of hooks",
    byHook(audit, ({ via, target }) => via?.hook ?? target?.hook ?? "none"),
  );
}
