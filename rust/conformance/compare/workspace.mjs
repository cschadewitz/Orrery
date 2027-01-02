/** The store both daemons are given: the demo's, written by the TypeScript command line. */
import { execFileSync } from "node:child_process";
import { X509Certificate, createDecipheriv, createHash, createPrivateKey } from "node:crypto";
import {
  cpSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { basename, dirname, join } from "node:path";
import { USAGE_LEDGER_EVENT_TYPES } from "../../../packages/core/dist/index.js";
import { matchesRange } from "../../../packages/store/dist/event-store.js";
import { fileURLToPath } from "node:url";
import { inCopy, logsOf } from "./stores.mjs";

const CLI = fileURLToPath(new URL("../../../packages/cli/dist/main.js", import.meta.url));

/** What a person's home is for a program, by each name that a system has for it. */
export const homeEnv = (home) => ({
  HOME: home,
  ...(process.platform === "win32" && {
    USERPROFILE: home,
    APPDATA: join(home, "AppData/Roaming"),
    LOCALAPPDATA: join(home, "AppData/Local"),
  }),
});

/** Put a copy of the folder `from` at `to`, with its modes and times, in place of what is there. */
export const copy = (from, to) => {
  // Windows refuses while anything, a virus scanner too, still has a file open.
  rmSync(to, { recursive: true, force: true, maxRetries: 10 });
  // `cpSync` gives directories the default mode, and a daemon refuses a private one that is open.
  if (process.platform === "win32")
    cpSync(from, to, { recursive: true, preserveTimestamps: true, verbatimSymlinks: true });
  else execFileSync("cp", ["-a", from, to]);
};

/** Two comparisons in one directory would each give the other's daemons a store they did not start with. */
function only(dir) {
  mkdirSync(dir, { recursive: true });
  const mark = join(dir, "in-use");
  const other = existsSync(mark) ? Number(readFileSync(mark, "utf8")) : 0;
  try {
    if (other > 0) process.kill(other, 0);
  } catch {
    rmSync(mark, { force: true }); // It ended without tidying up.
  }
  if (existsSync(mark))
    throw new Error(`${dir} is in use by process ${other}: give each comparison a --dir of its own`);
  writeFileSync(mark, String(process.pid));
  process.once("exit", () => rmSync(mark, { force: true }));
}

/**
 * Where one comparison works: `at` holds the `workspace` and the `home` a daemon is given, `kept` the
 * copy both start from. The demo is made at the very path it is used at, because its configuration and
 * events hold that path, and its keys are in that home. With `sqlite` its store is a converted one.
 */
export function demoStore(dir, { sqlite = false } = {}) {
  only(dir);
  const [at, kept] = [join(dir, "at"), join(dir, sqlite ? "kept-sqlite" : "kept")];
  const [workspace, home] = [join(at, "workspace"), join(at, "home")];
  if (!existsSync(kept)) {
    rmSync(at, { recursive: true, force: true });
    mkdirSync(home, { recursive: true });
    const cli = (args, stdio = ["ignore", "ignore", "inherit"]) =>
      execFileSync(process.execPath, [CLI, ...args], {
        cwd: dir,
        env: { PATH: process.env.PATH, LANG: "C.UTF-8", ...homeEnv(home) },
        stdio,
      });
    cli(["demo", "--dir", workspace, "--quiet"]);
    if (sqlite) {
      const [config, store] = [join(workspace, "orrery.config.yaml"), join(workspace, ".orrery")];
      const before = readFileSync(config);
      cli(["--config", config, "store", "sqlite", "convert"]);
      // In the place of the old one, so that a scenario finds the store where it always is.
      rmSync(store, { recursive: true });
      renameSync(`${store}-sqlite`, store);
      writeFileSync(config, before);
    }
    copy(at, kept);
  }
  // What was in the store before, so that a comparison can tell the files a daemon added.
  const files = [...contents(join(kept, "workspace")), ...contents(join(kept, "home"), "home")];
  const before = new Set(files.map(({ step }) => step));
  return { workspace, home, before, restore: () => copy(kept, at) };
}

/** Files whose content is a secret or a matter of the moment: only that they exist is compared. */
const OPAQUE = [
  // How far a sweep that keeps going round had come.
  /(^|\/)\.orrery\/admission-retries\/cursor\.json$/,
  /^auth\//,
  /\/auth\/local-client\.token$/,
  /\/\.execution-key(\.sqlite)?$/,
  /\.lock\//,
  /(^|\/)\.orrery\/\.store-writers\//,
  /\.sqlite(-wal|-shm)?$/,
  // A git repository: its index and its log say when each file was written.
  /(^|\/)[^/]*\.git\//,
];

/** The key files of a directory of encrypted records, the newer first (packages/store/src/protected-file.ts). */
const KEYS = [".execution-key.sqlite", ".execution-key"];

/** What an encrypted record says, since its bytes differ each time it is written; a damaged one as it is. */
function decrypted(path, text) {
  try {
    return opened(path, text);
  } catch {
    return { damaged: text };
  }
}

function opened(path, text) {
  const dir = dirname(path);
  const key = KEYS.map((name) => join(dir, name)).find((name) => existsSync(name));
  const record = JSON.parse(text);
  const decipher = createDecipheriv("aes-256-gcm", readFileSync(key), Buffer.from(record.nonce, "base64"));
  decipher.setAAD(Buffer.from(`orca:protected-execution:v1:${basename(dir)}:${basename(path)}`));
  decipher.setAuthTag(Buffer.from(record.tag, "base64"));
  const plain = Buffer.concat([decipher.update(Buffer.from(record.ciphertext, "base64")), decipher.final()]);
  return { ...record, nonce: "", tag: "", ciphertext: lines(plain.toString("utf8")) };
}

/**
 * A run's hook journal, one list for each delivery. Deliveries run at the same time, so how their
 * lines mix is a matter of speed; the order within each, and that the lines are numbered, is not.
 */
const HOOK_JOURNAL = /^\.orrery\/hook-journal\/[^/]+\.jsonl$/;
function byDelivery(lines, logOf) {
  const place = steadyPlace(logOf(lines.find(({ runId }) => runId)?.runId));
  const [records, rest] = [lines.filter((line) => line.deliveryId), lines.filter((line) => !line.deliveryId)];
  const first = records[0]?.seq;
  const deliveries = new Map();
  for (const { seq: _, ...record } of records) {
    // Where the note of what an agent was allowed falls in the run's log: see `withNotesApart`.
    if (record.event === "permission.decided") record.cursor.seq = 0;
    else if (record.cursor?.source === "run") record.cursor.seq = place(record.cursor.seq);
    deliveries.set(record.deliveryId, [...(deliveries.get(record.deliveryId) ?? []), record]);
  }
  return {
    numbered: records.every(({ seq }, index) => seq === first + index),
    first,
    deliveries: [...deliveries.values()],
    rest,
  };
}

/**
 * What was sent over the web or to a tool server for a run's hooks, one list for each attempt, mixed as its journal is. Each hook
 * is told of one event after the other, but does not wait for the other hooks.
 */
const HOOK_EFFECTS = /^\.orrery\/hook-(mcp-)?effects\/[^/]+\.jsonl$/;
function byEffect(lines) {
  const records = lines.filter(({ key }) => key);
  const effects = new Map();
  for (const { seq: _, streamSeq: __, key, ...record } of records) {
    const id = key.slice(key.indexOf(":") + 1);
    // How long a tool, a step or a run took is in what is sent at its end, and the agent of a step that starts
    // or waits if its session is open by the time that the daemon tells of it.
    if (/\.finished$|^tool\.post$|^step\.(started|waiting)$/.test(record.body.intent?.event))
      record.body.intent.bodyBytes = 0;
    effects.set(id, [...(effects.get(id) ?? []), { key, ...record }]);
  }
  return {
    numbered: records.every(({ seq, streamSeq }, index) => seq === index && streamSeq === index),
    effects: [...effects.values()].sort(([{ body: a }], [{ body: b }]) => {
      const [one, other] = [a.intent?.hookRef ?? "", b.intent?.hookRef ?? ""];
      return one < other ? -1 : one > other ? 1 : 0;
    }),
    rest: lines.filter(({ key }) => !key),
  };
}

/**
 * A run's log, with the notes of what an agent was allowed apart: the daemon writes such a note without
 * making the agent wait for it, so where it falls among the run's other events, and which of two comes
 * first, is a matter of speed. So is where the files it opens for its agent fall, but these have an order.
 */
const RUN_LOG = /^\.orrery\/runs\/[^/]+\.jsonl$/;
/** And of what the hooks said that were asked first: they, too, are asked beside the agent's updates. */
const isNote = ({ type, payload }) =>
  type === "agent.permission" || (type === "hook.ran" && /^(tool\.pre|permission\.request)$/.test(payload.event));
const isFile = ({ type }) => type?.startsWith("agent.fs.");
const isApart = (line) => isNote(line) || isFile(line);
const DRAWN = /[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}/;
function withNotesApart(lines) {
  if (!lines.some(isApart)) return { lines };
  const events = lines.filter((line) => line.type);
  // The id of a command step's call is drawn: it says nothing of an order.
  const key = ({ payload: { event, hookRef, toolCallId, title, decision } }) =>
    JSON.stringify([event, hookRef, toolCallId?.replace(DRAWN, "*"), title, decision]);
  const byCall = (a, b) => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0);
  const plain = ({ seq: _, ...event }) => event;
  return {
    numbered: events.every(({ seq }, index) => seq === events[0].seq + index),
    first: events[0].seq,
    notes: events.filter(isNote).sort(byCall).map(plain),
    files: events.filter(isFile).map(plain),
    lines: lines.filter((line) => !isApart(line)).map((line) => (line.type ? plain(line) : line)),
  };
}

