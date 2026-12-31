#!/usr/bin/env node
/**
 * A TypeScript and a Rust daemon take over each other's interrupted feedback work (feedback triggers,
 * #1852) on one store. For each kill point of packages/cli/test/feedback-failure-matrix-1852.test.ts, a
 * daemon of the first language is killed there and one of the other language goes on. What it settles at must
 * be what that test expects, both languages must read the same, and it must be, file by file, what two
 * TypeScript daemons leave.
 *
 *   node --import tsx rust/conformance/feedback-takeover.mjs                   every point, both ways
 *   node --import tsx rust/conformance/feedback-takeover.mjs after-push        some of them
 *   node --import tsx rust/conformance/feedback-takeover.mjs --first node      a TypeScript daemon dies
 *   node --import tsx rust/conformance/feedback-takeover.mjs --first node --second node    TypeScript alone
 *
 * `rounds` has no crash: the languages take turns, one review each. `--jobs <n>` plays that many at once
 * (2), `--orders` prints which objects have their keys in another order, and `--bin <path>` takes a built
 * test program of the Rust daemon instead of building it.
 */
import { execFileSync, spawn } from "node:child_process";
import { copyFileSync, mkdtempSync, renameSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual, parseArgs } from "node:util";
import { syncHead } from "@orrery/testing/bare-remote";
import { childBundle } from "@orrery/testing/child-bundle";
import { BRANCH, FEEDBACK_TOOLCHAIN, createFeedbackWorld } from "../../packages/cli/test/feedback-pipeline-fixture.ts";
import { compareRuns } from "./compare/transcript.mjs";
import { contents } from "./compare/workspace.mjs";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));
const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    first: { type: "string" },
    second: { type: "string" },
    jobs: { type: "string", default: "2" },
    orders: { type: "boolean", default: false },
    bin: { type: "string" },
  },
});
const HOUR = 3_600_000;
const DEADLINE = 120_000;

const published = { lane: { state: "idle" }, pushes: 1, comments: 1 };
const held = { lane: { state: "held", reason: "verify-provisional" }, pushes: 0, comments: 1 };

/** Where the first daemon dies and what the second must settle at, when verify runs on bound inputs. */
const pushPath = {
  "after-payload": published,
  "after-record": published,
  "after-checkpoint": published,
  "after-batch": published,
  "after-intent": published,
  "after-admission-material": published,
  "after-policy-reserved": published,
  "after-run-created": published,
  "after-admission": published,
  "after-candidate-commit": { lane: { state: "held", reason: "run-interrupted" }, pushes: 0, comments: 0 },
  "after-push-intent": published,
  "before-push": published,
  "after-push": published,
  "after-push-outcome": published,
  "after-comment-intent": {
    lane: { state: "publishing", reason: "effect-uncertain" },
    pushes: 1,
    comments: 0,
    effects: { push: "success", comment: "uncertain" },
  },
  "after-comment": published,
  "after-comment-outcome": published,
};

/** The same without bound inputs, when every push is held. */
const holdPath = {
  "after-push-intent": {
    lane: { state: "publishing", reason: "verify-provisional" },
    pushes: 0,
    comments: 0,
    effects: { push: "pending" },
  },
  "after-push-outcome": held,
  "after-comment": held,
  "after-comment-outcome": held,
};

function must(holds, what) {
  if (!holds) throw new Error(what);
}

const short = (value) => {
  const text = typeof value === "string" ? value : JSON.stringify(value);
  return text?.length > 1_000 ? `${text.slice(0, 1_000)}…` : text;
};

function same(actual, expected, what) {
  if (isDeepStrictEqual(actual, expected)) return;
  throw new Error(`${what}\n  found    ${short(actual)}\n  expected ${short(expected)}`);
}

/** That `actual` has the fields of `expected`. */
const has = (actual, expected, what) =>
  same(Object.fromEntries(Object.keys(expected).map((name) => [name, actual?.[name]])), expected, what);

