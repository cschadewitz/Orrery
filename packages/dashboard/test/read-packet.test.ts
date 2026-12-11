/**
 * #2009: the page's packet reader (`src/read-packet.ts`) agrees with the contract's own decoder,
 * `parseDashboardPacket`, on every packet and case in `fixtures/dashboard-v1`: the same verdict,
 * the same reason, and for an `invalid` case with a fixed path, the same path. The identity check
 * refuses the `wrong-daemon` and `wrong-principal` cases the decoder accepts.
 */
import { describe, expect, it } from "vitest";
import { parseDashboardPacket } from "@orrery/protocol";
import { readPacket, sameIdentity, type OverviewPacket, type SessionPacket } from "../src/read-packet.js";
import { CASES, casePacket, PACKETS } from "./fixtures.js";

const kindOf = (id: string) => (CASES.find((c) => c.id === id)!.base === "session" ? "session" : "overview");

describe("readPacket", () => {
  it.each(["session", "overview"] as const)("reads the canonical %s packet", (kind) => {
    const read = readPacket(PACKETS[kind], kind as "session");
    expect(read.ok).toBe(true);
  });

  it.each(CASES.map((c) => [c.id, c] as const))("agrees with the contract decoder on %s", (id, fixture) => {
    const packet = casePacket(id);
    const kind = kindOf(id);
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