/**
 * What to know an event by whose number a file beside the run's log holds. It is that number, but where an
 * agent is allowed or asks something (`withNotesApart`, `withQuestionsLast`) the count of the events before
 * it that have one possible place.
 */
function steadyPlace(log) {
  const events = log.filter(({ type }) => type);
  if (!events.some((event) => isNote(event) || asksLive(event))) return (seq) => seq;
  const steady = events.filter((event) => !isNote(event) && event.type !== "agent.update");
  return (number) => steady.filter(({ seq }) => seq < number).length;
}

/** Whether an event is the call that `question` is about. */
const isCallOf = (question, { type, payload }) =>
  type === "agent.update" &&
  payload.update?.kind === "tool_call" &&
  payload.stepRunId === question.stepRunId &&
  payload.update.toolCallId === question.context?.toolCall?.toolCallId;
const asksLive = ({ type, payload }) => type === "human.requested" && payload?.liveDecision;
/**
 * A run's log, with each live question after what the agent said before it. An agent's updates and its
 * requests reach the log on two ways, so which comes first is a matter of speed. The question waits for
 * its answer, and the agent says nothing new before that. An answer at once can still be written down before
 * the call that the question is about, and before whatever the agent said ahead of that call.
 */
function withQuestionsLast(lines) {
  if (!lines.some(asksLive)) return lines;
  const events = lines.map((line) => (line.type ? { ...line, seq: 0 } : line));
  for (let asked = events.length - 1; asked >= 0; asked--) {
    if (!asksLive(events[asked])) continue;
    const question = events[asked].payload;
    const answered = events.findIndex((event, i) => i > asked && event.type === "human.answered");
    const called = events.findIndex((event) => isCallOf(question, event));
    const between = events.slice(asked, answered < 0 ? undefined : Math.max(answered, called + 1));
    const said = between.filter(({ type }) => type === "agent.update");
    const rest = between.filter(({ type }) => type !== "agent.update");
    events.splice(asked, between.length, ...said, ...rest);
  }
  return events.reduce(backToTheTurn, []);
}

