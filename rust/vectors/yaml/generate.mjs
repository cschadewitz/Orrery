// Records what the npm `yaml` package answers, for the orrery-yaml crate.
//
//   node rust/vectors/yaml/generate.mjs [cases per kind] [seed] [output directory] [directory of YAML files]
//
// `cargo test -p orrery-yaml` checks the committed files. To fuzz, write many cases elsewhere and
// point ORRERY_YAML_VECTORS at them:
//
//   node rust/vectors/yaml/generate.mjs 20000 7 /tmp/yaml . && ORRERY_YAML_VECTORS=/tmp/yaml cargo test -p orrery-yaml --test vectors
//
// With a directory of YAML files, documents are also made by damaging those.
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

const require = createRequire(new URL("../../../packages/daemon/package.json", import.meta.url));
const YAML = require("yaml");

const count = Number(process.argv[2] ?? 250);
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
const chance = (p) => random() < p;

// --- what is compared

function encode(value, parents = []) {
  if (value === undefined) return { $u: 1 };
  if (typeof value === "symbol") return { $y: 1 };
  if (typeof value === "number")
    return Object.is(value, -0) || !Number.isFinite(value)
      ? { $n: Object.is(value, -0) ? "-0" : String(value) }
      : value;
  if (value === null || typeof value !== "object") return value;
  if (parents.includes(value)) throw new Error("Converting circular structure to JSON");
  const inside = [...parents, value];
  if (Array.isArray(value)) return value.map((item) => encode(item, inside));
  if (value instanceof Date) return { $d: value.getTime() };
  if (Buffer.isBuffer(value)) return { $b: value.toString("base64") };
  if (value instanceof Map) return { $m: [...value].map(([k, v]) => [encode(k, inside), encode(v, inside)]) };
  if (value instanceof Set) return { $s: [...value].map((v) => encode(v, inside)) };
  return { $o: Object.entries(value).map(([k, v]) => [k, encode(v, inside)]) };
}

function decode(value) {
  if (value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) return value.map(decode);
  if ("$u" in value) return undefined;
  if ("$n" in value) return Number(value.$n);
  if ("$d" in value) return new Date(value.$d ?? NaN);
  if ("$b" in value) return Buffer.from(value.$b, "base64");
  if ("$m" in value) return new Map(value.$m.map(([k, v]) => [decode(k), decode(v)]));
  if ("$s" in value) return new Set(value.$s.map(decode));
  return Object.fromEntries(value.$o.map(([k, v]) => [k, decode(v)]));
}

function byteOffsets(text) {
  const offsets = [0];
  for (const char of text) {
    const bytes = Buffer.byteLength(char);
    const last = offsets[offsets.length - 1];
    if (char.length === 2) offsets.push(last + bytes);
    offsets.push(last + bytes);
  }
  return (at) => offsets[at] ?? offsets[offsets.length - 1] + (at - text.length);
}

function describe(node, at) {
  if (YAML.isPair(node)) return { k: describe(node.key, at), v: describe(node.value, at) };
  if (!YAML.isNode(node)) return { raw: encode(node) };
  const kind = YAML.isScalar(node)
    ? {
        s: encode(node.value),
        style: node.type,
        source: node.source,
        format: node.format,
        digits: node.minFractionDigits,
      }
    : YAML.isAlias(node)
      ? { alias: node.source }
      : { [YAML.isMap(node) ? "map" : "seq"]: node.items.map((item) => describe(item, at)), flow: node.flow };
  return {
    ...kind,
    comment: node.comment || undefined,
    before: node.commentBefore || undefined,
    space: node.spaceBefore || undefined,
    anchor: YAML.isAlias(node) ? undefined : node.anchor,
    tag: YAML.isAlias(node) ? undefined : node.tag,
    range: node.range?.map(at),
    token: node.srcToken && [node.srcToken.type, at(node.srcToken.offset), node.srcToken.items?.length ?? 0],
  };
}

const attempt = (make) => {
  try {
    return { ok: make() };
  } catch (error) {
    return { error: error.message };
  }
};

const problems = (list, at) =>
  list.map((error) => [error.code, error.message, at(error.pos[0]), error.linePos?.[0].line, error.linePos?.[0].col]);