const running = new Set();
const work = mkdtempSync(join(tmpdir(), "orrery-feedback-takeover-"));
process.once("exit", () => rmSync(work, { recursive: true, force: true }));
// Three directories above the bundled daemon, where it looks for its version (packages/cli/src/version.ts).
copyFileSync(join(ROOT, "package.json"), join(work, "package.json"));
process.env.ORRERY_TEST_BUNDLE_DIR = join(work, "bundles/node");
process.env.ORRERY_EXPERIMENTAL = "feedback-triggers";

/** The test program of the Rust daemon, whose hidden test is the daemon to order about. */
function testProgram() {
  const args = ["test", "-p", "orrery-daemon", "--test", "feedback", "--no-run", "--message-format", "json"];
  const said = execFileSync("cargo", args, {
    cwd: join(ROOT, "rust"),
    encoding: "utf8",
    maxBuffer: 1 << 28,
    stdio: ["ignore", "pipe", "inherit"],
  });
  const built = said.split("\n").filter((line) => line.startsWith("{"));
  const program = built.map((line) => JSON.parse(line)).find((one) => one.executable && one.target.name === "feedback");
  must(program, "cargo named no test program");
  return program.executable;
}

function command(language) {
  if (language === "rust")
    return [(flags.bin ??= testProgram()), ["--exact", "child::daemon", "--nocapture", "--test-threads=1"]];
  const child = join(ROOT, "rust/conformance/feedback-takeover/daemon.mjs");
  return [process.execPath, [childBundle("feedback-takeover", { entries: { daemon: child } }).daemon]];
}

/**
 * Run one daemon of `language` over the world, to its end or to the point where it dies: what it read, or
 * nothing if it was killed. The world's GitHub answers it from this process.
 */
