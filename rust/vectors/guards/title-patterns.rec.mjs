// What a title pattern matches, and which patterns are refused: `new RegExp(pattern)` and `exec`, over patterns
// put together at random, broken ones and ones with characters outside the BMP or half of one included.
// A permission rule's `titlePattern` is compiled without flags; other patterns use `i` and `u`.
import { drawn } from "./rules.mjs";

const ATOMS = [
  "a",
  "b",
  "Z",
  "0",
  "_",
  "-",
  " ",
  ".",
  "/",
  "🚀",
  "é",
  "\ud83d",
  "\ude80",
  "🎉",
  "\\ud83d\\ude80",
  "\\ud83d",
  "\\u00e9",
  "\\.",
  "\\d",
  "\\w",
  "\\W",
  "\\s",
  "\\S",
  "\\D",
  "\\n",
  "\\$",
  "\\(",
  "\\x41",
  "\\cA",
  "\\0",
  "\\1",
  "\\-",
  "\\u{1F680}",
  "\\k<n>",
  "[a-c]",
  "[^a]",
  "[🚀]",
  "[^🚀]",
  "[\ud83d-\ude80]",
  "[a-",
  "]",
  "[]",
  "[^]",
  "[\\b]",
  "[\\w-]",
  "[b-a]",
  "[\\d-z]",
  "[.*+?]",
];
const ASSERTIONS = ["^", "$", "\\b", "\\B"];
const QUANTIFIERS = [
  "*",
  "+",
  "?",
  "*?",
  "+?",
  "??",
  "{2}",
  "{1,2}",
  "{0,}",
  "{2,1}",
  "{,2}",
  "{",
  "}",
  "{a}",
  "{1",
  "**",
  "{2}{2}",
  "+*",
];
const GROUPS = ["(", "(?:", "(?=", "(?!", "(?<=", "(?<!", "(?<n>", "(?<é>", "(?"];
const TEXTS = [
  "a",
  "b",
  "ab",
  "abc",
  "Z",
  "0",
  "_",
  "-",
  " ",
  ".",
  "/",
  "🚀",
  "é",
  "\ud83d",
  "\ude80",
  "🎉",
  "🚀🚀",
  "$",
  "(",
  "A",
  "\n",
  "{2}",
  "{a}",
  "\u0001",
  "\0",
  "rm",
  "u{1F680}",
];

// Pieces of escapes, classes, names and bounds, which fit together only by chance.
const PIECES = [
  ..."\\\\\\\\u{}+0124789dDk<>()[]-^$*?+,|./axAZz_ c&\0\n\u2028",
  ...[
    "\\ud83d",
    "\\ud83d",
    "\\ude80",
    "\\u{",
    "\\u",
    "\\u+",
    "\\x",
    "\\c",
    "\\k",
    "\\k<n>",
    "(?<n>",
    "(?<\\u006e>",
    "(?<\\u{6e}🚀>",
    "(?<𝐀>",
    "\\k<\\u{1d400}>",
    "(?:",
    "(?=",
    "(?!",
    "(?<=",
    "(?<!",
  ],
  ...[
    "[^",
    "[a-",
    "&&",
    "--",
    "41",
    "0041",
    "{1F680}",
    "\\w",
    "\\S",
    "\\d",
    "\\b",
    "\\B",
    "\\p{L}",
    "\\0",
    "\\1",
    "\\2",
    "\\8",
    "\\-",
  ],
  ...["é", "🚀", "\ud83d", "\ude80"],
];
const RARE = [
  ..."aAuck\\n{}xzZ_ -]48Bb<>,/éÉ\0\u0001\u0007\u0011\u000b\n\u2028",
  ...["🚀", "\ud83d", "\ude80", "k<n>", "u{41}", "0041", "+041", "c1", "p{L}"],
];