const written = (document, lineWidth) => ({
  text: attempt(() => document.toString({ lineWidth })),
  js: attempt(() => encode(document.toJS())),
});

function edit(document, [name, path, value]) {
  const node = () => document.getIn(path, true);
  switch (name) {
    case "set":
      return document.setIn(path, decode(value)) ?? null;
    case "node":
      return document.setIn(path, document.createNode(decode(value))) ?? null;
    case "delete":
      return document.deleteIn(path);
    case "push": {
      const at = node();
      if (YAML.isMap(at)) at.items.push(document.createPair("pushed", decode(value)));
      else if (YAML.isSeq(at)) at.items.push(document.createNode(decode(value)));
      else return false;
      return true;
    }
    default: {
      const at = node();
      if (!YAML.isNode(at)) return false;
      if (YAML.isAlias(at) && ["anchor", "tag"].includes(name)) return false;
      if (["flow"].includes(name) && !YAML.isCollection(at)) return false;
      if (["type"].includes(name) && !YAML.isScalar(at)) return false;
      at[name] = value;
      return true;
    }
  }
}

function documentCase(text, lineWidth, edits) {
  const at = byteOffsets(text);
  const document = YAML.parseDocument(text, { logLevel: "error", keepSourceTokens: true });
  const answer = {
    errors: problems(document.errors, at),
    warnings: problems(document.warnings, at),
    contents: describe(document.contents, at),
    comment: document.comment || undefined,
    before: document.commentBefore || undefined,
    range: document.range.map(at),
    first: written(document, lineWidth),
  };
  if (edits.length) {
    answer.edits = edits.map((change) => attempt(() => edit(document, change)));
    answer.second = written(document, lineWidth);
  }
  return [[text, lineWidth, edits], answer];
}

// --- text

const CHARS = [
  ..."abcXYZ019 _-./\\\"'{}[]:,#&*!|>%@`?~=<$+()^;\n\t",
  "é",
  "\u00a0",
  "\u0085",
  "\ufeff",
  "\u2028",
  "字",
  "🎉",
  "\u0007",
  "\u007f",
  "\r",
];
const WORDS = [
  ...["a", "b", "key", "value", "name", "some text", "two  spaces", "x: y", "a #b", "a#b", "- item", "-", "?", "? q"],
  ...[
    "",
    " ",
    "  lead",
    "trail ",
    "\ttab",
    "true",
    "True",
    "false",
    "null",
    "Null",
    "~",
    "yes",
    "no",
    "on",
    "off",
    "y",
  ],
  ...["0", "-0", "+1", "12", "0x1F", "0o17", "017", "0b11", "1_000", "1e3", "1.50", "-.5", ".5", "1.", ".inf", "-.INF"],
  ...[".nan", "1:30", "1:30:15.5", "2001-12-14", "2001-12-14t21:59:43.10-05:00", "2001-12-14 21:59:43.10 -5", "<<"],
  ...["%YAML 1.2", "---", "...", "--- a", "it's", 'say "hi"', "both ' and \"", "[a, b]", "{a: b}", "a, b", "*a", "&a"],
  ...["!!str", "@at", "`tick`", "a: ", "a:", ":a", "http://x.y/z", "line\nbreak", "two\n\nbreaks", "end\n", "end\n\n"],
  ...[
    "\nstart",
    " x\ny",
    "x \ny",
    "x\n y",
    "x\n\ty",
    "字 word 🎉",
    "\u0085",
    "a\u2028b",
    "\u0007",
    "back\\slash",
    "$&",
    "$1",
  ],
  "a long line of words that goes on for a while so that the writer has to fold it somewhere near the limit",
  "long lines\n  with more indented text that also goes on for quite a while and has to be folded or kept as it is\nand after it",
  "averyveryveryveryveryveryveryveryveryveryveryveryveryveryveryveryveryveryverylongwordwithoutaspace and more",
  'quoted "text" that is long enough to be folded\nwith a line break, an escape \\ and a tab \t in it, and more words after',
];
const soup = (max) => many(max, () => pick(CHARS)).join("");
const prose = (max) => many(max, () => pick(["word", "a", "longer-word", "x", "字", "it's", "#1", "1."])).join(" ");
const string = () =>
  chance(0.5)
    ? pick(WORDS)
    : pick([
        () => soup(12),
        () => prose(30),
        () => many(4, () => pick([prose(20), "  " + prose(8), "", "\t" + prose(3), pick(WORDS)])).join("\n"),
        () => pick(WORDS) + pick([" ", "\n", ": ", "", " #"]) + pick(WORDS),
      ])();