/**
 * A step whose question is cancelled with its run waits for the agent's turn again. The daemon writes that while the
 * agent, which has heard it too, already ends the turn, so which is noted first is a matter of speed.
 */
function backToTheTurn(before, event) {
  const waits = ({ type, payload }, on) => type === "step.waiting" && payload.on === on;
  const ends = ["agent.turn.completed", "agent.session.closed"];
  const asked = before.findLastIndex(({ type }) => !ends.includes(type));
  if (!waits(event, "agent-turn") || asked < 0 || !waits(before[asked], "human-input")) return [...before, event];
  return before.toSpliced(asked + 1, 0, event);
}

/**
 * How many notes a daemon lost in this play because its disk stood still for long enough: neither daemon waits for
 * these. A run that is cancelled with its agent's question open notes that the step went back to the agent's turn,
 * and one that lost it ends without. On a host, the relay of a Claude Code notes that its input ended, unless it
 * finds first that the launch is over, for which it looks once a second. That is a matter of a moment too.
 */
export function notesLost({ files }) {
  const lost = (events) => {
    if (events.findLast((event) => event?.type)?.type !== "run.cancelled") return false;
    const asked = events.findLastIndex(({ type, payload }) => type === "step.waiting" && payload.on === "human-input");
    const later = ({ type, payload }) =>
      type === "human.answered" || (type === "step.waiting" && payload.on === "agent-turn");
    return events.slice(0, Math.max(asked, 0)).some(asksLive) && !events.slice(asked).some(later);
  };
  const left = new Set(files.map(({ step }) => step));
  const unended = (step) =>
    /\.cache\/orrery\/claude-sdk\/[^/]+\.state$/.test(step) && !left.has(`${step.slice(0, -6)}.eof`);
  return files.filter(
    ({ step, value }) => unended(step) || (/\bruns\/[^/]+\.jsonl$/.test(step) && lost(value.lines ?? [])),
  ).length;
}

