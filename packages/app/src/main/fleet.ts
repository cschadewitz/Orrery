/**
 * The machines the app watches besides the one it is focused on (#882).
 *
 * `./workspace.ts` owns exactly one daemon: the **focused** one, the only target any write,
 * draft or resource call goes to. This module owns every other daemon on screen — the
 * saved SSH profiles and HTTPS connections a person chose to watch, and the bundled daemon the workspace parked
 * when focus moved to a remote one. Each watched machine is a {@link Member} with its own
 * client, push stream, cursor, credential (a profile lease, or an HTTPS connection's sealed credential) and two fences:
 *
 * - `generation` counts this member's connections. It goes up when the member is opened,
 *   closed or suspended because it became the focused target, and every stream callback and
 *   every read captures it, so a frame or a late reply from an old connection is dropped
 *   rather than painted onto the new one.
 * - `scope` counts the daemon identities seen on the current connection. A reconnect that
 *   lands on another store (`hello.identity` changed) bumps it, clears what was shown and
 *   reads again, so one store's runs never appear under another's name.
 *
 * Nothing here can write. The port a member reads through has `runsList`, `inputsList` and
 * `subscribe` only, and focusing a machine is not done here: it goes through the existing
 * `ConnectionTarget` path (authenticated probe, then the all-window draft guard), after
 * which {@link Fleet.setFocused} suspends the member whose daemon is now the workspace's,
 * so one daemon is never streamed twice.
 *
 * A machine that drops out is not zero work. Its last answer stays on screen, marked with
 * the moment it went quiet; only a machine that has never answered shows no work, and it
 * says "not read yet" rather than "nothing". A reconnect reads the whole picture again
 * (`runs.list`, `inputs.list`) rather than replaying frames, so a resumed stream can never
 * duplicate anything.
 *
 * Electron-free so the per-target fencing is a plain test (`test/fleet.test.ts`).
 */
import type { ConnectionState } from "@orrery/design";
import { COORDINATOR_THREADS_LIST_MAX, COORDINATOR_THREADS_LIST_METHOD, elicitationOf } from "@orrery/protocol";
import type {
  CoordinatorThreadsListParams,
  CoordinatorThreadsListResult,
  DaemonNotification,
  HelloResult,
  InputsListParams,
  InputsListResult,
  RunsListParams,
  RunsListResult,
  SessionSlotsSummary,
} from "@orrery/protocol";
import { appSpeaks } from "../client/protocol-window.js";
import type { RetryCount, SubscriptionState } from "../client/subscription.js";
import type { AlertItem, AlertsUpdate } from "../bridge.js";
import type { FleetCoordinator, FleetMachine, FleetSnapshot, FleetWork } from "../daemon-connection.js";

export type {
  FleetCoordinator,
  FleetInput,
  FleetMachine,
  FleetRun,
  FleetSnapshot,
  FleetWork,
} from "../daemon-connection.js";
import { connectionStateFor, QUIET_MS } from "./connection-state.js";
import { connectionFailure } from "./connection-target.js";
import { authenticationCode } from "../client/auth.js";

/** The run statuses a machine's row counts as work in progress. */
export const ACTIVE_STATUSES = ["running", "waiting", "blocked", "held"] as const;
/** How many active runs one machine's section lists; the count beside it is the whole total. */
export const FLEET_RUN_LIMIT = 50;
/** How many of a machine's newest failures it checks against the failures it saw happen. */
const FAILED_LOOKBACK = 20;
/** Coalesce a burst of frames into one read. */
export const REFRESH_DELAY_MS = 300;
/** Retry a machine whose tunnel or first probe failed: quickly at first, then once a minute. */
export const REOPEN_BACKOFF_MS = [2_000, 5_000, 15_000, 30_000, 60_000] as const;

/** Which notifications can change what a machine's section shows. */
const REFRESHING = new Set<DaemonNotification["method"]>([
  "run.changed",
  "step.changed",
  "input.opened",
  "input.answered",
  "input.invalidated",
]);
/**
 * What else can change a watched machine's section (#1901): its coordinator threads, read only
 * when it lists them. Not the focused machine's, whose coordinator the panel reads itself.
 */
const MEMBER_REFRESHING = new Set<DaemonNotification["method"]>([...REFRESHING, "coordinator.changed"]);

