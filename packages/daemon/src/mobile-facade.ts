/**
 * The mobile read facade (#472, protocol 2.121; experimental flag `mobile-companion`): the daemon's
 * side of `mobile.session`, `mobile.runs`, `mobile.run`, `mobile.attention` and `mobile.artifact`
 * (`@orrery/protocol` mobile.ts is the contract a phone reads them through). As of protocol
 * 2.122 it also admits `mobile.watch` (the feed itself is mobile-watch.ts) and `mobile.renew`
 * (the renewal itself is devices-model.ts), and limits how often one enrollment may ask.
 *
 * It is a facade, not a proxy. Nothing here forwards a desktop method to a phone. Each packet is
 * built field by field from a narrow source row, so a field this file does not copy cannot
 * leave, and the finished packet is then validated with the contract's own schema, which drops
 * anything the contract does not name. What a phone is never sent: launch variables, prompts,
 * configuration, agent output, tool arguments, paths, host names, a gate's question, options or
 * answer, work item and request titles, and error text. A run's title is its workflow id; an
 * attention item's summary is one fixed sentence per source.
 *
 * The rules, in the order a call meets them:
 *
 * 1. **Who is asking** is the device the transport verified, re-read now
 *    ({@link MobileReadAuthority}): its credential must be live and still hold `mobile.read`, and
 *    its enrollment must be on record, not revoked, and name that credential. This comes before
 *    the parameters are read.
 * 2. **How often it may ask** is a token bucket per enrollment ({@link MobileRateLimiter}): 120
 *    reads a minute, 20 of them artifact reads, and a few renewals. Past one, the call answers
 *    `MOBILE_RATE_LIMITED` before its parameters are read or anything is looked up.
 * 3. **What it may see** is its credential's `ResourceScope`, by the same root rule every other
 *    check uses (`RunAccess.allows`, to read). A run outside the scope, and an artifact of
 *    another run, answer exactly as one that does not exist.
 * 4. **Authority is rechecked after each await**, the way the configuration methods recheck
 *    theirs: a credential revoked, an enrollment revoked or a scope or policy changed while a
 *    read was in progress refuses the whole reply.
 * 5. **Artifact bodies need a grant.** A media type on the allowlist is a format, not a
 *    disclosure decision. Body text leaves only for an enrollment whose owner set
 *    `artifactBodies: "allowlisted"` with `devices.setPolicy`; every other device gets artifact
 *    metadata (ids, media type, revision) and a body state, never text, and is not offered the
 *    `artifact` capability.
 * 6. **A failure is a fixed code** (`MOBILE_ERROR_RETRYABLE`), one fixed message and
 *    `{ retryable }`. Whatever went wrong inside is replaced, never forwarded.
 *
 * Where the rows come from is a seam ({@link MobileProjectionSource}), registered per packet
 * kind. Today the operator read model's bounded event projections, the `inputs.list` model and
 * the shared artifact reader stand behind it ({@link operatorMobileSource}); another source of
 * attention items (a coordinator's question, a peer's mention) is one more entry in `attention`
 * with its own `source` name, and no wire change.
 */
import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { isOrreryError, OrreryError } from "@orrery/core";
import type { EventStore, LeaseStore } from "@orrery/store";
import {
  ARTIFACT_TEXT_LIMIT_BYTES,
  DisplayStatusSchema,
  MOBILE_ATTENTION_SOURCES,
  MOBILE_CAPABILITIES,
  MOBILE_COMMAND_PREPARES_PER_MINUTE,
  MOBILE_COMMANDS_CAPABILITY,
  MOBILE_COMMANDS_PER_MINUTE,
  MOBILE_ERROR_MESSAGES,
  MOBILE_ARTIFACT_READS_PER_MINUTE,
  MOBILE_ERROR_RETRYABLE,
  MOBILE_FILE_BODIES_CAPABILITY,
  MOBILE_FILE_PIECES_PER_MINUTE,
  MOBILE_FILES_CAPABILITY,
  MOBILE_MAX_PAGE_SIZE,
  MOBILE_PACKET_BYTES,
  MOBILE_PAGE_SIZE,
  MOBILE_PROTOCOL_MAJOR,
  MOBILE_READS_PER_MINUTE,
  MOBILE_RENEWALS_PER_MINUTE,
  MOBILE_SCHEMA_MAJOR,
  MOBILE_SCHEMA_MINOR,
  MOBILE_SUMMARY_LENGTH,
  MOBILE_TEXT_BYTES,
  MobileArtifactParamsSchema,
  MobileAttentionItemSchema,
  MobileAttentionParamsSchema,
  MobileGenericAttentionItemSchema,
  MobilePhoneGateSchema,
  MobileRenewParamsSchema,
  MobileRenewResultSchema,
  MobileRunParamsSchema,
  MobileRunSchema,
  MobileRunsParamsSchema,
  MobileSessionParamsSchema,
  MobileWatchParamsSchema,
  ProtocolFault,
  parseMobilePacket,
  type ArtifactsGetResult,
  type DisplayStatus,
  type InputsListResult,
  type MobileArtifactData,
  type MobileArtifactPacket,
  type MobileAttentionData,
  type MobileAttentionPacket,
  type MobileAttentionRow,
  type MobileCapability,
  type MobileCompleteness,
  type MobileContext,
  type MobileErrorCode,
  type MobileFiles,
  type MobileGenericAttentionItem,
  type MobilePhoneGate,
  type MobilePacketKind,
  type MobilePacketOf,
  type MobileRenewParams,
  type MobileRenewResult,
  type MobileRun,
  type MobileRunsData,
  type MobileRunsPacket,
  type MobileSessionData,
  type MobileSessionPacket,
  type MobileWatchResult,
  type OperatorPageParams,
  type OperatorTarget,
} from "@orrery/protocol";
import type { z } from "zod";
import { mobileArtifactBody } from "./auth/artifact-projection.js";
import type { CredentialStore } from "./auth/credentials.js";
import type { DevicePolicyRecord, DeviceRegistry } from "./auth/devices.js";
import { holdsMobile, type Principal } from "./auth/principal.js";
import { operatorEventCollections, runDetailIndex, runHead, type RunDetailIndex } from "./operator-read-model.js";
import type { MobileFileLists } from "./mobile-files.js";
import type { RunListScope } from "./read-model.js";