/**
 * Events of a run, with each decision right before the end of the call it is about, or of the turn. A daemon
 * notes a decision while the agent goes on, so where that falls among what the agent does is a matter of speed.
 */
function withDecisions(events) {
  const decided = (event) => event?.type === "agent.permission";
  if (!events.some(decided)) return events;
  const order = ({ payload }) => `${payload.decision} ${payload.title}`;
  const waiting = events.filter(decided).sort((a, b) => (order(a) < order(b) ? -1 : 1));
  const out = [];
  for (const event of events) {
    if (decided(event)) continue;
    const { update } = event?.payload ?? {};
    const ends = event?.type === "agent.turn.completed" || event?.type === "agent.session.closed";
    const over = update?.kind === "tool_call_update" && ["completed", "failed"].includes(update.status);
    for (const one of [...waiting])
      if (ends || (over && update.toolCallId === one.payload.toolCallId))
        out.push(...waiting.splice(waiting.indexOf(one), 1));
    out.push(event);
  }
  // A number that is missing is one of an event that is not shown. Where that falls among the decisions is a matter
  // of speed as well, so each other event keeps as many of them before it as it had, and a decision has none.
  const shown = events.filter((event) => event?.type);
  if (shown.every(({ seq }) => seq === 0)) return [...out, ...waiting];
  const hidden = new Map(shown.map((event, index) => [event, event.seq - index]));
  let last = shown[0].seq - 1;
  let index = 0;
  return [...out, ...waiting].map((event) => {
    if (!event?.type) return event;
    last = decided(event) ? last + 1 : index + hidden.get(event);
    index++;
    return { ...event, seq: last };
  });
}

/**
 * Events of a run, with what a daemon saw of the file of an edit right after the call of that edit. The agent's updates
 * and what is seen of its files reach the log on two ways, and each write of a run waits for the run's lock. The
 * TypeScript daemon asks for a lock that is taken again after a time drawn at random, so of two that wait either may
 * be written first. All else about them is fixed: what is seen before an edit is written before the edit is made, and
 * what is seen after it before the agent hears that it was made.
 */
