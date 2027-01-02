/** Authenticated HTTP and WebSocket daemon composition. */
import { createHmac, randomBytes } from "node:crypto";
import {
  PROTOCOL_VERSION,
  OperatorBoundaryProjectionSchema,
  RevisionBoundaryViewSchema,
  type OperatorPageParams,
  type OperatorRow,
  type OperatorBoundaryRow,
  AdmissionExecutionViewSchema,
  type AdmissionExecutionView,
  INPUTS_REVISION_ITEM_LIMIT,
  PendingRevisionTargetSchema,
  PendingRevisionSummarySchema,
  PendingRevisionsDiscoverySchema,
  RuntimeMaintenanceTargetSchema,
  type PendingRevisionSummary,
  type PendingRevisionTarget,
  UI_VIEWS_SAVE_METHOD,
} from "@orrery/protocol";
import {
  OperatorReadModel,
  operatorEventCollections,
  operatorGenerationCollections,
  operatorLinkedDocumentCollections,
  operatorPinnedGraph,
  eventSnapshot,
  type OperatorReadOptions,
} from "./operator-read-model.js";
import {
  operatorAgentCollections,
  operatorPlanCollections,
  type OperatorPlanSource,
} from "./operator-workspace-collections.js";
import { JsonlUiViewJournal, type EventStore, type LeaseStore } from "@orrery/store";
/**
 * The daemon's HTTP surface: `POST /rpc` takes one request envelope and answers with one
 * response envelope; `GET /health` is for process supervisors.
 *
 * Notifications need a connection the daemon can push on, which HTTP has not got, so a
 * `MethodContext.source` also brings up a WebSocket endpoint on `/socket` (socket.ts). That
 * is strictly additive: without a `source` this is exactly the server it always was, and
 * even with one, `hello` and every read method still work over `/rpc` with no socket in
 * sight. A client subscribes by opening a socket, not by changing how it reads.
 *
 * Both endpoints authenticate before anything else happens (#328, `auth/`): `startDaemon`
 * refuses to start without an explicit `auth` policy, a request is admitted on its headers
 * before its body is read, and every method runs behind the guard. `GET /health` is the one
 * unauthenticated answer, and all it ever says is `{ "ok": true }`.
 *
 * With the experimental `daemon-dashboard` flag on, a token-mode daemon also answers the workspace
 * proof without a credential (`POST /link/proof`, #2011, auth/link-proof.ts), on its TCP
 * listener only, to a loopback peer only, and at most `LINK_PROOF_ANSWERS_PER_MINUTE` a minute:
 * a keyed value that says nothing to a caller who does not already hold one of its credentials.
 * No body is read for it either.
 */
import {
  EVALS_FLAG,
  featureEnabled,
  oneOffWorkflowsEnabled,
  isOrreryError,
  OrreryError,
  PEER_COLLABORATION_FLAG,
  type OrreryConfig,
  type OrreryEvent,
  type Clock,
  type MutationActor,
} from "@orrery/core";
import type { createRevisionInputServices, createRevisionRuntime, HookOrrerySettings } from "@orrery/engine";
import { createDaemonIdentity } from "./daemon-identity.js";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { chmod } from "node:fs/promises";
import { createServer as createTlsServer } from "node:https";
import type { AddressInfo, Socket } from "node:net";
import { describeError, describeErrorForClient } from "@orrery/core";
import {
  DASHBOARD_SIGNIN_LIMITS,
  FILES_READ_METHOD,
  FILES_STAT_METHOD,
  FilesStatResultSchema,
  type FilesReadResult,
  isProtocolFault,
  LINK_PROOF_PATH,
  LINKED_DAEMONS_MAX,
  parseMessage,
  protocolError,
  SESSION_RPC_PATH,
  socketUrlFor,
  type InputsListResult,
  type PeersSteerParams,
  type PeersSteerResult,
  type ProtocolError,
  type ResponseMessage,
} from "@orrery/protocol";
import { methodsFor, type MethodContext, type MethodTable } from "./methods.js";
import type { daemonExecutionRuntime } from "./execution-runtime.js";
import { Maintenance } from "./maintenance.js";
import { attachSocket } from "./socket.js";
import { Authorizer, bindPrincipal, principalOf, type RequestMeta } from "./auth/guard.js";
import { SecretsReadModel, type SecretsSource } from "./secrets-model.js";
import { directAdmissionAuthority, newAdmissionFence } from "./admission-retry.js";
import {
  LOCAL_PRINCIPAL,
  holds,
  holdsMobile,
  peerParticipationEnabled,
  type Permission,
  type Principal,
} from "./auth/principal.js";
import type { JudgeBudgetInspection } from "./judge-budget.js";
import { UsageModel, type UsageModelOptions } from "./usage-model.js";
import { judgeKeyStatus, judgeStatus, type JudgeStatusInputs } from "./judge-status.js";
import { remotesModel, type RemotesSource } from "./delegation/remotes-model.js";
import { memoryModel, type MemoryModelOptions } from "./memory-model.js";
import { DevicesModel } from "./devices-model.js";
import { MobileFacade, mobileDeviceAuthority, operatorMobileSource, type MobileViewer } from "./mobile-facade.js";
import { MobileCommands, deviceCommandPrincipal, operatorMobileCommandHandlers } from "./mobile-commands.js";
import { MobileFileMethods, mobileFileLists } from "./mobile-files.js";
import type { DeviceRegistry } from "./auth/devices.js";
import { MOBILE_OUTBOX_FILE, MobileOutbox, readPushHealth, type OutboxBoundary } from "./mobile-outbox.js";
import { PushAddressBook } from "./push/addresses.js";
import type { PushProvider } from "./push/provider.js";
import { MobilePushRegistration } from "./push/registration.js";
import { dirname, join } from "node:path";
import { sessionBearer, sessionRpc, sessionRpcRefusal, type SessionRpcOptions } from "./session-rpc.js";
import { peersModel, type PeersModelOptions } from "./peers-model.js";
import { principalPeersModel } from "./peers-principal.js";
import { peerBridgeModel } from "./delegation/peer-bridge-remote.js";
import { stubCoordinatorModel, type CoordinatorModel, type StubCoordinatorOptions } from "./coordinator-model.js";
import { triggersModel, type TriggersReadSource } from "./triggers-model.js";
import { intakeModel, type IntakeReadSource } from "./intake-model.js";
import { triggersControl, type TriggersControlSource } from "./triggers-control.js";
import { EvalsService, type EvalsSource } from "./evals/service.js";
import { EvalSuitesService } from "./evals/suites.js";
import {
  CoordinatorDispatchLapsed,
  CoordinatorGateway,
  CoordinatorHost,
  CoordinatorMemory,
  CoordinatorService,
  COORDINATOR_DRAFT_BOUND_METHODS,
  COORDINATOR_DRAFT_CHECKED_METHODS,
  COORDINATOR_READ_PERMISSIONS,
  COORDINATOR_PEER_PERMISSIONS,
  COORDINATOR_SCOPED_READ_GRANTS,
  coordinatorReadGrants,
  inProcessToolTransport,
  type CoordinatorApprovals,
  type CoordinatorHostOptions,
  type CoordinatorActAuthority,
  type CoordinatorAuthorityCheck,
  type CoordinatorExecute,
  type CoordinatorInvoke,
  type CoordinatorMemoryAuthority,
  type CoordinatorMemoryOptions,
  CoordinatorOneOff,
  type CoordinatorOneOffOptions,
  oneOffStart,
  type OneOffStartOptions,
  type CoordinatorServiceConfig,
  type CoordinatorToolTransport,
  LinkedDaemons,
  type LinkedDaemonsOptions,
  CoordinatorRelays,
} from "./coordinator/index.js";
import type { CoordinatorJournal } from "@orrery/store";
import { UiViewService, type UiViewServiceOptions } from "./ui/view-service.js";
import { uiDataAccess } from "./ui/data/access.js";
import { UiDataRateLimiter } from "./ui/data/rate-limit.js";
import { hookOperatorExecute } from "./hook-operator.js";
import { hooksModel, type HooksModel, type HooksModelOptions } from "./hooks-model.js";
import type { JudgeKeyState } from "@orrery/protocol";
import {
  HostResourceReadModel,
  resourceResponseForPublication,
  type HostResourceReadSource,
} from "./operator-host-resources.js";
import { authForbidden } from "./auth/errors.js";
import { submissionAuthority } from "./request-submission.js";
import { revisionAccess } from "./revision-input.js";
import { authError, authInvalid, authRequired } from "./auth/errors.js";
import { answerLinkProof, LINK_PROOF_ANSWERS_PER_MINUTE } from "./auth/link-proof.js";
import { ReadLimiter } from "./dashboard/rate-limit.js";
import { OwnershipStore } from "./auth/ownership.js";
import type { ResourceResolver } from "./auth/resources.js";
import {
  DaemonSecurityError,
  TransportGate,
  validateDeployment,
  validateIngress,
  type Admission,
  type DaemonAuthOptions,
  type TailnetIngressProfile,
} from "./auth/transport.js";
import { prepareIngressSocket } from "./tailnet-ingress.js";
import {
  DASHBOARD_FLAG,
  DASHBOARD_SESSION_LIMITS,
  dashboardMount,
  type DashboardListener,
  type DashboardOptions,
} from "./dashboard/options.js";
import { DASHBOARD_FACADE_READS, fleetWatchSource } from "./dashboard/facade.js";
import { lanHosts, lanUrl } from "./dashboard/lan.js";
import { isDashboardPath, routeDashboard, type DashboardRuntime } from "./dashboard/routes.js";
import { DashboardSignIns } from "./dashboard/signin.js";
import { setDashboardHeaders } from "./dashboard/headers.js";
import { DashboardSessions, SignInLimiter } from "./dashboard/sessions.js";
import { DashboardInvalidations } from "./dashboard/invalidations.js";
import { DashboardHub, type DashboardHubOptions } from "./dashboard/hub.js";
import { DashboardEventStreams } from "./dashboard/events.js";

export interface DaemonOptions extends MethodContext {
  runtimeIdle?: ReturnType<typeof daemonExecutionRuntime> | undefined;
  /** The daemon machine's resource collector (#490); `orrery serve` installs it on token daemons. */
  hostResourceSource?: HostResourceReadSource;
  /** The live secret reference catalog and its hosts, for `secrets.list` and `secrets.check` (#336). */
  secretsSource?: () => SecretsSource;
  /**
   * `judge.status` (#701): the active generation's configuration and a read-only inspection of
   * the judge's budget. The caller's grants are read from its own current credentials.
   */
  judgeStatusSource?: {
    /** The machine `judge.status` speaks for, named only by a test. */
    machine?: JudgeStatusInputs["machine"];
    config: () =>
      (Pick<OrreryConfig, "review" | "secrets" | "hosts"> & Partial<Pick<OrreryConfig, "agents">>) | undefined;
    budget: () => Promise<JudgeBudgetInspection>;
    /** The key check (`judgeKeyStatus` by default); tests inject one to count probes. */
    key?: (config: Pick<OrreryConfig, "review" | "secrets" | "hosts"> | undefined) => Promise<JudgeKeyState>;
  };
  /**
   * `remotes.list` and `remotes.enroll` (#1206): enrollment of delegation remotes by this daemon.
   * Given only by a daemon that may write its workspace (never `--read-only`).
   */
  remotesSource?: RemotesSource;
  /**
   * The dashboard hub (#2012): the members this daemon reads for `dashboard.fleet`. Used only
   * when the dashboard's reads are mounted (the `daemon-dashboard` flag on, token auth, an
   * identity) and `members` names at least one; otherwise this daemon is standalone.
   */
  dashboardHub?: DashboardHubOptions;
  /**
   * Project memory's methods and `memory.changed` (#1397): given only while the
   * `project-memory` flag is on (the CLI passes it only when it constructed the memory service).
   */
  memorySource?: MemoryModelOptions;
  /** The usage ledger (#345): given only while the `usage-ledger` flag is on. */
  usageSource?: UsageModelOptions;
  /**
   * Device pairing, inventory and revocation (#472): given only while the `mobile-companion`
   * flag is on (the CLI passes it only then), and served only by a token daemon that knows its
   * workspace, since a pairing is a credential bound to one.
   */
  devicesSource?: {
    registry: DeviceRegistry;
    /** The push address file an enrollment's entry is deleted from when it is revoked. */
    pushFile?: string | undefined;
    /** The attention outbox's journal (#475). Default: `mobile-outbox.json` beside `pushFile`. */
    outboxFile?: string | undefined;
    /**
     * The push provider the attention outbox sends through (#475). Absent: phones can register
     * an address, and nothing is sent.
     */
    push?:
      | {
          provider: PushProvider;
          tickMs?: number | undefined;
          now?: (() => Date) | undefined;
          /** Test seam: where a pass may be stopped as a crash would stop it. */
          boundary?: ((point: OutboxBoundary) => void | Promise<void>) | undefined;
        }
      | undefined;
  };
  /**
   * Session toolsets (#1855): the session capability tokens and the toolsets they may call, on
   * `POST /session-rpc` only, from a loopback peer on the TCP listener. Absent: that path is 404.
   */
  sessionTools?: SessionRpcOptions;
  /**
   * Peer collaboration's operator reads and `peers.changed` (#377): served only while the
   * `peer-collaboration` flag is on, whatever is passed here. `run` defaults to the run's
   * `run.created` in `source`.
   */
  peersSource?: Omit<PeersModelOptions, "run"> & Partial<Pick<PeersModelOptions, "run">>;
  /**
   * `peers.steer` (#1854, protocol 2.103): the engine's live delivery for an operator's guidance.
   * Served only with `peersSource`, the flag on and control (not `--read-only`).
   */
  peerSteer?: (params: PeersSteerParams, principalId: string) => Promise<PeersSteerResult>;
  /**
   * A coordinator thread as a principal participant (#1890, protocol 2.104): served only beside
   * `peersSource` and a coordinator service, with both `peer-collaboration` and `coordinator` on.
   */
  peerPrincipalSource?: {
    /** A group's participant bound (`collaboration.groups.<name>.maxParticipants`), read now. */
    groupBound?: (group: string) => number | undefined;
  };
  /**
   * The coordinator's methods and notifications (#1880): mounted only while the `coordinator`
   * flag is on: the stub service over the thread journal until the host session lands (#1881), or
   * a model an embedder or a test supplies.
   */
  coordinatorSource?: StubCoordinatorOptions | { model: CoordinatorModel } | { service: CoordinatorServiceSource };
  /**
   * Feedback triggers' reads and `triggers.changed` (#1852): answered only while the
   * `feedback-triggers` flag is on. Read-only by its type.
   */
  triggersSource?: TriggersReadSource;
  /** The intake journal's reads (#1852, 2.80): with the flag on, beside `triggersSource`. Read-only by its type. */
  intakeSource?: IntakeReadSource;
  /** `triggers.setEnabled` (#1852, 2.81): with the flag on; answered only beside `control`. */
  triggersControlSource?: TriggersControlSource;
  /**
   * What experiments are run with (#2474): used only while the `evals` flag is on. Without `control`
   * (`--read-only`) they can be read, and none is run.
   */
  evalsSource?: EvalsSource;
  /**
   * Where a person's agent-designed views are kept (#1967), read only while the `agent-ui` flag
   * is on and the daemon authenticates its callers. Absent, a daemon with a `storeDir` keeps them
   * in that store (`<store>/ui-views/`); a test gives an in-memory journal.
   */
  uiViewSource?: UiViewServiceOptions;
  /**
   * The hook reads and `hooks.changed` (#1938): served only while the `hooks` flag is on, whatever
   * is passed here. `onModel` hands back the model so the caller can say when hooks changed.
   * `onOperator` hands back the executor an `orrery` hook's call goes through (#1943), over this
   * daemon's own guarded table: only beside `control` and with token authentication, whose
   * credentials the call is bound to.
   */
  hooksSource?: HooksModelOptions & {
    onModel?: ((model: HooksModel) => void) | undefined;
    onOperator?: ((execute: HookOrrerySettings["execute"]) => void) | undefined;
  };
  /** Installed protected evidence reader; never a callback that attaches execution. */
  admissionExecutionSource?: ((runId: string) => Promise<AdmissionExecutionView | undefined>) | undefined;
  /** Actual protected runtime and registered retry services; never a placeholder capability. */
  revisionSources?: {
    services: ReturnType<typeof createRevisionInputServices>;
    readBoundaries: ReturnType<typeof createRevisionRuntime>["readBoundaries"];
  };
  /** Explicit read projection sources, independent of the legacy unbounded read model. */
  operatorSources?: Pick<OperatorReadOptions, "generations" | "configStatus" | "artifact" | "artifactRun"> & {
    events: EventStore;
    leases?: LeaseStore;
    liveState?: Parameters<typeof operatorEventCollections>[0]["liveState"];
    liveRevision?: Parameters<typeof operatorEventCollections>[0]["liveRevision"];
    documents?: Parameters<typeof operatorLinkedDocumentCollections>[0];
    definitionFor?: Parameters<typeof operatorPinnedGraph>[0]["definitionFor"];
    /** The `agents` collection (2.84, #1882), paged only with the `coordinator` flag on. */
    agents?: Parameters<typeof operatorAgentCollections>[0];
    /** The `plans`, `planItems` and `schedule` collections (2.84), likewise. */
    plans?: OperatorPlanSource["plans"];
  };