/** What the fleet reads a daemon through. Reads and the push stream only — no writes. */
export interface FleetReader {
  runsList(params: Partial<RunsListParams>): Promise<RunsListResult>;
  inputsList(params: Partial<InputsListParams>): Promise<InputsListResult>;
  /**
   * The caller's coordinator threads (#1901), asked only of a watched machine whose `hello.methods`
   * lists `coordinator.threads.list`. A read, like the two above.
   */
  coordinatorThreadsList?(params: Partial<CoordinatorThreadsListParams>): Promise<CoordinatorThreadsListResult>;
}
export interface FleetClient extends FleetReader {
  subscribe(options: {
    params: Record<string, never>;
    onNotification: (notification: DaemonNotification) => void;
    onState: (state: SubscriptionState, retries: RetryCount) => void;
  }): { close(): void; readonly lastSeq?: number | undefined };
}

/** A machine to watch: a saved SSH profile or HTTPS connection, or this computer's parked bundled daemon. */
export type FleetTarget =
  | {
      kind: "profile";
      id: string;
      name: string;
      destination: string;
      /**
       * The profile's revision in `RemoteProfiles`: it moves on every edit, credential import,
       * host-key reset or removal, so a change that keeps the name and destination still
       * reopens the member and drops what the old credential read.
       */
      revision: number;
    }
  | {
      /** A saved HTTPS connection (#1811). */
      kind: "https";
      id: string;
      name: string;
      url: string;
      /** The connection's revision in `HttpsConnections`: moves on every edit or credential change. */
      revision: number;
    }
  | { kind: "bundled"; url: string; tokenFile?: string | undefined; workspace: string };

export function fleetKey(target: FleetTarget): string {
  return target.kind === "bundled" ? "bundled" : `${target.kind}:${target.id}`;
}

/** One open connection to a watched machine. Released when the member closes. */
export interface FleetConnection {
  client: FleetClient;
  /** A sentence for a failure the transport can explain (a profile's tunnel). */
  explainFailure?: (error: unknown) => string | undefined;
  release(): Promise<void>;
}

/** The focused target, as `index.ts` sees it through the workspace and the connection machine. */
export interface FocusedMachine {
  key: string;
  /** The focused daemon's verified `workspaceId`, which its alerts are deduplicated by. */
  workspaceId?: string | undefined;
  name: string;
  detail: string;
  /** The workspace's connection epoch; a focused read is dropped if it moves. */
  epoch: number;
  state: ConnectionState;
  /**
   * The app's current authority on the focused daemon (`ConnectionMachine.authority`):
   * undefined from a refusal until a fresh authenticated hello grants a new one. The
   * workspace id above survives a refusal; the authority to act on it does not. A focused
   * read or click is only good under the grant it started under.
   */
  authority: number | undefined;
  since: string;
}

export interface FleetDeps {
  /** Open a watched machine's connection. `onHello` fires on every verified (re)connect. */
  open(target: FleetTarget, hooks: { onHello: (hello: HelloResult) => void }): Promise<FleetConnection>;
  /** The focused daemon's reader and epoch, read at call time. */
  focusedReader(): { reader: FleetReader; epoch: number } | undefined;
  onChange(snapshot: FleetSnapshot): void;
  /** Alerts from every machine that is not focused; the focused one's come from its renderer. */
  onAlerts(update: AlertsUpdate): void;
  onError?: (message: string) => void;
  /** The machine's daemon refused the credential. */
  onRefused?: (target: FleetTarget) => void;
  now?: () => number;
  quietMs?: number;
  refreshDelayMs?: number;
  reopenBackoffMs?: readonly number[];
}

interface Work {
  work: FleetWork;
  failed: { id: string; name: string; at: string; message?: string }[];
}

/**
 * Where one store's alerts are told apart from another's: every item id is `<scope>␁<id>`,
 * and the scope is the verified workspace (`ws:<workspaceId>`), never the profile or URL
 * that reached it. The same store keeps the same alert ids whichever way it is reached and
 * whether or not it is focused; a different store behind the same profile gets new ones.
 */
export function machineAlertId(scope: string, id: string): string {
  return `${scope}\u0001${id}`;
}

/** The alert scope for a verified workspace, or for a machine that has none yet. */
export function alertScope(workspaceId: string | undefined, key: string): string {
  return workspaceId ? `ws:${workspaceId}` : key;
}

/**
 * Label one machine's alert items: a machine-scoped id, the machine on the item for the
 * click, and the machine's name in the words when there is more than one machine to tell
 * apart. Used for the focused machine's items as well, so an alert keeps one id when focus
 * moves to or from its machine and is not posted twice.
 */
