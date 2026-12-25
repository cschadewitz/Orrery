// What prompt templates render, and how the parser reads and refuses them.
import {
  checkTemplate,
  composeAgentPrompt,
  parsePromptTemplate,
  renamePartial,
  renderDeliverablesBlock,
  renderTemplate,
  templateReferences,
} from "@orrery/core";
import { parseEachTag, scanTags } from "../../../packages/core/src/template/render.js";

const CONTEXT = {
  title: "Add sign-in",
  count: 3,
  ratio: 0.1,
  huge: 1e21,
  yes: true,
  no: false,
  nil: null,
  empty: "",
  lines: "one\n two\r\n\nthree\n",
  markup: "{{ title }} & <b>",
  names: ["ada", "", "été", "x{y}"],
  none: [],
  matrix: [[1, 2], [], [3]],
  bag: { a: 1, "b-c": "two" },
  item: "outer",
  steps: { build: { status: "done", attempt: 2 } },
};
const PARTIALS = {
  sign: "-- {{ title }}",
  rows: "{{#each names as n, i}}{{ i }}={{ n }};{{/each}}",
  nest: "[{{> sign }}|{{ item }}]",
  loop: "{{ count }}{{> loop }}",
  broken: "{{#if yes}}",
  none: "",
};
const DATA = {
  ...CONTEXT,
  review: { verdict: "approve", comments: [{ path: "a.ts", line: 3, body: "ok\nfine" }], note: "yes", id: "0123" },
  words: ["true", "1.0", "a: b", "- c", "", " d ", "it's", 'say "hi"', "#e", "multi\nline\n"],
  mixed: [1, null, true, { a: [] }, {}, [[]], 1e21, -0.5],
};

const scalars = [
  "title", "count", "ratio", "huge", "yes", "no", "nil", "empty", "lines", "markup", "missing", "item", "n", "i",
  "steps.build.status", "steps.build.attempt + 1", "names[0]", "len(names)", "join(names, '|')", "count > 2 ? 'many' : 'few'",
  "default(missing, 'none')", "upper(title)", "str(bag)", "json(matrix)", "nil + 1", "1 / 0", "'}'", "'a' + \"b\"", "", "1 +", "nofn()",
]; // prettier-ignore
const lists = [
  "names",
  "none",
  "nil",
  "missing",
  "matrix[0]",
  "keys(bag)",
  "values(bag)",
  "range(count)",
  "title",
  "bag",
  "[1, 'b']",
];
const spaces = ["", " ", " ", "  ", "\n", "\t", "\u00a0"];
const texts = ["", " ", "text", "\n", "- ", "# Head\n\n", "é", "{", "}", "{{", "}}", "{ {", "$&", "\r\n", "🙂"];

function maker(random) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  const space = () => pick(spaces);
  const make = (depth) => {
    let out = "";
    for (let k = 1 + Math.floor(random() * 4); k > 0; k--) {
      const roll = random();
      if (depth === 0 || roll < 0.25) out += pick(texts);
      else if (roll < 0.55) out += `{{${space()}${pick(scalars)}${space()}}}`;
      else if (roll < 0.65) out += `{{>${space()}${pick(Object.keys(PARTIALS).concat("absent"))}${space()}}}`;
      else if (roll < 0.7) out += `{{!--${pick(["", " note ", "{{ title }}", "\n--\n", "}}"])}--}}`;
      else if (roll < 0.86)
        out += `{{#if ${pick(scalars)}${space()}}}${make(depth - 1)}${random() < 0.5 ? `{{else}}${make(depth - 1)}` : ""}{{/if}}`;
      else {
        const vars = pick(["n", "n, i", "item", "item,i", "n ,  i", "$x", "n, n"]);
        out += `{{#each ${pick(lists)} as ${vars}${space()}}}${make(depth - 1)}{{/each}}`;
      }
    }
    return out;
  };
  const damage = (text) => {
    const noise = [
      "{{",
      "}}",
      "{",
      "}",
      "{{else}}",
      "{{/if}}",
      "{{/each}}",
      "{{#if yes}}",
      "{{!--",
      "--}}",
      ">",
      "#each",
      " as ",
      "\n",
    ];
    const characters = [...text];
    characters.splice(Math.floor(random() * (characters.length + 1)), Math.floor(random() * 3), pick(noise));
    return characters.join("");
  };
  return { pick, make, damage };
}

const render = (context) => (body) => renderTemplate(body, context, { partials: (name) => PARTIALS[name] });

const each = [
  "#each items as item",
  "#each items as item, i",
  "#each items as item,i",
  "#each items as item ,\n i",
  "#each  a as b  as c",
  "#each a as b, c, d",
  "#each as as as",
  "#each as as",
  "#each  as x",
  "#each   \t  as x",
  "#each a\nb as x",
  "#each items as 1x",
  "#each items as x y",
  "#eachitems as x",
  "#each items asx",
  "#each items  as  $_1",
  "#each [1, 2] as a, b",
  "#each f(a, b) as a, 2b",
  "#each é as é",
  "#each items as item,",
  "#each",
  "each items as item",
];