  /** Persistent store identity initialized by the owner at bootstrap. */
  workspaceId?: string;
  /**
   * How callers are authenticated. Required at runtime: `startDaemon` refuses to start
   * without it, and there is no default - `{ mode: "loopback-unauthenticated" }` has to be
   * asked for, and is refused off loopback. `docs/daemon-security.md` has both modes.
   *
   * Optional in the type only so the callers that integration wires (`orrery serve`) still
   * compile while they are wired; a call that omits it fails closed, not open.
   */
  auth?: DaemonAuthOptions | undefined;
  maintenanceToken?: string | undefined;
  admissionFile?: string | undefined;
  /** Durable managed-root admission, independent of runtime drain. Existing completion remains available. */
  newAdmissionOpen?: (() => boolean) | undefined;
  /** Held completion/observation permission; final durable stop or lost root identity closes it. */
  existingWorkOpen?: (() => boolean) | undefined;
  host?: string | undefined;
  /**
   * The opt-in tailnet ingress listener (#1644): a second listener on a Unix socket that only
   * `tailscale serve` is configured to reach. Linux and token mode only; the socket's directory
   * must be the daemon user's private directory. The caller decides whether the host's
   * Tailscale version is vetted (#1645) and leaves this unset otherwise.
   */
  tailnetIngress?: { socketPath: string; appCapability?: string | undefined } | undefined;
  /**
   * The proxy socket (#1863): the same second listener, for a TLS-terminating sidecar in front
   * of a containerized daemon (a Tailscale or Caddy container sharing the socket's directory).
   * The same socket and request rules as `tailnetIngress`, without the app capability gate and
   * without the Tailscale release check, which is the caller's. One or the other, never both.
   */
  proxySocket?: { socketPath: string } | undefined;
  /**
   * Serve the daemon dashboard under `/dashboard/` (#2003, docs/adr/0015-daemon-dashboard.md):
   * where its static files come from, which listeners carry its routes, and its session limits.
   * Nothing is mounted unless the experimental `daemon-dashboard` flag is on, this is given and it
   * lists a listener: none is a default. Listing `main` refuses the start unless this daemon is
   * bound to loopback with no `trustedProxies`. With the flag off the option is not read.
   */
  dashboard?: DashboardOptions | undefined;
  /** `0` (the default) picks a free port; read the real one from `DaemonHandle.port`. */
  port?: number | undefined;
  methods?: MethodTable | undefined;
  /** Overridable so a test can close the agent-output batch window by hand. */
  batchMs?: number | undefined;
  /** The `mobile.invalidated` coalescing window, for a test. Default one second. */
  mobileIntervalMs?: number | undefined;
}

/**
 * The coordinator service's parts (#1881) a daemon's embedder supplies; the daemon adds the gateway's
 * on-behalf invocation over its own guarded method table.
 */
export interface CoordinatorServiceSource {
  journal: CoordinatorJournal;
  /** The `coordinator:` section in force, with its approvals. */
  config: () => (CoordinatorServiceConfig & { approvals?: CoordinatorApprovals | undefined }) | undefined;
  /** How sessions are opened. Absent: no agent, so a message starts no turn. */
  host?: (Omit<CoordinatorHostOptions, "transport"> & { transport?: CoordinatorToolTransport }) | undefined;
  updateIntervalMs?: number;
  cancelGraceMs?: number;
  /** Purge closed threads past `coordinator.retentionDays`. False on a `--read-only` daemon. Default true. */
  retention?: boolean;
  /**
   * Run watches and the turns they start (#1895) over this daemon's run-log feed (`source`). False on
   * a `--read-only` daemon. Default true.
   */
  watches?: boolean;
  retentionSweepMs?: number;
  summaryTimeoutMs?: number;
  /** How often a watch on a linked daemon polls it (#1900). Default 30 s. */
  linkedWatchPollMs?: number;
  /** The service's clock: deadlines, expiries and mandates are read against it. The system's by default. */
  clock?: Clock;
  /**
   * This daemon's project memory for the coordinator (#1905): set only when the `project-memory`
   * flag constructed the memory service. The daemon adds the credential check.
   */
  memory?: Omit<CoordinatorMemoryOptions, "holds"> | undefined;
  /**
   * One-off workflows (#2440): what a graph is checked against and how an approved one is started.
   * Used only with the incubating `one-off-workflows` flag on. The daemon adds the credential check.
   */
  oneOff?:
    | (Omit<CoordinatorOneOffOptions, "holds"> & {
        /**
         * What the daemon's own start of an approved graph (#2444) captures and records with. It is
         * admitted through `admissionRetries`, so without that, or without token authentication,
         * graphs can be checked and not run. `start` overrides it.
         */
        launch?: Pick<OneOffStartOptions, "generations" | "workflows"> | undefined;
      })
    | undefined;
  /**
   * The linked daemons the coordinator reaches (#1898): `coordinator.linkedDaemons`, each a remote
   * enrolled for the coordinator. Absent, or the incubating `coordinator-remote` flag off (#1908):
   * this daemon alone.
   */
  linkedDaemons?: LinkedDaemonsOptions | undefined;
}

export interface DaemonHandle {
  host: string;
  port: number;
  url: string;
  /** The WebSocket URL, when this daemon was given an engine feed to subscribe to. */
  socketUrl?: string | undefined;
  /** The ingress socket's path, when `tailnetIngress` or `proxySocket` was given. */
  ingressSocket?: string | undefined;
  /**
   * The dashboard's local network listener (#2015), when it is open: where a browser opens it,
   * the SHA-256 fingerprint of the certificate it serves, and the peer ranges it admits.
   */
  dashboardLan?: { url: string; fingerprint: string; peers: readonly string[] } | undefined;
  /** Stop transports and await dispatched method handlers, including disconnected callers. */
  close: () => Promise<void>;
  /**
   * Start no more eval trials and let go of those under way (#2474), present when experiments are
   * served. `close` does it too; call it first when their execution authority ends before that.
   */
  stopEvals?: (() => Promise<void>) | undefined;
  /** Bounded startup sweep; resolves only the original sealed credential, never a process owner. */
  recoverContinuations?: (() => Promise<void>) | undefined;
  /** The attention outbox (#475), when a push provider was given. Stopped by `close`. */
  mobileOutbox?: MobileOutbox | undefined;
}

const MAX_BODY_BYTES = 1_000_000;

/** The answer to a path no route serves. */
function notFound() {
  return { kind: "response", id: 0, ok: false, error: protocolError("PROTOCOL_METHOD", "not found") } as const;
}

async function readBody(req: IncomingMessage): Promise<string> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    const buf = chunk as Buffer;
    size += buf.length;
    if (size > MAX_BODY_BYTES) throw new Error("body too large");
    chunks.push(buf);
  }
  return Buffer.concat(chunks).toString("utf8");
}

function sendJson(res: ServerResponse, status: number, body: unknown, headers: Record<string, string> = {}): void {
  res.writeHead(status, { "content-type": "application/json", ...headers });
  res.end(JSON.stringify(resourceResponseForPublication(body)));
}

/** The response to a refused admission: the same envelope a method failure has, with a status. */
export function refusalOf(admission: Extract<Admission, { ok: false }>): {
  status: number;
  headers: Record<string, string>;
  body: ResponseMessage;
} {
  return {
    status: admission.status,
    headers: admission.status === 401 ? { "www-authenticate": 'Bearer realm="orrery"' } : {},
    body: { kind: "response", id: 0, ok: false, error: admission.error },
  };
}

/**
 * The operation check `dispatch` runs once the envelope parses and before the params do.
 * `exists` is whether the method table answers the method. It throws the refusal.
 */
export type AuthorizeOperation = (method: string, exists: boolean) => void;

/**
 * Run one request envelope through the method table; every failure becomes a response envelope.
 * With `authorize`, the caller's operation grant is checked before its params are validated.
 */
export async function dispatch(
  text: string,
  methods: MethodTable,
  ctx: MethodContext,
  authorize?: AuthorizeOperation,
): Promise<ResponseMessage> {
  const fail = (id: string | number, error: ProtocolError): ResponseMessage => ({
    kind: "response",
    id,
    ok: false,
    error,
  });
  const msg = parseMessage(text);
  if (!msg) return fail(0, protocolError("PROTOCOL_MESSAGE", "not a protocol message"));
  if (msg.kind !== "request")
    return fail(0, protocolError("PROTOCOL_MESSAGE", `expected a request, got a ${msg.kind}`));
  if (authorize) {
    try {
      authorize(msg.method, Object.hasOwn(methods, msg.method));
    } catch (e) {
      return fail(msg.id, isProtocolFault(e) ? e.toJSON() : describeError(e));
    }
  }
  const method = Object.hasOwn(methods, msg.method) ? methods[msg.method] : undefined;
  if (!method) return fail(msg.id, protocolError("PROTOCOL_METHOD", `unknown method '${msg.method}'`));
  const params = method.params.safeParse(msg.params ?? {});
  if (!params.success) {
    return fail(
      msg.id,
      protocolError("PROTOCOL_MESSAGE", `invalid params for '${msg.method}'`, { issues: params.error.issues }),
    );
  }
  try {
    return { kind: "response", id: msg.id, ok: true, result: await method.handle(params.data, ctx) };
  } catch (e) {
    // A `ProtocolFault` already *is* the error half of a response - it carries one of the
    // protocol-only codes, which `describeError` (whose vocabulary is `OrreryErrorCode`) would
    // flatten to `INTERNAL`. Everything else goes the way it always did.
    return fail(msg.id, isProtocolFault(e) ? e.toJSON() : describeError(e));
  }
}

/** The loopback mode's principal sees everything, so it never resolves a resource. */
const NO_RESOURCES: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};

/** How many times a revision read observes a busy run before reporting it unsettled. */
const OBSERVATION_ATTEMPTS = 3;
/** The history moved while it was being observed: retryable, and never a refusal. */
function unsettledObservation(error: unknown): boolean {
  if (!isOrreryError(error) || error.code !== "RUN_STATE") return false;
  const reason = error.details?.reason;
  return reason === "observation-changed" || reason === "revision-observation-uncertain";
}

