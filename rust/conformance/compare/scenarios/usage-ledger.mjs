/**
 * The usage ledger (#345): what `usage.summary` says of runs that were there before the daemon, of one that ends under
 * it and of one that goes on; whose runs are summed; windows and groups; and a ledger that is damaged, or that a
 * read-only daemon may not write
 * or has no receipt of a run in; and a run whose log is another than it was recorded from. The workspaces are
 * compared, so the ledger's own files are too.
 */
import { createHash } from "node:crypto";
import { appendFileSync, existsSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { asking, prepareAgents } from "../acp-agents.mjs";
import { storesOf } from "../stores.mjs";

export const about = "the usage ledger: sums by window and group, late reports, forks, whose runs, and damaged files";
export const env = { ORRERY_INCUBATING: "usage-ledger" };

/** Only named in logs here. Claude's arguments are the driver's own. */
const AGENT = { type: "acp", hostId: "local", command: "no-such-agent", args: undefined };
export const prepare = (workspace) =>
  prepareAgents(workspace, [
    "updates",
    { ...AGENT, id: "on-claude", driver: "claude-agent-sdk" },
    { ...AGENT, id: "on-codex", driver: "codex-app-server" },
    { ...AGENT, id: "unused" },
  ]);

/** What a run's log holds, in the words of these events. */
const created = (workflowId, workspace = {}) => ({
  type: "run.created",
  payload: { workflowId, workflowVersion: "1", workspace: { hostId: "local", cwd: "/w", ...workspace }, vars: {} },
});
const scheduled = (stepRunId, nodeId) => ({
  type: "step.scheduled",
  payload: { stepRunId, nodeId, nodeType: "agent", attempt: 1 },
});
const opened = (sessionId, agentId, more = {}) => ({
  type: "agent.session.opened",
  payload: { stepRunId: "s", sessionId, agentId, hostId: "local", cwd: "/w", ...more },
});
const turn = (sessionId, stepRunId = "s") => ({
  type: "agent.turn.started",
  payload: { stepRunId, sessionId, promptHash: "h", promptPreview: "a private prompt", followUp: 0 },
});
const said = (sessionId, { usd, eur, input, ...more }, stepRunId = "s") => ({
  type: "agent.update",
  payload: {
    stepRunId,
    sessionId,
    update: {
      kind: "usage_update",
      ...(usd === undefined ? {} : { cost: { amount: usd, currency: "USD" } }),
      ...(eur === undefined ? {} : { cost: { amount: eur, currency: "EUR" } }),
      ...(input === undefined ? {} : { tokens: { input, cachedInput: 0, output: Math.floor(input / 10), ...more } }),
    },
  },
});
const switched = (sessionId) => ({
  type: "agent.session.controlled",
  payload: { stepRunId: "s", sessionId, control: "model", record: "model: small" },
});
const ended = { type: "run.completed", payload: { outcome: "success" } };
const fork = (fromSessionId, point) => ({
  fork: { fromStepRunId: "s", fromSessionId, ...(point && { point }) },
});

const LOGS = {
  "run-rises": [
    created("build", { repo: "acme/app" }),
    scheduled("s", "plan"),
    scheduled("t", "code"),
    opened("a", "on-claude", { model: "large" }),
    turn("a"),
    said("a", { usd: 0.1, input: 1_000, cachedInput: 400, cacheWrite: 50 }),
    turn("a"),
    said("a", { usd: 0.3, input: 2_500, cachedInput: 900, cacheWrite: 80 }),
    // Interrupted: in the next turn's figure.
    turn("a", "t"),
    turn("a", "t"),
    said("a", { usd: 0.7, input: 4_000, cachedInput: 1_000, cacheWrite: 80 }, "t"),
    switched("a"),
    turn("a", "t"),
    said("a", { usd: 0.9, input: 4_100, cachedInput: 1_000, cacheWrite: 80 }, "t"),
    // A crash can zero the totals.
    turn("a", "t"),
    said("a", { usd: 0, input: 0 }, "t"),
    ended,
  ],
  "run-forks": [
    created("build"),
    scheduled("s", "plan"),
    opened("a", "on-codex"),
    turn("a"),
    said("a", { input: 300, partial: true }),
    opened("settled", "on-codex", fork("a", "end")),
    turn("settled"),
    said("settled", { input: 450 }),
    turn("settled"),
    said("settled", { input: 500, cacheWrite: 20 }),
    opened("unsettled", "on-codex", fork("a")),
    turn("unsettled"),
    said("unsettled", { usd: 2, input: 900 }),
    { type: "run.failed", payload: { error: { code: "INTERNAL", message: "it broke" } } },
  ],
  "run-of-another": [
    created("\u{10000}-private", { repo: "\uffff" }),
    opened("a", "gone-agent", { model: "\u00e9" }),
    turn("a"),
    said("a", { usd: 1.25 }),
    turn("a"),
    said("a", { eur: 3.5 }),
    ended,
  ],
  "run-goes-on": [created("build", { repo: "acme/app" }), opened("a", "on-codex"), turn("a")],
  "run-without-agents": [created("build"), ended],
};

const GROUPS = ["agent", "model", "project", "account", "workflow", "step"];

export async function session({ start, cli, workspace, record }) {
  const { events } = storesOf(workspace);
  const append = (runId, event) => events.append({ ...event, runId });
  const times = {};
  for (const [runId, log] of Object.entries(LOGS))
    for (const event of log) times[runId] = (await append(runId, event)).at;
  const ledger = join(workspace, ".orrery/usage");
  const files = () => (existsSync(ledger) ? readdirSync(ledger).filter((name) => /^\d.*\.jsonl$/.test(name)) : []);
  const issue = async (principal, ...options) =>
    JSON.parse(await cli(["auth", "issue", principal, ...options, "--json"])).token;
  const limited = await issue("lim", "--permission", "runs.read", "--workflow-scope", "build", "--runs-scope", "all");
  const without = await issue("without", "--permission", "runs.start", "--workflow-scope", "build");

  const plainly = await start({ env: { ORRERY_INCUBATING: "" } });
  await plainly.call("usage.summary", {});
  await plainly.stop();

  const reader = await start({ args: ["--read-only"] });
  await reader.call("usage.summary", { by: "agent" });
  record("what a reader wrote", files());
  await reader.stop();

  let daemon = await start();
  await daemon.call("usage.summary", {});
  for (const by of GROUPS) await daemon.call("usage.summary", { by });
  for (const as of [limited, without, "orca1.none"]) await daemon.call("usage.summary", { by: "workflow" }, { as });
  const to = times["run-goes-on"];
  for (const params of [
    { from: "2020-01-01T00:00:00Z", to: "2020-02-01T00:00:00Z" },
    { from: "2020-01-01T00:00:00+02:00", by: "agent" },
    { to },
    { from: to },
    { from: to, to },
    { from: to, to: "2020-01-01T00:00:00Z" },
    { from: "yesterday" },
    { from: 1 },
    { from: null },
    { by: "day" },
    { by: "agent", run: "run-rises" },
    [],
  ])
    await daemon.call("usage.summary", params);

  // A late report corrects its turn. The next turn leaves it as it is, but read further on: it is written again at
  // the same revision. The run's end changes nothing.
  for (const event of [said("a", { input: 70 }), turn("a"), ended]) {
    await append("run-goes-on", event);
    await daemon.call("usage.summary", { by: "step" });
  }

  // A run of this daemon's own, recorded as it ends and not because somebody asks.
  const { begin, story } = asking(() => daemon);
  const runId = await begin("updates");
  await story(runId);
  await daemon.stop();
  const held = () => files().flatMap((name) => readFileSync(join(ledger, name), "utf8").trimEnd().split("\n"));
  const lines = held().map((line) => JSON.parse(line));
  record("recorded at its end", lines.filter(({ entry }) => entry.runId === runId).length);
  record("prompts in the ledger", held().filter((line) => line.includes("private prompt")).length);

  daemon = await start();
  await daemon.call("usage.summary", { by: "agent" });
  await daemon.stop();
  record("records after another daemon read it", held().length);

  // One that may not write trusts the receipts alone.
  const readOnly = async (name) => {
    daemon = await start({ args: ["--read-only"] });
    record(name, (await daemon.call("usage.summary", {})).result?.missingRuns);
    await daemon.stop();
  };
  await readOnly("runs a reader misses once all are recorded");
  const receipts = join(ledger, "runs.jsonl");
  const whole = readFileSync(receipts, "utf8");
  writeFileSync(receipts, whole.split("\n").slice(1).join("\n"));
  await readOnly("without the first receipt");
  appendFileSync(receipts, "{}\n");
  await readOnly("with a damaged one");
  writeFileSync(receipts, whole);

  // What was cut off is left out; a line that is none refuses the file.
  const last = join(ledger, files().at(-1));
  for (const [name, text] of [
    ["a line cut off", '{"v":1,"revision":'],
    ["a damaged line", "\n"],
  ]) {
    appendFileSync(last, text);
    daemon = await start();
    record(name, (await daemon.call("usage.summary", { by: "agent" })).result?.total.turns);
    await daemon.stop();
  }
  // Moved away, it is written anew from the runs' logs.
  rmSync(last);
  daemon = await start();
  await daemon.call("usage.summary", { by: "agent" });
  await daemon.stop();

  // Another log in the place of the one a run was recorded from, and of a workflow that the limited caller may read.
  const replaced = join(workspace, ".orrery/runs/run-of-another.jsonl");
  record("a log to replace", existsSync(replaced));
  rmSync(replaced, { recursive: true });
  const { events: anew } = storesOf(workspace);
  await anew.append({ ...created("build"), runId: "run-of-another" });
  for (const args of [[], ["--read-only"]]) {
    daemon = await start({ args });
    for (const as of [undefined, limited])
      await daemon.call("usage.summary", { by: "workflow" }, as === undefined ? undefined : { as });
    await daemon.stop();
  }

  // A digest is of ids and times that no two workspaces share: it is checked here, and left out of the comparison.
  const latest = new Map();
  for (const line of readFileSync(receipts, "utf8").trimEnd().split("\n")) latest.set(JSON.parse(line).runId, line);
  const digestOf = (runId) => {
    const hash = createHash("sha256");
    for (const line of held()) if (JSON.parse(line).entry.runId === runId) hash.update(`${line}\n`);
    return hash.digest("hex");
  };
  const wrong = [...latest].filter(([id, line]) => JSON.parse(line).digest !== digestOf(id));
  record("receipts with another digest", wrong.length);

  // Runs are caught up in the order of their ids, which are random.
  const at = (line) => JSON.parse(line).entry.at;
  const sorted = held().toSorted((a, b) => (at(a) < at(b) ? -1 : at(a) > at(b) ? 1 : 0));
  writeFileSync(last, sorted.map((line) => `${line}\n`).join(""));
  const began = new Map(sorted.toReversed().map((line) => [JSON.parse(line).entry.runId, at(line)]));
  const place = (line) => ((id) => began.get(id) ?? id)(JSON.parse(line).runId);
  const read = readFileSync(receipts, "utf8").trimEnd().split("\n");
  const inOrder = read.toSorted((a, b) => (place(a) < place(b) ? -1 : place(a) > place(b) ? 1 : 0));
  writeFileSync(
    receipts,
    inOrder.map((line) => `${line.replace(/"digest":"[0-9a-f]{64}"/, '"digest":""')}\n`).join(""),
  );
}
