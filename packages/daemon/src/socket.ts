/**
 * The WebSocket endpoint, beside the HTTP one rather than instead of it. `POST /rpc` is
 * untouched: a client that only reads still speaks one request per response and needs no
 * socket at all, and `hello` works either way. What a socket adds is the direction HTTP does
 * not have - the daemon pushing `notification` envelopes as runs move.
 *
 * It upgrades on one path (`/socket`) through `noServer`, so `GET /health` and every other
 * request still reach the HTTP handler. A connection carries the same request/response
 * dispatch as `/rpc` - the method table is the method table - plus the two methods that
 * only make sense with somewhere to push to.
 *
 * `subscribe` and `unsubscribe` are handled here rather than in the method table because
 * they are the only methods whose state is the *connection*: a subscription's lifetime is
 * its socket's, and closing the socket ends it. They appear in the table anyway, refusing
 * with `NOT_SUPPORTED`, so that `hello.methods` can advertise them honestly and a client
 * that calls them over `/rpc` is told why rather than getting "unknown method".
 *
 * `ws` is the dependency. Node has a WebSocket *client* (`globalThis.WebSocket`, which is
 * what `@orrery/app` uses) but no server, and `ws` is the one everything else in the ecosystem
 * has settled on. It is a leaf with no dependencies of its own, and only the daemon has it -
 * the app side stays on the platform.
 *
 * **Authority belongs to the credential, not to the connection (#328).** An upgrade is
 * authenticated on its headers before it is accepted (`TransportGate`), and refused with the
 * same status and envelope `/rpc` would give. After that the connection's credential is
 * re-checked before every request it sends, before every notification it is sent and on a
 * timer while it is idle: a revoked or expired credential closes the socket with `4401`, and a
 * reconnect has to authenticate again from scratch. Subscriptions live in the connection's own
 * map, so a subscription id is meaningless on any other connection, and every notification is
 * checked against the principal's current grants before it is written (`Authorizer`).
 *
 * **A device gets its own feed, and one socket (#472, protocol 2.122).** `subscribe` stays
 * refused to a device credential. `mobile.watch` starts the one `mobile.invalidated` feed a
 * connection has (mobile-watch.ts), attached before the call is answered. An enrollment holds
 * one socket at a time: a newer one replaces the older, which is closed with `4409`, so a phone
 * that reconnects after a network change is never locked out by the connection it lost. A feed
 * that ends itself because the device may no longer read closes the socket with `4403`.
 */
import { STATUS_CODES, type IncomingMessage, type Server } from "node:http";
import type { Duplex } from "node:stream";
import { describeError } from "@orrery/core";
import {
  MOBILE_CLOSE_CODES,
  MOBILE_WATCH_METHOD,
  COORDINATOR_RELAY_OFFER_METHOD,
  COORDINATOR_RELAY_RESULT_METHOD,
  CoordinatorRelayOfferParamsSchema,
  CoordinatorRelayResultParamsSchema,
  DASHBOARD_INVALIDATED,
  DASHBOARD_WATCH_LIMITED,
  DASHBOARD_WATCH_METHOD,
  DashboardWatchParamsSchema,
  ProtocolFault,
  SOCKET_PATH,
  SUBSCRIBE_METHOD,
  UNSUBSCRIBE_METHOD,
  SubscribeParamsSchema,
  UnsubscribeParamsSchema,
  isProtocolFault,
  parseMessage,
  protocolError,
  type NotificationMessage,
  type RequestId,
  type ResponseMessage,
} from "@orrery/protocol";
import { WebSocketServer, type WebSocket } from "ws";
import type { MethodContext, MethodTable } from "./methods.js";
import { dispatch, refusalOf } from "./server.js";
import { resourceResponseForPublication } from "./operator-host-resources.js";
import { Subscription, type SubscriptionSource } from "./subscriptions.js";
import { MobileWatch } from "./mobile-watch.js";
import { WATCH_CONGESTED_BYTES, type DashboardInvalidations, type DashboardWatch } from "./dashboard/invalidations.js";
import { authRequired } from "./auth/errors.js";
import { bindPrincipal, type Authorizer } from "./auth/guard.js";
import type { Principal } from "./auth/principal.js";
import type { RelayConnection } from "./coordinator/relay.js";
import { LEGACY_SOCKET_PROTOCOL, SOCKET_PROTOCOL, type Admission, type TransportGate } from "./auth/transport.js";