export function labelAlerts(
  items: readonly AlertItem[],
  machine: {
    key: string;
    name: string;
    focused: boolean;
    scope: string;
    workspaceId?: string | undefined;
    grant?: number | undefined;
  },
  named: boolean,
): AlertItem[] {
  return items.map((item) => ({
    ...item,
    id: machineAlertId(machine.scope, item.id),
    ...(named ? { title: `${item.title} on ${machine.name}` } : {}),
    machine: {
      key: machine.key,
      name: machine.name,
      focused: machine.focused,
      ...(machine.workspaceId ? { workspaceId: machine.workspaceId } : {}),
      ...(machine.grant !== undefined ? { grant: machine.grant } : {}),
    },
  }));
}

function summarize(runs: RunsListResult, inputs: InputsListResult): FleetWork {
  return {
    runs: runs.runs.map((run) => ({
      id: run.id,
      name: run.name,
      status: run.status,
      ...(run.waitingOn ? { waitingOn: run.waitingOn } : {}),
      ...(run.waitingDetail ? { waitingDetail: run.waitingDetail } : {}),
      ...(run.operations
        ? {
            operations: {
              lastActivityAt: run.operations.lastActivityAt,
              progress: run.operations.progress,
              ...(run.operations.owner ? { owner: run.operations.owner } : {}),
            },
          }
        : {}),
    })),
    activeTotal: runs.total,
    inputs: inputs.inputs.map((input) => ({
      id: input.id,
      // An agent's question (#1133) holds the agent's turn like a permission ask.
      tier: input.kind === "permission" || elicitationOf(input.context) ? "permission" : "gate",
      runId: input.runId,
      runName: input.runName,
      question: input.question,
      requestedAt: input.requestedAt,
    })),
    waiting: inputs.waiting,
    asOf: inputs.asOf,
  };
}

/**
 * How many pages of `coordinator.threads.list` one read of a watched machine follows (#1901): up to
 * this many times `COORDINATOR_THREADS_LIST_MAX` open threads. Past it the counts are partial, and the
 * Machines view says the check was incomplete rather than reading a clean first page as "nothing".
 */
export const COORDINATOR_WAITING_MAX_PAGES = 5;

/**
 * Whether a coordinator waits on the person (#1901): the open threads with an action proposed and
 * waiting, and how many actions, across the pages of `coordinator.threads.list` read. A thread
 * listed twice (updated while paging) counts once, as first seen. `partial` when the last page read
 * still had a next cursor: the counts are then at least these, and a zero is not a known zero.
 */
export function coordinatorWaiting(pages: readonly CoordinatorThreadsListResult[]): FleetCoordinator {
  const seen = new Map<string, CoordinatorThreadsListResult["threads"][number]>();
  for (const page of pages) for (const thread of page.threads) if (!seen.has(thread.id)) seen.set(thread.id, thread);
  const waiting = [...seen.values()].filter((thread) => thread.status === "open" && thread.pendingActions > 0);
  return {
    threads: waiting.length,
    actions: waiting.reduce((sum, thread) => sum + thread.pendingActions, 0),
    partial: pages.at(-1)?.nextCursor !== undefined,
  };
}

/**
 * The coordinator's part of a watched machine's work (#1901), or undefined when it is not known:
 * the machine does not list the method (the `coordinator` flag is off there, or the credential may
 * not read it), or a read failed. A failure here is not the machine's failure: its runs and asks
 * are still shown, and the coordinator line is simply left out rather than read as "nothing".
 * Follows `nextCursor` for at most `COORDINATOR_WAITING_MAX_PAGES` pages, and stops early on a
 * cursor it has already followed; either way the result is then partial, never a clean zero.
 */
async function readCoordinator(
  reader: FleetReader,
  methods: readonly string[] | undefined,
): Promise<FleetCoordinator | undefined> {
  const list = reader.coordinatorThreadsList?.bind(reader);
  if (!list || !methods?.includes(COORDINATOR_THREADS_LIST_METHOD)) return undefined;
  try {
    const pages: CoordinatorThreadsListResult[] = [];
    const followed = new Set<string>();
    let cursor: string | undefined;
    do {
      const page = await list({
        status: "open",
        limit: COORDINATOR_THREADS_LIST_MAX,
        ...(cursor !== undefined ? { cursor } : {}),
      });
      pages.push(page);
      cursor = page.nextCursor;
      if (cursor === undefined || followed.has(cursor)) break;
      followed.add(cursor);
    } while (pages.length < COORDINATOR_WAITING_MAX_PAGES);
    return coordinatorWaiting(pages);
  } catch {
    return undefined;
  }
}

