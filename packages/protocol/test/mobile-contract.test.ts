import { readFile } from "node:fs/promises";
import { describe, expect, it } from "vitest";
import { FEATURES, featureEnabled } from "@orrery/core";
import {
  decodeMobileJson,
  decodeMobilePacket,
  DISPLAY_STATUSES,
  isKnownAttentionItem,
  MOBILE_ATTENTION_SOURCES,
  MOBILE_COMPANION_FLAG,
  MOBILE_INVALIDATED,
  MOBILE_MAX_DEPTH,
  MOBILE_MAX_PAGE_SIZE,
  MOBILE_PACKET_BYTES,
  MOBILE_PACKET_KINDS,
  MOBILE_PAGE_SIZE,
  MOBILE_PROTOCOL_MAJOR,
  MOBILE_REJECT_REASONS,
  MOBILE_TEXT_BYTES,
  MobileRunsParamsSchema,
  NotificationMessageSchema,
  OPERATOR_CONTENT_BYTES,
  OPERATOR_MAX_PAGE_SIZE,
  OPERATOR_MAX_RESULT_BYTES,
  OPERATOR_PAGE_SIZE,
  parseMobileInvalidated,
  parseMobilePacket,
  PROTOCOL_VERSION,
  type MobileRejectReason,
} from "../src/index.js";

/** The shared fixtures, where the Swift package will read them too. */
const fixture = async (name: string) =>
  JSON.parse(await readFile(new URL(`../fixtures/mobile-v1/${name}.json`, import.meta.url), "utf8"));

type Json = Record<string, any>;
interface Case {
  id: string;
  base: string;
  changes: { path: string; value?: unknown; remove?: boolean }[];
  decode: "accept" | "reject";
  reason?: MobileRejectReason;
  expectation: string;
}

const packets: Record<string, Json> = await fixture("packets");
const notifications: Record<string, Json> = await fixture("notifications");
const local: Record<string, Json> = await fixture("local");
const cases: Case[] = await fixture("cases");
const scenarios: { id: string; steps: Json[]; expected: string[] }[] = await fixture("scenarios");

/** The fixtures' patch dialect (fixtures/mobile-v1/README.md). */
function materialize(entry: Case): Json {
  const result = structuredClone({ ...packets, ...notifications, ...local }[entry.base]!);
  for (const change of entry.changes) {
    const parts = change.path
      .slice(1)
      .split("/")
      .map((part) => part.replaceAll("~1", "/").replaceAll("~0", "~"));
    const last = parts.pop()!;
    const target = parts.reduce((at, part) => at[part], result);
    if (change.remove) delete target[last];
    else target[last] = structuredClone(change.value);
  }
  return result;
}

const bytes = (value: unknown) => new TextEncoder().encode(typeof value === "string" ? value : JSON.stringify(value));
const refused = (reason: MobileRejectReason) => expect.objectContaining({ ok: false, reason });
const packet = (name: string) => structuredClone(packets[name]!);

describe("mobile-companion flag (#472)", () => {
  it("is registered incubating against the tracking issue, and off by default", () => {
    expect(FEATURES.find((flag) => flag.name === MOBILE_COMPANION_FLAG)).toMatchObject({
      stage: "incubating",
      issue: 472,
    });
    expect(featureEnabled(MOBILE_COMPANION_FLAG, { env: {} })).toBe(false);
    expect(featureEnabled(MOBILE_COMPANION_FLAG, { env: { ORRERY_INCUBATING: MOBILE_COMPANION_FLAG } })).toBe(true);
  });
});

