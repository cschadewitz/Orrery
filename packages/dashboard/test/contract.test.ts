/**
 * #2009: the contract values the page restates (`src/contract.ts`, because importing them would
 * put zod in the embedded page) equal the protocol's own, and the status and health lists the
 * page takes from `@orrery/design` are the contract's.
 */
import { describe, expect, it } from "vitest";
import * as protocol from "@orrery/protocol";
import { AGENT_HEALTH_STATES, RUN_STATUSES } from "@orrery/design";
import * as contract from "../src/contract.js";

describe("the restated contract", () => {
  it("equals the protocol's values", () => {
    expect(contract.SESSION_METHOD).toBe(protocol.DASHBOARD_SESSION_METHOD);
    expect(contract.OVERVIEW_METHOD).toBe(protocol.DASHBOARD_OVERVIEW_METHOD);
    expect(contract.PACKET_KINDS).toEqual(protocol.DASHBOARD_PACKET_KINDS);
    expect(contract.SCHEMA_MAJOR).toBe(protocol.DASHBOARD_SCHEMA_MAJOR);
    expect(contract.PROTOCOL_MAJOR).toBe(protocol.DASHBOARD_PROTOCOL_MAJOR);
    expect(contract.SECTIONS).toEqual(protocol.DASHBOARD_SECTIONS);
    expect(contract.SECTION_STATES).toEqual(protocol.DASHBOARD_SECTION_STATES);
    expect(contract.UNAVAILABLE_REASONS).toEqual(protocol.DASHBOARD_UNAVAILABLE_REASONS);
    expect(contract.SECTION_GRANTS).toEqual(protocol.DASHBOARD_SECTION_GRANTS);
    expect(contract.LIMITS).toEqual(protocol.PROJECTION_LIMITS);
    expect(contract.ID_LENGTH).toBe(protocol.PROJECTION_ID_LENGTH);
  });

  it("counts the contract's statuses and health states", () => {
    expect(RUN_STATUSES).toEqual(protocol.DISPLAY_STATUSES);
    expect(AGENT_HEALTH_STATES).toEqual(protocol.AGENT_HEALTH_STATES);
  });
});
