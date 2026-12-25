/**
 * #2009: the page's packet reader (`src/read-packet.ts`) agrees with the contract's own decoder,
 * `parseDashboardPacket`, on every packet and case in `fixtures/dashboard-v1`, for every kind the
 * page reads (`READ_KINDS`: the session, the overview, the four row packets, a hub's relayed rows
 * with `member`, and the fleet, #2013): the same verdict,
 * the same reason, and for an `invalid` case with a fixed path, the same path. A kind the page does
 * not read, or one the contract does not name, is refused. The identity check refuses the
 * `wrong-daemon` and `wrong-principal` cases the decoder accepts.
 */
import { describe, expect, it } from "vitest";
import { parseDashboardPacket } from "@orrery/protocol";
import { PACKET_KINDS, READ_KINDS, type ReadKind } from "../src/contract.js";
import { readPacket, sameIdentity, type OverviewPacket, type SessionPacket } from "../src/read-packet.js";
import { CASES, casePacket, PACKETS } from "./fixtures.js";

const ALL_PACKETS = PACKETS as Record<string, unknown>;
const ROW_KINDS = ["runs", "run", "attention", "agents", "files"] as const;
const includes = (list: readonly string[], value: string): boolean => list.includes(value);

describe("readPacket", () => {
  it.each([...READ_KINDS])("reads the canonical %s packet as the contract does", (kind) => {
    const read = readPacket(ALL_PACKETS[kind], kind);
    expect(read.ok).toBe(true);
    expect(parseDashboardPacket(ALL_PACKETS[kind], kind).ok).toBe(true);
  });

  it("reads every kind the contract names, and has fixtures of each", () => {
    // `fleet` (#2012) is read since the Fleet screen (#2013).
    expect([...READ_KINDS]).toEqual([...PACKET_KINDS]);
    expect(new Set(CASES.map((c) => c.base))).toEqual(new Set(PACKET_KINDS));
    expect(new Set(Object.keys(ALL_PACKETS))).toEqual(new Set(PACKET_KINDS));
    for (const kind of ROW_KINDS) expect(CASES.filter((c) => c.base === kind).length, kind).toBeGreaterThan(10);
    expect(CASES.filter((c) => c.base === "fleet").length).toBeGreaterThan(10);
  });

  /** A row packet a hub relayed from a member (`member`, 2.97). */
  const relayed = (c: (typeof CASES)[number]): boolean => c.changes.some((change) => change.path === "/member");
  const READ_CASES = CASES.filter((c) => includes(READ_KINDS, c.base));

  it.each(READ_CASES.map((c) => [c.id, c] as const))("agrees with the contract decoder on %s", (id, fixture) => {
    const packet = casePacket(id);
    const kind = fixture.base as ReadKind;
    const contract = parseDashboardPacket(packet, kind);
    const page = readPacket(packet, kind);
    expect(contract.ok, "the fixture says").toBe(fixture.decode === "accept");
    expect(page.ok).toBe(contract.ok);
    if (!page.ok && !contract.ok) {
      expect(page.reason).toBe(contract.reason);
      if (fixture.reason) expect(page.reason).toBe(fixture.reason);
      if ("path" in fixture && typeof (fixture as { path?: string }).path === "string")
        expect(page.path).toBe((fixture as { path?: string }).path);
    }
  });

  it("has relayed cases of each row kind, accepted and refused, and keeps the member of each it reads", () => {
    expect(new Set(CASES.filter(relayed).map((c) => c.base))).toEqual(new Set(ROW_KINDS));
    expect(CASES.filter(relayed).some((c) => c.decode === "accept")).toBe(true);
    expect(CASES.filter(relayed).some((c) => c.decode === "reject")).toBe(true);
    for (const fixture of CASES.filter((c) => relayed(c) && c.decode === "accept")) {
      const read = readPacket(casePacket(fixture.id), fixture.base as ReadKind);
      if (!read.ok) throw new Error(fixture.id);
      const contract = parseDashboardPacket(casePacket(fixture.id), fixture.base as ReadKind);
      if (!contract.ok) throw new Error(fixture.id);
      expect((read.value as { member?: unknown }).member, fixture.id).toEqual(
        (contract.value as { member?: unknown }).member,
      );
    }
    // A packet about the daemon that answered carries none.
    const own = readPacket(ALL_PACKETS.runs, "runs");
    expect(own.ok && "member" in own.value).toBe(false);
  });

  it("keeps a fleet member's fields and drops what the contract does not name", () => {
    const read = readPacket(casePacket("fleet-unknown-field"), "fleet");
    if (!read.ok) throw new Error("fleet");
    expect(JSON.stringify(read.value)).not.toContain("synthetic-ignored");
    const contract = parseDashboardPacket(ALL_PACKETS.fleet, "fleet");
    const canonical = readPacket(ALL_PACKETS.fleet, "fleet");
    if (!contract.ok || !canonical.ok) throw new Error("fleet");
    expect(canonical.value.data.members.map((m) => [m.id, m.state, m.reason, m.lastHeardAt, m.link])).toEqual(
      (contract.value.data as { members: Record<string, unknown>[] }).members.map((m) => [
        m.id,
        m.state,
        m.reason,
        m.lastHeardAt,
        m.link,
      ]),
    );
  });

  it.each(CASES.map((c) => [c.id, c] as const))("refuses %s when another kind is asked for", (id, fixture) => {
    const packet = casePacket(id);
    for (const expected of READ_KINDS.filter((kind) => kind !== fixture.base)) {
      const page = readPacket(packet, expected);
      const contract = parseDashboardPacket(packet, expected);
      expect(page.ok, expected).toBe(false);
      expect(contract.ok, expected).toBe(false);
      if (!page.ok && !contract.ok) expect(page.reason, expected).toBe(contract.reason);
    }
  });

  it("refuses a kind the contract does not name", () => {
    const future = { ...(ALL_PACKETS.runs as object), kind: "future" };
    expect(readPacket(future, "runs")).toEqual({ ok: false, reason: "unknown-kind" });
    expect(parseDashboardPacket(future, "runs")).toMatchObject({ ok: false, reason: "unknown-kind" });
  });

  it("drops what the contract does not name", () => {
    for (const id of ["unknown-field", "unknown-field-in-section", "forbidden-with-value", "ninth-status"]) {
      const read = readPacket(casePacket(id), "overview");
      if (!read.ok) throw new Error(id);
      const text = JSON.stringify(read.value);
      expect(text, id).not.toMatch(/futureHint|synthetic-ignored|paused/);
      if (id === "forbidden-with-value") expect(read.value.data?.agents).toEqual({ state: "forbidden" });
    }
    for (const [id, kind] of [
      ["runs-row-unknown-field", "runs"],
      ["run-step-unknown-field", "run"],
      ["attention-unknown-source", "attention"],
      ["attention-item-unknown-field", "attention"],
      ["agents-unknown-field", "agents"],
    ] as const) {
      const read = readPacket(casePacket(id), kind);
      if (!read.ok) throw new Error(id);
      expect(JSON.stringify(read.value), id).not.toMatch(/synthetic-ignored|"vars"|"prompt"|"command"|"message"/);
    }
  });

  it("keeps status and structure of a row, and no artifact reference or evidence", () => {
    const run = readPacket(ALL_PACKETS.run, "run");
    if (!run.ok || !run.value.data || run.value.data.run.state !== "ok") throw new Error("run");
    expect(run.value.data.run.value).not.toHaveProperty("artifacts");
    expect(run.value.data.run.value.steps.map((s) => s.status)).toEqual([
      "succeeded",
      "failed",
      "succeeded",
      "waiting",
    ]);
    const attention = readPacket(ALL_PACKETS.attention, "attention");
    if (!attention.ok || attention.value.data?.attention.state !== "ok") throw new Error("attention");
    for (const item of attention.value.data.attention.value.items) expect(item).not.toHaveProperty("evidence");
    // An unknown source keeps only that something waits, where, and since when.
    const generic = readPacket(casePacket("attention-unknown-source"), "attention");
    if (!generic.ok || generic.value.data?.attention.state !== "ok") throw new Error("generic");
    expect(Object.keys(generic.value.data.attention.value.items[0]!).sort()).toEqual(["openedAt", "runId", "source"]);
  });

  it.each(["overview", ...ROW_KINDS] as const)("reads the %s `unchanged` answer as no data", (kind) => {
    const read = readPacket(casePacket(`${kind}-unchanged`), kind);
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

  it.each([...ROW_KINDS, "fleet"] as const)("accepts the canonical %s packet as this sign-in's", (kind) => {
    const read = readPacket(ALL_PACKETS[kind], kind);
    if (!read.ok) throw new Error(kind);
    expect(sameIdentity(read.value, session.value)).toBe(true);
  });
});
