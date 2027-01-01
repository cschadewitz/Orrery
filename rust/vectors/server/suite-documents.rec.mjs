// A suite's file changed by its document: random texts of the kind that people keep, and what a person
// then does to the document. To look for differences, record many more cases for a while and do not
// commit them:
//
//   MORE_CASES=50 node --import tsx rust/tools/vectors.mjs record server/suite-documents
import { newSuiteText, readSuiteDocument, rewriteSuiteText } from "../../../packages/daemon/src/evals/document.js";
import { chooser, yamlText } from "../config/config-edits.mjs";

const times = (count) => count * Number(process.env.MORE_CASES ?? 1);
const isObject = (value) => typeof value === "object" && value !== null && !Array.isArray(value);
/** What the wire would bring of it. `undefined`: it holds itself, so no wire brings it. */
const sent = (document) => {
  try {
    return document && JSON.parse(JSON.stringify(document));
  } catch {
    return undefined;
  }
};

const COMMENTS = ["# note", "# a: b", "#x", "# 字 🎉", "#"];
const WORDS = ["a", "late", "gift", "é", "x-1", "ended", "polite", "z", "y"];
const TEXTS = [
  "Can I?",
  "'Where is my refund?'",
  '"two\\nlines"',
  "40",
  "true",
  "{ question: Can I return a gift? }",
  "[one, 'two', { id: a }]",
  "&v { q: 1 }",
  "*v",
  "",
];

/** A suite as somebody writes one by hand: lists of things with an id, comments, and text of several lines. */
function suiteText({ int, chance, pick, many }) {
  const comments = pick([0, 0.2, 0.5]);
  const step = pick(["  ", "  ", "    "]);
  const flush = chance(0.25);
  const after = () => (chance(comments) ? pick([" ", "   "]) + pick(COMMENTS) : "");
  const above = (indent) => (chance(comments / 2) ? `${indent}${pick(COMMENTS)}\n` : chance(0.05) ? "\n" : "");
  const block = (indent) => {
    const lines = many(3, () => pick(["Is it polite?", "", "  Is it short?", "x: y # no comment", "字 🎉"]));
    return `${pick(["|", "|", "|-", "|+", ">", ">-"])}${after()}\n${["First.", ...lines].map((l) => (l ? indent + l : l)).join("\n")}\n`;
  };
  const value = (indent) => (chance(0.25) ? ` ${block(indent + step)}` : ` ${pick(TEXTS)}${after()}\n`);
  const item = (indent, id) => {
    const inner = `${indent}  `;
    const fields = [`id: ${id}${after()}\n`];
    if (chance(0.5))
      fields.push(`vars:${after()}\n${inner}${step}question:${value(inner + step)}${inner}${step}days: ${int(50)}\n`);
    if (chance(0.3)) fields.push(`rubric:${value(inner)}`);
    if (chance(0.3)) fields.push(`artifacts: [answer, "b"]${after()}\n`);
    if (chance(0.2)) fields.reverse();
    return `${above(indent)}${indent}- ${fields.join(inner)}`;
  };
  const items = () => {
    if (chance(0.15))
      return ` ${pick(["[]", "[{ id: a }, { id: gift, vars: {} }]", "[a, b, a]", "[ { id: z }, 1 ]"])}${after()}\n`;
    const indent = flush ? "" : step;
    const ids = chance(0.85) ? new Set(many(5, () => pick(WORDS))) : many(5, () => pick(WORDS));
    return `${after()}\n${[...ids, `last${int(3)}`].map((id) => item(indent, id)).join("")}`;
  };
  const parts = [
    `id: refunds${after()}\n`,
    `name:${value("")}`,
    `target: { workflow: support-answer }${after()}\n`,
    `cases:${items()}`,
    `graders:${items()}`,
    ...(chance(0.4) ? [`variants:${items()}`] : []),
    `repeats: 4${after()}\n`,
  ];
  if (chance(0.3)) parts.push(parts.shift());
  let text = parts.map((part) => above("") + part).join("");
  if (chance(0.1)) text = text.replace(/\n+$/, "");
  if (chance(0.05)) text = text.replaceAll("\n", "\r\n");
  return text;
}

/** What a person does to one place of the document. */
function change({ int, chance, pick, value, key }, document) {
  const lists = [];
  const objects = [];
  const visit = (node) => {
    if (Array.isArray(node)) lists.push(node);
    else if (isObject(node)) objects.push(node);
    if (typeof node === "object" && node !== null) for (const below of Object.values(node)) visit(below);
  };
  visit(document);
  const made = () =>
    chance(0.7) ? { id: `new-${int(9)}`, ...(chance(0.5) ? { vars: { q: value(2) } } : {}) } : value(2);
  if (lists.length && chance(0.55)) {
    const list = pick(lists);
    const at = int(list.length + 1);
    const what = int(6);
    if (what === 0) list.splice(at, 0, made());
    else if (what === 1) list.splice(at, 1);
    else if (what === 2) list.reverse();
    else if (what === 3 && list.length) list.splice(int(list.length), 0, ...list.splice(at, 1));
    else if (what === 4 && isObject(list[at])) list[at].id = `renamed-${int(9)}`;
    else if (at < list.length) list[at] = chance(0.5) ? structuredClone(pick(list)) : made();
    return;
  }
  const object = pick(objects);
  const keys = Object.keys(object);
  const at = keys.length && chance(0.75) ? pick(keys) : key();
  if (chance(0.2)) delete object[at];
  else object[at] = value(1);
}

function* stories({ random }, count, textOf) {
  const chosen = chooser(random);
  for (let i = 0; i < times(count);) {
    const json = chosen.chance(0.12);
    let text = textOf(chosen);
    if (json) {
      const document = sent(readSuiteDocument(text, "a.yaml"));
      if (document === undefined) continue;
      text = JSON.stringify(document, null, chosen.pick([undefined, 2, 4, "\t"])) + chosen.pick(["", "\n"]);
    }
    const file = json ? "a.json" : "a.yaml";
    const document = readSuiteDocument(text, file);
    // The parsing itself has vectors of its own, so one text that is not a document is enough here and there.
    if (document === undefined && !chosen.chance(0.05)) continue;
    const wanted = sent(document ?? { id: "a" });
    if (wanted === undefined) continue;
    for (let n = chosen.int(4); n >= 0; n--) change(chosen, wanted);
    i++;
    yield { input: { text, file, wanted } };
  }
}

export default {
  rewrite: {
    run: ({ text, file, wanted }) => rewriteSuiteText(text, file, wanted),
    *cases(given) {
      yield* stories(given, 200, suiteText);
      yield* stories(given, 100, yamlText);
    },
  },
  new: {
    run: ({ document, file }) => newSuiteText(document, file),
    *cases({ random }) {
      const chosen = chooser(random);
      for (let i = 0; i < times(40); i++) {
        const document = Object.fromEntries(chosen.many(5, () => [chosen.key(), chosen.value()]));
        yield { input: { document, file: chosen.chance(0.2) ? "a.json" : "a.yml" } };
      }
    },
  },
};
