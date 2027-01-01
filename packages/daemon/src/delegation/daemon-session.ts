/**
 * A daemon-backed `AgentSession` (#883): a step whose agent is `type: orrery-daemon` runs as a
 * run of a named workflow on another Orrery daemon, reached over the remote profile's SSH
 * tunnel (`@orrery/protocol/remote-access`, #874), with the credential that daemon issued.
 *
 * - **Only to the enrolled daemon.** The session is opened over a tunnel that trusts only the
 *   host keys sealed at enrollment (`orrery remote enroll`), and refuses before any admission
 *   unless the daemon there names the enrolled workspace and principal; every admission is
 *   bound to them with `expectedScope`.
 * - **One logical delegation, one remote run at a time.** A step's delegation is named by its
 *   first attempt (`TurnContext.delegationId`) and recorded in a durable receipt
 *   (`receipts.ts`) before anything is sent. An engine retry or a restart of this daemon reads
 *   the receipt: it re-sends the same idempotency key while the answer is unknown, follows the
 *   admitted run, and submits replacement work only once the earlier run is verified ended
 *   without success, or verified never admitted.
 * - **Cancel never creates work.** Cancelled while an admission's answer is unknown, the
 *   session fences the key (`admissions.fence`: afterwards no admission under it can admit a
 *   run) or, if a run was already admitted, cancels it and reads it until it is seen ended.
 *   Until one of those is authoritative the receipt stays `cancel-pending`, and each later
 *   session to the remote, and the daemon's own clean-up (`cleanup.ts`), takes it a step further;
 *   nothing in that state submits.
 * - **Progress follows the remote log** by cursor (`runs.events`): remote step milestones and
 *   the remote agents' own updates become this session's updates, and so the parent step's
 *   `agent.update` events.
 * - **Gates are forwarded.** An open input on the remote run (or its children) is asked through
 *   the parent's `askPermission`, and the parent's answer is sent back with `inputs.answer`, again
 *   after a lost connection for as long as the remote still shows the question open (#2606).
 * - **Reattach, not resubmit.** A connection lost mid-run is retried until the turn's deadline;
 *   the session keeps the remote run id and its cursor, so it picks up where it was. A terminal
 *   event, once seen, stays latched until the run's authoritative result has been read.
 * - **Cancellation reaches the remote run** (`runs.cancel`), whether the parent cancelled the
 *   step or its turn timed out.
 * - **Artifacts come back** once the remote run succeeds: each of the step's deliverables is
 *   matched to an artifact of the run's own succeeded steps by name (else kind), checked
 *   against the remote's record of it (size and sha256), and written to the deliverable's path
 *   on the agent's host, where the step collects it like any agent's output. A binary one is read
 *   in pieces first (#2543, incubating `remote-files`; `bring-binary.ts`).
 * - **Gates are answered only on the delegated run** or a descendant the remote's own run
 *   records tie to it, and every remote call is bounded by the turn's signal and deadline.
 * - **Collaboration is bridged** (#376; experimental `peer-collaboration`). A step in a
 *   collaboration group goes only to a remote whose `hello.admitFields` lists `collaboration` and
 *   that serves every `peers.bridge.*` method; its admission names the group (fixed in the receipt
 *   like `origin`), and each poll pumps the delegation bridge both ways over this connection: the
 *   remote run's participants mirrored into this scope under the step's binding, this scope's into
 *   the remote run's, and what waits for a mirror forwarded. Nothing about it is kept in memory
 *   that the journals do not also hold, so a reconnect, or a new session that recovers the step
 *   from its receipt, picks it up again. However the remote run ends (its own end, a cancel, the
 *   turn's time limit), one last pass runs and every mirror closes on both daemons (#2368).
 * - **Refusals are typed.** What a retry cannot fix fails `DELEGATION_REFUSED` with
 *   `details.reason`; a lost connection that outlives the turn is `AGENT_TRANSPORT`; a remote
 *   run that ends without success is `DELEGATED_RUN_FAILED`.
 *
 * `terminated` resolves once every ssh process of the session's tunnel has exited, so the
 * session's slot (#873) comes back only then.
 */
import { createHash, randomUUID } from "node:crypto";
import {
  featureEnabled,
  newId,
  OrreryError,
  RunOriginSchema,
  silentLogger,
  systemClock,
  type AgentSpec,
  type AgentUpdateSummary,
  type Clock,
  type Logger,
  type PeerService,
  type RunCollaboration,
  type SessionConfigOption,
} from "@orrery/core";
import type {
  AgentHost,
  AgentSession,
  OpenSessionOptions,
  PermissionInvocation,
  PromptOptions,
  SessionUpdateEvent,
  TurnContext,
  TurnDeliverable,
  TurnResult,
} from "@orrery/agents";
import {
  AdmissionsFindResultSchema,
  ArtifactsGetResultSchema,
  ArtifactsListResultSchema,
  daemonRelation,
  FILE_METHODS,
  formatProtocolVersion,
  helloOffer,
  HelloResultSchema,
  InputsListResultSchema,
  OperatorDiscoverySchema,
  PEERS_BRIDGE_METHODS,
  RunsAdmitResultSchema,
  RunsEventsResultSchema,
  RunsGetResultSchema,
  type ArtifactView,
  type OpenInputView,
} from "@orrery/protocol";
import { bringBinary } from "./bring-binary.js";
import { RemoteMedia, type RelayedMedia } from "./remote-media.js";
import { RemoteDaemonClient, RemoteFault, RemoteUnreachable, type ConnectionCall } from "./remote-client.js";
import { RemoteFileInvalid, RemoteFileStalled, type RemoteFileLimits } from "./remote-file.js";
import {
  delegationKey,
  ReceiptConflict,
  sameBinding,
  type DelegationBinding,
  type DelegationReceipt,
  type DelegationReceipts,
} from "./receipts.js";
import { StepRuns } from "./step-runs.js";
import {
  boundedPeerBridgeEnd,
  createPeerBridge,
  localPeerBridgeEnd,
  takesCollaboration,
  type PeerBridge,
  type PeerBridgeEnd,
} from "./peer-bridge.js";
import { remotePeerBridgeEnd } from "./peer-bridge-remote.js";

/** ACP shapes, through `@orrery/agents`' own types: this package does not import the SDK. */
type PromptInput = Parameters<AgentSession["prompt"]>[0];
/** The task a delegated turn sends, and whether it holds a value the parent run protects (#363). */
interface DelegatedTask {
  text: string;
  sensitive: boolean;
  /** The original protected values `text` holds (#363): the worker redacts each one. */
  protectedValues: readonly string[];
}
type ContentBlocks = Exclude<PromptInput, string>;
type PermissionRequest = Parameters<NonNullable<OpenSessionOptions["askPermission"]>>[0];
type RawUpdate = SessionUpdateEvent["raw"];

/** The calls a delegation makes. A daemon that does not answer all of them cannot take one. */
export const DELEGATION_METHODS = [
  "hello",
  "operator.discover",
  "runs.admit",
  "admissions.find",
  "admissions.fence",
  "admissions.get",
  "admissions.reconcile",
  "runs.get",
  "runs.events",
  "runs.cancel",
  "inputs.list",
  "inputs.answer",
  "artifacts.list",
  "artifacts.get",
] as const;

/** Why a delegation was refused: `DELEGATION_REFUSED`'s `details.reason`. */
export type DelegationRefusalReason =
  | "profile-invalid"
  | "credential-missing"
  | "not-enrolled"
  | "tunnel"
  | "auth"
  | "protocol"
  | "admission-closed"
  | "workflow"
  | "git-ref"
  | "scope-changed"
  /** A linked daemon could not prove which workspace it serves, so the credential was not sent (#2011). */
  | "workspace-unconfirmed"
  | "enrollment-in-progress";

export function delegationRefusal(
  profile: string,
  reason: DelegationRefusalReason,
  message: string,
  details: Record<string, unknown> = {},
): OrreryError {
  return new OrreryError("DELEGATION_REFUSED", message, { reason, profile, ...details });
}

/**
 * Whether a recoverable-looking admission result is in fact final on the remote (#956): its
 * pinned git ref moved, and no run will ever be created under that key.
 */
function refusedFinally(result: { failure?: unknown }): boolean {
  const failure = result.failure as { code?: unknown } | undefined;
  return failure?.code === "GIT_REF_MOVED";
}

/** What the session needs of the tunnel: streams to the daemon, and its end. */
export interface DelegationTransport {
  connect(): import("node:stream").Duplex;
  /** Whether the transport can never carry a stream again (a permanent tunnel refusal). */
  failed(): DelegationRefusalReason | undefined;
  /** Ends every stream; resolves once every process behind the transport has exited. */
  close(): Promise<void>;
}

export interface OpenDaemonSessionOptions {
  /**
   * Check, before the session is returned, that the remote has the agent's workflow: set for a
   * pool member picked for this open (#1237), so a member without it is refused while another
   * can take the step. Never for a retry bound to its member: that recovers the run it already
   * admitted there, even after the workflow has left the catalog.
   */
  requireWorkflow?: boolean;
  /**
   * Set for a pool member picked for this open (#1237): throws once that member has begun
   * draining. A new reservation then stays `reserved` until this is asked, immediately before
   * its first `runs.admit` is written (for a protected task, after the hello on the connection
   * the admission goes on). If it throws, nothing was ever sent under the reservation: it is
   * released, so no receipt binds the step to the member. Once an admission may have been sent
   * the receipt is kept, and a replay of it is not asked again. Never for a bound retry.
   */
  beforeAdmit?: () => void;
  agent: AgentSpec;
  /** The host the step's deliverables are collected on; artifacts are written there. */
  host: AgentHost;
  cwd: string;
  /** The remote profile's id, for messages and refusal details. */
  profile: string;
  /** A display name for the remote, in progress lines and forwarded questions. */
  remoteName: string;
  transport: DelegationTransport;
  token: string;
  /**
   * What enrollment proved the remote daemon names (its workspace and principal), with the
   * enrollment and delegation configuration they were proven for: the session refuses any
   * other daemon, and acts only on receipts made under this same binding.
   */
  binding: DelegationBinding;
  /** Where this daemon records what it asked the remote to run. */
  receipts: DelegationReceipts;
  askPermission?: (req: PermissionRequest, invocation?: PermissionInvocation) => Promise<string | undefined>;
  logger?: Logger;
  clock?: Clock;
  /** How often the remote run is read while it runs. Default 1 s. */
  pollMs?: number;
  /** Per-call limit for remote calls. Default 30 s. */
  callTimeoutMs?: number;
  /** How long a file being brought over may bring nothing new (#2543). Default 5 min. */
  fileStallMs?: number;
  /** How long one picture's copy may take, and all left after the remote run ended (#2543). Default 60 s each. */
  mediaMs?: { item: number; afterEnd: number };
  /**
   * This daemon's workspace id. With it, each admission states its origin (this workspace,
   * the parent run and the step) to a remote whose `hello.admitFields` lists `origin` (#883).
   */
  originWorkspaceId?: string;
  /**
   * The remote's enrollment, as this session sees it (#883 part 4). New work is not submitted
   * while an enrollment is under way, nor once the record no longer is the one `binding` was
   * made from: either could publish a generation that strands the receipt.
   */
  enrollment?: {
    /** An enrollment of this remote is running now. */
    inProgress(): boolean;
    /** The active record is still the one `binding` names. */
    current(): boolean;
  };
  /** Told the remote's daemon-wide session cap from its `hello` (#884); undefined is none. */
  onCapacity?: (maxAgentSessions: number | undefined) => void;
  /**
   * This daemon's own peer service (#376; experimental `peer-collaboration`): with it, a turn whose
   * step is in a collaboration group (`TurnContext.collaboration`) bridges the delegated run's
   * participants into the step's scope on every poll. Without it such a turn is refused.
   */
  peers?: PeerService;
  /** How long the bridge of an ended run may hold back its turn's end. Default 10 s. */
  bridgeFinishMs?: number;
}