describe("mobile read contract v1: canonical packets", () => {
  it("has one canonical packet per kind", () => {
    expect(Object.keys(packets).sort()).toEqual([...MOBILE_PACKET_KINDS].sort());
    for (const [id, value] of Object.entries(packets)) expect(value.kind).toBe(id);
  });

  it.each(Object.keys(packets))("decodes %s from bytes, as its own kind only", (id) => {
    const kind = id as (typeof MOBILE_PACKET_KINDS)[number];
    expect(decodeMobilePacket(bytes(packets[id]), kind)).toEqual({ ok: true, value: packets[id] });
    for (const other of MOBILE_PACKET_KINDS.filter((candidate) => candidate !== kind))
      expect(parseMobilePacket(packets[id], other)).toEqual({ ok: false, reason: "unexpected-kind" });
  });

  it("holds only allowlisted fields: decoding drops nothing from a canonical packet", () => {
    for (const value of Object.values(packets)) {
      const parsed = parseMobilePacket(value);
      expect(parsed).toEqual({ ok: true, value });
    }
  });

  it("covers the eight run statuses, each known source, and the limits a session states", () => {
    expect(packets.runs!.data.items.map((run: Json) => run.status)).toEqual([...DISPLAY_STATUSES]);
    expect(packets.approvals!.data.items.map((item: Json) => item.source)).toEqual([...MOBILE_ATTENTION_SOURCES]);
    expect(packets.session!.data.limits).toEqual({
      pageSize: MOBILE_PAGE_SIZE,
      maxPageSize: MOBILE_MAX_PAGE_SIZE,
      textBytes: MOBILE_TEXT_BYTES,
      packetBytes: MOBILE_PACKET_BYTES,
    });
  });

  it("keeps the operator read model's bounds and the daemon's protocol major", () => {
    expect([MOBILE_PAGE_SIZE, MOBILE_MAX_PAGE_SIZE, MOBILE_TEXT_BYTES, MOBILE_PACKET_BYTES]).toEqual([
      OPERATOR_PAGE_SIZE,
      OPERATOR_MAX_PAGE_SIZE,
      OPERATOR_CONTENT_BYTES,
      OPERATOR_MAX_RESULT_BYTES,
    ]);
    expect(MOBILE_PROTOCOL_MAJOR).toBe(PROTOCOL_VERSION.major);
  });

  it("references only what the fixtures hold: steps, artifacts and evidence line up", () => {
    const runs = new Map<string, Json>(packets.runs!.data.items.map((run: Json) => [run.runId, run]));
    for (const item of packets.approvals!.data.items) {
      const run = runs.get(item.runId)!;
      expect(run.steps.map((step: Json) => step.stepRunId)).toContain(item.stepRunId);
      for (const artifactId of item.evidence.artifactIds)
        expect(run.artifacts.map((artifact: Json) => artifact.artifactId)).toContain(artifactId);
    }
    const artifact = packets.artifact!.data;
    expect(runs.get(artifact.runId)!.artifacts).toContainEqual({
      artifactId: artifact.artifactId,
      stepRunId: artifact.stepRunId,
      mediaType: artifact.mediaType,
      revision: artifact.revision,
    });
  });
});

describe("mobile read contract v1: notifications", () => {
  it.each(Object.keys(notifications))("reads %s as a mobile.invalidated notification", (id) => {
    const message = NotificationMessageSchema.parse(notifications[id]);
    expect(message.method).toBe(MOBILE_INVALIDATED);
    expect(parseMobileInvalidated(message.params)).toEqual({ ok: true, value: notifications[id]!.params });
  });

  it("drops anything an invalidation carries beyond what to reread", () => {
    const parsed = parseMobileInvalidated({ collection: "runs", reason: "changed", title: "not for display" });
    expect(parsed).toEqual({ ok: true, value: { collection: "runs", reason: "changed" } });
  });
});