const number = () =>
  pick([
    () => int(200) - 100,
    () => (int(20001) - 10000) / 10 ** int(6),
    () => random() * 10 ** (int(60) - 30),
    () => pick([0, -0, NaN, Infinity, -Infinity, 1e21, 1e-7, 5e-324, 2 ** 53, 1.5, 100]),
  ])();

function value(depth = 0) {
  const kind = int(depth > 3 ? 7 : 11);
  if (kind === 0) return chance(0.3) ? undefined : null;
  if (kind === 1) return chance(0.5);
  if (kind === 2) return number();
  if (kind <= 6) return string();
  if (kind <= 8) return many(4, () => value(depth + 1));
  return Object.fromEntries(many(4, () => [pick([string(), String(int(20)), pick(WORDS), "a"]), value(depth + 1)]));
}

// --- documents

const comment = () => pick(["# comment", "#", "# ", "#no space", "#  two", "# a: b", "# 字"]);
const blank = () => pick(["", "", "", " ", "\n", "  \n"]);
const props = () =>
  chance(0.12)
    ? pick([
        "&a ",
        "&b ",
        "&anchor-1 ",
        "!!str ",
        "!!int ",
        "!!float ",
        "!!null ",
        "!!bool ",
        "!local ",
        "! ",
        "!!map ",
      ]) + (chance(0.2) ? pick(["&a ", "!!str ", "!t "]) : "")
    : chance(0.04)
      ? pick([
          "!!set ",
          "!!omap ",
          "!!pairs ",
          "!!seq ",
          "!!binary ",
          "!!timestamp ",
          "!!merge ",
          "!<tag:x.y> ",
          "!e!t ",
          "&a\n",
          "!!map\n",
        ])
      : "";

function flowScalar() {
  return pick([
    () =>
      pick([
        "a",
        "b",
        "key",
        "value",
        "some text",
        "true",
        "null",
        "~",
        "12",
        "1.50",
        "0x1F",
        "1e3",
        ".inf",
        "-1",
        "a b\n  c",
      ]),
    () => pick(["*a", "*b", "*anchor-1", "*a "]),
    () => JSON.stringify(string()).replace(/\\n/g, () => pick(["\\n", "\n  ", "\\\n   ", "\n\n  "])),
    () => `'${string().replace(/'/g, "''")}'`,
    () =>
      `"${pick(["\\x41", "\\u00e9", "\\U0001F389", "\\ud83d\\ude00", "\\ud83d", "\\q", "\\ ", "a\\\n  b", "\\N\\_\\L\\P\\0\\e", "\\xZZ", "\\u12"])}"`,
    () => pick(WORDS),
  ])();
}

function flow(depth) {
  if (depth > 2 || chance(0.5)) return props() + flowScalar();
  const separator = () => pick([", ", ",", ", ", " , ", ",\n  ", `, ${comment()}\n  `, ` ${comment()}\n  , `]);
  const list = (make) => {
    let text = "";
    const items = many(4, make);
    items.forEach((item, i) => (text += item + (i < items.length - 1 || chance(0.15) ? separator() : "")));
    return text;
  };
  const colon = () => pick([": ", ": ", ":", " : ", ":\n    ", ` ${comment()}\n  : `]);
  const pair = () =>
    chance(0.1)
      ? flow(depth + 1)
      : (chance(0.1) ? "? " : "") + flow(depth + 1) + colon() + (chance(0.9) ? flow(depth + 1) : "");
  const pad = () => pick(["", " ", "\n  ", ` ${comment()}\n  `, ""]);
  return chance(0.5)
    ? `${props()}[${pad()}${list(() => (chance(0.2) ? pair() : flow(depth + 1)))}${pad()}]`
    : `${props()}{${pad()}${list(pair)}${pad()}}`;
}

