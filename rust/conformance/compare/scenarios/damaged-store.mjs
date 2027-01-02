/**
 * One file of every kind in the store, damaged as a power cut or a bad disk leaves it: empty, half of it, zeros
 * at its end, gone, or not what it was. After each a daemon starts, is read, and goes on with what was open.
 *
 * Each kind gets one damage, by its place in the list; `DAMAGE_SEED=1` to `4` play the others, and `DAMAGE_ONLY`
 * plays the kinds with that in their name alone.
 */
import {
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  truncateSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, relative } from "node:path";
import { holdLog, rests } from "../stores.mjs";
import { copy } from "../workspace.mjs";
import { prepare as prepareWork } from "./work.mjs";

export const about = "a store with one damaged file of each kind, read and gone on with";
export const prepare = prepareWork;

/**
 * A place in a database's log that is the same for both daemons: half through the commits, in the next one's first
 * page. Half of its length is not, because how many pages a commit writes depends on ids that are made up.
 */
function inACommit(file) {
  const log = readFileSync(file);
  const [head, frame] = [32, 24 + log.readUInt32BE(8)];
  const ends = [head];
  for (let at = head; at + frame <= log.length; at += frame) {
    // What is behind the last commit since the log began anew has other salts.
    if (!log.subarray(at + 8, at + 16).equals(log.subarray(16, 24))) break;
    if (log.readUInt32BE(at + 4) > 0) ends.push(at + frame);
  }
  return ends[ends.length >> 1] + (frame >> 1);
}

/**
 * Zeros in a database, from within the type of the event that ended the run. Which table's page is the last of the
 * file is a matter of what was written first of the things that go on side by side.
 */
function zerosAtTheEndOf(run, file) {
  const bytes = readFileSync(file);
  const said = '"type":"run.completed"';
  for (let at = bytes.indexOf(said); at !== -1; at = bytes.indexOf(said, at + 1))
    if (bytes.subarray(Math.max(0, at - 300), at + 300).includes(run)) bytes.fill(0, at + 12, at + 52);
  writeFileSync(file, bytes);
}

const DAMAGES = {
  "is empty": (file) => truncateSync(file),
  "ends in its middle": (file) =>
    truncateSync(file, file.endsWith("-wal") ? inACommit(file) : statSync(file).size >> 1),
  "ends in zeros": (file, ended) => {
    if (file.endsWith(".sqlite")) return zerosAtTheEndOf(ended, file);
    const bytes = readFileSync(file);
    writeFileSync(file, bytes.fill(0, Math.max(0, bytes.length - 40)));
  },
  "is gone": (file) => rmSync(file),
  "says something else": (file) => writeFileSync(file, '{"version":1,"nothing":true}\n'),
};
/** What a file is, without the parts of its name that are made up. */
const kindOf = (name) =>
  name
    .replaceAll(/[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}/g, "<id>")
    .replaceAll(/[0-9a-f]{64}/g, "<hash>")
    .replaceAll(/_[0-9A-HJKMNP-TV-Z]{26}/g, "_<id>")
    .replaceAll(/%3Arun_/g, " run_")
    .replaceAll(/entry-\d+/g, "entry");
/** What agents wrote, what a sweep keeps for itself, and what only the workspace's own programs read. */
const LEFT_OUT = /^\.orrery\/(work|program|compare|\.store-writers)\/|cursor\.json$|\.lock\/|\.gitignore$/;

/**
 * What a daemon said, without what may differ: where in a file its JSON breaks (the fields of a document can
 * have another order), the port of one start among so many, and how often it met the same broken line, which
 * is how often a client asked. The run `open` and one that was started anew go on side by side, so what is
 * said of the steps of `open` comes first.
 */
function plain(value, open) {
  const text = JSON.stringify(value)
    .replaceAll(/ at position \d+( \(line \d+ column \d+\))?/g, "")
    .replaceAll(/\b(127\.0\.0\.1):\d+/g, "$1");
  const said = JSON.parse(text);
  if (said?.stderr)
    said.stderr = said.stderr.filter(
      (line, index, all) =>
        !line.fields?.file || all.findIndex(({ fields }) => fields?.file === line.fields.file) === index,
    );
  if (said?.stderr) {
    const isStep = ({ fields }) => Boolean(fields?.runId && fields.node);
    const steps = said.stderr.filter(isStep).sort((a, b) => (b.fields.runId === open) - (a.fields.runId === open));
    said.stderr = said.stderr.map((line) => (isStep(line) ? steps.shift() : line));
  }
  return said;
}

const over = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);
const still = ({ run }) => over({ run }) || ["waiting", "blocked"].includes(run.status);

/**
 * What a client reads of a run that has ended or waits. Its state says so a moment before the last line of its log is
 * written, so that line is waited for first. A damaged log may never have it, or not be readable.
 */
