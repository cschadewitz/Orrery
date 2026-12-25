// The standing rules offered beside an ask, from packages/daemon/src/standing-preview.ts.
import { chosenStandingRules, standingRulePreview } from "../../../packages/daemon/src/standing-preview.ts";
import { drawn, toolCall, WORKSPACE } from "./rules.mjs";

/** Calls as a log may hold them: nothing checked them when they were recorded. */
const LOOSE = [
  undefined,
  null,
  "npm test",
  7,
  true,
  [],
  ["execute"],
  {},
  { kind: 7, title: ["npm test"], locations: "src/a.ts" },
  { kind: "read", title: "Read", locations: [null, "src/a.ts", { path: 7 }, { path: "src/a.ts" }, [], {}] },
  { kind: "execute", title: 7, rawInput: { command: "npm test" } },
  { kind: "execute", title: "npm test", rawInput: "x" },
  { kind: "execute", title: "npm test", rawInput: null },
  { kind: "execute", title: "echo \ud800 x" },
  { kind: "read", title: "Read \udc00", locations: [{ path: "src/\ud83d" }] },
  { kind: "Execute", title: "npm test" },
  { kind: "other", title: "create_issue(title: x)", _meta: "gemini-cli" },
  { kind: "other", title: "create_issue(title: x)", _meta: { "gemini-cli": { mcp: [] } } },
];

const request = (call, over = {}) => ({
  id: "hi_1",
  runId: "run_1",
  stepRunId: "s1",
  kind: "permission",
  context: call === undefined ? {} : { toolCall: call },
  ...over,
});
const asked = (call, over = {}) => ({
  request: request(call),
  cwd: WORKSPACE,
  agent: "claude",
  decision: "allow",
  ...over,
});

export default {
  preview: {
    run: ({ request, cwd, agent, decision }) =>
      standingRulePreview(request, { run: { workspace: { cwd } } }, agent, decision) ?? null,
    cases: drawn(
      900,
      (d) =>
        asked(toolCall(d), {
          request: request(
            { toolCallId: "t", ...toolCall(d) },
            d.often(0.1) ? { id: 'hi_\u00e9"', stepRunId: "a\u2028b" } : {},
          ),
          agent: d.pick(["claude", "codex", "\ud83d\ude00"]),
          decision: d.pick(["allow", "deny", "deny"]),
        }),
      LOOSE.flatMap((call) => [asked(call), asked(call, { decision: "deny" })]).concat([
        asked({ kind: "read", title: "Read" }, { request: request({ kind: "read" }, { kind: "question" }) }),
      ]),
    ),
  },
  /** Which of a preview's rules an answer names: `ref` is the exact one, a wider one by its place, or neither. */
  chosen: {
    run: ({ asked, name }) => {
      const preview = standingRulePreview(
        asked.request,
        { run: { workspace: { cwd: asked.cwd } } },
        asked.agent,
        asked.decision,
      );
      const refs = [preview.ref, ...(preview.broader ?? []).map((entry) => entry.ref), "sha256:0"];
      return chosenStandingRules(preview, refs.at(name)) ?? null;
    },
    cases: drawn(0, undefined, [
      ...[0, 1, 2, -2, -1].map((name) => ({
        asked: asked({ kind: "execute", title: "git -C repo push origin" }, { decision: "deny" }),
        name,
      })),
      ...[0, -1].map((name) => ({
        asked: asked({ kind: "read", title: "Read", locations: [{ path: "src/a.ts" }] }),
        name,
      })),
    ]),
  },
};
