// Random YAML texts of the kind that people keep, for recorders in this folder: comments in every
// place, block and flow collections, other line ends, anchors, odd keys, and no last line break.

export function chooser(random) {
  const int = (n) => Math.floor(random() * n);
  const chance = (p) => random() < p;
  const pick = (list) => list[int(list.length)];
  const many = (max, make) => Array.from({ length: int(max + 1) }, make);
  const key = () => pick(KEYS);

  /** A value that JSON holds; a scalar when `depth` is past the end. */
  function value(depth = 0) {
    const kind = int(depth > 3 ? 7 : 11);
    if (kind === 0) return null;
    if (kind === 1) return chance(0.5);
    if (kind === 2) return pick([0, 1, -1, 1.5, 100, 1e21, 1e-7, 2 ** 53, -0.25, int(1000)]);
    if (kind <= 6) return pick(STRINGS);
    if (kind <= 8) return many(3, () => value(depth + 1));
    return Object.fromEntries(many(3, () => [key(), value(depth + 1)]));
  }
  return { int, chance, pick, many, key, value };
}

const KEYS = [
  "id",
  "type",
  "hosts",
  "agents",
  "roles",
  "a",
  "b",
  "a.b",
  "a[0]",
  "0",
  "12",
  "true",
  "x y",
  "é",
  "~",
  "null",
  "-",
  "# c",
];
const STRINGS = [
  ...[
    "",
    " ",
    "a",
    "local",
    "some text",
    "true",
    "null",
    "~",
    "12",
    "1.0",
    "0x1F",
    "2001-12-14",
    "a: b",
    "a #b",
    "- x",
    "?",
  ],
  ...[
    "it's",
    'say "hi"',
    "back\\slash",
    "two\nlines",
    "end\n",
    "\nstart",
    "字 🎉",
    "a\u2028b",
    "\u0007",
    "\ttab",
    "trail ",
    "*a",
    "&a",
  ],
  ...[
    "%x",
    "@at",
    "`t`",
    "{a: b}",
    "[a]",
    "<<",
    "=",
    "http://x.example/y",
    "x".repeat(90),
    "many words ".repeat(12),
    "$&",
    "\r",
    "a\r\nb",
  ],
];
const PLAIN = [
  "a",
  "b",
  "local",
  "some text",
  "12",
  "1.50",
  "true",
  "null",
  "~",
  "é",
  "a#b",
  "http://x.example",
  "x-1",
  "0x1F",
  ".inf",
  "🎉",
];
const QUOTED = ['"a"', "'b'", '"a # b"', "'it''s'", '"two\\nlines"', '""', "''", '"\\u00e9"', '"{"', "', '"];
const COMMENTS = ["# note", "#", "# a: b", "#x", "# - item", "# 字 🎉", "#  two  "];

/** A mapping of a configuration's kind. A few of the texts do not parse, or have what an edit refuses. */
export function yamlText({ int, chance, pick, many }) {
  // Said once for a text, so that most texts have none of the rarer things.
  const comments = pick([0, 0.1, 0.35]);
  const blanks = pick([0, 0, 0.15]);
  const odd = pick([0, 0, 0, 0.12]);
  const flows = pick([0.1, 0.25, 0.6]);
  const tight = chance(0.25);
  const step = pick(["  ", "  ", "  ", "    ", " "]);

  const comment = () => (chance(comments) ? pick([" ", "  "]) + pick(COMMENTS) : "");
  const lines = (indent) => {
    let text = "";
    while (chance(comments / 2) || chance(blanks / 2))
      text += chance(0.6)
        ? `${pick([indent, indent, indent, "", `${indent}  `])}${pick(COMMENTS)}\n`
        : pick(["\n", "\n", "  \n"]);
    return text;
  };
  const props = () => (chance(odd) ? pick(["&a ", "&b ", "!!str ", "!local ", "!!map ", "!!seq "]) : "");
  const scalar = () =>
    props() + (chance(odd) ? pick(["*a", "*b", "|", ">-", "@", "- x"]) : pick(chance(0.7) ? PLAIN : QUOTED));
  const names = () => {
    const found = new Set(many(4, () => name()));
    return found.size ? [...found] : [name()];
  };
  const name = () =>
    chance(odd)
      ? pick(["<<", "? a", "a", "a", "&a k", "[a]", "''", "1", "!!str k"])
      : pick(["id", "type", "hosts", "agents", "roles", "a", "b", '"a.b"', '"a[0]"', "'0'", "é", "x y", "12", "k-1"]);

  function flow(depth) {
    if (depth > 2 || chance(0.6)) return chance(0.75) ? pick(PLAIN) : pick(QUOTED);
    const pad = pick(["", " "]);
    const comma = () => (chance(comments / 3) ? `, ${pick(COMMENTS)}\n      ` : pick([", ", ", ", ",", " , "]));
    const join = (items) => {
      let text = items.map((item, index) => (index ? comma() : "") + item).join("");
      if (items.length && chance(0.12)) text += pick([",", ", ", " ,"]);
      if (chance(comments / 4)) text += ` ${pick(COMMENTS)}\n      `;
      return text;
    };
    return chance(0.5)
      ? `[${pad}${join(many(3, () => flow(depth + 1)))}${pad}]`
      : `{${pad}${join([...new Set(many(3, name))].map((key) => `${key}: ${flow(depth + 1)}`))}${pad}}`;
  }

  /** What follows `key:` or `-`, up to and with its line break. */
  function below(indent, depth, inList) {
    if (chance(0.05)) return `${comment()}\n${lines(indent)}`;
    if (chance(0.06))
      return ` ${pick(["|", ">", "|-", ">+", "|2"])}${comment()}\n${indent}${step}one\n${indent}${step}two: # x\n`;
    if (depth > 3 || chance(0.4)) return ` ${scalar()}${comment()}\n${lines(indent)}`;
    if (chance(flows)) return ` ${props()}${flow(0)}${comment()}\n${lines(indent)}`;
    const lead = props().trimEnd();
    const head = `${lead ? ` ${lead}` : ""}${comment()}\n${lines(indent + step)}`;
    if (chance(0.5)) return head + list(!inList && tight ? indent : indent + step, depth + 1);
    return head + mapping(indent + step, depth + 1);
  }

  function mapping(indent, depth) {
    return names()
      .map((key) => `${indent}${key}:${below(indent, depth, false)}`)
      .join("");
  }

  function list(indent, depth) {
    return Array.from({ length: 1 + int(4) }, () => {
      if (chance(0.45)) return `${indent}- ${mapping(`${indent}  `, depth + 1).slice(indent.length + 2)}`;
      if (chance(0.06)) return `${indent}- ${list(`${indent}  `, depth + 2).slice(indent.length + 2)}`;
      return `${indent}-${below(indent, depth + 1, true)}`;
    }).join("");
  }

  let text = lines("") + (chance(0.05) ? pick(["---\n", "--- # start\n", "%YAML 1.2\n---\n"]) : "");
  text += pick([
    () => mapping("", 0),
    () => mapping("", 0),
    () => mapping("", 0),
    () => mapping("", 0),
    () => mapping("", 0),
    () => list("", 0),
    () => `${flow(0)}\n`,
  ])();
  if (chance(0.05)) text += pick(["...\n", "# last\n", "\n\n", "  # last\n", "---\nb: 1\n"]);
  if (chance(0.25)) text = text.replace(/\n+$/, "");
  if (chance(0.1)) text = text.replace(/\n/g, "\r\n");
  if (chance(0.02)) text = `\ufeff${text}`;
  return text;
}
