// What a hook may answer at each event (packages/core/src/hooks/decision.ts), and the redaction of secret values.
import {
  HOOK_EVENTS,
  HOOKS_FLAG_OFF_MESSAGE,
  HOOKS_OFF_MESSAGE,
  hookDecisionSchema,
  redactSecretValues,
} from "@orrery/core";

const long = (count, text = "x") => text.repeat(count);
const answers = [
  {},
  { decision: "continue" },
  { decision: "ask" },
  { decision: "deny", reason: "no" },
  { decision: "block", reason: long(2000) },
  { decision: "block", reason: long(2001) },
  { decision: "retry" },
  { decision: "retry", reason: " \n\u00a0" },
  { decision: "retry", reason: "run the tests" },
  { decision: "retry", other: 1 },
  { decision: "fail", reason: "\u{1f600}".repeat(1500) },
  { decision: "hold" },
  { decision: "allow" },
  { decision: null },
  { decision: 3, reason: false, context: [], note: {} },
  { reason: null },
  { context: "add this" },
  { context: long(4096) },
  { context: long(1366, "\u2028") },
  { note: long(500) },
  { note: long(501), context: long(4097), reason: 4 },
  { allow: true },
  { 'a"b\n': 1, z: 2, decision: "continue" },
  [],
  null,
  "deny",
  7,
  true,
];

export default {
  decision: {
    run: ({ event, value }) => {
      const parsed = hookDecisionSchema(event).safeParse(value);
      return parsed.success
        ? { data: parsed.data }
        : { issues: parsed.error.issues.map(({ path, message }) => ({ path, message })) };
    },
    cases: HOOK_EVENTS.flatMap((event) => answers.map((value) => ({ input: { event, value } }))),
  },
  redact: {
    run: ({ value, secrets }) => redactSecretValues(value, secrets),
    cases: [
      { value: "the token is hunter2?>, aHVudGVyMj8+ or aHVudGVyMj8-", secrets: ["hunter2?>"] },
      { value: { hunter2: ["hunter2", { a: "xhunter2x", b: null, c: 2 }] }, secrets: ["hunter2", ""] },
      { value: "abcabc ab", secrets: ["ab", "abc", "ab"] },
      { value: "\u{1f511}\u{1f511}", secrets: ["\u{1f511}"] },
      { value: "8J+UkQ== 8J+UkQ 8J-UkQ", secrets: ["\u{1f511}"] },
      { value: "a.b a+b", secrets: ["a.b"] },
      { value: { list: [] }, secrets: [] },
    ].map((input) => ({ input })),
  },
  messages: {
    run: () => [HOOKS_OFF_MESSAGE, HOOKS_FLAG_OFF_MESSAGE],
    cases: [{}],
  },
};
