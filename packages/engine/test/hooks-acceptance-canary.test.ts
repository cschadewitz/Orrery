/**
 * Hooks acceptance (#1948, H17): RT-8, a secret in every payload field. For every event's golden
 * lifecycle event (`packages/core/test/fixtures/hooks/`), every string the payload, the run or the
 * step carries is replaced, one at a time, by a canary the run's redaction knows, and the envelope
 * goes through the bus's own check (`checkLifecycleEvent`) and the envelope builder in `summary`
 * and `full`. Expected: either the canary is redacted, or no bytes are sent at all (the field's
 * schema does not take it). It is never echoed.
 *
 * Events outside a run (daemon, configuration, plan, memory and remote records) have no run whose
 * redaction could know a secret. Their payloads are values Orrery itself wrote from its own records
 * (`ORRERY_VALUES`: a note's, plan's, plan item's, generation's or remote's id, a change kind, a
 * reason code, a file's SHA-256 revision), fixed vocabulary, and (for `memory.admitting` under
 * `payload: full`) the note's own text, the owner's content. Their schemas take any non-empty
 * string there, so a canary placed in one passes through; every other field refuses it. No agent
 * writes those values.
 */
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { beforeAll, describe, expect, it } from "vitest";
import {
  FakeClock,
  HOOK_EVENTS,
  parseWorkflow,
  silentLogger,
  type HookEventName,
  type LifecycleEvent,
} from "@orrery/core";
import { RunContext, buildHookEnvelope, checkLifecycleEvent, type HookEnvelopeContext } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const FIXTURES = new URL("../../core/test/fixtures/hooks/", import.meta.url);
// Synthetic: no real credential.
const CANARY = "SYNTHETIC-CANARY-1948-env-q7uL2iO9lX4u";
const ROOT = "/home/dev/project";
const sha = (text: string) => `sha256:${createHash("sha256").update(text, "utf8").digest("hex")}`;

type Fixture = {
  event: HookEventName;
  hookId: string;
  deliveryId: string;
  redelivery: boolean;
  at: string;
  daemon: HookEnvelopeContext["daemon"];
  run?: Record<string, unknown>;
  step?: Record<string, unknown>;
  payload: Record<string, unknown>;
};
const fixture = (event: HookEventName): Fixture =>
  JSON.parse(readFileSync(new URL(`${event}.json`, FIXTURES), "utf8")) as Fixture;

/** Content members, which a producer hands over with their text. */
const CONTENT: Partial<Record<HookEventName, string>> = {
  "prompt.pre": "prompt",
  "tool.post": "output",
  "memory.admitting": "text",
};

/** A fixture's payload as its producer hands it over: absolute paths, and content with its text. */
function produced(source: Fixture): Record<string, unknown> {
  const payload: Record<string, unknown> = structuredClone(source.payload);
  if (Array.isArray(payload.paths))
    payload.paths = (payload.paths as string[]).map((p) => (p === "<outside>" ? "/etc/hosts" : `${ROOT}/${p}`));
  // The store's digest of an artifact: a lifecycle event carries it, an envelope never does.
  if (source.event === "artifact.recorded") payload.digest = `sha256:${"5d".repeat(32)}`;
  const key = CONTENT[source.event];
  if (key) payload[key] = { length: 4, digest: sha("text"), text: "text" };
  return payload;
}

let secrets: RunContext;
beforeAll(async () => {
  const stores = memoryStores();
  const runId = fixture("tool.pre").run!.id as string;
  await stores.events.append({
    type: "run.created",
    runId,
    payload: { workflowId: "ai-sdlc", workflowVersion: "3", workspace: { hostId: "local", cwd: ROOT }, vars: {} },
  });
  secrets = await RunContext.load(
    runId,
    parseWorkflow(
      'id: ai-sdlc\nname: ai-sdlc\nversion: "3"\nstart: s\nnodes:\n  s: { type: start }\n  e: { type: end }\nedges:\n  - { from: s, to: e }\n',
    ),
    {
      stores,
      clock: new FakeClock(),
      logger: silentLogger,
      loadState: () => Promise.reject(new Error("no other runs")),
    },
  );
  secrets.addRuntimeSecrets([CANARY]);
});

