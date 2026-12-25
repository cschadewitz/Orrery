// Which permission documents Orrery takes, and what it reads in them: an agent's configured rules, and
// the sidecar file. `null` is a document it refuses.
import {
  PermissionPolicyFileSchema,
  PermissionPolicySchema,
  SidecarJudgedPermissionRuleSchema,
} from "../../../packages/core/src/model/agent.js";

const read = (schema) => (input) => schema.safeParse(input).data ?? null;

const TYPED = { match: { kind: "edit", titlePattern: "^a", path: "a", pathPrefix: "b" }, decision: "ask" };
const COMMAND = { match: { kind: "execute", command: "git push *" }, decision: "deny" };
const JUDGED = { match: { kind: "read", scope: "outside-workspace" }, judge: { criterion: " is it safe? " } };
const MCP = {
  match: { kind: "other" },
  judge: { criterion: "c" },
  mcp: { server: "s", tool: "t", arguments: ["a", "b"] },
};
const NETWORK = { match: { kind: "fetch" }, judge: { criterion: "c" }, network: { hosts: ["a.example", "[::1]:80"] } };
const ADVICE = { match: {}, judge: { criterion: "c" }, advice: "plans" };
const AT = "2026-11-23T10:00:00.000Z";
const RECORDED = { ...TYPED, addedAt: AT, grantedFor: "git push", expiresAt: AT };
const SAVED = { match: { kind: "read", path: "a" }, judge: { criterion: "c" }, addedAt: AT, expiresAt: AT };

const VALUES = [
  null,
  "",
  " ",
  "x",
  "read",
  "execute",
  "fetch",
  "other",
  "workspace",
  "allow",
  "soon",
  "2026-11-23",
  "2026-11-23T10:00:00+02:00",
  "git *",
  "* git",
  "x".repeat(129),
  "x".repeat(5000),
  0,
  1,
  2,
  3,
  4,
  1.5,
  "1",
  true,
  [],
  ["x"],
  ["a b"],
  [1],
  {},
];

/** `value`, with each key at any depth left out, given each of `VALUES`, or joined by another. */
function* changed(value) {
  yield value;
  if (typeof value !== "object" || value === null) return;
  if (Array.isArray(value)) {
    for (const [i, item] of value.entries())
      for (const other of changed(item)) yield value.map((v, j) => (i === j ? other : v));
    return;
  }
  yield { ...value, unknown: 1 };
  for (const key of Object.keys(value)) {
    const { [key]: held, ...without } = value;
    yield without;
    for (const other of VALUES) yield { ...value, [key]: other };
    if (typeof held === "object") for (const other of changed(held)) yield { ...value, [key]: other };
  }
}

/** Each case once. */
function* once(cases) {
  const seen = new Set();
  for (const input of cases) {
    const text = JSON.stringify(input);
    if (seen.has(text)) continue;
    seen.add(text);
    yield { input };
  }
}

export default {
  configured: {
    run: read(PermissionPolicySchema),
    *cases() {
      yield* once(
        (function* () {
          yield* VALUES;
          for (const rule of [TYPED, COMMAND, JUDGED, MCP, NETWORK, ADVICE]) {
            for (const other of changed(rule)) yield { default: "ask", rules: [other] };
            // What only another kind of rule has.
            for (const [key, value] of Object.entries({ ...TYPED, ...MCP, ...NETWORK, ...ADVICE }))
              if (!(key in rule)) yield { rules: [{ ...rule, [key]: value }] };
            for (const [key, value] of Object.entries({ ...TYPED.match, ...COMMAND.match, ...JUDGED.match }))
              if (!(key in rule.match)) yield { rules: [{ ...rule, match: { ...rule.match, [key]: value } }] };
          }
          yield { rules: [TYPED, JUDGED, COMMAND] };
          yield { default: "deny" };
          yield { default: null };
          yield { default: "no", rules: [] };
          yield { rules: null };
          yield { rules: {} };
          yield { rules: [], unknown: 1 };
        })(),
      );
    },
  },
  judged: { run: read(SidecarJudgedPermissionRuleSchema), cases: () => once(changed(SAVED)) },
  file: {
    run: read(PermissionPolicyFileSchema),
    *cases() {
      const file = (version, ...rules) => ({ version, agents: { a: { rules } } });
      yield* once(
        (function* () {
          yield* VALUES;
          for (const version of [undefined, 1, 2, 3, 4, 5, null, "1"])
            for (const rules of [[], [TYPED], [RECORDED], [COMMAND], [SAVED], [JUDGED], [RECORDED, SAVED, COMMAND]])
              yield file(version, ...rules);
          for (const rule of [RECORDED, COMMAND, SAVED]) for (const other of changed(rule)) yield file(4, other);
          for (const agents of VALUES) yield { version: 1, agents };
          for (const agent of VALUES) yield { version: 1, agents: { a: agent } };
          yield { version: 1, agents: { a: { rules: [], unknown: 1 }, __proto__x: {} }, default: "allow" };
        })(),
      );
    },
  },
};