describe("mobile read contract v1: cases.json", () => {
  const decode = (entry: Case) => {
    const value = materialize(entry);
    if (entry.base in packets) return decodeMobilePacket(bytes(value));
    if (entry.base in notifications) return parseMobileInvalidated(value.params);
    return undefined;
  };

  it("names every case once, with a base that exists and a known reason for each refusal", () => {
    const ids = new Set([...Object.keys(packets), ...Object.keys(notifications), ...Object.keys(local)]);
    for (const entry of cases) {
      expect(ids.has(entry.id), entry.id).toBe(false);
      ids.add(entry.id);
      expect(entry.expectation, entry.id).toBeTruthy();
      expect(() => materialize(entry), entry.id).not.toThrow();
      if (entry.decode === "reject") expect(MOBILE_REJECT_REASONS, entry.id).toContain(entry.reason);
      else expect(entry.reason, entry.id).toBeUndefined();
    }
  });

  const decodable = cases.filter((entry) => !(entry.base in local));
  it.each(decodable.filter((entry) => entry.decode === "reject").map((entry) => [entry.id, entry] as const))(
    "refuses %s with its stated reason",
    (_, entry) => {
      expect(decode(entry)).toEqual(refused(entry.reason!));
    },
  );

  it.each(decodable.filter((entry) => entry.decode === "accept").map((entry) => [entry.id, entry] as const))(
    "accepts %s",
    (_, entry) => {
      expect(decode(entry)).toMatchObject({ ok: true });
    },
  );

  it("covers both outcomes and every kind", () => {
    expect(decodable.filter((entry) => entry.decode === "reject").length).toBeGreaterThan(20);
    for (const kind of MOBILE_PACKET_KINDS) expect(decodable.some((entry) => entry.base === kind)).toBe(true);
  });

  it("decodes an additive field and drops it", () => {
    const entry = cases.find((candidate) => candidate.id === "unknown-field")!;
    const parsed = decode(entry);
    expect(parsed).toEqual({ ok: true, value: packets.runs });
    expect(JSON.stringify(parsed)).not.toContain("synthetic-ignored");
  });

  it("says where an invalid value sits and never repeats it", () => {
    const parsed = decode(cases.find((candidate) => candidate.id === "unknown-status")!);
    expect(parsed).toEqual({ ok: false, reason: "invalid", path: "data.items.0.status" });
  });
});

describe("mobile read contract v1: an unknown attention source", () => {
  const withSource = (index: number, source: unknown) => {
    const value = packet("approvals");
    value.data.items[index].source = source;
    return value;
  };

  it("degrades that one item to a generic row and leaves the rest of the packet alone", () => {
    const parsed = parseMobilePacket(withSource(1, "coordinator-question"), "approvals");
    if (!parsed.ok) throw new Error(parsed.reason);
    const { items, waiting } = parsed.value.data;
    const original = packets.approvals!.data;
    expect(waiting).toBe(original.waiting);
    expect(items).toHaveLength(original.items.length);
    expect(items[0]).toEqual(original.items[0]);
    expect(items[2]).toEqual(original.items[2]);
    expect(items[1]).toEqual({
      source: "coordinator-question",
      runId: original.items[1].runId,
      openedAt: original.items[1].openedAt,
    });
    expect(items.map(isKnownAttentionItem)).toEqual([true, false, true]);
  });

  it("keeps nothing a later source defines, and needs only a run and a time", () => {
    const parsed = decodeMobilePacket(
      bytes(materialize(cases.find((entry) => entry.id === "unknown-source-new-shape")!)),
      "approvals",
    );
    expect(parsed).toMatchObject({ ok: true });
    expect(JSON.stringify(parsed)).not.toContain("thread");
  });

  it("never lets a known source with a broken shape pass as generic", () => {
    for (const source of MOBILE_ATTENTION_SOURCES) {
      const value = withSource(0, source);
      delete value.data.items[0].owner;
      expect(parseMobilePacket(value)).toEqual(refused("invalid"));
    }
  });

  it("still refuses an item that cannot be placed at all", () => {
    for (const source of [null, 7, "", "x".repeat(81)])
      expect(parseMobilePacket(withSource(1, source))).toEqual(refused("invalid"));
    const noRun = withSource(1, "coordinator-question");
    delete noRun.data.items[1].runId;
    expect(parseMobilePacket(noRun)).toEqual(refused("invalid"));
  });
});