function withFilesSeenLate(events) {
  const sees = (event) => event?.type === "agent.file.observed";
  const calls = (event) => event?.type === "agent.update" && event.payload?.update?.kind === "tool_call";
  const out = [...events];
  for (let at = out.length - 1; at >= 0; at--) {
    if (!sees(out[at])) continue;
    const { stepRunId, toolCallId } = out[at].payload;
    const isCall = (event) =>
      calls(event) && event.payload.stepRunId === stepRunId && event.payload.update.toolCallId === toolCallId;
    const call = out.findIndex((event, index) => index > at && isCall(event));
    if (
      call < 0 ||
      !out.slice(at, call).every((event) => event.type === "agent.update" || sees(event) || isNote(event))
    )
      continue;
    const numbers = out.slice(at, call + 1).map(({ seq }) => seq);
    out.splice(call, 0, ...out.splice(at, 1));
    for (const [index, seq] of numbers.entries()) out[at + index] = { ...out[at + index], seq };
  }
  // A client that is not told of such an event sees a number that is missing. The log itself says which event that is.
  const updates = ({ type } = {}) => type === "agent.update";
  const nextCall = (at) => out.findIndex((event, index) => index >= at && (calls(event) || !updates(event)));
  for (let at = 1; at < out.length; at++)
    if (updates(out[at]) && out[at].seq > out[at - 1].seq + 1 && calls(out[nextCall(at)]))
      out[at] = { ...out[at], seq: out[at - 1].seq + 1 };
  return out;
}

/** The parts of DER as `[tag, parts or hex]`. The hex has colons, so nothing takes it for an id. */
function der(bytes) {
  const parts = [];
  for (let at = 0; at < bytes.length;) {
    const tag = bytes[at];
    const long = bytes[at + 1] & 0x80 ? bytes[at + 1] & 0x7f : 0;
    const length = long ? bytes.readUIntBE(at + 2, long) : bytes[at + 1];
    const inner = bytes.subarray(at + 2 + long, at + 2 + long + length);
    parts.push([tag, tag & 0x20 ? der(inner) : inner.toString("hex").replace(/..(?=.)/g, "$&:")]);
    at += 2 + long + length;
  }
  return parts;
}

/** A certificate that the daemon made: all it says, but for the key, the serial number, the dates and the signature. */
function certificate(text) {
  const read = new X509Certificate(text);
  const [[, [[, body], algorithm]]] = der(read.raw);
  const [version, [, serial], signs, issuer, [, dates], subject, [, [keyKind]], ...rest] = body;
  const days = (Date.parse(read.validTo) - Date.parse(read.validFrom)) / 86_400_000;
  return {
    pem: text === read.toString(),
    fingerprint: read.fingerprint256,
    signed: read.checkIssued(read) && read.verify(read.publicKey),
    serial: serial.length,
    days,
    since: read.validFromDate.toISOString(),
    says: [version, signs, issuer, dates.map(([tag]) => tag), subject, keyKind, rest, algorithm],
  };
}

/**
 * Events of a run, with the name an agent gives its session after the end of the turn: it sends the two one
 * after the other and Orrery waits for neither, so which is noted first is a matter of speed.
 */
function withNamesLate(events) {
  const out = [...events];
  const names = ({ type, payload }) => type === "agent.update" && payload?.update?.kind === "session_info_update";
  for (let i = 0; i + 1 < out.length; i++)
    if (out[i]?.type && names(out[i]) && out[i + 1].type === "agent.turn.completed") {
      const [name, end] = [out[i], out[i + 1]];
      out.splice(i, 2, { ...end, seq: name.seq }, { ...name, seq: end.seq });
    }
  return out;
}

/**
 * Events of a run, with the settings of a session before its name: Copilot CLI sends the two at the start of a turn,
 * and in either order.
 */
function withSettingsFirst(events) {
  const out = [...events];
  const kind = (event) => event?.type === "agent.update" && event.payload?.update?.kind;
  for (let i = 0; i + 1 < out.length; i++)
    if (kind(out[i]) === "session_info_update" && kind(out[i + 1]) === "config_option_update") {
      const [name, settings] = [out[i], out[i + 1]];
      out.splice(i, 2, { ...settings, seq: name.seq }, { ...name, seq: settings.seq });
    }
  return out;
}

/**
 * Events of a run, with the note that a turn was given its correction right after the turn's start. A daemon
 * writes that note while the agent already works, so where it falls among what the agent does is a matter of speed.
 */
