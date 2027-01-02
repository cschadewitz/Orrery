/**
 * The dashboard hub (#2012, docs/adr/0015-daemon-dashboard.md): a daemon whose configuration lists
 * `dashboard.members` reads each member's `dashboard.overview` and answers `dashboard.fleet` from
 * what it last read.
 *
 * Every read of a member goes through the link plumbing delegation and the coordinator share
 * (`delegation/links.ts`): `enrolledLink` for the member's `dashboard` enrollment, then
 * `withLinkedDaemon`, which has the member prove it is the enrolled workspace before the
 * credential is sent and checks its authority before anything is read, on every connection. The
 * hub holds no credential and builds no client of its own. On its own schedule it only ever asks a
 * member for `dashboard.overview`, by that fixed name. When a caller names the member on one of
 * the row reads (`daemon`, protocol 2.97), {@link DashboardHub.relay} asks it for that one read,
 * again by a fixed name from {@link HUB_RELAYED_METHODS}: no method name a caller sent is ever
 * passed on, and nothing is written.
 *
 * The rules it keeps, which are the app's Machines surface's (`packages/app/src/main/fleet.ts`,
 * #882) on the daemon side:
 *
 * - **In memory only.** A member's last overview is held while this daemon runs, and a restart
 *   starts every member at `never`. It is bound to the workspace and the credential the link
 *   verified when it was read: a link enrolled again, or bound to another workspace, drops it
 *   before anything is read with the new one.
 * - **The last answer is kept, and says how old it is.** A member that stops answering is
 *   `stale` with the overview it last gave and when; one never read is `never`. Neither is zero
 *   work: the hub adds up nothing.
 * - **What only a person can fix drops what was held.** A refused credential (`refused`), a
 *   daemon that is not the enrolled one (`identity-changed`) and one that serves no dashboard
 *   (`unsupported`) drop the held overview at once.
 * - **Generations.** Each read of a member carries the member's generation, and a reply is kept
 *   only while that is still the member's current one. A read past its deadline moves it on, so
 *   a late reply from an old connection is dropped.
 * - **Bounded.** At most {@link HUB_CONCURRENCY} members are read at once, each call has
 *   {@link HUB_CALL_DEADLINE_MS} and a whole read {@link HUB_READ_DEADLINE_MS}. A member is read
 *   every {@link HUB_WATCHED_POLL_MS} while someone watches the fleet ({@link DashboardHub.watch}:
 *   an open `dashboard.watch` that can hear it, counted) and every {@link HUB_IDLE_POLL_MS}
 *   otherwise; at most {@link HUB_RELAY_CONCURRENCY} relayed reads run at once; after a failure it is tried again after 2 seconds,
 *   doubling to {@link HUB_BACKOFF_MAX_MS}. A read past its deadline is answered `timed-out` at
 *   once and cancelled (its streams destroyed), but it keeps its slot until it has settled, so
 *   each bound counts the work actually out, not the callers still waiting. A poll and a relay
 *   that need a member's transport at once open one between them. An overview larger than
 *   {@link HUB_MEMBER_OVERVIEW_BYTES} is not held, so 16 members always fit one packet.
 * - **Nothing of a failure but a fixed word.** The error behind a state is never kept, logged or
 *   sent: not its message, a host name, an address or a credential id.
 * - **Changes are told, not what changed.** {@link DashboardHub.onChange} hears a member's id when
 *   its state, reason, release or held overview moved; what a caller may hear of that is the
 *   invalidations' business (`invalidations.ts`).
 */
import type { Duplex } from "node:stream";
import { ZodError } from "zod";
import { OrreryError, type RemoteDaemonSpec } from "@orrery/core";
import {
  DASHBOARD_AGENTS_METHOD,
  DASHBOARD_ATTENTION_METHOD,
  DASHBOARD_FILES_METHOD,
  DASHBOARD_FLEET_MAX_MEMBERS,
  DASHBOARD_OVERVIEW_METHOD,
  PROTOCOL_VERSION,
  takesHostReader,
  DASHBOARD_RUN_METHOD,
  DASHBOARD_RUNS_METHOD,
  isDashboardUnchanged,
  parseDashboardPacket,
  PROJECTION_PACKET_BYTES,
  type DashboardAgentsFullPacket,
  type DashboardAttentionFullPacket,
  type DashboardFilesFullPacket,
  type DashboardFleetMember,
  type DashboardMemberLink,
  type DashboardMemberOverview,
  type DashboardMemberReason,
  type DashboardMemberState,
  type DashboardRunFullPacket,
  type DashboardRunsFullPacket,
} from "@orrery/protocol";
import { TunnelRefusal } from "@orrery/protocol/remote-access";
import { remoteProfile } from "../delegation/index.js";
import { enrolledLink, linkTunnel, withLinkedDaemon, type EnrolledLink } from "../delegation/links.js";
import { RemoteFault, RemoteUnreachable, type StreamConnect } from "../delegation/remote-client.js";

