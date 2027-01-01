// Records what JavaScript answers for the functions of the orrery-js crate.
//
//   node rust/vectors/js/generate.mjs [cases per function] [seed] [output directory]
//
// With Node 24, as Orrery itself: Node 22 answers otherwise, among others for base64 beyond ASCII.
//
// `cargo test -p orrery-js` checks the committed files. To fuzz, write many cases elsewhere and
// point ORRERY_JS_VECTORS at them:
//
//   node rust/vectors/js/generate.mjs 200000 7 /tmp/js && ORRERY_JS_VECTORS=/tmp/js cargo test -p orrery-js --test vectors
import { mkdirSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

const count = Number(process.argv[2] ?? 300);
let state = Number(process.argv[3] ?? 1) >>> 0;
const out = process.argv[4] ?? fileURLToPath(new URL(".", import.meta.url));
mkdirSync(out, { recursive: true });

// mulberry32: the same cases for the same seed.
function random() {
  state = (state + 0x6d2b79f5) >>> 0;
  let t = state;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const int = (n) => Math.floor(random() * n);
const pick = (list) => list[int(list.length)];
const many = (max, make) => Array.from({ length: int(max + 1) }, make);

const CHARS = [
  ..."abcXYZ019 _-./\\\"'{}[]:,\n\t",
  "é",
  "ß",
  "İ",
  "ﬁ",
  "\u00a0",
  "\u0085",
  "\ufeff",
  "\u2028",
  "字",
  "\uffff",
  "\ue000",
  "🎉",
  "👩‍🚀",
  "\ud83d",
  "\udc00",
  "𝒳",
];
const text = (max = 12) => many(max, () => pick(CHARS)).join("");
const ascii = (max = 8) => many(max, () => pick([..."abcdefgXYZ0189 -_.,/"])).join("");

const double = () =>
  pick([
    () => int(2000) - 1000,
    // Not `10 **`: Node 22 and 24 differ in the last digit of some powers.
    () => random() * Number(`1e${int(40) - 20}`),
    () => (int(20001) - 10000) / 10 ** int(6),
    () => (int(2001) - 1000) / 8,
    () =>
      pick([0, -0, 0.5, 1.5, 2.5, -2.5, 1.005, 1e21, 1e-7, 5e-324, 1.7976931348623157e308, 2 ** 53, -(2 ** 53) - 2]),
    () => new Float64Array(new BigUint64Array([(BigInt(int(2 ** 32)) << 32n) | BigInt(int(2 ** 32))]).buffer)[0],
  ])();

function json(depth = 0) {
  const kind = int(depth > 3 ? 5 : 7);
  if (kind === 0) return null;
  if (kind === 1) return random() < 0.5;
  if (kind === 2) {
    const value = double();
    return Number.isFinite(value) ? value : 0;
  }
  if (kind <= 4) return text();
  if (kind === 5) return many(4, () => json(depth + 1));
  return Object.fromEntries(many(4, () => [pick([text(4), String(int(20)), "a", "01"]), json(depth + 1)]));
}

/** Text that is JSON, or nearly. */
function nearJson() {
  let source = random() < 0.3 ? JSON.stringify(json(), null, int(3)) : JSON.stringify(json());
  source = source.replace(/\ud83d(?!\w)/g, "x");
  for (let n = int(3); n > 0; n--) {
    const at = int(source.length + 1);
    const token = pick([
      ..."{}[]:,\"\\ue1.-+0 tfn\n\r\t\u0001'é",
      "🎉",
      "\\u12",
      "\\ud83d\\ude00",
      "null",
      "1e5",
      "true",
      "",
    ]);
    source = source.slice(0, at) + token + source.slice(at + int(3));
  }
  return source.isWellFormed() ? source : source.toWellFormed();
}

const attempt = (run) => {
  try {
    return { ok: run() };
  } catch (error) {
    return { error: error.message };
  }
};

const PATTERNS = [
  ["^[a-z0-9][a-z0-9._-]*$", ""],
  ["^.{1,3}$", ""],
  ["^.{1,3}$", "u"],
  ["(?<year>\\d{4})-(?<month>\\d\\d)", "g"],
  ["\\s+", "g"],
  ["[^\\w$]", "g"],
  ["(a|ab)(c|bcd)?(d*)", ""],
  ["(?<=x)a", "gi"],
  ["\\bX", "g"],
  ["(\\w)\\1", "g"],
  ["", "g"],
  ["^", "gm"],
  ["[\\p{L}]+", "gu"],
  ["\\.|/", ""],
  ["a(?!b)", "g"],
  ["([a-c])|([X-Z])", "g"],
  ["[\\ud83d]", "g"],
  ["\\u{1f389}", "gu"],
  ["$", "g"],
  ["-+$|^-+", "g"],
  ["i̇|ß", "gi"],
];

const BITS = [
  "2026",
  "12",
  "25",
  "31",
  "07",
  "7",
  "0",
  "99",
  "1969",
  "24",
  "10",
  "59",
  "000",
  "123",
  "1234567",
  "-",
  "-",
  "-",
  ":",
  ":",
  ":",
  ".",
  "T",
  "t",
  " ",
  " ",
  "Z",
  "z",
  "+",
  "+0530",
  "+05:30",
  "-08:00",
  "Dec",
  "December",
  "jan",
  "Fri",
  "Fri,",
  "PST",
  "GMT",
  "UTC",
  "am",
  "PM",
  "(PST)",
  "(",
  ")",
  "/",
  "/",
  ",",
  "garbage",
  "+002026",
  "-000001",
  "é",
];
const TEMPLATES = [
  "2026-12-25T10:20:30.123Z",
  "2026-12-25",
  "2026-12",
  "2026",
  "2026-12-25T10:20",
  "Fri, 25 Dec 2026 10:20:30 GMT",
  "Dec 25, 2026 10:20 PM PST",
  "12/25/2026",
  "2026-12-25 10:20:30",
  "+012026-12-25T24:00:00Z",
  "2026-02-30T10:00:00+05:30",
  "Fri Dec 25 2026 10:20:30 GMT-0800 (Pacific Standard Time)",
];
function dateText() {
  if (random() < 0.4) return many(8, () => pick(BITS)).join("");
  let source = pick(TEMPLATES);
  for (let n = int(3); n > 0; n--) {
    const at = int(source.length + 1);
    source = source.slice(0, at) + (random() < 0.6 ? pick(BITS) : "") + source.slice(at + int(4));
  }
  return source;
}
/** Local time differs by machine, so only what no zone changes is recorded, unless TZ says which. */
function parseDate(source) {
  if (process.env.ORRERY_JS_LOCAL) return Date.parse(source);
  process.env.TZ = "America/Los_Angeles";
  const west = Date.parse(source);
  process.env.TZ = "Asia/Kolkata";
  const east = Date.parse(source);
  return Object.is(west, east) ? west : undefined;
}

const FUNCTIONS = {
  "json-parse": () => {
    const source = nearJson();
    const result = attempt(() => JSON.stringify(JSON.parse(source)));
    return [
      [source],
      result.error === undefined ? { ok: result.ok, pretty: JSON.stringify(JSON.parse(source), null, 2) } : result,
    ];
  },
  "number-to-string": () => {
    const value = double();
    // As bits, because reading the decimal text back is part of what is tested.
    const bits = new BigUint64Array(new Float64Array([value]).buffer)[0].toString(16);
    const digits = int(8);
    return [
      [bits, digits],
      [String(value), value.toFixed(digits), String(Math.round(value))],
    ];
  },
  "number-from-string": () => {
    const source = pick([
      () => String(double()),
      () => many(6, () => pick([..."0123456789.eE+-xXob ", "Infinity", "\ufeff", "1"])).join(""),
    ])();
    return [
      [source],
      [Number(source), Number.parseFloat(source), Number.parseInt(source, 10), Number.parseInt(source, 16)].map(String),
    ];
  },
  "string-measure": () => {
    const source = text();
    return [
      [source],
      [
        source.length,
        [...source].length,
        Buffer.byteLength(source),
        source.isWellFormed(),
        source.trim(),
        source.trimStart(),
        source.trimEnd(),
        source.toWellFormed(),
        source.toLowerCase(),
        source.toUpperCase(),
        source.normalize("NFC"),
        source.normalize("NFKD"),
      ],
    ];
  },
  "string-slice": () => {
    const source = text();
    const [start, end] = [int(30) - 15, random() < 0.2 ? null : int(30) - 15];
    return [[source, start, end], source.slice(start, end ?? undefined)];
  },
  "string-find": () => {
    const [source, part] = [text(20), text(2)];
    const at = int(20);
    const code = source.charCodeAt(at);
    return [
      [source, part, at],
      [
        source.indexOf(part),
        source.lastIndexOf(part),
        Number.isNaN(code) ? null : code,
        source.split(part),
        source.padStart(at, part),
        source.padEnd(at, part),
      ],
    ];
  },
  "string-compare": () => {
    const shared = text(3);
    const [a, b] = random() < 0.5 ? [shared + text(3), shared + text(3)] : [ascii(), ascii()];
    // Collating halves of a pair is not something either side promises.
    const locale =
      a.isWellFormed() && b.isWellFormed() && !/[\uffff\ue000]/.test(a + b) ? Math.sign(a.localeCompare(b)) : null;
    return [
      [a, b],
      [a < b ? -1 : a > b ? 1 : 0, locale],
    ];
  },
  uri: () => {
    const source = text().toWellFormed();
    const encoded =
      random() < 0.5 ? encodeURIComponent(source) : `${ascii()}%${pick(["41", "c3%a9", "c3", "zz", "2F", ""])}`;
    return [
      [source, encoded],
      [encodeURIComponent(source), encodeURI(source), attempt(() => decodeURIComponent(encoded)).ok ?? null],
    ];
  },
  buffer: () => {
    const bytes = Buffer.from(many(9, () => int(256)));
    const base64 = many(12, () => pick([..."ABCabc019+/-_= \n!字ŁĽé🚀"])).join("");
    const hex = many(10, () => pick([..."0123456789abcdefABCDEFgŁé"])).join("");
    return [
      [bytes.toString("hex"), base64, hex],
      [
        bytes.toString("base64"),
        bytes.toString("base64url"),
        bytes.toString("utf8"),
        Buffer.from(base64, "base64").toString("hex"),
        Buffer.from(hex, "hex").toString("hex"),
      ],
    ];
  },
  "date-parse": () => {
    for (;;) {
      const source = dateText();
      const time = parseDate(source);
      if (time !== undefined) return [[source], Number.isNaN(time) ? null : [time, new Date(time).toISOString()]];
    }
  },
  regexp: () => {
    const [pattern, flags] = pick(PATTERNS);
    const source = pick([
      () => text(14),
      () => many(10, () => pick(["a", "b", "c", "d", "ab", "X", "2026-12", " ", "-", "🎉"])).join(""),
    ])();
    const replacement = pick(["<$1>", "[$&]", "$$", "$`|$'", "$<year>", "$2$1$3", "", "$10", "$0"]);
    const regexp = new RegExp(pattern, flags);
    const once = new RegExp(pattern, flags.replace("g", ""));
    const found = once.exec(source);
    return [
      [pattern, flags, source, replacement],
      [
        found && [found.index, [...found].map((group) => group ?? null), found.groups?.year ?? null],
        source.replace(regexp, replacement),
        source.split(regexp).map((part) => part ?? null),
        [...source.matchAll(new RegExp(pattern, flags.includes("g") ? flags : `${flags}g`))].map(
          (match) => match.index,
        ),
        String(regexp),
      ],
    ];
  },
  // The `i` flag over letters whose other case is ASCII or is not, and bounds past what V8 counts to. Classes
  // and backreferences are kept to other letters: there the crate differs (see regexp/folding.rs).
  folded: () => {
    const letter = () => pick(["i", "s", "I", "S", "k", "K", "ı", "ſ", "\u212a", "é", "É", "ß", "a", "Z", "1", "-"]);
    const member = () =>
      pick([
        () => pick(["i", "s", "K", "É", "a", "Z", "1", "-"]),
        () => pick(["a-z", "A-Z", "\\w", "\\s", "\u0400-\u04ff", "0-9"]),
      ])();
    const atom = (depth) =>
      pick([
        letter,
        letter,
        () => `[${pick(["", "", "^"])}${many(3, member).join("")}]`,
        () => pick([".", "\\w", "\\W", "\\S", "\\D", "\\b", "\\x73", "\\u0131", "\\u0069", "\\/"]),
        () => (depth > 0 ? `${pick(["(", "(?:", "(?=", "(?!", "(?<=", "(?<!"])}${sequence(depth - 1)})` : letter()),
      ])();
    const repeated = (atom) =>
      /^(\\b|\(\?[=!<])/.test(atom) ? atom : atom + pick(["", "", "", "+", "*", "?", "{1,2}"]);
    const sequence = (depth) =>
      Array.from({ length: 1 + int(3) }, () => repeated(atom(depth))).join("") + pick(["", "", "", `|${letter()}`]);
    const bound = () => pick(["1", "2147483647", "2147483648", "99999999999999999999"]);
    const pattern = pick([
      () => sequence(2),
      () => sequence(2),
      () => `(?<is>${pick(["a", "Z", "é", "-"])})\\k<is>${sequence(1)}`,
      () => `s{0,${bound()}}`,
      () => `[s{2,1}]{1,${bound()}}`,
    ])();
    const flags = pick(["i", "i", "i", "ig", "", "iu", "iv"]);
    const source = many(8, letter).join("");
    try {
      RegExp(pattern, flags);
    } catch {
      return [[pattern, flags, source], null];
    }
    return [
      [pattern, flags, source],
      [...source.matchAll(new RegExp(pattern, flags.includes("g") ? flags : `${flags}g`))].map((match) => [
        match.index,
        ...[...match].map((group) => group ?? null),
      ]),
    ];
  },
  // Repeated groups within repeated groups.
  repeated: () => {
    const atom = (depth) =>
      depth > 0 && random() < 0.6
        ? `${pick(["(", "(?:", "(?:", "(?:", "(?=", "(?!"])}${either(depth - 1)})`
        : pick(["a", "b", "c", "ab", "[ab]", ".", "🎉"]);
    const group = (atom) => (atom.length > 1 && !/^[([]/.test(atom) ? `(?:${atom})` : atom);
    const times = (atom) =>
      atom.startsWith("(?=") || atom.startsWith("(?!")
        ? atom
        : group(atom) + pick(["", "", "?", "*", "+", "{1,2}", "{2}", "??", "*?", "{0,2}"]);
    const sequence = (depth) => Array.from({ length: 1 + int(3) }, () => times(atom(depth))).join("");
    const either = (depth) => sequence(depth) + (random() < 0.3 ? `|${sequence(depth)}` : "");
    const pattern = pick(["", "^"]) + sequence(2) + pick(["", "$"]);
    const flags = pick(["", "", "u", "i"]);
    // With `u` V8 finds empty matches between the halves of a character, which this crate does not.
    const source = many(6, () => pick(["a", "b", "c", "a", "b", "c", flags === "u" ? "a" : "🎉"])).join("");
    return [
      [pattern, flags, source],
      [...source.matchAll(new RegExp(pattern, `${flags}g`))].map((match) => [
        match.index,
        ...[...match].map((group) => group ?? null),
      ]),
    ];
  },
};

for (const [name, make] of Object.entries(FUNCTIONS)) {
  const lines = Array.from({ length: count }, () => JSON.stringify(make()));
  writeFileSync(join(out, `${name}.jsonl`), `${lines.join("\n")}\n`);
}
