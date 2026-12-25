/**
 * Compares what two daemons did with the same requests on the same store.
 *
 * Everything must be equal, key order included, except what is new on each run: ids, times, ports,
 * tokens and the hashes made of them. A new value is not ignored. It is paired with its twin from the
 * other daemon the first time the two are seen together, and from then on each must appear exactly
 * where the other does. So a run id that turns up in the wrong place is still a difference.
 */

/** Text that may be new on each run. Anything else in a string must be equal. */
const NEW = new RegExp(
  [
    // A credential's token holds its id: see `#pair`.
    String.raw`(?<token>orca1\.[A-Za-z0-9_-]{12}\.[A-Za-z0-9_-]{43}(?![0-9A-Za-z_-]))`,
    String.raw`(?<time>\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z)`,
    String.raw`(?<uuid>(?<![0-9A-Za-z])[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?![0-9A-Za-z]))`,
    String.raw`(?<ulid>(?<![0-9A-Za-z])[0-9A-HJKMNP-TV-Z]{26}(?![0-9A-Za-z]))`,
    String.raw`(?<hex>(?<![0-9A-Za-z])[0-9a-f]{12,128}(?![0-9A-Za-z]))`,
    String.raw`(?<secret>(?<![0-9A-Za-z_-])(?=[A-Za-z0-9_-]*\d)(?=[A-Za-z0-9_-]*[A-Z])[A-Za-z0-9_-]{22,}(?![0-9A-Za-z_-]))`,
    String.raw`(?<=(?:127\.0\.0\.1|localhost|\[::1\]):)(?<port>\d{2,5})\b`,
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
const MEASURED = /^(pid|processId|port|(waiting|duration|elapsed|uptime|latency|roundTrip)Ms)$/;

/** Ids too short to know by their looks, by key. Once paired, they are known in any text. */
const IDS = /^credentialId$/;

/** The credential id in a token. */
const idOf = (token) => ({ kind: "id", value: token.split(".")[1] });

class Comparison {
  #left = new Map();
  #right = new Map();
  /** The paired ids that only a key or a token showed to be ids. */
  #short = new Map();
  differences = [];

  /** `since`: when each daemon's run began. An older time was in the store and must be equal. */
  constructor(since) {
    this.since = since;
  }

  #differ(path, left, right) {
    this.differences.push({ path, left, right });
  }

  #twins(token, other) {
    if (token.kind !== other.kind) return false;
    if (token.kind === "time") {
      if (token.value === other.value) return true;
      return Date.parse(token.value) >= this.since[0] && Date.parse(other.value) >= this.since[1];
    }
    const known = this.#left.get(token.value);
    const back = this.#right.get(other.value);
    if (known === undefined && back === undefined) {
      this.#left.set(token.value, other.value);
      this.#right.set(other.value, token.value);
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
    const trial = new Comparison(this.since);
    trial.#left = new Map(this.#left);
    trial.#right = new Map(this.#right);
    trial.#short = new Map(this.#short);
    if (!trial.text(a.step, b.step)) return false;
    trial.values(a.step, a.value, b.value);
    return trial.differences.length === 0;
  }

  text(from, right) {
    let left = from;
    for (const [id, twin] of this.#short) left = left.replaceAll(id, twin);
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
    if (typeof left === "string" && typeof right === "string") {
      const same = IDS.test(key ?? "")
        ? this.#twins({ kind: "id", value: left }, { kind: "id", value: right })
        : this.text(left, right);
      if (!same) this.#differ(path, left, right);
    } else if (typeof left === "number" && typeof right === "number") {
      if (left !== right && !MEASURED.test(key ?? "")) this.#differ(path, left, right);
    } else if (Array.isArray(left) && Array.isArray(right)) {
      if (left.length !== right.length) return this.#differ(`${path}.length`, left, right);
      left.forEach((item, i) => this.values(`${path}[${i}]`, item, right[i]));
    } else if (
      left &&
      right &&
      typeof left === "object" &&
      typeof right === "object" &&
      !Array.isArray(left) &&
      !Array.isArray(right)
    ) {
      const [a, b] = [Object.keys(left), Object.keys(right)];
      if (a.length !== b.length || !a.every((name, i) => this.text(name, b[i])))
        return this.#differ(`${path} keys`, a.join(" "), b.join(" "));
      a.forEach((name, i) => this.values(`${path}.${name}`, left[name], right[b[i]], name));
    } else if (left !== right) this.#differ(path, left, right);
  }
}

/** `text` with everything that may be new on each run replaced by its kind. */
const masked = (text) =>
  pieces(text)
    .map((piece) => (typeof piece === "string" ? piece : `<${piece.kind}>`))
    .join("");

/** Compare two transcripts, `[{ step, value }]`, step by step. */
function compareSteps(comparison, left, right) {
  const steps = Math.max(left.length, right.length);
  for (let i = 0; i < steps; i++) {
    const [a, b] = [left[i], right[i]];
    if (!a || !b || !comparison.text(a.step, b.step)) {
      comparison.differences.push({ path: `step ${i + 1}`, left: a?.step, right: b?.step });
      // The two no longer do the same things, so whatever follows would only be noise.
      break;
    }
    comparison.values(a.step, a.value, b.value);
  }
}

/**
 * Compare the files two daemons left. Those that were there `before` go by name. A new one often has
 * a random name: its twin is the file whose name the transcripts already paired with it or, failing
 * that, one of the same kind of name with the same content.
 */
function compareFiles(comparison, left, right, before) {
  const unpaired = new Map(right.map((file) => [file.step, file]));
  const missing = [];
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
      const alike = [...unpaired.values()].filter(
        (other) => !before.has(other.step) && masked(other.step) === masked(file.step),
      );
      const twin = alike.find((other) => comparison.wouldMatch(file, other)) ?? alike[0];
      if (twin) pair(file, twin);
      else missing.push(file);
      open = open.filter((other) => other !== file);
      continue;
    }
    open = open.filter((other) => other !== named);
  }
  for (const { step, value } of missing)
    comparison.differences.push({ path: step, left: value, right: "no such file" });
  for (const { step, value } of unpaired.values())
    comparison.differences.push({ path: step, left: "no such file", right: value });
}

/** Everything that differs between two runs, `{ since, transcript, files }`. */
export function compareRuns(left, right, before) {
  const comparison = new Comparison([left.since, right.since]);
  compareSteps(comparison, left.transcript, right.transcript);
  compareFiles(comparison, left.files, right.files, before);
  return comparison.differences;
}