// ------------------------------------------------------------------ refusals

/** The one error a mobile read answers with for `code`: fixed words and `{ retryable }`. */
export function mobileError(code: MobileErrorCode): Error {
  const message = MOBILE_ERROR_MESSAGES[code];
  if (code === "AUTH_REQUIRED" || code === "AUTH_INVALID" || code === "AUTH_FORBIDDEN")
    // Exactly what the transport and the guard say, so the three cannot be told apart.
    return new ProtocolFault(code, message);
  const details = { retryable: MOBILE_ERROR_RETRYABLE[code] };
  return code === "PROTOCOL_MESSAGE"
    ? new ProtocolFault(code, message, details)
    : new OrreryError(code, message, details);
}

/**
 * Replace whatever was thrown by the fixed error for its code. A code the contract does not list
 * becomes `MOBILE_UNAVAILABLE`, so a store error, a path in a message or an agent's words in an
 * error can never reach a phone through a failure.
 */
export function sanitizeMobileError(error: unknown): Error {
  const code = error instanceof ProtocolFault || isOrreryError(error) ? error.code : undefined;
  return mobileError(
    code !== undefined && Object.hasOwn(MOBILE_ERROR_RETRYABLE, code)
      ? (code as MobileErrorCode)
      : "MOBILE_UNAVAILABLE",
  );
}

// ------------------------------------------------------------------ how often

/** What an enrollment's calls are counted against. */
export type MobileBucket = "reads" | "artifacts" | "pieces" | "renewals" | "prepares" | "commands";

/** The size of each bucket: that many calls at once, refilled evenly over a minute. */
export const MOBILE_RATE_LIMITS: Readonly<Record<MobileBucket, number>> = {
  reads: MOBILE_READS_PER_MINUTE,
  artifacts: MOBILE_ARTIFACT_READS_PER_MINUTE,
  pieces: MOBILE_FILE_PIECES_PER_MINUTE,
  renewals: MOBILE_RENEWALS_PER_MINUTE,
  prepares: MOBILE_COMMAND_PREPARES_PER_MINUTE,
  commands: MOBILE_COMMANDS_PER_MINUTE,
};

/** Above this many tracked enrollments, the ones whose buckets have refilled are forgotten. */
const RATE_LIMIT_PRUNE_AT = 1024;

/**
 * Token buckets keyed by enrollment, in memory. A restart forgets them, which only ever gives a
 * device a fresh allowance. Keyed by enrollment and not by credential, so renewing a credential
 * does not refill anything, and reached only after the caller is a verified, enrolled device, so
 * the map cannot be grown by anyone who is not one.
 */
export class MobileRateLimiter {
  private readonly limits: Readonly<Record<MobileBucket, number>>;
  private readonly now: () => number;
  private readonly held = new Map<string, Partial<Record<MobileBucket, { tokens: number; at: number }>>>();

  constructor(opts: { limits?: Partial<Record<MobileBucket, number>> | undefined; now?: (() => number) | undefined }) {
    this.limits = { ...MOBILE_RATE_LIMITS, ...opts.limits };
    this.now = opts.now ?? Date.now;
  }

  /** Spend one token from each of `buckets`, or none of them. False: the call is over a limit. */
  take(enrollmentId: string, buckets: readonly MobileBucket[]): boolean {
    const at = this.now();
    const mine = this.held.get(enrollmentId) ?? {};
    const levels = buckets.map((bucket) => this.level(mine, bucket, at));
    if (levels.some((tokens) => tokens < 1)) return false;
    buckets.forEach((bucket, i) => (mine[bucket] = { tokens: levels[i]! - 1, at }));
    if (!this.held.has(enrollmentId)) {
      if (this.held.size >= RATE_LIMIT_PRUNE_AT) this.prune(at);
      this.held.set(enrollmentId, mine);
    }
    return true;
  }

  private level(mine: Partial<Record<MobileBucket, { tokens: number; at: number }>>, bucket: MobileBucket, at: number) {
    const size = this.limits[bucket];
    const last = mine[bucket];
    if (!last) return size;
    // A clock that went back refills nothing; it never takes tokens away either.
    return Math.min(size, last.tokens + (Math.max(0, at - last.at) * size) / 60_000);
  }

  private prune(at: number): void {
    for (const [enrollmentId, mine] of this.held)
      if ((Object.keys(mine) as MobileBucket[]).every((bucket) => this.level(mine, bucket, at) >= this.limits[bucket]))
        this.held.delete(enrollmentId);
  }
}

// ------------------------------------------------------------------ who is asking

/** The device behind a call, as the credential store and the registry have it right now. */
export interface MobileViewer {
  /** The device principal: its human principal's id, and the credential's own resource scope. */
  principal: Principal;
  enrollmentId: string;
  policyRevision: string;
  /**
   * The enrollment's artifact body grant (`DevicePolicy.artifactBodies`). Only `allowlisted`, set
   * by the owner, lets body text of an allowlisted media type leave for this device. Absent is
   * `none`: metadata only.
   */
  artifactBodies?: "none" | "allowlisted" | undefined;
  credentialExpiresAt: string;
  /** When the registry last recorded this device as seen. */
  lastSeenAt?: string | undefined;
  /** The enrollment's policy as the owner set it. Absent: read-only. */
  policy?: DevicePolicyRecord | undefined;
  /** The enrolled confirmation key (protocol 2.124), when the device registered one. */
  confirmKey?: string | undefined;
}

export interface MobileReadAuthority {
  /** The caller as it is now. Throws the `AUTH_*` refusal when it may no longer read. */
  current(): MobileViewer;
  /** Record that the device was just seen. Throttled, and never a reason to fail a read. */
  seen?(viewer: MobileViewer): Promise<void>;
}

export interface MobileDeviceAuthorityOptions {
  credentials: CredentialStore;
  registry: DeviceRegistry;
  now?: (() => Date) | undefined;
  /** The least time between two `lastSeenAt` writes for one enrollment. Default one minute. */
  seenIntervalMs?: number | undefined;
}

/** How often, at most, a read rewrites the registry to move a device's `lastSeenAt`. */
export const MOBILE_SEEN_INTERVAL_MS = 60_000;

