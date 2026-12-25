// What workflow expressions answer, over one context: expressions written by hand, and ones made up
// from the grammar so that every operator and function meets every kind of value.
import { checkExpression, evaluateExpression, pathGet } from "@orrery/core";

const CONTEXT = {
  n: 3,
  zero: 0,
  neg: -2.5,
  big: 123456789012345680000,
  s: "Straße İ",
  digits: " 12 ",
  empty: "",
  yes: true,
  no: false,
  nil: null,
  list: [3, "3", null, true, [1, 2], { a: 1 }],
  nums: [10, 9, 1],
  none: [],
  obj: { a: 1, b: { c: ["x", "y"] }, "d-e": 2, 10: "ten", 2: "two" },
  bare: {},
  rows: [{ k: "v", n: 1 }, { k: null }, 5, {}],
  vars: { "with space": 1, length: 7 },
};

const names = Object.keys(CONTEXT);
const literals =
  "0 1 -1 1.5 0.1 2 10 100000000000000000000000 '' 'a' 'b' \"x\" '3' '[a-z]+' '(' 'é' '\\n' '\\u0041' true false null undefined [] [1,2] [[]] ['a',null]".split(
    " ",
  );
const members = [
  ".a",
  ".b.c",
  ".length",
  "[0]",
  "[1]",
  "['a']",
  "['d-e']",
  "[-1]",
  "['constructor']",
  ".missing.deeper",
  "[n]",
];
const binary = "== != < <= > >= + - * / % && || and or in contains matches startsWith endsWith".split(" ");
const functions = {
  len: 1, exists: 1, empty: 1, default: 2, str: 1, num: 1, bool: 1, lower: 1, upper: 1, trim: 1, json: 1, keys: 1,
  values: 1, first: 1, last: 1, join: 2, count: 2, pluck: 2, all: 1, any: 1, min: 2, max: 2,
}; // prettier-ignore

const written = [
  "range(3)",
  "range(2.7)",
  "range(-1)",
  "range('2')",
  "range()",
  "min()",
  "max([])",
  "min(1, [2, [3]])",
  "count(list, 3)",
  "count(nums)",
  "pluck(rows, 'k')",
  "join(list)",
  "join(list, '-')",
  "not yes",
  "!!none",
  "- 'x'",
  "-0",
  "1 / 0",
  "0 / 0",
  "5 % -3",
  "-5 % 3",
  "0.1 + 0.2",
  "1 +",
  "(1",
  "[1,",
  "foo(",
  "nofn(1)",
  "a..b",
  "'open",
  "1 2",
  "yes ? 1",
  "yes ? no ? 1 : 2 : 3",
  "n in [1,2,3] and s contains 'ß'",
  "s matches '^S.*İ$'",
  "s matches '('",
  "vars['with space']",
  "vars.length",
  "'abc'[1]",
  "'abc'.length",
  "obj[10]",
  "keys(obj)",
  "values(obj)",
  "json(obj)",
  "str(list)",
  "lower(s)",
  "upper(s)",
  "trim(digits)",
  "num(digits)",
  "num('0x1f')",
  "num('1e3')",
  "num('')",
  "num(none)",
  "num(obj)",
  "obj + 1",
  "nil + 1",
  "missing + 1",
  "nil + 'a'",
  "'10' < '9'",
  "10 < '9'",
  "nil >= 0",
  "missing >= 0",
  "nil == missing",
  "none == none",
  "@",
  "#",
  "",
  "   ",
  "1 = 1",
  "a & b",
  "\u00a0n\ufeff",
];

function made(random) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  const value = () => {
    const one = random() < 0.55 ? pick(names) : pick(literals);
    return random() < 0.25 ? one + pick(members) : one;
  };
  const make = (depth) => {
    const roll = random();
    if (depth === 0 || roll < 0.2) return value();
    if (roll < 0.6) return `${make(depth - 1)} ${pick(binary)} ${make(depth - 1)}`;
    if (roll < 0.66) return `${pick(["!", "not ", "-"])}${make(depth - 1)}`;
    if (roll < 0.72) return `(${make(depth - 1)})`;
    if (roll < 0.77) return `${make(depth - 1)} ? ${make(depth - 1)} : ${make(depth - 1)}`;
    if (roll < 0.8) return `[${make(depth - 1)}, ${make(depth - 1)}]`;
    if (roll < 0.83) return `(${make(depth - 1)})${pick(members)}`;
    const name = pick(Object.keys(functions));
    return `${name}(${Array.from({ length: functions[name] }, () => make(depth - 1)).join(", ")})`;
  };
  return make(1 + Math.floor(random() * 3));
}

function* expressions({ random }) {
  for (const input of written) yield { name: JSON.stringify(input), input };
  for (let i = 0; i < 700; i++) yield { input: made(random) };
}

// Text that is nearly an expression: characters taken out of, put into and swapped in a real one.
function* broken({ random }) {
  const noise = "()[].,?:'\"\\!=<>&|+-*/% \n1ae_$é{}";
  for (let i = 0; i < 300; i++) {
    const text = [...made(random)];
    for (let k = 1 + Math.floor(random() * 3); k > 0; k--) {
      const at = Math.floor(random() * (text.length + 1));
      text.splice(
        at,
        Math.floor(random() * 2),
        ...(random() < 0.7 ? [noise[Math.floor(random() * noise.length)]] : []),
      );
    }
    yield { input: text.join("") };
  }
}

const walked = [
  ...["", ".", "n", "obj.a", "obj.b.c[1]", "obj.b.c.1", "obj.b.c[01]", "obj.10", "obj..a", ".obj.a.", "list[5].a"],
  ...["list.length", "none.length", "list[4].length", "obj.b.c.length", "s.length", "obj.length", "list.length.a"],
  ...["list.-1", "list[9]", "list.1.0", "nil.a", "missing.a", "obj.constructor", "list.__proto__", "n.a", "obj[d-e]"],
  ...["obj.d-e", "list[4][1]", "list[4", "list]", "nums[ 1 ]", "list.Length", "list[5]a", "obj.b.c[length]"],
].map((input) => ({ name: JSON.stringify(input), input }));

export default {
  context: { run: () => CONTEXT, cases: [{ name: "context" }] },
  evaluate: { run: (source) => evaluateExpression(source, CONTEXT), cases: expressions },
  check: { run: checkExpression, cases: broken },
  // A dotted path into an artifact's data.
  path: { run: (path) => pathGet(CONTEXT, path), cases: walked },
};
