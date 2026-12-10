/**
 * The dashboard read contract (#2004): every fixture parses or is refused exactly as its
 * expectation says, the byte-level rules JSON cannot hold in a fixture, and the neutral module
 * the contract shares with the mobile one.
 */
import { readFile } from "node:fs/promises";
import { describe, expect, it } from "vitest";
import {
  AGENT_HEALTH_STATES,
  DASHBOARD_METHODS,
  DASHBOARD_PACKET_KINDS,
  DASHBOARD_PROTOCOL_MAJOR,
  DASHBOARD_SCHEMA_MAJOR,
  DASHBOARD_SECTION_GRANTS,
  DASHBOARD_SECTION_STATES,
  DASHBOARD_SECTIONS,
  DASHBOARD_UNAVAILABLE_REASONS,
  DashboardOverviewParamsSchema,
  DashboardSessionParamsSchema,
  decodeDashboardPacket,
  decodeProjectionJson,
  DISCOVERY_ADDED_AFTER_2_36,
  DISPLAY_STATUSES,
  isDashboardUnchanged,
  isKnownAttentionItem,
  OPERATOR_CONTENT_BYTES,
  OPERATOR_MAX_PAGE_SIZE,
  OPERATOR_MAX_RESULT_BYTES,
  OPERATOR_PAGE_SIZE,
  OperatorHostResourcesResultSchema,
  parseDashboardPacket,
  PROJECTION_ATTENTION_SOURCES,
  PROJECTION_LIMITS,
  PROJECTION_MAX_DEPTH,
  PROJECTION_MAX_PAGE_SIZE,
  PROJECTION_PACKET_BYTES,
  PROJECTION_PAGE_SIZE,
  PROJECTION_REJECT_REASONS,
  PROJECTION_TEXT_BYTES,
  ProjectionAttentionPageSchema,
  ProjectionRunSchema,
  ProjectionRunsPageSchema,
  PROTOCOL_VERSION,
  type ProjectionRejectReason,
} from "../src/index.js";

/** The shared fixtures, where the daemon's tests and the web bundle read them too. */
const fixture = async (name: string) =>
  JSON.parse(await readFile(new URL(`../fixtures/dashboard-v1/${name}.json`, import.meta.url), "utf8"));

type Json = Record<string, any>;
interface Case {
  id: string;
  base: string;
  changes: { path: string; value?: unknown; remove?: boolean }[];
  decode: "accept" | "reject";
  reason?: ProjectionRejectReason;
  path?: string;
  expectation: string;
}

const packets: Record<string, Json> = await fixture("packets");
const cases: Case[] = await fixture("cases");