const fronts = [
  "id: x",
  "id: x\nname: X\ndescription: d\nversion: '2'\nrequires: [intent, spec]\nproduces: plan\nauthor: me\ntags: [a]",
  "name: X",
  "",
  "[]",
  "id: x\nproduces:",
  "id: x\nname:",
  "id: x\ndescription: null",
  "id: x\nversion:",
  "id: x\nrequires:",
  "id: ''",
  "id:",
  "id: 5",
  "id: [x]",
  "id: .nan",
  "id: x\nversion: 2",
  "id: x\nversion: 1.0\nrequires: [1, a, null]",
  "id: x\nrequires: intent\nname: true",
  "id: 5\nname: 2024-01-01\nversion: {}\nproduces: []",
  "id: x\nname: !!timestamp 2024-01-01\nversion: .inf",
  "id: x\nmeta: 1\nbody: other",
  "!!timestamp 2024-01-01",
  ".nan",
];

export default {
  // A template file: its front matter, and what is said of one that is refused.
  file: {
    run: ({ text, id }) => parsePromptTemplate(text, id),
    *cases() {
      for (const front of fronts)
        for (const id of [undefined, "from/path"]) yield { input: { text: `---\n${front}\n---\n\n Body\n`, id } };
      yield { input: { text: "no front matter", id: "a" } };
      yield { input: { text: "no front matter" } };
      yield { input: { text: "no id", id: "" } };
    },
  },
  context: { run: () => ({ context: CONTEXT, partials: PARTIALS, data: DATA }), cases: [{ name: "context" }] },
  render: {
    run: render(CONTEXT),
    *cases({ random }) {
      const { make, damage } = maker(random);
      for (let i = 0; i < 500; i++) yield { input: make(3) };
      for (let i = 0; i < 200; i++) yield { input: damage(make(2)) };
    },
  },
  // Objects and lists in a prompt are written as YAML.
  data: {
    run: render(DATA),
    cases: [
      "bag",
      "names",
      "matrix",
      "none",
      "steps",
      "review",
      "review.comments",
      "words",
      "mixed",
      "[]",
      "[bag, bag]",
    ].map((name) => ({ name, input: `{{ ${name} }}` })),
  },
  scan: {
    run: (text) => [...scanTags(text)].map(({ index, end, inner }) => [text.slice(index, end), inner]),
    *cases({ random }) {
      const parts = ["{{", "}}", "{", "}", "{{!--", "--}}", "--", "a", " ", "\n", "é"];
      for (let i = 0; i < 200; i++) {
        let text = "";
        for (let k = 2 + Math.floor(random() * 12); k > 0; k--) text += parts[Math.floor(random() * parts.length)];
        yield { input: text };
      }
    },
  },
  each: {
    run: (tag) => {
      const read = parseEachTag(tag);
      return read && [read.src, read.itemVar, read.indexVar ?? null];
    },
    *cases({ random }) {
      for (const input of each) yield { name: input, input };
      const parts = [" ", " ", "  ", "\n", ",", " as ", "as", "a", "$b", "x1", "1", "."];
      for (let i = 0; i < 300; i++) {
        let tag = "#each";
        for (let k = 1 + Math.floor(random() * 9); k > 0; k--) tag += parts[Math.floor(random() * parts.length)];
        yield { input: tag };
      }
    },
  },
  read: {
    run: (body) => {
      const issue = checkTemplate(body) ?? null;
      let references;
      try {
        references = templateReferences(body);
      } catch (error) {
        references = error.message;
      }
      const { text, count } = renamePartial(body, "sign", "sign-off");
      return { issue, references, renamed: count, text };
    },
    *cases({ random }) {
      const { make, damage } = maker(random);
      for (let i = 0; i < 150; i++) yield { input: i % 2 ? damage(damage(make(2))) : make(2) };
    },
  },
  deliverables: {
    run: ({ task, items }) => ({ block: renderDeliverablesBlock(items), prompt: composeAgentPrompt(task, items) }),
    cases: [
      { name: "none", input: { task: "Do it.\n\n", items: [] } },
      {
        name: "two",
        input: {
          task: "  Do it.  ",
          items: [
            {
              kind: "review",
              name: "review",
              path: ".orrery/runs/r1/review.md",
              required: true,
              requiredFields: ["verdict", "summary"],
              fieldValues: { verdict: ["approve", "request-changes"], blocking: ["yes", "no"] },
            },
            { kind: "doc", path: "notes: 1.md", required: false, mediaType: "text/markdown", requiredFields: [] },
          ],
        },
      },
    ],
  },
};