async function daemon(language, world, orders) {
  const child = spawn(...command(language), {
    cwd: ROOT,
    env: {
      ...process.env,
      ORRERY_TEST_FEEDBACK_DAEMON: JSON.stringify({
        ...{ root: world.root, skewMs: 0, point: null, bound: false, cycles: 1, close: true, reads: true },
        toolchain: [FEEDBACK_TOOLCHAIN],
        ...orders,
      }),
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  running.add(child);
  let [out, errors] = ["", ""];
  child.stdout.setEncoding("utf8").on("data", (text) => (out += text));
  child.stderr.setEncoding("utf8").on("data", (text) => (errors += text));
  const late = setTimeout(() => child.kill("SIGTERM"), DEADLINE);
  const [code, signal] = await new Promise((done, failed) => {
    child.once("error", failed);
    child.once("close", (...ended) => done(ended));
  });
  clearTimeout(late);
  running.delete(child);
  if (signal === "SIGKILL") return undefined;
  const said = (what) => out.split("\n").find((line) => line.startsWith(`@@${what} `));
  must(code === 0 && said("done"), `the ${language} daemon ended with ${code ?? signal}\n${out}\n${errors}`);
  return orders.reads === false ? {} : JSON.parse(said("reads").slice("@@reads ".length));
}

const git = (world, dir, ...args) =>
  execFileSync("git", args, { cwd: dir, env: world.remote.env, encoding: "utf8" }).trim();
/** Every commit the remote's branch was ever moved to, oldest first. */
const branchLog = (world) =>
  git(world, world.remote.dir, "reflog", "show", "--format=%H", `refs/heads/${BRANCH}`).split("\n").reverse();
const comments = (world) => world.github.issueComments(world.repositoryId, world.prNumber);
/** The effect ids of the tagged comments on the pull request, one entry per comment. */
const commentEffects = (world) =>
  comments(world).flatMap(({ body }) => /<!-- orrery-effect v1 (\S+) [0-9a-f]{64} -->$/.exec(body)?.[1] ?? []);

function review(world, state, body, more = {}) {
  const { repositoryId, prNumber, reviewerId: userId } = world;
  world.github.submitReview(repositoryId, prNumber, { userId, state, ...(body && { body }), ...more });
}

/** What always holds, after any crash and takeover. */
function invariants(world, { batches, lanes, events, states }) {
  const kept = new Set([
    ...batches.flatMap((batch) => batch.events.map((event) => event.eventId)),
    ...lanes.flatMap((lane) => lane.pending),
  ]);
  const accepted = events.map(({ event }) => event).filter((event) => event.state === "accepted");
  same(
    accepted.filter((event) => !kept.has(event.eventId)),
    [],
    "no accepted event is lost",
  );
  const ran = states.map((state) => state.run.vars.batchId);
  same(new Set(ran).size, ran.length, "no batch has a second run");
  const pushed = branchLog(world).slice(1);
  same(new Set(pushed).size, pushed.length, "no commit is pushed twice");
  must(pushed.length <= batches.length, "at most one push for each batch");
  const said = commentEffects(world);
  same(new Set(said).size, said.length, "no effect has a second comment");
  return { pushes: pushed.length, comments: said.length };
}

function settled(world, reads, expected) {
  const { pushes, comments } = invariants(world, reads);
  has(reads.lane, expected.lane, "the lane");
  if (!expected.lane.reason) same(reads.lane.reason, undefined, "the lane has no reason");
  same({ pushes, comments }, { pushes: expected.pushes, comments: expected.comments }, "what was published");
  same([reads.batches.length, reads.runs.length], [1, 1], "one batch and one run");
  if (expected.effects)
    same(
      Object.fromEntries(reads.effects.map(({ intent, state }) => [intent.kind, state])),
      expected.effects,
      "the effects in the outbox",
    );
  if (expected.lane.state === "publishing") {
    same(reads.publishing.length, 1, "one lane is publishing");
    has(reads.publishing[0], { prNumber: world.prNumber, ...expected.lane }, "the lane as `serve` answers it");
    must(
      reads.changes.some((change) => change.kind === "lane" && change.prNumber === world.prNumber),
      "a change says so",
    );
  } else same(reads.publishing, [], "no lane is publishing");
  same(reads.failedExecutions, [], "every execution was attached");
}

/** What a daemon read, without what only the process itself knows: its poller's health, what it announced. */
function lasting({ changes: _, failedExecutions: __, trigger: { source: ___, ...trigger }, ...reads }) {
  return { ...reads, trigger };
}

/** A daemon of the first language dies at `point`, and one of the second goes on. */
async function crashed(world, [first, second], point, bound, expected) {
  await daemon(first, world, { fence: 1, reads: false });
  review(world, "CHANGES_REQUESTED", "Please mark what you addressed.");
  const died = await daemon(first, world, { fence: 2, skewMs: HOUR, bound, point, cycles: 3 });
  same(died, undefined, `it is killed at ${point}`);
  const reads = await daemon(second, world, { fence: 3, skewMs: 4 * HOUR, bound, cycles: 4 });
  settled(world, reads, expected);
  return reads;
}

/** Nobody dies: the first language has a round, the second has one, and the first reads the approval. */
async function rounds(world, [first, second]) {
  const { github, remote, repositoryId, prNumber } = world;
  await daemon(first, world, { fence: 1, reads: false });
  const round = async (language, fence, cycles, expected) => {
    const reads = await daemon(language, world, { fence, skewMs: fence * HOUR, bound: true, cycles });
    has(reads.lane, { state: "idle", rounds: expected.rounds, pending: [] }, `the lane that ${language} left`);
    same(reads.runs.length, expected.runs, "the runs");
    same(invariants(world, reads), { pushes: expected.runs, comments: expected.runs }, "what was published");
    same(reads.failedExecutions, [], "every execution was attached");
    await syncHead(github, remote, repositoryId, prNumber);
    return reads;
  };
  const inline = { comments: [{ path: "src.txt", line: 1, body: "Here." }] };
  review(world, "CHANGES_REQUESTED", "Please mark what you addressed.", inline);
  await round(first, 2, 2, { runs: 1, rounds: 1 });
  review(world, "COMMENTED", "One more.");
  await round(second, 3, 2, { runs: 2, rounds: 2 });
  review(world, "APPROVED");
  return round(first, 4, 2, { runs: 2, rounds: 0 });
}

const cases = [
  ...Object.entries(pushPath).map(([point, expected]) => ({
    ...{ name: point, point },
    play: (world, pair) => crashed(world, pair, point, true, expected),
  })),
  ...Object.entries(holdPath).map(([point, expected]) => ({
    ...{ name: `${point} (held)`, point },
    play: (world, pair) => crashed(world, pair, point, false, expected),
  })),
  { name: "rounds", point: "rounds", play: rounds },
];

/**
 * The lines of a file, `contents`' way, as JSON where the file is JSON, and that it is written as JavaScript
 * writes it. How the numbers and strings of both languages look is then the same, whoever wrote them last.
 */
function document(file, lines) {
  const isText = (line) => typeof line === "string" && line !== "";
  if (!/\.jsonl?$/.test(file) || !lines.some(isText)) return lines;
  const text = lines.map((line) => (typeof line === "string" ? line : JSON.stringify(line))).join("\n");
  must(file.endsWith(".json"), `${file} has a line that JavaScript would write otherwise:\n${lines.find(isText)}`);
  const value = JSON.parse(text);
  for (const indent of [0, 2])
    for (const end of ["", "\n"])
      if (JSON.stringify(value, undefined, indent) + end === text) return { indent, end, value };
  throw new Error(`${file} is not written as JavaScript writes JSON:\n${text}`);
}

/** Whose keys are data, not the fields of a type: those with a name that no field has, and these. */
const MAPS = /\.(vars|data|inputs|steps|artifacts|humanInputs|cursors|counts|context|env|meta|details|secrets)$/;
const isMap = ({ path, left }) => MAPS.test(path) || left.split(" ").some((key) => !/^[a-z][A-Za-z0-9]*$/.test(key));

/**
 * What was read with the runs in the order they began, since a store lists them by their random ids. The
 * snapshots have such names too, and are among the files.
 */
function inOrder({ generations: _, ...reads }) {
  const order = [...reads.runs.keys()].sort((a, b) => (reads.runs[a].createdAt < reads.runs[b].createdAt ? -1 : 1));
  const lists = ["runs", "states", "logs", "inputs"].map((name) => [name, order.map((i) => reads[name][i])]);
  return { ...reads, ...Object.fromEntries(lists) };
}

/** Everything the daemons left, in the store, in git and on GitHub, for a comparison with another world. */
function leftovers(world, reads) {
  const { configDir, repo, remote } = world;
  // The names by which `contents` knows the files of a store, and by which it does not know them for secrets.
  renameSync(join(configDir, "store"), join(configDir, ".orrery"));
  renameSync(join(configDir, "auth"), join(configDir, "authority"));
  const files = contents(configDir).map(({ step, value }) => {
    // Random bytes.
    if (step.endsWith("/feedback-effect-key")) return { step, value: { mode: value.mode } };
    if (value.sealed)
      return {
        step,
        value: { ...value, sealed: { ...value.sealed, ciphertext: document(step, value.sealed.ciphertext) } },
      };
    return { step, value: value.lines ? { ...value, lines: document(step, value.lines) } : value };
  });
  const commits = branchLog(world).slice(1);
  const read = inOrder(reads);
  const byRun = (ref) => read.runs.reduce((text, { id }, i) => text.replace(id, `<run ${i}>`), ref);
  const refs = git(world, repo, "for-each-ref", "--format=%(refname) %(objectname)").split("\n");
  const left = {
    transcript: [
      { step: "what is read", value: read },
      { step: "the comments", value: comments(world).map(({ body }) => body.split("\n")) },
      {
        step: "the commits",
        value: commits.map((id) =>
          git(world, remote.dir, "show", "-s", "--format=%an%n%ae%n%cn%n%ce%n%T%n%B", id).split("\n"),
        ),
      },
      { step: "the refs", value: refs.map(byRun).sort() },
    ],
    files,
  };
  // Names that are new in each world and have no form of their own.
  const scratch = [];
  const text = JSON.stringify(left)
    .replaceAll(world.root, "<world>")
    .replaceAll(dirname(remote.dir), "<remote>")
    .replaceAll(/\bsession-[0-9a-z]+/g, "session")
    .replaceAll(/(\.store-writers\/)\d+\./g, "$1<pid>.")
    // The fixture's TypeScript daemon gives itself no name, as `serve` does and the Rust one always.
    .replaceAll(/\borc_[0-9A-Z]{26}\b|\borrery-serve@[^":]+:\d+/g, "<daemon>")
    // What a killed publication leaves of its scratch repository.
    .replaceAll(/(?<=\/feedback-scratch\/)git-[0-9A-Za-z]{6}\b/g, (name) => {
      if (!scratch.includes(name)) scratch.push(name);
      return `git-<${scratch.indexOf(name)}>`;
    });
  return JSON.parse(text);
}

const other = (language) => (language === "node" ? "rust" : "node");

/** One world from its beginning to its end. */
async function play({ play }, pair) {
  const since = Date.now() - 1_000;
  const world = await createFeedbackWorld();
  try {
    const reads = await play(world, pair);
    // The languages of the pair took turns; whoever did not have the last one reads what is left.
    const reader = pair[0] === pair[1] ? pair[0] : other(play === rounds ? pair[0] : pair[1]);
    const again = await daemon(reader, world, { fence: 9, skewMs: 9 * HOUR, cycles: 0 });
    // A daemon begins with a snapshot of its own configuration.
    again.generations = again.generations.filter(({ id }) => reads.generations.some((known) => known.id === id));
    const [found, expected] = [lasting(again), lasting(reads)];
    same(Object.keys(found).sort(), Object.keys(expected).sort(), `${reader} reads as much as the last daemon`);
    for (const name of Object.keys(expected))
      same(found[name], expected[name], `${reader} reads the ${name} that the last daemon read`);
    const left = leftovers(world, lasting(reads));
    await world.close();
    return { since, until: Date.now() + 1_000, ...left };
  } catch (error) {
    await world.github.close();
    throw new Error(`${error.message}\n  the world: ${world.root}\n  its remote: ${world.remote.dir}`, {
      cause: error,
    });
  }
}

for (const signal of ["SIGINT", "SIGTERM"])
  process.once(signal, () => {
    for (const child of running) child.kill("SIGKILL");
    process.exit(1);
  });

const languages = ["node", "rust"];
for (const language of [flags.first, flags.second])
  must(language === undefined || languages.includes(language), `no language "${language}"; there are ${languages}`);
const pairs = languages
  .filter((language) => language === (flags.first ?? language))
  .map((first) => [first, flags.second ?? other(first)]);
const names = new Set(cases.map(({ point }) => point));
for (const name of positionals) must(names.has(name), `no point "${name}"; there are ${[...names].join(", ")}`);
const chosen = cases.filter(({ point }) => positionals.length === 0 || positionals.includes(point));
if (pairs.flat().includes("rust")) command("rust");

let failed = 0;
const orders = new Map();
async function check(kase) {
  let twin;
  for (const pair of [undefined, ...pairs]) {
    const title = `${kase.name}: ${pair ? pair.join(", then ") : "node twice, to compare with"}`;
    const started = Date.now();
    try {
      const left = await play(kase, pair ?? ["node", "node"]);
      if (!pair) {
        twin = left;
        continue;
      }
      const { differences, reordered } = compareRuns(twin, left, new Set());
      for (const one of reordered) {
        if (isMap(one)) differences.push({ ...one, path: `${one.path}, the order of its entries` });
        else orders.set(`${one.left}\n${one.right}`, one);
      }
      const shown = differences
        .slice(0, 10)
        .map((one) => `${one.path}\n    alone    ${short(one.left)}\n    together ${short(one.right)}`);
      must(
        shown.length === 0,
        `${differences.length} differences from two TypeScript daemons\n  ${shown.join("\n  ")}`,
      );
      console.log(`ok     ${title} (${Date.now() - started} ms)`);
    } catch (error) {
      failed++;
      console.log(`FAILED ${title}: ${error.message}`);
      if (!pair) return;
    }
  }
}

const open = [...chosen];
await Promise.all(
  Array.from({ length: Number(flags.jobs) }, async () => {
    for (let kase; (kase = open.shift());) await check(kase);
  }),
);
if (orders.size > 0) console.log(`${orders.size} types have their fields in another order, as rust/PORTING.md allows`);
if (flags.orders)
  for (const { path, left, right } of orders.values()) console.log(`  ${path}\n    ${left}\n    ${right}`);
process.exitCode = failed > 0 ? 1 : 0;
