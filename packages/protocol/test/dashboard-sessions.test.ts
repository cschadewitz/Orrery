/**
 * #2017 (protocol 2.155): the owner's dashboard methods decode every shared fixture as it says,
 * and the method lists keep them apart from the packet reads a browser session may call.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import type { z } from "zod";
import {
  DASHBOARD_METHODS,
  DASHBOARD_OWNER_METHODS,
  DISCOVERY_ADDED_AFTER_2_36,
  DashboardSessionIdSchema,
  DashboardSessionsListResultSchema,
  DashboardSessionsRevokeParamsSchema,
  DashboardSessionsRevokeResultSchema,
  DashboardStatusResultSchema,
  PROTOCOL_VERSION,
} from "../src/index.js";

interface Case {
  id: string;
  decode: "accept" | "refuse";
  value: unknown;
  expectation: string;
}

const cases = JSON.parse(
  readFileSync(fileURLToPath(new URL("../fixtures/dashboard-sessions-v1/cases.json", import.meta.url)), "utf8"),
) as Record<"status" | "list" | "revoke", Case[]>;

const schemas: Record<keyof typeof cases, z.ZodType> = {
  status: DashboardStatusResultSchema,
  list: DashboardSessionsListResultSchema,
  revoke: DashboardSessionsRevokeResultSchema,
};

describe("the owner's dashboard methods (2.155)", () => {
  for (const [method, list] of Object.entries(cases) as [keyof typeof cases, Case[]][])
    for (const entry of list)
      it(`${method}: ${entry.id} is ${entry.decode}ed`, () => {
        expect(schemas[method].safeParse(entry.value).success, entry.expectation).toBe(entry.decode === "accept");
      });

  it("covers every method with both kinds of case", () => {
    for (const list of Object.values(cases)) {
      expect(list.some((entry) => entry.decode === "accept")).toBe(true);
      expect(list.some((entry) => entry.decode === "refuse")).toBe(true);
    }
  });

  it("are not packet reads, and are each listed for discovery after 2.36", () => {
    expect([...DASHBOARD_OWNER_METHODS]).toEqual([
      "dashboard.status",
      "dashboard.sessions.list",
      "dashboard.sessions.revoke",
    ]);
    for (const method of DASHBOARD_OWNER_METHODS) {
      expect(DASHBOARD_METHODS as readonly string[]).not.toContain(method);
      expect(DISCOVERY_ADDED_AFTER_2_36).toContain(method);
    }
    // Landed after 2.158, which stays the version: clients gate on hello.methods.
    expect(PROTOCOL_VERSION).toEqual({ major: 2, minor: 158 });
  });

  it("takes only a public id to revoke", () => {
    expect(DashboardSessionsRevokeParamsSchema.safeParse({ id: "ds_Q2FzZXlTZXNzaW9u" }).success).toBe(true);
    for (const id of ["A".repeat(43), "ds_", "ds_Q2FzZXlTZXNzaW9uX", "Q2FzZXlTZXNzaW9uAAA", "ds_Q2FzZXlTZXNz+W9u"])
      expect(DashboardSessionIdSchema.safeParse(id).success, id).toBe(false);
    expect(DashboardSessionsRevokeParamsSchema.safeParse({ id: "ds_Q2FzZXlTZXNzaW9u", all: true }).success).toBe(false);
  });
});
