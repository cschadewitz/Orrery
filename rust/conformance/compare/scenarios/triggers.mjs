/** Feedback triggers (the `feedback-triggers` flag): what a daemon says of enrolled repositories, and what it does. */
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { needsLinux } from "../systems.mjs";

export const about = "enrolled repositories in every state: read, swept, watched, and changed from the command line";
export const env = { ORRERY_EXPERIMENTAL: "feedback-triggers" };

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const FEEDBACK = fileURLToPath(new URL("../feedback.mjs", import.meta.url));
/** Have the TypeScript stores write records into the workspace: see `feedback.mjs`. */
export const write = (job, workspace, ...args) =>
  void execFileSync(process.execPath, [FEEDBACK, job, workspace, ...args], {
    env: { ...process.env, ...env },
    stdio: ["ignore", "ignore", "inherit"],
  });

/** Waits for a person, and ends as they say: a run that goes on, one that fails and one that is cancelled. */
const WAITS = {
  id: "waits",
  name: "Waits",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    ask: {
      type: "gate",
      question: "Go on?",
      options: [
        { id: "yes", label: "Yes" },
        { id: "no", label: "No" },
      ],
    },
    done: { type: "end", outcome: "success" },
    refused: { type: "end", outcome: "failure", message: "Refused." },
  },
  edges: [
    { from: "start", to: "ask" },
    { from: "ask", to: "done", when: "choice == 'yes'" },
    { from: "ask", to: "refused" },
  ],
};

/** The one kind of agent and workspace that feedback triggers accept, and the two tokens they read. */
export function configure(workspace) {
  const repo = join(workspace, "..", "repo");
  const git = (...args) =>
    execFileSync("git", ["-c", "user.name=demo", "-c", "user.email=demo@example.invalid", ...args], {
      encoding: "utf8",
      input: "",
      env: {
        ...process.env,
        GIT_AUTHOR_DATE: "2026-12-01T00:00:00Z",
        GIT_COMMITTER_DATE: "2026-12-01T00:00:00Z",
        GIT_CONFIG_GLOBAL: "/dev/null",
      },
    }).trim();
  mkdirSync(repo);
  git("init", "-q", "-b", "main", repo);
  writeFileSync(join(repo, "README.md"), "A repository for runs to work in.\n");
  git("-C", repo, "add", "README.md");
  git("-C", repo, "commit", "-q", "-m", "first");

  writeFileSync(join(workspace, "waits.yaml"), JSON.stringify(WAITS, undefined, 2));
  const config = join(workspace, "orrery.config.yaml");
  const agent = { id: "codex", name: "Codex", type: "acp", driver: "codex-app-server", command: "none-such-codex" };
  const secret = (name, purpose) => ({
    host: "local",
    provider: "env",
    name,
    destination: "https://api.github.com",
    purpose,
  });
  const secrets = {
    "gh-read": secret("ORRERY_COMPARE_GH_READ", "feedback-source"),
    "gh-write": secret("ORRERY_COMPARE_GH_WRITE", "feedback-publisher"),
  };
  const provider = { provider: "git-worktree", repo, worktreeRoot: join(workspace, "..", "trees"), isolateRoots: true };
  const text = readFileSync(config, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "waits.yaml")}\n`)
    .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(agent)}\n`)
    .replace(/^workspace:\n(?: .*\n)+/m, `workspace: ${JSON.stringify(provider)}\n`)
    .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n");
  writeFileSync(config, `${text}\nsecrets: ${JSON.stringify(secrets)}\n`);
}

export function prepare(workspace) {
  needsLinux("a trigger starts runs in checkouts of their own");
  configure(workspace);
  write("states", workspace);
}

const lane = (view, prNumber) => view.trigger.laneViews.find((one) => one.prNumber === prNumber);

