/**
 * Compares what two daemons did with the same requests on the same store.
 *
 * Everything must be equal, except what is new on each run: ids, times, ports, tokens and the hashes
 * made of them. The order of an object's keys is told apart from the rest, because the fields of a typed
 * object may have another one and the entries of a map may not (rust/PORTING.md). A new value is not ignored. It is paired with its twin from the
 * other daemon the first time the two are seen together, and from then on each must appear exactly
 * where the other does. So a run id that turns up in the wrong place is still a difference.
 */

/** Text that may be new on each run. Anything else in a string must be equal. */
const NEW = new RegExp(
  [
    // A credential's token holds its id: see `#pair`.
    String.raw`(?<token>orca1\.[A-Za-z0-9_-]{12}\.[A-Za-z0-9_-]{43}(?![0-9A-Za-z_-]))`,
    // An ECDSA signature, which a phone's proof is. One in a hundred begins with a shorter number.
    String.raw`(?<signature>\bME[AEIMQUY]C[HI][A-Za-z0-9+/]{80,96}={0,2})`,
    String.raw`(?<time>\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z)`,
    String.raw`(?<uuid>(?<![0-9A-Za-z])[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?![0-9A-Za-z]))`,
    String.raw`(?<ulid>(?<![0-9A-Za-z])[0-9A-HJKMNP-TV-Z]{26}(?![0-9A-Za-z]))`,
    String.raw`(?<hex>(?<![0-9A-Za-z])[0-9a-f]{12,128}(?![0-9A-Za-z]))`,
    // The receipt an agent is given with its messages: one in a few hundred looks like a word.
    String.raw`(?<=receipt\\*":\\*")(?<receipt>[A-Za-z0-9_-]{24})(?![0-9A-Za-z_-])`,
    // One hint of an alert in two thousand looks like a word.
    String.raw`(?<=hint\\*":\\*")(?<hint>[A-Za-z0-9_-]{22})(?![0-9A-Za-z_-])`,
    // Two capitals side by side stand for the digit that one random text in fifty does without. A principal's name
    // is not one: see `browser` below.
    String.raw`(?<secret>(?<![0-9A-Za-z_-])(?!browser-tailnet-)(?=[A-Za-z0-9_-]*(?:\d|[A-Z]{2}))(?=[A-Za-z0-9_-]*[A-Z])[A-Za-z0-9_-]{22,}(?![0-9A-Za-z_-]))`,
    // What a browser shows for a person to approve its sign-in.
    String.raw`(?<code>(?<![0-9A-Za-z-])[2-9A-HJ-NP-Z]{4}-[2-9A-HJ-NP-Z]{4}(?![0-9A-Za-z-]))`,
    String.raw`(?<=\bds_)(?<session>[A-Za-z0-9_-]{16})(?![0-9A-Za-z_-])`,
    // The principal a browser becomes that a person let in.
    String.raw`(?<=\bbrowser-(?:main|tailnet-ingress|lan)-)(?<browser>[A-Za-z0-9_-]{8})(?![0-9A-Za-z_-])`,
    // A peer scope's file is named by its id in small letters.
    String.raw`(?<=\bpsc_)(?<scope>[0-9a-hjkmnp-tv-z]{26})(?![0-9A-Za-z])`,
    // Where a spare Claude Code waits for a session.
    String.raw`(?<=[\\/]spares[\\/]+spare-)(?<spare>[A-Za-z0-9]{6})\b`,
    // A file that a full disk left half written, before it got its name.
    String.raw`(?<=\.)(?<temporary>\d+\.[0-9a-z]{6,32})(?=\.tmp\b)`,
    // The stand-in model numbers its answers, those included that Claude Code asks for beside its turns.
    String.raw`(?<=\btoolu_)(?<call>\d+)\b`,
    // Copilot CLI counts the tokens of its prompt itself, and the ids in that are other ones each time.
    String.raw`(?<tokens>\b\d{1,3},\d{3})(?= of 128,000 context tokens used)`,
    // What a killed process leaves is named by its id.
    String.raw`(?<=(?:\.store-writers\/|\bowner\.))(?<process>\d+)(?=\.)`,
    // What a daemon says when it serves. The system may give it the port of one that has stopped since.
    String.raw`(?<=\blistening on https?:\/\/\S+:)(?<serves>\d{2,5})\b`,
    String.raw`(?<=(?:127\.0\.0\.1|localhost|\[?::1\]?|\b(?:10|172|192)(?:\.\d{1,3}){3}|https?:\/\/[\w.-]+):)(?<port>\d{2,5})\b`,
    // The SHA-256 of a certificate, as a browser shows it.
    String.raw`(?<fingerprint>\b(?:[0-9A-F]{2}:){31}[0-9A-F]{2}\b)`,
    // How much longer a cookie lives, in whole seconds.
    String.raw`(?<=; Max-Age=)(?<seconds>[1-9]\d*)$`,
    // The process that owns a run, that said it writes to the store, or that serves the dashboard, those of a
    // command of Gemini CLI's, and one that an adapter names.
    String.raw`(?<=\borrery-serve@[\w.-]+:|\.store-writers\/|\(pid |\binterpreted by pid |Process Group PGID: |"pid":)(?<pid>\d+)\b`,
    // What a run took, or how long an adapter ran, in JSON that somebody was told as text.
    String.raw`(?<=\b(?:durationMs|uptimeMs)\\*":)(?<measured>\d+)`,
  ].join("|"),
  "g",
);

