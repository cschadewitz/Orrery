/**
 * #2009: the page's packet reader (`src/read-packet.ts`) agrees with the contract's own decoder,
 * `parseDashboardPacket`, on every packet and case in `fixtures/dashboard-v1` of a kind the page
 * reads (`READ_KINDS`): the same verdict, the same reason, and for an `invalid` case with a fixed
 * path, the same path. Every packet and case of any other kind is refused as unsupported, with the
 * reason the decoder gives when asked for a kind the page reads, so a method added to the contract
 * is never read by another kind's rules. The identity check refuses the `wrong-daemon` and
 * `wrong-principal` cases the decoder accepts.
 */
import { describe, expect, it } from "vitest";
import { parseDashboardPacket } from "@orrery/protocol";
import { PACKET_KINDS, READ_KINDS, type ReadKind } from "../src/contract.js";
import { readPacket, sameIdentity, type OverviewPacket, type SessionPacket } from "../src/read-packet.js";
import { CASES, casePacket, PACKETS } from "./fixtures.js";

const isRead = (kind: string): kind is ReadKind => (READ_KINDS as readonly string[]).includes(kind);
const READ_CASES = CASES.filter((c) => isRead(c.base));
const OTHER_CASES = CASES.filter((c) => !isRead(c.base));
const ALL_PACKETS = PACKETS as Record<string, unknown>;
const OTHER_PACKETS = Object.keys(ALL_PACKETS).filter((kind) => !isRead(kind));

describe("readPacket", () => {
  it.each(["session", "overview"] as const)("reads the canonical %s packet", (kind) => {
    const read = readPacket(PACKETS[kind], kind as "session");
    expect(read.ok).toBe(true);
  });

  it("has fixtures of every kind, read or not", () => {
    expect(new Set(CASES.map((c) => c.base))).toEqual(new Set(PACKET_KINDS));
    expect(new Set(Object.keys(ALL_PACKETS))).toEqual(new Set(PACKET_KINDS));
    expect(OTHER_CASES.length).toBeGreaterThan(0);
  });

  it.each(READ_CASES.map((c) => [c.id, c] as const))("agrees with the contract decoder on %s", (id, fixture) => {
    const packet = casePacket(id);
    const kind = fixture.base as ReadKind;
    const contract = parseDashboardPacket(packet, kind);
    const page = kind === "session" ? readPacket(packet, "session") : readPacket(packet, "overview");
    expect(contract.ok, "the fixture says").toBe(fixture.decode === "accept");
    expect(page.ok).toBe(contract.ok);
    if (!page.ok && !contract.ok) {
      expect(page.reason).toBe(contract.reason);
      if (fixture.reason) expect(page.reason).toBe(fixture.reason);
      if ("path" in fixture && typeof (fixture as { path?: string }).path === "string")
        expect(page.path).toBe((fixture as { path?: string }).path);
    }
  });

  it.each(OTHER_PACKETS)("refuses the canonical %s packet as unsupported", (kind) => {
    for (const expected of READ_KINDS) {
      expect(readPacket(ALL_PACKETS[kind], expected as "session")).toEqual({
        ok: false,
        reason: "unexpected-kind",
        unsupported: true,
      });
      expect(parseDashboardPacket(ALL_PACKETS[kind], expected)).toMatchObject({ ok: false, reason: "unexpected-kind" });
    }
  });

  it.each(OTHER_CASES.map((c) => [c.id, c] as const))("refuses %s, a kind it does not read", (id) => {
    const packet = casePacket(id);
    for (const expected of READ_KINDS) {
      const page = readPacket(packet, expected as "session");
      const contract = parseDashboardPacket(packet, expected);
      expect(page.ok, expected).toBe(false);
      expect(contract.ok, expected).toBe(false);
      if (!page.ok && !contract.ok) expect(page.reason, expected).toBe(contract.reason);
    }
  });

  it("refuses a request for a kind it does not read", () => {
    expect(readPacket(ALL_PACKETS.runs, "runs" as "session")).toEqual({
      ok: false,
      reason: "unexpected-kind",
      unsupported: true,
    });
  });

  it("drops what the contract does not name", () => {
    for (const id of ["unknown-field", "unknown-field-in-section", "forbidden-with-value", "ninth-status"]) {
      const read = readPacket(casePacket(id), "overview");
      if (!read.ok) throw new Error(id);
      const text = JSON.stringify(read.value);
      expect(text, id).not.toMatch(/futureHint|synthetic-ignored|paused/);
      if (id === "forbidden-with-value") expect(read.value.data?.agents).toEqual({ state: "forbidden" });
    }
  });

  it("reads `unchanged` as no data", () => {
    const read = readPacket(casePacket("overview-unchanged"), "overview");
    expect(read.ok && read.value.data).toBeUndefined();
  });

  it("refuses a packet of another kind", () => {
    expect(readPacket(PACKETS.session, "overview")).toEqual({ ok: false, reason: "unexpected-kind" });
  });
});

describe("sameIdentity", () => {
  const session = readPacket(PACKETS.session, "session") as { ok: true; value: SessionPacket };
  it("accepts the canonical overview and refuses another boot or principal", () => {
    const own = readPacket(PACKETS.overview, "overview") as { ok: true; value: OverviewPacket };
    expect(sameIdentity(own.value, session.value)).toBe(true);
    for (const id of ["wrong-daemon", "wrong-principal"]) {
      const read = readPacket(casePacket(id), "overview") as { ok: true; value: OverviewPacket };
      expect(read.ok, id).toBe(true);
      expect(sameIdentity(read.value, session.value), id).toBe(false);
    }
  });
});