/** The turn in flight: its remote run, and what its forwarded questions are bound to. */
interface Turn {
  runId: string;
  cancelled: boolean;
  /** The cancel sent to the remote run: the run's terminal status once seen, else undefined. */
  cancelling?: Promise<Terminal["status"] | undefined>;
  id: string;
  /** The turn's deadline: every call made for it is bounded by it. */
  deadline: number;
  /** The delegated run and the descendants it was verified to have. */
  owned: Set<string>;
  abort: AbortController;
  /** A forwarded question the parent could not take (it parked or failed): ends the turn. */
  failure?: Error;
  /** What the parent chose for each forwarded question, kept until the remote has taken it (#2606). */
  answers: Map<string, ForwardedAnswer>;
  /** The delegation bridge (#376), for a step in a collaboration group: pumped on every poll. */
  bridge?: PeerBridge;
  /** Brings the run's pictures and recordings over (#2543); absent with `remote-files` off. */
  media?: RemoteMedia;
}

interface ForwardedAnswer {
  /** The question as the parent was asked it, with the live target it named then. */
  input: OpenInputView;
  optionId: string;
  /** A call that carries it is under way. */
  sending: boolean;
}

type Terminal = { status: "succeeded" } | { status: "failed" | "cancelled"; error?: unknown };

const TERMINAL_EVENTS = new Set(["run.completed", "run.failed", "run.cancelled"]);

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(done, ms);
    function done() {
      clearTimeout(timer);
      signal?.removeEventListener("abort", done);
      resolve();
    }
    signal?.addEventListener("abort", done, { once: true });
  });
}

/** The parent directory of an absolute path on either kind of host. */
function parentOf(path: string): string {
  const at = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  return at <= 0 ? path.slice(0, 1) : path.slice(0, at);
}

/** How long a remote that stopped sending is waited for in the middle of a deliverable (#2543). */
const FILE_STALL_MS = 5 * 60_000;
/** How long a cancel is read for before it is left to a later session to confirm. */
const CANCEL_CONFIRM_MS = 30_000;
/** Refusals of `runs.cancel` that say only that the run is busy right now: send it again. */
const CANCEL_AGAIN = new Set(["RUN_LEASED_ELSEWHERE", "RUN_STATE", "STORE_LOCK_TIMEOUT"]);
/** Refusals of `inputs.answer` that decide nothing: the answer is sent again while its question is open. */
const ANSWER_AGAIN = new Set(["RUN_LEASED_ELSEWHERE", "STORE_LOCK_TIMEOUT"]);
/** How long an ended run's bridge may take to drain and close, in all, before that is left to recovery. */
const BRIDGE_FINISH_MS = 10_000;
/** The part of it the last pass may use, so that closing the mirrors always has the rest. */
const BRIDGE_DRAIN_SHARE = 0.6;
const BRIDGE_FINISH_ATTEMPTS = 3;
/** Event pages read per follow round, so a long log cannot hold the loop past its checks. */
const MAX_PAGES_PER_ROUND = 50;
/** How deep a remote input's run may sit below the delegated run. */
const MAX_CHILD_DEPTH = 8;

/** Whether a daemon sends files (#2534): only when its `hello` lists both methods. */
export function sendsFiles(hello: { methods?: readonly string[] | undefined }): boolean {
  return FILE_METHODS.every((m) => hello.methods?.includes(m));
}

/** The workspace and principal every remote mutation for a receipt is scoped to. */
/**
 * Whether a daemon takes `runs.admit` `gitRef`: only when its `hello` lists the field in
 * `admitFields`, never on the strength of a protocol minor.
 */
export function takesGitRef(hello: { admitFields?: readonly string[] | undefined }): boolean {
  return hello.admitFields?.includes("gitRef") ?? false;
}

/**
 * Whether a daemon takes `runs.admit` `origin`: only when its `hello` lists the field in
 * `admitFields`, never on the strength of a protocol minor (another 2.6 need not have it).
 */
/**
 * Whether a daemon takes a protected task (#363): only when its `hello` lists both
 * `sensitiveVars` and `protectedValues` in `admitFields`. A task holding a value the parent run
 * protects goes only to one that does, so the worker keeps the task encrypted and redacts each
 * original value on its own surfaces; it is never sent as an ordinary var. The admission
 * re-confirms this on a fresh `hello` immediately before every send (see `submit`).
 */
export function takesSensitiveVars(hello: { admitFields?: readonly string[] | undefined }): boolean {
  return (hello.admitFields?.includes("sensitiveVars") && hello.admitFields.includes("protectedValues")) ?? false;
}

export function recordsOrigin(hello: { admitFields?: readonly string[] | undefined }): boolean {
  return hello.admitFields?.includes("origin") ?? false;
}

/**
 * Whether a daemon can be bridged to (#376): its `hello` lists `collaboration` in `admitFields`
 * and serves every `peers.bridge.*` method. Never inferred from a protocol minor.
 */
export function takesBridge(hello: {
  admitFields?: readonly string[] | undefined;
  methods?: readonly string[] | undefined;
}): boolean {
  return takesCollaboration(hello) && PEERS_BRIDGE_METHODS.every((m) => hello.methods?.includes(m));
}

function scopeOf(receipt: DelegationReceipt): { workspaceId: string; principalId: string } {
  return { workspaceId: receipt.binding.workspaceId, principalId: receipt.binding.principalId };
}

/** Why a remote artifact's copy does not match its record, or undefined when it does. */
function artifactMismatch(
  listed: ArtifactView,
  got: ArtifactView,
  text: string,
  redacted?: { size: number; contentHash: string },
): string | undefined {
  if (got.id !== listed.id || got.name !== listed.name || got.kind !== listed.kind) return "identity";
  if (got.producedByStepRunId !== listed.producedByStepRunId) return "producing step";
  if (!got.contentHash || got.contentHash !== listed.contentHash) return "no matching digest";
  // A body the worker sent with its run's protected values replaced (#363) is checked against
  // the worker's own checksum of what it sent: that proves the copy arrived intact, not that
  // the worker redacted it completely. The record's own digest names the unredacted original,
  // and the step collects the copy through this run's own redaction like any other output.
  const expected = redacted ?? { size: got.size, contentHash: got.contentHash };
  const bytes = Buffer.from(text, "utf8");
  if (bytes.length !== expected.size) return "size";
  if (createHash("sha256").update(bytes).digest("hex") !== expected.contentHash) return "digest";
  return undefined;
}

/** Whatever carries calls to the remote: the client's pool, or one connection of its. */
interface RemoteCaller {
  call: ConnectionCall;
}

/** What names the enrolled daemon a connection must prove to be. */
type EnrolledPeer = Pick<OpenDaemonSessionOptions, "profile" | "remoteName" | "transport"> & {
  binding: Pick<DelegationBinding, "workspaceId" | "principalId">;
};

function scopeChanged(peer: EnrolledPeer, what: string): OrreryError {
  return delegationRefusal(
    peer.profile,
    "scope-changed",
    `The daemon on ${peer.remoteName} now names a different ${what} than when it was enrolled. Nothing was sent to run. If the change is intended, run \`orrery remote enroll ${peer.profile}\` again.`,
  );
}

/** `hello`: the protocol must match, every delegation method be served, the workspace be the enrolled one. */
async function greet(options: EnrolledPeer, client: RemoteCaller) {
  const hello = HelloResultSchema.parse(
    await client.call("hello", { client: "orrery-daemon/delegation", ...helloOffer() }).catch((e: unknown) => {
      throw classify(options.profile, options.transport, e);
    }),
  );
  if (!daemonRelation(hello.protocol))
    throw delegationRefusal(
      options.profile,
      "protocol",
      `The daemon on ${options.remoteName} speaks protocol ${formatProtocolVersion(hello.protocol)}, which this daemon cannot delegate to. Update Orrery on one of them so both speak the same major version.`,
      { remoteProtocol: formatProtocolVersion(hello.protocol) },
    );
  const missing = DELEGATION_METHODS.filter((m) => !hello.methods?.includes(m));
  if (missing.length)
    throw delegationRefusal(
      options.profile,
      "admission-closed",
      `The daemon on ${options.remoteName} does not take delegated runs (it does not answer ${missing.join(", ")}). It may be read-only, not in token mode, or an older Orrery.`,
      { missing },
    );
  if (hello.identity && hello.identity.workspaceId !== options.binding.workspaceId)
    throw scopeChanged(options, "workspace");
  return hello;
}

/** `operator.discover`: the workspace and the credential's principal must be the enrolled ones. */
async function discover(options: EnrolledPeer, client: RemoteCaller) {
  const discovery = OperatorDiscoverySchema.parse(
    await client.call("operator.discover", {}).catch((e: unknown) => {
      throw classify(options.profile, options.transport, e);
    }),
  );
  if (discovery.target.workspaceId !== options.binding.workspaceId) throw scopeChanged(options, "workspace");
  if (discovery.principalId !== options.binding.principalId) throw scopeChanged(options, "principal");
  return discovery;
}

/**
 * A remote agent's update as the parent run logs it, without the media the remote run kept (#2536):
 * those bytes are in the remote's store under the remote run's id. `RemoteMedia` brings them over.
 */
export function relayedUpdate(update: AgentUpdateSummary): AgentUpdateSummary {
  const { media: _media, mediaOmitted: _omitted, ...rest } = update;
  return rest;
}

/**
 * Open a session on a remote daemon: `hello` (the protocol must match, every delegation
 * method must be served, and the workspace must be the enrolled one), then `operator.discover`
 * (the credential's principal and the remote workspace must be the enrolled ones). Then any
 * cancelled admission to this remote whose fate is still unknown is looked up again.
 */
