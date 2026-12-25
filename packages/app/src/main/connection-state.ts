/**
 * The connection state machine: three inputs, one of the design system's five states, and
 * five seconds of silence in front of it.
 *
 * It lives in the main process because that is the only place all three inputs exist at
 * once — the renderer sees none of them:
 *
 * - **the socket**, as `DaemonSubscription.onState` (`connecting | live | reconnecting |
 *   closed`), which is the transport's own opinion and the fastest signal there is;
 * - **the bundled daemon's `onExit`**, which is the one thing that distinguishes "the
 *   daemon is restarting" from "the daemon this app started is gone";
 * - **the `hello` result**, which is the only thing that can say the daemon on the other
 *   end speaks a protocol this app cannot type-check.
 *
 * Two properties are the whole point of writing it as a machine rather than as conditionals
 * spread over the screens that care:
 *
 * - **The five states are decided once.** `connectionStateFor` below is the single mapping
 *   from those three inputs onto `ConnectionState`. A component never asks "is the socket
 *   reconnecting *and* was the handshake compatible"; it is handed a word.
 * - **A blip is not news.** Leaving `live` is held back for five seconds before anything is
 *   pushed, "because a WebSocket blip that resolves in 400ms should not flash a banner at
 *   someone reading a log" (docs/design/40-connection-states.md). The window is measured
 *   from the moment the connection went, so when the bar does appear it is already reading
 *   the true elapsed time rather than starting from zero.
 *
 * `file` is produced here as of #164, and it arrives as an *input* rather than as a
 * deduction: file mode is a chosen store served by a daemon started `--read-only`, because
 * ADR 0008 forbids a second store path in the renderer — so nothing about the socket or the
 * handshake can tell it apart from any other live connection. `./workspace.ts` is the one
 * thing that knows, and it says so through `modeChanged`.
 *
 * This module is Electron-free so it can be driven by a plain test against the real
 * `DaemonSubscription`.
 */
import type { ConnectionState } from "@orrery/design";
import {
  formatProtocolVersion,
  type DaemonCapability,
  type HelloResult,
  type Deployment,
  type ManagedDeployment,
} from "@orrery/protocol";
import { appDaemonRelation, appProtocolLabel } from "../client/protocol-window.js";
import type { ConnectionSnapshot } from "../bridge.js";
import { containerServerView } from "../server-update.js";
import { authenticationCode } from "../client/auth.js";
import type { RetryCount, SubscriptionState } from "../client/subscription.js";
import { observeOwnedDiagnostic, type OwnedDiagnosticObserver } from "./diagnostics/source-producers.js";

/** How long a departure from `live` stays off the screen. */
export const QUIET_MS = 5_000;

/**
 * When `reconnecting` becomes `disconnected` (#239): three consecutive failures that each
 * waited the backoff's longest delay — about twenty seconds of real silence with today's
 * array, and the seventh failure overall.
 *
 * It is deliberately a count of failures rather than a stopwatch, so it survives a change
 * to `RECONNECT_BACKOFF_MS`, and it is deliberately a *rendering* change: the subscription
 * goes on retrying, because giving up for real would need a reconnect control and nothing
 * has one (docs/design/40-connection-states.md).
 */
export const GIVE_UP_AT_CAP = 3;

/** Everything the five states are decided from. */
export interface ConnectionInputs {
  /** What the socket is doing — `DaemonSubscription.onState`. */
  link: SubscriptionState;
  /** Whether the last answered `hello` was a protocol this app can talk. */
  compatible: boolean;
  /** Whether a daemon this process started has exited on its own. */
  daemonGone: boolean;
  /** How many reconnections in a row have failed at the backoff's cap — `RetryCount.atCap`. */
  failuresAtCap: number;
  /** Whether this daemon is a read-only replay of a store a person chose (#164). */
  fileMode: boolean;
}

/**
 * The one mapping from transport, handshake and mode onto the design's five states.
 *
 * `mismatch` wins outright: a daemon that answers but speaks another major is reachable and
 * still unusable, and the two read very differently to a person. Then the ways of having no
 * daemon: a transport that has stopped trying, a daemon this app started and then watched
 * exit, and a retry loop that has been failing at its longest delay for three attempts.
 * Anything else short of a subscribed socket is `reconnecting`.
 *
 * `file` is last because it is a property of the daemon on the other end rather than of the
 * link: a read-only daemon that is not answering is disconnected like any other, and saying
 * "file mode" over a dead socket would claim a replay the app cannot read either.
 */
