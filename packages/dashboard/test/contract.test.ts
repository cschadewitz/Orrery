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
    expect(contract.SUMMARY_LENGTH).toBe(protocol.PROJECTION_SUMMARY_LENGTH);
    expect(contract.CURSOR_LENGTH).toBe(protocol.PROJECTION_CURSOR_LENGTH);
    expect(contract.NAME_LENGTH).toBe(protocol.PROJECTION_NAME_LENGTH);
    expect(contract.RUNS_METHOD).toBe(protocol.DASHBOARD_RUNS_METHOD);
    expect(contract.RUN_METHOD).toBe(protocol.DASHBOARD_RUN_METHOD);
    expect(contract.ATTENTION_METHOD).toBe(protocol.DASHBOARD_ATTENTION_METHOD);
    expect(contract.AGENTS_METHOD).toBe(protocol.DASHBOARD_AGENTS_METHOD);
    expect(contract.PART_GRANTS).toEqual(protocol.DASHBOARD_PART_GRANTS);
    expect(contract.ATTENTION_SOURCES).toEqual(protocol.PROJECTION_ATTENTION_SOURCES);
    expect(contract.EVENTS_PATH).toBe(protocol.DASHBOARD_EVENTS_PATH);
    expect(contract.SIGNIN_PATH).toBe(protocol.DASHBOARD_SIGNIN_PATH);
    expect(contract.SIGNIN_WAIT_PATH).toBe(protocol.DASHBOARD_SIGNIN_WAIT_PATH);
    expect(contract.SIGNIN_CODE_ALPHABET).toBe(protocol.DASHBOARD_SIGNIN_CODE_ALPHABET);
    expect(contract.SIGNIN_CODE_LENGTH).toBe(protocol.DASHBOARD_SIGNIN_CODE_LENGTH);
    expect(contract.SIGNIN_POLL_MS).toBe(protocol.DASHBOARD_SIGNIN_LIMITS.pollMs);
    expect(contract.EVENTS_HEARTBEAT_MS).toBe(protocol.DASHBOARD_EVENTS_HEARTBEAT_MS);
    expect(contract.EVENT_LENGTH).toBe(protocol.DASHBOARD_EVENT_LENGTH);
    expect(contract.INVALIDATED).toBe(protocol.DASHBOARD_INVALIDATED);
    expect(contract.COLLECTIONS).toEqual(protocol.DASHBOARD_COLLECTIONS);
    expect(contract.RUN_COLLECTIONS).toEqual(protocol.DASHBOARD_RUN_COLLECTIONS);
    expect(contract.INVALIDATION_REASONS).toEqual(protocol.DASHBOARD_INVALIDATION_REASONS);
    // The page reads every method a browser session may call, `dashboard.fleet` (#2013) included.
    expect(contract.READ_KINDS).toEqual(protocol.DASHBOARD_PACKET_KINDS);
    expect(contract.FLEET_METHOD).toBe(protocol.DASHBOARD_FLEET_METHOD);
    expect(contract.FILES_METHOD).toBe(protocol.DASHBOARD_FILES_METHOD);
    expect(contract.FILES_PATH).toBe(protocol.DASHBOARD_FILES_PATH);
    expect(contract.FILE_TOKEN).toEqual(protocol.DASHBOARD_FILE_TOKEN);
    expect(contract.FILE_PREVIEWS).toEqual(protocol.DASHBOARD_FILE_PREVIEWS);
    expect(contract.FILE_NAME_LENGTH).toBe(protocol.DASHBOARD_FILE_NAME_LENGTH);
    expect(contract.FLEET_MAX_MEMBERS).toBe(protocol.DASHBOARD_FLEET_MAX_MEMBERS);
    expect(contract.MEMBER_STATES).toEqual(protocol.DASHBOARD_MEMBER_STATES);
    expect(contract.MEMBER_REASONS).toEqual(protocol.DASHBOARD_MEMBER_REASONS);
    expect(contract.MEMBER_LINKS).toEqual(protocol.DASHBOARD_MEMBER_LINKS);
    expect(contract.RELAY_STATES).toEqual(protocol.DASHBOARD_RELAY_STATES);
  });

  it("counts the contract's statuses and health states", () => {
    expect(RUN_STATUSES).toEqual(protocol.DISPLAY_STATUSES);
    expect(AGENT_HEALTH_STATES).toEqual(protocol.AGENT_HEALTH_STATES);
  });
});
