// What a Codex app-server session reports about itself (#1181).
import {
  codexLabel,
  codexListedModels,
  codexLiveHooks,
  codexLiveMcpServers,
  codexLiveModelChoices,
  codexLiveTerminals,
  codexVisibleModels,
} from "../../../packages/agents/src/codex-app-server-live-controls.js";

const label = (name, value, max = 10) => ({ name, input: { value, max } });
const malformed = [null, [], "x", 1, {}, { data: null }, { data: {} }, { data: [null, 1, "x", [], {}] }].map(
  (input, i) => ({
    name: `malformed ${i}`,
    input,
  }),
);
const model = (id, more = {}) => ({
  model: id,
  displayName: `The ${id}`,
  description: "Fast.",
  hidden: false,
  supportedReasoningEfforts: [{ reasoningEffort: "low" }, { reasoningEffort: "high" }],
  defaultReasoningEffort: "low",
  ...more,
});
const terminal = (processId, command = "sleep 9") => ({ itemId: "call_1", processId, command, cwd: "/w", osPid: null });
const hook = (more = {}) => ({ eventName: "preToolUse", source: "sessionFlags", enabled: true, ...more });

export default {
  label: {
    run: ({ value, max }) => codexLabel(value, max),
    cases: [
      label("text", "hello"),
      label("exactly", "0123456789"),
      label("cut", "0123456789a"),
      label("trimmed before it is measured", "  \u00a0\ufeff0123456789\u2028 "),
      label("control and direction characters", "a\u0000\u001f\u007f\u009f\u200b\u200f\u202a\u202e\u2066\u2069b", 40),
      label("their neighbours", " a\u00a0b\u2010c\u2029d\u206ae", 40),
      label("only spaces", " \n\t\u200b "),
      label("empty", ""),
      label("cut before a pair", "012345678\u{1F600}"),
      label("cut inside a pair's place", "01234567\u{1F600}\u{1F600}"),
      label("a number", 5),
      label("null", null),
      { name: "absent", input: { max: 10 } },
    ],
  },
  models: {
    run: (answer) => {
      const models = codexListedModels(answer);
      const visible = codexVisibleModels(models, "hidden-1");
      return { models, visible, choices: codexLiveModelChoices(visible) };
    },
    cases: [
      ...malformed,
      {
        name: "good, hidden and repeated",
        input: {
          data: [
            model("gpt-5.5"),
            model("hidden-1", { hidden: true }),
            model("hidden-2", { hidden: true }),
            model("gpt-5.5", { displayName: "again" }),
            model("vendor/x:y_z", { hidden: "true", displayName: "\u200b", description: null }),
          ],
        },
      },
      {
        name: "bad ids",
        input: { data: ["", "-x", "a b", "é", "a".repeat(128), "b".repeat(129), 4].map((id) => model(id)) },
      },
      {
        name: "efforts",
        input: {
          data: [
            model("a", { supportedReasoningEfforts: null }),
            model("b", {
              supportedReasoningEfforts: [
                { reasoningEffort: "low" },
                { reasoningEffort: "low" },
                null,
                "high",
                { reasoningEffort: "x high" },
                { reasoningEffort: "x-high_" },
                { reasoningEffort: "High" },
                { reasoningEffort: "a".repeat(33) },
              ],
            }),
            model("c", { defaultReasoningEffort: "medium" }),
            model("d", {
              supportedReasoningEfforts: Array.from({ length: 20 }, (_, i) => ({
                reasoningEffort: `e${"abcdefghijklmnopqrst"[i]}`,
              })),
              defaultReasoningEffort: "et",
            }),
            model("e", { defaultReasoningEffort: 1, description: "d".repeat(201), displayName: "n".repeat(81) }),
          ],
        },
      },
      { name: "a hundred", input: { data: Array.from({ length: 103 }, (_, i) => ({ model: `m${i}` })) } },
    ],
  },
  servers: {
    run: (answer) => codexLiveMcpServers(answer, new Set(["files", "hub"])),
    cases: [
      ...malformed,
      {
        name: "every state",
        input: {
          data: [
            ...[
              "connected",
              "failed",
              "cancelled",
              "authenticationRequired",
              "notStarted",
              "starting",
              "disabled",
              "new",
              null,
            ].map((runtimeStatus) => ({ name: "files", runtimeStatus, tools: { a: {}, b: {} } })),
            { name: "hub", runtimeStatus: "connected", tools: [1] },
            { name: "hub", runtimeStatus: "connected" },
            { name: "other", runtimeStatus: "connected" },
          ],
        },
      },
    ],
  },
  hooks: {
    run: codexLiveHooks,
    cases: [
      ...malformed,
      {
        name: "good and bad",
        input: {
          data: [
            {
              hooks: [
                hook(),
                hook({ enabled: false, source: "user" }),
                hook({ enabled: "yes" }),
                hook({ eventName: "a b" }),
                null,
              ],
            },
            { hooks: {} },
            {
              hooks: [
                hook({ source: "1x" }),
                hook({ source: "a".repeat(64) }),
                hook({ source: "a".repeat(65) }),
                hook({ eventName: 1 }),
              ],
            },
          ],
        },
      },
      {
        name: "more than Orrery shows",
        input: {
          data: [
            { hooks: Array.from({ length: 30 }, () => hook()) },
            { hooks: Array.from({ length: 5 }, (_, i) => hook({ source: `s${i}` })) },
          ],
        },
      },
    ],
  },
  terminals: {
    run: (answer) => codexLiveTerminals(answer, (text) => text.replaceAll("s3cret", "\u0000[hidden]")),
    cases: [
      ...malformed,
      { name: "none", input: { data: [], nextCursor: null } },
      {
        name: "labels",
        input: {
          data: [
            terminal("0"),
            terminal("4294967295", "npm\u001b run dev\n"),
            terminal("0000000007", `curl -H 'k: s3cret' ${"x".repeat(300)}`),
            // Hidden before it is cut, or half a secret would be left.
            terminal("1000", `${"x".repeat(195)}s3cret`),
            terminal("1001", `${"x".repeat(198)}\u{1F600}y`),
            terminal("1001", "\u200b "),
            terminal("1002", 7),
            { processId: "1003" },
          ],
        },
      },
      ...["", "12345678901", "-1", "1 ", "1\n", "../x", "\u0661", 7, null, undefined].map((id, i) => ({
        name: `an id that is none ${i}`,
        input: { data: [terminal("1"), terminal(id)] },
      })),
      { name: "a row that is a list", input: { data: [["1"]] } },
    ],
  },
};