export function connectionStateFor({
  link,
  compatible,
  daemonGone,
  failuresAtCap,
  fileMode,
}: ConnectionInputs): ConnectionState {
  if (link === "auth-failed") return "disconnected";
  if (!compatible) return "mismatch";
  if (daemonGone || link === "closed" || failuresAtCap >= GIVE_UP_AT_CAP) return "disconnected";
  if (link !== "live") return "reconnecting";
  return fileMode ? "file" : "live";
}

export interface ConnectionMachineOptions {
  /**
   * Ask the daemon who it is. Called on every transition into `live`, because the daemon on
   * the far end of a reconnected socket is not necessarily the one that was there before —
   * a restart onto an older build is exactly the case the mismatch dialog exists for.
   */
  hello: () => Promise<HelloResult>;
  /** Publish a post-subscribe handshake only after its connection lifetime is checked. */
  onHello?: (hello: HelloResult) => void;
  /**
   * The app's authority on this daemon changed (#882): lost on an authentication refusal,
   * granted again only by a hello answered after it. See `authority`.
   */
  onAuthority?: (authority: number | undefined) => void;
  onDiagnostic?: OwnedDiagnosticObserver;
  /** Called with every snapshot the renderer has not already been told about. */
  onChange: (snapshot: ConnectionSnapshot) => void;
  quietMs?: number | undefined;
  now?: (() => number) | undefined;
}

export class ConnectionMachine {
  private readonly opts: ConnectionMachineOptions;
  private readonly quietMs: number;
  private readonly now: () => number;

  /* -- the inputs -- */
  private link: SubscriptionState = "connecting";
  private compatible = true;
  private daemonGone = false;
  private failuresAtCap = 0;
  private fileMode = false;
  private hadLiveConnection = false;
  private failureObserved = false;

  /* -- what the handshake said -- */
  private orreryVersion: string | undefined;
  private daemonProtocol: string | undefined;
  /** True when the daemon answered on the previous major of this app's window (#880). */
  private olderProtocol = false;
  private capabilities: readonly DaemonCapability[] | undefined;
  /** `hello.methods`: what this daemon answers, which is finer than what it can do. */
  private methods: readonly string[] | undefined;
  /** `hello.fileFields`: the optional `files.*` parameters it takes (#2545). */
  private fileFields: readonly string[] | undefined;
  /** `hello.deployment`: the managed server updater launched this daemon (#879), or it runs in a container (#1866). */
  private deployment: Deployment | undefined;
  private cursor: number | undefined;
  /** Guards a slow `hello` answering after a newer one was asked for. */
  private handshake = 0;
  private generation = 0;

  /* -- the true state, and the one the screen has -- */
  private state: ConnectionState = "reconnecting";
  private since: number;
  private shown: ConnectionSnapshot;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private done = false;

  constructor(opts: ConnectionMachineOptions) {
    this.opts = opts;
    this.quietMs = opts.quietMs ?? QUIET_MS;
    this.now = opts.now ?? Date.now;
    this.since = this.now();
    this.shown = this.snapshot();
  }

  /**
   * The app's current authority on this daemon, as a grant number (#882): undefined from an
   * authentication refusal until a `hello` answered after that refusal grants a new one. A
   * reconnecting link alone does not restore it. Anything read or posted under one grant is
   * not shown under another. The snapshot carries it so the renderer can stamp what it
   * reports with the grant it read under; the main process fences the focused machine's
   * alerts, reads and clicks by it.
   */
  get authority(): number | undefined {
    return this.grant;
  }
  get authorized(): boolean {
    return this.grant !== undefined;
  }
  private grants = 1;
  private grant: number | undefined = 1;
  private setAuthority(grant: number | undefined): void {
    if (this.grant === grant) return;
    this.grant = grant;
    this.opts.onAuthority?.(grant);
  }

  /** What a window that has just opened should be handed. Never undefined, never stale. */
  get current(): ConnectionSnapshot {
    return this.shown;
  }

  /**
   * `DaemonSubscription.onState`. The retry count comes with it because the socket reports
   * every failure and not only the first, and the count is what decides whether a stream
   * that keeps failing is still `reconnecting` (#239).
   */
  linkChanged(link: SubscriptionState, retries: RetryCount = { consecutive: 0, atCap: 0 }): void {
    if (this.done || (this.link === link && this.failuresAtCap === retries.atCap)) return;
    if (link === "auth-failed") this.setAuthority(undefined);
    const arrived = this.link !== link;
    // Invalidate on departure too: an old HTTP reply can arrive while the replacement
    // socket is still verifying, before its transition to live starts another handshake.
    if (arrived) this.handshake += 1;
    this.link = link;
    this.failuresAtCap = retries.atCap;
    // A socket that has just become a stream is a daemon that has just answered a
    // `subscribe`, and not necessarily the daemon that answered the last one.
    if (link === "live" && arrived) {
      this.hadLiveConnection = true;
      this.failureObserved = false;
      this.generation += 1;
      void this.shakeHands();
    }
    if (arrived && (link === "closed" || link === "reconnecting")) this.observeConnectionFailure();
    this.settle({ immediate: link === "auth-failed" });
  }