export async function openDaemonSession(options: OpenDaemonSessionOptions): Promise<AgentSession> {
  const clock = options.clock ?? systemClock;
  const logger = options.logger ?? silentLogger;
  const client = new RemoteDaemonClient({
    connect: () => options.transport.connect(),
    token: options.token,
    ...(options.callTimeoutMs ? { timeoutMs: options.callTimeoutMs } : {}),
  });
  const refuse = (reason: DelegationRefusalReason, message: string, details?: Record<string, unknown>) =>
    delegationRefusal(options.profile, reason, message, details);
  const fault = (error: unknown): OrreryError => classify(options.profile, options.transport, error);
  try {
    const hello = await greet(options, client);
    // A named ref is never dropped: a daemon that cannot take one would run the wrong code.
    if (options.agent.gitRef !== undefined && !takesGitRef(hello))
      throw refuse(
        "protocol",
        `The daemon on ${options.remoteName} speaks protocol ${formatProtocolVersion(hello.protocol)}, and does not take the git ref this agent names (its hello does not list \`gitRef\` in admitFields). Update Orrery there, or remove gitRef.`,
        { remoteProtocol: formatProtocolVersion(hello.protocol) },
      );
    const discovery = await discover(options, client);
    // Only the enrolled daemon, proven above, may set the cap its sessions are counted against.
    options.onCapacity?.(hello.sessionSlots?.maxAgentSessions);
    if (!discovery.operations.includes("runs.admit"))
      throw refuse(
        "auth",
        `The credential for ${options.remoteName} may not start runs there. Issue one with the client preset.`,
        { principal: discovery.principalId },
      );
    // A pool member (#1237) is asked for the agent's workflow now, while the step can still go
    // to another member; a profile: remote is refused at admission as ever. A credential that
    // may not read workflows there leaves it to admission.
    if (options.requireWorkflow && options.agent.workflow && discovery.operations.includes("workflows.get"))
      await client.call("workflows.get", { id: options.agent.workflow }).catch((e: unknown) => {
        throw fault(e);
      });
    const session = new DaemonSession(
      options,
      client,
      clock,
      logger,
      { principalId: discovery.principalId, workspaceId: discovery.target.workspaceId },
      recordsOrigin(hello),
      takesSensitiveVars(hello),
      takesBridge(hello),
      sendsFiles(hello),
    );
    await session.sweep();
    return session;
  } catch (error) {
    client.close();
    await options.transport.close().catch(() => undefined);
    throw error instanceof OrreryError ? error : fault(error);
  }
}

/**
 * Settle delegations whose parent has moved on (#2606). Everything travels on one connection, on
 * which the daemon first proves to be the enrolled one, as for a session: a cancel names only a run
 * id, so it must never reach a daemon that did not. Once that connection is lost nothing more is
 * sent or concluded, and what is left waits for another look, which proves the daemon anew. Each run
 * is cancelled and seen ended, or its key fenced, and its receipt settled. Returns how many are
 * still not settled. Throws when the remote cannot be reached or refuses. Closes the transport.
 */
export async function settleLeftDelegations(
  options: EnrolledPeer &
    Omit<SettleOptions, "ended"> & {
      token: string;
      logger?: Logger | undefined;
      clock?: Clock | undefined;
      /** Gives up what is under way (a daemon stopping): the receipts stay as they are. */
      stop?: AbortSignal;
    },
  left: readonly DelegationReceipt[],
): Promise<number> {
  const logger = options.logger ?? silentLogger;
  const { stop } = options;
  const client = new RemoteDaemonClient({
    connect: () => options.transport.connect(),
    token: options.token,
    ...(options.callTimeoutMs ? { timeoutMs: options.callTimeoutMs } : {}),
  });
  try {
    return await client.onOneConnection(async (send) => {
      const lost = new AbortController();
      const call: ConnectionCall = async (method, params, within = {}) => {
        if (lost.signal.aborted || stop?.aborted)
          throw new RemoteUnreachable(method, new Error("the connection ended"));
        try {
          // A remote that does not answer never holds up a daemon that is stopping.
          return await send(method, params, { ...within, signal: stop });
        } catch (error) {
          if (error instanceof RemoteUnreachable) lost.abort();
          throw error;
        }
      };
      await greet(options, { call });
      await discover(options, { call });
      const ended = stop ? AbortSignal.any([lost.signal, stop]) : lost.signal;
      const settler = new DelegationSettler({ ...options, ended }, { call }, options.clock ?? systemClock, logger);
      let open = left.length;
      for (const receipt of left) {
        if (ended.aborted) break;
        try {
          if (await settler.settleLeft(receipt)) open--;
        } catch (error) {
          // Another session moved the receipt on: what it left is looked at again.
          if (!(error instanceof ReceiptConflict))
            logger.warn("a delegation left on a remote could not be settled", {
              profile: options.profile,
              error: String(error),
            });
        }
      }
      return open;
    });
  } finally {
    client.close();
    await options.transport.close().catch(() => undefined);
  }
}

/** Map a failed call to the typed failure a step records. */
/**
 * The remote refused only because one of its stores was held by other work past its short lock
 * budget, as concurrent admissions from several parents do on a busy machine. Nothing was
 * decided: the same idempotent call may be sent again.
 */
function remoteBusy(error: RemoteFault): boolean {
  return error.code === "STORE_LOCK_TIMEOUT";
}

function classify(profile: string, transport: DelegationTransport, error: unknown): OrreryError {
  if (error instanceof OrreryError) return error;
  if (error instanceof RemoteFault) {
    if (["AUTH_REQUIRED", "AUTH_INVALID", "AUTH_FORBIDDEN"].includes(error.code))
      return delegationRefusal(
        profile,
        "auth",
        `The remote daemon refused this daemon's credential (${error.code}). Issue a new one there and replace the credential file.`,
        { remoteCode: error.code },
      );
    if (error.code === "PROTOCOL_VERSION")
      return delegationRefusal(profile, "protocol", `The remote daemon refused the protocol: ${error.message}`, {
        remoteCode: error.code,
      });
    if (error.code === "NOT_SUPPORTED" && error.details && typeof error.details.gitRef === "string")
      return delegationRefusal(
        profile,
        "git-ref",
        `The remote daemon cannot work from that git ref: ${error.message}`,
        {
          remoteCode: error.code,
          gitRef: error.details.gitRef,
        },
      );
    if (
      error.code === "WORKFLOW_NOT_FOUND" ||
      error.code === "WORKFLOW_INPUT_INVALID" ||
      error.code === "WORKFLOW_INVALID"
    )
      return delegationRefusal(profile, "workflow", `The remote daemon refused the workflow: ${error.message}`, {
        remoteCode: error.code,
      });
    return new OrreryError("AGENT_PROTOCOL", `The remote daemon refused ${error.method}: ${error.message}`, {
      profile,
      remoteCode: error.code,
    });
  }
  const permanent = transport.failed();
  if (permanent)
    return delegationRefusal(profile, permanent, "The SSH connection to the remote daemon cannot be used.");
  const method = error instanceof RemoteUnreachable ? error.method : "call";
  return new OrreryError("AGENT_TRANSPORT", `No answer from the remote daemon (${method}).`, { profile });
}

/** What settling a delegation's receipt with its remote needs: no agent, step or parent session. */
interface SettleOptions {
  profile: string;
  transport: DelegationTransport;
  receipts: DelegationReceipts;
  pollMs?: number;
  callTimeoutMs?: number;
  /** Aborts once nothing more can be sent: a cancel is then no longer waited for. */
  ended?: AbortSignal;
}

/**
 * Settling what a delegation left on its remote: fence a key, or cancel a run and see it ended.
 * A session does it for its own turn; `settleLeftDelegations` does it for a parent that has ended.
 */
class DelegationSettler<O extends SettleOptions = SettleOptions> {
  protected readonly pollMs: number;

  constructor(
    protected readonly options: O,
    private readonly remote: RemoteCaller,
    protected readonly clock: Clock,
    protected readonly logger: Logger,
  ) {
    this.pollMs = options.pollMs ?? 1_000;
  }

  /**
   * Settle a receipt whose parent has moved on: true once it is settled. Its intent to cancel is
   * durable before anything is sent, so nothing can follow or submit under it any more.
   */
  async settleLeft(receipt: DelegationReceipt): Promise<boolean> {
    if (receipt.state === "settled") return true;
    if (receipt.state === "reserved") {
      this.options.receipts.unreserve(receipt);
      return true;
    }
    const pending = receipt.state === "cancel-pending" ? receipt : this.store({ ...receipt, state: "cancel-pending" });
    return this.settleCancel(pending, this.clock.now() + 10_000, this.options.ended);
  }

  /**
   * Replace this delegation's receipt (durable before it returns), if it is still the revision
   * it was read at; `ReceiptConflict` otherwise. A receipt without a revision must be new.
   */
  protected store(
    receipt: Omit<DelegationReceipt, "version" | "updatedAt" | "revision" | "instance"> & {
      revision?: number;
      instance?: string | undefined;
    },
  ): DelegationReceipt {
    const { version: _v, updatedAt: _u, ...rest } = receipt as DelegationReceipt;
    return this.options.receipts.write(rest);
  }

  /**
   * One step towards settling a `cancel-pending` receipt; true once it is `settled`. Without a
   * run, the key is fenced (`admissions.fence`): then no admission under it can ever make one,
   * or the run it already made is named. With a run, the run is cancelled and read until it is
   * seen ended. Anything less leaves the receipt as it is. `whenEnded` runs once the run is seen
   * ended, before its receipt says so: a delegated step that runs again finishes the bridge there.
   */
  protected async settleCancel(
    receipt: DelegationReceipt,
    deadline: number,
    signal?: AbortSignal,
    whenEnded?: (receipt: DelegationReceipt) => Promise<void>,
  ): Promise<boolean> {
    let runId = receipt.remoteRunId;
    if (runId === undefined) {
      const fenced = await this.fence(receipt, deadline, signal);
      if (fenced === "pending") return false;
      if (fenced === "fenced") {
        this.store({ ...receipt, state: "settled", outcome: "never-admitted" });
        return true;
      }
      runId = fenced.runId;
      receipt = this.store({ ...receipt, remoteRunId: runId });
    }
    const status = await this.cancelAndConfirm(runId, "cancelled by the delegating run");
    if (!status) return false;
    await whenEnded?.(receipt);
    this.store({ ...receipt, state: "settled", outcome: status });
    return true;
  }

  /**
   * Claim the receipt's key so no admission under it can admit a run, in the receipt's own
   * workspace and principal and for its own workflow: `fenced`, the run an admission under it
   * is seen to have made, or `pending` (an admission still being prepared, a recoverable one
   * whose reserved run does not exist, or no answer). Nothing here can admit a run.
   */
  private async fence(
    receipt: DelegationReceipt,
    deadline: number,
    signal?: AbortSignal,
  ): Promise<{ runId: string } | "fenced" | "pending"> {
    let answer: unknown;
    try {
      answer = await this.remote.call(
        "admissions.fence",
        {
          idempotencyKey: receipt.key,
          workflowId: receipt.binding.workflowId,
          expectedScope: scopeOf(receipt),
        },
        this.bounded(deadline, signal),
      );
    } catch (error) {
      // A remote whose admission catalog is busy (`STORE_LOCK_TIMEOUT`) has not answered yet.
      if (error instanceof RemoteFault && remoteBusy(error)) return "pending";
      if (error instanceof RemoteFault || this.options.transport.failed())
        throw classify(this.options.profile, this.options.transport, error);
      return "pending";
    }
    const found = AdmissionsFindResultSchema.parse(answer);
    if (found.state !== "resolved") return "pending";
    // The retained result, without the wire receipt's operation id.
    const result = (found.result ?? {}) as { state?: unknown; runId?: unknown; failure?: unknown };
    if (result.state === "fenced") return "fenced";
    // A final refusal (#956): the remote will never create the reserved run under this key.
    if (result.state === "recoverable-failure" && refusedFinally(result)) return "fenced";
    if (result.state === "recoverable-failure") {
      // Never reconcile here: reconciling can admit the reserved run. Only a run that already
      // exists under the reserved id is a cancel target; otherwise the outcome stays unknown
      // and the receipt stays cancel-pending until a later look finds the run or none.
      if (typeof result.runId !== "string") return "pending";
      try {
        const state = RunsGetResultSchema.parse(
          await this.remote.call("runs.get", { runId: result.runId }, this.bounded(deadline, signal)),
        );
        return state.run.id === result.runId ? { runId: result.runId } : "pending";
      } catch (error) {
        if (!(error instanceof RemoteFault) && this.options.transport.failed())
          throw classify(this.options.profile, this.options.transport, error);
        return "pending";
      }
    }
    if (result.state === "accepted" && typeof result.runId === "string") return { runId: result.runId };
    return "pending";
  }

