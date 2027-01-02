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
 * It reads the kinds the page consumes (`READ_KINDS`): the session, the overview, the five row
 * packets (`runs`, `run`, `attention`, `agents`, protocol 2.93, and `files`, 2.197) and a hub's
 * `fleet` (2.96, #2013). A kind the contract does not name is `unknown-kind`, as there; a kind it names that is
 * not in `READ_KINDS` would be refused as `unsupported` (`unexpected-kind`), so a kind added to
 * the contract is never read by rules written for another. Reading a new kind means adding its
 * rules here and its fixtures to the parity test. A row packet a hub relayed from a member carries
 * `member` (2.97), read here with the contract's rules: its state, its fixed reason word, and
 * every part `forbidden` or `unavailable` when the member is.
 *
 * A row keeps what a screen may show: status and structure. Artifact references are checked and
 * dropped (the contract always sends them `omitted`), and so is an attention item's evidence.
 */
import type {
  DashboardAgent,
  DashboardAgentHealth,
  DashboardAttentionItem,
  DashboardAttentionSummary,
  DashboardContext,
  DashboardDaemon,
  DashboardFile,
  DashboardHost,
  DashboardLiveSession,
  DashboardMemberLink,
  DashboardMemberReason,
  DashboardMemberState,
  DashboardRelayState,
  DashboardRun,
  DashboardRunCounts,
  DashboardSection,
  DashboardSessionData,
  DashboardSessionSlots,
  ProjectionGenericAttentionItem,
} from "@orrery/protocol";
import { AGENT_HEALTH_STATES, RUN_STATUSES } from "@orrery/design";
import {
  ATTENTION_SOURCES,
  CURSOR_LENGTH,
  FILE_NAME_LENGTH,
  FILE_PREVIEWS,
  FILE_REVISION,
  FILE_TOKEN,
  FLEET_MAX_MEMBERS,
  ID_LENGTH,
  LIMITS,
  MEMBER_LINKS,
  MEMBER_REASONS,
  MEMBER_STATES,
  NAME_LENGTH,
  PACKET_KINDS,
  PROTOCOL_MAJOR,
  READ_KINDS,
  type ReadKind,
  RELAY_STATES,
  SCHEMA_MAJOR,
  SECTION_STATES,
  SECTIONS,
  SUMMARY_LENGTH,
  UNAVAILABLE_REASONS,
  type RejectReason,
} from "./contract.js";

/** A reading the page does not show, kept only as whether it was read and, if not, why. */
export interface HostGap {
  status: DashboardHost["bootId"]["status"];
  reason?: string;
}

/**
 * The host snapshot as the overview shows it: the readings and the snapshot's own warnings. The
 * readings it does not show keep only their status and reason, so a "partial data" warning can
 * name them; their values are dropped.
 */
export type HostView = Pick<
  DashboardHost,
  "collectedAt" | "capabilities" | "cpu" | "memory" | "swap" | "storage" | "warnings"
> &
  Record<"bootId" | "cpuLimit" | "memoryLimit" | "swapActivity", HostGap>;

export interface OverviewData {
  daemon: DashboardDaemon;
  runs: DashboardSection<DashboardRunCounts>;
  attention: DashboardSection<DashboardAttentionSummary>;
  sessions: DashboardSection<DashboardSessionSlots>;
  agents: DashboardSection<DashboardAgentHealth>;
  host: DashboardSection<HostView>;
}

/** A run as the screens show it: its artifact references are not kept. */
export type RunRow = Omit<DashboardRun, "artifacts">;
/** An attention item as the screens show it: its evidence (always `omitted`) is not kept. */
export type AttentionItem = Omit<DashboardAttentionItem, "evidence">;
export type AttentionRow = AttentionItem | ProjectionGenericAttentionItem;
interface Paged<T> {
  items: T[];
  nextCursor: string | null;
  truncated: boolean;
  /** The page no longer continues the one before it: drop the cursors and read page one. */
  restartRequired: boolean;
}
type Listed<T> = { items: T[]; completeness: "complete" | "truncated" };

export interface RunsData {
  runs: DashboardSection<Paged<RunRow>>;
}
export interface RunData {
  run: DashboardSection<RunRow>;
  attention: DashboardSection<Listed<AttentionRow>>;
}
export interface AttentionData {
  attention: DashboardSection<Paged<AttentionRow> & { waiting: number }>;
}
export interface AgentsData {
  agents: DashboardSection<Listed<DashboardAgent>>;
  sessions: DashboardSection<DashboardSessionSlots>;
  liveSessions: DashboardSection<Listed<DashboardLiveSession>>;
}
export interface FilesData {
  files: DashboardSection<Listed<DashboardFile>>;
}
export interface RowData {
  runs: RunsData;
  run: RunData;
  attention: AttentionData;
  agents: AgentsData;
  files: FilesData;
}
export type RowKind = keyof RowData;

/** Whether an attention row came from a source this build shows in full. */
export const isAttentionItem = (row: AttentionRow): row is AttentionItem =>
  (ATTENTION_SOURCES as readonly string[]).includes(row.source);

interface Envelope {
  context: DashboardContext;
  asOf: string;
  revision: string;
}

/** A member's last overview as the hub holds it, for this caller: its own `asOf`, the hub's revision. */
export interface MemberOverview {
  asOf: string;
  revision: string;
  data: OverviewData;
}
/** One daemon a hub reads (`DashboardFleetMember`), as the page keeps it. */
export interface FleetMember {
  id: string;
  name?: string;
  link: DashboardMemberLink;
  state: DashboardMemberState;
  reason?: DashboardMemberReason;
  lastHeardAt?: string;
  release?: string;
  overview?: MemberOverview;
}
export interface FleetData {
  members: FleetMember[];
  /** The ids the hub's saved configuration lists, only while a restart would change `members` (2.187). */
  configuredMembers?: string[];
}
/** The member a hub relayed a row read to (`DashboardRelayedMember`, 2.97). */
export interface RelayedMember {
  id: string;
  state: DashboardRelayState;
  reason?: DashboardMemberReason;
  asOf?: string;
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
export interface RowPacket<K extends RowKind = RowKind> extends Envelope {
  kind: K;
  /** `undefined`: the answer to `since` at the current revision; keep what is shown. */
  data: RowData[K] | undefined;
  /** Present when a hub relayed the read to one of its members. */
  member?: RelayedMember;
}
export interface FleetPacket extends Envelope {
  kind: "fleet";
  data: FleetData;
}
export type PacketOf<K extends ReadKind> = K extends "session"
  ? SessionPacket
  : K extends "overview"
    ? OverviewPacket
    : K extends "fleet"
      ? FleetPacket
      : K extends RowKind
        ? RowPacket<K>
        : never;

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
/** Text that may be empty: a run's public title, an item's summary. */
const text = (max: number) => check<string>((v) => typeof v === "string" && v.length <= max);
const isCount = (v: unknown) => Number.isSafeInteger(v) && (v as number) >= 0;
const count = check<number>(isCount);
const positive = check<number>((v) => isCount(v) && (v as number) > 0);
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
/** A reading the page does not show: its status and reason are kept, its value is dropped. */
const gap: R = (v, path) => {
  const status = is(
    "available",
    "stale",
    "unsupported",
    "unavailable",
    "permission-denied",
  )(member(obj(v, path), "status"), `${path}.status`);
  if (status === "available") return { status };
  return { status, reason: word(member(v, "reason"), `${path}.reason`) };
};

const host = shape(
  {
    version: is(1),
    target: present,
    daemonInstanceId: uuid,
    hostId: present,
    hostIdentityScope: present,
    bootId: gap,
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
    cpuLimit: gap,
    memory: metric(numbers("totalBytes", "availableBytes", "freeBytes")),
    memoryLimit: gap,
    swap: metric(numbers("totalBytes", "usedBytes")),
    swapActivity: gap,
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

const slots = shape({ inUse: count, cap: optional(positive), queued: count });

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
  sessions: section(slots),
  agents: section(tally("health", AGENT_HEALTH_STATES)),
  host: section(host),
}) as unknown as R<OverviewData>;

/** A packet's data, or `undefined` for the `unchanged` answer to `since`. */
const orUnchanged =
  <T>(read: R<T>): R<T | undefined> =>
  (v, path) => {
    const unchanged = member(obj(v, path), "unchanged");
    if (unchanged !== undefined) return unchanged === true ? undefined : fail(`${path}.unchanged`);
    return read(v, path);
  };
const overview = orUnchanged(overviewData);

// ---------------------------------------------------------------------------------------------
// The row packets (#2005, protocol 2.93).

/** `read`, then a rule over the whole value that fails at `path` + `at`. */
const refined =
  <T>(read: R<T>, ...rules: readonly [test: (value: T) => boolean, at: string][]): R<T> =>
  (v, path) => {
    const value = read(v, path);
    for (const [test, at] of rules) if (!test(value)) fail(`${path}.${at}`);
    return value;
  };
const nullable =
  <T>(read: R<T>): R<T | null> =>
  (v, path) =>
    v === null ? null : read(v, path);

const status = is(...RUN_STATUSES);
const name = str(NAME_LENGTH);
const cursor = nullable(str(CURSOR_LENGTH));
const completeness = is("complete", "truncated", "omitted");
const listCompleteness = is("complete", "truncated");
/** A failure is a recorded code, never text. */
const failure = shape({ code: matching(/^[A-Z][A-Z0-9_]{0,79}$/) });
const agentRef = shape({ agentId: str(), hostId: optional(str()) });
const omittedIsEmpty = (completeness: string, rows: readonly unknown[]) => completeness !== "omitted" || !rows.length;

const step = shape({
  stepRunId: str(),
  nodeId: str(),
  status,
  updatedAt: instant,
  nodeType: name,
  attempt: positive,
  iteration: optional(count),
  agent: optional(agentRef),
  scheduledAt: instant,
  startedAt: optional(instant),
  finishedAt: optional(instant),
  waitingOn: optional(name),
  failure: optional(failure),
});

const runShape = shape({
  runId: str(),
  workflowId: str(),
  status,
  title: text(SUMMARY_LENGTH),
  updatedAt: instant,
  observedSeq: count,
  steps: list(step, LIMITS.maxPageSize),
  artifacts: list(
    shape({ artifactId: str(), stepRunId: str(), mediaType: str(255), revision: str() }),
    LIMITS.maxPageSize,
  ),
  detailCompleteness: shape({ steps: completeness, artifacts: completeness }),
  createdAt: instant,
  startedAt: optional(instant),
  finishedAt: optional(instant),
  currentStep: optional(
    shape({
      stepRunId: optional(str()),
      nodeId: optional(str()),
      agent: optional(agentRef),
      waitingOn: optional(name),
      waitingSince: optional(instant),
    }),
  ),
  parentRunId: optional(str()),
  delegatedBy: optional(shape({ workspaceId: str(), runId: str(), stepRunId: optional(str()) })),
  failure: optional(failure),
}) as unknown as R<DashboardRun>;
const run: R<RunRow> = (v, path) => {
  const { artifacts: _, ...row } = refined(
    runShape,
    [(r) => omittedIsEmpty(r.detailCompleteness.steps, r.steps), "steps"],
    [(r) => omittedIsEmpty(r.detailCompleteness.artifacts, r.artifacts), "artifacts"],
  )(v, path);
  return row;
};

const attentionItem = refined(
  shape({
    source: is(...ATTENTION_SOURCES),
    runId: str(),
    stepRunId: optional(str()),
    requestId: optional(str()),
    lifetime: is("durable", "live"),
    state: is("pending", "answered", "expired"),
    summary: text(SUMMARY_LENGTH),
    openedAt: instant,
    owner: is("available", "unavailable", "unknown"),
    evidence: shape({ completeness, artifactIds: list(str(), LIMITS.maxPageSize) }),
    nodeId: optional(str()),
    agent: optional(agentRef),
    failure: optional(failure),
  }),
  [(item) => omittedIsEmpty(item.evidence.completeness, item.evidence.artifactIds), "evidence.artifactIds"],
);
/** An item from a source this build does not know: only that something waits, where, and since when. */
const genericItem = shape({
  source: check<string>(
    (v) => typeof v === "string" && v.length > 0 && v.length <= NAME_LENGTH && !includes(ATTENTION_SOURCES, v),
  ),
  runId: str(),
  openedAt: instant,
});
const attentionRow: R<AttentionRow> = (v, path) => {
  if (!includes(ATTENTION_SOURCES, member(v, "source"))) return genericItem(v, path);
  const { evidence: _, ...item } = attentionItem(v, path);
  return item;
};

const page = <T>(row: R<T>, also: Record<string, R> = {}) =>
  shape({
    items: list(row, LIMITS.maxPageSize),
    ...also,
    nextCursor: cursor,
    truncated: bool,
    restartRequired: bool,
  });
const listed = <T>(row: R<T>) => shape({ items: list(row, LIMITS.maxPageSize), completeness: listCompleteness });

const agent = shape({
  agentId: str(),
  name: optional(str(NAME_LENGTH)),
  kind: name,
  hostId: str(),
  roles: list(str(), LIMITS.maxPageSize),
  rolesCompleteness: listCompleteness,
  health: is(...AGENT_HEALTH_STATES),
  lastHandshakeAt: optional(instant),
  failure: optional(failure),
  sessions: optional(shape({ inUse: count, cap: optional(positive) })),
});
const liveSession = shape({ agent: agentRef, runId: str(), stepRunId: str(), nodeId: str(), status, since: instant });

const file = refined(
  shape({
    file: optional(matching(FILE_TOKEN)),
    name: str(FILE_NAME_LENGTH),
    mediaType: str(255),
    size: count,
    preview: optional(is(...FILE_PREVIEWS)),
    revision: optional(matching(FILE_REVISION)),
    step: optional(shape({ stepRunId: str(), nodeId: str() })),
    version: optional(positive),
    createdAt: instant,
    redacted: optional(is(true)),
    omitted: optional(str(SUMMARY_LENGTH)),
  }),
  // A file that is not sent has no address and no preview.
  [(f) => f.omitted === undefined || (f.file === undefined && f.preview === undefined), "omitted"],
  // Without its version a text on the page could outlive the file's.
  [(f) => f.preview !== "text" || f.revision !== undefined, "revision"],
);

const ROWS: { [K in RowKind]: R<RowData[K] | undefined> } = {
  runs: orUnchanged(shape({ runs: section(page(run)) })),
  run: orUnchanged(shape({ run: section(run), attention: section(listed(attentionRow)) })) as R<RunData | undefined>,
  attention: orUnchanged(shape({ attention: section(page(attentionRow, { waiting: count })) })) as R<
    AttentionData | undefined
  >,
  agents: orUnchanged(
    shape({ agents: section(listed(agent)), sessions: section(slots), liveSessions: section(listed(liveSession)) }),
  ) as R<AgentsData | undefined>,
  files: orUnchanged(shape({ files: section(listed(file)) })) as R<FilesData | undefined>,
};

// ---------------------------------------------------------------------------------------------
// A hub's members (#2012, protocol 2.96 and 2.97).

const memberReason = is(...MEMBER_REASONS);

/** Whether a member says why exactly when it is not `current`, and a `forbidden` one says the scope. */
const saysWhy = (m: { state: string; reason?: string }) =>
  (m.state === "current") === (m.reason === undefined) && (m.state !== "forbidden" || m.reason === "scope-restricted");

const fleetMember = refined(
  shape({
    id: str(),
    name: optional(str(NAME_LENGTH)),
    link: is(...MEMBER_LINKS),
    state: is(...MEMBER_STATES),
    reason: optional(memberReason),
    lastHeardAt: optional(instant),
    release: optional(str(100)),
    overview: optional(shape({ asOf: instant, revision: str(), data: overviewData })),
  }) as unknown as R<FleetMember>,
  [saysWhy, "reason"],
  // Only a member that answered carries its overview and says when.
  [(m) => (m.state === "current" || m.state === "stale") === (m.overview !== undefined), "overview"],
  [(m) => (m.state === "current" || m.state === "stale") === (m.lastHeardAt !== undefined), "lastHeardAt"],
);
const fleetData: R<FleetData> = refined(
  shape({
    members: list(fleetMember, FLEET_MAX_MEMBERS),
    configuredMembers: optional(list(str(), FLEET_MAX_MEMBERS)),
  }) as R<FleetData>,
  [(d) => new Set(d.members.map((m) => m.id)).size === d.members.length, "members"],
  [
    ({ members, configuredMembers: ids }) =>
      !ids || ids.length !== members.length || ids.some((id, i) => id !== members[i]!.id),
    "configuredMembers",
  ],
);

const relayedMember = refined(
  shape({
    id: str(),
    state: is(...RELAY_STATES),
    reason: optional(memberReason),
    asOf: optional(instant),
  }) as unknown as R<RelayedMember>,
  [(m) => saysWhy(m) && (m.state === "forbidden") === (m.reason === "scope-restricted"), "reason"],
  [(m) => (m.state === "current") === (m.asOf !== undefined), "asOf"],
);

/**
 * A relayed packet's member that did not answer: its data is never `unchanged`, and every part is
 * `forbidden` (a restricted caller) or `unavailable` (the member did not answer).
 */
function checkMember(read: RelayedMember | undefined, data: Obj | undefined): void {
  if (!read || read.state === "current") return;
  if (data === undefined) fail("data");
  const want = read.state === "forbidden" ? "forbidden" : "unavailable";
  for (const [name, part] of Object.entries(data!)) if (member(part, "state") !== want) fail(`data.${name}`);
}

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
  files: optional(is(true)),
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
export function readPacket<K extends ReadKind>(value: unknown, expected: K): Read<PacketOf<K>> {
  if (otherMajor(member(member(value, "schema"), "major"), SCHEMA_MAJOR)) return no("schema-major");
  const kind = member(value, "kind");
  if (typeof kind !== "string") return no("invalid", "kind");
  if (!includes(PACKET_KINDS, kind)) return no("unknown-kind");
  if (!includes(READ_KINDS, kind)) return unsupported;
  if (kind !== expected) return no("unexpected-kind");
  const data = member(value, "data");
  // The session and the overview say which protocol the daemon speaks; a row packet does not.
  const reported =
    kind === "session"
      ? member(data, "protocol")
      : kind === "overview"
        ? member(member(data, "daemon"), "protocol")
        : undefined;
  if (otherMajor(member(reported, "major"), PROTOCOL_MAJOR)) return no("protocol-major");
  try {
    // `schema` is checked, not shown.
    const { schema: _, ...head } = envelope(value, "");
    const read: R =
      kind === "session"
        ? session
        : kind === "overview"
          ? overview
          : kind === "fleet"
            ? fleetData
            : ROWS[kind as RowKind];
    const out: Obj = { kind, ...head, data: read(data, "data") };
    // Only a row packet may carry the member a hub relayed it to; any other kind's is dropped,
    // as the contract's decoder drops a member it does not name.
    if (kind in ROWS) {
      const relayed = optional(relayedMember)(member(value, "member"), "member");
      checkMember(relayed, out.data as Obj | undefined);
      if (relayed) out.member = relayed;
    }
    return { ok: true, value: out as unknown as PacketOf<K> };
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