function blockScalar(indent) {
  const header =
    pick(["|", ">"]) + pick(["", "", "", "-", "+", "2", "2-", "-1", "+2", "3"]) + (chance(0.1) ? ` ${comment()}` : "");
  const lines = many(5, () =>
    pick(["text", "more text", "  indented", "", "", " one", "\ttab", "# not a comment", "a: b", "- x", prose(25)]),
  );
  return `${header}\n${lines.map((line) => (line ? indent + line : pick(["", "", indent, " "]))).join("\n")}\n`;
}

/** Text that starts right after an indicator and ends with a line break. */
function block(indent, depth) {
  const end = () =>
    (chance(0.12) ? ` ${comment()}` : "") +
    "\n" +
    (chance(0.08) ? blank() + "\n" : "") +
    (chance(0.08) ? `${pick([indent, "", `${indent}  `])}${comment()}\n` : "");
  if (depth > 3 || chance(0.35)) return ` ${flow(1)}${end()}`;
  if (chance(0.15)) return ` ${props()}${blockScalar(indent || " ")}`;
  if (chance(0.12)) return end();
  if (chance(0.12)) return ` ${flow(0)}${end()}`;
  const step = pick(["  ", "  ", "  ", " ", "    "]);
  const lead = props();
  const items = () => (chance(0.5) ? map(indent, depth + 1, step) : seq(indent, depth + 1, step));
  return (lead ? ` ${lead.trimEnd()}` : "") + end() + items();
}

function map(indent, depth, step) {
  let text = "";
  const keys = many(4, () => 0).length + 1;
  for (let i = 0; i < keys; i++) {
    const key = chance(0.85)
      ? pick(["a", "b", "c", "key", "name", "k1", "k2", "'q'", '"d q"', "1", "字", "<<"])
      : props() + flowScalar();
    text += indent;
    if (chance(0.06)) {
      text += `?${block(indent + step, depth + 1)}`;
      if (chance(0.7)) text += `${indent}:${block(indent + step, depth + 1)}`;
    } else text += `${key}:${block(indent + step, depth)}`;
  }
  return text;
}

function seq(indent, depth, step) {
  let text = "";
  const items = many(4, () => 0).length + 1;
  for (let i = 0; i < items; i++) {
    text += `${indent}-`;
    if (depth < 3 && chance(0.3)) {
      const inner = `${indent}  `;
      text += ` ${(chance(0.7) ? map(inner, depth + 1, step) : seq(inner, depth + 1, step)).slice(inner.length)}`;
    } else text += block(indent + step, depth + 1);
  }
  return text;
}

function yaml() {
  let text = "";
  if (chance(0.06)) text += "\ufeff";
  if (chance(0.15)) text += `${comment()}\n${blank()}`;
  if (chance(0.08))
    text += pick([
      "%YAML 1.1\n---",
      "%YAML 1.2\n---",
      "%YAML 1.1\n---",
      "%TAG !e! tag:e.x,2000:\n---",
      "%FOO bar\n---",
      "%YAML 1.3\n---",
      "%TAG ! x:\n---",
    ]);
  else if (chance(0.1)) text += "---";
  if (text.endsWith("---")) text += pick(["\n", "\n", " ", ` ${comment()}\n`]);
  text += pick([
    () => map("", 0, "  "),
    () => map("", 0, "  "),
    () => map("", 0, "  "),
    () => seq("", 0, "  "),
    () => flow(0) + "\n",
    () => props() + blockScalar(pick(["", "  "])),
    () => props() + flowScalar() + pick(["", "\n"]),
  ])();
  if (chance(0.1))
    text += pick(["...\n", "---\nsecond: doc\n", "... # end\n", "# last\n", "\n\n# last\n", "...\n# after\n", "---\n"]);
  if (chance(0.05)) text = text.replace(/\n/g, "\r\n");
  return text;
}

const corpus = [];
function collect(directory) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (["node_modules", ".git", "target", "dist"].includes(entry.name)) continue;
    const path = join(directory, entry.name);
    if (entry.isDirectory()) collect(path);
    else if (/\.ya?ml$/.test(entry.name)) {
      const text = readFileSync(path, "utf8");
      if (text.length < 20_000) corpus.push(text);
    }
  }
}
if (process.argv[5]) collect(process.argv[5]);