  /**
   * Cancel a remote run and read it until it is seen ended: its terminal status, or undefined
   * when that could not be seen (the cancel is then not taken as done).
   */
  protected async cancelAndConfirm(runId: string, reason: string): Promise<Terminal["status"] | undefined> {
    const until = this.clock.now() + CANCEL_CONFIRM_MS;
    /** What is left of the bound for one call or wait, capped at `cap`; 0 once it is spent. */
    const left = (cap: number) => Math.max(0, Math.min(cap, until - this.clock.now()));
    // Sent until the remote takes it or refuses it for good, between reads, within the bound:
    // nothing is sent, read or waited for once it is spent, and each call gets only what is left.
    let cancelled = false;
    while (left(1) > 0 && !this.options.ended?.aborted) {
      if (!cancelled) cancelled = await this.sendCancel(runId, reason, left(10_000));
      if (left(1) === 0) break;
      try {
        const status = RunsGetResultSchema.parse(
          await this.remote.call("runs.get", { runId }, { timeoutMs: left(10_000) }),
        ).run.status;
        if (status === "succeeded" || status === "failed" || status === "cancelled") return status;
      } catch {
        // Read again while the bound lasts.
      }
      if (left(1) === 0) break;
      await sleep(left(this.pollMs), this.options.ended);
    }
    this.logger.warn("could not confirm the remote run's cancellation", { profile: this.options.profile, runId });
    return undefined;
  }

  /**
   * One `runs.cancel`: true once it needs no resending. A refusal that says the run is only busy
   * now is sent again: its lease held by the remote's own interpreter while it starts the run
   * (`RUN_LEASED_ELSEWHERE`, as when the cancel lands just after the admission), its log being
   * written (`RUN_STATE`) or a store briefly locked (`STORE_LOCK_TIMEOUT`). Any other refusal (a
   * run that already ended, say) is final, and what the run's state says decides.
   */
  private async sendCancel(runId: string, reason: string, timeoutMs: number): Promise<boolean> {
    try {
      await this.remote.call("runs.cancel", { runId, reason }, { timeoutMs });
      return true;
    } catch (error) {
      return error instanceof RemoteFault && !CANCEL_AGAIN.has(error.code);
    }
  }

  /** A call's limits: the turn's signal, and no longer than the turn has left (or `cap`). */
  protected bounded(
    deadline: number,
    signal: AbortSignal | undefined,
    cap = this.options.callTimeoutMs ?? 30_000,
  ): { timeoutMs: number; signal: AbortSignal | undefined } {
    return { timeoutMs: Math.max(1_000, Math.min(cap, deadline - this.clock.now())), signal };
  }
}

class DaemonSession extends DelegationSettler<OpenDaemonSessionOptions> implements AgentSession {
  readonly id: string;
  readonly agentId: string;
  readonly hostId: string;
  readonly cwd: string;
  readonly acpSessionId: string;
  readonly closed: Promise<void>;
  readonly terminated: Promise<void>;
  readonly configOptions: readonly SessionConfigOption[] = [];
  private readonly listeners = new Set<(e: SessionUpdateEvent) => void>();
  private closing: Promise<void> | undefined;
  private resolveClosed!: () => void;
  private resolveTerminated!: () => void;
  private rejectTerminated!: (error: unknown) => void;
  /** The remote run of the turn in flight, for `cancel()`. */
  private current: Turn | undefined;
  /** Aborted once the session is closed: a file being brought over ends with it (#2543). */
  private readonly ending = new AbortController();

  constructor(
    options: OpenDaemonSessionOptions,
    private readonly client: RemoteDaemonClient,
    clock: Clock,
    logger: Logger,
    private readonly scope: { principalId: string; workspaceId: string },
    /** The remote's `hello.admitFields` lists `origin`. */
    private readonly takesOrigin = false,
    /** The remote's `hello.admitFields` lists `sensitiveVars` and `protectedValues` (#363). */
    private readonly takesSensitive = false,
    /** The remote lists `collaboration` in `hello.admitFields` and serves every bridge method (#376). */
    private readonly bridges = false,
    /** The remote lists both `files.*` methods in `hello.methods` (#2534). */
    private readonly sendsFiles = false,
  ) {
    super(options, { call: (...call) => client.call(...call) }, clock, logger);
    this.id = newId("sess", clock.now());
    this.agentId = options.agent.id;
    this.hostId = options.host.spec.id;
    this.cwd = options.cwd;
    this.acpSessionId = `orrery-daemon:${options.profile}:${this.id}`;
    this.closed = new Promise((resolve) => (this.resolveClosed = resolve));
    this.terminated = new Promise((resolve, reject) => {
      this.resolveTerminated = resolve;
      this.rejectTerminated = reject;
    });
    // Nobody may ever await it (an aborted open); its outcome is still observed by close().
    void this.terminated.catch(() => undefined);
  }