/** `[literal, {kind, value}, literal, …]` */
function pieces(text) {
  const out = [];
  let at = 0;
  for (const match of text.matchAll(NEW)) {
    const [kind, value] = Object.entries(match.groups).find(([, found]) => found !== undefined);
    out.push(text.slice(at, match.index), { kind, value });
    at = match.index + value.length;
  }
  out.push(text.slice(at));
  return out;
}

/** Numbers that belong to this run, by key. Both daemons must still give a number. */
const MEASURED =
  /^(pid|processId|port|(waiting|waited|watched|duration|medianDuration|elapsed|uptime|latency|roundTrip|age|interval|ready|parked)Ms|utilizationRatio|(available|current|free|used)(Bytes|Inodes)?)$/;

/**
 * The host as it was sampled. Its rates exist from the second sample on, and a caller that asks while
 * samples are being taken is told `busy`: both are a matter of when each daemon was asked.
 */
const HOST = /^dashboard\.overview .*\.data\.host(\.value\.(sequence|cpu|swapActivity))?$/;
const isBusy = (value) => value.state === "unavailable" && value.reason === "busy";
function sampled(left, right) {
  if (typeof left === "number") return typeof right === "number";
  if (isBusy(left)) return right.state === "ok";
  return isBusy(right) ? left.state === "ok" : left.status !== right.status;
}

/**
 * When a process started, in ticks of the clock since the computer did, in the record of a Claude Code that a daemon
 * left running. Each daemon has its own, in whatever number of digits.
 */
const STARTED = /\/claude-launches\/[^/]+\.json\b.*\.(claude|owner)\.start$/;

/** Ids too short to know by their looks, by key. Once paired, they are known in any text. */
const IDS = {
  // A tool's input may have a field called `toString`.
  __proto__: null,
  credentialId: /./,
  pairingId: /./,
  enrollmentId: /./,
  policyRevision: /^[A-Za-z0-9_-]{16}$/,
  code: /^\d{6}$/,
  // A terminal of Codex's.
  taskId: /^\d{4,10}$/,
};

/** A number that stands by itself. An id of digits alone is known only there: random texts hold the same digits. */
const NUMBER = /(?<![0-9A-Za-z-])\d{4,10}(?![0-9A-Za-z-])/g;