/** With `u`, V8 finds what matches nothing, such as `\B`, between the halves of a character, where the standard never looks. */
const known = (source, flags) =>
  flags.includes("u") ? source.replaceAll("\\B", "\\b").replace(/\(\?(<?)!/g, "(?$1=") : source;

const pieces = (d) => {
  let source = "";
  do source += d.pick(PIECES);
  while (source.length < 40 && d.often(0.85));
  const flags = d.pick(["", "", "", "i", "u", "iu"]);
  const texts = [0, 1, 2, 3].map(() => d.some(5, () => d.pick(RARE)).join(""));
  return { pattern: known(source, flags), flags, texts };
};

function pattern(d, depth = 0) {
  let out = "";
  do {
    if (d.often(0.18)) out += d.pick(ASSERTIONS);
    else if (depth < 2 && d.often(0.2)) out += d.pick(GROUPS) + pattern(d, depth + 1) + (d.often(0.95) ? ")" : "");
    else out += d.pick(ATOMS);
    if (d.often(0.3)) out += d.pick(QUANTIFIERS);
    if (d.often(0.08)) out += "|";
  } while (d.often(0.6));
  return out;
}

const made = (d) => {
  const texts = [0, 1, 2, 3].map(() => d.some(4, () => d.pick(TEXTS)).join(""));
  // Often a title quoted, which is how an "always" answer becomes a rule.
  const quoted = `^${texts[0].replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`;
  const flags = d.pick(["", "", "", "", "i", "u", "iu"]);
  let source = d.often(0.12) ? quoted : pattern(d);
  // Only the newest engines take one name twice, or `(?i:`.
  let named = 0;
  source = source.replace(/\(\?<(n|é)>/g, (group) => (named++ === 0 ? group : "(?:"));
  // With `u`, V8 finds what matches nothing, such as `\B`, between the halves of a character, where the
  // standard never looks.
  if (flags.includes("u")) source = source.replaceAll("\\B", "\\b").replace(/\(\?(<?)!/g, "(?$1=");
  return { pattern: source, flags, texts };
};

/** What `new RegExp(pattern, flags)` finds in each text. */
function run({ pattern, flags, texts }) {
  let regexp;
  try {
    regexp = new RegExp(pattern, flags);
  } catch (error) {
    return { refused: error.name };
  }
  return texts.map((text) => {
    const found = regexp.exec(text);
    return found && [found.index, ...Array.from(found, (group) => group ?? null)];
  });
}

export default {
  exec: {
    run,
    cases: drawn(Number(process.env.CASES ?? 4_000), made, [
      { pattern: "^🚀 Deploy prod$", flags: "", texts: ["🚀 Deploy prod", "🚀 Deploy", "Deploy prod"] },
      { pattern: "^rm\\b*", flags: "", texts: ["unlink x"] },
      { pattern: "\\B{2}", flags: "", texts: ["ab"] },
      { pattern: "^\\ud83d*$", flags: "", texts: ["", "a", "\ud83d"] },
    ]),
  },
  pieces: {
    run,
    cases: drawn(Number(process.env.CASES ?? 4_000), pieces, [
      { pattern: "\\ud83d\\u{1F680}*?$", flags: "iu", texts: ["\ud83d🚀🚀", "🚀", "\ud83d", "\ud83d\ud83d"] },
      { pattern: "\\ud83d\\u0041", flags: "u", texts: ["\ud83dA", "\ud83d0041", "🚀A", "A"] },
      { pattern: "\\ud83d\\u", flags: "u", texts: ["\ud83du"] },
      { pattern: "(?<n>a)[\\k<n>]", flags: "", texts: ["ak"] },
      { pattern: "[\\k<n>](?<n>a)", flags: "", texts: ["ka"] },
      { pattern: "[(?<n>a)\\k]", flags: "", texts: ["k"] },
      { pattern: "\\u+041", flags: "", texts: ["A", "uu041", "u+041"] },
      { pattern: "\\u+041", flags: "u", texts: ["A"] },
      { pattern: "\\u{+41}", flags: "u", texts: ["A"] },
      { pattern: "(?<\\u{61}>.)\\k<a>", flags: "", texts: ["bb", "bc"] },
      { pattern: "(?<𝐀>.)\\k<\\ud835\\udc00>", flags: "", texts: ["bb", "bc"] },
      { pattern: "(?<a\\u003e.)", flags: "", texts: ["b"] },
      { pattern: "(?<a\\u+062>.)", flags: "", texts: ["b"] },
    ]),
  },
};