async function readWork(
  reader: FleetReader,
  failedIds: ReadonlySet<string> | undefined,
  methods?: readonly string[],
): Promise<Work> {
  const [runs, inputs, failed, coordinator] = await Promise.all([
    // `operations` (#340, protocol 2.3) is each listed row's console line: step counts, last
    // activity, owner. Read for these rows only; an older daemon ignores it and sends none.
    reader.runsList({ status: [...ACTIVE_STATUSES], limit: FLEET_RUN_LIMIT, operations: true }),
    reader.inputsList({}),
    failedIds?.size ? reader.runsList({ status: ["failed"], limit: FAILED_LOOKBACK }) : undefined,
    readCoordinator(reader, methods),
  ]);
  return {
    work: { ...summarize(runs, inputs), ...(coordinator ? { coordinator } : {}) },
    failed: (failed?.runs ?? [])
      .filter((run) => failedIds?.has(run.id))
      .map((run) => ({
        id: run.id,
        name: run.name,
        at: run.finishedAt ?? run.createdAt,
        ...(run.error?.message ? { message: run.error.message } : {}),
      })),
  };
}

/** One watched machine. */
class Member {
  generation = 0;
  scope = 0;
  /**
   * What this member's alerts were read under. It moves whenever what was retained is
   * dropped (a refusal, another store, no identity), so a notification posted before that
   * routes nowhere after it, even once the same store is verified again.
   */
  grant = 1;
  connection: FleetConnection | undefined;
  stream: { close(): void; readonly lastSeq?: number | undefined } | undefined;
  link: SubscriptionState = "connecting";
  retries: RetryCount = { consecutive: 0, atCap: 0 };
  compatible = true;
  /** The identity the current connection last verified, for noticing a reboot or another store. */
  identity: HelloResult["identity"];
  /**
   * The workspace an authenticated `hello` on *this* connection verified, and still
   * authorized. Cleared on every close or reopen and on any loss of authorization; what was
   * retained is shown only while it names the same workspace.
   */
  verified: string | undefined;
  slots: SessionSlotsSummary | undefined;
  /** `hello.methods` on the current connection: what may be read there beyond runs and asks (#1901). */
  methods: readonly string[] | undefined;
  /**
   * What the machine last said, bound to the workspace that said it. Kept, and marked stale,
   * while that same verified workspace is away; hidden until a reopened connection verifies
   * that workspace again, and dropped the moment a different one, none, or a refusal answers.
   */
  retained: (Work & { workspaceId: string }) | undefined;
  /** Runs this connection saw fail; only these become failure alerts. */
  failedIds = new Set<string>();
  reason: string | undefined;
  /** When it stopped being live. Undefined while live or before it ever was. */
  wentQuietAt: number | undefined;
  everLive = false;
  suspended = false;
  refreshTimer: ReturnType<typeof setTimeout> | undefined;
  quietTimer: ReturnType<typeof setTimeout> | undefined;
  reopenTimer: ReturnType<typeof setTimeout> | undefined;
  reopenAttempt = 0;
  reading = false;
  readAgain = false;
  constructor(public target: FleetTarget) {}
  get key(): string {
    return fleetKey(this.target);
  }
}

export class Fleet {
  private readonly members = new Map<string, Member>();
  /** Profiles let go of while they are changed; see `whileReleased`. */
  private readonly held = new Map<string, number>();
  private focused: FocusedMachine | undefined;
  private focusedWork: { epoch: number; work: FleetWork } | undefined;
  private focusedReadEpoch = 0;
  private focusedTimer: ReturnType<typeof setTimeout> | undefined;
  private focusedReading = false;
  private focusedReadAgain = false;
  private closed = false;
  private readonly now: () => number;
  private readonly quietMs: number;
  private readonly refreshDelayMs: number;
  private readonly backoff: readonly number[];

  constructor(private readonly deps: FleetDeps) {
    this.now = deps.now ?? Date.now;
    this.quietMs = deps.quietMs ?? QUIET_MS;
    this.refreshDelayMs = deps.refreshDelayMs ?? REFRESH_DELAY_MS;
    this.backoff = deps.reopenBackoffMs ?? REOPEN_BACKOFF_MS;
  }

  /** The key of the machine writes go to, if one is focused. */
  get focusedKey(): string | undefined {
    return this.focused?.key;
  }

