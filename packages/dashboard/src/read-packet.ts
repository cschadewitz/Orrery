/**
 * The page's reader for `dashboard.*` packets (#2009): one reply's `result` to a typed packet, or
 * a refusal with the contract's reason, before anything is shown.
 *
 * The contract's own decoder (`parseDashboardPacket`) is zod, which the embedded budget cannot
 * carry (contract.ts says why), so this is a small hand-written reader of the same rules, held to
 * that decoder by `test/read-packet.test.ts`: every case in `fixtures/dashboard-v1/cases.json` is
 * accepted or refused here exactly as there, with the same reason and, where the case fixes one,
 * the same path. It is written as a few combinators to stay small.
 *
 * Like the contract's decoder it is an allowlist: the value returned is built field by field
 * from what the screens show, so an additive field (or a value beside a part that is not `ok`)
 * never reaches a screen. One difference: it does not walk members it drops, so it does not
 * refuse a packet for depth or text size there (`too-deep`, `text-too-large`). It needs no such
 * guard: it reads a fixed depth, every string it keeps has its own bound, and `client.ts` reads
 * no reply larger than the contract's packet. It does not compare `context` with the session; `sameIdentity` does.
 *
 * It reads only the kinds the page consumes (`READ_KINDS`: session and overview). A packet of any
 * other kind the contract names (the row packets, `runs`, `run`, `attention`, `agents`) is refused
 * as `unsupported` with the reason the contract's decoder gives when asked for a page kind,
 * `unexpected-kind`; a kind the contract does not name is `unknown-kind`, as there. Reading a new
 * kind means adding its rules here and its fixtures to the parity test.
 */
import type {
  DashboardAgentHealth,
  DashboardAttentionSummary,
  DashboardContext,
  DashboardDaemon,
  DashboardHost,
  DashboardRunCounts,
  DashboardSection,
  DashboardSessionData,
  DashboardSessionSlots,
} from "@orrery/protocol";
import { AGENT_HEALTH_STATES, RUN_STATUSES } from "@orrery/design";
import {
  ID_LENGTH,
  LIMITS,
  PACKET_KINDS,
  PROTOCOL_MAJOR,
  READ_KINDS,
  type ReadKind,
  SCHEMA_MAJOR,
  SECTION_STATES,
  SECTIONS,
  UNAVAILABLE_REASONS,
  type RejectReason,
} from "./contract.js";

/** The host snapshot as the overview shows it: the readings and the snapshot's own warnings. */
export type HostView = Pick<
  DashboardHost,
  "collectedAt" | "capabilities" | "cpu" | "memory" | "swap" | "storage" | "warnings"
>;

export interface OverviewData {
  daemon: DashboardDaemon;
  runs: DashboardSection<DashboardRunCounts>;
  attention: DashboardSection<DashboardAttentionSummary>;
  sessions: DashboardSection<DashboardSessionSlots>;
  agents: DashboardSection<DashboardAgentHealth>;
  host: DashboardSection<HostView>;
}

interface Envelope {
  context: DashboardContext;
  asOf: string;
  revision: string;
}
export interface SessionPacket extends Envelope {
  kind: "session";
  data: DashboardSessionData;
}
export interface OverviewPacket extends Envelope {
  kind: "overview";
  /** `undefined`: the answer to `since` at the current revision; keep what is shown. */
  data: OverviewData | undefined;
}

/** `unsupported`: a packet of a kind the contract names that this page does not read. */
export type Read<T> =
  { ok: true; value: T } | { ok: false; reason: RejectReason; path?: string | undefined; unsupported?: true };

const includes = (list: readonly unknown[], v: unknown): boolean => list.includes(v);
/** A refusal, and where an `invalid` value sits (`undefined` for the other reasons). */
const no = (reason: RejectReason, path?: string): Read<never> => ({ ok: false, reason, path });
const unsupported: Read<never> = { ok: false, reason: "unexpected-kind", unsupported: true };

class Refused extends Error {}

/** A reader: the value at `path`, narrowed, or a throw naming `path`. */
type R<T = unknown> = (value: unknown, path: string) => T;
type Obj = Record<string, unknown>;

const fail = (path: string): never => {
  throw new Refused(path);
};
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const member = (v: unknown, key: string): unknown => (isObj(v) && Object.hasOwn(v, key) ? v[key] : undefined);
const check =
  <T>(test: (v: unknown) => boolean): R<T> =>
  (v, path) =>
    test(v) ? (v as T) : fail(path);

