/** What a workflow declares it needs to start, and every value that does not fit. */
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const about = "typed launch inputs: checked, defaulted, refused and hidden";

const line = {
  start: "start",
  nodes: { start: { type: "start" }, done: { type: "end" } },
  edges: [{ from: "start", to: "done" }],
};

const FIELDS = {
  text: { type: "string", required: true, minLength: 2, maxLength: 5, pattern: "^[a-zé😀]+$" },
  size: { type: "string", enum: ["small", "large"], default: "small" },
  share: { type: "number", minimum: 0, maximum: 1 },
  count: { type: "integer", minimum: 1, maximum: 9007199254740991, default: 3 },
  sure: { type: "boolean", nullable: true },
  list: { type: "array", minItems: 1, maxItems: 3, items: { type: "integer", enum: [1, 2, 3] } },
  place: {
    type: "object",
    additionalProperties: false,
    properties: {
      street: { type: "string", required: true },
      "house number": { type: "integer", nullable: true },
      door: { type: "object", properties: { code: { type: "string", sensitive: true, maxLength: 3 } } },
    },
  },
  hidden: { type: "string", sensitive: true, minLength: 4, enum: ["open", "sesame"] },
  key: { type: "secret" },
};

const WORKFLOWS = {
  typed: { inputSchema: { fields: FIELDS }, vars: { given: "by the workflow" } },
  strict: { inputSchema: { fields: { text: { type: "string" } }, unknown: "reject" } },
  warns: {
    inputSchema: { fields: { text: { type: "string", required: true } }, unknown: "warn" },
    vars: { text: "a" },
  },
  untyped: { inputs: { topic: "What it is about", size: "How large" }, vars: { size: 1 } },
};

export function prepare(workspace) {
  for (const [id, more] of Object.entries(WORKFLOWS))
    writeFileSync(
      join(workspace, `inputs-${id}.yaml`),
      JSON.stringify({ id, name: `Inputs: ${id}`, ...more, ...line }),
    );
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "inputs-*.yaml")}\n`),
  );
}

/** One value each that is wrong, or only just right, beside a `text` that is right. */
const VALUES = {
  text: [undefined, null, "", "a", "ab", "abcde", "abcdef", "ab1", "éé", "😀😀", "😀😀😀", 7, ["ab"]],
  size: ["small", "Small", null, 1],
  share: [0, 1, 0.5, -0.1, 1.1, "0.5", null, 1e300],
  count: [1, 0, 1.5, 9007199254740991, 9007199254740992, "3", 2.0],
  sure: [true, null, "true", 0],
  list: [[], [1], [1, 2, 3, 3], [4], ["1", 2.5, null], {}, "1"],
  place: [
    {},
    { street: "Here" },
    { street: "Here", "house number": null, door: { code: "12" } },
    { street: "Here", door: { code: "1234", more: 1 }, city: "There" },
    { street: 1, "house number": "7", door: [] },
    [],
    null,
  ],
  hidden: ["open", "shut", "no", 12345, null],
  key: ["name-of-a-secret", { secret: "name" }, 1, ""],
  other: ["not declared"],
  // Computed, or it would be the prototype of this object.
  ["__proto__"]: ["not declared"],
  constructor: ["not declared"],
};

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function run(daemon) {
  const { call, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  for (const id of Object.keys(WORKFLOWS)) await call("workflows.get", { id });

  const check = (workflowId, vars, more) => call("workflows.validateInputs", { workflowId, vars, ...more });
  for (const [name, values] of Object.entries(VALUES))
    for (const value of values) await check("typed", { text: "ab", [name]: value });
  await check("typed", {});
  await check("typed", { text: 1, size: 2, share: "x", count: null, sure: 3, list: 4, place: 5, hidden: 6 });
  for (const vars of [{}, { text: "a" }, { text: "a", more: 1, "and more": 2 }, { "": 1 }]) {
    await check("strict", vars);
    await check("warns", vars);
  }
  await check("untyped", { topic: { any: ["thing"] } });
  await check("untyped", {});
  await check("nowhere", {});
  await call("workflows.validateInputs", { workflowId: "typed" });
  await call("workflows.validateInputs", { workflowId: "typed", vars: [] });

  const submit = (workflowId, vars, more) =>
    call("requests.submit", { title: `Inputs ${workflowId}`, body: "", workflowId, vars, ...more });
  await submit("typed", { text: "wrong!" });
  await submit("typed", { text: "ab", hidden: "shut", place: { street: "Here", door: { code: "1234" } } });
  await submit("strict", { more: 1 });
  await submit("warns", { more: 1 });
  // Hidden wherever it stands, in the middle of a word too. No digits of a UUID, or an id would hold it by chance.
  const code = "1z3";
  const vars = {
    text: "ab",
    share: 0.25,
    list: [3, 1],
    hidden: "sesame",
    place: { street: `Here${code}there`, door: { code } },
  };
  const { result } = await submit("typed", vars, { body: `Open${code}sesame.` });
  // Listed once they are over: how far a run is right after it was asked for is a matter of speed.
  const { runs } = (await call("runs.list", { limit: 5 }, { quiet: true })).result;
  for (const { id: runId } of runs) {
    await until("runs.get", { runId }, settled, 20_000);
    const events = JSON.stringify((await call("runs.events", { runId })).result);
    if (runId !== result?.runId) continue;
    // That both daemons agree would not show that they hide it.
    assert(events.includes("Open[REDACTED]") && !events.includes(code), events);
  }
  await call("runs.list", { limit: 5 });
  if (result) await call("search", { query: "sesame", runId: result.runId });
}