/**
 * The authority of device credentials, from the two files that hold it. `for(bound)` takes the
 * principal the transport verified for one call and answers who that is each time it is asked,
 * re-reading both files, so every recheck sees a revocation made a moment ago.
 */
export function mobileDeviceAuthority(opts: MobileDeviceAuthorityOptions): {
  for(bound: Principal | undefined): MobileReadAuthority;
} {
  const now = opts.now ?? (() => new Date());
  const interval = opts.seenIntervalMs ?? MOBILE_SEEN_INTERVAL_MS;
  /** Enrollments with a `lastSeenAt` write in flight, and when each was last written here. */
  const written = new Map<string, number>();
  const seen = async (viewer: MobileViewer): Promise<void> => {
    const at = now();
    const last = Math.max(written.get(viewer.enrollmentId) ?? 0, Date.parse(viewer.lastSeenAt ?? "") || 0);
    if (at.getTime() - last < interval) return;
    written.set(viewer.enrollmentId, at.getTime());
    try {
      await opts.registry.transaction((draft) => {
        const device = draft.devices.find((d) => d.enrollmentId === viewer.enrollmentId);
        // Only a live enrollment is seen: a write here must never touch a revoked record.
        if (device && !device.revokedAt && device.credentialId === viewer.principal.credentialId)
          device.lastSeenAt = at.toISOString();
      });
    } catch {
      // A registry that cannot be written is the owner's to hear about, not the phone's.
    }
  };
  return {
    for: (bound) => ({
      current: () => {
        const credentialId = bound?.credentialId;
        if (!bound || !credentialId) throw mobileError("AUTH_REQUIRED");
        const check = opts.credentials.current(credentialId);
        if (!check.ok) throw mobileError("AUTH_INVALID");
        const principal = check.principal;
        const enrollmentId = principal.device?.enrollmentId;
        if (
          principal.id !== bound.id ||
          enrollmentId === undefined ||
          principal.device?.audience !== "mobile" ||
          enrollmentId !== bound.device?.enrollmentId ||
          !holdsMobile(principal, "mobile.read")
        )
          throw mobileError("AUTH_FORBIDDEN");
        const record = opts.registry.read().devices.find((d) => d.enrollmentId === enrollmentId);
        // The credential is the authority, and the enrollment must agree with it: a credential
        // no enrollment names (or one a revoked or re-keyed enrollment used to name) reads nothing.
        if (!record || record.revokedAt || record.credentialId !== credentialId || record.principal !== principal.id)
          throw mobileError("AUTH_FORBIDDEN");
        const expiresAt = utc(principal.expiresAt ?? record.expiresAt);
        if (!expiresAt || Date.parse(expiresAt) <= now().getTime()) throw mobileError("AUTH_INVALID");
        return {
          principal,
          enrollmentId,
          policyRevision: record.policyRevision,
          artifactBodies: record.policy.artifactBodies ?? "none",
          credentialExpiresAt: expiresAt,
          lastSeenAt: record.lastSeenAt,
          policy: record.policy,
          confirmKey: record.confirmKey,
        };
      },
      seen,
    }),
  };
}

// ------------------------------------------------------------------ the seam

/** A run as a source lists it. `status` is held to the eight display statuses by the facade. */
export interface MobileSourceRun {
  runId: string;
  workflowId: string;
  status: string;
  createdAt: string;
  /** Set on a run another run started: a child's failure is its parent's to report. */
  parentRunId?: string | undefined;
}

export interface MobileRunsProjection {
  /** Every run `principal` may see, or the one named. Order does not matter. */
  list(principal: Principal, runId?: string): Promise<MobileSourceRun[]>;
  /** A run's last event, as its position and time. */
  head(runId: string): Promise<{ observedSeq: number; updatedAt: string } | undefined>;
  /** A run's steps and artifact references, at most `limit` of each. */
  detail(runId: string, limit: number): Promise<RunDetailIndex | undefined>;
}

/** One thing waiting on a person, as a source reports it. The facade writes the summary. */
export interface MobileSourceAttention {
  /** An open name. One the contract does not know is sent as a generic row. */
  source: string;
  runId: string;
  stepRunId?: string | undefined;
  requestId?: string | undefined;
  lifetime: "durable" | "live";
  state: "pending" | "answered" | "expired";
  owner: "available" | "unavailable" | "unknown";
  openedAt: string;
  /** What the decision is about. Absent: evidence is `omitted`. */
  artifactIds?: readonly string[] | undefined;
  /**
   * A gate verified as a phone gate (protocol 2.172). The facade sends it only to a device that
   * may answer it ({@link MobileFacadeOptions.phoneGates}).
   */
  phoneGate?: MobilePhoneGate | undefined;
}

export interface MobileAttentionProjection {
  /**
   * What waits on a person within `principal`'s scope, in the order it should be worked
   * through, and how many of those count toward the daemon's one `waiting` number.
   */
  read(principal: Principal): Promise<{ items: MobileSourceAttention[]; waiting: number }>;
}

export interface MobileArtifactProjection {
  /** The run an artifact belongs to. */
  run(artifactId: string): Promise<string | undefined>;
  /** The shared artifact read, protected values already replaced. `undefined`: no such artifact. */
  read(runId: string, artifactId: string, maxBytes: number): Promise<ArtifactsGetResult | undefined>;
}

/**
 * Where the facade's rows come from, per packet kind (seam 1 of the design). A source reports
 * narrow rows; the facade alone decides what of them is sent, to whom, and in which shape.
 */
export interface MobileProjectionSource {
  runs: MobileRunsProjection;
  /** Every source of attention items, in the order their items are listed. */
  attention: readonly MobileAttentionProjection[];
  /** Absent: the daemon serves no artifact text, and says so in `session.capabilities`. */
  artifact?: MobileArtifactProjection | undefined;
}

export interface OperatorMobileSourceOptions {
  /** The deployment the operator projections are read for. */
  target: OperatorTarget;
  events: EventStore;
  /** Needed for a true status: a run whose lease has lapsed is `stale`, whatever its log says. */
  leases: LeaseStore;
  /** Whether `principal` may read `runId` (`RunAccess.allows`, to read). */
  allowsRun(principal: Principal, runId: string): Promise<boolean>;
  /** The `inputs.list` model, filtered through `scope` before any run is read. */
  inputs(scope: RunListScope): Promise<InputsListResult>;
  artifactRun?: ((artifactId: string) => Promise<string | undefined>) | undefined;
  artifact?: ((runId: string, artifactId: string, maxBytes: number) => Promise<ArtifactsGetResult>) | undefined;
}