  /**
   * Where a click on an alert may go now (#882). Its machine counts as focused only while
   * the focused target is that machine, still authorized, *and* still verified on the store
   * the alert came from; a watched machine likewise has to still be verified on it. Anything else (a
   * profile repointed at another daemon, a machine refused or no longer watched) is a stale
   * click and answers undefined, so it opens nothing rather than a route on the wrong store.
   * An alert with no machine predates the fleet and is passed through.
   */
  routeAlert(item: AlertItem): AlertItem | undefined {
    const machine = item.machine;
    if (!machine) return item;
    const focused = this.focused?.key === machine.key;
    if (focused && this.focused?.authority === undefined) return undefined;
    // The click belongs to the authority that read it: the focused connection's grant or the
    // watched member's, never the other's (their numbers are separate counters). One read
    // under a grant that has since been lost (a refusal, even one a same-store hello answered
    // again) is stale too. Callers resolve a still-open item to its newest statement first.
    const grant = focused ? this.focused?.authority : this.members.get(machine.key)?.grant;
    if (machine.focused !== focused || machine.grant === undefined || machine.grant !== grant) return undefined;
    const now = focused ? this.focused?.workspaceId : this.verifiedOn(machine.key);
    if (now !== machine.workspaceId || (!focused && now === undefined)) return undefined;
    return { ...item, machine: { ...machine, focused } };
  }

  private verifiedOn(key: string): string | undefined {
    const member = this.members.get(key);
    return member && !member.suspended ? member.verified : undefined;
  }

  /**
   * Let go of a watched profile's connection while `run` changes the profile, then watch it
   * again. A profile is not edited, removed, reset or given a credential while any tunnel of
   * it is open (#875), and a watched machine's lease is one; this lets the person change a
   * profile they are watching without having to stop watching it first. A run that removes
   * the profile or stops watching it leaves it closed.
   */
  async whileReleased<T>(profileId: string, run: () => T | Promise<T>): Promise<T> {
    const key = `profile:${profileId}`;
    this.held.set(key, (this.held.get(key) ?? 0) + 1);
    const member = this.members.get(key);
    try {
      if (member) {
        await this.closeMember(member);
        this.publish();
      }
      return await run();
    } finally {
      const left = (this.held.get(key) ?? 1) - 1;
      if (left > 0) this.held.set(key, left);
      else {
        this.held.delete(key);
        const now = this.members.get(key);
        if (now && !now.suspended && !now.connection) void this.openMember(now);
      }
    }
  }

  /** Whether a watched machine's connection currently uses this profile. */
  usesProfile(id: string): boolean {
    const member = this.members.get(`profile:${id}`);
    return Boolean(member && !member.suspended && member.connection);
  }

  /**
   * Replace the set of watched machines. Members still wanted keep their connection; new
   * ones open; dropped ones close. A profile or HTTPS connection that changed in any way (its
   * revision rises on an edit, a reset host key or an imported credential) reopens and drops what it showed.
   */
  setTargets(targets: readonly FleetTarget[]): void {
    if (this.closed) return;
    const wanted = new Map(targets.map((target) => [fleetKey(target), target]));
    for (const [key, member] of this.members) {
      const next = wanted.get(key);
      if (!next) {
        void this.closeMember(member);
        this.members.delete(key);
      } else if (JSON.stringify(next) !== JSON.stringify(member.target)) {
        void this.closeMember(member);
        member.target = next;
        this.forget(member);
        member.everLive = false;
        member.wentQuietAt = undefined;
        if (!member.suspended) void this.openMember(member);
      }
    }
    for (const [key, target] of wanted) {
      if (this.members.has(key)) continue;
      const member = new Member(target);
      this.members.set(key, member);
      member.suspended = key === this.focused?.key;
      if (!member.suspended) void this.openMember(member);
    }
    this.publish();
  }

  /**
   * The focused target changed or its connection state did. A watched machine that is now
   * the focused one is suspended (the workspace streams it); one that stopped being focused
   * opens again.
   */
  setFocused(focused: FocusedMachine | undefined): void {
    if (this.closed) return;
    const previous = this.focused;
    this.focused = focused;
    if (
      previous?.epoch !== focused?.epoch ||
      previous?.key !== focused?.key ||
      previous?.authority !== focused?.authority
    ) {
      this.focusedWork = undefined;
      this.focusedReadEpoch += 1;
    }
    for (const member of this.members.values()) {
      const shouldSuspend = member.key === focused?.key;
      if (shouldSuspend && !member.suspended) {
        member.suspended = true;
        void this.closeMember(member);
      } else if (!shouldSuspend && member.suspended) {
        member.suspended = false;
        void this.openMember(member);
      }
    }
    if (focused && focused.authority !== undefined && focused.state !== "disconnected" && focused.state !== "mismatch")
      this.focusedChanged();
    this.publish();
  }