function withDeliveriesEarly(events) {
  const out = [...events];
  for (const [at, { type, payload }] of events.entries()) {
    if (type !== "revision.recorded" || payload.state !== "delivered") continue;
    const start = events.findLastIndex((event, index) => index < at && event.type === "agent.turn.started") + 1;
    if (start === 0 || !events.slice(start, at).every((event) => event.type === "agent.update")) continue;
    out.splice(start, 0, ...out.splice(at, 1));
    for (let index = start; index <= at; index++) out[index] = { ...out[index], seq: events[index].seq };
  }
  return out;
}

/** Events of a run without what is a matter of speed in their order. */
export const inOrder = (events) =>
  withDeliveriesEarly(withSettingsFirst(withNamesLate(withFilesSeenLate(withDecisions(withQuestionsLast(events))))));

/**
 * What to know an event by whose number the usage ledger holds. It is that number, but where notes of a run's log are
 * kept apart (`withNotesApart`) their places are a matter of speed: then it is how many other events come before the
 * event, and what the event is.
 */
function placeOfUsage(log) {
  const events = log.filter(({ type }) => type);
  if (!events.some(isApart)) return String;
  const steady = events.filter((event) => !isApart(event));
  return (number) =>
    `${steady.filter(({ seq }) => seq < number).length} ${events.find(({ seq }) => seq === number)?.type}`;
}

/**
 * A file of the usage ledger, run by run in the order the runs began. A daemon that catches up records them in the
 * order of their ids, which are random. What is recorded of one run keeps its own order.
 */
const USAGE = /^\.orrery\/usage\/[^/]+\.jsonl$/;
function byRun(lines, logOf) {
  const runOf = (line) => line?.runId ?? line?.entry?.runId;
  const logs = new Map(lines.map(runOf).map((run) => [run, logOf(run)]));
  const at = (line) => logs.get(runOf(line))[0]?.at ?? "";
  const placed = (line) => {
    const place = placeOfUsage(logs.get(runOf(line)));
    const among = (value, name) => {
      // A turn's record, and the receipt of a run.
      if (name === "throughSeq" || name === "seq") return place(value);
      // A turn is known by its run and the number of its start.
      if (typeof value === "string")
        return value.replace(/^(run_[\w-]+#)(\d+)$/, (_, run, n) => run + place(Number(n)));
      if (Array.isArray(value)) return value.map((item) => among(item));
      if (typeof value !== "object" || value === null) return value;
      return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, among(item, key)]));
    };
    return among(line);
  };
  return lines.toSorted((a, b) => (at(a) < at(b) ? -1 : at(a) > at(b) ? 1 : 0)).map(placed);
}

/** What the ledger reads of a run's log. */
const saysUsage = (event) => matchesRange(event, { types: USAGE_LEDGER_EVENT_TYPES, usageUpdatesOnly: true });
const ENDS = new Set(["run.completed", "run.failed", "run.cancelled"]);

/** The records of a log that a daemon may be writing: its last line counts only once it is whole. */
const whole = (file) =>
  existsSync(file)
    ? readFileSync(file, "utf8")
        .split("\n")
        .slice(0, -1)
        .flatMap((line) => {
          try {
            return [JSON.parse(line)];
          } catch {
            return []; // A scenario damaged it: that is for the daemon to say.
          }
        })
    : [];

const entriesOf = (dir) => (statSync(dir, { throwIfNoEntry: false })?.isDirectory() ? readdirSync(dir) : []);

/** The log of each run that ended, by the run's id. */
function endedRuns(workspace) {
  const runs = join(workspace, ".orrery", "runs");
  const logs = entriesOf(runs).filter((log) => log.endsWith(".jsonl"));
  return new Map(
    logs
      .map((log) => [basename(log, ".jsonl"), whole(join(runs, log))])
      .filter(([, events]) => events.some(({ type }) => ENDS.has(type))),
  );
}

/**
 * For a daemon with `usage-ledger` on that is about to start: resolves, when it is asked to, once that daemon has
 * written down the usage of every run that ended since. That comes after the end of the run, and a daemon that is
 * killed in between leaves the run to the next `usage.summary`: on which side of it the kill falls is a matter of
 * speed. Each such run must have its receipt, for the last event of its log that says of usage, and nobody may hold
 * the ledger's lock. Throws when that does not come, for the kill would then compare luck. The runs that had ended
 * before are left to `usage.summary` by both daemons, whenever they are killed.
 */