/** Every way to ask the two reads, and the other methods once. */
async function reads({ call }) {
  for (const params of [
    undefined,
    {},
    { limit: 1 },
    { limit: 3 },
    { limit: 100 },
    { limit: 101 },
    { limit: 0 },
    { limit: 1.5 },
    { limit: "1" },
    { limit: null },
    { cursor: "fb-disabled" },
    { cursor: "fb-disabled", limit: 2 },
    { cursor: "fb-disabledx" },
    { cursor: "fb-" },
    { cursor: "fb-\u{1f600}" },
    { cursor: "fb-\u{ff61}" },
    { cursor: "fb-\u{ffff}" },
    { cursor: "" },
    { cursor: 7 },
    { cursor: "x".repeat(200) },
    { cursor: "x".repeat(201) },
    { state: "enabled" },
    { limit: 0, cursor: "", nothing: true, else: 1 },
    [],
    "x",
    null,
  ])
    await call("triggers.list", params);
  const bindingId = "fb-disabled";
  for (const params of [
    undefined,
    {},
    { bindingId },
    { bindingId: "fb-enabled" },
    { bindingId: "fb-enrolling" },
    { bindingId: "fb-suspended" },
    { bindingId: "fb-profile" },
    { bindingId: "fb-stale" },
    { bindingId: "fb-unnamed" },
    { bindingId: "fb-\u{1f600}" },
    { bindingId: "fb-elsewhere" },
    { bindingId: "fb-none" },
    { bindingId: "fb-none", laneLimit: 0 },
    { bindingId: "fb-none", laneLimit: 1 },
    { bindingId: "FB-DISABLED" },
    { bindingId: "" },
    { bindingId: 7 },
    { bindingId: "x".repeat(200) },
    { bindingId: "x".repeat(201) },
    { bindingId, laneStates: ["held"] },
    { bindingId, laneStates: ["held", "held", "idle"] },
    { bindingId, laneStates: ["sealed"], laneLimit: 1 },
    { bindingId, laneStates: ["dispatched"] },
    { bindingId, laneStates: [] },
    { bindingId, laneStates: ["nothing"] },
    { bindingId, laneStates: ["held", 7, "nothing"] },
    { bindingId, laneStates: "held" },
    { bindingId, laneStates: Array.from({ length: 20 }, () => "publishing") },
    { bindingId, laneStates: Array.from({ length: 21 }, () => "held") },
    { bindingId, laneLimit: 2 },
    { bindingId, laneLimit: 2, laneCursor: 17 },
    { bindingId, laneLimit: 2, laneCursor: 2 },
    { bindingId, laneCursor: 1 },
    { bindingId, laneCursor: 99, laneLimit: 200 },
    { bindingId, laneStates: ["idle", "publishing"], laneCursor: 12, laneLimit: 2 },
    { bindingId, laneCursor: 0 },
    { bindingId, laneCursor: -1 },
    { bindingId, laneCursor: 1.5 },
    { bindingId, laneCursor: "9" },
    { bindingId, laneLimit: 0 },
    { bindingId, laneLimit: 201 },
    { bindingId, laneLimit: 2 ** 53 },
    { bindingId, prNumber: 7 },
    { bindingId, limit: 1, cursor: "x" },
    { bindingId: "", laneStates: [], laneCursor: 0, laneLimit: 0, nothing: true },
    [],
    null,
  ])
    await call("triggers.get", params);
  await absent({ call });
}

/** The methods over the control and the journal, once each: `triggers-control` asks them everything. */
async function absent({ call }, as) {
  for (const params of [{}, { bindingId: "fb-enabled", revision: 1, enabled: false }])
    await call("triggers.setEnabled", params, as);
  for (const params of [{}, { bindingId: "fb-enabled", effectId: "push-none", reason: "effect-uncertain" }])
    await call("triggers.settleEffect", params, as);
  await call("intake.list", { bindingId: "fb-disabled" }, as);
  await call("intake.get", { bindingId: "fb-disabled", eventId: "none" }, as);
  await call("triggers.enroll", {}, as);
}

/** The runs, with what each says of the trigger that admitted it. */
async function runs({ call }, as) {
  const { result } = await call("runs.list", {}, as);
  await call("runs.list", { limit: 2, offset: 1 }, as);
  await call("runs.list", { status: ["waiting", "cancelled", "failed"] }, as);
  for (const { id: runId } of result?.runs ?? []) await call("runs.get", { runId }, as);
}

/** What a daemon answers that has no triggers to read, or a caller that may not. */
async function few(daemon, as) {
  await daemon.call("hello", HELLO, as);
  await daemon.call("triggers.list", {}, as);
  await daemon.call("triggers.list", { limit: 0 }, as);
  await daemon.call("triggers.get", { bindingId: "fb-disabled", laneStates: ["held"] }, as);
  await daemon.call("triggers.get", { bindingId: "fb-none" }, as);
  await daemon.call("triggers.get", {}, as);
  await absent(daemon, as);
  await runs(daemon, as);
}