/** What a field called `key` holds that is new on each run, whatever it looks like. */
function kindOf(key, text) {
  if (IDS[key]?.test(text)) return "id";
  return key === "hint" && /^[A-Za-z0-9_-]{22}$/.test(text) ? "hint" : undefined;
}

/**
 * Lists that are sorted by the random ids in them, by key. The order of one daemon's says nothing of the
 * other's, so they are compared last, when the files named by these ids have shown which are twins.
 */
const SORTED = /^sensitivityRefs$/;

/**
 * What the TypeScript daemon puts into a coordinator thread's view past its type, by the object's place.
 * Every client's schema drops it, and the Rust daemon does not send it (rust/DIFFERENCES.md). In the
 * journals it must be.
 */
const PAST_THE_TYPE = [
  [/\.turns\[\d+\]$/, ["fires"]],
  [/\.toolCalls\[\d+\]$/, ["delivery"]],
  [/\.toolCalls\[\d+\]\.result$/, ["coveredBy"]],
  [/\.(actions\[\d+\]|action)$/, ["held", "delivery", "notified"]],
];
const pastTheType = (path) =>
  /^(store|home): /.test(path) ? [] : PAST_THE_TYPE.flatMap(([place, names]) => (place.test(path) ? names : []));

/** The same for what a message's receivers did with it, sorted by the random id of each. */
const ofReceivers = (key, list) => key === "deliveries" && list.every((one) => typeof one?.recipient === "string");
const inOrder = (list) => list.every(({ recipient }, i) => i === 0 || list[i - 1].recipient < recipient);

/** The credential id in a token. */
const idOf = (token) => ({ kind: "id", value: token.split(".")[1] });

const DAY_MS = 86_400_000;
/** What may pass between the start of a browser's session and the answer that says how long it lasts. */
const ANSWERED_SECONDS = 10;

class Comparison {
  #left = new Map();
  #right = new Map();
  /** The paired ids that only a key or a token showed to be ids. */
  #short = new Map();
  /** The pairs of ports that two daemons served on: `left right`. */
  #served = new Set();
  #sorted = [];
  differences = [];
  /** `{ path, left, right }` for each object with the same keys in another order. */
  reordered = [];

  /** `spans`: when each daemon's run began and ended, `[{ since, until }, { since, until }]`. */
  constructor(spans) {
    this.spans = spans;
  }