function damage(text) {
  for (let i = int(4); i > 0; i--) {
    const at = int(text.length + 1);
    const to = Math.min(text.length, at + int(8));
    text = pick([
      () => text.slice(0, at) + pick(CHARS) + text.slice(at),
      () => text.slice(0, at) + text.slice(to),
      () =>
        text.slice(0, at) +
        pick(["\n", "  ", "- ", ": ", " #c", "\n# c\n", "&a ", "*a", "!!str ", "? ", ", ", '"', "'", "|\n"]) +
        text.slice(at),
      () => text.slice(0, at) + text.slice(at, to) + text.slice(at),
      () => text.slice(0, to),
    ])();
  }
  // Half of a surrogate pair cannot come out of a file.
  return Buffer.from(text).toString();
}

const lineWidth = () => pick([80, 80, 80, 0, 40, 21, 10, 120]);

function paths(document) {
  const found = [[]];
  const walk = (node, path) => {
    if (YAML.isMap(node))
      for (const pair of node.items) {
        const key = YAML.isScalar(pair.key) ? pair.key.value : undefined;
        if (typeof key !== "string" && typeof key !== "number") continue;
        if (typeof key === "number" && (Object.is(key, -0) || !Number.isFinite(key))) continue;
        found.push([...path, key]);
        walk(pair.value, [...path, key]);
      }
    if (YAML.isSeq(node))
      node.items.forEach((item, i) => {
        found.push([...path, i]);
        walk(item, [...path, i]);
      });
  };
  walk(document.contents, []);
  return found;
}

function edits(text) {
  const known = paths(YAML.parseDocument(text, { logLevel: "error" }));
  return many(5, () => {
    const path = [...pick(known)];
    if (chance(0.3)) path.push(pick(["new", "a", 0, 1, 3, "2", "字"]));
    if (chance(0.1)) path.push(pick(["deep", 0]));
    return pick([
      () => ["set", path, encode(value(2))],
      () => ["set", path, encode(value(4))],
      () => ["node", path, encode(value(1))],
      () => ["delete", path],
      () => ["push", path, encode(value(2))],
      () => ["comment", path, pick([" note", " two\n lines", "", " ", "x"])],
      () => ["commentBefore", path, pick([" note", " two\n lines", "", "\n x", " \n"])],
      () => ["spaceBefore", path, chance(0.7)],
      () => ["type", path, pick(["PLAIN", "QUOTE_DOUBLE", "QUOTE_SINGLE", "BLOCK_LITERAL", "BLOCK_FOLDED"])],
      () => ["flow", path, chance(0.5)],
      () => ["anchor", path, pick(["a", "b", "new", "bad anchor"])],
      () => [
        "tag",
        path,
        pick(["!t", "tag:yaml.org,2002:str", "tag:yaml.org,2002:int", "tag:yaml.org,2002:set", "x,y"]),
      ],
    ])();
  });
}

const KINDS = {
  document: () => {
    const text = Buffer.from(yaml()).toString();
    return documentCase(text, lineWidth(), edits(text));
  },
  damaged: () => {
    const text = damage(corpus.length && chance(0.5) ? pick(corpus) : yaml());
    return documentCase(text, lineWidth(), chance(0.5) ? edits(text) : []);
  },
  soup: () => {
    const text = Buffer.from(
      many(14, () =>
        chance(0.6)
          ? pick(CHARS)
          : pick(["\n", "\n  ", "- ", ": ", "a", "&a ", "*a ", "? ", "!!str ", " #", "|", ">", "---", "..."]),
      ).join(""),
    ).toString();
    return documentCase(text, lineWidth(), []);
  },
  stringify: () => {
    const input = value();
    const width = lineWidth();
    return [[encode(input), width], attempt(() => new YAML.Document(input).toString({ lineWidth: width }))];
  },
};

for (const [name, make] of Object.entries(KINDS)) {
  const lines = Array.from({ length: count }, () => JSON.stringify(make()));
  writeFileSync(join(out, `${name}.jsonl`), `${lines.join("\n")}\n`);
}