/** The fixtures' patch dialect (fixtures/dashboard-v1/README.md). */
function materialize(entry: Case): Json {
  const result = structuredClone(packets[entry.base]!);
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
const refused = (reason: ProjectionRejectReason) => expect.objectContaining({ ok: false, reason });
const packet = (name: string) => structuredClone(packets[name]!);
const decode = (entry: Case) => decodeDashboardPacket(bytes(materialize(entry)));
const named = (id: string) => cases.find((entry) => entry.id === id)!;

describe("dashboard read contract v1: canonical packets", () => {
  it("has one canonical packet per kind, and a method for each", () => {
    expect(Object.keys(packets).sort()).toEqual([...DASHBOARD_PACKET_KINDS].sort());
    for (const [id, value] of Object.entries(packets)) expect(value.kind).toBe(id);
    expect([...DASHBOARD_METHODS]).toEqual(DASHBOARD_PACKET_KINDS.map((kind) => `dashboard.${kind}`));
  });

  it.each(Object.keys(packets))("decodes %s from bytes, as its own kind only", (id) => {
    const kind = id as (typeof DASHBOARD_PACKET_KINDS)[number];
    expect(decodeDashboardPacket(bytes(packets[id]), kind)).toEqual({ ok: true, value: packets[id] });
    for (const other of DASHBOARD_PACKET_KINDS.filter((candidate) => candidate !== kind))
      expect(parseDashboardPacket(packets[id], other)).toEqual({ ok: false, reason: "unexpected-kind" });
  });

  it("holds only allowlisted fields: decoding drops nothing from a canonical packet", () => {
    for (const value of Object.values(packets)) expect(parseDashboardPacket(value)).toEqual({ ok: true, value });
  });

  it("states the eight run statuses, the four health states, every part and the shared limits", () => {
    const overview = packets.overview!.data;
    expect(Object.keys(overview.runs.value.counts)).toEqual([...DISPLAY_STATUSES]);
    expect(Object.keys(overview.agents.value.health)).toEqual([...AGENT_HEALTH_STATES]);
    for (const section of DASHBOARD_SECTIONS) expect(overview[section].state, section).toBe("ok");
    expect(Object.keys(packets.session!.data.sections)).toEqual([...DASHBOARD_SECTIONS]);
    expect(packets.session!.data.limits).toEqual(PROJECTION_LIMITS);
    expect(Object.keys(DASHBOARD_SECTION_GRANTS)).toEqual([...DASHBOARD_SECTIONS]);
  });

  it("reports this build's protocol and schema majors, and the minor that introduces it", () => {
    expect(PROTOCOL_VERSION.major).toBe(DASHBOARD_PROTOCOL_MAJOR);
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(150);
    expect(packets.session!.schema.major).toBe(DASHBOARD_SCHEMA_MAJOR);
    expect(packets.session!.data.protocol).toEqual({ major: 2, minor: 150 });
    expect(packets.overview!.data.daemon.protocol).toEqual({ major: 2, minor: 150 });
  });

  it("carries a host snapshot operator.hostResources would answer, without workstream counts", () => {
    const host = packets.overview!.data.host.value;
    expect(OperatorHostResourcesResultSchema.safeParse(host).success).toBe(true);
    expect(host.daemonInstanceId).toBe(packets.overview!.context.instanceId);
    expect("value" in host.workstreams).toBe(false);
  });

  it("keeps discovery's legacy list within what a client before 2.37 parses", () => {
    for (const method of DASHBOARD_METHODS) expect(DISCOVERY_ADDED_AFTER_2_36).toContain(method);
  });
});

describe("dashboard read contract v1: cases.json", () => {
  it("names every case once, with a base that exists and a known reason for each refusal", () => {
    const ids = new Set(Object.keys(packets));
    for (const entry of cases) {
      expect(ids.has(entry.id), entry.id).toBe(false);
      ids.add(entry.id);
      expect(entry.expectation, entry.id).toBeTruthy();
      expect(packets[entry.base], entry.id).toBeDefined();
      expect(() => materialize(entry), entry.id).not.toThrow();
      if (entry.decode === "reject") expect(PROJECTION_REJECT_REASONS, entry.id).toContain(entry.reason);
      else {
        expect(entry.reason, entry.id).toBeUndefined();
        expect(entry.path, entry.id).toBeUndefined();
      }
    }
  });

  it.each(cases.filter((entry) => entry.decode === "reject").map((entry) => [entry.id, entry] as const))(
    "refuses %s with its stated reason",
    (_, entry) => {
      const result = decode(entry);
      expect(result).toEqual(refused(entry.reason!));
      if (entry.path !== undefined) expect(result).toEqual({ ok: false, reason: entry.reason, path: entry.path });
      // The same answer for a value that never was bytes.
      expect(parseDashboardPacket(materialize(entry))).toEqual(result);
    },
  );

  it.each(cases.filter((entry) => entry.decode === "accept").map((entry) => [entry.id, entry] as const))(
    "accepts %s",
    (_, entry) => {
      const result = decode(entry);
      expect(result).toMatchObject({ ok: true });
      if (!result.ok) return;
      // What was decoded is itself a canonical packet: decoding it again changes nothing.
      expect(parseDashboardPacket(result.value)).toEqual(result);
    },
  );

  it("covers both outcomes, both kinds, and every part in every state", () => {
    expect(cases.filter((entry) => entry.decode === "reject").length).toBeGreaterThan(20);
    for (const kind of DASHBOARD_PACKET_KINDS) expect(cases.some((entry) => entry.base === kind)).toBe(true);
    const seen = new Set<string>(DASHBOARD_SECTIONS.map((section) => `${section}:ok`));
    const reasons = new Set<string>();
    for (const entry of cases.filter((candidate) => candidate.decode === "accept" && candidate.base === "overview")) {
      const result = decode(entry);
      if (!result.ok || result.value.kind !== "overview" || isDashboardUnchanged(result.value)) continue;
      for (const section of DASHBOARD_SECTIONS) {
        const part = result.value.data[section];
        seen.add(`${section}:${part.state}`);
        if (part.state === "unavailable") reasons.add(part.reason);
      }
    }
    for (const section of DASHBOARD_SECTIONS)
      for (const state of DASHBOARD_SECTION_STATES)
        expect(seen, `${section}:${state}`).toContain(`${section}:${state}`);
    expect([...reasons].sort()).toEqual([...DASHBOARD_UNAVAILABLE_REASONS].sort());
    const sessionStates = new Set<string>();
    for (const entry of cases.filter((candidate) => candidate.decode === "accept" && candidate.base === "session"))
      for (const state of Object.values(materialize(entry).data.sections)) sessionStates.add(state as string);
    expect([...sessionStates].sort()).toEqual(["forbidden", "ok", "unavailable"]);
  });

  it("answers unchanged with the envelope and nothing else", () => {
    const result = decode(named("overview-unchanged"));
    if (!result.ok || result.value.kind !== "overview") throw new Error("not an overview");
    expect(isDashboardUnchanged(result.value)).toBe(true);
    expect(result.value.data).toEqual({ unchanged: true });
    expect(result.value.context).toEqual(packets.overview!.context);
    const full = parseDashboardPacket(packets.overview, "overview");
    expect(full.ok && isDashboardUnchanged(full.value)).toBe(false);
  });

  it("decodes an additive field and drops it", () => {
    for (const id of ["unknown-field", "unknown-field-in-section"]) {
      const parsed = decode(named(id));
      expect(parsed).toEqual({ ok: true, value: packets.overview });
      expect(JSON.stringify(parsed)).not.toContain("synthetic-ignored");
    }
  });

  it("shows nothing beside a state that is not ok, and no ninth status", () => {
    const forbidden = decode(named("forbidden-with-value"));
    if (!forbidden.ok || forbidden.value.kind !== "overview" || isDashboardUnchanged(forbidden.value))
      throw new Error("not an overview");
    expect(forbidden.value.data.agents).toEqual({ state: "forbidden" });
    const ninth = decode(named("ninth-status"));
    expect(ninth).toEqual({ ok: true, value: packets.overview });
  });

  it("says where an invalid value sits and never repeats it", () => {
    const parsed = decode(named("error-text-as-reason"));
    expect(parsed).toEqual({ ok: false, reason: "invalid", path: "data.host.reason" });
    expect(JSON.stringify(parsed)).not.toContain("EACCES");
    expect(JSON.stringify(decode(named("host-unknown-field")))).not.toContain("example.invalid");
  });

  it("never reads an absent value as zero", () => {
    for (const id of ["missing-status-count", "null-count", "zero-cap", "ok-without-value", "missing-section"])
      expect(decode(named(id)), id).toEqual(refused("invalid"));
    const noCap = decode(named("no-session-cap"));
    if (!noCap.ok || noCap.value.kind !== "overview" || isDashboardUnchanged(noCap.value)) throw new Error("overview");
    const sessions = noCap.value.data.sessions;
    expect(sessions.state === "ok" && "cap" in sessions.value).toBe(false);
  });
});

describe("dashboard read contract v1: bytes before meaning", () => {
  const text = JSON.stringify(packets.overview);

  it("refuses a body over the packet cap before parsing it", () => {
    const padded = new Uint8Array(PROJECTION_PACKET_BYTES + 1).fill(0x20);
    padded.set(bytes(text));
    expect(decodeDashboardPacket(padded)).toEqual({ ok: false, reason: "too-large" });
    const atCap = new Uint8Array(PROJECTION_PACKET_BYTES).fill(0x20);
    atCap.set(bytes(text));
    expect(decodeDashboardPacket(atCap, "overview")).toEqual({ ok: true, value: packets.overview });
  });

  it("refuses invalid UTF-8, a byte order mark and anything that is not one JSON value", () => {
    expect(decodeDashboardPacket(new Uint8Array([0x7b, 0x22, 0xff, 0x22, 0x7d]))).toEqual(refused("invalid-utf8"));
    expect(decodeDashboardPacket(new Uint8Array([0xef, 0xbb, 0xbf, ...bytes(text)]))).toEqual(refused("invalid-json"));
    for (const body of ["", `${text}${text}`, `${text},`, "{'kind':1}", '{"kind":}', "[1,]", "NaN", "01"])
      expect(decodeDashboardPacket(bytes(body)), body.slice(0, 12)).toEqual(refused("invalid-json"));
  });

  it("refuses a repeated member name wherever it sits, and reads __proto__ as data", () => {
    expect(decodeDashboardPacket(bytes(`{"kind":"overview","kind":"session"}`))).toEqual(refused("duplicate-key"));
    const nested = text.replace('"readOnly":false', '"readOnly":false,"readOnly":true');
    expect(nested).not.toBe(text);
    expect(decodeDashboardPacket(bytes(nested))).toEqual(refused("duplicate-key"));
    const decoded = decodeProjectionJson(bytes('{"__proto__":{"polluted":true}}'));
    expect(decoded.ok && Object.hasOwn(decoded.value as object, "__proto__")).toBe(true);
    expect(({} as Json).polluted).toBeUndefined();
  });

  it("refuses a number outside a double, in a known field or an unknown one", () => {
    expect(decodeDashboardPacket(bytes(text.replace('"waiting":2', '"waiting":1e400')))).toEqual(
      refused("nonfinite-number"),
    );
    expect(decodeDashboardPacket(bytes(text.replace('"kind":', '"future":-1e999,"kind":')))).toEqual(
      refused("nonfinite-number"),
    );
    const value = packet("overview");
    value.data.attention.value.waiting = Number.POSITIVE_INFINITY;
    expect(parseDashboardPacket(value)).toEqual(refused("nonfinite-number"));
  });

  it("refuses nesting past the depth limit, decoded or not", () => {
    const nest = (depth: number) => "[".repeat(depth) + "]".repeat(depth);
    expect(decodeProjectionJson(bytes(nest(PROJECTION_MAX_DEPTH + 1))).ok).toBe(true);
    expect(decodeProjectionJson(bytes(nest(PROJECTION_MAX_DEPTH + 2)))).toEqual(refused("too-deep"));
    const value = packet("overview");
    let deep: unknown = "x";
    for (let i = 0; i < PROJECTION_MAX_DEPTH + 1; i++) deep = [deep];
    value.future = deep;
    expect(parseDashboardPacket(value)).toEqual(refused("too-deep"));
  });

  it("refuses what is not a packet at all", () => {
    for (const value of [null, 7, "overview", [], {}, { kind: "overview" }, { ...packet("overview"), data: null }])
      expect(parseDashboardPacket(value).ok, JSON.stringify(value)?.slice(0, 20)).toBe(false);
  });

  it("takes no parameter it does not name", () => {
    expect(DashboardSessionParamsSchema.safeParse({}).success).toBe(true);
    expect(DashboardSessionParamsSchema.safeParse({ principalId: "someone-else" }).success).toBe(false);
    expect(DashboardOverviewParamsSchema.safeParse({}).success).toBe(true);
    expect(DashboardOverviewParamsSchema.safeParse({ since: "synthetic-overview-revision-1" }).success).toBe(true);
    for (const params of [{ since: "" }, { since: "x".repeat(513) }, { since: 1 }, { daemon: "member" }])
      expect(DashboardOverviewParamsSchema.safeParse(params).success, JSON.stringify(params).slice(0, 20)).toBe(false);
  });
});

describe("the contract's module is safe to bundle for a browser", () => {
  it("imports nothing from Node and nothing at run time from outside the protocol package", async () => {
    const seen = new Set<string>();
    const visit = async (file: string) => {
      if (seen.has(file)) return;
      seen.add(file);
      const source = await readFile(new URL(`../src/${file}`, import.meta.url), "utf8");
      for (const match of source.matchAll(/^import\s+(type\s+)?[^;]*?from\s+"([^"]+)";/gms)) {
        const [, typeOnly, from] = match;
        if (typeOnly) continue;
        if (from!.startsWith("./")) await visit(from!.slice(2).replace(/\.js$/, ".ts"));
        else expect(from, `${file} imports ${from}`).toBe("zod");
      }
      expect(source, file).not.toMatch(/from\s+"node:/);
    };
    await visit("dashboard.ts");
    expect([...seen]).toContain("read-projections.ts");
  });
});

describe("read projections: the rows and limits shared with the mobile contract", () => {
  const run = {
    runId: "synthetic-run-waiting",
    workflowId: "synthetic-workflow",
    status: "waiting",
    title: "Synthetic waiting example",
    updatedAt: "2026-10-04T10:00:00Z",
    observedSeq: 12,
    steps: [{ stepRunId: "synthetic-step-1", nodeId: "review", status: "waiting", updatedAt: "2026-10-04T10:00:00Z" }],
    artifacts: [
      { artifactId: "synthetic-artifact-1", stepRunId: "synthetic-step-1", mediaType: "text/markdown", revision: "r1" },
    ],
    detailCompleteness: { steps: "complete", artifacts: "complete" },
  };
  const item = {
    source: "gate",
    runId: run.runId,
    stepRunId: "synthetic-step-1",
    requestId: "synthetic-input-1",
    lifetime: "durable",
    state: "pending",
    summary: "Synthetic approval",
    openedAt: "2026-10-04T10:00:00Z",
    owner: "available",
    evidence: { completeness: "complete", artifactIds: ["synthetic-artifact-1"] },
  };

  it("keeps the operator read model's bounds", () => {
    expect([PROJECTION_PAGE_SIZE, PROJECTION_MAX_PAGE_SIZE, PROJECTION_TEXT_BYTES, PROJECTION_PACKET_BYTES]).toEqual([
      OPERATOR_PAGE_SIZE,
      OPERATOR_MAX_PAGE_SIZE,
      OPERATOR_CONTENT_BYTES,
      OPERATOR_MAX_RESULT_BYTES,
    ]);
  });

  it("holds a run row to its allowlist, its statuses and its own completeness", () => {
    expect(ProjectionRunSchema.parse({ ...run, vars: { token: "synthetic-secret" } })).toEqual(run);
    expect(ProjectionRunSchema.safeParse({ ...run, status: "paused" }).success).toBe(false);
    expect(
      ProjectionRunSchema.safeParse({ ...run, detailCompleteness: { steps: "omitted", artifacts: "complete" } })
        .success,
    ).toBe(false);
    expect(
      ProjectionRunSchema.safeParse({
        ...run,
        steps: [],
        detailCompleteness: { steps: "omitted", artifacts: "complete" },
      }).success,
    ).toBe(true);
  });

  it("bounds a page of runs at 100 rows and says when it is partial", () => {
    const page = (size: number) => ({
      items: Array.from({ length: size }, (_, index) => ({ ...run, runId: `synthetic-row-${index}` })),
      nextCursor: null,
      truncated: false,
      restartRequired: false,
    });
    expect(ProjectionRunsPageSchema.safeParse(page(PROJECTION_MAX_PAGE_SIZE)).success).toBe(true);
    expect(ProjectionRunsPageSchema.safeParse(page(PROJECTION_MAX_PAGE_SIZE + 1)).success).toBe(false);
  });

  it("degrades an attention item from an unknown source to a generic row, and only that", () => {
    const page = ProjectionAttentionPageSchema.parse({
      items: [item, { ...item, source: "coordinator-question", thread: "synthetic-thread" }],
      waiting: 2,
      nextCursor: null,
      truncated: false,
    });
    expect(page.items[0]).toEqual(item);
    expect(page.items[1]).toEqual({ source: "coordinator-question", runId: item.runId, openedAt: item.openedAt });
    expect(page.items.map(isKnownAttentionItem)).toEqual([true, false]);
    for (const source of PROJECTION_ATTENTION_SOURCES) {
      const { owner: _owner, ...broken } = { ...item, source };
      expect(
        ProjectionAttentionPageSchema.safeParse({ items: [broken], waiting: 1, nextCursor: null, truncated: false })
          .success,
        source,
      ).toBe(false);
    }
  });
});