export function usageWritten(workspace, withinMs = 30_000) {
  const before = new Set(endedRuns(workspace).keys());
  const ledger = join(workspace, ".orrery", "usage");
  const missing = () => {
    const receipts = new Map(whole(join(ledger, "runs.jsonl")).map((receipt) => [receipt.runId, receipt]));
    const without = [...endedRuns(workspace)].flatMap(([runId, events]) => {
      const last = events.findLast(saysUsage);
      const receipt = receipts.get(runId);
      return before.has(runId) || (receipt && receipt.seq === last?.seq && receipt.eventId === last.id) ? [] : [runId];
    });
    return [...without, ...entriesOf(ledger).filter((name) => name.endsWith(".lock"))];
  };
  return async () => {
    for (const end = Date.now() + withinMs; missing().length > 0;) {
      if (Date.now() > end) throw new Error(`the usage of what ended was never written down: ${missing().join(", ")}`);
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
  };
}

/** Writes a file that a running daemon may be reading: it finds the old text or the new one, never a part. */
export function replaced(file, text) {
  writeFileSync(`${file}.new`, text, existsSync(file) ? { mode: statSync(file).mode & 0o777 } : {});
  renameSync(`${file}.new`, file);
}

/** What a file holds that both daemons must agree on. */
function content(file, text, logOf) {
  if (text.startsWith("-----BEGIN CERTIFICATE-----")) return certificate(text);
  if (/^-----BEGIN [A-Z ]*PRIVATE KEY-----/.test(text)) {
    const { asymmetricKeyType, asymmetricKeyDetails } = createPrivateKey(text);
    return { header: text.split("\n", 1)[0], lines: text.split("\n").length, asymmetricKeyType, asymmetricKeyDetails };
  }
  if (HOOK_JOURNAL.test(file)) return byDelivery(lines(text), logOf);
  if (HOOK_EFFECTS.test(file)) return byEffect(lines(text));
  if (USAGE.test(file)) return { lines: byRun(lines(text), logOf) };
  if (RUN_LOG.test(file)) return withNotesApart(inOrder(lines(text)));
  return document(text) ?? { lines: lines(text) };
}

/** A whole file that is one indented JSON value: its value, and how it is laid out. */
function document(text) {
  if (!/^[[{]\n/.test(text)) return undefined;
  try {
    const json = JSON.parse(text);
    const indented = JSON.stringify(json, null, 2);
    if (text === indented) return { json, end: "" };
    if (text === `${indented}\n`) return { json, end: "newline" };
  } catch {
    // Not JSON after all: compared line by line.
  }
  return undefined;
}

/**
 * How a daemon has its own program started beside an agent: the TypeScript one is a script that Node runs,
 * the Rust one is the program itself. What it is then told to do must be equal.
 */
const ITSELF = [
  `${JSON.stringify(process.execPath)},"args":[${JSON.stringify(CLI)},`,
  /"[^"]*[/\\]orrery-daemon(?:\.exe)?","args":\[/g,
];
const itself = (text) =>
  ITSELF.reduce((said, one) => said.replaceAll(one, '"<the daemon\'s own program>","args":['), text);

/**
 * What a store in SQLite keeps in its database, as the files it would be: each run's log, each plan's journal,
 * and the other tables.
 */
function database(file) {
  try {
    return inCopy(file, tables);
  } catch (error) {
    return [["", { unreadable: error.message }]];
  }
}

function tables(db) {
  const all = (sql, ...values) => db.prepare(sql).all(...values);
  const pragma = (name) => Object.values(db.prepare(`PRAGMA ${name}`).get())[0];
  const parsed = ({ body, ...columns }) => ({ ...columns, body: lines(itself(body))[0] });
  const journal = (rows) => rows.map(({ body }) => `${itself(body)}\n`).join("");
  const found = [
    ["", { is: ["application_id", "user_version", "journal_mode", "page_size", "integrity_check"].map(pragma) }],
    [
      "schema",
      { schema: all("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY name").map((row) => ({ ...row })) },
    ],
  ];
  for (const { run_id: run } of all("SELECT run_id FROM runs ORDER BY rowid")) {
    const rows = all("SELECT * FROM events WHERE run_id = ? ORDER BY seq", run);
    const columns = rows
      .filter((row) => row.journal_kind !== null || row.journal_id !== null || row.journal_revision !== null)
      .map(({ type, journal_kind, journal_id, journal_revision }) => [
        type,
        journal_kind,
        journal_id,
        journal_revision,
      ]);
    const agree = rows.every((row) => {
      const { seq, id, type } = JSON.parse(row.body);
      return seq === row.seq && id === row.id && type === row.type;
    });
    found.push([`runs/${run}.jsonl`, { agree, columns, ...withNotesApart(inOrder(lines(journal(rows)))) }]);
  }
  for (const { plan_id: plan } of all("SELECT plan_id FROM plan_journals ORDER BY rowid"))
    found.push([
      `plans/${plan}.jsonl`,
      { lines: lines(journal(all("SELECT * FROM plan_events WHERE plan_id = ? ORDER BY seq", plan))) },
    ]);
  for (const { collection } of all("SELECT DISTINCT collection FROM documents ORDER BY collection"))
    found.push([
      `documents/${collection}`,
      { rows: all("SELECT * FROM documents WHERE collection = ? ORDER BY rowid", collection).map(parsed) },
    ]);
  found.push(
    ["artifacts", { rows: all("SELECT * FROM artifacts ORDER BY rowid").map(parsed) }],
    [
      "collection_versions",
      { rows: all("SELECT * FROM collection_versions ORDER BY collection").map((row) => ({ ...row })) },
    ],
    ["store_binding", { rows: all("SELECT * FROM store_binding").map((row) => ({ ...row })) }],
  );
  return found;
}

/** The runs whose logs a store has, by what a file of a run's hooks is called: the hash of the run's id. */
const runsByHash = (ids) =>
  new Map([...ids].map((id) => [createHash("sha256").update(id, "utf8").digest("hex").slice(0, 40), id]));

/** Everything under `path`, by name: its mode and content, as `[{ step, value }]`. */
export function contents(path, label = "store") {
  const found = [];
  const logs = logsOf(path);
  const runs = runsByHash(logs.keys());
  // With the run's id, which the transcripts paired, the file is known in the other store.
  const known = (file) =>
    file.replace(/(?<=\/hook-(?:journal|effects)\/run-)[0-9a-f]{40}/, (hash) =>
      runs.has(hash) ? `(${runs.get(hash)})` : hash,
    );
  const logOf = (runId) => (logs.has(runId) ? lines(logs.get(runId)()) : []);
  const visit = (dir) => {
    for (const name of readdirSync(join(path, dir)).sort()) {
      const file = dir ? `${dir}/${name}` : name;
      const stat = lstatSync(join(path, file));
      const mode = (stat.mode & 0o7777).toString(8);
      if (name === "metadata.sqlite" && stat.isFile())
        for (const [part, value] of database(join(path, file)))
          found.push({ step: `${label}: ${file}: ${part}`, value });
      if (stat.isDirectory()) {
        found.push({ step: `${label}: ${file}/`, value: { mode } });
        visit(file);
      } else if (stat.isSymbolicLink())
        found.push({ step: `${label}: ${file}`, value: { link: readlinkSync(join(path, file)) } });
      else if (OPAQUE.some((pattern) => pattern.test(file))) found.push({ step: `${label}: ${file}`, value: { mode } });
      else {
        const text = itself(readFileSync(join(path, file), "utf8"));
        const sealed = text.startsWith('{"version":1,"algorithm":"aes-256-gcm"');
        const value = sealed
          ? { mode, sealed: decrypted(join(path, file), text) }
          : { mode, ...content(file, text, logOf) };
        found.push({ step: `${label}: ${known(file)}`, value });
      }
    }
  };
  visit("");
  return found;
}

/** A file's lines, each JSON value parsed so a difference in it has a path. */
function lines(text) {
  return text.split("\n").map((line) => {
    if (!/^[[{]/.test(line)) return line;
    try {
      const value = JSON.parse(line);
      return JSON.stringify(value) === line ? value : line;
    } catch {
      return line;
    }
  });
}