const obj = check<Obj>(isObj);
const str = (max = ID_LENGTH) => check<string>((v) => typeof v === "string" && v.length > 0 && v.length <= max);
const isCount = (v: unknown) => Number.isSafeInteger(v) && (v as number) >= 0;
const count = check<number>(isCount);
const amount = check<number>((v) => typeof v === "number" && v >= 0 && v <= Number.MAX_SAFE_INTEGER);
const bool = check<boolean>((v) => typeof v === "boolean");
const is = <T>(...values: readonly T[]) => check<T>((v) => values.includes(v as T));
/** UTC only, as `z.iso.datetime()` reads it: no offset, no local time. */
/** A string `pattern` matches, and that `also` holds for. */
const matching = (pattern: RegExp, also = (_: string) => true) =>
  check<string>((v) => typeof v === "string" && pattern.test(v) && also(v));
const instant = matching(/^\d{4}-\d\d-\d\dT\d\d:\d\d(:\d\d(\.\d+)?)?Z$/, (v) => Date.parse(v) > 0);
const uuid = matching(/^[\da-f]{8}-[\da-f]{4}-[1-8][\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i);
/** A fixed word, never text: what a reason or a code is on the wire. */
const word = matching(/^[a-z][a-z0-9-]{0,63}$/i);
const optional =
  <T>(read: R<T>): R<T | undefined> =>
  (v, path) =>
    v === undefined ? undefined : read(v, path);
const list =
  <T>(read: R<T>, max: number, min = 0): R<T[]> =>
  (v, path) =>
    Array.isArray(v) && v.length >= min && v.length <= max
      ? v.map((item: unknown, i) => read(item, `${path}.${i}`))
      : fail(path);

/**
 * An object of these members, read in this order (the contract's, so the first failing path is
 * its). `strict`: a member it does not name fails it, as the host snapshot's closed shape does.
 * Absent optional members are left out.
 */
function shape<S extends Record<string, R>>(fields: S, strict = false): R<{ [K in keyof S]: ReturnType<S[K]> }> {
  return (v, path) => {
    const o = obj(v, path);
    if (strict) for (const key in o) if (!Object.hasOwn(fields, key)) fail(`${path}.${key}`);
    const out: Obj = {};
    for (const key in fields) {
      const value = fields[key]!(member(o, key), `${path}.${key}`);
      if (value !== undefined) out[key] = value;
    }
    return out as { [K in keyof S]: ReturnType<S[K]> };
  };
}

/** Exactly `names` under `key`, each a count, and `total` their sum. */
function tally(key: string, names: readonly string[]): R {
  const read = shape({ [key]: shape(Object.fromEntries(names.map((n) => [n, count]))), total: count });
  return (v, path) => {
    const out = read(v, path) as Record<string, Record<string, number>> & { total: number };
    if (out.total !== names.reduce((sum, n) => sum + out[key]![n]!, 0)) fail(`${path}.total`);
    return out;
  };
}

const protocol = shape({ major: is(PROTOCOL_MAJOR), minor: count });

function section<T>(value: R<T>): R<DashboardSection<T>> {
  return (v, path) => {
    const state = is(...SECTION_STATES)(member(obj(v, path), "state"), `${path}.state`);
    if (state === "ok") return { state, value: value(member(v, "value"), `${path}.value`) };
    if (state === "unavailable")
      return { state, reason: is(...UNAVAILABLE_REASONS)(member(v, "reason"), `${path}.reason`) };
    return { state };
  };
}

/** One host reading, closed as the snapshot is: its status, and with a value, the value's members. */
function metric(value: R): R {
  const observed = { value, observedAt: instant, ageMs: amount, source: word, precision: word };
  const available = shape({ status: word, ...observed }, true);
  const stale = shape({ status: word, ...observed, reason: word }, true);
  const other = shape({ status: word, source: word, reason: word }, true);
  return (v, path) => {
    const status = is(
      "available",
      "stale",
      "unsupported",
      "unavailable",
      "permission-denied",
    )(member(v, "status"), `${path}.status`);
    return (status === "available" ? available : status === "stale" ? stale : other)(v, path);
  };
}
const amountOrNull: R = (v, path) => (v === null ? null : amount(v, path));
const numbers = (...names: string[]) => shape(Object.fromEntries(names.map((n) => [n, amountOrNull])), true);
const any: R = (v) => v;
/** A member the snapshot carries that the page does not show: it must be there, and is dropped. */
const present: R = (v, path) => (v === undefined ? fail(path) : undefined);

const host = shape(
  {
    version: is(1),
    target: present,
    daemonInstanceId: uuid,
    hostId: present,
    hostIdentityScope: present,
    bootId: present,
    sequence: present,
    collectedAt: instant,
    ageMs: present,
    refreshAfterMs: present,
    expiresAfterMs: present,
    observationScope: present,
    physicalHostCapacity: present,
    configuredLimits: present,
    capabilities: list(is("cpu", "memory", "swap", "swapActivity", "cpuLimit", "memoryLimit", "storage"), 7),
    cpu: metric(numbers("utilizationRatio", "intervalMs", "logicalCores")),
    cpuLimit: present,
    memory: metric(numbers("totalBytes", "availableBytes", "freeBytes")),
    memoryLimit: present,
    swap: metric(numbers("totalBytes", "usedBytes")),
    swapActivity: present,
    storage: list(
      shape(
        {
          role: is("store", "workspace", "temp"),
          measurement: metric(
            shape(
              { totalBytes: amount, availableBytes: amount, backing: any, backingId: any, capacityRelation: any },
              true,
            ),
          ),
        },
        true,
      ),
      3,
      3,
    ),
    // The dashboard carries no workstream counts: the runs part has them.
    workstreams: (w, at) => (member(obj(w, at), "value") === undefined ? undefined : fail(at)),
    warnings: list(shape({ code: word, metric: word, policy: word, basis: word, threshold: amountOrNull }, true), 12),
  },
  true,
);

const overviewData = shape({
  daemon: shape({
    name: optional(str(80)),
    release: str(100),
    protocol,
    startedAt: instant,
    readOnly: bool,
    draining: bool,
  }),
  runs: section(tally("counts", RUN_STATUSES)),
  attention: section(shape({ waiting: count })),
  sessions: section(
    shape({
      inUse: count,
      cap: optional(check<number>((c) => Number.isSafeInteger(c) && (c as number) > 0)),
      queued: count,
    }),
  ),
  agents: section(tally("health", AGENT_HEALTH_STATES)),
  host: section(host),
}) as unknown as R<OverviewData>;

const overview: R<OverviewData | undefined> = (v, path) => {
  const unchanged = member(obj(v, path), "unchanged");
  if (unchanged !== undefined) return unchanged === true ? undefined : fail(`${path}.unchanged`);
  return overviewData(v, path);
};

const sessionData = shape({
  protocol,
  mode: is("read-only"),
  role: is("standalone", "hub"),
  scope: shape({
    runs: is("owned", "all"),
    workflows: (w, at) => (w === "*" ? w : list(str(), LIMITS.maxPageSize)(w, at)),
    workflowsCompleteness: is("complete", "truncated"),
  }),
  sections: shape(Object.fromEntries(SECTIONS.map((name) => [name, is(...SECTION_STATES)]))),
  limits: shape(Object.fromEntries(Object.entries(LIMITS).map(([key, limit]) => [key, is(limit)]))),
  credentialExpiresAt: optional(instant),
  sessionExpiresAt: optional(instant),
}) as unknown as R<DashboardSessionData>;

const session: R<DashboardSessionData> = (v, path) => {
  const data = sessionData(v, path);
  if (data.scope.workflows === "*" && data.scope.workflowsCompleteness !== "complete")
    fail(`${path}.scope.workflowsCompleteness`);
  return data;
};

const envelope = shape({
  schema: shape({ major: is(SCHEMA_MAJOR), minor: count }),
  context: shape({ workspaceId: uuid, instanceId: uuid, principalId: str() }),
  asOf: instant,
  revision: str(),
}) as unknown as R<Envelope & { schema: unknown }>;

const otherMajor = (v: unknown, supported: number) => v !== supported && isCount(v);

/**
 * Read one packet of the `expected` kind. The order of the checks is the contract decoder's, so a
 * packet fails here for the reason it fails there.
 */
export function readPacket(value: unknown, expected: "session"): Read<SessionPacket>;
export function readPacket(value: unknown, expected: "overview"): Read<OverviewPacket>;
export function readPacket(value: unknown, expected: ReadKind): Read<SessionPacket | OverviewPacket> {
  if (otherMajor(member(member(value, "schema"), "major"), SCHEMA_MAJOR)) return no("schema-major");
  const kind = member(value, "kind");
  if (typeof kind !== "string") return no("invalid", "kind");
  if (!includes(PACKET_KINDS, kind)) return no("unknown-kind");
  if (!includes(READ_KINDS, kind)) return unsupported;
  if (kind !== expected) return no("unexpected-kind");
  const data = member(value, "data");
  const reported = member(kind === "session" ? data : member(data, "daemon"), "protocol");
  if (otherMajor(member(reported, "major"), PROTOCOL_MAJOR)) return no("protocol-major");
  try {
    // `schema` is checked, not shown.
    const { schema: _, ...head } = envelope(value, "");
    const read: R = kind === "session" ? session : overview;
    return { ok: true, value: { kind, ...head, data: read(data, "data") } as SessionPacket | OverviewPacket };
  } catch (error) {
    if (error instanceof Refused) return no("invalid", error.message.replace(/^\./, ""));
    throw error;
  }
}

/**
 * Whether a packet was produced for this sign-in: the same workspace and daemon boot as the
 * session packet, for the same principal. A packet that fails is never shown.
 */
export function sameIdentity(packet: { context: DashboardContext }, session: { context: DashboardContext }): boolean {
  const a = packet.context;
  const b = session.context;
  return a.workspaceId === b.workspaceId && a.instanceId === b.instanceId && a.principalId === b.principalId;
}