/** How often a member is read while someone watches the fleet. */
export const HUB_WATCHED_POLL_MS = 5_000;
/** How often a member is read otherwise. */
export const HUB_IDLE_POLL_MS = 60_000;
/** Relayed reads (`daemon` on a row read) running at once, over every member. One more answers `busy`. */
export const HUB_RELAY_CONCURRENCY = 4;

/**
 * The only methods a hub relays to a member, each by this fixed name, and the packet kind each
 * answers. A relay names one of these keys; it never carries a method name a caller sent.
 */
export const HUB_RELAYED_METHODS = {
  runs: DASHBOARD_RUNS_METHOD,
  run: DASHBOARD_RUN_METHOD,
  attention: DASHBOARD_ATTENTION_METHOD,
  agents: DASHBOARD_AGENTS_METHOD,
  // The list of a run's files (#2547), and never their bytes: a relay carries one packet.
  files: DASHBOARD_FILES_METHOD,
} as const;
export type HubRelayedKind = keyof typeof HUB_RELAYED_METHODS;
interface RelayedPackets {
  runs: DashboardRunsFullPacket;
  run: DashboardRunFullPacket;
  attention: DashboardAttentionFullPacket;
  agents: DashboardAgentsFullPacket;
  files: DashboardFilesFullPacket;
}

/** What one relayed read came to. Nothing of a failure but a fixed word. */
export type HubRelayOutcome<K extends HubRelayedKind> =
  | { kind: "answered"; packet: RelayedPackets[K] }
  /** The member answered `RUN_NOT_FOUND`: a run it does not have, or does not show the hub. */
  | { kind: "not-found" }
  | { kind: "failed"; reason: DashboardMemberReason };
/** Each call to a member: the proof, `hello`, `operator.discover`, `dashboard.overview`. */
export const HUB_CALL_DEADLINE_MS = 5_000;
/** One whole read of a member, from opening its link to holding its overview. */
export const HUB_READ_DEADLINE_MS = 4 * HUB_CALL_DEADLINE_MS;
/** The first retry after a failure, doubled on each one after it up to {@link HUB_BACKOFF_MAX_MS}. */
export const HUB_BACKOFF_MIN_MS = 2_000;
export const HUB_BACKOFF_MAX_MS = 60_000;
/** Members read at once. */
export const HUB_CONCURRENCY = 4;
/** The largest overview held for one member: an even share of one packet. */
export const HUB_MEMBER_OVERVIEW_BYTES = Math.floor(PROJECTION_PACKET_BYTES / DASHBOARD_FLEET_MAX_MEMBERS);
/**
 * A `current` member whose last answer is older than this is shown `stale` (`late`): the slowest
 * poll and one whole read, so it never happens while reads are on time.
 */
export const HUB_LATE_AFTER_MS = HUB_IDLE_POLL_MS + HUB_READ_DEADLINE_MS;

/** A stream to the member's daemon, and the link's end. */
export interface HubTransport {
  connect: StreamConnect;
  close(): Promise<void>;
}

/** Opens the transport for a link. The default is the link's pinned tunnel (`linkTunnel`). */
export type HubDialer = (link: EnrolledLink) => Promise<HubTransport>;

/** Finds a member's enrolled link. The default is `enrolledLink` for the `dashboard` purpose. */
export type HubLinker = (remote: RemoteDaemonSpec, now: number) => EnrolledLink;

