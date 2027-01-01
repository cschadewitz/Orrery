// What redaction hides (packages/store/src/execution-store.ts), as orrery_store::execution_store ports it.
import { protectedNeedles, publicInputVars, redactExecutionValue } from "@orrery/store";

const TOKEN = "sk-synthetic-1234";
const nested = { user: "ada", pin: 4711, admin: true, off: false, none: null, list: ["é😀", "", 0.5, 0, 1e21] };
const secretSets = {
  none: [],
  "nothing to find": [null, "", [], {}],
  text: [TOKEN],
  "longest first": ["ab", "abc", "b", "abcd", "cd", "xyz"],
  "same length": ["ab", "ba", "bc"],
  "signs of a pattern": ["a.c", "(x|y)*", "[z]", "$&", "\\d", "^", "{1}"],
  nested: [nested],
  "a field without a name": [{ "": "x" }],
  "wide text": ["😀", "é", "\u2028", "日本"],
};
const values = [
  "plain",
  "",
  `Bearer ${TOKEN}, again ${TOKEN}${TOKEN}`,
  "abcdab ba bcd abab cdxyz",
  "a.c abc (x|y)* [z] $& \\d ^ {1} 9",
  "ada pins 4711, admin true, off false, 0.5, 0, 1e+21, 14711",
  "日本 😀é😀 a\u2028b x",
  4711,
  47110,
  0,
  true,
  false,
  null,
  [TOKEN, [4711, "true"], { deep: [true, "ada"] }],
  { ada: "ada", [TOKEN]: 1, plain: { user: "x", "": "", 4711: 0.5 }, x: null },
];

function* redactions() {
  for (const [name, secrets] of Object.entries(secretSets))
    for (const [index, value] of values.entries())
      for (const keys of [false, true])
        yield { name: `${name}, value ${index}${keys ? ", with its keys" : ""}`, input: { value, secrets, keys } };
}

export default {
  redact: {
    run: ({ value, secrets, keys }) => redactExecutionValue(value, secrets, keys),
    cases: redactions,
  },
  needles: {
    run: protectedNeedles,
    cases: Object.entries(secretSets).map(([name, input]) => ({ name, input })),
  },
  "public-vars": {
    run: publicInputVars,
    cases: [
      {
        name: "a sensitive field, a copy of its secret, and a name that holds one",
        input: {
          runId: "run",
          workflowId: "workflow",
          workflowVersion: "1",
          vars: {
            password: { value: TOKEN },
            note: `use ${TOKEN}`,
            [`key-${TOKEN}`]: { [TOKEN]: [TOKEN, 7] },
            open: 7,
          },
          sensitiveNames: ["password"],
          secrets: [TOKEN],
        },
      },
    ],
  },
};