  /**
   * Whether two times stand for the same moment of the two runs: both during them, or both the same
   * time after them, as an expiry is, or the same number of days before them, as a report's start is.
   * Any other time was in the store and must be equal.
   */
  #sameMoment(left, right) {
    const [a, b] = [Date.parse(left), Date.parse(right)];
    const [{ since, until }, other] = this.spans;
    const days = Math.max(0, Math.ceil((since - a) / DAY_MS)) * DAY_MS;
    if (days > 0 && (a + days > until || b + days < other.since || b + days > other.until)) return false;
    return a - b >= since - other.until && a - b <= until - other.since;
  }

  #differ(path, left, right) {
    this.differences.push({ path, left, right });
  }

  #twins(token, other) {
    if (token.kind !== other.kind) return false;
    if (token.kind === "measured" || token.kind === "tokens") return true;
    if (token.kind === "time") return token.value === other.value || this.#sameMoment(token.value, other.value);
    if (token.kind === "seconds") return Math.abs(token.value - other.value) <= ANSWERED_SECONDS;
    const both = `${token.value} ${other.value}`;
    if (token.kind === "serves") {
      this.#served.add(both);
      this.#left.set(token.value, other.value);
      this.#right.set(other.value, token.value);
      return true;
    }
    if (token.kind === "port" && this.#served.has(both)) return true;
    const known = this.#left.get(token.value);
    const back = this.#right.get(other.value);
    if (known === undefined && back === undefined) {
      this.#left.set(token.value, other.value);
      this.#right.set(other.value, token.value);
      if (token.kind === "ulid") {
        this.#left.set(token.value.toLowerCase(), other.value.toLowerCase());
        this.#right.set(other.value.toLowerCase(), token.value.toLowerCase());
      }
      if (token.kind === "id" && token.value !== other.value) this.#short.set(token.value, other.value);
      return token.kind !== "token" || this.#twins(idOf(token.value), idOf(other.value));
    }
    return known === other.value && back === token.value;
  }

  /** `text` as the other daemon would have it, as far as its twins are known. */
  twinOf(text) {
    return pieces(text)
      .map((piece) => (typeof piece === "string" ? piece : (this.#left.get(piece.value) ?? piece.value)))
      .join("");
  }

  /** Whether two files are equal, without pairing anything for good. */
  wouldMatch(a, b) {
    const trial = new Comparison(this.spans);
    trial.#left = new Map(this.#left);
    trial.#right = new Map(this.#right);
    trial.#short = new Map(this.#short);
    trial.#served = new Set(this.#served);
    if (!trial.text(a.step, b.step)) return false;
    trial.values(a.step, a.value, b.value);
    return trial.differences.length === 0;
  }

  text(from, right) {
    let left = from.replace(NUMBER, (number) => this.#short.get(number) ?? number);
    for (const [id, twin] of this.#short) if (!/^\d{4,10}$/.test(id)) left = left.replaceAll(id, twin);
    if (left === right && !NEW.test(left)) return true;
    NEW.lastIndex = 0;
    const a = pieces(left);
    const b = pieces(right);
    return (
      a.length === b.length &&
      a.every((piece, i) => (typeof piece === "string" ? piece === b[i] : this.#twins(piece, b[i])))
    );
  }

  values(path, left, right, key = undefined) {
    if (HOST.test(path) && left && right && sampled(left, right)) return;
    if (typeof left === "string" && typeof right === "string") {
      if (STARTED.test(path) && [left, right].every((ticks) => /^\d+$/.test(ticks))) return;
      const kind = kindOf(key, left);
      const same =
        kind && kind === kindOf(key, right)
          ? this.#twins({ kind, value: left }, { kind, value: right })
          : this.text(left, right);
      if (!same) this.#differ(path, left, right);
    } else if (typeof left === "number" && typeof right === "number") {
      if (left !== right && !MEASURED.test(key ?? "")) this.#differ(path, left, right);
    } else if (Array.isArray(left) && Array.isArray(right)) {
      if (left.length !== right.length) {
        // From where they part: of a long list no more than the beginning is shown.
        const alike = (item, i) =>
          i < right.length && masked(JSON.stringify([item])) === masked(JSON.stringify([right[i]]));
        const parts = left.findIndex((item, i) => !alike(item, i));
        const from = parts < 0 ? left.length : parts;
        const lengths = `${path}.length (${left.length} and ${right.length}), from [${from}]`;
        return this.#differ(lengths, left.slice(from), right.slice(from));
      }
      if (SORTED.test(key ?? "")) this.#sorted.push({ path, left, right });
      else if (ofReceivers(key, left) && ofReceivers(key, right) && inOrder(left) && inOrder(right))
        left.forEach((item, i) => {
          const twin = right.find(({ recipient }) => recipient === this.twinOf(item.recipient));
          this.values(`${path}[${i}]`, item, twin ?? right[i]);
        });
      else left.forEach((item, i) => this.values(`${path}[${i}]`, item, right[i]));
    } else if (
      left &&
      right &&
      typeof left === "object" &&
      typeof right === "object" &&
      !Array.isArray(left) &&
      !Array.isArray(right)
    ) {
      const more = pastTheType(path).filter((name) => !Object.hasOwn(right, name));
      const [a, b] = [Object.keys(left).filter((name) => !more.includes(name)), Object.keys(right)];
      const twins = a.map((name) => (Object.hasOwn(right, name) ? name : this.twinOf(name)));
      const reordered = twins.every((name) => Object.hasOwn(right, name)) && twins.some((name, i) => name !== b[i]);
      if (a.length === b.length && reordered) this.reordered.push({ path, left: a.join(" "), right: b.join(" ") });
      else if (a.length !== b.length || !a.every((name, i) => this.text(name, b[i])))
        return this.#differ(`${path} keys`, a.join(" "), b.join(" "));
      a.forEach((name, i) => this.values(`${path}.${name}`, left[name], right[reordered ? twins[i] : b[i]], name));
    } else if (left !== right) this.#differ(path, left, right);
  }

  sortedLists() {
    // Where all but one of a list have a twin in the other, the two that are left are twins as well.
    for (let found = true; found;) {
      found = false;
      for (const { left, right } of this.#sorted) {
        const twins = left.map((value) => this.twinOf(value));
        const alone = left.filter((_, i) => !right.includes(twins[i]));
        const last = right.find((value) => !twins.includes(value));
        if (alone.length === 1 && last !== undefined && this.text(alone[0], last)) found = true;
      }
    }
    for (const { path, left, right } of this.#sorted) {
      const twins = left.map((value) => this.twinOf(value)).sort();
      if (twins.some((value, i) => value !== right[i])) this.#differ(path, left, right);
    }
  }
}

/** `text` with everything that may be new on each run replaced by its kind. */
export const masked = (text) =>
  pieces(text)
    .map((piece) => (typeof piece === "string" ? piece : `<${piece.kind}>`))
    .join("");

/** The hashes in a file. */
const hashesOf = ({ value }) =>
  (JSON.stringify(value) ?? "")
    .match(/\b[0-9a-f]{64}\b/g)
    ?.sort()
    .join() ?? "";

/** Compare two transcripts, `[{ step, value }]`, step by step. */
function compareSteps(comparison, left, right) {
  const steps = Math.max(left.length, right.length);
  for (let i = 0; i < steps; i++) {
    const [a, b] = [left[i], right[i]];
    if (!a || !b || !comparison.text(a.step, b.step)) {
      comparison.differences.push({ path: `step ${i + 1}`, step: i + 1, left: a?.step, right: b?.step });
      // The two no longer do the same things, so whatever follows would only be noise.
      break;
    }
    const before = comparison.differences.length;
    comparison.values(a.step, a.value, b.value);
    for (const one of comparison.differences.slice(before)) one.step = i + 1;
  }
}

/** The process whose mark of a writer to the store `file` is, or 0. */
const writerOf = ({ step }) => Number(/\.store-writers\/(\d+)\./.exec(step)?.[1] ?? 0);
/** Marks of writers last, and those in the order in which their processes were started. */
const marksLast = (files) => files.toSorted((a, b) => writerOf(a) - writerOf(b));

/** How often a daemon was killed. On Windows each signal ends a process at once. */
const killsIn = (transcript) =>
  transcript.filter(({ step }) => (process.platform === "win32" ? /^stopped by / : /^stopped by SIGKILL/).test(step))
    .length;

/** The folder with which a process claims a lock beside it, the one thing that may be in there, and both. */
const CLAIM =
  /^[^:]+: (?:.*\/)?\.orrery-(?:host|provable)-[0-9a-f]{16}-[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\.lock\/$/;
const TOKEN = /^owner\.\d+\.[0-9a-f-]+\.json$/;
/** The claim that a process had just made when it was killed, as it makes one: empty, or with its own token alone. */
function claimAt(step, files, before) {
  const claim = files.find((file) => step.startsWith(file.step) && CLAIM.test(file.step))?.step;
  if (claim === undefined) return undefined;
  const all = files.filter((file) => file.step.startsWith(claim)).map((file) => file.step);
  const within = all.filter((name) => name !== claim).map((name) => name.slice(claim.length));
  const asMade = within.length === 0 || (within.length === 1 && TOKEN.test(within[0]));
  return asMade && !all.some((name) => before.has(name)) ? claim : undefined;
}

/**
 * `files` without those that a killed process was just writing, to rename each into its place, at most one for a
 * kill. A claim on a lock with its token is one. Whether a kill meets such a moment is chance. They are told in
 * `unfinished`, if there is one.
 */
function finished(files, play, before, unfinished) {
  let kills = unfinished ? killsIn(play.transcript) : 0;
  const claims = new Set();
  return files.filter(({ step }) => {
    const claim = claimAt(step, play.files, before);
    if (claims.has(claim)) return false;
    if (kills === 0 || (claim === undefined && !step.endsWith(".tmp"))) return true;
    kills--;
    if (claim !== undefined) claims.add(claim);
    unfinished.push(claim ?? step);
    return false;
  });
}

/**
 * Compare the files two daemons left. Those that were there `before` go by name. A new one often has
 * a random name: its twin is the file whose name the transcripts already paired with it or, failing
 * that, one of the same kind of name with the same content. The mark that a killed daemon leaves says nothing but its
 * process id, so it comes after the leases, which show whose twin that process is.
 */
function compareFiles(comparison, one, other, before, unfinished) {
  const [left, right] = [marksLast(one.files), marksLast(other.files)];
  const unpaired = new Map(right.map((file) => [file.step, file]));
  const missing = [];
  const hashes = new Map([...left, ...right].map((file) => [file, hashesOf(file)]));
  const pair = (a, b) => {
    unpaired.delete(b.step);
    comparison.text(a.step, b.step);
    comparison.values(a.step, a.value, b.value);
  };
  let open = left.filter((file) => {
    if (!before.has(file.step)) return true;
    const twin = unpaired.get(file.step);
    if (twin) pair(file, twin);
    else missing.push(file);
    return false;
  });
  while (open.length > 0) {
    const named = open.find((file) => unpaired.has(comparison.twinOf(file.step)));
    if (named) pair(named, unpaired.get(comparison.twinOf(named.step)));
    else {
      const file = open[0];
      // Two files may differ in nothing but the hash of what they were made from. The one with the very same hashes
      // goes first, and one that has those of another file last: a wrong pair makes others wrong.
      const rank = (other) => {
        if (hashes.get(other) === hashes.get(file)) return 0;
        return open.some((one) => hashes.get(one) === hashes.get(other)) ? 2 : 1;
      };
      const alike = [...unpaired.values()]
        .filter((other) => !before.has(other.step) && masked(other.step) === masked(file.step))
        .sort((a, b) => rank(a) - rank(b));
      const twin = alike.find((other) => comparison.wouldMatch(file, other)) ?? alike[0];
      if (twin) pair(file, twin);
      else missing.push(file);
      open = open.filter((other) => other !== file);
      continue;
    }
    open = open.filter((other) => other !== named);
  }
  for (const { step, value } of finished(missing, one, before, unfinished))
    comparison.differences.push({ path: step, left: value, right: "no such file" });
  for (const { step, value } of finished([...unpaired.values()], other, before, unfinished))
    comparison.differences.push({ path: step, left: "no such file", right: value });
}

/**
 * What differs between two runs, `{ since, until, transcript, files }`: `differences`, with the number of the step if it
 * is in an answer, and `reordered`,
 * one object for each two orders that the same keys have. With `unfinished` the files that a kill cut off are told
 * there, and are no difference: for daemons that are killed at any moment, not at a chosen one.
 */
export function compareRuns(left, right, before, unfinished) {
  const comparison = new Comparison([left, right]);
  compareSteps(comparison, left.transcript, right.transcript);
  compareFiles(comparison, left, right, before, unfinished);
  comparison.sortedLists();
  const orders = new Map(comparison.reordered.map((one) => [`${one.left}\n${one.right}`, one]));
  return { differences: comparison.differences, reordered: [...orders.values()] };
}