  onUpdate(listener: (e: SessionUpdateEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  setConfigOption(): Promise<SessionConfigOption[]> {
    return Promise.reject(
      new OrreryError(
        "NOT_SUPPORTED",
        "a delegated agent has no session options; the remote workflow chooses its agents",
      ),
    );
  }

  async cancel(): Promise<void> {
    const current = this.current;
    if (!current || current.cancelled) return;
    current.cancelled = true;
    await this.cancelRun(current, "cancelled by the delegating run");
  }

  /**
   * Cancel the turn's run, once. From here on the turn answers nothing (#2606): an answer resumes the
   * remote run, so its questions are withdrawn, and an answer still on its way is given up, before
   * the remote is asked to cancel. What the remote already took cannot be recalled.
   */
  private cancelRun(turn: Turn, reason: string): Promise<Terminal["status"] | undefined> {
    turn.abort.abort();
    return (turn.cancelling ??= this.cancelAndConfirm(turn.runId, reason));
  }

  /** Whether the turn may still ask and answer the remote's questions. */
  private mayAnswer(turn: Turn): boolean {
    return !turn.cancelled && !turn.abort.signal.aborted && this.clock.now() <= turn.deadline;
  }

  close(): Promise<void> {
    return (this.closing ??= (async () => {
      this.ending.abort();
      this.client.close();
      try {
        await this.options.transport.close();
        this.resolveTerminated();
      } catch (error) {
        this.rejectTerminated(error);
      }
      this.resolveClosed();
    })());
  }

  async prompt(input: PromptInput, options: PromptOptions = {}): Promise<TurnResult> {
    const started = this.clock.now();
    const turn = options.turn;
    if (!turn)
      throw new OrreryError("NOT_SUPPORTED", "a delegated agent runs workflow steps only", {
        profile: this.options.profile,
      });
    const deadline = started + (options.timeoutMs ?? this.options.agent.turnTimeoutMs);
    if (turn.followUp > 0) {
      // The remote run already ended and delivered what it had; asking again would start a
      // second remote run for the same step. What is still missing stays missing.
      this.note(`The remote run for this step already finished; ${this.options.remoteName} is not asked again.`);
      return { stopReason: "end_turn", durationMs: 0 };
    }
    const task: DelegatedTask = {
      text: turn.task || (typeof input === "string" ? input : textOf(input)),
      sensitive: turn.sensitive === true,
      protectedValues: turn.protectedValues ?? [],
    };
    // Refused before any receipt is written: nothing is reserved, so nothing can be sent later.
    if (task.sensitive && !this.takesSensitive)
      throw delegationRefusal(
        this.options.profile,
        "protocol",
        `This step's task holds a value the run keeps protected, and the daemon on ${this.options.remoteName} cannot take it as a protected input (its hello does not list \`sensitiveVars\` and \`protectedValues\` in admitFields). Nothing was sent; update Orrery there.`,
      );
    // A step in a collaboration group goes only where it can be bridged; refused before any
    // receipt is written, so nothing is reserved and nothing can be sent later.
    if (turn.collaboration && !this.options.peers)
      throw new OrreryError(
        "PEER_UNSUPPORTED",
        `step ${turn.nodeId} is in a collaboration group, and this daemon has no peer service to bridge its delegated run into`,
        { profile: this.options.profile, nodeId: turn.nodeId },
      );
    if (turn.collaboration && (!this.bridges || !this.options.originWorkspaceId))
      throw delegationRefusal(
        this.options.profile,
        "protocol",
        `This step is in a collaboration group, and the daemon on ${this.options.remoteName} cannot bridge it (its hello does not list \`collaboration\` in admitFields with every peers.bridge method). Nothing was sent; update Orrery there, or turn peer-collaboration on there.`,
      );
    const signal = options.signal;
    let receipt = await this.resolve(turn, task, deadline, signal);
    const runId = receipt.remoteRunId!;
    this.recordStepRun(turn, runId);
    if (receipt.state === "settled") {
      // This delegation's run already succeeded (an earlier attempt, or this daemon before a
      // restart, did not get to record the step): its artifacts are brought back again.
      this.note(
        `The remote run ${runId} on ${this.options.remoteName} already succeeded; bringing its artifacts back.`,
      );
      await this.deliver(runId, turn.deliverables, deadline, signal);
      return { stopReason: "end_turn", durationMs: this.clock.now() - started };
    }
    const current: Turn = {
      runId,
      cancelled: false,
      id: randomUUID(),
      abort: new AbortController(),
      deadline,
      owned: new Set([runId]),
      ...(featureEnabled("remote-files") ? { media: this.mediaOf(runId, signal) } : {}),
      answers: new Map(),
      ...(receipt.collaboration && turn.collaboration
        ? {
            bridge: this.bridgeFor(turn, runId, () => this.bounded(deadline, signal)),
          }
        : {}),
    };
    this.current = current;
    // The parent's cancel withdraws its questions at once, not at the next poll.
    const withdraw = () => current.abort.abort();
    if (signal?.aborted) withdraw();
    else signal?.addEventListener("abort", withdraw, { once: true });
    this.note(`Delegated to ${this.options.remoteName} as run ${runId}.`);
    /** Record a transition; one another session already made a newer decision on loses. */
    const record = (next: DelegationReceipt) => {
      try {
        receipt = this.store(next);
      } catch (error) {
        if (!(error instanceof ReceiptConflict)) throw error;
        this.logger.warn("delegation receipt changed by another session", { profile: this.options.profile, runId });
      }
    };
    const settle = (outcome: NonNullable<DelegationReceipt["outcome"]>) =>
      record({ ...receipt, state: "settled", outcome });
    /** After a cancel: settled once the run is seen ended, else the intent is kept for later. */
    const afterCancel = async (status: Terminal["status"] | undefined) => {
      if (receipt.state !== "admitted") return;
      if (status) {
        await this.finishBridge(turn, receipt);
        settle(status);
      } else record({ ...receipt, state: "cancel-pending" });
    };
    try {
      const outcome = await this.follow(runId, deadline, signal, current);
      if (outcome === "cancelled") {
        await afterCancel(await current.cancelling);
        return { stopReason: "cancelled", durationMs: this.clock.now() - started };
      }
      if (outcome === "timeout") {
        await afterCancel(await this.cancelRun(current, "the delegating step timed out"));
        throw new OrreryError("STEP_TIMEOUT", `the remote run ${runId} did not finish within the turn timeout`, {
          profile: this.options.profile,
          remoteRunId: runId,
        });
      }
      await this.finishBridge(turn, receipt);
      settle(outcome.status);
      current.media?.ended();
      if (outcome.status !== "succeeded")
        throw new OrreryError(
          "DELEGATED_RUN_FAILED",
          `the remote run ${runId} on ${this.options.remoteName} ${outcome.status}`,
          {
            profile: this.options.profile,
            remoteRunId: runId,
            outcome: outcome.status,
            ...(outcome.error !== undefined ? { remoteError: outcome.error } : {}),
          },
        );
      await this.deliver(runId, turn.deliverables, deadline, signal);
      return { stopReason: "end_turn", durationMs: this.clock.now() - started };
    } catch (error) {
      // A turn that ended on its own cancel (a forwarded question the parent could not take).
      if (current.cancelling) await afterCancel(await current.cancelling);
      throw error;
    } finally {
      current.media?.ended();
      // Questions still being asked belong to this turn only.
      signal?.removeEventListener("abort", withdraw);
      current.abort.abort();
      if (this.current === current) this.current = undefined;
    }
  }

  /** Which run this attempt follows, for reading its files later (#2543). The step goes on without it. */
  private recordStepRun({ runId: parentRunId, stepRunId }: TurnContext, remoteRunId: string): void {
    if (!featureEnabled("remote-files")) return;
    const { profile, receipts } = this.options;
    try {
      new StepRuns(receipts.dir).record({ parentRunId, stepRunId, profile, remoteRunId, ...this.scope });
    } catch (error) {
      this.logger.warn("the remote run of a delegated step was not recorded", {
        profile,
        stepRunId,
        error: String(error),
      });
    }
  }

  // ------------------------------------------------------------------ receipts

  /**
   * The remote run this turn follows: an `admitted` receipt, or a `settled` one whose run
   * succeeded. Reads the delegation's receipt and submits only what it proves safe to submit
   * (see `receipts.ts`): never while an earlier admission's fate is unknown, and never to
   * settle a cancellation.
   */
  private async resolve(
    turn: TurnContext,
    task: DelegatedTask,
    deadline: number,
    signal: AbortSignal | undefined,
  ): Promise<DelegationReceipt> {
    const { runId: parentRunId, delegationId } = turn;
    const wait = async (what: string) => {
      if (this.clock.now() > deadline)
        throw new OrreryError("STEP_TIMEOUT", `${what} did not settle within the turn timeout`, {
          profile: this.options.profile,
        });
      await sleep(this.pollMs, signal);
    };
    for (;;) {
      if (signal?.aborted) throw new OrreryError("CANCELLED", "cancelled before the remote run was admitted");
      const receipt = this.options.receipts.read(parentRunId, delegationId);
      // A reservation made under another binding was never sent under: back it out, then decide.
      if (
        receipt?.state === "reserved" &&
        (receipt.profile !== this.options.profile || !sameBinding(receipt.binding, this.options.binding))
      ) {
        try {
          this.options.receipts.unreserve(receipt);
        } catch (error) {
          if (!(error instanceof ReceiptConflict)) throw error;
        }
        continue;
      }
      if (receipt && (receipt.profile !== this.options.profile || !sameBinding(receipt.binding, this.options.binding)))
        throw delegationRefusal(
          this.options.profile,
          "scope-changed",
          `This step was delegated under remote ${receipt.profile} as it was enrolled and configured then, and that has changed since (the remote, its enrollment, or the agent's workflow). Nothing was sent; cancel the run and start it again to delegate under the new one.`,
          { delegatedTo: receipt.profile },
        );
      try {
        const settledReceipt = await this.step(receipt, turn, task, deadline, signal, wait);
        if (settledReceipt) return settledReceipt;
      } catch (error) {
        // Another session moved the receipt on: read it again and decide anew.
        if (!(error instanceof ReceiptConflict)) throw error;
      }
    }
  }

  /**
   * The origin a new generation states (#883): this daemon's workspace, the parent run and the
   * step's first attempt, which stays the same across retries of the step. Only for a remote
   * that takes it; a 2.5 daemon refuses the unknown field.
   */
  private originOf(turn: TurnContext): Pick<DelegationReceipt, "origin"> {
    if (!this.takesOrigin || !this.options.originWorkspaceId) return {};
    // Canonical ids only, as the remote checks them; an origin that is not one is left out.
    const origin = RunOriginSchema.safeParse({
      workspaceId: this.options.originWorkspaceId,
      runId: turn.runId,
      stepRunId: turn.delegationId,
    });
    return origin.success ? { origin: origin.data } : {};
  }

  /**
   * The collaboration a new generation's admission names (#376): the step's group, this daemon's
   * workspace (the origin of every mirror it registers there) and the step's scope. Only for a
   * step in a group; `prompt` has already refused a remote that cannot take it.
   */
  private collaborationOf(turn: TurnContext): Pick<DelegationReceipt, "collaboration"> {
    const c = turn.collaboration;
    if (!c || !this.options.originWorkspaceId) return {};
    const collaboration: RunCollaboration = {
      group: c.group,
      workspaceId: this.options.originWorkspaceId,
      scopeId: c.scope.scopeId,
    };
    return { collaboration };
  }

  /** One decision on a delegation's receipt: the receipt to follow, or undefined to read again. */
  private async step(
    receipt: DelegationReceipt | undefined,
    turn: TurnContext,
    task: DelegatedTask,
    deadline: number,
    signal: AbortSignal | undefined,
    wait: (what: string) => Promise<void>,
  ): Promise<DelegationReceipt | undefined> {
    const { runId: parentRunId, delegationId } = turn;
    if (!receipt) {
      // Reserved first: not submittable by anyone until it passes the enrollment gate.
      const fresh = this.store({
        profile: this.options.profile,
        binding: this.options.binding,
        parentRunId,
        delegationId,
        generation: 0,
        key: delegationKey(parentRunId, delegationId, 0),
        state: "reserved",
        ...this.originOf(turn),
        ...this.collaborationOf(turn),
      });
      return this.promote(fresh, task, deadline, signal, wait);
    }
    switch (receipt.state) {
      case "reserved":
        // Another session's reservation, or one a crash left: nothing was sent under it.
        return this.promote(receipt, task, deadline, signal, wait);
      case "admitted": {
        // Reattach only to a run that may still go on; one that ended is settled first.
        const ended = await this.call("runs.get", { runId: receipt.remoteRunId! }, deadline, signal).then(
          (answer) => RunsGetResultSchema.parse(answer).run.status,
        );
        if (ended !== "succeeded" && ended !== "failed" && ended !== "cancelled") return receipt;
        // It ended while no session followed it: its last messages and its mirrors are still open.
        await this.finishBridge(turn, receipt);
        this.store({ ...receipt, state: "settled", outcome: ended });
        return undefined;
      }
      case "submitting":
        // The answer was never learned. The same key replays the admission if it was made.
        return this.submit(receipt, task, deadline, signal);
      case "cancel-pending": {
        // A cancellation still being settled. Nothing here submits: the key is fenced or its
        // run is cancelled, and only once that is authoritative may a new generation start.
        const finish = (ended: DelegationReceipt) => this.finishBridge(turn, ended);
        if (!(await this.settleCancel(receipt, deadline, signal, finish))) await wait("an earlier cancellation");
        return undefined;
      }
      case "settled": {
        if (receipt.outcome === "succeeded" && receipt.remoteRunId) return receipt;
        // The earlier run is verified ended without success, or verified never admitted.
        const generation = receipt.generation + 1;
        const next = this.store({
          revision: receipt.revision,
          instance: receipt.instance,
          profile: this.options.profile,
          binding: this.options.binding,
          parentRunId,
          delegationId,
          generation,
          key: delegationKey(parentRunId, delegationId, generation),
          state: "reserved",
          previous: {
            generation: receipt.generation,
            key: receipt.key,
            outcome: receipt.outcome!,
            ...(receipt.remoteRunId ? { remoteRunId: receipt.remoteRunId } : {}),
            ...(receipt.origin ? { origin: receipt.origin } : {}),
            ...(receipt.collaboration ? { collaboration: receipt.collaboration } : {}),
          },
          ...this.originOf(turn),
          ...this.collaborationOf(turn),
        });
        return this.promote(next, task, deadline, signal, wait);
      }
    }
  }

  /**
   * After a new generation's receipt is durable and before anything is sent under it: proceed
   * only while no enrollment of the remote is running and the record is still the one this
   * session is bound to. An enrollment checks for unsettled receipts after taking its lock, and
   * this checks its lock after writing the receipt, so one of the two always sees the other.
   * Otherwise the receipt is backed out (nothing was sent under it), the enrollment is waited
   * out, and the turn goes on only if the record did not change.
   */
  private async enrollmentGate(stored: DelegationReceipt, wait: (what: string) => Promise<void>): Promise<boolean> {
    const gate = this.options.enrollment;
    if (!gate || (!gate.inProgress() && gate.current())) return true;
    this.options.receipts.unreserve(stored);
    while (gate.inProgress()) await wait(`the enrollment of remote ${this.options.remoteName}`);
    if (!gate.current())
      throw delegationRefusal(
        this.options.profile,
        "scope-changed",
        `Remote ${this.options.remoteName} was enrolled again while this step was starting. Nothing was sent; retry the step to delegate under the new enrollment.`,
      );
    return false;
  }

  /**
   * A `reserved` receipt becomes `submitting` (and is submitted) only through the enrollment
   * gate, and only by the one session whose compare-and-swap promotes that exact revision;
   * every other session reads it again. Backed out instead when the gate is closed.
   */
  private async promote(
    reserved: DelegationReceipt,
    task: DelegatedTask,
    deadline: number,
    signal: AbortSignal | undefined,
    wait: (what: string) => Promise<void>,
  ): Promise<DelegationReceipt | undefined> {
    if (!(await this.enrollmentGate(reserved, wait))) return undefined;
    // A fresh pool pick (#1237) stays reserved until `beforeAdmit` has passed, immediately
    // before the first send (after a protected task's hello): see `submit`.
    if (this.options.beforeAdmit) return this.submit(reserved, task, deadline, signal, this.options.beforeAdmit);
    const { previous: _p, version: _v, updatedAt: _u, ...rest } = reserved;
    const submitting = this.store({ ...rest, state: "submitting" });
    return this.submit(submitting, task, deadline, signal);
  }

  /**
   * Settle what earlier sessions left cancel-pending for this remote, one step each. Best
   * effort; never fails the open.
   */
  async sweep(): Promise<void> {
    let pending: DelegationReceipt[];
    try {
      pending = this.options.receipts.cancelPending(this.options.binding);
    } catch {
      return;
    }
    for (const receipt of pending) {
      try {
        await this.settleCancel(receipt, this.clock.now() + 10_000);
      } catch (error) {
        this.logger.warn("delegation sweep could not settle a cancelled admission", {
          profile: this.options.profile,
          error: String(error),
        });
      }
    }
  }

  // ------------------------------------------------------------------ admission

  /**
   * Send a protected task (#363) only on a connection whose daemon was just checked, on that
   * same connection: its `hello` must positively name the enrolled workspace (no identity is
   * not a match), speak a protocol this daemon delegates to, and list both protected-input
   * fields. The admission then goes on that connection or not at all: once it breaks, the
   * client fails the admission before sending a byte, and the attempt starts over with a new
   * connection and a new check. As a backstop the admission's params are strict, so a daemon
   * that does not know `protectedValues` refuses it rather than admitting it.
   */
  private async admitProtected(
    params: unknown,
    deadline: number,
    signal?: AbortSignal,
    /** Runs after the hello's checks and before `runs.admit` is written; throws to send nothing. */
    beforeSend?: () => void,
  ): Promise<unknown> {
    return this.client.onOneConnection(async (call) => {
      const hello = HelloResultSchema.parse(
        await call("hello", { client: "orrery-daemon/delegation", ...helloOffer() }, this.bounded(deadline, signal)),
      );
      if (hello.identity?.workspaceId !== this.options.binding.workspaceId)
        throw delegationRefusal(
          this.options.profile,
          "scope-changed",
          `The daemon on ${this.options.remoteName} did not show itself as the enrolled workspace. This step's protected task was not sent.`,
        );
      if (!daemonRelation(hello.protocol) || !takesSensitiveVars(hello))
        throw delegationRefusal(
          this.options.profile,
          "protocol",
          `The daemon on ${this.options.remoteName} no longer takes a protected task (its hello does not list \`sensitiveVars\` and \`protectedValues\` in admitFields). Nothing was sent; update Orrery there.`,
        );
      beforeSend?.();
      return call("runs.admit", params, this.bounded(deadline, signal));
    });
  }

  /** Send the receipt's admission (same key every time) until it is accepted; `admitted` after. */
  private async submit(
    given: DelegationReceipt,
    task: DelegatedTask,
    deadline: number,
    signal?: AbortSignal,
    /**
     * Set for a fresh pool pick (#1237): `given` is still `reserved`, and becomes `submitting`
     * only once this check passes, immediately before the first `runs.admit` is written (for a
     * protected task, after its hello). Until then nothing was ever sent under the receipt, so
     * a refusal, or any other way out before that send, releases it; once promoted, the receipt
     * is kept and settled as any other.
     */
    beforeAdmit?: () => void,
  ): Promise<DelegationReceipt> {
    let receipt = given;
    let reserved = beforeAdmit !== undefined;
    const release = () => {
      if (!reserved) return;
      reserved = false;
      this.options.receipts.unreserve(receipt);
    };
    const promoteNow = () => {
      if (!reserved) return;
      try {
        beforeAdmit!();
      } catch (error) {
        release();
        throw error;
      }
      const { previous: _p, version: _v, updatedAt: _u, ...rest } = receipt;
      receipt = this.store({ ...rest, state: "submitting" });
      reserved = false;
    };
    try {
      return await this.submitPromoted(
        () => receipt,
        task,
        deadline,
        signal,
        promoteNow,
        () => reserved,
      );
    } catch (error) {
      // Leaving before the first send: nothing was sent under the reservation.
      if (reserved)
        try {
          release();
        } catch (releaseError) {
          if (!(releaseError instanceof ReceiptConflict)) throw releaseError;
        }
      throw error;
    }
  }

  private async submitPromoted(
    current: () => DelegationReceipt,
    task: DelegatedTask,
    deadline: number,
    signal: AbortSignal | undefined,
    /** Promotes a still-reserved receipt right before the first send; nothing otherwise. */
    promoteNow: () => void,
    /** The receipt is still reserved: nothing was sent under it yet. */
    unsent: () => boolean,
  ): Promise<DelegationReceipt> {
    const receipt = current();
    const promptVar = this.options.agent.promptVar ?? "prompt";
    if (task.sensitive && !this.takesSensitive)
      throw delegationRefusal(
        this.options.profile,
        "protocol",
        `The daemon on ${this.options.remoteName} cannot take this step's task as a protected input. Nothing was sent; update Orrery there.`,
      );
    const params = {
      workflowId: receipt.binding.workflowId,
      vars: { [promptVar]: task.text },
      // The worker protects the prompt variable as it would a declared sensitive input, and
      // redacts each original protected value it holds wherever it appears (#363).
      ...(task.sensitive ? { sensitiveVars: [promptVar] } : {}),
      ...(task.sensitive && task.protectedValues.length ? { protectedValues: [...task.protectedValues] } : {}),
      idempotencyKey: receipt.key,
      expectedScope: scopeOf(receipt),
      ...(receipt.origin ? { origin: receipt.origin } : {}),
      ...(receipt.collaboration ? { collaboration: receipt.collaboration } : {}),
      ...(this.options.agent.gitRef !== undefined ? { gitRef: this.options.agent.gitRef } : {}),
    };
    // The receipt's admission is replayed exactly as it was first sent: an origin it carries is
    // part of that command. A remote that no longer takes one is refused, never sent less.
    if (receipt.origin && !this.takesOrigin)
      throw delegationRefusal(
        this.options.profile,
        "protocol",
        `The daemon on ${this.options.remoteName} no longer takes a run origin, which this step's earlier admission stated. Nothing was sent; update Orrery there to settle the step.`,
      );
    if (receipt.collaboration && !this.bridges)
      throw delegationRefusal(
        this.options.profile,
        "protocol",
        `The daemon on ${this.options.remoteName} no longer takes the collaboration admit field, which this step's earlier admission stated. Nothing was sent; update Orrery there to settle the step.`,
      );
    const admitted = (runId: string) => this.store({ ...current(), state: "admitted", remoteRunId: runId });
    const cancelled = () => {
      if (unsent()) throw new OrreryError("CANCELLED", "cancelled before the remote run was admitted");
      return this.abandon(current(), deadline);
    };
    for (let attempt = 0; ; attempt++) {
      if (signal?.aborted) return cancelled();
      try {
        // The capability seen at open may not be the daemon's now (a restart, an update or a
        // downgrade since): a protected task goes only on a connection whose daemon has just
        // said, on that connection, that it is the enrolled one and takes it.
        let answer = RunsAdmitResultSchema.parse(
          task.sensitive
            ? await this.admitProtected(params, deadline, signal, promoteNow)
            : await (promoteNow(), this.client.call("runs.admit", params, this.bounded(deadline, signal))),
        );
        // A prepared or recoverable admission settles through its receipt, never a new submit;
        // a recoverable failure's reserved run id is followed only once reconcile accepts it.
        while (answer.state !== "accepted") {
          // A ref that moved after the remote checked it (#956) is final: nothing will ever be
          // created under this key, so the receipt is settled and the step refused at once.
          if (answer.state === "recoverable-failure" && refusedFinally(answer)) {
            this.store({ ...current(), state: "settled", outcome: "never-admitted" });
            throw delegationRefusal(
              this.options.profile,
              "git-ref",
              `The remote daemon refused the run: ${answer.failure.message}`,
              { remoteCode: answer.failure.code, ...(params.gitRef !== undefined ? { gitRef: params.gitRef } : {}) },
            );
          }
          await sleep(this.pollMs, signal);
          if (signal?.aborted) return this.abandon(current(), deadline);
          if (this.clock.now() > deadline)
            throw new OrreryError(
              "STEP_TIMEOUT",
              "the remote daemon did not settle the admission within the turn timeout",
              {
                profile: this.options.profile,
              },
            );
          const method = answer.state === "recoverable-failure" ? "admissions.reconcile" : "admissions.get";
          const settled = (await this.client.call(
            method,
            { operationId: answer.operationId, expectedScope: scopeOf(receipt) },
            this.bounded(deadline, signal),
          )) as { state: string; result?: unknown };
          // The retained result carries no operation id; the receipt's is the same operation.
          if (settled.state === "resolved")
            answer = RunsAdmitResultSchema.parse({
              operationId: answer.operationId,
              ...(settled.result as Record<string, unknown>),
            });
        }
        return admitted(answer.runId);
      } catch (error) {
        // Another session moved the receipt on: back to the outer re-read before anything else
        // is sent.
        if (error instanceof ReceiptConflict || error instanceof OrreryError) throw error;
        if (signal?.aborted) return cancelled();
        if (error instanceof RemoteFault) {
          if (error.code === "AUTH_FORBIDDEN" && /scope/i.test(error.message))
            throw delegationRefusal(
              this.options.profile,
              "scope-changed",
              "The remote daemon's credential or workspace changed since this session opened; the run was not admitted.",
            );
          // The same key while the first admission is still in flight, or the remote's admission
          // catalog busy with another parent's admission (`STORE_LOCK_TIMEOUT`, #1018): send the
          // same key again, which can only ever admit the one run.
          if (error.code !== "RUN_STATE" && !remoteBusy(error))
            throw classify(this.options.profile, this.options.transport, error);
        } else if (this.options.transport.failed()) throw classify(this.options.profile, this.options.transport, error);
        if (this.clock.now() > deadline)
          throw new OrreryError("AGENT_TRANSPORT", "the remote daemon could not be reached to admit the run", {
            profile: this.options.profile,
          });
        this.logger.warn("delegation admission retrying", { profile: this.options.profile, attempt });
        await sleep(Math.min(this.pollMs * 2 ** Math.min(attempt, 5), 30_000), signal);
      }
    }
  }

  /**
   * Cancelled while an admission's answer is unknown. Nothing is sent that could admit work:
   * the receipt becomes `cancel-pending`, the key is fenced (or the run it made is cancelled),
   * and what cannot be settled now is settled by a later session to this remote.
   */
  private async abandon(receipt: DelegationReceipt, deadline: number): Promise<never> {
    const pending = this.store({ ...receipt, state: "cancel-pending" });
    try {
      await this.settleCancel(pending, Math.min(deadline, this.clock.now() + 10_000));
    } catch {
      // The receipt stays cancel-pending; the next session to this remote looks again.
    }
    throw new OrreryError("CANCELLED", "cancelled while the remote run was admitted");
  }

  // ------------------------------------------------------------------ following

  private async follow(
    runId: string,
    deadline: number,
    signal: AbortSignal | undefined,
    current: Turn,
  ): Promise<Terminal | "cancelled" | "timeout"> {
    let cursor: number | undefined;
    // Once a terminal event is seen it stays seen: the cursor is past it, so a lost read of the
    // authoritative result must be retried, never followed by more pages.
    let terminal = false;
    const asked = new Set<string>();
    let unreachableSince: number | undefined;
    for (;;) {
      if (signal?.aborted || current.cancelled) {
        current.cancelled = true;
        await this.cancelRun(current, "cancelled by the delegating run");
        return "cancelled";
      }
      if (this.clock.now() > deadline) return "timeout";
      if (this.closing)
        throw new OrreryError(
          "AGENT_TRANSPORT",
          "the delegating session was closed while its remote run was followed",
          {
            profile: this.options.profile,
            remoteRunId: runId,
          },
        );
      if (current.failure !== undefined) {
        // The parent parked or failed on a forwarded question: the remote run must not go on
        // waiting for an answer nobody will send through this turn.
        current.cancelled = true;
        await this.cancelRun(current, "the delegating step stopped on a forwarded question");
        throw current.failure;
      }
      try {
        // The pages the cursor has (a bounded number per round), then the open questions;
        // each is idempotent to repeat.
        for (let pages = 0; !terminal && pages < MAX_PAGES_PER_ROUND; pages++) {
          const page = RunsEventsResultSchema.parse(
            await this.client.call(
              "runs.events",
              { runId, ...(cursor !== undefined ? { after: cursor } : {}), limit: 200 },
              this.bounded(deadline, signal),
            ),
          );
          for (const event of page.events) {
            this.relay(event, current);
            if (TERMINAL_EVENTS.has(event.type)) terminal = true;
          }
          if (page.nextCursor !== undefined) cursor = page.nextCursor;
          if (!page.hasMore) break;
        }
        if (terminal) {
          const result = await this.settled(runId, deadline, signal);
          if (result) return result;
          // The log said it ended, and the run was taken up again since: follow it on.
          terminal = false;
        }
        const open = InputsListResultSchema.parse(
          await this.client.call("inputs.list", { runId }, this.bounded(deadline, signal)),
        );
        for (const input of open.inputs) {
          const answer = current.answers.get(input.id);
          // Answered here and still open there: the answer was lost on the way (#2606).
          if (answer) this.sendAnswer(answer, current);
          else if (!asked.has(input.id)) {
            asked.add(input.id);
            void this.forward(input, current, () => asked.delete(input.id));
          }
        }
        // The delegation bridge (#376): one pass both ways on every poll. A pass that fails on the
        // way (a lost connection) is taken up again at the next one; it never fails the turn.
        await this.pump(current.bridge, runId);
        if (unreachableSince !== undefined) {
          this.note(`Reattached to run ${runId} on ${this.options.remoteName}.`);
          unreachableSince = undefined;
        }
      } catch (error) {
        // A read that raced a write to the remote run's log (`RUN_STATE`) is read again.
        if (error instanceof RemoteFault && error.code === "RUN_STATE") {
          await sleep(this.pollMs, signal);
          continue;
        }
        if (error instanceof RemoteFault || this.options.transport.failed())
          throw classify(this.options.profile, this.options.transport, error);
        if (unreachableSince === undefined && !signal?.aborted) {
          unreachableSince = this.clock.now();
          this.note(`Lost the connection to ${this.options.remoteName}; reattaching to run ${runId}.`);
        }
      }
      await sleep(this.pollMs, signal);
    }
  }

  /** The run's authoritative result, or undefined while it is not ended. */
  private async settled(runId: string, deadline: number, signal?: AbortSignal): Promise<Terminal | undefined> {
    const state = RunsGetResultSchema.parse(
      await this.client.call("runs.get", { runId }, this.bounded(deadline, signal)),
    );
    const status = state.run.status;
    if (status === "succeeded") return { status };
    if (status !== "failed" && status !== "cancelled") return undefined;
    return { status, ...(state.run.error ? { error: state.run.error } : {}) };
  }

  /** One remote event as this session's update: the remote agents' own, and step milestones. */
  private relay(event: { type: string; payload?: unknown }, turn: Turn): void {
    const payload = (event.payload ?? {}) as Record<string, unknown>;
    switch (event.type) {
      case "agent.update": {
        const update = payload.update as AgentUpdateSummary;
        this.emit(relayedUpdate(update), turn.media?.of(update));
        return;
      }
      case "step.scheduled":
        this.note(`${this.options.remoteName}: step ${String(payload.nodeId)} started.`);
        return;
      case "step.failed":
        this.note(`${this.options.remoteName}: a step failed${payload.willRetry ? " and will be retried" : ""}.`);
        return;
      case "run.paused":
        this.note(`${this.options.remoteName}: the run is waiting for an answer.`);
        return;
      default:
        return;
    }
  }

  /**
   * Whether `runId` is the delegated run or one of its descendants, by the remote's own run
   * records (each child names its parent): an input is answered only on a run this turn owns.
   */
  private async owns(turn: Turn, runId: string): Promise<boolean> {
    const chain: string[] = [];
    let id = runId;
    for (let depth = 0; depth < MAX_CHILD_DEPTH; depth++) {
      if (turn.owned.has(id)) {
        for (const owned of chain) turn.owned.add(owned);
        return true;
      }
      chain.push(id);
      const state = RunsGetResultSchema.parse(
        await this.client.call("runs.get", { runId: id }, this.bounded(turn.deadline, turn.abort.signal)),
      );
      if (!state.run.parentRunId) return false;
      id = state.run.parentRunId;
    }
    return false;
  }

  /**
   * Ask the parent an open remote input, and answer it on the remote with what the parent chose.
   * `later` lets the follow loop bring the input again: nobody was asked it yet.
   */
  private async forward(input: OpenInputView, turn: Turn, later: () => void): Promise<void> {
    let owned: boolean;
    try {
      owned = await this.owns(turn, input.runId);
    } catch (error) {
      // Not provable now (a lost connection, a busy log): the next poll that sees it open tries again.
      this.logger.debug("remote input's run could not be read yet", {
        profile: this.options.profile,
        inputRunId: input.runId,
        error: String(error),
      });
      later();
      return;
    }
    if (!this.mayAnswer(turn)) return;
    if (!owned) {
      this.logger.warn("remote input not on the delegated run", {
        profile: this.options.profile,
        runId: turn.runId,
        inputRunId: input.runId,
      });
      return;
    }
    if (input.options.length === 0 || !this.options.askPermission) {
      this.note(`${this.options.remoteName} asks "${input.question}"; answer it on that daemon.`);
      return;
    }
    let optionId: string | undefined;
    try {
      // The same shape as an ACP agent's permission ask, so the parent's live and parked
      // question flows take it unchanged. Every option is a one-time choice: a remote gate's
      // answer is never a standing rule here.
      optionId = await this.options.askPermission(
        {
          sessionId: this.acpSessionId,
          toolCall: {
            toolCallId: `remote:${input.id}`,
            title: `${this.options.remoteName}: ${input.question}`,
            kind: "other",
            status: "pending",
            rawInput: { remoteRunId: input.runId, remoteRequestId: input.id, kind: input.kind },
          },
          options: input.options.map((o) => ({
            optionId: o.id,
            name: o.label,
            kind: o.destructive ? ("reject_once" as const) : ("allow_once" as const),
          })),
        },
        { sessionId: this.id, turnId: turn.id, invocationId: randomUUID(), signal: turn.abort.signal },
      );
    } catch (error) {
      if (!turn.abort.signal.aborted)
        turn.failure =
          error instanceof Error ? error : new OrreryError("INTERNAL", "forwarding a remote question failed");
      return;
    }
    if (optionId === undefined) return;
    if (!input.options.some((o) => o.id === optionId)) return;
    const answer: ForwardedAnswer = { input, optionId, sending: false };
    turn.answers.set(input.id, answer);
    this.sendAnswer(answer, turn);
  }

  /**
   * Send the parent's answer, unless it is on its way already or the turn is being cancelled. An answer that got no reply, or met
   * a remote that was only busy, stays in `turn.answers`: the follow loop sends it again once it
   * reads the question as still open (#2606). It names the question exactly as the parent was
   * asked it, so it can never answer another one.
   */
  private sendAnswer(answer: ForwardedAnswer, turn: Turn): void {
    if (answer.sending || !this.mayAnswer(turn)) return;
    answer.sending = true;
    const { input, optionId } = answer;
    // The remote re-drives its run under the answer and replies once it parks again or ends;
    // the wait is bounded by this turn, and the follow loop sees the outcome either way.
    void this.client
      .call(
        "inputs.answer",
        {
          requestId: input.id,
          runId: input.runId,
          optionId,
          ...(input.live ? { live: input.live.target } : {}),
          resume: true,
        },
        this.bounded(turn.deadline, turn.abort.signal, Number.POSITIVE_INFINITY),
      )
      .catch((error: unknown) => {
        if (error instanceof RemoteFault && error.code === "INPUT_ANSWERED") return;
        if (error instanceof RemoteUnreachable || (error instanceof RemoteFault && ANSWER_AGAIN.has(error.code))) {
          answer.sending = false;
          return;
        }
        // Refused for good: it stays marked as sent, so it is not sent again.
        this.logger.warn("forwarded answer refused", { profile: this.options.profile, error: String(error) });
        this.note(`${this.options.remoteName} did not take the answer to "${input.question}".`);
      });
  }

  // ------------------------------------------------------------------ collaboration

  /**
   * The delegation bridge of a turn whose step is in a collaboration group (#376): this daemon's
   * scope as home, the delegated run's on the remote over this session's connection. Mirrors of
   * the remote run's participants register here under the delegated step's binding, and act under
   * the root run's owner; every remote call is bounded by `bound`, read at each call. Nothing it needs is held only
   * in memory: a new bridge (a reattached session, or one recovered from the receipt) reads the mirrors and forwarded
   * copies back from both journals.
   */
  private bridgeFor(
    turn: TurnContext,
    runId: string,
    bound: () => { timeoutMs: number; signal?: AbortSignal | undefined },
    hold: (end: PeerBridgeEnd) => PeerBridgeEnd = (end) => end,
  ): PeerBridge {
    const c = turn.collaboration!;
    return createPeerBridge({
      home: hold(
        localPeerBridgeEnd({
          service: this.options.peers!,
          scope: { kind: "run", scopeId: c.scope.scopeId, rootRunId: c.scope.rootRunId },
          workspaceId: this.options.originWorkspaceId!,
          group: c.group,
          binding: { kind: "step", runId: turn.runId, delegationId: turn.delegationId, nodeId: turn.nodeId },
          attempt: { stepRunId: turn.stepRunId },
          ownerPrincipalId: c.ownerPrincipalId,
        }),
      ),
      remote: hold(
        remotePeerBridgeEnd({
          call: (method, params) => this.client.call(method, params, bound()),
          runId,
          group: c.group,
          workspaceId: this.options.binding.workspaceId,
        }),
      ),
      limits: c.limits,
    });
  }

  /** One pass of the turn's bridge, if it has one. Never throws: a pass that stopped part way is logged and taken up again by the next. */
  private async pump(bridge: PeerBridge | undefined, remoteRunId: string): Promise<boolean> {
    if (!bridge) return true;
    const pass = await bridge.pump();
    const fields = { profile: this.options.profile, remoteRunId };
    if (pass.interrupted) this.logger.warn("delegation bridge pass stopped; the next poll goes on", fields);
    else if (pass.mirrored || pass.forwarded || pass.refused || pass.closed)
      this.logger.debug("delegation bridge pass", {
        ...fields,
        mirrored: pass.mirrored,
        forwarded: pass.forwarded,
        replayed: pass.replayed,
        refused: pass.refused,
        closed: pass.closed,
      });
    return !pass.interrupted;
  }

  /**
   * The remote run was seen ended: what its agents sent last still crosses, then every mirror the
   * bridge holds closes, here and on the remote, where nothing else would close the ones of
   * participants still open here. Runs before the receipt is settled, so a session that died before
   * this did leaves an `admitted` receipt whose next reader does it. It has its own bound, not the
   * turn's: a cancelled or timed-out turn cleans up too. The bound (`bridgeFinishMs`) is on the whole
   * of it, local journal work and remote calls alike: once it passes, nothing more is started or
   * waited for, so it cannot hold back the receipt. Never throws. What was not closed by then stays
   * open until that daemon's next restart, whose recovery closes the participants of ended runs.
   */
  private async finishBridge(turn: TurnContext, receipt: DelegationReceipt): Promise<void> {
    const remoteRunId = receipt.remoteRunId;
    if (!receipt.collaboration || !turn.collaboration || !remoteRunId) return;
    if (!this.options.peers || !this.options.originWorkspaceId || !this.bridges) return;
    const total = this.options.bridgeFinishMs ?? BRIDGE_FINISH_MS;
    const drain = new AbortController();
    const finish = new AbortController();
    const timers = [
      setTimeout(() => drain.abort(), total * BRIDGE_DRAIN_SHARE),
      setTimeout(() => finish.abort(), total),
    ];
    let signal = drain.signal;
    const bridge = this.bridgeFor(
      turn,
      remoteRunId,
      () => ({ timeoutMs: 5_000, signal }),
      (end) => boundedPeerBridgeEnd(end, () => signal),
    );
    /** Waits before another attempt; false when there is none left, or no time for it. */
    const again = async (attempt: number) => {
      if (attempt >= BRIDGE_FINISH_ATTEMPTS || signal.aborted) return false;
      await sleep(this.pollMs, signal);
      return !signal.aborted;
    };
    try {
      for (let attempt = 1; !(await this.pump(bridge, remoteRunId)) && (await again(attempt)); attempt++);
      signal = finish.signal;
      for (let attempt = 1; ; attempt++) {
        const { failed } = await bridge.close();
        if (failed.length === 0) return;
        if (await again(attempt)) continue;
        this.logger.warn("delegation bridge mirrors not closed", {
          profile: this.options.profile,
          remoteRunId,
          failed: [...failed],
        });
        return;
      }
    } finally {
      for (const timer of timers) clearTimeout(timer);
    }
  }

  // ------------------------------------------------------------------ artifacts

  /**
   * Bring the succeeded run's artifacts back to the step's deliverables. Only artifacts of the
   * run's own succeeded steps are taken, and each copy is checked against the remote's record
   * of it (identity, producing step, size and sha256) before it is written.
   */
  private async deliver(
    runId: string,
    deliverables: readonly TurnDeliverable[],
    deadline: number,
    signal?: AbortSignal,
  ): Promise<void> {
    if (deliverables.length === 0) return;
    const run = RunsGetResultSchema.parse(await this.call("runs.get", { runId }, deadline, signal));
    if (run.run.status !== "succeeded")
      throw new OrreryError("DELEGATED_RUN_FAILED", `the remote run ${runId} is ${run.run.status}, not succeeded`, {
        profile: this.options.profile,
        remoteRunId: runId,
      });
    const succeededSteps = new Set(
      run.steps.filter((s) => s.runId === runId && s.status === "succeeded").map((s) => s.id),
    );
    const listed = ArtifactsListResultSchema.parse(
      await this.call("artifacts.list", { runId, limit: 500 }, deadline, signal),
    );
    // Newest first: a later attempt's artifact wins over an earlier one of the same name.
    const remote = listed.artifacts
      .filter((a) => a.producedByStepRunId !== undefined && succeededSteps.has(a.producedByStepRunId))
      .sort((a, b) => b.createdAt.localeCompare(a.createdAt));
    for (const d of deliverables) {
      const match = remote.find((a) => (d.name ? a.name === d.name : a.kind === d.kind));
      if (!match) continue;
      const got = ArtifactsGetResultSchema.parse(
        await this.call("artifacts.get", { artifactId: match.id }, deadline, signal),
      );
      if (got.text === undefined) {
        const binary = got.omitted?.reason === "binary" && featureEnabled("remote-files");
        const why = binary ? await this.bring(match, d, deadline, signal) : undefined;
        if (binary && !why) continue;
        this.note(
          `${this.options.remoteName}: artifact ${match.name} was not brought back (${got.omitted?.reason ?? "no text"}).`,
        );
        if (why) this.note(why);
        continue;
      }
      const mismatch = artifactMismatch(match, got.artifact, got.text, got.redacted);
      if (mismatch)
        throw new OrreryError(
          "AGENT_PROTOCOL",
          `the remote daemon's copy of artifact ${match.name} does not match its record (${mismatch})`,
          { profile: this.options.profile, remoteRunId: runId, artifactId: match.id, mismatch },
        );
      await this.options.host.fs.mkdirp(parentOf(d.path));
      await this.options.host.fs.writeFile(d.path, got.text);
    }
  }

  /** One binary deliverable (`bring-binary.ts`, #2543): brought back, or the sentence that says why not. */
  private async bring(
    artifact: ArtifactView,
    deliverable: TurnDeliverable,
    deadline: number,
    signal?: AbortSignal,
  ): Promise<string | undefined> {
    const { profile, remoteName, transport, host } = this.options;
    try {
      return await this.proven((call) =>
        bringBinary({
          call,
          sendsFiles: this.sendsFiles,
          artifact,
          deliverable,
          fs: host.fs,
          remoteName,
          profile,
          limits: this.fileLimits(this.options.fileStallMs ?? FILE_STALL_MS, deadline, signal),
        }),
      );
    } catch (error) {
      if (signal?.aborted) throw new OrreryError("CANCELLED", "cancelled");
      const details = { profile, artifactId: artifact.id };
      if (error instanceof RemoteFileInvalid)
        throw new OrreryError(
          "AGENT_PROTOCOL",
          `the remote daemon's copy of artifact ${artifact.name} does not match its record (${error.message})`,
          details,
        );
      if (error instanceof RemoteFileStalled)
        throw this.clock.now() >= deadline
          ? new OrreryError(
              "STEP_TIMEOUT",
              `artifact ${artifact.name} did not come from ${remoteName} within the turn timeout`,
              details,
            )
          : new OrreryError(
              "AGENT_TRANSPORT",
              `${remoteName} stopped sending artifact ${artifact.name}. The remote run is finished; a retry of this step brings its files over again.`,
              details,
            );
      if (error instanceof RemoteFault || error instanceof RemoteUnreachable) throw classify(profile, transport, error);
      if (this.ending.signal.aborted)
        throw new OrreryError("AGENT_TRANSPORT", `the session on ${remoteName} was closed`, details);
      throw error;
    }
  }

  /** How the pictures and recordings `runId`'s updates name are brought over (`remote-media.ts`, #2543). */
  private mediaOf(runId: string, signal: AbortSignal | undefined): RemoteMedia {
    const { profile, remoteName, mediaMs } = this.options;
    const { signal: ends, callMs, retryMs, lost } = this.fileLimits(0, 0, signal);
    return new RemoteMedia({
      proven: (use) => this.proven(use),
      sendsFiles: this.sendsFiles,
      runId,
      remoteName,
      profile,
      signal: ends!,
      limits: { callMs, retryMs, lost: lost! },
      itemMs: mediaMs?.item,
      afterEndMs: mediaMs?.afterEnd,
    });
  }

  /**
   * Runs `use`, which reads files of the remote, with calls that reach only the daemon this session was
   * opened with: each connection is proven to be to it before it carries one. A file's bytes go into this
   * run, so they never come from a daemon that took its place after a lost connection.
   */
  private proven<T>(use: (call: ConnectionCall) => Promise<T>): Promise<T> {
    return this.client.onProvenConnections(async (send) => {
      // A connection lost while it is proven is a lost connection, and the read tries another one.
      let lost: RemoteUnreachable | undefined;
      const call: ConnectionCall = (method, params, options) =>
        send(method, params, options).catch((error: unknown) => {
          if (error instanceof RemoteUnreachable) lost = error;
          throw error;
        });
      try {
        await greet(this.options, { call });
        await discover(this.options, { call });
      } catch (error) {
        throw lost ?? classify(this.options.profile, this.options.transport, error);
      }
    }, use);
  }

  /** What ends a file read from the remote: `signal`, this session's end, `deadline`, and a remote gone quiet. */
  private fileLimits(stallMs: number, deadline: number, signal: AbortSignal | undefined): RemoteFileLimits {
    return {
      signal: signal ? AbortSignal.any([signal, this.ending.signal]) : this.ending.signal,
      deadline: Date.now() + (deadline - this.clock.now()),
      stallMs,
      callMs: this.options.callTimeoutMs ?? 30_000,
      retryMs: this.pollMs,
      lost: () => this.options.transport.failed() !== undefined,
    };
  }

  /** A read that may be repeated: retried across a lost connection until the deadline. */
  private async call(method: string, params: unknown, deadline: number, signal?: AbortSignal): Promise<unknown> {
    for (let attempt = 0; ; attempt++) {
      try {
        return await this.client.call(method, params, this.bounded(deadline, signal));
      } catch (error) {
        if (
          error instanceof RemoteFault ||
          this.options.transport.failed() ||
          this.clock.now() > deadline ||
          signal?.aborted
        )
          throw classify(this.options.profile, this.options.transport, error);
        await sleep(Math.min(this.pollMs * 2 ** Math.min(attempt, 5), 30_000), signal);
      }
    }
  }

  // ------------------------------------------------------------------ updates

  private note(text: string): void {
    this.emit({ kind: "agent_thought_chunk", text: `${text}\n` });
  }

  private emit(summary: AgentUpdateSummary | undefined, media?: RelayedMedia): void {
    if (!summary || typeof summary.kind !== "string") return;
    const raw = {
      sessionUpdate: summary.kind === "agent_message_chunk" ? "agent_message_chunk" : "agent_thought_chunk",
      content: { type: "text", text: summary.text ?? "" },
    } as RawUpdate;
    const event: SessionUpdateEvent = { sessionId: this.acpSessionId, raw, summary, ...media, at: this.clock.now() };
    for (const listener of this.listeners) {
      try {
        listener(event);
      } catch (error) {
        this.logger.warn("session update listener failed", { error: String(error) });
      }
    }
  }
}

function textOf(blocks: ContentBlocks): string {
  return blocks.map((b) => (b.type === "text" ? b.text : "")).join("\n");
}