async function standing({ call, until }, runId) {
  const quiet = { quiet: true };
  for (const end = Date.now() + 3_000; Date.now() < end; await new Promise((next) => setTimeout(next, 100))) {
    const { ok, result } = await call("runs.get", { runId }, quiet);
    if (!ok) break;
    if (!still(result)) continue;
    const log = await call("runs.events", { runId }, quiet);
    if (!log.ok || rests(log.result.events)) break;
  }
  await until("runs.get", { runId }, still, 8_000);
}

export async function session({ start, record, transcript, workspace }) {
  const topic = (slug) => ({ topic: { slug, title: `the ${slug} one` } });
  const request = (slug) => ({
    title: `Compare ${slug}`,
    body: `The ${slug} run.`,
    workflowId: "compare",
    vars: topic(slug),
    idempotencyKey: `damaged-${slug}`,
  });
  const waiting = async (daemon, runId) =>
    (await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result.inputs[0];

  let daemon = await start();
  const { runId: ended } = await daemon.must("requests.submit", request("accepted"));
  await daemon.must("inputs.answer", { requestId: (await waiting(daemon, ended)).id, optionId: "approve" });
  await daemon.until("runs.get", { runId: ended }, over);
  const letGo = await holdLog(workspace);
  const { runId: open } = await daemon.must("requests.submit", request("open"));
  const question = await waiting(daemon, open);
  const planId = (await daemon.must("plans.list", {})).plans[0].id;
  await daemon.stop("SIGKILL");

  const parts = [".orrery", "auth"];
  const kept = join(dirname(workspace), "undamaged");
  mkdirSync(kept);
  const copyAll = (from, to) => parts.forEach((part) => copy(join(from, part), join(to, part)));
  copyAll(workspace, kept);
  // Every few seconds a sweep takes this lock for a moment, and the kill may have caught it there. The next daemon
  // clears it, but the last damage of all lets none start, and then the lock would be in what this leaves.
  rmSync(join(kept, ".orrery/admission-retries/catalog.lock"), { recursive: true, force: true });
  letGo();

  // Names that are made up come in no common order, so the newest file of a kind stands for it.
  const newest = new Map();
  for (const part of parts)
    for (const entry of readdirSync(join(kept, part), { recursive: true, withFileTypes: true })) {
      if (!entry.isFile()) continue;
      const file = join(entry.parentPath, entry.name);
      const name = relative(kept, file).replaceAll("\\", "/");
      const at = statSync(file, { bigint: true }).mtimeNs;
      if (LEFT_OUT.test(name) || newest.get(kindOf(name))?.at > at) continue;
      newest.set(kindOf(name), { name, at });
    }
  const seed = Number(process.env.DAMAGE_SEED ?? 0);
  const names = Object.keys(DAMAGES);

  for (const [index, [kind, { name }]] of [...newest].sort(([a], [b]) => (a < b ? -1 : 1)).entries()) {
    if (!kind.includes(process.env.DAMAGE_ONLY ?? "")) continue;
    const damage = names[(index + seed) % names.length];
    copyAll(kept, workspace);
    const file = join(workspace, name);
    DAMAGES[damage](file, ended);
    const after = existsSync(file) ? readFileSync(file) : undefined;
    record("damaged", `${kind} ${damage}`);
    try {
      daemon = await start();
    } catch (error) {
      // The logs are read beside the rest of a start: whether that got so far is a matter of speed.
      const said = error.message.replace(/^the \w+ daemon/, "the daemon").split("\n");
      record(
        `${kind} ${damage}: no start`,
        said.filter((line) => !line.includes("jsonl log: skipping")),
      );
      continue;
    }
    const { call } = daemon;
    await call("runs.list", {});
    for (const runId of [ended, open])
      for (const method of ["runs.get", "runs.events", "runs.recovery", "inputs.list", "artifacts.list"])
        await call(method, { runId });
    await call("requests.admissions", {});
    await call("workflows.get", { id: "compare" });
    for (const method of [
      "plan.get",
      "items.list",
      "risks.list",
      "decisions.list",
      "dependencies.list",
      "journal.list",
    ])
      await call(method, { planId });
    await call("claims.list", {});
    await call("search", { query: "accepted", runId: ended });
    // The same requests once more: they are known, unless what knew them is damaged.
    const submitted = [
      await call("requests.submit", request("accepted")),
      await call("requests.submit", request("open")),
    ];
    await call("inputs.answer", { requestId: question.id, optionId: "approve" });
    await call("runs.resume", { runId: open });
    await standing(daemon, open);
    await call("runs.events", { runId: open });
    // A request that was not known any more has another run, which has to rest before the daemon ends.
    for (const { result } of submitted)
      if (result?.runId && ![ended, open].includes(result.runId)) await standing(daemon, result.runId);
    await daemon.stop();
    const left = existsSync(file) ? readFileSync(file) : undefined;
    record("the damaged file", left && after ? (left.equals(after) ? "as it was" : "changed") : `there: ${!!left}`);
  }
  rmSync(kept, { recursive: true });
  for (const entry of transcript) entry.value = plain(entry.value, open);
}
