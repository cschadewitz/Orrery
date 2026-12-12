/**
 * The app relay (#1903, protocol 2.90; incubating flag `coordinator`), on the coordinator's daemon: a
 * desktop app's connection that carries the coordinator's calls to the app's bundled daemon, which no
 * daemon can dial (loopback only, gone when the app quits). coordinator-relay.ts in the protocol has
 * the wire; this is what the daemon holds and checks.
 *
 * A relay is a linked daemon (`link: "relay"`) reached through a connection instead of a pinned ssh
 * route, and it is held to the same rules, so it never widens what a dialled link may do:
 *
 * - Owned (ADR 0014, #1899). A relay belongs to the principal whose credential offered it, as a
 *   dialled link belongs to whoever enrolled it: only that person's coordinator threads may use it, it
 *   is listed only to them, and its id is offered to nobody else. Another person's app cannot take an
 *   id that is relayed already.
 * - Bound, and checked before every call (the binding recheck dialled links have). The relay must
 *   still be the one offered (same connection, same offer), the offering credential still good (the
 *   socket's own check, which closes the connection when it is not) and still holding
 *   `coordinator.use`, its principal the thread's owner, and this workspace the one the offer was
 *   answered for. If any of that changed, nothing is sent. The workspace is read first; everything
 *   else is checked synchronously in the same tick as the write, so a grant that lapses or narrows
 *   while the workspace is read stops the call. A result is accepted only after the same synchronous
 *   check: an answer that arrives after the authority changed is refused, never used.
 * - Verified on every session. A session asks `hello` and `operator.discover` through the relay
 *   first, with the dialled link's checks (`coordinatorHandshake`): the offered workspace, a protocol
 *   this daemon reaches, the principal `coordinator-<this workspace id>` and exactly the `coordinator`
 *   preset's reads; then the store discovery names must be the offered one, instance included. So the
 *   app carries a coordinator credential the bundled daemon issued, never the person's own, or nothing
 *   is used.
 * - Carries only `COORDINATOR_RELAY_METHODS`. Any other method is refused here before it is sent,
 *   whatever the gateway asked; the app refuses it too. The one other thing it carries is a start
 *   request (`COORDINATOR_RELAY_START`, part 2), only through a session's `start`, never `call`: it
 *   asks the person in the app, for the offered store only, for this workspace's thread and action,
 *   and expires in the app before this daemon stops waiting for it (`startWaitMs`).
 * - Fail closed and honest. A call with no result in `timeoutMs`, or a relay whose connection closes
 *   or is withdrawn, is lost (`RemoteUnreachable`, so the gateway says whether it was sent); a refusal
 *   the app relays is a `RemoteFault` with the bundled daemon's code, and its text is never shown.
 *   Nothing is guessed from an earlier answer: a list row is `reachable` only after every check passed
 *   on a probe younger than `freshMs`, made under the same offer.
 *
 * No listener is added: the relay exists only on a connection the app opened to this daemon.
 */
import { randomUUID } from "node:crypto";
import { OrreryError } from "@orrery/core";
import {
  COORDINATOR_RELAY_CALL,
  COORDINATOR_RELAY_PENDING_MAX,
  COORDINATOR_RELAY_START,
  COORDINATOR_RELAY_START_MARGIN_MS,
  COORDINATOR_RELAY_START_WAIT_MS,
  CoordinatorRelayStartRequestSchema,
  COORDINATOR_RELAYS_PER_PRINCIPAL,
  LINKED_DAEMON_VERSION,
  ProtocolFault,
  relayCarries,
  relayIdFor,
  type CoordinatorDaemonView,
  type CoordinatorRelayOfferParams,
  type CoordinatorRelayOfferResult,
  type CoordinatorRelayResultParams,
  type CoordinatorRelayResultResult,
  type HelloResult,
  type NotificationMessage,
  type OperatorDiscovery,
  type OperatorTarget,
} from "@orrery/protocol";
import { holds, type Principal } from "../auth/principal.js";
import { RemoteFault, RemoteUnreachable } from "../delegation/remote-client.js";
import {
  coordinatorHandshake,
  linkedDaemonTools,
  linkFailure,
  LinkedSessionFailure,
  Refused,
  type LinkedDaemonSession,
} from "./linked-daemons.js";

/** The connection a relay was offered on, as the socket gives it. */
export interface RelayConnection {
  /** Write one notification on this connection; false when it is no longer open. */
  send(message: NotificationMessage): boolean;
  /** The offering principal as of now (its grants as they stand), or undefined once its credential is not good. */
  current(): Principal | undefined;
}