  /** Authentication refusals bypass the network-blip quiet window and stale handshakes. */
  authenticationFailed(code?: ReturnType<typeof authenticationCode>): void {
    if (this.done) return;
    if (code === "AUTH_REQUIRED")
      observeOwnedDiagnostic(this.opts.onDiagnostic, "connection", "authentication_required");
    else if (code === "AUTH_INVALID")
      observeOwnedDiagnostic(this.opts.onDiagnostic, "connection", "authentication_invalid");
    else if (code === "AUTH_FORBIDDEN")
      observeOwnedDiagnostic(this.opts.onDiagnostic, "connection", "authorization_denied");
    this.handshake += 1;
    this.setAuthority(undefined);
    this.linkChanged("auth-failed");
  }

  /**
   * What kind of daemon this is, from `./workspace.ts`: a read-only daemon over a store a
   * person chose is file mode, and nothing else here could know that. Called on every
   * switch, including the one back to a writable daemon.
   */
  modeChanged(fileMode: boolean): void {
    if (this.done || this.fileMode === fileMode) return;
    this.fileMode = fileMode;
    this.settle();
  }

  /**
   * Start again against a different daemon: the app has been re-pointed at another store
   * (#164), so the exit this process saw, the handshake it remembers and the cursor it was
   * resuming from all belong to a daemon that is no longer the one on the other end.
   *
   * Everything is dropped rather than kept for comparison, and the link goes back to
   * `connecting`, which is the honest reading of a socket that has not been opened yet. A
   * slow `hello` from the old daemon is discarded by the handshake token.
   */
  reset(fileMode: boolean): void {
    if (this.done) return;
    this.handshake += 1;
    // Another daemon: nothing it has refused yet.
    this.setAuthority(++this.grants);
    this.link = "connecting";
    this.compatible = true;
    this.daemonGone = false;
    this.failuresAtCap = 0;
    this.fileMode = fileMode;
    this.hadLiveConnection = false;
    this.failureObserved = false;
    this.orreryVersion = undefined;
    this.daemonProtocol = undefined;
    this.olderProtocol = false;
    this.capabilities = undefined;
    this.methods = undefined;
    this.fileFields = undefined;
    this.deployment = undefined;
    this.cursor = undefined;
    /* No quiet window: leaving `live` is held back because a blip is not news, and a
       person who just asked for another store is not reading a blip. */
    this.settle({ immediate: true });
  }

  /** `startBundledDaemon`'s `onExit`: the daemon this process owns went away by itself. */
  daemonExited(): void {
    if (this.done) return;
    this.handshake += 1;
    this.daemonGone = true;
    this.observeConnectionFailure();
    this.settle();
  }

  /**
   * The cursor a reconnect would resume from — `DaemonSubscription.lastSeq`. A sequence
   * number is per-run, so a store-wide subscription has none and passes `undefined`; the
   * status bar then shows no event number rather than a made-up one (rule 12).
   */
  sawCursor(cursor: number | undefined): void {
    if (this.done || cursor === undefined || cursor === this.cursor) return;
    this.cursor = cursor;
    this.settle();
  }

  /** Stop for good: no further pushes, no pending quiet window. Safe to call twice. */
  close(): void {
    this.done = true;
    this.disarm();
  }

  private async shakeHands(): Promise<void> {
    const token = ++this.handshake;
    let result: HelloResult;
    try {
      result = await this.opts.hello();
    } catch (error) {
      // A refusal from an old request cannot revoke a newer connection on the same client.
      // Current revocation still bypasses the visual quiet window, like socket refusals.
      if (!this.done && token === this.handshake) {
        const code = authenticationCode(error);
        if (code) this.authenticationFailed(code);
      }
      /* The socket is a stream and the read endpoint did not answer. That is not a verdict
         on the daemon's protocol, so the last verdict stands rather than being invented. */
      return;
    }
    if (this.done || token !== this.handshake) return;
    this.opts.onHello?.(result);
    this.acceptHello(result);
  }

