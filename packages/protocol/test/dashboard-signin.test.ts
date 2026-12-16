/**
 * #2018 (protocol 2.99): approve-in-app sign-in decodes every shared fixture as it says, its
 * codes are typed and shown one way, and its methods stay apart from a browser session's reads.
 * 2.106 adds `dashboard.signin.changed`, a push that names no request.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import type { z } from "zod";
import {
  DASHBOARD_METHODS,
  DASHBOARD_SIGNIN_CHANGED,
  DashboardSignInChangedParamsSchema,
  NOTIFICATION_METHODS,
  parseNotification,
  DASHBOARD_OWNER_METHODS,
  DASHBOARD_SIGNIN_CODE_ALPHABET,
  DASHBOARD_SIGNIN_METHODS,
  DISCOVERY_ADDED_AFTER_2_36,
  DashboardSignInApproveParamsSchema,
  DashboardSignInApproveResultSchema,
  DashboardSignInDenyResultSchema,
  DashboardSignInPendingResultSchema,
  DashboardSignInStartSchema,
  DashboardSignInWaitSchema,
  formatSignInCode,
  normalizeSignInCode,
  PROTOCOL_VERSION,
} from "../src/index.js";

interface Case {
  id: string;
  decode: "accept" | "refuse";
  value: unknown;
  expectation: string;
}

const cases = JSON.parse(
  readFileSync(fileURLToPath(new URL("../fixtures/dashboard-signin-v1/cases.json", import.meta.url)), "utf8"),
) as Record<"pending" | "approve" | "deny" | "start" | "wait" | "changed", Case[]>;

const schemas: Record<keyof typeof cases, z.ZodType> = {
  pending: DashboardSignInPendingResultSchema,
  approve: DashboardSignInApproveResultSchema,
  deny: DashboardSignInDenyResultSchema,
  start: DashboardSignInStartSchema,
  wait: DashboardSignInWaitSchema,
  changed: DashboardSignInChangedParamsSchema,
};

describe("approve-in-app sign-in (2.99)", () => {
  for (const [answer, list] of Object.entries(cases) as [keyof typeof cases, Case[]][])
    for (const entry of list)
      it(`${answer}: ${entry.id} is ${entry.decode}ed`, () => {
        expect(schemas[answer].safeParse(entry.value).success, entry.expectation).toBe(entry.decode === "accept");
      });

  it("covers every answer with both kinds of case", () => {
    for (const list of Object.values(cases)) {
      expect(list.some((entry) => entry.decode === "accept")).toBe(true);
      expect(list.some((entry) => entry.decode === "refuse")).toBe(true);
    }
  });

  it("are not packet reads or a browser's, and are each listed for discovery after 2.36", () => {
    expect([...DASHBOARD_SIGNIN_METHODS]).toEqual([
      "dashboard.signin.pending",
      "dashboard.signin.approve",
      "dashboard.signin.deny",
    ]);
    for (const method of DASHBOARD_SIGNIN_METHODS) {
      expect(DASHBOARD_METHODS as readonly string[]).not.toContain(method);
      expect(DASHBOARD_OWNER_METHODS as readonly string[]).not.toContain(method);
      expect(DISCOVERY_ADDED_AFTER_2_36).toContain(method);
    }
    // Clients still gate on hello.methods, never on the minor.
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(99);
  });

  it("draws codes from 31 unambiguous characters, and reads one however it is typed", () => {
    expect(DASHBOARD_SIGNIN_CODE_ALPHABET).toHaveLength(31);
    for (const ambiguous of "01ILO") expect(DASHBOARD_SIGNIN_CODE_ALPHABET).not.toContain(ambiguous);
    for (const typed of ["K7QM-4XRT", "k7qm-4xrt", "K7QM4XRT", "k7qm 4xrt"])
      expect(normalizeSignInCode(typed)).toBe("K7QM4XRT");
    for (const typed of ["K7QM-4XR0", "K7QM--4XRT", "K7QM-4XRTT", "", " K7QM4XRT", "K7QM_4XRT", "x".repeat(40)])
      expect(normalizeSignInCode(typed), typed).toBeUndefined();
    expect(formatSignInCode("K7QM4XRT")).toBe("K7QM-4XRT");
  });

  it("takes a read-only preset and nothing else to approve", () => {
    expect(DashboardSignInApproveParamsSchema.safeParse({ code: "K7QM-4XRT" }).success).toBe(true);
    expect(DashboardSignInApproveParamsSchema.safeParse({ code: "K7QM-4XRT", preset: "viewer" }).success).toBe(true);
    for (const preset of ["owner", "operator", "client"])
      expect(DashboardSignInApproveParamsSchema.safeParse({ code: "K7QM-4XRT", preset }).success, preset).toBe(false);
    expect(
      DashboardSignInApproveParamsSchema.safeParse({ code: "K7QM-4XRT", permissions: ["config.write"] }).success,
    ).toBe(false);
  });

  it("pushes that the waiting requests changed, and nothing about any of them (2.106)", () => {
    expect(DASHBOARD_SIGNIN_CHANGED).toBe("dashboard.signin.changed");
    expect(NOTIFICATION_METHODS).toContain(DASHBOARD_SIGNIN_CHANGED);
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(106);
    const parsed = parseNotification({
      method: DASHBOARD_SIGNIN_CHANGED,
      params: { subscriptionId: "sub-1", at: "2026-12-11T10:00:01.000Z", code: "K7QM-4XRT", remote: "192.0.2.10" },
    });
    // A client never holds a code it did not read: whatever else a frame carried is dropped.
    expect(parsed).toEqual({
      method: DASHBOARD_SIGNIN_CHANGED,
      params: { subscriptionId: "sub-1", at: "2026-12-11T10:00:01.000Z" },
    });
    expect(Object.keys(DashboardSignInChangedParamsSchema.shape).sort()).toEqual(["at", "subscriptionId"]);
  });
});