/**
 * The source the daemon registers today: the operator read model's run projection and bounded
 * event folds, the `inputs.list` model for what waits and for the one `waiting` count, failed
 * root runs as `failure` items, and the shared artifact reader.
 */
export function operatorMobileSource(opts: OperatorMobileSourceOptions): MobileProjectionSource {
  const collections = operatorEventCollections({
    events: opts.events,
    leases: opts.leases,
    allowsRun: (principal, runId) => opts.allowsRun(principal, runId),
  });
  const runs: MobileRunsProjection = {
    async list(principal, runId) {
      const params: OperatorPageParams = {
        target: opts.target,
        collection: "runs",
        limit: MOBILE_MAX_PAGE_SIZE,
        ...(runId !== undefined ? { runId } : {}),
      };
      const snapshot = await collections.runs!(params, principal);
      const rows: MobileSourceRun[] = [];
      // Named fields only: the operator row's request, work item and configuration links stay.
      for await (const row of snapshot.rows)
        if (row.kind === "run" && row.runId && row.workflowId && row.status && row.at)
          rows.push({
            runId: row.runId,
            workflowId: row.workflowId,
            status: row.status,
            createdAt: row.at,
            ...(row.parentRunId ? { parentRunId: row.parentRunId } : {}),
          });
      return rows;
    },
    head: (runId) => runHead(opts.events, runId),
    detail: (runId, limit) => runDetailIndex(opts.events, runId, limit),
  };
  const inputs: MobileAttentionProjection = {
    async read(principal) {
      const visible = (runId: string) => opts.allowsRun(principal, runId);
      const result = await opts.inputs({ visible, artifactsVisible: visible });
      const items = result.inputs.map((input): MobileSourceAttention => {
        const live = input.live?.state;
        return {
          // A workflow gate and a permission ask are the two the contract knows. An agent's
          // question is sent under its own name, which a phone shows as "open on desktop".
          source: input.kind === "decision" ? "gate" : input.kind,
          runId: input.runId,
          stepRunId: input.stepRunId,
          requestId: input.id,
          lifetime: input.live ? "live" : "durable",
          state: live === "expired" ? "expired" : "pending",
          owner: !input.live ? "available" : live === "pending" || live === "accepting" ? "available" : "unavailable",
          openedAt: input.requestedAt,
          // A gate's evidence is what its step had in hand. A live ask's is on the desktop.
          ...(input.kind === "decision" && !input.live ? { artifactIds: input.artifacts.map((a) => a.id) } : {}),
          // Only the verified marker's ids and the step's id: never the question or a label.
          ...(input.kind === "decision" && !input.live && input.phoneGate
            ? {
                phoneGate: {
                  shape: input.phoneGate.shape,
                  workflowId: input.phoneGate.workflowId,
                  stepName: input.phoneGate.stepName,
                  continueOptionId: input.phoneGate.continueOptionId,
                  stopOptionId: input.phoneGate.stopOptionId,
                },
              }
            : {}),
        };
      });
      return { items, waiting: result.waiting };
    },
  };
  const failures: MobileAttentionProjection = {
    async read(principal) {
      const failed = (await runs.list(principal))
        .filter((run) => run.status === "failed" && !run.parentRunId)
        .sort(newestFirst);
      const items: MobileSourceAttention[] = [];
      for (const run of failed) {
        const head = await runs.head(run.runId);
        items.push({
          source: "failure",
          runId: run.runId,
          lifetime: "durable",
          state: "pending",
          owner: "unknown",
          openedAt: head?.updatedAt ?? run.createdAt,
        });
      }
      // A failed run is listed, and is not counted: `waiting` is what waits on an answer.
      return { items, waiting: 0 };
    },
  };
  const { artifact, artifactRun } = opts;
  return {
    runs,
    attention: [inputs, failures],
    ...(artifact && artifactRun
      ? {
          artifact: {
            run: artifactRun,
            read: async (runId, artifactId, maxBytes) => {
              try {
                return await artifact(runId, artifactId, maxBytes);
              } catch (error) {
                if (isOrreryError(error, "ARTIFACT_MISSING")) return undefined;
                throw error;
              }
            },
          },
        }
      : {}),
  };
}

// ------------------------------------------------------------------ the facade

export interface MobileFacadeOptions {
  /** This daemon: the workspace it serves and this boot of it. */
  identity: { workspaceId: string; instanceId: string };
  protocol: { major: number; minor: number };
  source: MobileProjectionSource;
  /** Whether `principal` may read `runId`: the facade's own check on every row it sends. */
  allowsRun(principal: Principal, runId: string): Promise<boolean>;
  now?: (() => Date) | undefined;
  /** One random key per boot. A restart invalidates every cursor, with the `instanceId`. */
  cursorKey?: Uint8Array | undefined;
  /** Bucket sizes other than {@link MOBILE_RATE_LIMITS}, for a test. */
  limits?: Partial<Record<MobileBucket, number>> | undefined;
  /** Whether this daemon serves the `mobile.invalidated` feed: it has a socket and an event feed. */
  watch?: boolean | undefined;
  /**
   * Credential renewal (`DevicesModel.renew`). Absent: `mobile.renew` answers
   * `MOBILE_UNAVAILABLE`. `recheck` is the caller's authority as it is when called.
   */
  renew?:
    | ((
        params: MobileRenewParams,
        device: { credentialId: string; enrollmentId: string; recheck(): void },
      ) => Promise<MobileRenewResult>)
    | undefined;
  /** Whether this daemon serves the command methods (protocol 2.124, mobile-commands.ts). */
  commands?: boolean | undefined;
  /** The files to name in `mobile.run` and `mobile.attention` (protocol 2.198). Absent: none. */
  files?: MobileFileLists | undefined;
  /**
   * Whether `viewer` may answer a phone gate of `runId` now (protocol 2.172): commands served, the
   * policy `commands`, a confirmation key, the command grant, and the run in the scope it acts in.
   * Absent: no device is sent a `phoneGate`.
   */
  phoneGates?: ((viewer: MobileViewer, runId: string) => Promise<boolean>) | undefined;
}