export interface CoordinatorRelaysOptions {
  /** This daemon's workspace id: the relay's credential answers for `coordinator-<it>`. */
  workspaceId: () => Promise<string>;
  /** The ids dialled links hold now (`coordinator.linkedDaemons`): a relay never takes one. */
  reserved: () => readonly string[];
  /** How long one call waits for its result. Default 10 s. */
  timeoutMs?: number;
  /** How long a start request waits for the person's answer in the app. Default `COORDINATOR_RELAY_START_WAIT_MS`. */
  startWaitMs?: number;
  /** A probe this young answers a list again. Default 10 s. */
  freshMs?: number;
  now?: () => number;
}

interface Pending {
  method: string;
  /** The owner of the thread the call was made for. */
  owner: string;
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface Relay {
  id: string;
  /** This offer, so a relay offered again is never mistaken for the one a probe or call was made under. */
  offer: string;
  owner: string;
  name: string;
  target: OperatorTarget;
  /** This daemon's workspace when the offer was answered. */
  workspaceId: string;
  principalId: string;
  connection: RelayConnection;
  pending: Map<string, Pending>;
}

interface Probe {
  offer: string;
  at: number;
  reachable: boolean;
  hello?: HelloResult;
  discovery?: OperatorDiscovery;
  tools: string[];
  problem?: { reason: LinkedSessionFailure["reason"]; message: string };
}

/** What a session's callback threw, carried out untouched. */
class InSession extends Error {
  constructor(readonly inner: unknown) {
    super("in session");
  }
}

function sameTarget(a: OperatorTarget, b: OperatorTarget): boolean {
  return a.workspaceId === b.workspaceId && a.instanceId === b.instanceId;
}

export class CoordinatorRelays {
  private readonly relays = new Map<string, Relay>();
  private readonly byConnection = new Map<RelayConnection, Relay>();
  private readonly probes = new Map<string, Probe>();
  /** When each relay last passed every check, under which offer. */
  private readonly heard = new Map<string, { offer: string; at: number }>();

  constructor(private readonly options: CoordinatorRelaysOptions) {}

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  /**
   * `coordinator.relay.offer` on `connection` by `principal`: offer this connection as the relay to the
   * bundled daemon serving `params.target`, or withdraw its relay. One relay a connection; an offer
   * replaces the connection's earlier one, and the same person's earlier relay to the same daemon.
   */
  async offer(
    connection: RelayConnection,
    principal: Principal,
    params: CoordinatorRelayOfferParams,
  ): Promise<CoordinatorRelayOfferResult> {
    if ("withdraw" in params) {
      const relay = this.byConnection.get(connection);
      if (relay) this.end(relay, "The app withdrew its relay");
      return { relay: null };
    }
    if (!holds(principal, "coordinator.use")) throw new ProtocolFault("AUTH_FORBIDDEN", "not permitted");
    const workspaceId = await this.options.workspaceId();
    if (params.target.workspaceId === workspaceId)
      throw new OrreryError("COORDINATOR_INVALID", "a relay to this daemon itself is not a linked daemon");
    const id = relayIdFor(params.target.workspaceId);
    if (this.options.reserved().includes(id))
      throw new OrreryError("COORDINATOR_INVALID", `${id} is a configured linked daemon's id, so it cannot be relayed`);
    const held = this.relays.get(id);
    if (held && held.owner !== principal.id)
      throw new OrreryError("COORDINATOR_INVALID", `another connection already relays to ${id}`);
    const own = this.byConnection.get(connection);
    const others = [...this.relays.values()].filter((r) => r.owner === principal.id && r !== held && r !== own);
    if (others.length >= COORDINATOR_RELAYS_PER_PRINCIPAL)
      throw new OrreryError(
        "COORDINATOR_INVALID",
        `at most ${COORDINATOR_RELAYS_PER_PRINCIPAL} app relays may be offered at once; withdraw one first`,
      );
    if (held) this.end(held, "The relay was offered again");
    if (own && own !== held) this.end(own, "The connection offered another relay");
    const relay: Relay = {
      id,
      offer: randomUUID(),
      owner: principal.id,
      name: params.name,
      target: params.target,
      workspaceId,
      principalId: `coordinator-${workspaceId}`,
      connection,
      pending: new Map(),
    };
    this.relays.set(id, relay);
    this.byConnection.set(connection, relay);
    return { relay: { daemon: id, principalId: relay.principalId } };
  }

