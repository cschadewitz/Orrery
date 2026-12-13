// #1938 (protocol 2.130-2.131): the hooks wire. `hook.ran` is withheld from older readers; views,
// notes and the event carry ids and fixed codes, never a command or anything a hook wrote.
import { describe, expect, it } from "vitest";
import {
  HOOK_DECISION_VALUES,
  HOOK_EVENTS,
  HOOK_RAN_DECISIONS,
  HookRanEventNameSchema,
  HookRanPayloadSchema,
  OrreryEventSchema,
} from "@orrery/core/schemas";
import {
  EVENT_TYPES_SINCE,
  eventTypeReadable,
  HOOKS_CHANGED,
  HookAskNoteSchema,
  HooksChangedParamsSchema,
  HookViewSchema,
  NOTIFICATION_METHODS,
  NOTIFICATION_PARAMS,
  parseNotification,
  PROTOCOL_VERSION,
} from "../src/index.js";

const view = {
  hookRef: "workflow/build-app/notify",
  hookId: "notify",
  scope: "workflow",
  source: "workflow/build-app",
  workflowId: "build-app",
  events: ["run.finished"],
  handler: "command",
  enabled: true,
  counted: true,
  trust: { state: "untrusted", reason: "program-changed" },
} as const;

const ran = {
  hookRef: "daemon/notify",
  hookId: "notify",
  event: "step.finished",
  deliveryId: "hd_01JFZ0000000000000000000AB",
  stepRunId: "step-1",
  handler: "command",
  outcome: "timeout",
  reasonCode: "timeout",
  attempts: 5,
  redelivery: true,
  completion: "verified",
  exitCode: null,
  durationMs: 30_000,
} as const;

describe("hooks protocol (#1938)", () => {
  it("is at least 2.131, and hook.ran is withheld from 2.77 and 2.130 readers", () => {
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(131);
    expect(EVENT_TYPES_SINCE["hook.ran"]).toEqual({ major: 2, minor: 131 });
    expect(eventTypeReadable("hook.ran")).toBe(false);
    expect(eventTypeReadable("hook.ran", { major: 2, minor: 77 })).toBe(false);
    expect(eventTypeReadable("hook.ran", { major: 2, minor: 130 })).toBe(false);
    expect(eventTypeReadable("hook.ran", PROTOCOL_VERSION)).toBe(true);
  });

  it("parses hook.ran in the run log, dropping any text a writer adds", () => {
    const event = OrreryEventSchema.parse({
      id: "evt-1",
      seq: 4,
      runId: "run-1",
      at: "2026-12-11T00:00:00.000Z",
      type: "hook.ran",
      payload: { ...ran, message: "stderr-canary", stdout: "stdout-canary" },
    });
    expect(event.payload).toEqual(ran);
    expect(HookRanPayloadSchema.safeParse({ ...ran, reasonCode: "it failed because of x" }).success).toBe(false);
    expect(HookRanPayloadSchema.safeParse({ ...ran, deliveryId: "not-an-id" }).success).toBe(false);
  });

  it("keeps the event's names and decisions those of the hooks contract", () => {
    expect([...HOOK_RAN_DECISIONS]).toEqual([...HOOK_DECISION_VALUES]);
    for (const name of HOOK_EVENTS) expect(HookRanEventNameSchema.safeParse(name).success, name).toBe(true);
  });

  it("carries the hooks that made a permission decision stricter, ask or deny only", () => {
    const base = {
      id: "evt-2",
      seq: 5,
      runId: "run-1",
      at: "2026-12-11T00:00:00.000Z",
      type: "agent.permission",
      payload: { stepRunId: "s", sessionId: "x", title: "Run tests", decision: "ask" },
    };
    const hooks = [{ hookRef: "daemon/guard", hookId: "guard", decision: "ask" }];
    const parsed = OrreryEventSchema.parse({ ...base, payload: { ...base.payload, rule: { basis: "rule", hooks } } });
    expect(parsed.type === "agent.permission" && parsed.payload.rule?.hooks).toEqual(hooks);
    const allow = [{ hookRef: "daemon/guard", hookId: "guard", decision: "allow" }];
    expect(
      OrreryEventSchema.safeParse({ ...base, payload: { ...base.payload, rule: { basis: "rule", hooks: allow } } })
        .success,
    ).toBe(false);
  });

  it("has a view with no room for a command, an address or hook output", () => {
    expect(HookViewSchema.parse(view)).toEqual(view);
    expect(HookViewSchema.safeParse({ ...view, command: { program: "/opt/x" } }).success).toBe(false);
    expect(HookViewSchema.safeParse({ ...view, url: "https://example.test" }).success).toBe(false);
    expect(
      HookViewSchema.safeParse({
        ...view,
        lastOutcome: { deliveryId: "d", event: "run.finished", state: "failed", attempts: 1, at: "t", stderr: "x" },
      }).success,
    ).toBe(false);
  });

  it("notes the hooks behind a permission ask by reference and id only", () => {
    const note = { hooks: [{ hookRef: "daemon/guard", hookId: "guard", decision: "ask" }] };
    expect(HookAskNoteSchema.parse(note)).toEqual(note);
    expect(HookAskNoteSchema.safeParse({ ...note, reason: "because" }).success).toBe(false);
    expect(HookAskNoteSchema.safeParse({ hooks: [] }).success).toBe(false);
  });

  it("adds hooks.changed, a store-wide invalidation that names no hook", () => {
    expect(NOTIFICATION_METHODS).toContain(HOOKS_CHANGED);
    expect(NOTIFICATION_PARAMS[HOOKS_CHANGED]).toBe(HooksChangedParamsSchema);
    const frame = { kind: "notification", method: HOOKS_CHANGED, params: { subscriptionId: "sub-1", at: "t" } };
    expect(parseNotification(frame)).toMatchObject({ method: HOOKS_CHANGED, params: { subscriptionId: "sub-1" } });
  });
});
