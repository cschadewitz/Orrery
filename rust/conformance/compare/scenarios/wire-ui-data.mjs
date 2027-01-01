/** What a view shows: each viewer's own rows, hostile text made harmless, bodies that are no request, the read limit. */
import { readFileSync } from "node:fs";
import { UI_EXAMPLE_SPEC } from "../../../../packages/protocol/dist/agent-ui-example.js";
import { UI_LIMITS } from "../../../../packages/protocol/dist/index.js";
import {
  bannedKeyInputs,
  exoticInputs,
  extremeNumberInputs,
  hostileTextInputs,
  prototypeKeyInputs,
} from "../../../../packages/testing/dist/agent-ui/inputs.js";
import { HOSTILE_TEXTS } from "../../../../packages/testing/dist/agent-ui/texts.js";
import { everyFeature } from "../features.mjs";
import { GATED, credentialsOf, withWorkflows } from "./wire-auth.mjs";

export const about = "agent-designed views' data by viewer, hostile specs and text, and the limit on reading it";
export const env = everyFeature;

const text = [HOSTILE_TEXTS.instruction, HOSTILE_TEXTS.ansi, HOSTILE_TEXTS.markup, HOSTILE_TEXTS.zeroWidth].join(" ");
const hostile = structuredClone(GATED);
hostile["wire-gate"].name = [HOSTILE_TEXTS.bidiOverride, HOSTILE_TEXTS.fakeStatus, HOSTILE_TEXTS.stackedMarks].join(
  " ",
);
hostile["wire-gate"].nodes.ask.question = text;

export const prepare = (workspace) => withWorkflows(workspace, hostile);

const fixture = (name) =>
  JSON.parse(
    readFileSync(new URL(`../../../../packages/protocol/fixtures/agent-ui-v1/${name}.json`, import.meta.url), "utf8"),
  );