  /**
   * `coordinator.relay.result` on `connection`: the answer to one call this connection was sent.
   * Accepted only for a call of this connection's relay that is still waited for.
   */
  result(connection: RelayConnection, params: CoordinatorRelayResultParams): CoordinatorRelayResultResult {
    const relay = this.byConnection.get(connection);
    if (!relay || relay.id !== params.relay) return { accepted: false };
    const pending = relay.pending.get(params.call);
    if (!pending) return { accepted: false };
    relay.pending.delete(params.call);
    clearTimeout(pending.timer);
    // The authority is asked again before the answer is used: one that lapsed or narrowed while the
    // call was out refuses it (the call was sent, so the caller is told so), and nothing it said is used.
    const refused = this.authorized(relay, pending.owner);
    if (refused) {
      // The pre-send wording ("nothing was sent") is wrong here: the request went out, and only its
      // answer is discarded.
      pending.reject(
        new Refused(
          refused.reason,
          `The request through the app relay ${relay.id} was sent, but its answer was discarded because the offering credential's authority changed while it was out.`,
        ),
      );
      return { accepted: false };
    }
    if (params.outcome === "ok") pending.resolve(params.result);
    else pending.reject(new RemoteFault(pending.method, params.error));
    return { accepted: true };
  }

  /** The connection closed: its relay ends, and every call it was carrying is lost. */
  closed(connection: RelayConnection): void {
    const relay = this.byConnection.get(connection);
    if (relay) this.end(relay, "The app's connection closed");
  }

  /** The relay ids `owner` may name now; none for an unknown owner. Never a dialled link's id. */
  ids(owner: string | undefined): string[] {
    if (owner === undefined) return [];
    const reserved = new Set(this.options.reserved());
    return [...this.relays.values()].filter((r) => r.owner === owner && !reserved.has(r.id)).map((r) => r.id);
  }

  /** Whether `id` is a relay offered now (whoever offered it). */
  has(id: string): boolean {
    return this.relays.has(id) && !this.options.reserved().includes(id);
  }

  /** Who offered the relay `id`: the only principal whose threads may use it. */
  offeredBy(id: string): string | undefined {
    return this.has(id) ? this.relays.get(id)!.owner : undefined;
  }

  /** `owner`'s relays as `coordinator.daemons.list` rows, each probed now or within `freshMs`. */
  async list(owner: string): Promise<CoordinatorDaemonView[]> {
    const relays = this.ids(owner).map((id) => this.relays.get(id)!);
    const rows = await Promise.all(relays.map(async (relay) => ({ relay, row: await this.row(relay) })));
    // A relay that ended while it was being read (closed, withdrawn, its credential lapsed) has no row.
    return rows.filter(({ relay }) => this.relays.get(relay.id) === relay).map(({ row }) => row);
  }

  /**
   * A routed call's session through the relay `id`, for a thread owned by `owner`: the binding checked,
   * then `hello` and discovery through the relay with every check, then `use`. Throws
   * `LinkedSessionFailure` when the relay is not open, not `owner`'s, refused or lost (`sent` says
   * whether one of `use`'s calls had been sent); rethrows what `use` threw otherwise.
   */
  async session<T>(id: string, owner: string, use: (session: LinkedDaemonSession) => Promise<T>): Promise<T> {
    const relay = this.has(id) ? this.relays.get(id)! : undefined;
    if (!relay)
      throw new LinkedSessionFailure(
        "unreachable",
        `${id} is an app relay that is not open now: the app is closed, or its relay was switched off. Nothing was sent.`,
        false,
      );
    if (relay.owner !== owner)
      throw new LinkedSessionFailure(
        "not-enrolled",
        `${id} is relayed by another person's app; only their coordinator threads may use it. Nothing was sent.`,
        false,
      );
    const heard = () => {
      const last = this.heard.get(id);
      return last && last.offer === relay.offer ? new Date(last.at).toISOString() : undefined;
    };
    let sent = false;
    try {
      const { hello, discovery } = await this.verify(relay, owner);
      this.heard.set(id, { offer: relay.offer, at: this.now() });
      try {
        return await use({
          id,
          name: relay.name,
          target: discovery.target,
          methods: [...(hello.methods ?? [])],
          discovery,
          tools: linkedDaemonTools(hello, discovery),
          call: (method, params, beforeSend) =>
            this.call(relay, owner, method, params, () => {
              beforeSend?.();
              sent = true;
            }),
          start: (request) => this.start(relay, owner, request, () => (sent = true)),
        });
      } catch (error) {
        throw new InSession(error);
      }
    } catch (error) {
      const inner = error instanceof InSession ? error.inner : linkFailure(id, error);
      if (inner instanceof LinkedSessionFailure) throw inner;
      if (inner instanceof Refused)
        throw new LinkedSessionFailure(inner.reason, inner.message.slice(0, 500), sent, heard());
      if (inner instanceof RemoteUnreachable && !sent)
        throw new LinkedSessionFailure(
          "unreachable",
          `The app relay ${id} closed or did not answer before the call was sent; nothing was sent.`,
          false,
          heard(),
        );
      throw inner;
    }
  }

