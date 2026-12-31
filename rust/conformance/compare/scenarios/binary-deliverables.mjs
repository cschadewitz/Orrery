/** Deliverables that are not text (#2535): what a run stores of each, refuses, and says of it afterwards. */
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { workflowOf } from "../agents.mjs";

export const about =
  "pictures, archives and odd files that steps and plugins hand in, some refused, in prompts and dry runs";

const AGENT = fileURLToPath(new URL("../painting-agent.mjs", import.meta.url));
const MIB = 1024 * 1024;

/** What an agent hands in for each case: the deliverables of its step, and its files of each turn. */
const spec = (name, file, more = {}) => ({ kind: "generic", name, path: `out/${file}`, ...more });
const CASES = {
  "each-type": [
    [
      spec("declared", "each/declared.dat", { mediaType: "image/png" }),
      spec("by-name", "each/Chart.PNG"),
      spec("bytes", "each/bytes.bin", { mediaType: "application/octet-stream" }),
      spec("empty", "each/empty.pdf"),
      spec("with-parameters", "each/a.tar", { mediaType: "Application/X-Tar; v=1" }),
      spec("no-type", "each/odd.png", { mediaType: "picture" }),
      spec("unknown", "each/data.bin"),
      spec("drawing", "each/drawing.svg", { mediaType: "image/svg+xml" }),
      spec("notes", "each/notes.md"),
      spec("latin", "each/latin.txt", { mediaType: "text/plain; charset=latin1" }),
      spec("absent", "each/absent.png", { required: false }),
    ],
    {
      "declared.dat": { picture: 300 },
      "Chart.PNG": { picture: 300 },
      "bytes.bin": { picture: 256 },
      "empty.pdf": { text: "" },
      "a.tar": { picture: 10 },
      "odd.png": { text: "Not a picture.\n" },
      "data.bin": { text: "---\nkept: yes\n---\nNo type says that this is not text.\n" },
      "drawing.svg": { text: '<svg xmlns="http://www.w3.org/2000/svg"/>\n' },
      "notes.md": { text: "---\nok: true\n---\nDrawn.\n" },
      "latin.txt": { latin: "caf\u00e9\n" },
    },
  ],
  "too-large": [
    [spec("chart", "large/chart.png")],
    { "chart.png": { size: 256 * MIB + 1 } },
    { "chart.png": { picture: 1 } },
  ],
  "with-a-secret": [
    [spec("chart", "secret/chart.png"), spec("spare", "secret/spare.gif", { required: false })],
    { "chart.png": { secret: true }, "spare.gif": { secret: true } },
    { "chart.png": { picture: 2 } },
  ],
  "with-text-rules": [
    [
      spec("chart", "ruled/chart.png", {
        validate: { requiredFields: ["title", "verdict"], fieldValues: { verdict: ["yes"] }, minBodyLength: 5 },
      }),
      spec("short", "ruled/short.png", { required: false, validate: { minBodyLength: 5 } }),
      spec("no-rule", "ruled/none.png", { validate: { requiredFields: [], minBodyLength: 0 } }),
    ],
    {
      "chart.png": { picture: 3 },
      "short.png": { picture: 3 },
      "none.png": { picture: 3 },
    },
  ],
  "a-folder": [[spec("chart", "folder/chart.png")], { "chart.png": { folder: true } }],
  "never-there": [[spec("chart", "never/chart.png")]],
};
const NEXT = "It is {{ inputs.picture.content }}; you see {{ artifacts.chart.content }} of {{ artifacts.chart.size }}.";
const LOOKED = [
  [spec("chart", "looked/chart.png"), spec("notes", "looked/notes.md")],
  { "chart.png": { picture: 1000 }, "notes.md": { text: "Look at it.\n" } },
];