/** Bindings and credentials as they are stored: where they are, a comparison only sees that there is a file. */
function stored({ workspace, record }, step) {
  record(`${step}: bindings`, JSON.parse(readFileSync(join(workspace, "auth/feedback-bindings.json"), "utf8")));
  const { credentials } = JSON.parse(readFileSync(join(workspace, "auth/credentials.json"), "utf8"));
  record(
    `${step}: trigger credentials`,
    credentials
      .filter(({ principal }) => principal.startsWith("feedback-trigger."))
      .map(({ id, principal, label, permissions, scope, revokedAt }) => ({
        credentialId: id,
        principal,
        label,
        permissions,
        scope,
        revoked: revokedAt !== undefined,
      })),
  );
}

/** What was done and who was refused, in order. */
function audited({ workspace, record }) {
  const lines = readFileSync(join(workspace, "auth/audit.jsonl"), "utf8").trim().split("\n");
  const events = lines.map((line) => ({ ...JSON.parse(line), at: undefined }));
  record(
    "the audit",
    events.filter(({ event }) => event !== "secret.use"),
  );
  // How often the sources and the lanes were looked at is a matter of time: each kind of look is taken once.
  const looks = events.filter(({ event }) => event === "secret.use");
  record("secrets asked for", [...new Set(looks.map((event) => JSON.stringify(event)))].sort());
}

/**
 * Serve, and wait until the first look at the sources and the first sweep of the lanes are over. The next look
 * is about a minute later and the next sweep half a minute: what depends on neither is asked after this.
 */
const sweeps = new WeakMap();
export async function serve(session, done = () => true) {
  const { start, workspace } = session;
  sweeps.set(session, (sweeps.get(session) ?? 0) + 1);
  const prNumber = 90 + sweeps.get(session);
  write("last", workspace, String(prNumber));
  const daemon = await start();
  await daemon.call("hello", HELLO);
  const freed = (view) => lane(view, prNumber).state === "idle";
  await daemon.until("triggers.get", { bindingId: "fb-disabled", laneLimit: 3 }, freed);
  const read = ({ state, source }) => source.state === "failing" || !["enabled", "enrolling"].includes(state);
  await daemon.until("triggers.list", {}, ({ triggers }) => triggers.every(read) && done(triggers));
  return daemon;
}

export async function session(session) {
  const { cli, start, workspace } = session;
  const tokens = JSON.parse(readFileSync(join(workspace, "..", "tokens.json"), "utf8"));
  const as = (name) => ({ as: tokens[name] });
  // Each token holds the id that the audit names its caller by.
  session.record("the callers", tokens);

  // The first sweep finds a lane in each state. Then three runs that a trigger is said to have admitted.
  const first = await serve(session);
  await first.call("triggers.get", { bindingId: "fb-disabled" });
  const waiting = [];
  for (let i = 0; i < 3; i++) {
    const { runId } = await first.must("runs.start", { workflowId: "waits", vars: {} });
    const { result } = await first.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    waiting.push({ runId, requestId: result.inputs[0].id });
  }
  await first.must("runs.cancel", { runId: waiting[0].runId });
  await first.until("runs.get", { runId: waiting[0].runId }, ({ run }) => run.status === "cancelled");
  await first.must("inputs.answer", { requestId: waiting[1].requestId, optionId: "no" });
  await first.until("runs.get", { runId: waiting[1].runId }, ({ run }) => run.status === "failed");
  await first.stop();
  stored(session, "after the first sweeps");
  write("runs", workspace, JSON.stringify(Object.fromEntries(waiting.map(({ runId }, i) => [21 + i, runId]))));

  // Nothing changes by itself any more: every question, by everyone, and what the command line makes of it.
  const second = await serve(session);
  await reads(second);
  await runs(second);
  for (const name of Object.keys(tokens)) await few(second, as(name));
  await few(second, { as: false });
  const address = { ORRERY_DAEMON_URL: second.url.origin };
  for (const args of [[], ["--json"], ["fb-disabled"], ["fb-enabled", "--json"], ["fb-elsewhere"]])
    await cli(["triggers", "status", ...args], address);
  for (const name of ["reader", "client"])
    await cli(["triggers", "status"], { ...address, ORRERY_DAEMON_TOKEN: tokens[name] });
  await second.stop();

  await watched(session, tokens, waiting[2].runId);

  // The command line writes the bindings, and a daemon reads them again each time it is asked.
  const third = await serve(session);
  for (const args of [
    ["disable", "fb-enabled"],
    ["disable", "fb-suspended"],
    ["disable", "fb-enrolling"],
    ["enable", "fb-profile"],
    ["unenroll", "fb-enrolling"],
    ["unenroll", "fb-stale"],
    ["unenroll", "fb-none"],
    ["list"],
  ]) {
    await cli(["triggers", ...args]);
    const { result } = await third.call("triggers.list", { limit: 100 }, { quiet: true });
    // Whether the poller has forgotten a binding that is gone or stopped depends on when it looked.
    third.record(
      `the daemon after ${args.join(" ")}`,
      result.triggers.map(({ source: _, ...view }) => view),
    );
  }
  await third.stop();
  stored(session, "after the command line");

  // The digest of the execution profile is the command line's here, and the daemon must find the same.
  await cli(["triggers", "enroll", "--update", "fb-profile"]);
  await cli(["triggers", "enable", "fb-disabled"]);
  write("due", workspace);
  const fourth = await serve(session);
  await fourth.call("triggers.get", { bindingId: "fb-disabled" });
  await fourth.call("triggers.get", { bindingId: "fb-profile" });
  await cli(["triggers", "unenroll", "fb-disabled"]);
  await fourth.call("triggers.get", { bindingId: "fb-disabled" });
  await runs(fourth);
  await fourth.stop();
  stored(session, "at the end");

  // Daemons that have no triggers to read, for one reason or another.
  for (const [args, env] of [
    [["--read-only"]],
    [["--unauthenticated-loopback"]],
    [[], { ORRERY_EXPERIMENTAL: "" }],
    [["--unauthenticated-loopback"], { ORRERY_EXPERIMENTAL: "" }],
  ]) {
    const other = await start({ args, env });
    await few(other);
    if (args.length === 0) await few(other, as("reader-of-runs"));
    const socket = await other.socket("a socket");
    await socket.request(1, "subscribe", { methods: ["triggers.changed"] });
    await socket.request(2, "triggers.list", {});
    socket.drain("a socket subscribes");
    socket.close(1000);
    if (args.length === 0) await cli(["triggers", "status"], { ORRERY_DAEMON_URL: other.url.origin });
    await other.stop();
  }
  audited(session);
}