/** An artifact body the enrollment holds no grant for: a state, and no text. */
const WITHHELD = { state: "redacted" } as const;

/** Whether the owner granted this enrollment the bodies of allowlisted artifact types. */
export function bodiesGranted(viewer: Pick<MobileViewer, "artifactBodies">): boolean {
  return viewer.artifactBodies === "allowlisted";
}

/** Room left in a packet for the JSON-RPC envelope around it. */
const ENVELOPE_BYTES = 1024;

/** The fixed sentence for each source the contract knows. Never text from the run. */
const SUMMARIES: Readonly<Record<(typeof MOBILE_ATTENTION_SOURCES)[number], string>> = {
  gate: "A decision is waiting. Review it on desktop.",
  permission: "An agent is asking for permission. Review it on desktop.",
  failure: "The run failed. Inspect it on desktop.",
};

type Check = () => void;

export class MobileFacade {
  private readonly cursorKey: Uint8Array;
  private readonly now: () => Date;
  private readonly limiter: MobileRateLimiter;

  constructor(private readonly opts: MobileFacadeOptions) {
    this.cursorKey = opts.cursorKey ?? randomBytes(32);
    this.now = opts.now ?? (() => new Date());
    this.limiter = new MobileRateLimiter({ limits: opts.limits, now: () => this.now().getTime() });
  }

  /**
   * What a session may list in `capabilities`: only what this daemon answers for this viewer.
   * `artifact` (body reads) is listed only for an enrollment the owner granted artifact bodies;
   * every other device still sees artifact metadata in `mobile.run`.
   */
  capabilities(viewer: Pick<MobileViewer, "artifactBodies">): MobileCapability[] {
    const served: Record<MobileCapability, boolean> = {
      runs: true,
      attention: true,
      artifact: this.opts.source.artifact !== undefined && bodiesGranted(viewer),
      watch: this.opts.watch === true,
    };
    return (Object.keys(MOBILE_CAPABILITIES) as MobileCapability[]).filter((capability) => served[capability]);
  }

  session(raw: unknown, authority: MobileReadAuthority): Promise<MobileSessionPacket> {
    return this.answer(
      "session",
      MobileSessionParamsSchema,
      raw,
      authority,
      async (viewer): Promise<MobileSessionData> => {
        const scope = viewer.principal.scope;
        // The contract names one protocol major. A daemon on another does not claim to be on it.
        if (this.opts.protocol.major !== MOBILE_PROTOCOL_MAJOR) throw mobileError("MOBILE_UNAVAILABLE");
        return {
          protocol: { major: MOBILE_PROTOCOL_MAJOR, minor: this.opts.protocol.minor },
          // The v1 floor, whatever the policy: a schema minor 0 reader stays a correct reader.
          mode: "read-only",
          policy: { mode: viewer.policy?.mode ?? "read-only" },
          visibility: {
            runs: scope.runs,
            workflows: scope.workflows === "*" ? "*" : scope.workflows.slice(0, MOBILE_MAX_PAGE_SIZE),
          },
          capabilities: [
            ...this.capabilities(viewer),
            // Listed only when the owner enabled commands and this daemon serves them.
            ...(this.opts.commands === true && viewer.policy?.mode === "commands" ? [MOBILE_COMMANDS_CAPABILITY] : []),
            ...(this.opts.files ? [MOBILE_FILES_CAPABILITY] : []),
            ...(this.opts.files && bodiesGranted(viewer) ? [MOBILE_FILE_BODIES_CAPABILITY] : []),
          ],
          credentialExpiresAt: viewer.credentialExpiresAt,
          limits: {
            pageSize: MOBILE_PAGE_SIZE,
            maxPageSize: MOBILE_MAX_PAGE_SIZE,
            textBytes: MOBILE_TEXT_BYTES,
            packetBytes: MOBILE_PACKET_BYTES,
          },
        };
      },
    );
  }

  /** Runs in scope, newest first, without their steps and artifacts (`omitted`). */
  runs(raw: unknown, authority: MobileReadAuthority): Promise<MobileRunsPacket> {
    return this.answer("runs", MobileRunsParamsSchema, raw, authority, async (viewer, params, check) => {
      const principal = viewer.principal;
      const binding = this.binding(viewer, "runs", params.status ?? null);
      let after: MobileSourceRun | undefined;
      if (params.cursor !== undefined) {
        const key = this.decode(params.cursor, binding);
        const [createdAt, runId] = Array.isArray(key) ? (key as unknown[]) : [];
        // A cursor from another boot, device, scope or filter continues nothing.
        if (typeof createdAt !== "string" || typeof runId !== "string")
          return { items: [], nextCursor: null, truncated: false, restartRequired: true };
        after = { runId, createdAt, workflowId: "", status: "" };
      }
      const listed = await this.opts.source.runs.list(principal);
      check();
      const rows = listed
        .filter((row) => params.status === undefined || row.status === params.status)
        .sort(newestFirst)
        .filter((row) => after === undefined || newestFirst(after, row) < 0);
      const limit = params.limit ?? MOBILE_PAGE_SIZE;
      const data: MobileRunsData = { items: [], nextCursor: null, truncated: false, restartRequired: false };
      let reached: MobileSourceRun | undefined;
      for (const row of rows) {
        if (data.items.length === limit) break;
        // The source filtered by scope already. The facade vouches for each row it sends itself.
        const allowed = await this.opts.allowsRun(principal, row.runId);
        const head = allowed ? await this.opts.source.runs.head(row.runId) : undefined;
        check();
        const item = head ? this.run(row, head) : undefined;
        if (item) {
          if (!this.fits({ ...data, items: [...data.items, item] })) break;
          data.items.push(item);
        }
        reached = row;
      }
      if (reached !== undefined && reached !== rows[rows.length - 1]) {
        data.nextCursor = this.encode(binding, [reached.createdAt, reached.runId]);
        data.truncated = true;
      }
      return data;
    });
  }

