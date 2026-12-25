// A delivery's id, the matchers' globs and the bytes of an envelope (packages/engine/src/hooks), as
// orrery_hooks::hooks ports them: what a journal, a trust record or a receiver would compare.
import { readdirSync, readFileSync } from "node:fs";
import { HOOK_EVENTS } from "@orrery/core";
import { buildHookEnvelope, hookDeliveryId, hookGlobMatches } from "@orrery/engine";

const FIXTURES = new URL("../../../packages/core/test/fixtures/hooks/", import.meta.url);
const golden = (event) => JSON.parse(readFileSync(new URL(`${event}.json`, FIXTURES), "utf8"));
if (readdirSync(FIXTURES).length !== HOOK_EVENTS.length) throw new Error("a hook event has no golden envelope");

const RUN = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
const cursor = (source, key, seq, index = 0) => ({ source, key, seq, index });

const ROOTS = { posix: "/home/dev/project", windows: "C:\\Users\\dev\\project" };
const PATHS = {
  posix: ["/home/dev/project/src/ä b.ts", "/home/dev/project", "/etc/hosts", "../up", "a//b/./c/../d", "C:\\x\\y", ""],
  windows: [
    "C:\\Users\\dev\\project\\src\\a.ts",
    "c:\\users\\DEV\\project\\b.ts",
    "C:/Users/dev/project/c.ts",
    "D:\\other\\x",
    "\\\\server\\share\\x",
    "..\\up",
    "src\\d.ts",
    "/etc/hosts",
  ],
};
const SECRET = "synthetic-value-9b1c";
const redact = (value) => {
  if (typeof value === "string") return value.replaceAll(SECRET, "[REDACTED]");
  if (Array.isArray(value)) return value.map(redact);
  if (value === null || typeof value !== "object") return value;
  return Object.fromEntries(Object.entries(value).map(([key, member]) => [key, redact(member)]));
};

/** What an event and the context around it build: the bytes, too large, or the error. */
function envelope({ event, payload, mode, root, remotePaths, version }) {
  const source = golden(event);
  const result = buildHookEnvelope(
    {
      version: 1,
      name: event,
      at: source.at,
      ...(source.run ? { runId: source.run.id } : {}),
      ...(source.step ? { stepRunId: source.step.id } : {}),
      payload,
    },
    {
      hook: { id: "h", ...(mode ? { payload: mode } : {}) },
      delivery: { id: source.deliveryId, redelivery: false },
      daemon: { ...source.daemon, ...(version ? { orreryVersion: "v".repeat(version) } : {}) },
      workspaceRoot: root,
      ...(remotePaths ? { remotePaths } : {}),
      ...(source.run ? { run: { run: source.run, step: source.step, secrets: { redactSecrets: redact } } } : {}),
    },
  );
  return result.ok
    ? { text: new TextDecoder().decode(result.bytes) }
    : { problem: result.problem, bytes: result.bytes };
}

const text = (value) => ({ text: value, length: value.length });
const content = (value) => ({ length: 0, digest: `sha256:${"0".repeat(64)}`, text: value });
const envelopes = [];
for (const mode of [undefined, "summary", "full"]) {
  for (const [name, root] of Object.entries(ROOTS))
    for (const remotePaths of [undefined, true])
      envelopes.push({
        event: "tool.pre",
        payload: { ...golden("tool.pre").payload, paths: PATHS[name] },
        mode,
        root,
        remotePaths,
      });
  for (const [event, payload] of [
    ["tool.post", { ...golden("tool.post").payload, output: content(`é😀\u2028\u0001"\\/ ${SECRET}`) }],
    ["prompt.pre", { followUp: 2, prompt: content(`Use ${SECRET}`) }],
    ["tool.pre", { ...golden("tool.pre").payload, title: text(`${"a".repeat(1999)}😀b`) }],
    ["tool.pre", { ...golden("tool.pre").payload, title: { text: "lone \ud800 half", length: 11 } }],
    ["run.paused", { reason: text(`${"é".repeat(1995)}${SECRET}`) }],
  ])
    envelopes.push({ event, payload, mode, root: ROOTS.posix });
}
const question = text("\u0001".repeat(2000));
const options = Array.from({ length: 300 }, (_, i) => ({
  id: `option-${i}`,
  label: `Label ${i} ${"é".repeat(i % 40)}`,
}));
for (const version of [undefined, 52 * 1024, 64 * 1024])
  envelopes.push({
    event: "input.opened",
    payload: { ...golden("input.opened").payload, question, options },
    root: ROOTS.posix,
    version,
  });

export default {
  id: {
    run: ({ ref, cursor }) => hookDeliveryId(ref, cursor),
    cases: [
      { ref: "daemon/a", cursor: cursor("run", RUN, 3) },
      { ref: "daemon/a", cursor: cursor("run", RUN, 3, 1) },
      { ref: "daemon/b", cursor: cursor("run", RUN, 0) },
      { ref: "workflow:ai-sdlc/notify", cursor: cursor("plan", "plan_1", 12) },
      { ref: "node:ai-sdlc:build/é-notify", cursor: cursor("memory", "ws", 7) },
      { ref: "daemon/hello", cursor: cursor("daemon", "boot-1", 0) },
    ].map((input) => ({ input })),
  },
  glob: {
    run: ({ pattern, value }) => hookGlobMatches(pattern, value),
    cases: [
      ["report.*", "report.md"],
      ["report.*", "reportXmd"],
      ["*psql*", "/usr/bin/psql -h prod"],
      ["a*b*c", "abc"],
      ["a*b*c", "acb"],
      ["a*b*c", "a-b-b-c"],
      ["ab*ba", "aba"],
      ["ab*ba", "abba"],
      ["*", ""],
      ["**", "x"],
      ["", ""],
      ["", "x"],
      ["*é", "caf\u00e9"],
      ["a?c", "abc"],
      ["A*", "abc"],
      ["*a", "ba\n"],
    ].map(([pattern, value]) => ({ input: { pattern, value } })),
  },
  envelope: { run: envelope, cases: envelopes.map((input) => ({ input })) },
};