/** Close code for a connection whose credential stopped being valid. Application range, after HTTP 401. */
export const CLOSE_AUTH_INVALID = 4401;

export interface SocketOptions {
  methods: MethodTable;
  ctx: MethodContext;
  /** The engine feed subscriptions read from. Without it there is no socket. */
  source: SubscriptionSource;
  /** Authenticates each upgrade and re-checks the credential behind each connection. */
  gate: TransportGate;
  /** Authorizes each request and each notification. */
  authorizer: Authorizer;
  /** Overridable so a test can close the agent-output batch window by hand. */
  batchMs?: number | undefined;
  /** Overridable so a test need not wait a second for a coalescing window to close. */
  mobileIntervalMs?: number | undefined;
  /**
   * The dashboard's watchers (#2007), present only while the `daemon-dashboard` flag is on.
   * Without it `dashboard.watch` is not answered here, whatever the table holds.
   */
  dashboardWatches?: DashboardInvalidations | undefined;
}

/** Subscription ids are opaque to a client; a counter is enough and reads well in a log. */
let nextSubscriptionId = 0;

/**
 * Attach a WebSocket endpoint to an already-created HTTP server. Returns the detach, which
 * closes every open connection - `DaemonHandle.close` calls it before closing the server,
 * because an open socket would otherwise hold `server.close()` open forever.
 */