  /** A frame arrived on the focused stream, or it (re)connected: read the focused machine again soon. */
  focusedChanged(notification?: DaemonNotification): void {
    if (this.closed || !this.focused) return;
    if (notification && !REFRESHING.has(notification.method)) return;
    if (this.focusedTimer) return;
    this.focusedTimer = setTimeout(() => {
      this.focusedTimer = undefined;
      void this.readFocused();
    }, this.refreshDelayMs);
  }

  get snapshot(): FleetSnapshot {
    const machines: FleetMachine[] = [];
    const focused = this.focused;
    if (focused) {
      const watched = this.members.get(focused.key);
      const work = this.focusedWork?.epoch === focused.epoch ? this.focusedWork.work : undefined;
      machines.push({
        key: focused.key,
        name: focused.name,
        detail: focused.detail,
        focused: true,
        watched: Boolean(watched && watched.target.kind !== "bundled"),
        state: focused.state,
        ...(focused.state === "live" || focused.state === "file" ? {} : { staleSince: focused.since }),
        ...(work ? { work } : {}),
        ...(watched?.slots ? { slots: watched.slots } : {}),
      });
    }
    const ordered = [...this.members.values()].sort(
      (a, b) => Number(b.target.kind === "bundled") - Number(a.target.kind === "bundled"),
    );
    for (const member of ordered) {
      if (member.suspended) continue;
      machines.push(this.machine(member));
    }
    return { machines };
  }

  /** Close every connection. Nothing is published after this. */
  async close(): Promise<void> {
    this.closed = true;
    if (this.focusedTimer) clearTimeout(this.focusedTimer);
    this.focusedTimer = undefined;
    const releases = [...this.members.values()].map((member) => this.closeMember(member));
    this.members.clear();
    await Promise.allSettled(releases);
  }

  /* ---------- one member ---------- */

  /**
   * What may be shown for a member: its retained answer, only while this connection has
   * verified the same workspace that gave it and nothing has refused it since.
   */
  private shown(member: Member): Member["retained"] {
    const retained = member.retained;
    return retained && !member.suspended && member.verified === retained.workspaceId ? retained : undefined;
  }

  /** Drop everything a member retained: another store, no identity, or no authority. */
  private forget(member: Member): void {
    member.scope += 1;
    member.grant += 1;
    member.retained = undefined;
    member.failedIds = new Set();
  }

  /** Authorization was lost: nothing read under it may stay on screen or in an alert. */
  private refused(member: Member, reason: string): void {
    member.verified = undefined;
    member.reason = reason;
    this.forget(member);
    this.deps.onRefused?.(member.target);
  }

  private machine(member: Member): FleetMachine {
    const target = member.target;
    const shown = this.shown(member);
    return {
      key: member.key,
      name: target.kind === "bundled" ? "This computer" : target.name,
      detail:
        target.kind === "profile"
          ? `ssh ${target.destination}`
          : target.kind === "https"
            ? target.url
            : "Bundled daemon",
      focused: false,
      request: target.kind === "profile" ? { profile: target.id } : target.kind === "https" ? target.url : null,
      watched: target.kind !== "bundled",
      state: this.stateOf(member),
      ...(member.wentQuietAt !== undefined && member.link !== "live"
        ? { staleSince: new Date(member.wentQuietAt).toISOString() }
        : {}),
      ...(member.reason ? { reason: member.reason } : {}),
      ...(shown ? { work: shown.work } : {}),
      ...(member.verified && member.slots ? { slots: member.slots } : {}),
    };
  }

  /** The design's five states, with the same five quiet seconds the status bar keeps. */
  private stateOf(member: Member): ConnectionState {
    if (member.reason && !member.connection) return member.compatible ? "disconnected" : "mismatch";
    const state = connectionStateFor({
      link: member.link,
      compatible: member.compatible,
      daemonGone: false,
      failuresAtCap: member.retries.atCap,
      fileMode: false,
    });
    if (
      state === "reconnecting" &&
      member.everLive &&
      member.wentQuietAt !== undefined &&
      this.now() - member.wentQuietAt < this.quietMs
    )
      return "live";
    return state;
  }

