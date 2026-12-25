// #1944 (protocol 2.132-2.134): the owner's hook acts on the wire. Strict schemas: a test result
// and a delivery view hold ids, codes and numbers, never anything a hook wrote.
import { describe, expect, it } from "vitest";
import {
  HOOK_ACT_METHODS,
  HOOK_ERROR_CODES,
  HookDeliveryViewSchema,
  HooksDeliveriesListParamsSchema,
  HooksTestParamsSchema,
  HooksTestResultSchema,
  hooksJobObjectKnown,
  hookDeliveryForReader,
  hooksTestForReader,
  HooksTrustParamsSchema,
  HooksTrustResultSchema,
  PROTOCOL_VERSION,
  isCompatible,
} from "../src/index.js";

const digest = `sha256:${"a".repeat(64)}`;
const fixture = { event: { version: 1, name: "daemon.started", at: "2026-12-11T00:00:00.000Z", payload: {} } };

describe("hooks acts (#1944, 2.132-2.134)", () => {
  it("is at 2.135 or later with the acts and codes named", () => {
    expect(isCompatible({ major: 2, minor: 135 }, PROTOCOL_VERSION)).toBe(true);
    expect(HOOK_ACT_METHODS).toEqual(["hooks.trust", "hooks.revoke", "hooks.test", "hooks.deliveries.retry"]);
    expect(HOOK_ERROR_CODES).toEqual(["HOOK_UNTRUSTED", "HOOK_REFUSED", "HOOK_BLOCKED"]);
  });

  it("trusts only named digests; a review answer trusts nothing", () => {
    expect(HooksTrustParamsSchema.safeParse({ hookRef: "daemon/notify" }).success).toBe(true);
    expect(
      HooksTrustParamsSchema.safeParse({ hookRef: "daemon/notify", reviewed: { definitionDigest: "nope" } }).success,
    ).toBe(false);
    expect(
      HooksTrustResultSchema.parse({
        trusted: false,
        review: { hookRef: "daemon/notify", definitionDigest: digest },
        asOf: "t",
      }).trusted,
    ).toBe(false);
  });

  it("tests against exactly one of a fixture and a recorded event", () => {
    expect(HooksTestParamsSchema.safeParse({ hookRef: "daemon/notify", fixture }).success).toBe(true);
    expect(
      HooksTestParamsSchema.safeParse({ hookRef: "daemon/notify", recorded: { runId: "r", seq: 3 } }).success,
    ).toBe(true);
    expect(HooksTestParamsSchema.safeParse({ hookRef: "daemon/notify" }).success).toBe(false);
    expect(
      HooksTestParamsSchema.safeParse({ hookRef: "daemon/notify", fixture, recorded: { runId: "r", seq: 3 } }).success,
    ).toBe(false);
    // A fixture is a version 1 lifecycle event: an unknown event is refused at the wire.
    expect(
      HooksTestParamsSchema.safeParse({ hookRef: "daemon/notify", fixture: { event: { ...fixture.event, name: "x" } } })
        .success,
    ).toBe(false);
  });

  it("names the Windows route and its assurance only to a client that says it reads 2.178 (#2073)", () => {
    const result = HooksTestResultSchema.parse({
      hookRef: "daemon/notify",
      deliveryId: "hd_1",
      event: "daemon.started",
      matched: true,
      outcome: "ok",
      completion: "observed",
      containment: "job-object",
      assurance: "job",
      exitCode: 0,
      durationMs: 1,
      asOf: "t",
    });
    expect(hooksTestForReader(result, { major: 2, minor: 178 })).toEqual(result);
    const { containment: _route, assurance: _job, ...without } = result;
    expect(without.completion).toBe("observed");
    expect(hooksTestForReader(result, { major: 2, minor: 177 })).toEqual(without);
    expect(hooksTestForReader(result, undefined)).toEqual(without);
    const linux = { ...without, containment: "cgroup" as const };
    expect(hooksTestForReader(linux, undefined)).toEqual(linux);
    expect(hooksJobObjectKnown({ major: 3, minor: 0 })).toBe(true);
    expect(
      HooksTestParamsSchema.safeParse({ hookRef: "daemon/notify", fixture, protocol: { major: 2, minor: 178 } })
        .success,
    ).toBe(true);
  });

  it("sends a delivery's assurance only to a client that says it reads 2.178 (#2073)", () => {
    const delivery = HookDeliveryViewSchema.parse({
      deliveryId: "hd_1",
      hookRef: "daemon/notify",
      hookId: "notify",
      event: "daemon.started",
      source: "daemon",
      state: "succeeded",
      attempts: 1,
      openedAt: "t",
      updatedAt: "t",
      completion: "observed",
      assurance: "job",
    });
    expect(hookDeliveryForReader(delivery, { major: 2, minor: 178 })).toEqual(delivery);
    const { assurance: _job, ...without } = delivery;
    expect(hookDeliveryForReader(delivery, { major: 2, minor: 177 })).toEqual(without);
    expect(hookDeliveryForReader(delivery, undefined)).toEqual(without);
    expect(HooksDeliveriesListParamsSchema.safeParse({ protocol: { major: 2, minor: 178 } }).success).toBe(true);
  });

  it("has no room for what a hook wrote in a result or a delivery", () => {
    const result = {
      hookRef: "daemon/notify",
      deliveryId: "hd_01JFZ0000000000000000000AB",
      event: "tool.pre",
      matched: true,
      outcome: "ok",
      decision: "deny",
      completion: "verified",
      exitCode: 2,
      durationMs: 3,
      asOf: "t",
    };
    expect(HooksTestResultSchema.safeParse(result).success).toBe(true);
    for (const extra of [{ stderr: "x" }, { stdout: "x" }, { reason: "x" }, { context: "x" }])
      expect(HooksTestResultSchema.safeParse({ ...result, ...extra }).success).toBe(false);
    const delivery = {
      deliveryId: "hd_01JFZ0000000000000000000AB",
      hookRef: "daemon/notify",
      hookId: "notify",
      event: "run.finished",
      source: "run",
      state: "failed",
      attempts: 1,
      openedAt: "t",
      updatedAt: "t",
    };
    expect(HookDeliveryViewSchema.safeParse(delivery).success).toBe(true);
    expect(HookDeliveryViewSchema.safeParse({ ...delivery, lifecycle: {} }).success).toBe(false);
    expect(HooksDeliveriesListParamsSchema.safeParse({ limit: 501 }).success).toBe(false);
  });
});