export function attachSocket(server: Server, opts: SocketOptions): () => Promise<void> {
  const wss = new WebSocketServer({
    noServer: true,
    // Select `orrery.v1` when it is offered (or, until the next protocol major, its name from before the rename), and
    // never anything else: in particular never the `orrery.bearer.*` protocol, which would echo the
    // token back in a response header.
    handleProtocols: (protocols) =>
      protocols.has(SOCKET_PROTOCOL)
        ? SOCKET_PROTOCOL
        : protocols.has(LEGACY_SOCKET_PROTOCOL)
          ? LEGACY_SOCKET_PROTOCOL
          : false,
  });

  /** The one socket each enrollment holds, as the way to end it when a newer one arrives. */
  const deviceSockets = new Map<string, () => void>();

  const onUpgrade = (req: IncomingMessage, socket: Duplex, head: Buffer): void => {
    // One path only: an upgrade anywhere else is a client's mistake, and answering it would
    // mean guessing what it wanted. Destroying the socket is what `ws` documents for this.
    if ((req.url ?? "").split("?")[0] !== SOCKET_PATH) return void socket.destroy();
    const admission = opts.gate.admit(req, "socket");
    if (!admission.ok) {
      // Refused before the handshake: no connection exists, so nothing can be pushed on one.
      // The status and envelope are the ones `/rpc` gives for the same refusal.
      const refusal = refusalOf(admission);
      const body = JSON.stringify(refusal.body);
      const head = [
        `HTTP/1.1 ${refusal.status} ${STATUS_CODES[refusal.status]}`,
        "content-type: application/json",
        `content-length: ${Buffer.byteLength(body)}`,
        "connection: close",
        ...Object.entries(refusal.headers).map(([k, v]) => `${k}: ${v}`),
      ];
      return void socket.end(`${head.join("\r\n")}\r\n\r\n${body}`);
    }
    wss.handleUpgrade(req, socket, head, (ws) => wss.emit("connection", ws, req, admission));
  };
  server.on("upgrade", onUpgrade);

  wss.on("connection", (ws: WebSocket, _req: IncomingMessage, admission: Extract<Admission, { ok: true }>) => {
    const meta = admission.meta;
    let principal: Principal | undefined = admission.principal;
    const subscriptions = new Map<string, Subscription>();
    let mobileWatch: MobileWatch | undefined;
    /** This connection's one dashboard watch (#2007). */
    let watch: DashboardWatch | undefined;
    const send = (message: ResponseMessage | NotificationMessage): void => {
      if (ws.readyState === ws.OPEN) ws.send(JSON.stringify(resourceResponseForPublication(message)));
    };
    const fail = (id: RequestId, code: "PROTOCOL_MESSAGE" | "PROTOCOL_METHOD", message: string): void =>
      send({ kind: "response", id, ok: false, error: protocolError(code, message) });
    const stopAll = (): void => {
      for (const subscription of subscriptions.values()) subscription.stop();
      subscriptions.clear();
      mobileWatch?.stop();
      mobileWatch = undefined;
      watch?.close();
      watch = undefined;
      // An app relay (#1903) ends with the connection, or with its credential.
      opts.ctx.coordinatorRelays?.closed(relayConnection);
    };
    /** End this connection for a reason that is not a dead credential. Nothing is sent after it. */
    const end = (code: number, reason: string): void => {
      principal = undefined;
      stopAll();
      clearInterval(timer);
      ws.close(code, reason);
    };

    /**
     * The principal as of now - with any change to its grants - or `undefined` once its
     * credential has been revoked or has expired, in which case the connection is closed and
     * every subscription on it stopped before anything else is sent.
     */
    const current = (): Principal | undefined => {
      if (!principal) return undefined;
      const check = opts.gate.current(admission.credentialId);
      if (check.ok) return (principal = check.principal);
      opts.authorizer.connectionClosed(principal, meta, check.reason);
      principal = undefined;
      stopAll();
      clearInterval(timer);
      ws.close(CLOSE_AUTH_INVALID, "AUTH_INVALID");
      return undefined;
    };
    /**
     * This connection as an app relay (#1903, 2.90): calls go down it as notifications, and the relay
     * asks `current` before each, so a revoked or expired credential ends the relay with the connection.
     */
    const relayConnection: RelayConnection = {
      send: (message) => {
        if (ws.readyState !== ws.OPEN) return false;
        send(message);
        return true;
      },
      current: () => current(),
    };
    // An idle connection is re-checked on the interval, and so are its feeds: a dashboard watch
    // whose grants changed ends then, not at its next frame, and an idle mobile feed still learns
    // that its enrollment was revoked or its policy changed.
    const timer = setInterval(() => {
      if (!current()) return;
      mobileWatch?.check();
      watch?.check();
    }, opts.gate.revalidateMs);
    timer.unref?.();

    // One socket per enrollment: the newer connection wins, and the older one is closed.
    const enrollmentId = admission.principal.device?.enrollmentId;
    const supersede = (): void => end(MOBILE_CLOSE_CODES.superseded, "MOBILE_SUPERSEDED");
    if (enrollmentId !== undefined) {
      const older = deviceSockets.get(enrollmentId);
      deviceSockets.set(enrollmentId, supersede);
      older?.();
    }

    ws.on("message", (data: unknown) => {
      void (async () => {
        const who = current();
        if (!who) return;
        const text = String(data);
        const msg = parseMessage(text);
        // Not a request: the daemon has nothing to answer, and answering id 0 is what the
        // HTTP path does for the same case.
        if (!msg) return fail(0, "PROTOCOL_MESSAGE", "not a protocol message");
        if (msg.kind !== "request") return fail(0, "PROTOCOL_MESSAGE", `expected a request, got a ${msg.kind}`);

        // The operation grant, before params are parsed - including for the two socket methods.
        // `dashboard.watch` is answered only by a daemon whose table holds it and that keeps
        // watchers: with the `daemon-dashboard` flag off neither is so, and it is refused like
        // any method the table lacks.
        const watches =
          msg.method === DASHBOARD_WATCH_METHOD && Object.hasOwn(opts.methods, msg.method)
            ? opts.dashboardWatches
            : undefined;
        const answered =
          msg.method === SUBSCRIBE_METHOD ||
          msg.method === UNSUBSCRIBE_METHOD ||
          (msg.method === DASHBOARD_WATCH_METHOD ? watches !== undefined : Object.hasOwn(opts.methods, msg.method));
        try {
          opts.authorizer.checkOperation(who, msg.method, answered, meta);
        } catch (e) {
          return send({
            kind: "response",
            id: msg.id,
            ok: false,
            error: isProtocolFault(e) ? e.toJSON() : describeError(e),
          });
        }

        if (msg.method === SUBSCRIBE_METHOD) {
          const params = SubscribeParamsSchema.safeParse(msg.params ?? {});
          if (!params.success) return fail(msg.id, "PROTOCOL_MESSAGE", `invalid params for '${SUBSCRIBE_METHOD}'`);
          let scope: "replay" | "silent";
          try {
            scope = await opts.authorizer.subscribeScope(who, params.data.runId, meta);
          } catch (e) {
            return send({
              kind: "response",
              id: msg.id,
              ok: false,
              error: isProtocolFault(e) ? e.toJSON() : describeError(e),
            });
          }
          // A run this caller cannot see gets what a run that does not exist gets: a
          // subscription that replays nothing and delivers nothing.
          const { since: _since, ...unreplayed } = params.data;
          const silent = scope === "silent";
          // Every frame passes the gate in order: the check is asynchronous (a run's root may
          // have to be read), so frames queue behind one another rather than racing.
          let delivered: Promise<void> = Promise.resolve();
          const gated = (message: NotificationMessage): void => {
            delivered = delivered
              .then(async () => {
                if (silent) return;
                const now = current();
                if (!now) return;
                const projected = await opts.authorizer.projectNotification(now, message);
                if (projected) send(projected);
              })
              .catch(() => undefined);
          };
          const id = `sub-${++nextSubscriptionId}`;
          const subscription = new Subscription({
            id,
            params: silent ? unreplayed : params.data,
            source: opts.source,
            send: gated,
            // Agent health lives on the context rather than on the source: it is not an
            // event feed and a daemon can have one without the other.
            ...(opts.ctx.agents ? { agents: opts.ctx.agents } : {}),
            // The configuration lives on the context for the same reason: it is not an
            // event feed, and a daemon can serve a workspace without one or the other.
            ...(opts.ctx.config ? { config: opts.ctx.config } : {}),
            // Plan changes live on the context for the same reason: the plan journal is not
            // an event feed, and a daemon can serve one without the other.
            ...(opts.ctx.planSource ? { plans: opts.ctx.planSource } : {}),
            // Project memory's change seam (#1397), present only with the flag on, and only
            // the changes this caller may see: read as each lands, so a narrowed grant counts.
            ...(opts.ctx.memory
              ? {
                  memory: opts.ctx.memory.changesFor(() => {
                    const now = current();
                    return now
                      ? { principalId: now.id, ...(now.credentialId ? { credentialId: now.credentialId } : {}) }
                      : undefined;
                  }),
                }
              : {}),
            // Peer collaboration's invalidations (#377), present only with the flag on. Each frame
            // names a root run and is gated like a run notification (`peers.changed` in guard.ts).
            ...(opts.ctx.peers ? { peers: opts.ctx.peers.changes } : {}),
            // The coordinator's seam (#1880), present only with the flag on, and only this
            // caller's own threads: read as each change lands, so a revoked credential hears nothing.
            ...(opts.ctx.coordinator
              ? {
                  coordinator: opts.ctx.coordinator.changesFor(() => {
                    const now = current();
                    return now
                      ? { principalId: now.id, ...(now.credentialId ? { credentialId: now.credentialId } : {}) }
                      : undefined;
                  }),
                }
              : {}),
            // A person's own views (#1967), present only with the `agent-ui` flag on: only
            // changes to views this caller owns, read as each lands.
            ...(opts.ctx.ui ? { ui: opts.ctx.ui.changesFor(() => current()?.id) } : {}),
            // Feedback triggers' change seam (#1852): flag on and stores wired; gated per frame.
            ...(opts.ctx.triggers?.changes ? { triggers: opts.ctx.triggers.changes } : {}),
            // Experiments (#2474), present only with the flag on: only those this caller may see.
            ...(opts.ctx.evals ? { evals: opts.ctx.evals.service.changesFor(current) } : {}),
            // The daemon's hooks (#1938), present only with the flag on; gated on `config.read`.
            ...(opts.ctx.hooks ? { hooks: opts.ctx.hooks.changes } : {}),
            // The waiting dashboard sign-ins (#2018, 2.106): only where `pending` is answered;
            // gated per frame on `config.read`, like `config.changed`.
            ...(opts.ctx.dashboardSignIns ? { dashboardSignIns: opts.ctx.dashboardSignIns } : {}),
            ...(opts.ctx.liveInputs ? { liveInputs: opts.ctx.liveInputs } : {}),
            ...(opts.batchMs === undefined ? {} : { batchMs: opts.batchMs }),
          });
          // Authorization may have outlived the connection or its credential. Keep this
          // lifecycle check synchronous with registration and the start that attaches listeners.
          if (ws.readyState !== ws.OPEN || !current()) return;
          subscriptions.set(id, subscription);
          try {
            const replayed = await subscription.start();
            // The replay's frames go out before the answer that counts them, as they always did.
            await delivered;
            return send({ kind: "response", id: msg.id, ok: true, result: { subscriptionId: id, replayed } });
          } catch (e) {
            subscriptions.delete(id);
            subscription.stop();
            return send({ kind: "response", id: msg.id, ok: false, error: describeError(e) });
          }
        }

        const feed = opts.ctx.mobile?.feed;
        if (msg.method === MOBILE_WATCH_METHOD && opts.ctx.mobile && feed) {
          try {
            const authority = feed.authority(who);
            // Who is asking, the rate limit and the parameters, all before anything is attached.
            const admitted = opts.ctx.mobile.facade.watch(msg.params, authority);
            if (ws.readyState !== ws.OPEN || !current()) return;
            // One feed per connection: a second call answers the same and starts nothing.
            if (!mobileWatch) {
              const watch = new MobileWatch({
                source: opts.source,
                authority,
                allows: (principal, method, params) => feed.allows(principal, method, params),
                send,
                onEnded: (reason) => {
                  // A dead credential is `current`'s to close, with 4401 like any other socket.
                  if (!current()) return;
                  if (reason === "forbidden") end(MOBILE_CLOSE_CODES.forbidden, "AUTH_FORBIDDEN");
                  else end(1011, "MOBILE_UNAVAILABLE");
                },
                ...(opts.ctx.liveInputs ? { liveInputs: opts.ctx.liveInputs } : {}),
                ...(opts.mobileIntervalMs === undefined ? {} : { intervalMs: opts.mobileIntervalMs }),
              });
              // Attached in this turn, before the answer: a change after the answer is heard.
              watch.start(admitted.viewer);
              mobileWatch = watch;
            }
            return send({ kind: "response", id: msg.id, ok: true, result: admitted.result });
          } catch (e) {
            return send({
              kind: "response",
              id: msg.id,
              ok: false,
              error: isProtocolFault(e) ? e.toJSON() : describeError(e),
            });
          }
        }

        if (watches) {
          const params = DashboardWatchParamsSchema.safeParse(msg.params ?? {});
          if (!params.success)
            return fail(msg.id, "PROTOCOL_MESSAGE", `invalid params for '${DASHBOARD_WATCH_METHOD}'`);
          const refuse = (fault: ProtocolFault): void =>
            send({ kind: "response", id: msg.id, ok: false, error: fault.toJSON() });
          // The dashboard answers a credential, as its reads do: a caller that is not one has no
          // grants to hold an invalidation to.
          const credentialId = who.kind === "credential" ? who.credentialId : undefined;
          if (!credentialId) return refuse(authRequired());
          // One watch a connection: asking again answers the same and starts no second one.
          if (!watch || watch.closed) {
            const opened = watches.watch(
              {
                credentialId,
                // Read before every frame. A credential that is no longer good closes the
                // connection here, which ends the watch with every subscription on it.
                current,
                send: (invalidated) =>
                  send({ kind: "notification", method: DASHBOARD_INVALIDATED, params: invalidated }),
                congested: () => ws.bufferedAmount > WATCH_CONGESTED_BYTES,
              },
              who,
            );
            if (!opened.ok)
              return refuse(
                new ProtocolFault(DASHBOARD_WATCH_LIMITED, "too many dashboard watches; try again shortly", {
                  retryable: true,
                  limit: opened.limit,
                }),
              );
            watch = opened.watch;
          }
          return send({ kind: "response", id: msg.id, ok: true, result: watches.describe() });
        }

        // The app relay (#1903, 2.90): the connection's own, answered only where the table holds it.
        const relays =
          (msg.method === COORDINATOR_RELAY_OFFER_METHOD || msg.method === COORDINATOR_RELAY_RESULT_METHOD) &&
          Object.hasOwn(opts.methods, msg.method)
            ? opts.ctx.coordinatorRelays
            : undefined;
        if (relays) {
          try {
            if (msg.method === COORDINATOR_RELAY_OFFER_METHOD) {
              const params = CoordinatorRelayOfferParamsSchema.safeParse(msg.params ?? {});
              if (!params.success)
                return fail(msg.id, "PROTOCOL_MESSAGE", `invalid params for '${COORDINATOR_RELAY_OFFER_METHOD}'`);
              const result = await relays.offer(relayConnection, who, params.data);
              // The connection may have closed, or its credential lapsed, while the offer was made.
              if (ws.readyState !== ws.OPEN || !current()) {
                relays.closed(relayConnection);
                return;
              }
              return send({ kind: "response", id: msg.id, ok: true, result });
            }
            const params = CoordinatorRelayResultParamsSchema.safeParse(msg.params ?? {});
            if (!params.success)
              return fail(msg.id, "PROTOCOL_MESSAGE", `invalid params for '${COORDINATOR_RELAY_RESULT_METHOD}'`);
            return send({
              kind: "response",
              id: msg.id,
              ok: true,
              result: relays.result(relayConnection, params.data),
            });
          } catch (e) {
            return send({
              kind: "response",
              id: msg.id,
              ok: false,
              error: isProtocolFault(e) ? e.toJSON() : describeError(e),
            });
          }
        }

        if (msg.method === UNSUBSCRIBE_METHOD) {
          const params = UnsubscribeParamsSchema.safeParse(msg.params ?? {});
          if (!params.success) return fail(msg.id, "PROTOCOL_MESSAGE", `invalid params for '${UNSUBSCRIBE_METHOD}'`);
          const subscription = subscriptions.get(params.data.subscriptionId);
          subscription?.stop();
          return send({
            kind: "response",
            id: msg.id,
            ok: true,
            result: { stopped: subscriptions.delete(params.data.subscriptionId) },
          });
        }

        send(await dispatch(text, opts.methods, bindPrincipal(opts.ctx, who, meta)));
      })();
    });

    ws.on("close", () => {
      clearInterval(timer);
      stopAll();
      if (enrollmentId !== undefined && deviceSockets.get(enrollmentId) === supersede)
        deviceSockets.delete(enrollmentId);
    });
  });

  return () =>
    new Promise<void>((resolve) => {
      server.off("upgrade", onUpgrade);
      for (const ws of wss.clients) ws.terminate();
      wss.close(() => resolve());
    });
}