  /** A verified reconnect probe can report mismatch before the socket subscribes. */
  acceptHello(result: HelloResult): void {
    if (this.done) return;
    // A current subscription probe can precede the next live transition. Its verdict
    // supersedes any older post-subscribe handshake even when the client is unchanged.
    this.handshake += 1;
    // Answered, so authorized: after a refusal this is the fresh grant.
    if (this.grant === undefined) this.setAuthority(++this.grants);
    this.orreryVersion = result.orreryVersion;
    this.daemonProtocol = formatProtocolVersion(result.protocol);
    this.capabilities = result.capabilities;
    /* Folded here because this is where the handshake is: the renderer never sees a
       `HelloResult`, so "is `config.set` served" can only be asked of the snapshot. */
    this.methods = result.methods;
    this.fileFields = result.fileFields;
    this.deployment = result.deployment;
    const relation = appDaemonRelation(result.protocol);
    this.compatible = relation !== undefined;
    this.olderProtocol = relation === "previous";
    if (!this.compatible) observeOwnedDiagnostic(this.opts.onDiagnostic, "connection", "protocol_mismatch");
    this.settle();
  }

  private observeConnectionFailure(): void {
    if (this.failureObserved) return;
    this.failureObserved = true;
    observeOwnedDiagnostic(
      this.opts.onDiagnostic,
      "connection",
      this.hadLiveConnection ? "connection_lost" : "connection_unavailable",
    );
  }

  /** Recompute the state, then decide whether the screen gets to hear about it yet. */
  private settle({ immediate = false }: { immediate?: boolean } = {}): void {
    if (this.done) return;
    const next = connectionStateFor({
      link: this.link,
      compatible: this.compatible,
      daemonGone: this.daemonGone,
      failuresAtCap: this.failuresAtCap,
      fileMode: this.fileMode,
    });
    if (next !== this.state) {
      this.state = next;
      this.since = this.now();
    }

    if (this.state === this.shown.state) {
      // Back where the screen already is: whatever was being waited out never happened, and
      // the blip cost a reader nothing. A cursor or a version may still have moved.
      this.disarm();
      this.publish();
      return;
    }

    // Leaving `live` is the one transition a person is spared for a moment. Everything
    // else — a mismatch, a first connection, a reconnection — is news as soon as it is known.
    if (!immediate && this.shown.state === "live" && (this.state === "reconnecting" || this.state === "disconnected")) {
      this.arm();
      return;
    }
    this.disarm();
    this.publish();
  }

  /**
   * Hold the screen where it is until the quiet window runs out, measured from when the
   * connection went. An already-armed timer is left alone: a reconnecting stream that gives
   * up and becomes disconnected inside the window does not get a second five seconds.
   */
  private arm(): void {
    if (this.timer !== undefined) return;
    const wait = Math.max(0, this.since + this.quietMs - this.now());
    this.timer = setTimeout(() => {
      this.timer = undefined;
      this.publish();
    }, wait);
    // A pending window must not be what keeps the process alive at quit.
    this.timer.unref?.();
  }

  private disarm(): void {
    if (this.timer !== undefined) clearTimeout(this.timer);
    this.timer = undefined;
  }

  private publish(): void {
    const next = this.snapshot();
    // Compared by value: a cursor that has not moved and a state that has not changed are
    // not worth an IPC frame to every window, and the renderer re-renders on identity.
    if (JSON.stringify(next) === JSON.stringify(this.shown)) return;
    this.shown = next;
    this.opts.onChange(next);
  }

  private snapshot(): ConnectionSnapshot {
    return {
      state: this.state,
      generation: this.generation,
      ...(this.grant !== undefined ? { authority: this.grant } : {}),
      since: new Date(this.since).toISOString(),
      ...(this.cursor !== undefined ? { eventCursor: this.cursor } : {}),
      ...(this.daemonProtocol !== undefined
        ? { versions: { app: appProtocolLabel(), daemon: this.daemonProtocol } }
        : {}),
      ...(this.olderProtocol ? { olderProtocol: true as const } : {}),
      ...(this.orreryVersion !== undefined ? { orreryVersion: this.orreryVersion } : {}),
      ...(this.capabilities !== undefined ? { capabilities: this.capabilities } : {}),
      ...(this.methods !== undefined ? { methods: this.methods } : {}),
      ...(this.fileFields !== undefined ? { fileFields: this.fileFields } : {}),
      ...(this.deployment?.kind === "managed"
        ? { managedServer: this.deployment.ring !== undefined ? { ring: this.deployment.ring } : {} }
        : {}),
      ...(this.deployment?.kind === "container" ? { containerServer: containerServerView(this.deployment) } : {}),
    };
  }

  /**
   * Where the connected server's updater is, when the managed updater launched it (#879).
   * Main reads it to run the update; the renderer only learns that the server is managed.
   */
  managedDeployment(): ManagedDeployment | undefined {
    // A container's deployment is never the updater's: it has none to run (#1866).
    return this.deployment?.kind === "managed" ? this.deployment : undefined;
  }
}