/** A step of a plugin that hands in bytes of its own, and says what came of each try. */
const PLUGIN = `
import { appendFileSync } from "node:fs";
import { join } from "node:path";
const log = join(import.meta.dirname, "plugin-says.jsonl");
const picture = Uint8Array.from({ length: 300 }, (_, i) => i % 256);
export default {
  name: "painter",
  register(api) {
    api.executors.register({
      type: "custom:paints",
      async execute(ctx) {
        const came = {};
        const attempt = async (name, call) => {
          try {
            came[name] = { value: (await call()) ?? null };
          } catch ({ code, message, details }) {
            came[name] = { code, message, details };
          }
        };
        let chart;
        const spec = { kind: "generic", name: "chart", mediaType: "image/png" };
        await attempt("a picture", async () => (chart = await ctx.recordBinaryArtifact(spec, picture)));
        await attempt("a part of a larger buffer", () =>
          ctx.recordBinaryArtifact({ ...spec, name: "part" }, picture.subarray(10, 20), { path: "/part.png", parents: [chart.id] }));
        await attempt("nothing", () => ctx.recordBinaryArtifact({ kind: "nothing", mediaType: "image/gif" }, new Uint8Array()));
        await attempt("another version", () => ctx.recordBinaryArtifact(spec, picture.subarray(1)));
        await attempt("what is stored", async () => [...(await ctx.stores.artifacts.bytes(chart.id))].join() === picture.join());
        await attempt("as an input", () => ctx.resolveInputs([{ name: "chart" }]));
        await attempt("in a template", () => ctx.render("{{ artifacts.chart.content }}"));
        await attempt("in an expression", () => ctx.evaluate("artifacts.part.content"));
        appendFileSync(log, JSON.stringify(came) + "\\n");
        return { kind: "completed", result: { artifactIds: [chart.id], data: {} } };
      },
    });
  },
};
`;

export function prepare(workspace, home) {
  const key = join(home, "key");
  writeFileSync(key, "secret-of-the-painter\n", { mode: 0o600 });
  mkdirSync(join(workspace, "prompts"));
  writeFileSync(join(workspace, "painter.mjs"), PLUGIN);
  const agent = (id, turns) => ({
    id,
    command: process.execPath,
    args: [AGENT, JSON.stringify(turns), join(workspace, "prompts", `${id}.txt`)],
    env: { KEY: { secret: "key" } },
  });
  const paints = (id, produces) => ({
    type: "agent",
    agent: { id },
    prompt: "Paint it.",
    completion: { maxFollowUps: 1, maxAttempts: 1 },
    produces,
  });
  const [produces, ...turns] = LOOKED;
  const agents = [
    ...Object.entries(CASES).map(([id, [, ...turns]]) => agent(id, turns)),
    agent("looked-at", turns),
    agent("looks", []),
  ];
  const looks = {
    type: "agent",
    agent: { id: "looks" },
    inputs: [{ name: "chart", as: "picture" }, { name: "notes" }],
    prompt: NEXT,
  };
  const workflows = [
    ...Object.entries(CASES).map(([id, [produces]]) => workflowOf(id, { paint: paints(id, produces) })),
    workflowOf("looked-at", {
      paint: paints("looked-at", produces),
      look: looks,
      note: { type: "set", vars: { said: "=artifacts.chart.content", kept: "=artifacts.notes.content" } },
    }),
    workflowOf("plugin-paints", { paint: { type: "custom:paints" } }),
  ];
  const files = workflows.map((definition) => {
    const file = join(workspace, `${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    `${readFileSync(config, "utf8")}secrets: ${JSON.stringify({ key: { host: "local", provider: "file", path: key } })}\n`
      .replace(/^agents:\n/m, `agents:\n${agents.map((one) => `  - ${JSON.stringify(one)}\n`).join("")}`)
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^plugins: \[\]\n/m, `plugins: [${JSON.stringify(join(workspace, "painter.mjs"))}]\n`),
  );
}

const ended = ({ run }) => ["succeeded", "completed", "failed", "cancelled"].includes(run.status);

export async function run(daemon) {
  const { call, must, until } = daemon;
  const story = async (runId) => {
    await until("runs.get", { runId }, ended, 30_000);
    await call("runs.events", { runId });
    const { result } = await call("artifacts.list", { runId });
    for (const { id: artifactId } of result.artifacts) await call("artifacts.get", { artifactId });
  };
  for (const workflowId of [...Object.keys(CASES), "looked-at", "plugin-paints"])
    await story((await must("runs.admit", { workflowId, idempotencyKey: workflowId })).runId);

  for (const [workflowId, fixtures] of [
    ["looked-at", undefined],
    ["looked-at", { agents: { paint: [{ artifacts: { chart: "a picture in words" } }] } }],
    ["with-text-rules", undefined],
    ["each-type", undefined],
  ]) {
    const { revision: expectedRevision } = await must("workflowDrafts.open", { workflowId });
    const { result } = await call("workflowDrafts.dryRun", { workflowId, expectedRevision, fixtures });
    if (!result) continue;
    await story(result.runId);
    await call("runs.dryRunReport", { runId: result.runId });
  }
}