describe("mobile read contract v1: size limits", () => {
  const run = (index: number) => ({ ...packets.runs!.data.items[0], runId: `synthetic-row-${index}` });
  const rows = <T>(size: number, make: (index: number) => T) => Array.from({ length: size }, (_, index) => make(index));

  it("takes a page of 100 runs and refuses 101", () => {
    for (const [size, ok] of [
      [MOBILE_MAX_PAGE_SIZE, true],
      [MOBILE_MAX_PAGE_SIZE + 1, false],
    ] as const) {
      const value = packet("runs");
      value.data.items = rows(size, run);
      expect(decodeMobilePacket(bytes(value)).ok).toBe(ok);
    }
  });

  it("bounds a run's steps and artifact references apart from the page", () => {
    for (const [field, key] of [
      ["steps", "stepRunId"],
      ["artifacts", "artifactId"],
    ] as const)
      for (const completeness of ["complete", "truncated"])
        for (const [size, ok] of [
          [MOBILE_MAX_PAGE_SIZE, true],
          [MOBILE_MAX_PAGE_SIZE + 1, false],
        ] as const) {
          const value = packet("runs");
          const target = value.data.items[1];
          target[field] = rows(size, (index) => ({ ...target[field][0], [key]: `synthetic-child-${index}` }));
          target.detailCompleteness[field] = completeness;
          expect(decodeMobilePacket(bytes(value)).ok, `${field} ${completeness} ${size}`).toBe(ok);
        }
  });

  it("bounds an attention page and its evidence references", () => {
    const page = packet("approvals");
    page.data.items = rows(MOBILE_MAX_PAGE_SIZE + 1, () => page.data.items[0]);
    expect(parseMobilePacket(page)).toEqual(refused("invalid"));
    const evidence = packet("approvals");
    evidence.data.items[0].evidence.artifactIds = rows(MOBILE_MAX_PAGE_SIZE + 1, (index) => `synthetic-${index}`);
    expect(parseMobilePacket(evidence)).toEqual(refused("invalid"));
  });

  it("measures artifact text in UTF-8 bytes: 16 KiB passes, one character more does not", () => {
    const text = (value: string) => ({ ...packet("artifact"), data: { ...packets.artifact!.data, text: value } });
    expect(decodeMobilePacket(bytes(text("é".repeat(MOBILE_TEXT_BYTES / 2)))).ok).toBe(true);
    expect(decodeMobilePacket(bytes(text("é".repeat(MOBILE_TEXT_BYTES / 2 + 1))))).toEqual({
      ok: false,
      reason: "text-too-large",
    });
    expect(parseMobilePacket(text("x".repeat(MOBILE_TEXT_BYTES + 1)))).toEqual(refused("text-too-large"));
  });

  it("bounds ids, titles, summaries, cursors and capabilities", () => {
    const edits: [string, (value: Json) => void][] = [
      ["runs", (value) => (value.data.items[0].runId = "x".repeat(513))],
      ["runs", (value) => (value.data.items[0].title = "x".repeat(501))],
      ["runs", (value) => (value.data.nextCursor = "x".repeat(2049))],
      ["runs", (value) => (value.revision = "x".repeat(513))],
      ["approvals", (value) => (value.data.items[0].summary = "x".repeat(501))],
      ["session", (value) => (value.data.capabilities = rows(33, (index) => `capability-${index}`))],
      ["session", (value) => (value.data.capabilities = ["x".repeat(81)])],
    ];
    for (const [name, edit] of edits) {
      const value = packet(name);
      edit(value);
      expect(parseMobilePacket(value), name).toEqual(refused("invalid"));
    }
    const fits = packet("runs");
    fits.data.items[0].runId = "x".repeat(512);
    fits.data.items[0].title = "x".repeat(500);
    expect(parseMobilePacket(fits).ok).toBe(true);
  });

  it("caps the body before parsing it", () => {
    const padded = (size: number) => {
      const body = bytes(packets.session);
      const result = new Uint8Array(size).fill(0x20);
      result.set(body);
      return result;
    };
    expect(decodeMobilePacket(padded(MOBILE_PACKET_BYTES)).ok).toBe(true);
    expect(decodeMobilePacket(padded(MOBILE_PACKET_BYTES + 1))).toEqual({ ok: false, reason: "too-large" });
    // Not JSON at all, and still refused for its size first.
    expect(decodeMobileJson(new Uint8Array(MOBILE_PACKET_BYTES + 1).fill(0xff))).toEqual({
      ok: false,
      reason: "too-large",
    });
  });

  it("bounds nesting, in an unknown field too", () => {
    const nested = (levels: number) => {
      let leaf: unknown = "leaf";
      for (let level = 0; level < levels; level += 1) leaf = { next: leaf };
      return { ...packets.session, futureField: leaf };
    };
    // `futureField` is depth 1, so 15 objects put the leaf at exactly the limit.
    expect(decodeMobilePacket(bytes(nested(MOBILE_MAX_DEPTH - 1))).ok).toBe(true);
    expect(decodeMobilePacket(bytes(nested(MOBILE_MAX_DEPTH)))).toEqual({ ok: false, reason: "too-deep" });
    expect(parseMobilePacket(nested(MOBILE_MAX_DEPTH))).toEqual({ ok: false, reason: "too-deep" });
    expect(decodeMobileJson(bytes("[".repeat(100_000)))).toEqual({ ok: false, reason: "too-deep" });
  });
});