  private async openMember(member: Member): Promise<void> {
    if (this.closed || member.suspended || this.held.has(member.key)) return;
    const generation = ++member.generation;
    member.link = "connecting";
    member.retries = { consecutive: 0, atCap: 0 };
    member.compatible = true;
    member.identity = undefined;
    member.methods = undefined;
    // Hidden, not dropped: shown again only once this connection verifies the same workspace.
    member.verified = undefined;
    member.scope += 1;
    member.failedIds = new Set();
    let connection: FleetConnection;
    try {
      connection = await this.deps.open(member.target, {
        onHello: (hello) => this.helloed(member, generation, hello),
      });
    } catch (error) {
      if (generation !== member.generation) return;
      if (authenticationCode(error)) this.refused(member, connectionFailure(error));
      else member.reason = connectionFailure(error);
      this.markQuiet(member);
      this.scheduleReopen(member, generation);
      this.publish();
      return;
    }
    if (generation !== member.generation || this.closed) {
      await connection.release().catch(() => undefined);
      return;
    }
    member.connection = connection;
    member.reason = undefined;
    member.stream = connection.client.subscribe({
      params: {},
      onNotification: (notification) => {
        if (generation !== member.generation) return;
        if (
          notification.method === "run.changed" &&
          notification.params.event === "run.failed" &&
          member.failedIds.size < 1_000
        )
          member.failedIds.add(notification.params.runId);
        if (MEMBER_REFRESHING.has(notification.method)) this.scheduleRead(member, generation);
      },
      onState: (state, retries) => {
        if (generation !== member.generation) return;
        this.linkChanged(member, generation, state, retries);
      },
    });
    this.publish();
  }

  private helloed(member: Member, generation: number, hello: HelloResult): void {
    if (generation !== member.generation) return;
    member.compatible = appSpeaks(hello.protocol);
    member.slots = hello.sessionSlots;
    member.methods = hello.methods;
    const next = hello.identity;
    const previous = member.identity;
    member.identity = next;
    if (!next) {
      // A daemon that will not say which store it serves cannot vouch for anything shown.
      member.verified = undefined;
      this.forget(member);
    } else {
      if (member.retained && member.retained.workspaceId !== next.workspaceId) {
        // Another store answers behind this machine now — after a reopen too, where there is
        // no previous identity on the connection to compare with: what was retained is the
        // other store's, and is dropped rather than shown under this name.
        this.forget(member);
      } else if (previous && next.instanceId !== previous.instanceId) {
        // The same store rebooted: its history may have rewound, so no read in flight lands.
        member.scope += 1;
      }
      member.verified = next.workspaceId;
    }
    this.publish();
  }

  private linkChanged(member: Member, generation: number, state: SubscriptionState, retries: RetryCount): void {
    const was = member.link;
    member.link = state;
    member.retries = retries;
    if (state === "live") {
      member.everLive = true;
      member.wentQuietAt = undefined;
      member.reason = undefined;
      member.reopenAttempt = 0;
      // A (re)connect reads the whole picture again rather than trusting resumed frames.
      this.scheduleRead(member, generation, 0);
    } else {
      if (was === "live") this.markQuiet(member);
      if (state === "auth-failed") this.refused(member, connectionFailure({ error: { code: "AUTH_INVALID" } }));
    }
    this.publish();
  }

  private markQuiet(member: Member): void {
    if (member.wentQuietAt === undefined && member.everLive) {
      member.wentQuietAt = this.now();
      if (member.quietTimer) clearTimeout(member.quietTimer);
      // Re-publish when the quiet window ends, so `reconnecting` shows without a new input.
      member.quietTimer = setTimeout(() => {
        member.quietTimer = undefined;
        this.publish();
      }, this.quietMs + 1);
    }
  }

  private scheduleReopen(member: Member, generation: number): void {
    if (member.reopenTimer || this.closed) return;
    const delay = this.backoff[Math.min(member.reopenAttempt, this.backoff.length - 1)] ?? 60_000;
    member.reopenAttempt += 1;
    member.reopenTimer = setTimeout(() => {
      member.reopenTimer = undefined;
      if (generation === member.generation && !member.connection) void this.openMember(member);
    }, delay);
  }