  /** One run with its steps and artifact references. Outside the scope is `RUN_NOT_FOUND`. */
  oneRun(raw: unknown, authority: MobileReadAuthority): Promise<MobileRunsPacket> {
    return this.answer("runs", MobileRunParamsSchema, raw, authority, async (viewer, params, check) => {
      const principal = viewer.principal;
      const visible = async () => {
        const allowed = await this.opts.allowsRun(principal, params.runId);
        check();
        if (!allowed) throw mobileError("RUN_NOT_FOUND");
      };
      await visible();
      const [row] = await this.opts.source.runs.list(principal, params.runId);
      check();
      const detail = row ? await this.opts.source.runs.detail(params.runId, MOBILE_MAX_PAGE_SIZE) : undefined;
      const files = detail && (await this.opts.files?.run(params.runId, MOBILE_MAX_PAGE_SIZE));
      // Visibility again, after the reads: ownership may have moved while they ran.
      await visible();
      if (!row || row.runId !== params.runId || !detail) throw mobileError("RUN_NOT_FOUND");
      for (let keep = MOBILE_MAX_PAGE_SIZE; ; keep = Math.floor(keep / 2)) {
        const found = this.run(row, detail, keep);
        if (!found) throw mobileError("RUN_NOT_FOUND");
        const item = files ? { ...found, files: latestFiles(files, keep) } : found;
        const data: MobileRunsData = { items: [item], nextCursor: null, truncated: false, restartRequired: false };
        if (keep === 0 || this.fits(data)) return data;
      }
    });
  }

  /** What waits on a person within the scope, and the daemon's one count of it. */
  attention(raw: unknown, authority: MobileReadAuthority): Promise<MobileAttentionPacket> {
    return this.answer("attention", MobileAttentionParamsSchema, raw, authority, async (viewer, params, check) => {
      const principal = viewer.principal;
      const binding = this.binding(viewer, "attention", null);
      let offset = 0;
      if (params.cursor !== undefined) {
        const key = this.decode(params.cursor, binding);
        if (typeof key !== "number" || !Number.isSafeInteger(key) || key < 0) throw mobileError("PROTOCOL_MESSAGE");
        offset = key;
      }
      const rows: MobileSourceAttention[] = [];
      let waiting = 0;
      for (const projection of this.opts.source.attention) {
        const read = await projection.read(principal);
        check();
        rows.push(...read.items);
        waiting += read.waiting;
      }
      const limit = params.limit ?? MOBILE_PAGE_SIZE;
      const data: MobileAttentionData = { items: [], waiting, nextCursor: null, truncated: false };
      let next = offset;
      for (; next < rows.length && data.items.length < limit; next++) {
        const row = rows[next]!;
        const allowed = await this.opts.allowsRun(principal, row.runId);
        check();
        const answerable =
          allowed && row.phoneGate !== undefined && this.opts.phoneGates !== undefined
            ? await this.opts.phoneGates(viewer, row.runId)
            : false;
        check();
        const found = allowed ? this.attentionRow(row, answerable) : undefined;
        if (!found) continue;
        const files = await this.opts.files?.attention(row);
        // Visibility again, after the names were read: ownership may have moved meanwhile.
        if (files && !(await this.opts.allowsRun(principal, row.runId))) continue;
        check();
        const item = files ? { ...found, files } : found;
        if (!this.fits({ ...data, items: [...data.items, item] })) break;
        data.items.push(item);
      }
      if (next < rows.length) {
        data.nextCursor = this.encode(binding, next);
        data.truncated = true;
      }
      return data;
    });
  }

  /**
   * One artifact of one run. The artifact must belong to the run named and the run must be in
   * scope; anything else, an artifact of another run included, is `ARTIFACT_MISSING`. Without
   * the enrollment's body grant the answer is the artifact's metadata in state `redacted`.
   */
  artifact(raw: unknown, authority: MobileReadAuthority): Promise<MobileArtifactPacket> {
    return this.answer("artifact", MobileArtifactParamsSchema, raw, authority, async (viewer, params, check) => {
      const principal = viewer.principal;
      const source = this.opts.source.artifact;
      const missing = () => mobileError("ARTIFACT_MISSING");
      if (!source) throw missing();
      const belongs = async () => {
        const allowed = await this.opts.allowsRun(principal, params.runId);
        check();
        if (!allowed) throw missing();
        const owner = await source.run(params.artifactId);
        check();
        if (owner !== params.runId) throw missing();
      };
      // Before the body is read, and again after: neither the run nor the link may have moved.
      await belongs();
      const result = await source.read(params.runId, params.artifactId, ARTIFACT_TEXT_LIMIT_BYTES);
      check();
      await belongs();
      const view = result?.artifact;
      // Only a step's output is served. An artifact no step produced is not on this surface.
      if (!view || view.id !== params.artifactId || !view.producedByStepRunId) throw missing();
      // The media type says what the bytes are, not whether they may leave. Without the owner's
      // grant for this enrollment no body is sent at all, whatever its type: metadata only.
      const body = bodiesGranted(viewer) ? mobileArtifactBody(result, MOBILE_TEXT_BYTES) : WITHHELD;
      return {
        runId: params.runId,
        stepRunId: view.producedByStepRunId,
        artifactId: view.id,
        revision: artifactRevision(view.id, view.version, view.contentHash),
        mediaType: mobileMediaType(view.mediaType),
        state: body.state,
        ...(body.state === "available" ? { text: body.text } : {}),
        truncated: body.state === "available" && body.truncated,
      } satisfies MobileArtifactData;
    });
  }

  /**
   * Admit `mobile.watch`: who is asking, the read allowance, the (empty) parameters. Synchronous
   * on purpose, so the socket can attach the feed in the same turn and answer only then: a
   * change made after the answer is always followed by an invalidation. The feed itself, and
   * every check on what it sends, is mobile-watch.ts.
   */
  watch(raw: unknown, authority: MobileReadAuthority): { viewer: MobileViewer; result: MobileWatchResult } {
    try {
      if (!this.opts.watch) throw mobileError("MOBILE_UNAVAILABLE");
      const viewer = this.admit(authority, ["reads"]);
      if (!MobileWatchParamsSchema.safeParse(raw ?? {}).success) throw mobileError("PROTOCOL_MESSAGE");
      void authority.seen?.(viewer);
      return { viewer, result: { instanceId: this.opts.identity.instanceId } };
    } catch (error) {
      throw sanitizeMobileError(error);
    }
  }