describe("mobile read contract v1: the strict decoder", () => {
  const session = JSON.stringify(packets.session);
  const extended = (literal: string) => bytes(`${session.slice(0, -1)},"futureField":${literal}}`);

  it("refuses a repeated member name, which JSON.parse would resolve silently", () => {
    expect(decodeMobileJson(bytes('{"kind":"runs","kind":"session"}'))).toEqual({ ok: false, reason: "duplicate-key" });
    expect(decodeMobilePacket(extended('{"a":1,"\\u0061":2}'))).toEqual({ ok: false, reason: "duplicate-key" });
  });

  it("refuses invalid UTF-8", () => {
    expect(decodeMobileJson(Uint8Array.of(0xff))).toEqual({ ok: false, reason: "invalid-utf8" });
    expect(decodeMobileJson(Uint8Array.of(0x22, 0xc3, 0x28, 0x22))).toEqual({ ok: false, reason: "invalid-utf8" });
  });

  it("refuses a number no double holds, wherever it sits", () => {
    for (const literal of ["1e400", "-1e400", '{"nested":[1e400]}'])
      expect(decodeMobilePacket(extended(literal)), literal).toEqual({ ok: false, reason: "nonfinite-number" });
    for (const literal of ["NaN", "Infinity", "-Infinity"])
      expect(decodeMobilePacket(extended(literal)), literal).toEqual({ ok: false, reason: "invalid-json" });
    expect(parseMobilePacket({ ...packets.session, futureField: [Infinity] })).toEqual({
      ok: false,
      reason: "nonfinite-number",
    });
    // A finite fraction in a field nobody declared stays compatible.
    expect(decodeMobilePacket(extended('{"nested":[1e300,-1.5,true,null]}'))).toEqual({
      ok: true,
      value: packets.session,
    });
  });

  it("refuses anything that is not exactly one JSON value", () => {
    for (const text of [
      "",
      " ",
      "{",
      '{"a":1,}',
      "[1,]",
      "{'a':1}",
      '{"a":01}',
      "1 2",
      '"\n"',
      '"\\x"',
      "tru",
      "﻿{}",
      "{} x",
    ])
      expect(decodeMobileJson(bytes(text)), JSON.stringify(text)).toEqual({ ok: false, reason: "invalid-json" });
  });

  it("reads what JSON.parse reads when the text is well formed", () => {
    const text = ' {"a":[1,-2.5e3,"\\u00e9\\n\\"",true,false,null,{}],"__proto__":{"b":[]},"":0} ';
    const decoded = decodeMobileJson(bytes(text));
    expect(decoded).toEqual({ ok: true, value: JSON.parse(text) });
    expect(Object.getPrototypeOf((decoded as { value: object }).value)).toBe(Object.prototype);
  });

  it("holds version components and sequences to exact nonnegative integers", () => {
    for (const path of [
      ["schema", "minor"],
      ["data", "protocol", "minor"],
    ])
      for (const [literal, ok] of [
        ["0", true],
        ["9007199254740991", true],
        ["9007199254740992", false],
        [`1${"0".repeat(100)}`, false],
        ["-1", false],
        ["0.5", false],
        ["true", false],
      ] as const) {
        const value = packet("session");
        path.slice(0, -1).reduce((at, key) => at[key], value)[path.at(-1)!] = "@";
        const text = JSON.stringify(value).replace('"@"', literal);
        expect(decodeMobilePacket(bytes(text)).ok, `${path.join(".")} ${literal}`).toBe(ok);
      }
  });

  it("tells a version it does not speak from a malformed one", () => {
    const schema = (major: unknown) => ({ ...packets.session, schema: { major, minor: 0 } });
    expect(parseMobilePacket(schema(2))).toEqual({ ok: false, reason: "schema-major" });
    expect(parseMobilePacket(schema(0))).toEqual({ ok: false, reason: "schema-major" });
    expect(parseMobilePacket(schema("1"))).toEqual(refused("invalid"));
    expect(parseMobilePacket(schema(1.5))).toEqual(refused("invalid"));
    for (const value of [null, [], "runs", 7, {}]) expect(parseMobilePacket(value)).toEqual(refused("invalid"));
  });
});