/** A change is told to who may read triggers and asked for it, by the ids alone. */
async function watched(session, tokens, runId) {
  const daemon = await serve(session);
  const watch = async (name, params, as) => {
    const headers = { headers: { authorization: `Bearer ${tokens[as] ?? daemon.token}` } };
    const socket = await daemon.socket(`${name} opens a socket`, headers);
    await socket.request(1, "subscribe", params);
    await socket.request(2, "triggers.get", { bindingId: "fb-suspended" });
    await socket.request(3, "triggers.setEnabled", {});
    socket.drain(`${name} subscribes`);
    return [name, socket];
  };
  const methods = ["triggers.changed"];
  const watching = [
    await watch("the owner", { methods }),
    await watch("who asks for everything", {}),
    await watch("who asks for something else", { methods: ["config.changed"] }),
    await watch("who asks for one run", { runId, methods }),
    await watch("who may read", { methods }, "reader"),
    await watch("who may read runs", { methods }, "client"),
  ];
  const [, owner] = watching[0];
  await owner.request(4, "subscribe", { methods: ["triggers.nothing"] });
  await owner.request(5, "subscribe", { methods, since: 0 });
  owner.drain("the owner subscribes to what there is not");
  // Features that a person saves for the next start: the look at the profile reads that file (#2626).
  const config = join(session.workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8");
  const features = async (step) => {
    const { methods } = await daemon.must("hello", HELLO, { quiet: true });
    const { agents, ...more } = await daemon.must("agents.list", {}, { quiet: true });
    session.record(`the features ${step}`, { methods, agents: agents.length, more: Object.keys(more).sort() });
  };
  await features("before another configuration is saved");
  writeFileSync(config, `${text}\nexperimental: { hooks: true, tailnet-hosts: true, agent-ui: true }\n`);
  // Enabled with work that is due under another profile: the next sweep suspends it again, and says so.
  await session.cli(["triggers", "enable", "fb-suspended"]);
  await owner.wait((message) => message.params?.bindingId === "fb-suspended", 45_000);
  await features("after the look at the profile");
  writeFileSync(config, text);
  // Time for a message that nobody should get.
  await new Promise((resolve) => setTimeout(resolve, 300));
  for (const [name, socket] of watching) {
    socket.drain(`${name} after the change`);
    socket.close(1000);
  }
  await daemon.call("triggers.get", { bindingId: "fb-suspended" });
  await daemon.stop();
}