  /**
   * `mobile.renew`: a challenge, or a new credential for the enrolled key's signature over the
   * last one. The proof is checked and the credential rotated under the registry's lock
   * (`DevicesModel.renew`); this is the gate in front of it and the fixed errors behind it.
   */
  async renew(raw: unknown, authority: MobileReadAuthority): Promise<MobileRenewResult> {
    try {
      const viewer = this.admit(authority, ["renewals"]);
      const params = MobileRenewParamsSchema.safeParse(raw ?? {});
      if (!params.success) throw mobileError("PROTOCOL_MESSAGE");
      const credentialId = viewer.principal.credentialId;
      if (!this.opts.renew || !credentialId) throw mobileError("MOBILE_UNAVAILABLE");
      const result = await this.opts.renew(params.data, {
        credentialId,
        enrollmentId: viewer.enrollmentId,
        recheck: () => {
          const latest = authority.current();
          if (latest.enrollmentId !== viewer.enrollmentId || latest.principal.credentialId !== credentialId)
            throw mobileError("AUTH_FORBIDDEN");
        },
      });
      const parsed = MobileRenewResultSchema.safeParse(result);
      if (!parsed.success) throw mobileError("MOBILE_UNAVAILABLE");
      return parsed.data;
    } catch (error) {
      throw sanitizeMobileError(error);
    }
  }

  // ---------------------------------------------------------------- inside

  /**
   * Who is asking, as it is now, and one token from each of `buckets` for that enrollment: the
   * same gate and the same allowance for the command surface (mobile-commands.ts).
   */
  admitDevice(authority: MobileReadAuthority, buckets: readonly MobileBucket[]): MobileViewer {
    return this.admit(authority, buckets);
  }

  /**
   * A check to make after every wait: it refuses the call once the device is not who it was when
   * `viewer` was read, or may not read what it could then.
   */
  authorityCheck(viewer: MobileViewer, authority: MobileReadAuthority): Check {
    return () => {
      const latest = authority.current();
      if (
        latest.principal.id !== viewer.principal.id ||
        latest.principal.credentialId !== viewer.principal.credentialId ||
        latest.enrollmentId !== viewer.enrollmentId ||
        latest.policyRevision !== viewer.policyRevision ||
        latest.artifactBodies !== viewer.artifactBodies ||
        JSON.stringify(latest.principal.scope) !== JSON.stringify(viewer.principal.scope)
      )
        throw mobileError("AUTH_FORBIDDEN");
    };
  }

  /** Who an answer is for: what a phone compares with its own enrollment. */
  context(viewer: MobileViewer): MobileContext {
    return {
      workspaceId: this.opts.identity.workspaceId,
      instanceId: this.opts.identity.instanceId,
      principalId: viewer.principal.id,
      enrollmentId: viewer.enrollmentId,
      policyRevision: viewer.policyRevision,
    };
  }

  /** Who is asking, as it is now, and one token from each of `buckets` for that enrollment. */
  private admit(authority: MobileReadAuthority, buckets: readonly MobileBucket[]): MobileViewer {
    const viewer = authority.current();
    if (!this.limiter.take(viewer.enrollmentId, buckets)) throw mobileError("MOBILE_RATE_LIMITED");
    return viewer;
  }

  /**
   * One read, start to finish: who is asking and how often, then the parameters, then the data with authority
   * rechecked along the way and once more at the end, then the packet, validated by the
   * contract and measured. Every failure leaves as its fixed error.
   */
  private async answer<K extends MobilePacketKind, S extends z.ZodType, D>(
    kind: K,
    schema: S,
    raw: unknown,
    authority: MobileReadAuthority,
    produce: (viewer: MobileViewer, params: z.infer<S>, check: Check) => Promise<D>,
  ): Promise<MobilePacketOf<K>> {
    try {
      const viewer = this.admit(authority, kind === "artifact" ? ["reads", "artifacts"] : ["reads"]);
      const params = schema.safeParse(raw ?? {});
      if (!params.success) throw mobileError("PROTOCOL_MESSAGE");
      const check = this.authorityCheck(viewer, authority);
      const data = await produce(viewer, params.data, check);
      await authority.seen?.(viewer);
      check();
      const packet = {
        schema: { major: MOBILE_SCHEMA_MAJOR, minor: MOBILE_SCHEMA_MINOR },
        kind,
        context: this.context(viewer),
        asOf: this.now().toISOString(),
        revision: createHash("sha256").update(JSON.stringify(data)).digest("base64url"),
        data,
      };
      // The contract's own schema is the last word: what it does not name is dropped here, and a
      // packet it would refuse is never sent.
      const parsed = parseMobilePacket(packet, kind);
      if (!parsed.ok || Buffer.byteLength(JSON.stringify(parsed.value)) > MOBILE_PACKET_BYTES - ENVELOPE_BYTES)
        throw mobileError("MOBILE_UNAVAILABLE");
      return parsed.value;
    } catch (error) {
      throw sanitizeMobileError(error);
    }
  }

  /** Whether `data` leaves room for its packet's envelope under the contract's byte cap. */
  private fits(data: unknown): boolean {
    return Buffer.byteLength(JSON.stringify(data)) <= MOBILE_PACKET_BYTES - 2 * ENVELOPE_BYTES;
  }