describe("mobile read contract v1: reserved method parameters", () => {
  it("takes a status filter from the eight and a limit up to the page maximum, and nothing else", () => {
    expect(MobileRunsParamsSchema.safeParse({ status: "waiting", limit: MOBILE_MAX_PAGE_SIZE }).success).toBe(true);
    expect(MobileRunsParamsSchema.safeParse({}).success).toBe(true);
    expect(MobileRunsParamsSchema.safeParse({ limit: MOBILE_MAX_PAGE_SIZE + 1 }).success).toBe(false);
    expect(MobileRunsParamsSchema.safeParse({ status: "future-status" }).success).toBe(false);
    expect(MobileRunsParamsSchema.safeParse({ principalId: "forged" }).success).toBe(false);
  });
});

describe("mobile read contract v1: scenarios.json", () => {
  it("delivers only fixtures and cases that exist", () => {
    const ids = new Set([
      ...Object.keys(packets),
      ...Object.keys(notifications),
      ...Object.keys(local),
      ...cases.map((entry) => entry.id),
    ]);
    const seen = new Set<string>();
    for (const scenario of scenarios) {
      expect(seen.has(scenario.id), scenario.id).toBe(false);
      seen.add(scenario.id);
      expect(scenario.expected.length, scenario.id).toBeGreaterThan(0);
      for (const step of scenario.steps.filter((candidate) => candidate.event === "deliver")) {
        expect(ids, `${scenario.id}: ${step.fixture}`).toContain(step.fixture);
        expect(step.generation).toBeGreaterThan(0);
        expect(step.ticket).toBeTruthy();
      }
    }
  });
});

describe("mobile read contract v1: methods and errors (protocol 2.121)", () => {
  it("names the five read methods, and gives every error code one message and a retry answer", async () => {
    const mobile = await import("../src/mobile.js");
    expect(mobile.MOBILE_READ_METHODS).toEqual([
      "mobile.session",
      "mobile.runs",
      "mobile.run",
      "mobile.attention",
      "mobile.artifact",
    ]);
    expect(Object.keys(mobile.MOBILE_ERROR_MESSAGES).sort()).toEqual(Object.keys(mobile.MOBILE_ERROR_RETRYABLE).sort());
    // Only "try again later" is retryable: a refusal of who is asking or what was asked is not.
    expect(Object.entries(mobile.MOBILE_ERROR_RETRYABLE).filter(([, retry]) => retry)).toEqual([
      ["MOBILE_UNAVAILABLE", true],
    ]);
    for (const message of Object.values(mobile.MOBILE_ERROR_MESSAGES)) expect(message).toMatch(/^[a-z ;]+$/);
  });
});