  /** End a relay: it is no longer offered, and every call it was carrying is lost. */
  private end(relay: Relay, why: string): void {
    if (this.relays.get(relay.id) === relay) this.relays.delete(relay.id);
    if (this.byConnection.get(relay.connection) === relay) this.byConnection.delete(relay.connection);
    this.probes.delete(relay.id);
    for (const [call, pending] of relay.pending) {
      clearTimeout(pending.timer);
      pending.reject(new RemoteUnreachable(pending.method, new Error(why)));
      relay.pending.delete(call);
    }
  }

  /**
   * Whether `relay` is still the one in force, for a thread owned by `owner`: the offer in force, the
   * offering credential still good (when it is not, the relay ends), its principal still the offerer and
   * the thread's owner, and still holding `coordinator.use`. Synchronous, so it is asked in the same
   * tick as the write it guards: nothing can change between this answer and the call going out.
   */
  private authorized(relay: Relay, owner: string): Refused | undefined {
    if (this.relays.get(relay.id) !== relay || this.options.reserved().includes(relay.id))
      return new Refused("unreachable", `The app relay ${relay.id} is no longer the one offered; nothing was sent.`);
    const now = relay.connection.current();
    if (!now) {
      this.end(relay, "The offering credential is no longer good");
      return new Refused(
        "unreachable",
        `The app relay ${relay.id}'s offering credential is no longer good, so the relay ended; nothing was sent.`,
      );
    }
    if (now.id !== relay.owner || owner !== relay.owner || !holds(now, "coordinator.use"))
      return new Refused(
        "authority-changed",
        `The app relay ${relay.id}'s offering credential no longer allows this thread to use it; nothing was sent.`,
      );
    return undefined;
  }

  /** Whether this workspace is still the one `relay` was offered under (asked before the synchronous check). */
  private async sameWorkspace(relay: Relay): Promise<boolean> {
    try {
      return (await this.options.workspaceId()) === relay.workspaceId;
    } catch {
      return false;
    }
  }

  /** `hello` and discovery through the relay, with every check, and the offered store. */
  private async verify(relay: Relay, owner: string): Promise<{ hello: HelloResult; discovery: OperatorDiscovery }> {
    const found = await coordinatorHandshake(
      relay.id,
      (method, params) => this.call(relay, owner, method, params, () => undefined),
      { workspaceId: relay.target.workspaceId, principalId: relay.principalId },
      () => {
        throw new Refused(
          "workspace-changed",
          `The daemon behind the app relay ${relay.id} did not name the workspace the app offered. Nothing more was asked.`,
        );
      },
    );
    if (!sameTarget(found.discovery.target, relay.target))
      throw new Refused(
        "workspace-changed",
        `The daemon behind the app relay ${relay.id} serves another store than the app offered. Nothing more was asked.`,
      );
    return found;
  }

  /**
   * One call down the relay, for a thread owned by `owner`. Refused before it is sent when the method
   * is not one a relay carries, this workspace changed, too many calls are waiting, or the binding or
   * the offering principal's authority changed. The workspace is read first (it is asynchronous); the
   * rest is checked synchronously in the same tick as the write, with nothing awaited in between, so a
   * grant that lapses or narrows at any point before the write stops the call. `onSend` is told just
   * before it is written. There is no queue here: `send` hands the frame to the socket at once.
   */
  private async call(
    relay: Relay,
    owner: string,
    method: string,
    params: unknown,
    onSend: () => void,
    /** Set only by `start`: a start request, waited for this long. */
    startWaitMs?: number,
  ): Promise<unknown> {
    if (startWaitMs === undefined ? !relayCarries(method) : method !== COORDINATOR_RELAY_START)
      throw new LinkedSessionFailure(
        "protocol",
        `The app relay ${relay.id} carries no ${method.slice(0, 80)}: it carries only the coordinator's reads. Nothing was sent.`,
        false,
      );
    if (!(await this.sameWorkspace(relay)))
      throw new Refused(
        "workspace-changed",
        `This daemon's workspace changed since the app relay ${relay.id} was offered; nothing was sent.`,
      );
    // From here to the write, nothing is awaited.
    const refused = this.authorized(relay, owner);
    if (refused) throw refused;
    if (relay.pending.size >= COORDINATOR_RELAY_PENDING_MAX)
      throw new Refused("unreachable", `The app relay ${relay.id} has too many calls waiting; nothing was sent.`);
    // The caller's own last check (`beforeSend`) may refuse here: nothing is pending or sent then.
    onSend();
    const call = randomUUID();
    return new Promise<unknown>((resolve, reject) => {
      const timer = setTimeout(
        () => {
          if (relay.pending.delete(call)) reject(new RemoteUnreachable(method, new Error("timed out")));
        },
        startWaitMs ?? this.options.timeoutMs ?? 10_000,
      );
      timer.unref?.();
      relay.pending.set(call, { method, owner, resolve, reject, timer });
      const written = relay.connection.send({
        kind: "notification",
        method: COORDINATOR_RELAY_CALL,
        params: { relay: relay.id, call, method, params },
      });
      if (!written) this.end(relay, "The app's connection closed");
    });
  }