/** The clocks the hub reads and the timers it sets. */
export interface HubClock {
  /** Wall time in milliseconds, for `lastHeardAt`. */
  now(): number;
  /** Monotonic milliseconds, for intervals and ages. */
  monotonic(): number;
  setTimeout(run: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

const SYSTEM_CLOCK: HubClock = {
  now: () => Date.now(),
  monotonic: () => performance.now(),
  setTimeout: (run, ms) => {
    const timer = setTimeout(run, ms);
    timer.unref?.();
    return timer;
  },
  clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

/** How long one read of the saved member list answers for, so an open page costs one read at most. */
export const HUB_CONFIGURED_FOR_MS = 5_000;

/** What one read of a member came to. */
export type MemberReadOutcome =
  | { kind: "overview"; overview: DashboardMemberOverview; release: string }
  | { kind: "unchanged"; release: string }
  /** Nothing new, and nothing that says what was held is wrong: kept, and `stale`. */
  | { kind: "transient"; reason: DashboardMemberReason }
  | { kind: "refused" | "identity-changed"; reason: DashboardMemberReason }
  | { kind: "unsupported"; reason: DashboardMemberReason; release?: string | undefined };

/** What one read is given: the member, the link it is read over, and the revision it holds. */
export interface MemberReadRequest {
  readonly link: EnrolledLink;
  /** The revision of the overview held for this link, to ask `since`. */
  readonly since?: string | undefined;
}

export interface DashboardHubOptions {
  /** The directory the configuration was read from, where `auth/remotes/` is. */
  configDir: string;
  /** The configured remotes, read at each read so a route changed since enrollment is refused. */
  remotes: () => readonly RemoteDaemonSpec[];
  /** The ids of the members, in the configuration's order. At most {@link DASHBOARD_FLEET_MAX_MEMBERS}. */
  members: readonly string[];
  /**
   * The member ids the saved configuration lists now, so the fleet can say a restart is pending
   * (#2331). Never what is read: that is `members`. Left out, or failing, nothing is said.
   */
  configured?: () => Promise<readonly string[]>;
  /** Test seam: how a link's streams are opened. Default: its pinned ssh tunnel. */
  dial?: HubDialer;
  /** Test seam: how a member's link is found. Default: its `dashboard` enrollment on file. */
  link?: HubLinker;
  /** Test seam: how one connection over a link is proved and used. Default: `withLinkedDaemon`. */
  linked?: typeof withLinkedDaemon;
  clock?: HubClock;
  /** Overrides, for tests. */
  concurrency?: number;
  callDeadlineMs?: number;
  readDeadlineMs?: number;
  /** This daemon's name in the member's session list. */
  client?: string;
}

interface Held {
  overview: DashboardMemberOverview;
  /** What the link verified when it was read: a link that names another drops it. */
  binding: string;
  heardAt: number;
  heardMono: number;
}

interface Member {
  readonly id: string;
  generation: number;
  failures: number;
  reading: boolean;
  queued: boolean;
  timer?: unknown;
  /** When the last read began. */
  startedMono?: number | undefined;
  held?: Held | undefined;
  standing: { state: DashboardMemberState; reason?: DashboardMemberReason | undefined };
  release?: string | undefined;
  transport?: { key: string; transport: HubTransport } | undefined;
  /** A transport being opened, so a poll and a relay that need one at once open one. */
  dialing?: { key: string; opened: Promise<HubTransport> } | undefined;
}

/** What a change of a member is counted by: everything `fleet()` shows of it but its times. */
const standingOf = (member: Member): string =>
  JSON.stringify([member.standing.state, member.standing.reason, member.release, member.held?.overview.revision]);

/** The link's binding: the workspace and credential its enrollment verified. */
const bindingOf = (link: EnrolledLink): string =>
  JSON.stringify([link.enrollment.workspaceId, link.enrollment.principalId, link.enrollment.credentialId]);
/** Which tunnel a link needs: the same route, pins and credential reuse an open one. */
const transportKeyOf = (link: EnrolledLink): string =>
  JSON.stringify([link.profile, link.enrollment.keys, link.enrollment.credentialId]);

const linkKind = (remote: RemoteDaemonSpec | undefined): DashboardMemberLink => (remote?.tailnet ? "tailnet" : "ssh");

/** Tunnel refusals only a person can fix, as `delegation/index.ts` counts them. */
const PERMANENT_TUNNEL = new Set([
  "ssh-missing",
  "host-key-changed",
  "host-key-missing",
  "pin-write-failed",
  "auth-failed",
]);

/** The default dialer: the link's pinned tunnel, opened once and reused until it fails. */
export const tunnelDialer: HubDialer = async (link) => {
  const tunnel = linkTunnel(link);
  try {
    await tunnel.open();
  } catch (error) {
    await tunnel.close().catch(() => undefined);
    throw error;
  }
  return { connect: () => tunnel.connect(), close: () => tunnel.close() };
};

/**
 * What a failed read means for the member, as a fixed word. Reads the refusal's code and details
 * only, never its message.
 */
export function classifyMemberFailure(error: unknown): MemberReadOutcome {
  if (error instanceof OrreryError && error.code === "DELEGATION_REFUSED") {
    const details = (error.details ?? {}) as {
      reason?: unknown;
      changed?: unknown;
      expired?: unknown;
      status?: unknown;
    };
    switch (details.reason) {
      case "not-enrolled":
      case "profile-invalid":
        return { kind: "refused", reason: "not-enrolled" };
      case "credential-missing":
        return { kind: "refused", reason: details.expired === true ? "expired" : "not-enrolled" };
      case "auth":
        return { kind: "refused", reason: "credential-refused" };
      case "scope-changed":
        if (details.changed === "workspace") return { kind: "identity-changed", reason: "workspace-changed" };
        if (details.changed === "principal") return { kind: "identity-changed", reason: "principal-changed" };
        return { kind: "refused", reason: "scope-changed" };
      case "workspace-unconfirmed":
        // A member that will answer later, and one that cannot answer at all.
        return details.status === 429
          ? { kind: "transient", reason: "busy" }
          : { kind: "unsupported", reason: "no-dashboard" };
      case "protocol":
        return { kind: "unsupported", reason: "protocol" };
      case "enrollment-in-progress":
        return { kind: "transient", reason: "enrolling" };
      case "tunnel":
        return { kind: "transient", reason: "tunnel-refused" };
      default:
        return { kind: "transient", reason: "failed" };
    }
  }
  if (error instanceof TunnelRefusal)
    return { kind: "transient", reason: PERMANENT_TUNNEL.has(error.code) ? "tunnel-refused" : "unreachable" };
  if (error instanceof RemoteUnreachable) {
    const cause = error.cause instanceof Error ? error.cause.message : "";
    return { kind: "transient", reason: cause === "timed out" ? "timed-out" : "unreachable" };
  }
  if (error instanceof RemoteFault) {
    if (error.code.startsWith("AUTH_")) return { kind: "refused", reason: "credential-refused" };
    if (error.code === "RATE_LIMITED") return { kind: "transient", reason: "busy" };
    return { kind: "transient", reason: "failed" };
  }
  if (error instanceof ZodError) return { kind: "transient", reason: "invalid-answer" };
  return { kind: "transient", reason: "failed" };
}

class Deadline extends Error {}

/**
 * What one read past its deadline can be stopped by: every stream it opened over the member's
 * transport is destroyed, and it opens no more, so each call it still has out fails at once. The
 * transport itself is the member's, shared with other reads, and is left to them.
 */
class Cancel {
  private readonly streams = new Set<Duplex>();
  private cancelled = false;

  /** `connect`, with each stream it opens kept so `cancel` can end it. */
  wrap(connect: StreamConnect, method: string): StreamConnect {
    return () => {
      if (this.cancelled) throw new RemoteUnreachable(method, new Error("cancelled"));
      const stream = connect();
      this.streams.add(stream);
      stream.once("close", () => this.streams.delete(stream));
      return stream;
    };
  }

  cancel(): void {
    this.cancelled = true;
    for (const stream of this.streams) stream.destroy();
    this.streams.clear();
  }
}

/**
 * Reads every member on its own schedule and holds what each last answered. `start` begins
 * reading; `members` is the fleet as it stands now; `close` stops everything.
 */
export class DashboardHub {
  private readonly members: Member[];
  private readonly clock: HubClock;
  private readonly dial: HubDialer;
  private readonly link: HubLinker;
  private readonly linked: typeof withLinkedDaemon;
  private readonly concurrency: number;
  private readonly callDeadlineMs: number;
  private readonly readDeadlineMs: number;
  private readonly queue: Member[] = [];
  /** Polls holding a slot: each from when it starts until its work has settled, deadline or not. */
  private running = 0;
  /** Relays holding a slot, counted the same way. */
  private relaying = 0;
  /** The work still out, cancelled when the hub closes. */
  private readonly outstanding = new Set<Cancel>();
  /** Open watches that can hear the fleet. */
  private watchers = 0;
  private readonly listeners = new Set<(id: string) => void>();
  /** The last read of the saved member list, and when it began. */
  private saved: { at: number; ids: Promise<readonly string[] | undefined> } | undefined;
  private closed = false;
  private started = false;
  /** Reads begun, for tests that count them. */
  reads = 0;

  constructor(private readonly options: DashboardHubOptions) {
    const ids = [...new Set(options.members)];
    if (ids.length > DASHBOARD_FLEET_MAX_MEMBERS)
      throw new OrreryError(
        "CONFIG_INVALID",
        `dashboard.members lists more than ${DASHBOARD_FLEET_MAX_MEMBERS} members`,
      );
    this.members = ids.map((id) => ({
      id,
      generation: 0,
      failures: 0,
      reading: false,
      queued: false,
      standing: { state: "never", reason: "not-read-yet" },
    }));
    this.clock = options.clock ?? SYSTEM_CLOCK;
    this.dial = options.dial ?? tunnelDialer;
    this.link =
      options.link ??
      ((remote, now) => enrolledLink(options.configDir, remote, remoteProfile(remote), "dashboard", now));
    this.linked = options.linked ?? withLinkedDaemon;
    this.concurrency = Math.max(1, options.concurrency ?? HUB_CONCURRENCY);
    this.callDeadlineMs = options.callDeadlineMs ?? HUB_CALL_DEADLINE_MS;
    this.readDeadlineMs = options.readDeadlineMs ?? HUB_READ_DEADLINE_MS;
  }

  /** Whether no read is running or waiting for a slot. */
  get idle(): boolean {
    return this.running === 0 && this.queue.length === 0;
  }

  /** Polls holding a slot now, including any whose caller already heard its deadline. */
  get pollsRunning(): number {
    return this.running;
  }

  /** Relays holding a slot now, including any whose caller already heard its deadline. */
  get relaysRunning(): number {
    return this.relaying;
  }

  /** The member ids, in order. */
  get ids(): readonly string[] {
    return this.members.map((member) => member.id);
  }

  /** Begin reading every member, the first read of each at once (within the concurrency bound). */
  start(): void {
    if (this.started || this.closed) return;
    this.started = true;
    for (const member of this.members) this.schedule(member, 0);
  }

  /**
   * Someone started watching the fleet: read members at the watched interval until every watch
   * has been released. Answers the release, which is safe to call twice. With the first watch, a
   * member waiting out the idle interval is read once the watched one has passed since its last
   * read began; one backing off after a failure keeps its backoff. When the last is released, each
   * member's next wait is the idle one.
   */
  watch(): () => void {
    let released = false;
    this.watchers++;
    if (this.watchers === 1 && !this.closed && this.started) {
      const now = this.clock.monotonic();
      for (const member of this.members) {
        if (member.reading || member.queued || member.failures > 0 || member.startedMono === undefined) continue;
        this.schedule(member, Math.max(0, member.startedMono + HUB_WATCHED_POLL_MS - now));
      }
    }
    return () => {
      if (released) return;
      released = true;
      this.watchers--;
    };
  }

  /** Watches open now. */
  get watching(): number {
    return this.watchers;
  }

  /**
   * Hear the id of a member whose state, reason, release or held overview changed. Not called for
   * what only the clock changes (a `current` member turning `late`). Answers the unsubscribe.
   */
  onChange(listener: (id: string) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /** Whether `id` is a member this hub reads. */
  has(id: string): boolean {
    return this.members.some((member) => member.id === id);
  }

  /**
   * Make one read of member `id` now and answer what it gave: `kind` names the method, from
   * {@link HUB_RELAYED_METHODS}, and `params` are what the caller's read named, already parsed by
   * the facade. The member is asked over its enrolled link exactly as a poll asks it, with the
   * same proof and authority checks, and its answer must be a full packet of that kind about the
   * workspace the link proved. Nothing it answers is held, and the fleet's state is not changed:
   * the polls own that.
   */
  async relay<K extends HubRelayedKind>(
    id: string,
    kind: K,
    params: Record<string, unknown>,
  ): Promise<HubRelayOutcome<K>> {
    const method = Object.hasOwn(HUB_RELAYED_METHODS, kind) ? HUB_RELAYED_METHODS[kind] : undefined;
    const member = this.members.find((candidate) => candidate.id === id);
    if (method === undefined || !member)
      throw new OrreryError("INTERNAL", "The hub relays only its fixed reads, to its own members");
    if (this.closed) return { kind: "failed", reason: "unreachable" };
    if (this.relaying >= HUB_RELAY_CONCURRENCY) return { kind: "failed", reason: "busy" };
    // The slot is the work's, not the caller's: held until the read has settled, so a caller that
    // heard its deadline leaves no read out beyond the bound.
    this.relaying++;
    const { result, settled } = this.deadlined((cancel) => this.relayOnce(member, kind, method, params, cancel));
    void settled.then(() => {
      this.relaying--;
    });
    try {
      return await result;
    } catch (error) {
      if (error instanceof Deadline) return { kind: "failed", reason: "timed-out" };
      if (error instanceof RemoteFault && error.code === "RUN_NOT_FOUND") return { kind: "not-found" };
      const failure = classifyMemberFailure(error);
      return { kind: "failed", reason: "reason" in failure ? failure.reason : "failed" };
    }
  }

  /**
   * Runs `work` against the read deadline. `result` is what the caller waits for: the work's own
   * answer, or a `Deadline` as soon as the deadline passes, when the work is cancelled.
   * `settled` resolves only once the work itself is over, whichever came first: whoever holds a
   * slot for it releases that slot there and not before.
   */
  private deadlined<T>(work: (cancel: Cancel) => Promise<T>): { result: Promise<T>; settled: Promise<void> } {
    const cancel = new Cancel();
    this.outstanding.add(cancel);
    const running = work(cancel);
    const settled = running.then(
      () => undefined,
      () => undefined,
    );
    void settled.then(() => this.outstanding.delete(cancel));
    let timer: unknown;
    const deadline = new Promise<never>((_, reject) => {
      timer = this.clock.setTimeout(() => {
        cancel.cancel();
        reject(new Deadline());
      }, this.readDeadlineMs);
    });
    const result = Promise.race([running, deadline]).finally(() => this.clock.clearTimeout(timer));
    return { result, settled };
  }

  /** Every member as it stands now, in the configuration's order. Nothing here is a caller's view. */
  fleet(): DashboardFleetMember[] {
    const now = this.clock.monotonic();
    const remotes = new Map(this.options.remotes().map((remote) => [remote.id, remote]));
    return this.members.map((member) => {
      const remote = remotes.get(member.id);
      const base = {
        id: member.id,
        ...(remote?.name ? { name: remote.name.slice(0, 80) } : {}),
        link: linkKind(remote),
      };
      const held = member.held;
      let { state, reason } = member.standing;
      if (state === "current" && held && now - held.heardMono > HUB_LATE_AFTER_MS) {
        state = "stale";
        reason = "late";
      }
      if ((state === "current" || state === "stale") && held)
        return {
          ...base,
          state,
          ...(state === "current" ? {} : { reason: reason ?? "failed" }),
          lastHeardAt: new Date(held.heardAt).toISOString(),
          ...(member.release ? { release: member.release } : {}),
          overview: held.overview,
        };
      const notHeard = state === "current" || state === "stale" ? "never" : state;
      return {
        ...base,
        state: notHeard,
        reason: reason ?? "not-read-yet",
        ...(notHeard === "unsupported" && member.release ? { release: member.release } : {}),
      };
    });
  }

  /**
   * The saved configuration's member ids, each once, when they are not the ones this hub reads
   * (the same ids in the same order), else `undefined`. Read at most once every
   * {@link HUB_CONFIGURED_FOR_MS}; a configuration that cannot be read now says nothing.
   */
  async configured(): Promise<readonly string[] | undefined> {
    const { configured } = this.options;
    if (!configured) return undefined;
    const now = this.clock.monotonic();
    if (!this.saved || now - this.saved.at >= HUB_CONFIGURED_FOR_MS)
      this.saved = {
        at: now,
        ids: Promise.resolve()
          .then(configured)
          .catch(() => undefined),
      };
    const ids = await this.saved.ids;
    if (!ids) return undefined;
    const listed = [...new Set(ids)];
    const same = listed.length === this.members.length && this.members.every((member, i) => member.id === listed[i]);
    return same ? undefined : listed;
  }

  /** Stop reading, drop every reply still in flight, and close every link. */
  async close(): Promise<void> {
    if (this.closed) return;
    this.closed = true;
    const closing: Promise<void>[] = [];
    for (const member of this.members) {
      member.generation++;
      if (member.timer !== undefined) this.clock.clearTimeout(member.timer);
      member.timer = undefined;
      if (member.transport) closing.push(member.transport.transport.close().catch(() => undefined));
      member.transport = undefined;
      member.held = undefined;
    }
    this.queue.length = 0;
    this.listeners.clear();
    for (const cancel of this.outstanding) cancel.cancel();
    await Promise.all(closing);
  }

  private schedule(member: Member, ms: number): void {
    if (this.closed) return;
    if (member.timer !== undefined) this.clock.clearTimeout(member.timer);
    member.timer = this.clock.setTimeout(() => {
      member.timer = undefined;
      if (this.closed || member.reading || member.queued) return;
      member.queued = true;
      this.queue.push(member);
      this.pump();
    }, ms);
  }

  private pump(): void {
    while (!this.closed && this.running < this.concurrency && this.queue.length) {
      const member = this.queue.shift()!;
      member.queued = false;
      this.running++;
      void this.read(member).finally(() => {
        this.running--;
        this.pump();
      });
    }
  }

  private async read(member: Member): Promise<void> {
    // Counted from before the read: a held overview dropped for another binding is a change too.
    const before = standingOf(member);
    member.reading = true;
    member.startedMono = this.clock.monotonic();
    const generation = ++member.generation;
    this.reads++;
    let outcome: MemberReadOutcome;
    // The poll's slot (`pump`) is held until `settled`: past its deadline the read is cancelled,
    // and the next member waits until it is over rather than running beside it.
    const { result, settled } = this.deadlined((cancel) => this.readOnce(member, generation, cancel));
    try {
      outcome = await result;
    } catch (error) {
      outcome = error instanceof Deadline ? { kind: "transient", reason: "timed-out" } : classifyMemberFailure(error);
      // A read past its deadline is over: whatever it still brings back is from an old generation.
      if (error instanceof Deadline) {
        member.generation++;
        await this.dropTransport(member);
      }
    }
    member.reading = false;
    if (this.closed) return settled;
    this.apply(member, outcome);
    if (standingOf(member) !== before) this.changed(member.id);
    const failed = outcome.kind !== "overview" && outcome.kind !== "unchanged";
    member.failures = failed ? member.failures + 1 : 0;
    this.schedule(
      member,
      failed ? Math.min(HUB_BACKOFF_MAX_MS, HUB_BACKOFF_MIN_MS * 2 ** (member.failures - 1)) : this.interval(),
    );
    await settled;
  }

  private interval(): number {
    return this.watchers > 0 ? HUB_WATCHED_POLL_MS : HUB_IDLE_POLL_MS;
  }

  private changed(id: string): void {
    for (const listener of [...this.listeners]) {
      try {
        listener(id);
      } catch {
        // A listener that fails is its own business; the hub goes on.
      }
    }
  }

  private apply(member: Member, outcome: MemberReadOutcome): void {
    switch (outcome.kind) {
      case "overview":
        // `binding` was set by `readOnce` for this generation's link.
        member.release = outcome.release;
        member.standing = { state: "current" };
        return;
      case "unchanged":
        member.release = outcome.release;
        member.standing = member.held ? { state: "current" } : { state: "never", reason: "invalid-answer" };
        return;
      case "transient":
        member.standing = { state: member.held ? "stale" : "never", reason: outcome.reason };
        return;
      case "unsupported":
        member.held = undefined;
        member.release = outcome.release;
        member.standing = { state: "unsupported", reason: outcome.reason };
        return;
      case "refused":
      case "identity-changed":
        member.held = undefined;
        member.release = undefined;
        member.standing = { state: outcome.kind, reason: outcome.reason };
        if (outcome.kind === "identity-changed") void this.dropTransport(member);
        return;
    }
  }

  private async dropTransport(member: Member): Promise<void> {
    const open = member.transport;
    member.transport = undefined;
    await open?.transport.close().catch(() => undefined);
  }

  /** One read of one member, through its enrolled link. Throws what `classifyMemberFailure` reads. */
  private async readOnce(member: Member, generation: number, cancel: Cancel): Promise<MemberReadOutcome> {
    const remote = this.options.remotes().find((candidate) => candidate.id === member.id);
    if (!remote) return { kind: "refused", reason: "not-enrolled" };
    // Refused here, nothing was sent: not enrolled, another route, an expired or missing credential.
    const link = this.link(remote, this.clock.now());
    const binding = bindingOf(link);
    // What was held was read over another enrollment: it is not this link's to show.
    if (member.held && member.held.binding !== binding) member.held = undefined;
    const transport = await this.transportFor(member, link);
    try {
      const since = member.held?.overview.revision;
      const outcome = await this.linked(
        link,
        cancel.wrap(transport.connect, DASHBOARD_OVERVIEW_METHOD),
        async (call, proved): Promise<MemberReadOutcome> => {
          const release = proved.hello.orreryVersion.slice(0, 100) || "unknown";
          if (!proved.hello.methods?.includes(DASHBOARD_OVERVIEW_METHOD))
            return { kind: "unsupported", reason: "no-dashboard", release };
          const answer = await call(DASHBOARD_OVERVIEW_METHOD, {
            ...(since === undefined ? {} : { since }),
            // A member that does not list the method refuses the parameter (#1819).
            ...(takesHostReader(proved.hello, DASHBOARD_OVERVIEW_METHOD) ? { protocol: PROTOCOL_VERSION } : {}),
          });
          if (Buffer.byteLength(JSON.stringify(answer) ?? "") > HUB_MEMBER_OVERVIEW_BYTES)
            return { kind: "transient", reason: "invalid-answer" };
          const parsed = parseDashboardPacket(answer, "overview");
          if (!parsed.ok) return { kind: "transient", reason: "invalid-answer" };
          const packet = parsed.value;
          // The packet must be about the workspace the link proved; anything else is not this member.
          if (packet.context.workspaceId !== link.enrollment.workspaceId)
            return { kind: "identity-changed", reason: "workspace-changed" };
          if (isDashboardUnchanged(packet)) return { kind: "unchanged", release };
          return {
            kind: "overview",
            release,
            overview: { asOf: packet.asOf, revision: packet.revision, data: packet.data },
          };
        },
        { client: this.options.client ?? "orrery-daemon/dashboard-hub", timeoutMs: this.callDeadlineMs },
      );
      // Kept only while this is still the member's read: a superseded one changes nothing.
      if (member.generation !== generation || this.closed) return outcome;
      if (outcome.kind === "overview") {
        const now = this.clock.now();
        member.held = { overview: outcome.overview, binding, heardAt: now, heardMono: this.clock.monotonic() };
      } else if (outcome.kind === "unchanged" && member.held) {
        member.held.heardAt = this.clock.now();
        member.held.heardMono = this.clock.monotonic();
      }
      return outcome;
    } catch (error) {
      // A connection that failed may be a tunnel that failed: open a fresh one next time.
      const outcome = classifyMemberFailure(error);
      if (
        member.generation === generation &&
        outcome.kind === "transient" &&
        (outcome.reason === "unreachable" || outcome.reason === "timed-out")
      )
        await this.dropTransport(member);
      throw error;
    }
  }

  /** One relayed read of `member`, through its enrolled link. Throws what `classifyMemberFailure` reads. */
  private async relayOnce<K extends HubRelayedKind>(
    member: Member,
    kind: K,
    method: (typeof HUB_RELAYED_METHODS)[K],
    params: Record<string, unknown>,
    cancel: Cancel,
  ): Promise<HubRelayOutcome<K>> {
    const remote = this.options.remotes().find((candidate) => candidate.id === member.id);
    if (!remote) return { kind: "failed", reason: "not-enrolled" };
    const link = this.link(remote, this.clock.now());
    const transport = await this.transportFor(member, link);
    return this.linked(
      link,
      cancel.wrap(transport.connect, method),
      async (call, proved): Promise<HubRelayOutcome<K>> => {
        if (!proved.hello.methods?.includes(method)) return { kind: "failed", reason: "no-dashboard" };
        const answer = await call(method, params);
        if (Buffer.byteLength(JSON.stringify(answer) ?? "") > PROJECTION_PACKET_BYTES)
          return { kind: "failed", reason: "invalid-answer" };
        const parsed = parseDashboardPacket(answer, kind);
        // Asked without `since`, so an `unchanged` answer is not one this read can use.
        if (!parsed.ok || isDashboardUnchanged(parsed.value)) return { kind: "failed", reason: "invalid-answer" };
        // A member answers for itself: a packet about anything else, or relayed on, is not its own.
        const packet = parsed.value as RelayedPackets[K] & { member?: unknown };
        if (packet.context.workspaceId !== link.enrollment.workspaceId)
          return { kind: "failed", reason: "workspace-changed" };
        if (packet.member !== undefined) return { kind: "failed", reason: "invalid-answer" };
        return { kind: "answered", packet };
      },
      { client: this.options.client ?? "orrery-daemon/dashboard-hub", timeoutMs: this.callDeadlineMs },
    );
  }

  /**
   * The member's transport for `link`: the open one, the one being opened, or a new one. The claim
   * is made before anything is awaited, so a poll and a relay that ask at once open one between
   * them: whichever comes second finds `dialing` already set and waits on the same dial.
   */
  private transportFor(member: Member, link: EnrolledLink): Promise<HubTransport> {
    const key = transportKeyOf(link);
    if (member.transport?.key === key) return Promise.resolve(member.transport.transport);
    // Another read is opening this same transport: share it rather than open a second.
    if (member.dialing?.key === key) return member.dialing.opened;
    const dialing = { key } as { key: string; opened: Promise<HubTransport> };
    member.dialing = dialing;
    dialing.opened = this.openTransport(member, link, dialing);
    return dialing.opened;
  }

  /** Opens the transport `dialing` claimed, in place of whatever the member had open. */
  private async openTransport(
    member: Member,
    link: EnrolledLink,
    dialing: { key: string; opened: Promise<HubTransport> },
  ): Promise<HubTransport> {
    const { key } = dialing;
    let transport: HubTransport;
    try {
      await this.dropTransport(member);
      transport = await this.dial(link);
    } finally {
      if (member.dialing === dialing) member.dialing = undefined;
    }
    if (this.closed) {
      await transport.close().catch(() => undefined);
      throw new RemoteUnreachable(DASHBOARD_OVERVIEW_METHOD, new Error("closed"));
    }
    // A transport for another key was opened meanwhile: this one replaces it.
    if (member.transport && member.transport.transport !== transport) await this.dropTransport(member);
    member.transport = { key, transport };
    return transport;
  }
}
