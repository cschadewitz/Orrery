/**
 * #2009: the page's packet reader (`src/read-packet.ts`) agrees with the contract's own decoder,
 * `parseDashboardPacket`, on every packet and case in `fixtures/dashboard-v1`, for every kind the
 * page reads (`READ_KINDS`: the session, the overview and the four row packets): the same verdict,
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
const ROW_KINDS = ["runs", "run", "attention", "agents"] as const;
const includes = (list: readonly string[], value: string): boolean => list.includes(value);

describe("readPacket", () => {
  it.each([...READ_KINDS])("reads the canonical %s packet as the contract does", (kind) => {
    const read = readPacket(ALL_PACKETS[kind], kind);
    expect(read.ok).toBe(true);
    expect(parseDashboardPacket(ALL_PACKETS[kind], kind).ok).toBe(true);
  });

  it("reads every kind the contract names but `fleet`, and has fixtures of each", () => {
    // `fleet` (#2012) is not browser-readable yet; the Fleet screen (#2013) adds it.
    expect([...READ_KINDS]).toEqual(PACKET_KINDS.filter((kind) => kind !== "fleet"));
    expect(new Set(CASES.map((c) => c.base))).toEqual(new Set(PACKET_KINDS));
    expect(new Set(Object.keys(ALL_PACKETS))).toEqual(new Set(PACKET_KINDS));
    for (const kind of ROW_KINDS) expect(CASES.filter((c) => c.base === kind).length, kind).toBeGreaterThan(10);
  });

  /** A row packet a hub relayed from a member (`member`, 2.158): the page reads none yet. */
  const relayed = (c: (typeof CASES)[number]): boolean => c.changes.some((change) => change.path === "/member");
  const READ_CASES = CASES.filter((c) => includes(READ_KINDS, c.base) && !relayed(c));
  const UNREAD_CASES = CASES.filter((c) => !includes(READ_KINDS, c.base) || relayed(c));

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

  it.each(UNREAD_CASES.map((c) => [c.id, c] as const))(
    "refuses %s, of a kind the page does not read",
    (id, fixture) => {
      const read = readPacket(casePacket(id), fixture.base as ReadKind);
      expect(read).toMatchObject({ ok: false, reason: "unexpected-kind", unsupported: true });
    },
  );

  it("has relayed cases of each row kind, which the contract decides and the page refuses", () => {
    expect(new Set(CASES.filter(relayed).map((c) => c.base))).toEqual(new Set(ROW_KINDS));
    expect(CASES.filter(relayed).some((c) => c.decode === "accept")).toBe(true);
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

  it("refuses a kind the contract does not name, and a kind the page does not read", () => {
    const future = { ...(ALL_PACKETS.runs as object), kind: "future" };
    expect(readPacket(future, "runs")).toEqual({ ok: false, reason: "unknown-kind" });
    expect(parseDashboardPacket(future, "runs")).toMatchObject({ ok: false, reason: "unknown-kind" });
    expect(readPacket(ALL_PACKETS.fleet, "fleet" as ReadKind)).toMatchObject({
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

  it.each(ROW_KINDS)("accepts the canonical %s packet as this sign-in's", (kind) => {
    const read = readPacket(ALL_PACKETS[kind], kind);
    if (!read.ok) throw new Error(kind);
    expect(sameIdentity(read.value, session.value)).toBe(true);
  });
});