  /** A run row as the contract shapes it, or `undefined` for a row the contract cannot hold. */
  private run(
    row: MobileSourceRun,
    head: { observedSeq: number; updatedAt: string } & Partial<RunDetailIndex>,
    keep = MOBILE_MAX_PAGE_SIZE,
  ): MobileRun | undefined {
    const status = DisplayStatusSchema.safeParse(row.status);
    const updatedAt = utc(head.updatedAt);
    if (!status.success || !updatedAt) return undefined;
    // A run nothing drives has no step that is running, whatever its log last said.
    const stepStatus = (step: DisplayStatus): DisplayStatus =>
      status.data === "stale" && (step === "running" || step === "waiting") ? "stale" : step;
    const steps: MobileRun["steps"] = [];
    for (const step of last(head.steps, keep)) {
      const at = utc(step.updatedAt);
      if (at)
        steps.push({ stepRunId: step.stepRunId, nodeId: step.nodeId, status: stepStatus(step.status), updatedAt: at });
    }
    const artifacts = last(head.artifacts, keep).map((artifact) => ({
      artifactId: artifact.artifactId,
      stepRunId: artifact.stepRunId,
      mediaType: mobileMediaType(artifact.mediaType),
      revision: artifactRevision(artifact.artifactId, artifact.version, artifact.contentHash),
    }));
    const completeness = (rows: readonly unknown[] | undefined, cut: boolean | undefined): MobileCompleteness =>
      rows === undefined ? "omitted" : cut || rows.length > keep ? "truncated" : "complete";
    const run = MobileRunSchema.safeParse({
      runId: row.runId,
      workflowId: row.workflowId,
      status: status.data,
      // The workflow's id, which the packet carries anyway. A work item's or a request's title
      // is something a person or an agent wrote, and is not sent.
      title: codePoints(row.workflowId, MOBILE_SUMMARY_LENGTH),
      updatedAt,
      observedSeq: head.observedSeq,
      steps,
      artifacts,
      detailCompleteness: {
        steps: completeness(head.steps, head.stepsTruncated),
        artifacts: completeness(head.artifacts, head.artifactsTruncated),
      },
    } satisfies MobileRun);
    return run.success ? run.data : undefined;
  }

  private attentionRow(row: MobileSourceAttention, phoneGate = false): MobileAttentionRow | undefined {
    const openedAt = utc(row.openedAt);
    if (!openedAt) return undefined;
    const known = MOBILE_ATTENTION_SOURCES.find((source) => source === row.source);
    if (!known) {
      // A source the contract does not know: a row that can only say "open on desktop", and
      // whether it still waits. `lifetime` and `state` are common to every source.
      const generic = MobileGenericAttentionItemSchema.safeParse({
        source: row.source,
        runId: row.runId,
        lifetime: row.lifetime,
        state: row.state,
        openedAt,
      } satisfies MobileGenericAttentionItem);
      return generic.success ? generic.data : undefined;
    }
    const ids = row.artifactIds;
    const gate =
      phoneGate && known === "gate" && row.lifetime === "durable" && row.phoneGate
        ? MobilePhoneGateSchema.safeParse(row.phoneGate)
        : undefined;
    const item = MobileAttentionItemSchema.safeParse({
      source: known,
      runId: row.runId,
      ...(row.stepRunId !== undefined ? { stepRunId: row.stepRunId } : {}),
      ...(row.requestId !== undefined ? { requestId: row.requestId } : {}),
      lifetime: row.lifetime,
      state: row.state,
      summary: SUMMARIES[known],
      openedAt,
      owner: row.owner,
      evidence:
        ids === undefined
          ? { completeness: "omitted", artifactIds: [] }
          : {
              completeness: ids.length > MOBILE_MAX_PAGE_SIZE ? "truncated" : "complete",
              artifactIds: ids.slice(0, MOBILE_MAX_PAGE_SIZE),
            },
      // A marker that does not hold to the contract is left off, never the whole row.
      ...(gate?.success ? { phoneGate: gate.data } : {}),
    });
    return item.success ? item.data : undefined;
  }

  // ---------------------------------------------------------------- cursors

  /** What a cursor is good for: this device, as scoped and governed now, and this filter. */
  private binding(viewer: MobileViewer, collection: string, filter: unknown): string {
    return this.sign(
      JSON.stringify([
        collection,
        viewer.enrollmentId,
        viewer.principal.id,
        viewer.principal.scope,
        viewer.policyRevision,
        filter,
      ]),
    );
  }
  private sign(value: string): string {
    return createHmac("sha256", this.cursorKey).update(value).digest("base64url");
  }
  private encode(binding: string, key: unknown): string {
    const body = Buffer.from(JSON.stringify(key)).toString("base64url");
    return `${body}.${this.sign(`${binding}.${body}`)}`;
  }
  /** The key a cursor holds, or `undefined` unless this facade signed it for `binding`. */
  private decode(cursor: string, binding: string): unknown {
    try {
      const parts = cursor.split(".");
      if (parts.length !== 2) return undefined;
      const [body, signature] = parts as [string, string];
      const expected = Buffer.from(this.sign(`${binding}.${body}`));
      const actual = Buffer.from(signature);
      if (expected.length !== actual.length || !timingSafeEqual(expected, actual)) return undefined;
      return JSON.parse(Buffer.from(body, "base64url").toString()) as unknown;
    } catch {
      return undefined;
    }
  }
}

// ------------------------------------------------------------------ helpers

/** Newest first; ids break a tie so the order is total and a cursor has one place in it. */
function newestFirst(a: MobileSourceRun, b: MobileSourceRun): number {
  return a.createdAt < b.createdAt
    ? 1
    : a.createdAt > b.createdAt
      ? -1
      : a.runId < b.runId
        ? 1
        : a.runId > b.runId
          ? -1
          : 0;
}

/** The last `count` of `rows`. */
function last<T>(rows: readonly T[] | undefined, count: number): readonly T[] {
  return rows === undefined || count <= 0 ? [] : rows.slice(-count);
}

/** The latest `keep` files, and that some are missing when that is so. */
function latestFiles(files: MobileFiles, keep: number): MobileFiles {
  return files.items.length <= keep ? files : { completeness: "truncated", items: [...last(files.items, keep)] };
}

/** The first `count` Unicode code points of `value`: the contract's limits count those. */
function codePoints(value: string, count: number): string {
  return value.length <= count ? value : Array.from(value).slice(0, count).join("");
}

/**
 * A timestamp as the contract wants it: UTC with exactly three fraction digits, or `undefined`
 * when it is not a time at all.
 */
function utc(value: string | undefined): string | undefined {
  if (value === undefined) return undefined;
  const at = new Date(value);
  return Number.isNaN(at.getTime()) ? undefined : at.toISOString();
}

/** A media type the contract can hold. One it cannot is reported as bytes of no known type. */
export function mobileMediaType(value: string): string {
  return value.length > 0 && value.length <= 255 ? value : "application/octet-stream";
}

/**
 * An artifact's opaque content revision: equal while the bytes are the same. A digest of the
 * identity and the content hash, so the hash itself is not on the wire.
 */
function artifactRevision(artifactId: string, version: number, contentHash: string | undefined): string {
  return createHash("sha256")
    .update(JSON.stringify([artifactId, version, contentHash ?? null]))
    .digest("base64url");
}