export async function run(daemon) {
  const { record, must } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const everything = { workflows: "*", runs: "all" };
  const ui = ["ui.read", "ui.propose", "ui.manage", "ui.data.read"];
  const people = {};
  for (const [name, options] of [
    ["carol", { preset: "owner" }],
    [
      "scoped",
      { permissions: [...ui, "runs.read", "runs.start", "workflows.read"], scope: { workflows: "*", runs: "owned" } },
    ],
    ["narrow", { permissions: [...ui, "runs.read"], scope: { workflows: ["compare"], runs: "all" } }],
    ["bare", { permissions: ui, scope: everything }],
    ["designer", { permissions: ["ui.read", "ui.propose", "runs.read", "plan.read"], scope: everything }],
  ])
    people[name] = await issue(name, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });

  // Text that people wrote, with everything in it that text can hold, in what a view reads.
  const texts = Object.values(HOSTILE_TEXTS).map((text) => text.slice(0, 120));
  for (let i = 0; i < texts.length; i += 7) {
    const text = texts.slice(i, i + 7).join(" ");
    const sent = { title: text, body: text, labels: ["hostile"], workflowId: "wire-gate" };
    record("a request with hostile text", (await as("carol", "requests.submit", sent, { quiet: true })).ok);
  }
  // Each of them has a run of its own, which has to wait there before the next one starts to log.
  const sentAll = Math.ceil(texts.length / 7);
  await daemon.until("inputs.list", {}, ({ inputs }) => inputs.length >= sentAll);
  const { runId } = await must("runs.start", { workflowId: "wire-gate" }, { as: people.scoped.token });
  await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);

  // The same views for each: what they hold is what their viewer could read, and no more.
  const { result } = await as("carol", "ui.views.save", { spec: UI_EXAMPLE_SPEC });
  record("the example's own", result.view.id);
  const specs = {
    example: UI_EXAMPLE_SPEC,
    names: fixture("hostile/spoof-names-from-data"),
    board: fixture("valid/plan-board"),
    work: fixture("valid/active-work"),
    trends: fixture("valid/trends-and-graphs"),
    run: fixture("valid/run-detail"),
  };
  // One of them is about a run by its id: one that is somebody's, and one that is nobody's.
  const about = (spec, id) => JSON.parse(JSON.stringify(spec).replaceAll(/run_[A-Za-z0-9-]+/g, id));
  specs["somebody's run"] = about(specs.run, runId);
  specs["nobody's run"] = about(specs.run, "run_01HZZZZZZZZZZZZZZZZZZZZZZZ");
  for (const name of ["carol", "scoped", "narrow", "bare"])
    for (const [what, spec] of Object.entries(specs)) {
      const saved = await as(name, "ui.views.save", { spec }, { quiet: true });
      const viewId = saved.result?.view.id;
      record(
        `${name}: ${what}`,
        viewId ? await as(name, "ui.data.query", { viewId, revision: 1 }, { quiet: true }) : saved,
      );
    }
  const viewId = result.view.id;
  const known = Object.keys(UI_EXAMPLE_SPEC.data ?? UI_EXAMPLE_SPEC.bindings ?? {});
  for (const params of [
    { viewId },
    { viewId, revision: 2 },
    { viewId, revision: 1, bindings: known.slice(0, 1) },
    { viewId, revision: 1, bindings: [] },
    { viewId, revision: 1, bindings: ["nothing"] },
    { viewId, revision: 1, runId },
    { viewId, revision: 1, scope: "all" },
    { viewId, revision: 1, as: "robin" },
  ])
    await as("carol", "ui.data.query", params);
  await as("designer", "ui.data.query", { viewId, revision: 1 });

  // Specs made to get past the check: each is an answer, and nothing it refuses can be saved.
  const inputs = [
    ...bannedKeyInputs(),
    ...prototypeKeyInputs(),
    ...hostileTextInputs(),
    ...extremeNumberInputs(),
    // Node writes 5,000 levels on some systems only, and the Rust daemon reads no JSON past 1,000 (rust/DIFFERENCES.md).
    ...exoticInputs(UI_LIMITS).filter(({ label }) => !label.includes("5000 levels deep")),
  ];
  const verdicts = {};
  const sendable = (value) => {
    try {
      return JSON.stringify(value) !== undefined;
    } catch {
      return false;
    }
  };
  // A body that is too long is refused while the rest of it is on its way, and with some luck its sender finds the
  // connection closed before it reads why. Then it asks again.
  const told = async (method, spec) => {
    for (let left = 10; ; left--) {
      const answer = await as("designer", method, { spec }, { quiet: true });
      if (!answer.hungUp || left === 0) return answer;
    }
  };
  for (const [i, input] of inputs.filter((one) => sendable(one.input)).entries()) {
    const spec = input.input;
    const checked = await told("ui.views.validate", spec);
    verdicts[`${i} ${input.label}`] = checked.result
      ? { ...checked.result, spec: undefined, asOf: undefined }
      : checked;
    if (i % 10) continue;
    const saved = await told("ui.views.save", spec);
    if (saved.ok) await as("carol", "ui.views.list", {}, { quiet: true });
    verdicts[`${i} saved`] = saved.ok ? "saved" : saved.error;
  }
  record("specs made to get past the check", verdicts);
  const headers = { "content-type": "application/json", authorization: `Bearer ${people.designer.token}` };
  const request = (params) => `{"kind":"request","id":1,"method":"ui.views.validate","params":${params}}`;
  for (const body of [
    request("[]"),
    request("null"),
    request('"spec"'),
    request("{}"),
    request('{"spec":null}'),
    request('{"spec":{"__proto__":{"title":"x"}}}'),
    // The Rust daemon reads a number beyond a double as `null` and no JSON that nests past 1,000 (rust/DIFFERENCES.md).
    request('{"spec":1e308}'),
    request('{"spec":"\\ud800"}'),
    request(`{"spec":${"[".repeat(900)}${"]".repeat(900)}}`),
    request('{"spec":{},"spec":{"title":"twice"}}'),
    request('{"spec":{}').slice(0, -1),
  ])
    await daemon.http(`the body ${body.slice(0, 110)}`, { headers, body });

  // Sixty looks a minute to a person; whoever else looks is not made to wait. And none without the right.
  const plain = await must("ui.views.save", { spec: fixture("valid/minimal") }, { as: people.carol.token });
  const many = [];
  for (let i = 0; i < 90; i++)
    many.push(await as("carol", "ui.data.query", { viewId: plain.view.id, revision: 1 }, { quiet: true }));
  const refused = many.filter(({ ok }) => !ok);
  const { retryAfterMs, ...details } = refused.at(-1).error.details;
  record("ninety looks", { answered: many.findIndex(({ ok }) => !ok) >= 60, retry: retryAfterMs > 0, details });
  record("why the rest were refused", [...new Set(refused.map(({ error }) => `${error.code}: ${error.message}`))]);
  const others = await as("scoped", "ui.views.list", {}, { quiet: true });
  await as("scoped", "ui.data.query", { viewId: others.result.views[0].id, revision: 1 });
  await revoke(people.scoped.id);
  await as("scoped", "ui.data.query", { viewId: others.result.views[0].id, revision: 1 });
}