export async function startDaemon(opts: DaemonOptions): Promise<DaemonHandle> {
  const host = opts.host ?? "127.0.0.1";
  // Before anything is built: an unsafe or absent policy is a refusal to start, not a warning.
  validateDeployment(opts.auth, host);
  const auth = opts.auth;
  if (opts.tailnetIngress && opts.proxySocket)
    throw new DaemonSecurityError("the tailnet ingress and the proxy socket are one listener: give one of them");
  const ingressOpts: (TailnetIngressProfile & { socketPath: string }) | undefined = opts.tailnetIngress
    ? { socketPath: opts.tailnetIngress.socketPath, appCapability: opts.tailnetIngress.appCapability }
    : opts.proxySocket
      ? { socketPath: opts.proxySocket.socketPath, label: "proxy socket" }
      : undefined;
  if (ingressOpts) validateIngress(auth, ingressOpts);
  // Resolved before a listener opens, so a malformed option, or one that lists a main listener
  // that is not loopback-only, refuses the start. `undefined` with the `daemon-dashboard` flag
  // off or no option: then no listener carries a dashboard route.
  const dashboard = dashboardMount(opts.dashboard, {
    main: { host, trustedProxies: auth.mode === "token" ? (auth.trustedProxies ?? []) : [] },
    // The proxy socket (#1863) carries no dashboard route: only a real tailnet ingress does.
    tailnetIngress: opts.tailnetIngress !== undefined,
  });
  // A browser session is made from a credential (#2006), so the dashboard needs token mode.
  if (dashboard?.listeners.size && auth.mode !== "token")
    throw new DaemonSecurityError(
      "the dashboard signs browsers in with a credential, so it needs token authentication",
    );
  const identity = opts.identity ?? (opts.workspaceId ? createDaemonIdentity(opts.workspaceId) : undefined);
  if (identity && opts.workspaceId && identity.workspaceId !== opts.workspaceId)
    throw new OrreryError("CONFIG_INVALID", "daemon identity does not match its workspace");
  const runtimeTarget = RuntimeMaintenanceTargetSchema.safeParse({ ...identity, processId: process.pid });
  const runtime = auth.mode === "token" && runtimeTarget.success ? opts.runtimeIdle : undefined;
  const maintenance = new Maintenance(
    opts.maintenanceToken,
    opts.admissionFile,
    runtime && identity
      ? {
          activity: runtime.activity,
          target: { ...identity, processId: process.pid },
          unfinished: async () => {
            const ids = await runtime.orchestrator.listRuns();
            // An oversized or failed inventory cannot establish quiescence.
            if (ids.length > 4096) return { unfinished: [], truncated: true };
            const unfinished: import("@orrery/protocol").RuntimeDrainResult["unfinished"] = [];
            for (const runId of ids) {
              const { status } = await runtime.orchestrator.getSummary(runId);
              if (status === "completed" || status === "failed" || status === "cancelled") continue;
              const group = unfinished.find((entry) => entry.status === status);
              if (group) group.count++;
              else unfinished.push({ status, count: 1 });
            }
            return { unfinished, truncated: false };
          },
        }
      : undefined,
    opts.newAdmissionOpen,
    opts.existingWorkOpen,
  );
  const ctx: MethodContext = {
    ...(identity ? { identity } : {}),
    processId: process.pid,
    maintenance,
    orreryVersion: opts.orreryVersion,
    storeDir: opts.storeDir,
    deployment: opts.deployment,
    store: opts.store,
    capabilities: opts.capabilities,
    reads: opts.reads,
    workflowInputs: opts.workflowInputs,
    requestSubmissions: auth.mode === "token" ? opts.requestSubmissions : undefined,
    admissionRetries: auth.mode === "token" ? opts.admissionRetries : undefined,
    continuationAdmissions: auth.mode === "token" ? opts.continuationAdmissions : undefined,
    operatorCommands: auth.mode === "token" ? opts.operatorCommands : undefined,
    submissionWorkspaceId: opts.submissionWorkspaceId,
    source: opts.source,
    liveInputs: opts.liveInputs,
    planSource: opts.planSource,
    control: opts.control,
    planControl: opts.planControl,
    agents: opts.agents,
    config: opts.config,
  };
  const boundOrchestrator = runtime?.orchestrator;
  const boundModels = {
    requests: ctx.requestSubmissions,
    admissions: ctx.admissionRetries,
    continuations: ctx.continuationAdmissions,
    control: ctx.control,
  };
  if (runtime)
    runtime.activity.bind(
      () => {
        const orchestrator = runtime.orchestrator;
        const requests = ctx.requestSubmissions;
        const admissions = ctx.admissionRetries;
        const continuations = ctx.continuationAdmissions;
        const available =
          runtime.available &&
          runtime.orchestrator === boundOrchestrator &&
          runtime.workspaceId === identity?.workspaceId &&
          runtime.port.instanceId === identity?.instanceId &&
          auth.mode === "token" &&
          runtime.matchesAuthentication(auth.credentials, auth.ownership) &&
          ctx.source === orchestrator &&
          ctx.requestSubmissions === boundModels.requests &&
          ctx.admissionRetries === boundModels.admissions &&
          ctx.continuationAdmissions === boundModels.continuations &&
          ctx.control === boundModels.control &&
          orchestrator.runtimeActivity === runtime.activity &&
          orchestrator.liveInput === runtime &&
          ctx.liveInputs === runtime.port &&
          runtime.port.runtimeActivity === runtime.activity &&
          !!requests &&
          requests.runtimeActivity === runtime.activity &&
          requests.executionOrchestrator === orchestrator &&
          !!admissions &&
          admissions.runtimeActivity === runtime.activity &&
          admissions.executionOrchestrator === orchestrator &&
          !!continuations &&
          continuations.runtimeActivity === runtime.activity &&
          continuations.executionOrchestrator === orchestrator &&
          continuations.executionRuntime === runtime &&
          ctx.control?.executionOrchestrator === orchestrator;
        return {
          available,
          active: [
            ...(orchestrator.attachedExecutionCount ? ["execution" as const] : []),
            ...(runtime.port.pendingCount ? ["callback" as const] : []),
            ...(runtime.originCount || orchestrator.leaseActivityCount ? ["renewal" as const] : []),
            ...(continuations?.taskCount ? ["continuation" as const] : []),
          ],
        };
      },
      () => maintenance.existingWorkClosed(),
    );
  // A daemon without a store serves `hello` alone, and says so in `hello.methods`: a read
  // method it cannot answer is an unknown method, not a method that fails.
  const authorizer = new Authorizer(
    auth.mode === "token"
      ? {
          currentPrincipal: (principal) => {
            if (!principal.credentialId) throw authRequired();
            const current = auth.credentials.current(principal.credentialId);
            if (!current.ok) throw authInvalid();
            return current.principal;
          },
          resolver: auth.resolver,
          ownership: auth.ownership,
          audit: auth.audit,
          admissions: auth.admissions ?? ctx.source,
        }
      : {
          currentPrincipal: (principal) => principal,
          resolver: NO_RESOURCES,
          ownership: new OwnershipStore(),
          audit: auth.audit,
          admissions: ctx.source,
        },
  );
  if (opts.reads && typeof opts.reads.inputRevisionActionId === "function" && auth.mode === "token") {
    const reads = opts.reads;
    ctx.inputRevisionRestrictions = async (invocation, inputs, revisionRunIds) => {
      const bound = principalOf(invocation);
      const credentialId = bound?.principal.credentialId;
      if (!credentialId) throw authRequired();
      const principal = () => {
        const current = auth.credentials.current(credentialId);
        if (!current.ok) throw authInvalid();
        if (
          current.principal.id !== bound.principal.id ||
          current.principal.credentialId !== credentialId ||
          !holds(current.principal, "runs.read")
        )
          throw authForbidden();
        return current.principal;
      };
      const authority = () => {
        const current = principal();
        return JSON.stringify({ permissions: [...current.permissions].sort(), scope: current.scope });
      };
      const original = authority();
      const visibility = new Map<string, boolean>();
      for (const runId of new Set([...inputs.map((input) => input.runId), ...revisionRunIds]))
        visibility.set(runId, await authorizer.runs.allows(principal(), runId));
      const recheck = async () => {
        if (authority() !== original) throw authForbidden();
        for (const [runId, allowed] of visibility)
          if ((await authorizer.runs.allows(principal(), runId)) !== allowed) throw authForbidden();
        if (authority() !== original) throw authForbidden();
      };
      const projected = [];
      for (const input of inputs) {
        // Filter before any private pin lookup. An authorization change during this or a
        // later boundary/discovery read refuses the complete result, including metadata.
        if (!visibility.get(input.runId)) continue;
        if (authority() !== original || !(await authorizer.runs.allows(principal(), input.runId)))
          throw authForbidden();
        // A phone gate's marker (#476, 2.172) comes from the same pinned lookup, never a second.
        const found: { phoneGate?: (typeof input)["phoneGate"] } = {};
        const actionId = await reads.inputRevisionActionId(input, found);
        projected.push({
          ...input,
          ...(actionId === undefined ? {} : { revisionActionId: actionId }),
          ...(found.phoneGate ? { phoneGate: found.phoneGate } : {}),
        });
      }
      await recheck();
      return { inputs: projected, recheck };
    };
  }

  if (opts.admissionExecutionSource && auth.mode === "token") {
    const source = opts.admissionExecutionSource;
    ctx.admissionExecution = async (invocation, runId) => {
      const bound = principalOf(invocation);
      const credentialId = bound?.principal.credentialId;
      if (!credentialId) throw authRequired();
      const check = async () => {
        const current = auth.credentials.current(credentialId);
        if (!current.ok) throw authInvalid();
        if (current.principal.id !== bound.principal.id || !holds(current.principal, "runs.read"))
          throw authForbidden();
        if (!(await authorizer.runs.allows(current.principal, runId))) throw authForbidden();
      };
      await check();
      const projection = await source(runId);
      await check();
      return projection === undefined ? undefined : AdmissionExecutionViewSchema.parse(projection);
    };
  }
  if (opts.revisionSources && identity && ctx.control && auth.mode === "token") {
    const sources = opts.revisionSources;
    const accessFor = (invocation: MethodContext) => {
      const bound = principalOf(invocation);
      const credentialId = bound?.principal.credentialId;
      if (!credentialId) throw authRequired();
      const principalId = bound.principal.id;
      const currentPrincipal = async () => {
        const current = auth.credentials.current(credentialId);
        if (!current.ok) throw authInvalid();
        if (current.principal.id !== principalId || current.principal.credentialId !== credentialId)
          throw authForbidden();
        return current.principal;
      };
      return {
        currentPrincipal,
        access: revisionAccess({ workspaceId: identity.workspaceId, principalId, currentPrincipal, authorizer }),
      };
    };
    ctx.revisionInputs = async (invocation) => {
      const { access } = accessFor(invocation);
      return { service: sources.services.forAccess(access), access };
    };
    /* A revision read observes a run's whole history and checks it is unchanged after. A run
       that is busy appending (a running agent step) moves under it, which is a fact about
       timing, not a failure (#1213): observe it again a few times before giving up. */
    const settledBoundaries = async (runId: string) => {
      for (let attempt = 1; ; attempt++) {
        try {
          return await sources.readBoundaries(runId);
        } catch (error) {
          if (attempt >= OBSERVATION_ATTEMPTS || !unsettledObservation(error)) throw error;
        }
      }
    };
    ctx.revisionBoundaries = async (invocation, runId) => {
      const { currentPrincipal } = accessFor(invocation);
      const visible = async () => {
        const current = await currentPrincipal();
        return (
          holds(current, "runs.read") &&
          holds(current, "inputs.answer") &&
          holds(current, "runs.control") &&
          (await authorizer.runs.allows(current, runId))
        );
      };
      // inputs.list still filters inaccessible rows normally. Optional enrichment must not
      // turn an unowned row into an exception (or read its protected boundary first).
      if (!(await visible())) return [];
      let boundaries;
      try {
        boundaries = await settledBoundaries(runId);
      } catch (error) {
        // An active interpreter can own the fence, or keep appending past every attempt to
        // observe it still. Absence of this optional projection makes no claim about revision
        // acceptance; unexpected store/auth failures surface.
        if (isOrreryError(error) && (error.code === "RUN_LEASED" || unsettledObservation(error))) return [];
        throw error;
      }
      return (await visible()) ? boundaries : [];
    };
    ctx.pendingRevisionDiscovery = async (invocation, runIds) => {
      const { currentPrincipal, access } = accessFor(invocation);
      const visible = async (runId?: string) => {
        const current = await currentPrincipal();
        if (!holds(current, "runs.read")) throw authForbidden();
        return runId === undefined || (await authorizer.runs.allows(current, runId));
      };
      await visible();
      if (!runIds.length) return { items: [], incomplete: true, reason: "run-scope-required" };
      // Reading summaries cannot materialize text, even for a caller that may separately
      // fetch it. Retry/service authority remains pinned to the original invocation.
      const service = sources.services.forAccess({
        ...access,
        read: async (runId) => {
          await access.read(runId);
          return { content: false, mutate: false };
        },
      });
      const items: PendingRevisionSummary[] = [];
      const omissions = new Map<string, "limit" | "boundary-unavailable">();
      const omitted = (runId: string, reason: "limit" | "boundary-unavailable") => {
        if (reason === "limit" || !omissions.has(runId)) omissions.set(runId, reason);
      };
      let inspected = 0;
      for (const runId of runIds) {
        // An inaccessible run contributes neither candidates, counts nor omission reasons.
        if (!(await visible(runId))) continue;
        let boundaries;
        try {
          boundaries = await settledBoundaries(runId);
        } catch (error) {
          // A run still being written is not a failed refresh (#1213): it is reported as an
          // omission, so the client says part of the list is unavailable instead of failing.
          if (isOrreryError(error) && (error.code === "RUN_LEASED" || unsettledObservation(error))) {
            if (await visible(runId)) omitted(runId, "boundary-unavailable");
            continue;
          }
          throw error;
        }
        if (!(await visible(runId))) continue;
        const candidates = new Map<string, PendingRevisionTarget[]>();
        for (const boundary of boundaries) {
          if (boundary?.currentRevisionId === undefined) continue;
          const target = PendingRevisionTargetSchema.safeParse({
            runId: boundary.target?.runId,
            revisionId: boundary.currentRevisionId,
            destinationId: boundary.target?.destinationId,
            attemptId: boundary.attemptId,
          });
          if (!target.success || target.data.runId !== runId) {
            omitted(runId, "boundary-unavailable");
            continue;
          }
          const matching = candidates.get(target.data.destinationId) ?? [];
          if (!matching.length && candidates.size >= INPUTS_REVISION_ITEM_LIMIT + 1) {
            omitted(runId, "limit");
            continue;
          }
          if (matching.length < 2) matching.push(target.data);
          candidates.set(target.data.destinationId, matching);
        }
        for (const matching of candidates.values()) {
          if (matching.length !== 1) {
            omitted(runId, "boundary-unavailable");
            continue;
          }
          if (inspected >= INPUTS_REVISION_ITEM_LIMIT) {
            omitted(runId, "limit");
            break;
          }
          const target = matching[0]!;
          if (!(await visible(runId))) break;
          inspected++;
          let pending;
          try {
            pending = await service.readPending(target);
          } catch (error) {
            // Losing the fence or a concurrently superseded destination is incomplete
            // discovery, never an invented empty/accepted history. Journal/auth faults
            // are deliberately not folded into successful omission.
            if (isOrreryError(error) && ["RUN_LEASED", "REVISION_STALE"].includes(error.code)) {
              if (await visible(runId)) omitted(runId, "boundary-unavailable");
              continue;
            }
            if (isOrreryError(error) && error.code === "RUN_NOT_FOUND" && !(await visible(runId))) break;
            throw error;
          }
          if (!(await visible(runId))) break;
          if (pending.state === "superseded") {
            omitted(runId, "boundary-unavailable");
            continue;
          }
          const summary = PendingRevisionSummarySchema.safeParse({
            target: pending.target,
            expectedRevision: pending.expectedRevision,
            state: pending.state,
            ...(pending.unavailableReason ? { unavailableReason: pending.unavailableReason } : {}),
          });
          if (summary.success) items.push(summary.data);
          else omitted(runId, "boundary-unavailable");
        }
      }
      const authorized: PendingRevisionSummary[] = [];
      for (const item of items) if (await visible(item.target.runId)) authorized.push(item);
      let reason: "limit" | "boundary-unavailable" | undefined;
      for (const [runId, omission] of omissions)
        if ((await visible(runId)) && (reason === undefined || omission === "limit")) reason = omission;
      await visible();
      return PendingRevisionsDiscoverySchema.parse(
        reason ? { items: authorized, incomplete: true, reason } : { items: authorized, incomplete: false },
      );
    };
  }
  if (ctx.requestSubmissions && ctx.submissionWorkspaceId && auth.mode === "token") {
    const workspaceId = ctx.submissionWorkspaceId;
    ctx.requestSubmissionAuthority = async (invocation) => {
      const bound = principalOf(invocation);
      const actor = invocation.mutationActor;
      if (!bound || !actor || !bound.principal.credentialId) throw authRequired();
      const credentialId = bound.principal.credentialId;
      return submissionAuthority({
        workspaceId,
        actor,
        authorizer,
        principal: async () => {
          const current = auth.credentials.current(credentialId);
          if (!current.ok) throw authInvalid();
          return current.principal;
        },
      });
    };
  }
  if (ctx.admissionRetries && ctx.submissionWorkspaceId && auth.mode === "token") {
    const workspaceId = ctx.submissionWorkspaceId;
    ctx.admissionAuthorities = async (invocation) => {
      const bound = principalOf(invocation);
      // Read calls have no mutationActor, so bind a verified actor from the authenticated context.
      if (!bound?.principal.credentialId) throw authRequired();
      const credentialId = bound.principal.credentialId;
      const actor = { principalId: bound.principal.id, credentialId };
      const principal = async () => {
        const current = auth.credentials.current(credentialId);
        if (!current.ok) throw authInvalid();
        return current.principal;
      };
      return {
        principalId: actor.principalId,
        workspaceId,
        executionAuthority: invocation.executionResumeAuthority,
        check: async () => {
          if (!holds(await principal(), "runs.start")) throw authForbidden();
        },
        request: async () => submissionAuthority({ workspaceId, actor, authorizer, principal }),
        direct: async () => directAdmissionAuthority({ workspaceId, actor, authorizer, principal }),
      };
    };
  }
  if (ctx.operatorCommands && ctx.submissionWorkspaceId && auth.mode === "token") {
    const workspaceId = ctx.submissionWorkspaceId;
    ctx.operatorCommandAuthority = async (invocation, permission) => {
      const bound = principalOf(invocation);
      const credentialId = bound?.principal.credentialId;
      if (!bound || !credentialId) throw authRequired();
      const principalId = bound.principal.id;
      return {
        principalId,
        workspaceId,
        authorize: async (command) => {
          const current = auth.credentials.current(credentialId);
          if (!current.ok) throw authInvalid();
          const runId = (command as { runId?: unknown } | undefined)?.runId;
          if (
            current.principal.id !== principalId ||
            !holds(current.principal, permission) ||
            typeof runId !== "string" ||
            !(await authorizer.runs.allows(current.principal, runId))
          )
            throw authForbidden();
        },
      };
    };
  }
  if (ctx.continuationAdmissions && ctx.submissionWorkspaceId && auth.mode === "token") {
    const workspaceId = ctx.submissionWorkspaceId;
    ctx.continuationAccess = async (invocation) => {
      const bound = principalOf(invocation);
      const credentialId = bound?.principal.credentialId;
      if (!credentialId) throw authRequired();
      return {
        workspaceId,
        authorizer,
        executionAuthority: invocation.executionResumeAuthority,
        current: async () => {
          const current = auth.credentials.current(credentialId);
          if (!current.ok) throw authInvalid();
          return current.principal;
        },
      };
    };
  }
  if (opts.secretsSource) {
    const model = new SecretsReadModel(opts.secretsSource);
    // The principal as it is now: a credential is re-read at each call, so a revoked or
    // narrowed grant stops showing what it no longer covers.
    const current = (invocation: MethodContext): Principal => {
      const bound = principalOf(invocation);
      if (!bound) throw authRequired();
      if (auth.mode !== "token") return bound.principal;
      const credentialId = bound.principal.credentialId;
      if (!credentialId) throw authRequired();
      const latest = auth.credentials.current(credentialId);
      if (!latest.ok) throw authInvalid();
      if (latest.principal.id !== bound.principal.id || !holds(latest.principal, "secrets.read")) throw authForbidden();
      return latest.principal;
    };
    ctx.secretsRead = {
      list: async (invocation) => model.list(current(invocation)),
      check: (params, invocation) => model.check(current(invocation), params.id),
    };
  }
  if (opts.judgeStatusSource) {
    const source = opts.judgeStatusSource;
    // Who may see the judge's key reference: the same boundary as `secrets.check`.
    const secretsModel = opts.secretsSource ? new SecretsReadModel(opts.secretsSource) : undefined;
    /** The caller as it is now: a revoked or narrowed credential stops answering. */
    const current = (invocation: MethodContext): Principal => {
      const bound = principalOf(invocation);
      if (!bound) throw authRequired();
      if (auth.mode !== "token") return bound.principal;
      const credentialId = bound.principal.credentialId;
      if (!credentialId) throw authRequired();
      const latest = auth.credentials.current(credentialId);
      if (!latest.ok) throw authInvalid();
      if (latest.principal.id !== bound.principal.id || !holds(latest.principal, "config.read")) throw authForbidden();
      return latest.principal;
    };
    ctx.judgeStatus = async (invocation) => {
      const before = current(invocation);
      const config = source.config();
      const credential = (config?.review?.plainRules?.judge as { credential?: unknown } | undefined)?.credential;
      // The key is probed only for a caller who may see that reference; otherwise it is withheld unprobed.
      const sees = (principal: Principal) =>
        typeof credential === "string" && secretsModel !== undefined && secretsModel.sees(principal, credential);
      const mayProbe = sees(before);
      const budget = await source.budget();
      // Authorized again immediately before the probe: a caller revoked or narrowed during the
      // budget read causes no secret-specific inspection at all.
      const probe = mayProbe && sees(current(invocation));
      const key: JudgeKeyState = probe ? await (source.key ?? judgeKeyStatus)(config) : "withheld";
      // Again after the awaits, before anything is answered: the caller, its permission, its
      // secret visibility and its grants as they are now.
      const after = current(invocation);
      const visible = probe && sees(after);
      return judgeStatus({
        config,
        key: visible ? key : "withheld",
        auth:
          auth.mode === "token"
            ? { mode: "token", principal: after.id, principals: auth.credentials.currentForPrincipal(after.id) }
            : { mode: "loopback" },
        budget,
        machine: source.machine,
      });
    };
  }
  if (opts.remotesSource) ctx.remotes = remotesModel(opts.remotesSource);
  if (opts.memorySource) ctx.memory = memoryModel(opts.memorySource);
  const usage = opts.usageSource && new UsageModel(opts.usageSource);
  if (usage) ctx.usage = usage;
  // The mobile command surface (#476, protocol 2.124) is served only beside the read facade, with
  // the control model and #474's keyed operator commands it routes answer and cancel through.
  const mobileServed = Boolean(
    opts.devicesSource && opts.operatorSources?.leases && ctx.reads && identity && auth.mode === "token",
  );
  const mobileCommandsServed =
    mobileServed &&
    ctx.control !== undefined &&
    ctx.submissionWorkspaceId !== undefined &&
    ctx.operatorCommands !== undefined;
  const pushFile = opts.devicesSource?.pushFile;
  const outboxFile =
    opts.devicesSource?.outboxFile ?? (pushFile ? join(dirname(pushFile), MOBILE_OUTBOX_FILE) : undefined);
  let mobileOutbox: MobileOutbox | undefined;
  if (opts.devicesSource && identity && auth.mode === "token") {
    const credentials = auth.credentials;
    // The caller as it is now, re-read at each check: a credential revoked or narrowed while a
    // call waited for the registry lock changes nothing.
    const latest = (invocation: MethodContext): Principal => {
      const bound = principalOf(invocation);
      const credentialId = bound?.principal.credentialId;
      if (!bound || !credentialId) throw authRequired();
      const check = credentials.current(credentialId);
      if (!check.ok) throw authInvalid();
      if (check.principal.id !== bound.principal.id) throw authForbidden();
      return check.principal;
    };
    ctx.devices = {
      model: new DevicesModel({
        registry: opts.devicesSource.registry,
        credentials,
        workspaceId: identity.workspaceId,
        pushFile: opts.devicesSource.pushFile,
        audit: auth.audit,
        commands: mobileCommandsServed,
        ...(pushFile && outboxFile ? { pushHealth: () => readPushHealth(pushFile, outboxFile) } : {}),
      }),
      admin: (invocation) => {
        const recheck = (): Principal => {
          const principal = latest(invocation);
          if (!holds(principal, "devices.manage")) throw authForbidden();
          return principal;
        };
        const principal = recheck();
        return { principalId: principal.id, credentialId: principal.credentialId, recheck: () => void recheck() };
      },
      pairing: (invocation) => {
        const recheck = (): Principal => {
          const principal = latest(invocation);
          if (!holdsMobile(principal, "mobile.pair")) throw authForbidden();
          return principal;
        };
        const principal = recheck();
        return { credentialId: principal.credentialId!, recheck: () => void recheck() };
      },
    };
  }
  // The mobile read facade (#472): with the devices source (so only with the flag on), and only
  // when this daemon has what the facade reads: the operator read sources with a lease store,
  // and the read model behind `inputs.list`.
  const mobileReads = ctx.reads;
  const mobileLeases = opts.operatorSources?.leases;
  if (opts.devicesSource && opts.operatorSources && mobileLeases && mobileReads && identity && auth.mode === "token") {
    // Each listed row is already one the device may read. A durable gate's phone-gate marker
    // (#476, 2.172) is read from the definition its run pinned; the facade and the answer handler
    // decide whether this device may use it.
    const withPhoneGates = async (result: InputsListResult): Promise<InputsListResult> => {
      const inputs = [];
      for (const input of result.inputs) {
        const phoneGate = await mobileReads.inputPhoneGate(input);
        inputs.push(phoneGate ? { ...input, phoneGate } : input);
      }
      return { ...result, inputs };
    };
    const sources = opts.operatorSources;
    // To read, never to act: a run that borrows its readers is visible, and nothing more.
    const allowsRun = (principal: Principal, runId: string) => authorizer.runs.allows(principal, runId, "read");
    const authority = mobileDeviceAuthority({ credentials: auth.credentials, registry: opts.devicesSource.registry });
    const source = operatorMobileSource({
      target: identity,
      events: sources.events,
      leases: mobileLeases,
      allowsRun,
      inputs: async (scope) => withPhoneGates(await mobileReads.inputsList({}, scope)),
      artifactRun: sources.artifactRun,
      artifact: sources.artifact,
    });
    const addresses = pushFile ? new PushAddressBook(pushFile) : undefined;
    const pushNow = opts.devicesSource.push?.now;
    const devices = ctx.devices?.model;
    // The feed needs somewhere to push to: the socket, which exists only with an event feed.
    const watch = ctx.source !== undefined;
    // A run's files on a phone (#2548) need both flags.
    const filesServed = featureEnabled("remote-files");
    // Whether a device may answer a phone gate of a run (#476, protocol 2.172): exactly what a
    // `mobile.commandPrepare` of an answer checks first, so an item never offers what its
    // preparation would refuse for who the device is. Set once the command surface exists.
    let answersServed = false;
    const phoneGates = async (viewer: MobileViewer, runId: string): Promise<boolean> => {
      if (!answersServed || !viewer.confirmKey) return false;
      try {
        return await authorizer.runs.allows(deviceCommandPrincipal(viewer, "inputs.answer"), runId);
      } catch {
        return false;
      }
    };
    const facade = new MobileFacade({
      identity,
      protocol: PROTOCOL_VERSION,
      allowsRun,
      watch,
      commands: mobileCommandsServed,
      phoneGates,
      ...(devices ? { renew: (params, device) => devices.renew(params, device) } : {}),
      ...(filesServed ? { files: mobileFileLists(mobileReads.runFiles) } : {}),
      source,
    });
    const workspaceId = ctx.submissionWorkspaceId;
    const control = ctx.control;
    const operatorCommands = ctx.operatorCommands;
    const commands =
      mobileCommandsServed && workspaceId && control && operatorCommands
        ? new MobileCommands({
            facade,
            registry: opts.devicesSource.registry,
            workspaceId,
            audit: auth.audit,
            // Each command acts as the device's own credential, with exactly the permission its
            // kind needs within that credential's scope (`deviceCommandPrincipal`, the default):
            // never another credential of the person.
            handlers: operatorMobileCommandHandlers({
              workspaceId,
              // To act, not to read: a run that borrows its readers grants a restricted device nothing.
              allowsRun: (principal, runId) => authorizer.runs.allows(principal, runId),
              inputs: async (principal, runId) => {
                const visible = (id: string) => authorizer.runs.allows(principal, id, "read");
                return withPhoneGates(await mobileReads.inputsList({ runId }, { visible, artifactsVisible: visible }));
              },
              getState: (runId) => control.executionOrchestrator.getState(runId),
              control,
              commands: operatorCommands,
            }),
          })
        : undefined;
    answersServed = commands !== undefined;
    ctx.mobile = {
      facade,
      ...(commands ? { commands } : {}),
      ...(filesServed
        ? {
            files: new MobileFileMethods({
              facade,
              files: mobileReads.files,
              index: mobileReads.runFiles,
              allowsRun,
            }),
          }
        : {}),
      authority: (invocation) => authority.for(principalOf(invocation)?.principal),
      ...(watch
        ? {
            feed: {
              authority: (principal) => authority.for(principal),
              allows: (principal, method, params) => authorizer.allowsMobileInvalidation(principal, method, params),
            },
          }
        : {}),
      ...(addresses ? { push: new MobilePushRegistration({ addresses, now: pushNow }) } : {}),
    };
    // The attention outbox (#475): only with a provider to send through. It reads what waits
    // from the same projections `mobile.attention` answers from.
    const push = opts.devicesSource.push;
    if (push && addresses && outboxFile) {
      mobileOutbox = new MobileOutbox({
        file: outboxFile,
        registry: opts.devicesSource.registry,
        credentials: auth.credentials,
        addresses,
        provider: push.provider,
        attention: source.attention,
        allowsRun,
        changes: opts.source,
        now: push.now,
        tickMs: push.tickMs,
        boundary: push.boundary,
      });
    }
  }
  if (opts.peersSource && featureEnabled(PEER_COLLABORATION_FLAG)) {
    const source = opts.source;
    const run: PeersModelOptions["run"] =
      opts.peersSource.run ??
      (async (runId) => {
        // The engine's log reads take a limit (`EventRange`); a test source that ignores it still
        // answers with `run.created` first.
        const read = source?.eventsRange.bind(source) as
          ((id: string, range: { limit: number }) => Promise<OrreryEvent[]>) | undefined;
        const [first] = read ? await read(runId, { limit: 1 }) : [];
        return first?.type === "run.created" ? { parentRunId: first.payload.parentRunId } : undefined;
      });
    ctx.peers = peersModel({ ...opts.peersSource, run });
    if (opts.peerSteer) ctx.peerSteer = opts.peerSteer;
    if (identity) {
      const workspaceId = identity.workspaceId;
      ctx.peerBridge = peerBridgeModel({
        service: opts.peersSource.service,
        workspaceId,
        collaborationOf: async (rootRunId) => {
          const read = source?.eventsRange.bind(source) as
            ((id: string, range: { limit: number }) => Promise<OrreryEvent[]>) | undefined;
          const [first] = read ? await read(rootRunId, { limit: 1 }) : [];
          return first?.type === "run.created" ? first.payload.collaboration : undefined;
        },
        rootOf: async (runId) => {
          // Up the tree to its root; bounded, as a corrupt log must not loop.
          let current = runId;
          for (let depth = 0; depth < 64; depth += 1) {
            const found = await run(current);
            if (!found) return depth === 0 ? undefined : current;
            if (!found.parentRunId) return current;
            current = found.parentRunId;
          }
          return undefined;
        },
      });
    }
  }
  // The coordinator's gateway calls the guarded table as the thread's owner (#1881); the table is
  // built below, so the call is bound once it exists.
  let coordinatorInvoke: CoordinatorInvoke = async () => {
    throw new OrreryError("NOT_SUPPORTED", "the daemon is not ready");
  };
  let coordinatorCurrent: CoordinatorAuthorityCheck = () => false;
  let coordinatorMemoryHolds: CoordinatorMemoryAuthority = () => false;
  // Whether a thread owner's credential may write and start any workflow (#2445).
  let coordinatorOneOffHolds: (actor: MutationActor) => boolean = () => false;
  // The action gate (#1885): whether a person may act through the coordinator now, and the call an
  // approved action makes as its approver. Bound below with the table, like the reads.
  let coordinatorMayAct: CoordinatorActAuthority = () => false;
  // Whether a thread owner's credential is in force, still theirs, with `coordinator.use` (#1895).
  let coordinatorOwnerInForce: (actor: MutationActor) => boolean = () => false;
  // What decides which runs that credential may read, narrowed, as one string (#1895).
  let coordinatorGrantKey: (actor: MutationActor) => string | undefined = () => undefined;
  let coordinatorExecute: CoordinatorExecute = async () => {
    throw new OrreryError("NOT_SUPPORTED", "the daemon is not ready");
  };
  /** The start of an approved one-off workflow (#2444), through the admission `runs.admit` uses. */
  const oneOffStarter = (launch: Pick<OneOffStartOptions, "generations" | "workflows"> | undefined) => {
    const { admissionRetries: admissions, submissionWorkspaceId: workspaceId } = ctx;
    if (!launch || !admissions || !workspaceId || auth.mode !== "token") return undefined;
    return oneOffStart({
      ...launch,
      workspaceId,
      authorizer,
      admissions,
      admissionOpen: newAdmissionFence(maintenance),
      principal: async (approver) => {
        const current = approver.credentialId ? auth.credentials.current(approver.credentialId) : undefined;
        if (!current?.ok || current.principal.id !== approver.principalId) throw authInvalid();
        return current.principal;
      },
    });
  };
  let coordinatorService: CoordinatorService | undefined;
  if (opts.coordinatorSource && featureEnabled("coordinator")) {
    const source = opts.coordinatorSource;
    if ("service" in source) {
      const svc = source.service;
      const hostOptions = svc.host;
      // Project memory (#1905): this daemon's own service only, under the owner's current credential.
      const memory =
        svc.memory && featureEnabled("project-memory")
          ? new CoordinatorMemory({
              ...svc.memory,
              holds: (actor, permission) => coordinatorMemoryHolds(actor, permission),
            })
          : undefined;
      const oneOff =
        svc.oneOff && oneOffWorkflowsEnabled()
          ? new CoordinatorOneOff({
              ...svc.oneOff,
              start: svc.oneOff.start ?? oneOffStarter(svc.oneOff.launch),
              holds: (actor) => coordinatorOneOffHolds(actor),
            })
          : undefined;
      // Remote use (#1908): linked daemons, their watches and the app relay stay behind the
      // incubating `coordinator-remote` flag until the topology matrix (#1902) passes. Without it
      // the coordinator reaches this daemon only: its tools take no `daemon`, and no relay is offered.
      const linked =
        svc.linkedDaemons && featureEnabled("coordinator-remote") ? new LinkedDaemons(svc.linkedDaemons) : undefined;
      // The app relay (#1903, 2.90): beside the dialled links, on the same terms, reached through the
      // connection that offered it. Never under a dialled link's id.
      const relays =
        linked && svc.linkedDaemons
          ? new CoordinatorRelays({
              workspaceId: svc.linkedDaemons.workspaceId,
              reserved: () => linked.ids(),
            })
          : undefined;
      coordinatorService = new CoordinatorService({
        journal: svc.journal,
        config: svc.config,
        gateway: new CoordinatorGateway({
          invoke: (actor, method, params, thread, grants) => coordinatorInvoke(actor, method, params, thread, grants),
          current: (actor, method, grants) => coordinatorCurrent(actor, method, grants),
          approvals: () => svc.config()?.approvals,
          mandates: () => svc.config()?.mandates,
          memory,
          oneOff,
          oneOffMaxTurns: () => svc.config()?.oneOffMaxTurns,
          mayAct: (actor, method) => coordinatorMayAct(actor, method),
          execute: (approver, method, params, via, due, draftInstance, writeCheck) =>
            coordinatorExecute(approver, method, params, via, due, draftInstance, writeCheck),
          ownerInForce: (actor) => coordinatorOwnerInForce(actor),
          carriedOn: (credentialId) =>
            auth.mode === "token" ? auth.credentials.carriedOn(credentialId) : credentialId,
          grantKey: (actor) => coordinatorGrantKey(actor),
          watches: () => svc.watches !== false && opts.source !== undefined,
          ...(linked
            ? {
                // Each link as the asking principal may use it: only their own (#1899, ADR 0014).
                linkedDaemons: async (actor) => {
                  const rows = [
                    ...(await linked.list(actor.principalId)),
                    ...(relays ? await relays.list(actor.principalId) : []),
                  ];
                  return rows.slice(0, LINKED_DAEMONS_MAX);
                },
                // Routing (#1899): each routed call on a verified connection of its own, for the
                // thread's owner, who must have enrolled the link (or offered the relay, #1903).
                linked: {
                  ids: (owner) => [...linked.ids(), ...(relays ? relays.ids(owner) : [])],
                  enrolledBy: (id) => (relays?.has(id) ? relays.offeredBy(id) : linked.enrolledBy(id)),
                  session: (id, owner, use) =>
                    relays?.has(id) ? relays.session(id, owner, use) : linked.session(id, owner, use),
                },
              }
            : {}),
        }),
        ...(opts.source ? { watchSource: opts.source } : {}),
        ...(svc.watches !== undefined ? { watches: svc.watches } : {}),
        memory,
        ...(hostOptions
          ? {
              host: new CoordinatorHost({
                ...hostOptions,
                transport: hostOptions.transport ?? inProcessToolTransport(),
              }),
            }
          : {}),
        ...(svc.updateIntervalMs !== undefined ? { updateIntervalMs: svc.updateIntervalMs } : {}),
        ...(svc.cancelGraceMs !== undefined ? { cancelGraceMs: svc.cancelGraceMs } : {}),
        ...(svc.retention !== undefined ? { retention: svc.retention } : {}),
        ...(svc.retentionSweepMs !== undefined ? { retentionSweepMs: svc.retentionSweepMs } : {}),
        ...(svc.summaryTimeoutMs !== undefined ? { summaryTimeoutMs: svc.summaryTimeoutMs } : {}),
        ...(svc.linkedWatchPollMs !== undefined ? { linkedWatchPollMs: svc.linkedWatchPollMs } : {}),
        ...(svc.clock !== undefined ? { clock: svc.clock } : {}),
      });
      ctx.coordinator = coordinatorService;
      if (relays) ctx.coordinatorRelays = relays;
      // 2.104 (#1890): the thread as a principal participant, over the one peer service, with both
      // flags on and only where the peers model is mounted (the peer flag, a peer service).
      if (ctx.peers && opts.peerPrincipalSource && opts.peersSource && peerParticipationEnabled()) {
        const peers = ctx.peers;
        const journal = svc.journal;
        const bound = opts.peerPrincipalSource.groupBound;
        ctx.principalPeers = principalPeersModel({
          service: opts.peersSource.service,
          scopeOf: (runId) => peers.scopeOf(runId),
          threadOwner: async (threadId) => {
            const thread = (await journal.state(threadId)).thread;
            return thread && thread.status === "open" && !thread.purgedAt ? thread.owner : undefined;
          },
          ...(bound ? { groupBound: bound } : {}),
        });
      }
    } else ctx.coordinator = "model" in source ? source.model : stubCoordinatorModel(source);
  }
  if (opts.triggersSource && featureEnabled("feedback-triggers"))
    ctx.triggers = triggersModel({ source: opts.triggersSource });
  /** Whether the caller holds every one of `permissions` now, on its credential as it stands at this call. */
  const holdsNow = (invocation: MethodContext, ...permissions: Permission[]): boolean => {
    const bound = principalOf(invocation);
    if (!bound) return false;
    const all = (p: Principal) => permissions.every((permission) => holds(p, permission));
    if (auth.mode !== "token") return all(bound.principal);
    const latest = bound.principal.credentialId ? auth.credentials.current(bound.principal.credentialId) : undefined;
    return !!latest?.ok && latest.principal.id === bound.principal.id && all(latest.principal);
  };
  if (opts.triggersControlSource && featureEnabled("feedback-triggers")) {
    ctx.triggersControl = triggersControl(opts.triggersControlSource);
    ctx.mayManageTriggers = (invocation) => holdsNow(invocation, "triggers.manage");
  }
  if (opts.evalsSource && featureEnabled(EVALS_FLAG)) {
    const current = (actor: MutationActor): Principal | undefined => {
      if (auth.mode !== "token") return actor.principalId === LOCAL_PRINCIPAL.id ? LOCAL_PRINCIPAL : undefined;
      const latest = actor.credentialId ? auth.credentials.current(actor.credentialId) : undefined;
      return latest?.ok && latest.principal.id === actor.principalId ? latest.principal : undefined;
    };
    const service = new EvalsService(opts.evalsSource, {
      writable: ctx.control !== undefined,
      current,
      attributeRun: async (runId, principalId) => {
        const { ownership } = authorizer.runs;
        ownership.record(runId, principalId);
        await ownership.flush(runId);
        if (ownership.owner(runId) !== principalId)
          throw new OrreryError("INTERNAL", "run ownership could not be persisted; execution was not started");
      },
      admissionClosed: () => maintenance.admissionClosed(),
    });
    const { config } = ctx;
    const suites = config && new EvalSuitesService(opts.evalsSource, service, config);
    ctx.evals = { service, ...(suites ? { suites } : {}), current };
  }
  if (opts.intakeSource && featureEnabled("feedback-triggers"))
    ctx.intake = intakeModel({
      source: opts.intakeSource,
      // Feedback text needs `triggers.read` and `artifacts.read`, as the caller's credential stands
      // now: asked before anything is read and again just before the text is answered.
      mayReadPayload: (invocation) => holdsNow(invocation, "triggers.read", "artifacts.read"),
    });
  // A person's own views (#1967): only with the flag on, and only where a caller is a principal,
  // since a view belongs to the credential's principal. Constructing the journal and the service
  // touches nothing on disk: `ui-views` appears with the first save. A daemon without a control
  // model (`--read-only`) reads views and writes none.
  if (featureEnabled("agent-ui") && auth.mode === "token" && ctx.reads) {
    const source =
      opts.uiViewSource ?? (opts.storeDir ? { journal: new JsonlUiViewJournal(opts.storeDir) } : undefined);
    if (source) {
      ctx.ui = new UiViewService({ ...source, readOnly: source.readOnly ?? !ctx.control });
      ctx.ui.start();
      // A view's data (#1968): each binding is read by calling the guarded table again as the
      // caller. `methods` is built below, after this context, so it is read at each call.
      ctx.uiData = {
        views: ctx.ui,
        limiter: new UiDataRateLimiter(),
        access: uiDataAccess({
          base: ctx,
          methods: () => methods,
          authorizer,
          current: (principal) => {
            if (!principal.credentialId) throw authRequired();
            const latest = auth.credentials.current(principal.credentialId);
            if (!latest.ok) throw authInvalid();
            return latest.principal;
          },
        }),
      };
    }
  }
  if (opts.hooksSource && featureEnabled("hooks")) {
    // The owner's acts (#1944) only beside `control`: a --read-only daemon reads hooks, never acts.
    const { acts, onModel, onOperator: _onOperator, ...reads } = opts.hooksSource;
    ctx.hooks = hooksModel(ctx.control && acts ? { ...reads, acts } : reads);
    onModel?.(ctx.hooks);
    if (ctx.hooks.acting)
      ctx.hookActor = (invocation) => {
        const bound = principalOf(invocation);
        if (!bound) throw authRequired();
        let principal = bound.principal;
        if (auth.mode === "token") {
          // The caller as it is now: a revoked or narrowed credential stops acting.
          const credentialId = principal.credentialId;
          if (!credentialId) throw authRequired();
          const latest = auth.credentials.current(credentialId);
          if (!latest.ok) throw authInvalid();
          if (latest.principal.id !== principal.id) throw authForbidden();
          principal = latest.principal;
        }
        if (!holds(principal, "hooks.trust")) throw authForbidden();
        return { principal, audit: auth.audit ?? { record: () => undefined }, transport: bound.meta.transport };
      };
  }
  if (opts.hostResourceSource && identity && auth.mode === "token") {
    const resources = new HostResourceReadModel(identity, opts.hostResourceSource);
    ctx.hostResourceRead = (params, invocation) => {
      const binding = principalOf(invocation);
      const credentialId = binding?.principal.credentialId;
      if (!credentialId) throw authRequired();
      return resources.read(params, {
        current: () => {
          const latest = auth.credentials.current(credentialId);
          if (!latest.ok) throw authInvalid();
          if (latest.principal.id !== binding.principal.id || latest.principal.credentialId !== credentialId)
            throw authForbidden();
          return latest.principal;
        },
        allowsRun: (principal, runId) => authorizer.runs.allows(principal, runId),
      });
    };
    // A host-only mount still needs authenticated discovery; no unrelated run sources are implied.
    if (!opts.operatorSources)
      ctx.operatorReads = {
        methods: ["operator.discover"],
        model: async (invocation) =>
          new OperatorReadModel({
            target: identity,
            protocol: PROTOCOL_VERSION,
            orreryVersion: ctx.orreryVersion,
            current: async () => {
              const binding = principalOf(invocation);
              if (!binding?.principal.credentialId) throw authRequired();
              const latest = auth.credentials.current(binding.principal.credentialId);
              if (!latest.ok) throw authInvalid();
              if (latest.principal.id !== binding.principal.id) throw authForbidden();
              return latest.principal;
            },
            allowsRun: (principal, runId) => authorizer.runs.allows(principal, runId),
            collections: {},
            operations: (principal) => authorizer.permittedMethods(principal, Object.keys(methods)),
          }),
      };
  }
  if (opts.operatorSources && identity && auth.mode === "token") {
    const sources = opts.operatorSources;
    const cursorKey = randomBytes(32);
    const names = [
      "operator.discover",
      "operator.page",
      ...(sources.generations ? ["operator.preflight"] : []),
      ...(sources.configStatus ? ["operator.config"] : []),
      ...(sources.artifact && sources.artifactRun ? ["operator.artifact"] : []),
    ];
    /**
     * The credential's current principal, never wider than the invocation was bound with: the
     * coordinator's gateway binds a narrowed principal (#1881), which an operator method it calls
     * (`operator.liveSession`, #1887) keeps. For every other caller the two hold the same grants.
     *
     * Refused (`AUTH_FORBIDDEN`) when anything the invocation was bound with has changed since:
     * the principal, the credential, the resource scope or the permissions. Both the operator
     * method's own checks (`current`) and the guarded run method it dispatches to (`invokeLegacy`)
     * ask this, so a grant changed during an asynchronous step in between (the live-session read
     * before a steer, #1887) is refused before dispatch, and the guarded call runs with the bound
     * scope and permissions, never the credential's newer ones.
     */
    const refreshed = (invocation: MethodContext) => {
      const binding = principalOf(invocation);
      const credentialId = binding?.principal.credentialId;
      if (!credentialId) throw authRequired();
      const latest = auth.credentials.current(credentialId);
      if (!latest.ok) throw authInvalid();
      const permissions = new Set(
        [...latest.principal.permissions].filter((p) => binding.principal.permissions.has(p)),
      );
      if (
        latest.principal.id !== binding.principal.id ||
        latest.principal.credentialId !== credentialId ||
        JSON.stringify(latest.principal.scope) !== JSON.stringify(binding.principal.scope) ||
        JSON.stringify([...permissions].sort()) !== JSON.stringify([...binding.principal.permissions].sort()) ||
        // Only the gateway's binding may be narrower than the credential; any other must match it.
        (binding.meta.transport !== "coordinator" && permissions.size !== latest.principal.permissions.size)
      )
        throw authForbidden();
      const principal: Principal = { ...latest.principal, scope: binding.principal.scope, permissions };
      return { principal, meta: binding.meta };
    };
    ctx.operatorMutations = {
      async current(invocation, method) {
        const { principal, meta } = refreshed(invocation);
        authorizer.checkOperation(principal, method, true, meta);
        return bindPrincipal({ ...invocation }, principal, meta);
      },
      async invokeLegacy(name, params, invocation, expected, cancelGuard) {
        const { principal, meta } = refreshed(invocation);
        authorizer.checkOperation(principal, name, Boolean(methods[name]), meta);
        const method = methods[name];
        if (!method) throw new OrreryError("NOT_SUPPORTED", "Operator action is unavailable");
        return method.handle(
          method.params.parse(params),
          bindPrincipal(
            {
              ...invocation,
              ...(expected ? { operatorDecisionTarget: expected } : {}),
              ...(cancelGuard ? { operatorCancelGuard: cancelGuard } : {}),
            },
            principal,
            meta,
          ),
        );
      },
    };
    ctx.operatorReads = {
      methods: names,
      async model(invocation) {
        const binding = principalOf(invocation);
        const credentialId = binding?.principal.credentialId;
        if (!credentialId) throw authRequired();
        const current = async () => {
          const check = auth.credentials.current(credentialId);
          if (!check.ok) throw authInvalid();
          // The coordinator's gateway binds the person narrowed (#1881, #1875): its operator reads
          // see no grant the binding left out, so a read is never wider than the coordinator's.
          if (binding.meta.transport === "coordinator")
            return {
              ...check.principal,
              permissions: new Set(
                [...check.principal.permissions].filter((p) => binding.principal.permissions.has(p)),
              ),
            };
          return check.principal;
        };
        const checkBoundaryRun = async (params: OperatorPageParams, row?: OperatorRow) => {
          const principal = await current();
          if (
            principal.id !== binding.principal.id ||
            principal.credentialId !== credentialId ||
            !holds(principal, "runs.read") ||
            !params.runId ||
            (row && row.runId !== params.runId) ||
            !(await authorizer.runs.allows(principal, params.runId))
          )
            throw authForbidden();
          return principal;
        };
        const sameBoundaryAuthority = async (
          params: OperatorPageParams,
          before: Awaited<ReturnType<typeof current>>,
        ) => {
          const latest = await checkBoundaryRun(params);
          if (
            JSON.stringify([...latest.permissions].sort()) !== JSON.stringify([...before.permissions].sort()) ||
            JSON.stringify(latest.scope) !== JSON.stringify(before.scope)
          )
            throw authForbidden();
        };
        const declaration = async (params: OperatorPageParams, row: OperatorRow) => {
          const principal = await checkBoundaryRun(params, row);
          if (params.collection !== "inputs" || row.kind !== "decision" || row.live) return undefined;
          if (!row.nodeId || !row.stepRunId || !row.requestId || row.requestId !== row.id || !row.options || !ctx.reads)
            throw new OrreryError("RUN_STATE", "The pinned input declaration is unavailable");
          const action = await ctx.reads.inputRevisionActionId({
            id: row.id,
            kind: "decision",
            runId: params.runId!,
            stepRunId: row.stepRunId,
            nodeId: row.nodeId,
            options: row.options,
          });
          await sameBoundaryAuthority(params, principal);
          return action;
        };
        type Boundaries = Awaited<ReturnType<NonNullable<DaemonOptions["revisionSources"]>["readBoundaries"]>>;
        let captured: { runId: string; collection: string; boundaries: Boundaries; continuation?: string } | undefined;
        const boundaryRevision = async (params: OperatorPageParams) => {
          const principal = await checkBoundaryRun(params);
          const snapshot = await eventSnapshot(sources.events, params);
          const boundaries =
            params.collection === "inputs" &&
            holds(principal, "inputs.answer") &&
            holds(principal, "runs.control") &&
            opts.revisionSources
              ? await opts.revisionSources.readBoundaries(params.runId!)
              : [];
          const continuation =
            params.collection === "runs" && ctx.continuationAdmissions && ctx.continuationAccess
              ? await ctx.continuationAdmissions.expectedBoundary(
                  params.runId!,
                  await ctx.continuationAccess(invocation),
                )
              : undefined;
          await sameBoundaryAuthority(params, principal);
          if ((await snapshot.currentRevision()) !== snapshot.revision)
            throw new OrreryError("RUN_STATE", "Operator boundary changed during observation");
          captured = {
            runId: params.runId!,
            collection: params.collection,
            boundaries,
            ...(continuation ? { continuation } : {}),
          };
          return createHmac("sha256", cursorKey)
            .update(
              JSON.stringify([
                identity,
                params.runId,
                params.collection,
                snapshot.revision,
                boundaries,
                continuation ?? null,
              ]),
            )
            .digest("base64url");
        };
        const coordinatorReads = featureEnabled("coordinator");
        return new OperatorReadModel({
          ...sources,
          cursorKey,
          coordinatorReads,
          target: identity,
          protocol: PROTOCOL_VERSION,
          orreryVersion: opts.orreryVersion,
          current,
          allowsRun: (principal, runId) => authorizer.runs.allows(principal, runId),
          declaredRevisionActionId: declaration,
          boundaryRevision,
          boundaryRow: async (params: OperatorPageParams, row: OperatorRow): Promise<OperatorBoundaryRow> => {
            const principal = await checkBoundaryRun(params, row);
            if (!captured || captured.runId !== params.runId || captured.collection !== params.collection)
              throw new OrreryError("RUN_STATE", "Operator boundary observation is unavailable");
            const after: OperatorBoundaryRow = { ...row };
            const declaredRevisionActionId = await declaration(params, row);
            if (params.collection === "runs" && row.kind === "run") {
              if (!ctx.continuationAdmissions || !ctx.continuationAccess) after.continuationState = "unsupported";
              else if (captured.continuation) {
                after.continuationState = "available";
                after.expectedBoundary = captured.continuation;
              } else after.continuationState = "unavailable";
            } else if (params.collection === "inputs" && row.kind === "decision" && !row.live) {
              if (declaredRevisionActionId !== undefined) after.revisionActionId = declaredRevisionActionId;
              if (holds(principal, "inputs.answer") && holds(principal, "runs.control")) {
                if (!declaredRevisionActionId || !opts.revisionSources) after.revisionState = "unsupported";
                else {
                  const matching = captured.boundaries.filter(
                    (b) =>
                      b.target.runId === row.runId &&
                      b.target.stepRunId === row.stepRunId &&
                      b.target.requestId === row.id &&
                      b.status === "waiting",
                  );
                  const boundary = matching.length === 1 ? matching[0] : undefined;
                  if (boundary) {
                    after.revision = RevisionBoundaryViewSchema.parse({
                      target: boundary.target,
                      capability: boundary.capability,
                      destinationDescription: boundary.destinationDescription,
                    });
                    after.revisionState = "available";
                  } else after.revisionState = "unavailable";
                }
              }
            }
            await sameBoundaryAuthority(params, principal);
            return OperatorBoundaryProjectionSchema.parse({
              params,
              before: row,
              after,
              ...(declaredRevisionActionId !== undefined ? { declaredRevisionActionId } : {}),
            }).after;
          },
          collections: {
            ...operatorEventCollections({
              events: sources.events,
              ...(sources.leases ? { leases: sources.leases } : {}),
              ...(sources.liveState && sources.liveRevision
                ? {
                    liveState: sources.liveState,
                    liveRevision: () =>
                      createHmac("sha256", cursorKey).update(sources.liveRevision!()).digest("base64url"),
                  }
                : {}),
              allowsRun: (principal, runId) => authorizer.runs.allows(principal, runId),
            }),
            ...(sources.generations ? operatorGenerationCollections(sources.generations) : {}),
            ...(sources.documents ? operatorLinkedDocumentCollections(sources.documents) : {}),
            ...(sources.definitionFor
              ? {
                  graph: operatorPinnedGraph({
                    events: sources.events,
                    definitionFor: sources.definitionFor,
                    ...(sources.generations
                      ? { active: operatorGenerationCollections(sources.generations).graph! }
                      : {}),
                  }),
                }
              : {}),
            // The workspace reads a coordinator needs (2.84, #1882): wired only with the flag on.
            ...(coordinatorReads && sources.agents ? operatorAgentCollections(sources.agents) : {}),
            ...(coordinatorReads && sources.plans
              ? operatorPlanCollections({
                  plans: sources.plans,
                  allowsRun: (principal, runId) => authorizer.runs.allows(principal, runId),
                })
              : {}),
          },
          // Discover actual installed RPCs, not only this bounded read projection.
          // MCP mutation aliases remain absent until their real adapters are installed.
          operations: (principal) => authorizer.permittedMethods(principal, Object.keys(methods)),
        });
      },
    };
  }
  // The dashboard's read facade (#2004): `dashboard.session` and `dashboard.overview`, only with
  // the `daemon-dashboard` flag on, on a daemon that authenticates by credential and knows its
  // identity. It needs no `dashboard` option: the methods are RPC reads behind the same gate and
  // guard as every other method, and what a hub reads from a member (docs/adr/0015). With the
  // flag off nothing is installed, so neither method is in the table or in `hello.methods`.
  let dashboardHub: DashboardHub | undefined;
  if (featureEnabled(DASHBOARD_FLAG) && identity && auth.mode === "token") {
    const credentials = auth.credentials;
    /** The caller as its credential stands now: a revoked or narrowed one stops answering. */
    const current = (invocation: MethodContext) => {
      const binding = principalOf(invocation);
      const credentialId = binding?.principal.credentialId;
      if (!binding || !credentialId) throw authRequired();
      const latest = credentials.current(credentialId);
      if (!latest.ok) throw authInvalid();
      if (latest.principal.id !== binding.principal.id || latest.principal.credentialId !== credentialId)
        throw authForbidden();
      return { principal: latest.principal, meta: binding.meta };
    };
    // A hub reads its members for `dashboard.fleet` (#2012), only beside the reads it serves.
    dashboardHub = opts.dashboardHub?.members.length ? new DashboardHub(opts.dashboardHub) : undefined;
    const hub = dashboardHub;
    const runReads = ctx.reads;
    ctx.dashboardReads = {
      identity,
      role: hub ? "hub" : "standalone",
      ...(hub
        ? {
            fleet: {
              fleet: () => hub.fleet(),
              configured: () => hub.configured(),
              has: (id) => hub.has(id),
              relay: (id, kind, params) => hub.relay(id, kind, params),
              // A bearer caller on `/rpc` or `/socket`, or a browser session through the
              // dashboard's rpc route (#2013): each as its own principal, under the facade's
              // clamps. A call bound to no known transport names no member.
              relays: (invocation) => {
                const transport = principalOf(invocation)?.meta.transport;
                return transport === "http" || transport === "socket" || transport === "dashboard";
              },
            },
          }
        : {}),
      // A run's files (#2547): with the `remote-files` flag on too, like the reads it is made of.
      ...(runReads && featureEnabled("remote-files")
        ? { runMedia: (runId, limit) => runReads.runMedia(runId, limit) }
        : {}),
      startedAt: new Date(),
      readOnly: !ctx.control,
      draining: () => maintenance.admissionClosed(),
      current: (invocation) => current(invocation).principal,
      isPage: (invocation) => principalOf(invocation)?.meta.transport === "dashboard",
      answers: (name) => Object.hasOwn(methods, name),
      // The caller's own read, through the guarded table: the operation check, the scope filter
      // and the recount are the guard's, as they are for a direct call.
      read: async (name, params, invocation) => {
        if (!DASHBOARD_FACADE_READS.includes(name))
          throw new OrreryError("INTERNAL", "The dashboard facade does not make that read");
        const { principal, meta } = current(invocation);
        const method = Object.hasOwn(methods, name) ? methods[name] : undefined;
        if (!method) throw new OrreryError("NOT_SUPPORTED", "This daemon does not answer that read");
        // The outer call's own scopes are not carried over: the guard installs this read's.
        const { listScope: _listScope, planScope: _planScope, planRunVisible: _planRunVisible, ...call } = invocation;
        return method.handle(method.params.parse(params), bindPrincipal(call, principal, meta));
      },
    };
  }
  // The owner's dashboard methods (#2017): status, and listing and revoking browser sessions by
  // public id, over the session table built below once a listener carries the dashboard.
  let dashboardRuntime: DashboardRuntime | undefined;
  /** The main listener's URL, once it listens. */
  const listening: { url?: string } = {};
  if (featureEnabled(DASHBOARD_FLAG) && auth.mode === "token") {
    const hub = dashboardHub;
    ctx.dashboardOwner = {
      mount: dashboard,
      sessions: () => dashboardRuntime,
      mainUrl: () => listening.url,
      lan: () => (lan && lanServer?.listening ? { url: lanUrl(lan), fingerprint: lan.fingerprint } : undefined),
      ...(hub ? { members: () => hub.fleet() } : {}),
      credentials: auth.credentials,
      authorizer,
      maxSessions: (dashboard?.sessions ?? DASHBOARD_SESSION_LIMITS).maxSessions,
      // Approve-in-app sign-in (#2018): the browsers waiting, where the routes exist.
      signIns: () => dashboardRuntime?.signInRequests?.table,
    };
  }
  // The app relay's credential (#1903): the desktop app obtains, with its own credential, the
  // coordinator credential its relay carries for a remote coordinator. Only with token authentication
  // and a workspace identity, and with both the `coordinator` and the incubating `coordinator-remote`
  // flags on (#1908); `methodsFor` mounts it only where the daemon writes.
  if (featureEnabled("coordinator") && featureEnabled("coordinator-remote") && auth.mode === "token" && identity)
    ctx.coordinatorRelayCredentials = { credentials: auth.credentials, workspaceId: identity.workspaceId };
  // The workspace proof (#2011): answered under the same three conditions as the reads a hub
  // makes of a member, and by nothing else. With the flag off the path is not found.
  const linkProver =
    featureEnabled(DASHBOARD_FLAG) && identity && auth.mode === "token"
      ? { prover: auth.credentials, workspaceId: identity.workspaceId }
      : undefined;
  // One bucket for every asker: they are all on this machine, and the bound is on this
  // daemon's credential-store reads, not on any one caller.
  const linkProofLimit = linkProver
    ? new ReadLimiter(() => performance.now(), LINK_PROOF_ANSWERS_PER_MINUTE, 60_000)
    : undefined;
  const gate = new TransportGate(auth, host, authorizer);
  // The guard is outermost: a caller is authorized before maintenance admission is consulted,
  // so an unauthorized caller cannot even learn that an update is in progress.
  const guarded = authorizer.guard(opts.methods ? ctx.maintenance!.wrap(opts.methods) : methodsFor(ctx));
  const pending = new Set<Promise<unknown>>();
  let closing: Promise<void> | undefined;
  const methods: MethodTable = Object.fromEntries(
    Object.entries(guarded).map(([name, method]) => [
      name,
      {
        params: method.params,
        handle: (params: unknown, invocation: MethodContext) => {
          if (closing) throw new OrreryError("RUN_STATE", "The daemon is closing");
          // Register before entering any asynchronous authority or application work.
          // A caller disconnect does not cancel an admitted durable operation.
          const operation = Promise.resolve().then(() => method.handle(params, invocation));
          pending.add(operation);
          void operation.then(
            () => pending.delete(operation),
            () => pending.delete(operation),
          );
          return operation;
        },
      },
    ]),
  );
  // An `orrery` hook's calls (#1943): through the same guarded, drained table as every transport.
  if (ctx.hooks && ctx.control && auth.mode === "token")
    opts.hooksSource?.onOperator?.(
      hookOperatorExecute({
        methods,
        ctx,
        principals: (id) => auth.credentials.currentForPrincipal(id),
        authorizer,
      }),
    );
  /**
   * As the person, narrowed to the coordinator's reads, plus a scoped read's grants (#1875,
   * `coordinatorReadGrants`) for that read alone: never more than the person holds now.
   */
  const coordinatorNarrowed = (principal: Principal, grants: readonly Permission[] = []): Principal => ({
    ...principal,
    permissions: new Set(
      [...principal.permissions].filter(
        (p) =>
          COORDINATOR_READ_PERMISSIONS.includes(p) || COORDINATOR_PEER_PERMISSIONS.includes(p) || grants.includes(p),
      ),
    ),
  });
  if (coordinatorService) {
    coordinatorCurrent = (actor, method, grants = []) => {
      if (auth.mode !== "token" || !actor.credentialId) return false;
      // Only a scoped read's own grants, every one of which the person still holds (fail closed).
      if (grants.some((g) => !COORDINATOR_SCOPED_READ_GRANTS.includes(g))) return false;
      const latest = auth.credentials.current(actor.credentialId);
      if (!latest.ok || latest.principal.id !== actor.principalId) return false;
      if (grants.some((g) => !holds(latest.principal, g))) return false;
      return authorizer.permittedMethods(coordinatorNarrowed(latest.principal, grants), [method]).length === 1;
    };
    // Memory is not among the narrowed reads: its tools ask the owner's current credential for
    // `memory.read` or `memory.write` itself (#1905). Token authentication only, like the reads.
    coordinatorMemoryHolds = (actor, permission) => {
      if (auth.mode !== "token" || !actor.credentialId) return false;
      const latest = auth.credentials.current(actor.credentialId);
      return latest.ok && latest.principal.id === actor.principalId && holds(latest.principal, permission);
    };
    coordinatorInvoke = async (actor, name, params, thread, grants = []) => {
      // Only a person's credential: a loopback daemon has no operator reads to offer anyway.
      if (auth.mode !== "token" || !actor.credentialId)
        throw new OrreryError("NOT_SUPPORTED", "the coordinator's tools need token authentication");
      // A scoped read's grants are only those its method (and collection) is listed with (#1875).
      const allowed = coordinatorReadGrants(name, (params as { collection?: unknown } | undefined)?.collection);
      if (grants.some((g) => !allowed.includes(g))) throw authForbidden();
      const latest = auth.credentials.current(actor.credentialId);
      if (!latest.ok) throw authInvalid();
      if (latest.principal.id !== actor.principalId) throw authForbidden();
      const narrowed = coordinatorNarrowed(latest.principal, grants);
      // The thread comes from the gateway's own session binding, never from `params`: carried to
      // the method as verified request metadata (`RequestMeta.coordinator`, #1973).
      const meta: RequestMeta = {
        transport: "coordinator",
        ...(thread !== undefined ? { coordinator: { threadId: thread } } : {}),
      };
      const method = Object.hasOwn(methods, name) ? methods[name] : undefined;
      authorizer.checkOperation(narrowed, name, method !== undefined, meta);
      if (!method) throw new OrreryError("NOT_SUPPORTED", `this daemon does not answer ${name}`);
      // The thread a read is made for (#1890), for a principal participant's own inbox: internal,
      // set only here, and checked against the caller by the method's model.
      return method.handle(
        method.params.parse(params),
        bindPrincipal(thread !== undefined ? { ...ctx, coordinatorThread: thread } : ctx, narrowed, meta),
      );
    };
    /**
     * The approver's credential as it stands now: in force, still the approver's, and holding
     * `coordinator.use`. Undefined otherwise. Nothing is cached from the decision.
     */
    const approverNow = (actor: MutationActor): Principal | undefined => {
      if (auth.mode !== "token" || !actor.credentialId) return undefined;
      const latest = auth.credentials.current(actor.credentialId);
      if (!latest.ok || latest.principal.id !== actor.principalId) return undefined;
      return holds(latest.principal, "coordinator.use") ? latest.principal : undefined;
    };
    coordinatorOwnerInForce = (actor) => approverNow(actor) !== undefined;
    // Approving a one-off workflow writes a workflow and starts it, so it takes what publishing and
    // starting one take. Those grants are never on a credential kept to some workflows.
    coordinatorOneOffHolds = (actor) => {
      const principal = approverNow(actor);
      return (
        principal !== undefined &&
        (["config.read", "config.write", "runs.start"] as const).every((permission) => holds(principal, permission))
      );
    };
    coordinatorGrantKey = (actor) => {
      if (auth.mode !== "token" || !actor.credentialId) return undefined;
      const latest = auth.credentials.current(actor.credentialId);
      if (!latest.ok || latest.principal.id !== actor.principalId) return undefined;
      const { id, permissions, scope } = coordinatorNarrowed(latest.principal);
      const list = (value: "*" | readonly string[] | undefined) => (Array.isArray(value) ? [...value].sort() : value);
      return JSON.stringify([
        id,
        actor.credentialId,
        [...permissions].sort(),
        list(scope.workflows),
        scope.runs,
        list(scope.plans) ?? "*",
      ]);
    };
    coordinatorMayAct = (actor, method) => {
      const principal = approverNow(actor);
      return (
        principal !== undefined &&
        Object.hasOwn(methods, method) &&
        authorizer.permittedMethods(principal, [method]).length === 1
      );
    };
    // The internal invocation path beside the transports: an approved coordinator action's call, made
    // as the approver's current credential (not narrowed: the approval is the approver's own call),
    // through the guarded table, so every operation, scope, resource and ownership check applies and
    // a run it starts is the approver's. `via` rides on the bound actor and on every audit record.
    coordinatorExecute = async (approver, name, params, via, due, draftInstance, writeCheck) => {
      // The thread and action ride as verified request metadata too (#1974): a view saved by the call
      // records them as the route it arrived by (`author.via`), beside the approver as its owner.
      const meta: RequestMeta = {
        transport: "coordinator",
        via,
        coordinator: { threadId: via.coordinator, actionId: via.action },
      };
      if (auth.mode !== "token" || !approver.credentialId)
        throw new OrreryError("NOT_SUPPORTED", "the coordinator's actions need token authentication");
      const latest = auth.credentials.current(approver.credentialId);
      if (!latest.ok) {
        authorizer.deny(undefined, meta, name, params, "AUTH_INVALID", "coordinator-approver-credential-invalid");
        throw authInvalid();
      }
      if (latest.principal.id !== approver.principalId) {
        authorizer.deny(latest.principal, meta, name, params, "AUTH_FORBIDDEN", "coordinator-approver-changed");
        throw authForbidden();
      }
      if (!holds(latest.principal, "coordinator.use")) {
        authorizer.deny(latest.principal, meta, name, params, "AUTH_FORBIDDEN", "missing-permission:coordinator.use");
        throw authForbidden();
      }
      // A covered draft call's effect-boundary check is honoured by the draft methods alone (#1891):
      // any other method with one is refused, never made without it.
      if (draftInstance && !COORDINATOR_DRAFT_BOUND_METHODS.includes(name)) {
        authorizer.deny(latest.principal, meta, name, params, "AUTH_FORBIDDEN", "coordinator-draft-check-unbound");
        throw authForbidden();
      }
      // A publish is made only bound to the reviewed draft (#1892): never without its check.
      if (!draftInstance && COORDINATOR_DRAFT_CHECKED_METHODS.includes(name)) {
        authorizer.deny(latest.principal, meta, name, params, "AUTH_FORBIDDEN", "coordinator-draft-check-missing");
        throw authForbidden();
      }
      // A covered view revision's write-boundary check is honoured by `ui.views.save` alone (#1974).
      if (writeCheck && name !== UI_VIEWS_SAVE_METHOD) {
        authorizer.deny(latest.principal, meta, name, params, "AUTH_FORBIDDEN", "coordinator-write-check-unbound");
        throw authForbidden();
      }
      const method = Object.hasOwn(methods, name) ? methods[name] : undefined;
      authorizer.checkOperation(latest.principal, name, method !== undefined, meta);
      if (!method) throw new OrreryError("NOT_SUPPORTED", `this daemon does not answer ${name}`);
      const parsed = method.params.parse(params);
      const bound = bindPrincipal(
        {
          ...ctx,
          ...(draftInstance ? { coordinatorDraftInstance: draftInstance } : {}),
          ...(writeCheck ? { coordinatorWriteCheck: writeCheck } : {}),
        },
        latest.principal,
        meta,
      );
      // The approval's deadline, asked last and synchronously: nothing runs between this and the
      // handler, so a call whose `executeBy` has passed never reaches it (no effect attempted).
      if (!due()) {
        authorizer.deny(latest.principal, meta, name, params, "AUTH_FORBIDDEN", "coordinator-approval-lapsed");
        throw new CoordinatorDispatchLapsed();
      }
      return method.handle(parsed, bound);
    };
    coordinatorService.start();
  }
  // The dashboard's watchers (#2007): only where the facade is mounted, so only with the flag on.
  const dashboardWatches = ctx.dashboardReads
    ? new DashboardInvalidations({
        source: ctx.source,
        agents: ctx.agents,
        liveInputs: ctx.liveInputs,
        authorizer,
        // A hub's members (#2012): what each watcher sees of one, the facade's view, and the
        // watchers the hub counts to read its members at the watched interval.
        ...(dashboardHub ? { fleet: fleetWatchSource(dashboardHub) } : {}),
      })
    : undefined;
  // The dashboard's sessions live as long as this daemon: in memory only, so a restart ends them
  // all (#2006). A browser session is made from a credential, so it needs token authentication.
  if (dashboard?.listeners.size && auth.mode === "token") {
    const sessionMeta: RequestMeta = { transport: "dashboard", remote: undefined };
    // The browsers waiting for approve-in-app sign-in (#2018), where the daemon writes. Its change
    // seam feeds `dashboard.signin.changed` (2.106) to store-wide subscribers holding `config.read`.
    const signInTable = ctx.control
      ? new DashboardSignIns(DASHBOARD_SIGNIN_LIMITS, Date.now, (request, why) => {
          authorizer.dashboardSignIn(
            "signin.ended",
            { transport: "dashboard", remote: request.remote },
            request.listener,
            request.credentialId ? `${why}-unclaimed` : why,
          );
          if (request.credentialId) void auth.credentials.revoke(request.credentialId).catch(() => undefined);
        })
      : undefined;
    if (signInTable) ctx.dashboardSignIns = signInTable;
    dashboardRuntime = {
      sessions: new DashboardSessions(dashboard.sessions, Date.now, (session, why) =>
        authorizer.dashboardSession(
          "session.closed",
          { id: session.principal, credentialId: session.credentialId },
          sessionMeta,
          session.listener,
          why,
          session.id,
        ),
      ),
      signIns: new SignInLimiter(),
      // Approve-in-app sign-in (#2018): only on a daemon that writes, since an approval issues a
      // credential. Every new request passes its own limiter first. A request that ends without
      // being claimed is audited, and the credential an unclaimed approval issued is revoked.
      ...(signInTable
        ? {
            signInRequests: {
              table: signInTable,
              starts: new SignInLimiter({
                perAddress: DASHBOARD_SIGNIN_LIMITS.startsPerAddress,
                perDaemon: DASHBOARD_SIGNIN_LIMITS.startsPerDaemon,
                windowMs: 60_000,
              }),
            },
          }
        : {}),
      credentials: auth.credentials,
      authorizer,
      // The event stream (#2007), where the facade and so the watchers exist.
      streams: dashboardWatches
        ? new DashboardEventStreams({ watches: dashboardWatches, revalidateMs: gate.revalidateMs })
        : undefined,
      // A file's bytes (#2547), where `dashboard.files` lists it: the two reads of `/rpc`, through
      // the guarded table with the session's principal bound, so every piece is authorized.
      files:
        ctx.dashboardReads?.runMedia && Object.hasOwn(methods, FILES_STAT_METHOD)
          ? {
              stat: async (params, principal, meta) =>
                FilesStatResultSchema.parse(
                  await methods[FILES_STAT_METHOD]!.handle(params, bindPrincipal(ctx, principal, meta)),
                ),
              read: async (params, principal, meta) =>
                (await methods[FILES_READ_METHOD]!.handle(
                  params,
                  bindPrincipal(ctx, principal, meta),
                )) as FilesReadResult,
            }
          : undefined,
      // The same guarded table `/rpc` dispatches through, with the session's principal bound;
      // the route's clamp runs first, then the operation check, then the params.
      dispatch: (body, principal, meta, clamp) =>
        dispatch(body, methods, bindPrincipal(ctx, principal, meta), (method, exists) => {
          clamp(method);
          authorizer.checkOperation(principal, method, exists, meta);
        }),
    };
  }
  // One request handler per listener: each listener has its own gate (#1644), and a name that
  // says whether it carries the dashboard's routes (#2003).
  const handlerFor = (gate: TransportGate, name: DashboardListener) => (req: IncomingMessage, res: ServerResponse) => {
    void (async () => {
      const path = (req.url ?? "").split("?")[0] ?? "";
      // The local network listener (#2015) carries the dashboard's routes and nothing else: not
      // `/health`, `/rpc`, the workspace proof or any other path. Its server has no upgrade
      // handler, so `/socket` is never answered either.
      if (name === "lan" && !isDashboardPath(path)) {
        req.resume();
        return sendJson(res, 404, notFound(), { connection: "close" });
      }
      if (req.method === "GET" && path === "/health") return sendJson(res, 200, { ok: true });
      // A session capability token's one path (#1855): never a principal's, never through ingress.
      if (req.method === "POST" && path === SESSION_RPC_PATH && opts.sessionTools) {
        const refused = sessionRpcRefusal(req, {
          viaIngress: name === "tailnet-ingress",
          viaTrustedProxy: gate.isTrustedProxy(req.socket.remoteAddress),
        });
        if (refused) {
          req.resume();
          return sendJson(res, refused.status, refused.body, { connection: "close" });
        }
        let body: string;
        try {
          body = await readBody(req);
        } catch (e) {
          return sendJson(res, 413, { kind: "response", id: 0, ok: false, error: describeErrorForClient(e) });
        }
        const aborted = new AbortController();
        res.once("close", () => aborted.abort());
        const answer = await sessionRpc(sessionBearer(req), body, opts.sessionTools, aborted.signal);
        return sendJson(res, answer.status, answer.body);
      }
      // The workspace proof: no credential, so its own peer rule and bound, then the listener's
      // rules, then the route's own. Only the TCP listener carries it, and only to a loopback
      // peer (a hub reaches a member through ssh to its loopback port); it reads headers and
      // never a body, and its answer names nothing. The peer and the bound are checked before
      // anything else, so a request refused by either reads no credential store.
      if (linkProver && linkProofLimit && name === "main" && req.method === "POST" && path === LINK_PROOF_PATH) {
        req.resume();
        const peer = gate.admitLoopbackPeer(req, "http");
        if (!peer.ok) {
          const refusal = refusalOf(peer);
          return sendJson(res, refusal.status, refusal.body, { connection: "close" });
        }
        const waitMs = linkProofLimit.take("link-proof");
        if (waitMs !== undefined) {
          authorizer.denyAuthentication(peer.meta, "AUTH_FORBIDDEN", "link-proof-rate-limited");
          const error = protocolError("RATE_LIMITED", "too many workspace proofs; try again shortly", {
            retryable: true,
            retryAfterMs: waitMs,
          });
          return sendJson(
            res,
            429,
            { kind: "response", id: 0, ok: false, error },
            { connection: "close", "retry-after": String(Math.ceil(waitMs / 1000)) },
          );
        }
        const ingress = gate.admitTransport(req, "http");
        if (!ingress.ok) {
          const refusal = refusalOf(ingress);
          return sendJson(res, refusal.status, refusal.body, { connection: "close" });
        }
        const answer = answerLinkProof(req.headers, linkProver);
        if (answer.status === 200) return sendJson(res, 200, answer.body);
        if (answer.status === 403) authorizer.denyAuthentication(ingress.meta, "AUTH_FORBIDDEN", "link-proof-origin");
        const error =
          answer.status === 403
            ? authError("AUTH_FORBIDDEN")
            : protocolError("PROTOCOL_MESSAGE", "a workspace proof names a credential id and a nonce");
        return sendJson(res, answer.status, { kind: "response", id: 0, ok: false, error }, { connection: "close" });
      }
      if (req.method === "POST" && path === "/rpc") {
        const admission = gate.admit(req, "http");
        if (!admission.ok) {
          // Refused on its headers: the body is never read, so it is never parsed or buffered.
          const refusal = refusalOf(admission);
          req.resume();
          return sendJson(res, refusal.status, refusal.body, { ...refusal.headers, connection: "close" });
        }
        let body: string;
        try {
          body = await readBody(req);
        } catch (e) {
          return sendJson(res, 413, { kind: "response", id: 0, ok: false, error: describeErrorForClient(e) });
        }
        // Body receipt can outlive a credential or its grants. Keep the early rejection,
        // then authenticate again at dispatch and bind only the current authority.
        const current = gate.admit(req, "http");
        if (!current.ok) {
          const refusal = refusalOf(current);
          return sendJson(res, refusal.status, refusal.body, refusal.headers);
        }
        const { principal, meta } = current;
        return sendJson(
          res,
          200,
          await dispatch(body, methods, bindPrincipal(ctx, principal, meta), (method, exists) =>
            authorizer.checkOperation(principal, method, exists, meta),
          ),
        );
      }
      // The dashboard's routes join here, only on a listener that carries them, and only behind
      // that listener's gate: a request the gate refuses gets its refusal and reaches no route.
      // The gate decides no caller here; each route checks its own cookie and Origin. A path no
      // route answers gets the same 404 as any other unknown path.
      if (dashboard?.listeners.has(name) && isDashboardPath(path)) {
        // The policy headers go on every answer under /dashboard/, the gate's refusals included.
        setDashboardHeaders(res);
        const ingress = gate.admitTransport(req, "dashboard");
        if (!ingress.ok) {
          const refusal = refusalOf(ingress);
          req.resume();
          return sendJson(res, refusal.status, refusal.body, { connection: "close" });
        }
        if (
          dashboardRuntime &&
          (await routeDashboard({
            mount: dashboard,
            runtime: dashboardRuntime,
            listener: name,
            ingress,
            path,
            req,
            res,
          }))
        )
          return;
      }
      sendJson(res, 404, notFound());
    })();
  };
  const socketFor = (listener: Server, listenerGate: TransportGate) =>
    ctx.source
      ? attachSocket(listener, {
          methods,
          ctx,
          source: ctx.source,
          gate: listenerGate,
          authorizer,
          ...(opts.batchMs === undefined ? {} : { batchMs: opts.batchMs }),
          ...(opts.mobileIntervalMs === undefined ? {} : { mobileIntervalMs: opts.mobileIntervalMs }),
          dashboardWatches,
        })
      : undefined;
  const server: Server = createServer(handlerFor(gate, "main"));
  const detachSocket = socketFor(server, gate);
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(opts.port ?? 0, host, () => resolve());
  });
  let ingress: { server: Server; path: string; detach: (() => Promise<void>) | undefined } | undefined;
  if (ingressOpts) {
    // Owned from the moment it exists: a failure at any later step closes it with the TCP
    // listener, so a daemon that reports a failed start leaves nothing serving.
    let ingressServer: Server | undefined;
    let ingressDetach: (() => Promise<void>) | undefined;
    try {
      const path = await prepareIngressSocket(ingressOpts.socketPath, { label: ingressOpts.label });
      const ingressGate = new TransportGate(auth, host, authorizer, ingressOpts);
      ingressServer = createServer(handlerFor(ingressGate, "tailnet-ingress"));
      ingressDetach = socketFor(ingressServer, ingressGate);
      const listening = ingressServer;
      await new Promise<void>((resolve, reject) => {
        listening.once("error", reject);
        listening.listen(path, () => resolve());
      });
      // The directory is private, so the umask window before this chmod exposes nothing.
      await chmod(path, 0o600);
      ingress = { server: ingressServer, path, detach: ingressDetach };
    } catch (e) {
      const stop = (listener: Server | undefined) =>
        listener?.listening
          ? new Promise<void>((resolve) => {
              listener.close(() => resolve());
              listener.closeAllConnections();
            })
          : undefined;
      await Promise.allSettled([stop(server), stop(ingressServer), detachSocket?.(), ingressDetach?.()]);
      throw e;
    }
  }
  // The dashboard's local network listener (#2015): its own TLS server with its own gate, only
  // when the mount resolved one (the flag on, `lan` listed and its settings checked). No socket
  // is attached to it, and its handler answers nothing outside `/dashboard/`.
  let lanServer: Server | undefined;
  // `closeAllConnections` knows a connection only once its TLS handshake is done. One that says
  // nothing would hold up the daemon's end until Node gives the handshake up, two minutes later.
  const lanSockets = new Set<Socket>();
  const endLanSockets = () => {
    for (const socket of lanSockets) socket.destroy();
  };
  const lan = dashboard?.lan;
  if (lan) {
    try {
      const lanGate = new TransportGate(auth, host, authorizer, undefined, {
        peerAllowed: lan.peerAllowed,
        hosts: () => lanHosts(lan),
      });
      lanServer = createTlsServer(
        { cert: lan.tls.cert, key: lan.tls.key, minVersion: "TLSv1.2" },
        handlerFor(lanGate, "lan"),
      );
      const listening = lanServer;
      listening.on("connection", (socket: Socket) => {
        lanSockets.add(socket);
        socket.once("close", () => lanSockets.delete(socket));
      });
      await new Promise<void>((resolve, reject) => {
        listening.once("error", reject);
        lan.platform.listen(listening, lan.bindHost, lan.port, () => resolve());
      });
      lan.port = (listening.address() as AddressInfo).port;
    } catch (e) {
      const stop = (listener: Server | undefined) =>
        listener?.listening
          ? new Promise<void>((resolve) => {
              listener.close(() => resolve());
              listener.closeAllConnections();
            })
          : undefined;
      endLanSockets();
      await Promise.allSettled([
        stop(server),
        stop(ingress?.server),
        stop(lanServer),
        detachSocket?.(),
        ingress?.detach?.(),
      ]);
      throw e;
    }
  }
  const { port } = server.address() as AddressInfo;
  const url = `http://${host}:${port}`;
  // An IPv6 loopback in brackets, so the dashboard's URL parses.
  listening.url = host.includes(":") && !host.startsWith("[") ? `http://[${host}]:${port}` : url;
  const continuationModel = ctx.continuationAdmissions;
  const recoverContinuations =
    continuationModel && ctx.submissionWorkspaceId && auth.mode === "token"
      ? async () => {
          // Existing continuations may drain; the full idle fence still refuses timer entry.
          if (maintenance.existingWorkClosed()) return;
          await continuationModel.recoverBatch(async (entry) => {
            const credentialId = entry.actor?.credentialId;
            if (!credentialId || entry.workspaceId !== ctx.submissionWorkspaceId) return undefined;
            const checked = auth.credentials.current(credentialId);
            if (!checked.ok || checked.principal.id !== entry.principalId) return undefined;
            const principal = checked.principal;
            if (!holds(principal, "runs.control") || (entry.command.decision && !holds(principal, "inputs.answer")))
              return undefined;
            if (!(await authorizer.runs.allows(principal, entry.receipt.runId))) return undefined;
            return {
              workspaceId: entry.workspaceId,
              authorizer,
              executionAuthority: authorizer.executionResumeAuthority(principal),
              current: async () => {
                const current = auth.credentials.current(credentialId);
                if (!current.ok || current.principal.id !== entry.principalId) throw authInvalid();
                return current.principal;
              },
            };
          });
        }
      : undefined;
  // Only once the daemon is up: a failed start leaves no timer behind.
  mobileOutbox?.start();
  ctx.evals?.service.start();
  // Members are read once this daemon serves: the first read of each now.
  dashboardHub?.start();
  return {
    host,
    port,
    url,
    ...(recoverContinuations ? { recoverContinuations } : {}),
    ...(detachSocket ? { socketUrl: socketUrlFor(url) } : {}),
    ...(ingress ? { ingressSocket: ingress.path } : {}),
    ...(mobileOutbox ? { mobileOutbox } : {}),
    ...(ctx.evals ? { stopEvals: () => ctx.evals!.service.close() } : {}),
    ...(lan && lanServer ? { dashboardLan: { url: lanUrl(lan), fingerprint: lan.fingerprint, peers: lan.peers } } : {}),
    close: () => {
      closing ??= Promise.resolve().then(async () => {
        // Automatic admission attachment verifies durable receipts outside the
        // RPC handler. Fence it now and retain its reads through settlement.
        const admissionsStopped = opts.admissionRetries?.close();
        const evalsStopped = ctx.evals?.service.close();
        const outboxStopped = mobileOutbox?.close();
        dashboardWatches?.close();
        dashboardRuntime?.signInRequests?.table.close();
        const hubClosed = dashboardHub?.close();
        // Stop accepting HTTP immediately; upgraded connections need separate closure.
        const stopped = new Promise<void>((resolve, reject) => {
          server.close((e) => (e ? reject(e) : resolve()));
          server.closeAllConnections();
        });
        const ingressStopped = ingress
          ? new Promise<void>((resolve, reject) => {
              ingress.server.close((e) => (e ? reject(e) : resolve()));
              ingress.server.closeAllConnections();
            })
          : undefined;
        const lanStopped = lanServer
          ? new Promise<void>((resolve, reject) => {
              lanServer.close((e) => (e ? reject(e) : resolve()));
              lanServer.closeAllConnections();
              endLanSockets();
            })
          : undefined;
        await Promise.all([stopped, detachSocket?.(), ingressStopped, ingress?.detach?.(), lanStopped]);
        // Every coordinator turn ends and every coordinator session closes with the daemon.
        await coordinatorService?.shutdown();
        // Handler rejection still settles its work. Dispatch retains the original error.
        await Promise.allSettled(pending);
        await admissionsStopped;
        await outboxStopped;
        await evalsStopped;
        await ctx.ui?.close();
        await usage?.close();
        await hubClosed;
      });
      return closing;
    },
  };
}