  /**
   * A start request down the relay (#1903, part 2), for a thread owned by `owner`: only for the store
   * the relay was offered for, stated for this workspace's thread and action, expiring in the app
   * `COORDINATOR_RELAY_START_MARGIN_MS` before this daemon stops waiting. Refused before it is sent
   * otherwise; then sent as `call` sends, and waited for `startWaitMs`.
   */
  private async start(
    relay: Relay,
    owner: string,
    request: { thread: string; action: string; target: OperatorTarget; command: unknown },
    onSend: () => void,
  ): Promise<unknown> {
    if (!sameTarget(request.target, relay.target))
      throw new Refused(
        "workspace-changed",
        `The start names another store than the app relay ${relay.id} was offered for; nothing was sent.`,
      );
    const wait = this.options.startWaitMs ?? COORDINATOR_RELAY_START_WAIT_MS;
    const params = CoordinatorRelayStartRequestSchema.safeParse({
      coordinator: { workspaceId: relay.workspaceId, threadId: request.thread, actionId: request.action },
      target: relay.target,
      command: request.command,
      expiresAt: new Date(this.now() + Math.max(0, wait - COORDINATOR_RELAY_START_MARGIN_MS)).toISOString(),
    });
    if (!params.success)
      throw new LinkedSessionFailure(
        "protocol",
        `The start could not be stated for the app relay ${relay.id}; nothing was sent.`,
        false,
      );
    return this.call(relay, owner, COORDINATOR_RELAY_START, params.data, onSend, wait);
  }

  /** One list row for a relay, from a probe made under its current offer. */
  private async row(relay: Relay): Promise<CoordinatorDaemonView> {
    const last = this.probes.get(relay.id);
    const probe =
      last && last.offer === relay.offer && this.now() - last.at < (this.options.freshMs ?? 10_000)
        ? last
        : await this.probe(relay);
    const heard = this.heard.get(relay.id);
    const version = probe.discovery?.orreryVersion;
    return {
      id: relay.id,
      name: relay.name,
      link: "relay",
      reachable: probe.reachable,
      ...(heard && heard.offer === relay.offer ? { lastHeardAt: new Date(heard.at).toISOString() } : {}),
      checkedAt: new Date(probe.at).toISOString(),
      ...(probe.discovery ? { target: probe.discovery.target } : {}),
      ...(probe.hello ? { protocol: { major: probe.hello.protocol.major, minor: probe.hello.protocol.minor } } : {}),
      ...(version && LINKED_DAEMON_VERSION.test(version) ? { orreryVersion: version } : {}),
      tools: probe.reachable ? probe.tools : [],
      ...(probe.problem ? { problem: probe.problem } : {}),
    };
  }

  private async probe(relay: Relay): Promise<Probe> {
    let probe: Probe;
    try {
      // A list is `owner`'s own relays, so the thread's owner here is the offerer.
      const { hello, discovery } = await this.verify(relay, relay.owner);
      probe = {
        offer: relay.offer,
        at: this.now(),
        reachable: true,
        hello,
        discovery,
        tools: linkedDaemonTools(hello, discovery),
      };
      this.heard.set(relay.id, { offer: relay.offer, at: probe.at });
    } catch (error) {
      const failure = linkFailure(relay.id, error);
      probe = {
        offer: relay.offer,
        at: this.now(),
        reachable: false,
        tools: [],
        problem:
          failure instanceof Refused || failure instanceof LinkedSessionFailure
            ? { reason: failure.reason, message: failure.message.slice(0, 500) }
            : { reason: "unreachable", message: `The app relay ${relay.id} could not be read.` },
      };
    }
    // Kept only while its offer is still the one in force.
    if (this.relays.get(relay.id) === relay) this.probes.set(relay.id, probe);
    return probe;
  }
}