  private scheduleRead(member: Member, generation: number, delay = this.refreshDelayMs): void {
    if (member.refreshTimer) {
      if (delay > 0) return;
      clearTimeout(member.refreshTimer);
    }
    member.refreshTimer = setTimeout(() => {
      member.refreshTimer = undefined;
      void this.read(member, generation);
    }, delay);
  }

  private async read(member: Member, generation: number): Promise<void> {
    if (generation !== member.generation || member.link !== "live" || !member.connection) return;
    if (member.reading) {
      member.readAgain = true;
      return;
    }
    const scope = member.scope;
    const workspaceId = member.verified;
    // Nothing is read until this connection has verified which store it is talking to.
    if (!workspaceId) return;
    member.reading = true;
    try {
      const result = await readWork(member.connection.client, member.failedIds, member.methods);
      // A reply from an earlier connection, another store, or after a refusal is dropped.
      if (generation !== member.generation || scope !== member.scope || member.verified !== workspaceId || this.closed)
        return;
      member.retained = { ...result, workspaceId };
      this.publish();
    } catch (error) {
      if (generation !== member.generation) return;
      if (authenticationCode(error)) {
        this.refused(member, connectionFailure(error));
        this.publish();
        return;
      }
      const explained = member.connection?.explainFailure?.(error);
      this.deps.onError?.(`Could not read ${this.machine(member).name}: ${explained ?? connectionFailure(error)}`);
    } finally {
      member.reading = false;
      if (member.readAgain && generation === member.generation) {
        member.readAgain = false;
        this.scheduleRead(member, generation);
      }
    }
  }

  private closeMember(member: Member): Promise<void> {
    member.generation += 1;
    for (const timer of [member.refreshTimer, member.quietTimer, member.reopenTimer]) if (timer) clearTimeout(timer);
    member.refreshTimer = member.quietTimer = member.reopenTimer = undefined;
    member.reading = false;
    member.readAgain = false;
    member.stream?.close();
    member.stream = undefined;
    const connection = member.connection;
    member.connection = undefined;
    member.link = "closed";
    member.verified = undefined;
    return (
      connection?.release().catch(() => this.deps.onError?.("A watched machine's connection did not close")) ??
      Promise.resolve()
    );
  }

  /* ---------- the focused machine ---------- */

  private async readFocused(): Promise<void> {
    const source = this.deps.focusedReader();
    const focused = this.focused;
    if (!source || !focused || source.epoch !== focused.epoch || focused.authority === undefined) return;
    if (this.focusedReading) {
      this.focusedReadAgain = true;
      return;
    }
    this.focusedReading = true;
    const ticket = this.focusedReadEpoch;
    try {
      const { work } = await readWork(source.reader, undefined);
      if (this.closed || ticket !== this.focusedReadEpoch || this.focused?.epoch !== source.epoch) return;
      this.focusedWork = { epoch: source.epoch, work };
      this.publish();
    } catch {
      // The focused connection's own machine reports the failure; the section keeps what it had.
    } finally {
      this.focusedReading = false;
      if (this.focusedReadAgain) {
        this.focusedReadAgain = false;
        this.focusedChanged();
      }
    }
  }

  /* ---------- output ---------- */

  private publish(): void {
    if (this.closed) return;
    this.deps.onChange(this.snapshot);
    this.deps.onAlerts(this.alerts());
  }

  /** Waits and failures from every unfocused machine, labelled with the machine they are on. */
  private alerts(): AlertsUpdate {
    let waiting = 0;
    const items: AlertItem[] = [];
    for (const member of this.members.values()) {
      const shown = this.shown(member);
      if (!shown) continue;
      const name = this.machine(member).name;
      waiting += shown.work.waiting;
      const own: AlertItem[] = [
        ...shown.work.inputs.map<AlertItem>((input) => ({
          id: input.id,
          tier: input.tier,
          title: input.tier === "permission" ? `${input.runName} needs permission` : `${input.runName} is waiting`,
          body: input.question,
          runId: input.runId,
          inputId: input.id,
          since: input.requestedAt,
        })),
        ...shown.failed.map<AlertItem>((run) => ({
          id: run.id,
          tier: "failure",
          title: `${run.name} failed`,
          body: run.message ?? "The run will not proceed.",
          runId: run.id,
          since: run.at,
        })),
      ];
      items.push(
        ...labelAlerts(
          own,
          {
            key: member.key,
            name,
            focused: false,
            scope: alertScope(shown.workspaceId, member.key),
            workspaceId: shown.workspaceId,
            grant: member.grant,
          },
          true,
        ),
      );
    }
    return { waiting, items };
  }
}