type Path = (string | number)[];
/** Every string leaf of `value`, by path. */
function leaves(value: unknown, path: Path = []): Path[] {
  if (typeof value === "string") return [path];
  if (Array.isArray(value)) return value.flatMap((v, i) => leaves(v, [...path, i]));
  if (value && typeof value === "object") return Object.entries(value).flatMap(([k, v]) => leaves(v, [...path, k]));
  return [];
}
function replaced<T>(value: T, path: Path, make: (old: string) => string): T {
  const copy = structuredClone(value) as Record<string | number, unknown>;
  let at = copy;
  for (const key of path.slice(0, -1)) at = at[key] as Record<string | number, unknown>;
  const last = path.at(-1)!;
  at[last] = make(at[last] as string);
  return copy as T;
}

/** Fields of events outside a run that carry a value Orrery wrote from its own records, never text an agent wrote. */
const ORRERY_VALUES = new Set([
  "noteId",
  "planId",
  "itemIds",
  "generationId",
  "remoteId",
  "change",
  "reasonCode",
  "revision",
]);

/** Where the canary goes: replacing the value whole, and inside it. */
const PLACINGS: [string, (old: string) => string][] = [
  ["whole", () => CANARY],
  ["inside", (old) => `${old}${CANARY}`],
];

function build(
  source: Fixture,
  parts: { payload: Record<string, unknown>; run?: unknown; step?: unknown },
  mode: "summary" | "full",
) {
  const event: LifecycleEvent = {
    version: 1,
    name: source.event,
    at: source.at,
    ...(source.run ? { runId: source.run.id } : {}),
    ...(source.step ? { stepRunId: source.step.id } : {}),
    payload: parts.payload,
  };
  const context: HookEnvelopeContext = {
    hook: { id: source.hookId, payload: mode },
    delivery: { id: source.deliveryId, redelivery: source.redelivery },
    daemon: source.daemon,
    workspaceRoot: ROOT,
    ...(source.run
      ? { run: { run: parts.run, step: parts.step, secrets } as NonNullable<HookEnvelopeContext["run"]> }
      : {}),
  };
  // The bus checks every event against its schema before anything consumes it.
  const checked = checkLifecycleEvent(event);
  if (!checked) return undefined;
  try {
    const result = buildHookEnvelope(checked, context);
    return result.ok ? new TextDecoder().decode(result.bytes) : undefined;
  } catch {
    return undefined;
  }
}

describe("RT-8: a secret in every payload field is redacted or refused, never echoed", () => {
  it.each([...HOOK_EVENTS])("%s", (name) => {
    const source = fixture(name);
    const base = { payload: produced(source), run: source.run, step: source.step };
    // Unchanged, the event builds in both modes: a refusal below is the canary's doing.
    for (const mode of ["summary", "full"] as const) expect(build(source, base, mode)).toBeDefined();
    const fields = leaves(base).filter((p) => (p[0] !== "run" && p[0] !== "step" ? true : source.run !== undefined));
    const outcomes: Record<string, number> = { redacted: 0, refused: 0, "outside a run": 0 };
    for (const path of fields)
      for (const [, make] of PLACINGS)
        for (const mode of ["summary", "full"] as const) {
          const parts = replaced<typeof base>(base, path, make);
          const text = build(source, parts, mode);
          if (text === undefined) {
            outcomes.refused!++;
            continue;
          }
          if (!text.includes(CANARY)) {
            outcomes.redacted!++;
            continue;
          }
          // Outside a run only: an id field, or a note's own text under payload: full.
          const id = path[0] === "payload" && ORRERY_VALUES.has(String(path[1]));
          const content = path.join(".") === `payload.${CONTENT[name]}.text` && mode === "full";
          expect(!source.run && (id || content), `${name}: ${path.join(".")} echoed the canary under ${mode}`).toBe(
            true,
          );
          outcomes["outside a run"]!++;
        }
    if (source.run) {
      expect(outcomes["outside a run"]).toBe(0);
      // The run and step context alone hold free text the redaction must have reached.
      expect(outcomes.redacted).toBeGreaterThan(0);
    }
    // Every field was tried.
    expect(Object.values(outcomes).reduce((a, b) => a + b, 0)).toBe(fields.length * PLACINGS.length * 2);
  });
});
