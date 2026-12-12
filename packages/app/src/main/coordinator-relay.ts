/**
 * The app relay, the app's side (#1903, part 2; incubating flag `coordinator`, protocol 2.90): this
 * computer's bundled daemon, which no daemon can dial, reached by the focused remote daemon's coordinator
 * through the app. coordinator-relay.ts in the protocol has the wire; the remote's daemon holds its own
 * half (`packages/daemon/src/coordinator/relay.ts`). Electron-free, so every rule here is tested directly.
 *
 * When it runs. Only while all of these hold, and it ends as soon as one does not: the focused daemon is
 * a remote (not the bundled one), its verified identity is the one its switch was turned on for
 * (`coordinator-relay-switch.ts`, off by default), it lists `coordinator.relay.offer`, and the app's
 * bundled daemon is running (parked behind it) and lists `coordinator.relay.credential`. A change of
 * focus, of the remote's identity, of the bundled daemon, or the switch going off, withdraws the relay
 * (`{ withdraw: true }`), closes its connection and revokes its credential. Quitting the app does the
 * same, and a closed app has no relay: the remote then finds the bundled daemon unreachable.
 *
 * What it holds, in this process only. A connection of its own to the remote, opened with the person's
 * credential for that remote (`DaemonClient.openSocket`). A `coordinator` preset credential for
 * `coordinator-<the remote's verified workspace id>`, issued by the bundled daemon to the app's own
 * credential (`coordinator.relay.credential`) when the relay starts and revoked when it ends. Neither
 * token is ever handed to the renderer or the preload, and nothing here is persisted.
 *
 * What it checks on every relayed call, before anything is forwarded (fail closed; the remote's daemon
 * checks too, and this does not rely on it):
 *
 * - The call is for this relay, on this connection, and the switch is still on for the same verified
 *   remote, still focused under the same target epoch, with the same bundled daemon running.
 * - A read names a method in `COORDINATOR_RELAY_METHODS` (checked again here), and any `target` it
 *   names is the bundled store the relay was offered for. It is forwarded with the relay's credential
 *   only, which the bundled daemon holds to the coordinator preset's reads. Anything else is refused in
 *   the app, and a call the app cannot read at all is refused too.
 * - The bundled daemon not running: answered unreachable, never forwarded.
 *
 * Starting a workflow (Casey's decision for #1903: the app starts it with its own key). A start request
 * (`COORDINATOR_RELAY_START`) comes only after the person approved the action in the remote's thread;
 * it must name the remote's verified workspace, the offered store and a deadline still ahead. The app
 * then asks the person, in the app, with every detail (`confirmStart`; the app's review surface is
 * `relay-review.ts`): which remote, thread and action ask, which workflow, version and revision, and its
 * inputs. Nothing is approved for them: deny, dismiss and expiry start nothing, and a mandate cannot
 * reach here. The person sees all of it or is not asked: a request whose details do not fit the review
 * whole (`relayStartReviewable`: inputs over `RELAY_START_INPUTS_MAX_CHARS` or
 * `RELAY_START_INPUTS_MAX_LINES`, any other field over `RELAY_START_FIELD_MAX_CHARS` or not one plain
 * line) is refused (`too-large-to-review`) before anything is asked or looked up. With no live window to
 * ask in (`canAsk`, and again when its turn comes), the request is refused (`no-window`), never asked
 * in a prompt nothing can close. What is admitted is the copy taken at receipt that the review was made
 * from, never the request object again, and an approval counts only for that copy: the prompt carries
 * its `snapshot` (a hash of what is shown and of the exact admission it leads to,
 * `relayStartSnapshot`), the review answers with the snapshot it showed, and anything else is refused
 * (`not-what-was-shown`). The deadline is the app's own, fixed at receipt
 * (`relayStartDeadline`): the remote's `expiresAt`, but never later than `RELAY_START_WINDOW_MS` after
 * the request arrived; it bounds the wait in the queue, closes the prompt, and is checked again just
 * before admission. Only after they approve, with every check above made again, does the app admit
 * the run on the bundled daemon with its **own** credential (`runs.admit`), under `relayStartKey` (so
 * the same action never starts two runs: a key that already has an admission is answered `replayed`,
 * without asking again) and stating the remote's workspace, thread and action on the run
 * (`coordinator`, recorded `caller-reported`). An admission
 * whose answer is lost is `unknown`, never `started` or refused. One prompt at a time, a few waiting.
 *
 * A relay that drops while it was live (its connection closed or went silent, the bundled daemon
 * stopped) is reported once (`dropped`), and tried again while everything above still holds.
 */
import {
  ADMISSIONS_FIND_METHOD,
  AdmissionsFindResultSchema,
  COORDINATOR_RELAY_CALL,
  COORDINATOR_RELAY_CREDENTIAL_METHOD,
  COORDINATOR_RELAY_OFFER_METHOD,
  COORDINATOR_RELAY_RESULT_METHOD,
  COORDINATOR_RELAY_START,
  COORDINATOR_RELAY_START_MARGIN_MS,
  COORDINATOR_RELAY_START_WAIT_MS,
  CoordinatorRelayCredentialResultSchema,
  CoordinatorRelayNameSchema,
  CoordinatorRelayOfferResultSchema,
  RUNS_ADMIT_METHOD,
  RunsAdmitResultSchema,
  UNSUBSCRIBE_METHOD,
  parseMessage,
  parseNotification,
  relayCarries,
  relayIdFor,
  relayStartKey,
  type CoordinatorRelayCallParams,
  type CoordinatorRelayStartAnswer,
  type CoordinatorRelayStartRequest,
  type HelloResult,
  type ProtocolError,
} from "@orrery/protocol";
import { createHash } from "node:crypto";
import { z } from "zod";
import { DaemonClientError } from "../client/daemon-client.js";
import type { SocketHandle, SocketHandlers } from "../client/subscription.js";

/** The error code a call refused in the app, or one the bundled daemon cannot take now, carries. */
export const RELAY_REFUSED = "AUTH_FORBIDDEN";
export const RELAY_UNREACHABLE = "LINKED_DAEMON_UNREACHABLE";
/** The most start requests waiting for the person at once; more are refused. */
export const RELAY_PROMPTS_MAX = 4;

/**
 * The longest the app keeps a start request open after it arrived, whatever `expiresAt` the remote
 * stated: the time the protocol gives the person to decide (`COORDINATOR_RELAY_START_WAIT_MS` less the
 * margin left for the admission's answer).
 */
export const RELAY_START_WINDOW_MS = COORDINATOR_RELAY_START_WAIT_MS - COORDINATOR_RELAY_START_MARGIN_MS;
/**
 * The most of a start's inputs the review shows whole; a request with more is refused, never cut. The
 * review scrolls (`relay-review.ts`), so this bounds how much a person is asked to read, not what fits
 * on a screen; the App smoke test reads the last line of a request at this limit in the smallest window.
 */
export const RELAY_START_INPUTS_MAX_CHARS = 16_000;
export const RELAY_START_INPUTS_MAX_LINES = 400;
/** The longest any other detail of the prompt may be; each is one plain line. */
export const RELAY_START_FIELD_MAX_CHARS = 200;

/**
 * The app's own deadline for a start request received at `receivedAt`: the remote's `expiresAt`,
 * capped at `RELAY_START_WINDOW_MS` from receipt. Undefined when `expiresAt` cannot be read.
 */
export function relayStartDeadline(expiresAt: string, receivedAt: number): number | undefined {
  const stated = Date.parse(expiresAt);
  if (!Number.isFinite(stated)) return undefined;
  return Math.min(stated, receivedAt + RELAY_START_WINDOW_MS);
}

/**
 * Characters a prompt cannot show as themselves: controls (a line break only where the inputs' own
 * layout puts one), and the marks that reorder or split what is shown around them.
 */
// eslint-disable-next-line no-control-regex
const UNSHOWABLE = /[\u0000-\u0009\u000b-\u001f\u007f-\u009f\u200e\u200f\u2028-\u202e\u2066-\u2069]/;

/**
 * Whether the prompt can show every detail the remote stated in `prompt` whole (file comment). The
 * remote's name and verified workspace are the app's own and are not judged here.
 */
export function relayStartReviewable(prompt: RelayStartShown): boolean {
  const { inputs, remote: _remote, ...stated } = prompt;
  if (inputs.length > RELAY_START_INPUTS_MAX_CHARS) return false;
  if (inputs.split("\n").length > RELAY_START_INPUTS_MAX_LINES || UNSHOWABLE.test(inputs)) return false;
  return Object.values(stated).every(
    (field) => field.length <= RELAY_START_FIELD_MAX_CHARS && !field.includes("\n") && !UNSHOWABLE.test(field),
  );
}

/** A daemon as this module calls it. */
export interface RelayCalls {
  hello(client: string): Promise<HelloResult>;
  call<R>(method: string, params: unknown, result: z.ZodType<R>): Promise<R>;
}

/** The focused remote daemon, as the app is connected to it now. */
export interface RelayRemote {
  /** The connection target's epoch: any switch of focus moves it. */
  epoch: number;
  /** Its identity as its `hello` verified it on the app's own connection. */
  identity: { workspaceId: string; instanceId: string };
  /** What the person calls it (a profile's name, or its address). */
  name: string;
  client: RelayCalls & { openSocket(handlers: SocketHandlers): SocketHandle };
}

/** The app's bundled daemon, parked behind the focused remote. */
export interface RelayLocal {
  /** Where it listens: a new process is a new relay. */
  url: string;
  /** With the app's own credential. */
  client: RelayCalls;
  /** With `token` (the relay's coordinator credential) and nothing else. */
  withToken(token: string): RelayCalls;
}

/** What the person is shown before a relayed start. All of it, as the remote's daemon stated it. */
export interface RelayStartShown {
  remote: { name: string; workspaceId: string };
  thread: string;
  action: string;
  workflowId: string;
  workflowVersion: string;
  revision: string;
  configGeneration: string;
  /** The inputs, as JSON. */
  inputs: string;
  /** Linked to a Request or work item, when the command names one. */
  requestId?: string;
  workItemId?: string;
  expiresAt: string;
}

/** The prompt: what is shown, and the snapshot an approval of it must name. */
export interface RelayStartPrompt extends RelayStartShown {
  /** `relayStartSnapshot` of what is shown and of the admission it leads to. */
  snapshot: string;
}

/**
 * The person's answer. `approved` names the snapshot the review showed; `no-window` is a review that
 * could not be opened because the app has no live window to open it in.
 */
export type RelayStartReview = { decision: "approved"; snapshot: string } | { decision: "denied" | "no-window" };

/**
 * What a relayed start's approval is bound to: a SHA-256 of what the person is shown and of the exact
 * text of the admission (`runs.admit` params) it leads to. Either changing is another snapshot.
 */
export function relayStartSnapshot(shown: RelayStartShown, admission: string): string {
  return createHash("sha256")
    .update(JSON.stringify([shown, admission]))
    .digest("hex");
}

export interface CoordinatorRelayDeps {
  remote(): RelayRemote | undefined;
  local(): RelayLocal | undefined;
  /** The per-remote switch, by verified workspace id. */
  isOn(workspaceId: string): boolean;
  /** This computer's name, as the remote's coordinator will label it (`relayName` makes it fit). */
  computerName: string;
  /** Whether there is a live window to ask the person in now; without one a start is refused. */
  canAsk(): boolean;
  /** Ask the person, in the app (`RelayStartReview`). `signal` aborts it at expiry, closing the review. */
  confirmStart(prompt: RelayStartPrompt, signal: AbortSignal): Promise<RelayStartReview>;
  /** A relay that was live dropped, in words for the person. */
  dropped(message: string): void;
  /** The relay's state changed (for the menu). */
  changed?(): void;
  now?: () => number;
  /** How long after a failure or a drop it is tried again. Default 15 s. */
  retryMs?: number;
  /** Silence on the connection before it is asked whether the remote is there. Default 15 s. */
  idleMs?: number;
  /** How long that question, or the offer, may go unanswered. Default 10 s. */
  answerMs?: number;
}

/** Where the relay stands, for the person. */
export type RelayStatus =
  | { state: "off" }
  | { state: "starting" | "live"; remote: string; relay?: string }
  | { state: "failed"; remote: string; problem: string };

/** A name the remote's coordinator accepts as a label: plain words, at most 64 characters. */
export function relayName(name: string): string {
  const plain = name
    .replace(/[^A-Za-z0-9 ._-]+/g, "-")
    .replace(/^[^A-Za-z0-9]+/, "")
    .slice(0, 64)
    .trim();
  return CoordinatorRelayNameSchema.safeParse(plain).success ? plain : "This computer";
}

function sameIdentity(
  a: { workspaceId: string; instanceId: string } | undefined,
  b: { workspaceId: string; instanceId: string } | undefined,
): boolean {
  return Boolean(a && b && a.workspaceId === b.workspaceId && a.instanceId === b.instanceId);
}

/**
 * Why a session ended: `asked` (no longer wanted: nothing to tell), `failed` (it never went live:
 * shown, and tried again) or `dropped` (it was live: told once, and tried again).
 */
class Ended extends Error {
  constructor(
    message: string,
    readonly kind: "asked" | "failed" | "dropped",
  ) {
    super(message);
  }
}

/** One frame's answer to a request: `answered` false when none came in time or the connection ended. */
interface Answered {
  answered: boolean;
  ok: boolean;
  result?: unknown;
}

interface Session {
  remote: RelayRemote;
  local: RelayLocal;
  localIdentity: { workspaceId: string; instanceId: string };
  /** Whether the bundled daemon records who asked for a run (`hello.admitFields`). */
  attributes: boolean;
  socket?: SocketHandle | undefined;
  relay?: string | undefined;
  credential?: { token: string; id: string } | undefined;
  live: boolean;
  ended: boolean;
  nextId: number;
  waiting: Map<number, { resolve: (frame: Answered) => void; timer: ReturnType<typeof setTimeout> }>;
  idle?: ReturnType<typeof setTimeout> | undefined;
  prompts: Set<AbortController>;
  queue: Promise<void>;
  queued: number;
}

export class CoordinatorRelayClient {
  private session: Session | undefined;
  private status: RelayStatus = { state: "off" };
  private retry: ReturnType<typeof setTimeout> | undefined;
  private closed = false;

  constructor(private readonly deps: CoordinatorRelayDeps) {}

  /** Where the relay stands now. */
  get state(): RelayStatus {
    return this.status;
  }

  private now(): number {
    return this.deps.now?.() ?? Date.now();
  }

  private setStatus(status: RelayStatus): void {
    this.status = status;
    this.deps.changed?.();
  }

  /** What should be relayed now, or undefined: every condition in the file comment. */
  private wanted(): { remote: RelayRemote; local: RelayLocal } | undefined {
    if (this.closed) return undefined;
    const remote = this.deps.remote();
    const local = this.deps.local();
    if (!remote || !local || !this.deps.isOn(remote.identity.workspaceId)) return undefined;
    return { remote, local };
  }

  /** Whether `session` is still exactly what should be relayed. */
  private current(session: Session): boolean {
    const wanted = this.wanted();
    return (
      this.session === session &&
      !session.ended &&
      wanted !== undefined &&
      wanted.remote.epoch === session.remote.epoch &&
      sameIdentity(wanted.remote.identity, session.remote.identity) &&
      wanted.local.url === session.local.url
    );
  }

  /** Bring the relay in line with focus, the switch and the bundled daemon. Call on any change of them. */
  refresh(): void {
    const session = this.session;
    if (session && !this.current(session)) {
      // The bundled daemon stopping under a live relay is a drop; any other change was asked for.
      const stopped = session.live && this.deps.local()?.url !== session.local.url;
      void this.end(session, new Ended("this computer's daemon stopped", stopped ? "dropped" : "asked"));
    }
    const wanted = this.wanted();
    if (!wanted) {
      // Nothing to relay: nothing to retry either, until something changes and asks again.
      if (this.retry) clearTimeout(this.retry);
      this.retry = undefined;
      if (!this.session && this.status.state !== "off") this.setStatus({ state: "off" });
      return;
    }
    if (this.session || this.retry) return;
    void this.start(wanted.remote, wanted.local);
  }

  /** Withdraw and end the relay for good (the app is quitting). */
  async close(): Promise<void> {
    this.closed = true;
    if (this.retry) clearTimeout(this.retry);
    this.retry = undefined;
    const session = this.session;
    if (session) await this.end(session, new Ended("the app closed", "asked"));
  }

  private scheduleRetry(): void {
    if (this.retry || this.closed) return;
    this.retry = setTimeout(() => {
      this.retry = undefined;
      this.refresh();
    }, this.deps.retryMs ?? 15_000);
    this.retry.unref?.();
  }

  private async start(remote: RelayRemote, local: RelayLocal): Promise<void> {
    const session: Session = {
      remote,
      local,
      localIdentity: { workspaceId: "", instanceId: "" },
      attributes: false,
      live: false,
      ended: false,
      nextId: 1,
      waiting: new Map(),
      prompts: new Set(),
      queue: Promise.resolve(),
      queued: 0,
    };
    this.session = session;
    this.setStatus({ state: "starting", remote: remote.name });
    try {
      // The remote must be the one the switch is for, and offer the relay.
      const hello = await remote.client.hello("orrery-app/coordinator-relay");
      if (!sameIdentity(hello.identity, remote.identity))
        throw new Ended("the remote daemon answered as another workspace than the one its switch is for", "failed");
      if (!(hello.methods ?? []).includes(COORDINATOR_RELAY_OFFER_METHOD))
        throw new Ended("the remote daemon does not offer the coordinator relay", "failed");
      const own = await local.client.hello("orrery-app/coordinator-relay");
      if (!own.identity) throw new Ended("this computer's daemon has no workspace identity", "failed");
      if (!(own.methods ?? []).includes(COORDINATOR_RELAY_CREDENTIAL_METHOD))
        throw new Ended("this computer's daemon does not issue a relay credential", "failed");
      session.localIdentity = own.identity;
      session.attributes = (own.admitFields ?? []).includes("coordinator");
      this.assertCurrent(session);
      // The relay's credential: the coordinator preset, for this remote's workspace only.
      const principal = `coordinator-${remote.identity.workspaceId.toLowerCase()}`;
      const issued = await local.client.call(
        COORDINATOR_RELAY_CREDENTIAL_METHOD,
        { coordinator: remote.identity.workspaceId },
        CoordinatorRelayCredentialResultSchema,
      );
      if (!("issued" in issued)) throw new Ended("this computer's daemon issued no relay credential", "failed");
      session.credential = { token: issued.issued.token, id: issued.issued.credentialId };
      if (issued.issued.principalId !== principal)
        throw new Ended("this computer's daemon issued the relay credential to another principal", "failed");
      this.assertCurrent(session);
      await this.open(session);
      const offer = await this.request(session, COORDINATOR_RELAY_OFFER_METHOD, {
        target: own.identity,
        name: relayName(this.deps.computerName),
      });
      const answer = offer.ok ? CoordinatorRelayOfferResultSchema.safeParse(offer.result) : undefined;
      if (!answer?.success || !answer.data.relay) throw new Ended("the remote daemon refused the relay", "failed");
      // Bound to the remote's verified workspace: its credential is for exactly this principal, and the
      // relay is this bundled daemon's.
      if (
        answer.data.relay.principalId !== principal ||
        answer.data.relay.daemon !== relayIdFor(own.identity.workspaceId)
      )
        throw new Ended("the remote daemon offered the relay for another workspace", "failed");
      this.assertCurrent(session);
      session.relay = answer.data.relay.daemon;
      session.live = true;
      this.listen(session);
      this.setStatus({ state: "live", remote: remote.name, relay: session.relay });
    } catch (error) {
      // Ended meanwhile (focus moved, the switch went off): what was made since is let go here.
      if (session.ended) await this.teardown(session);
      else await this.end(session, error instanceof Ended ? error : new Ended(describe(error), "failed"));
    }
  }

  private assertCurrent(session: Session): void {
    if (!this.current(session)) throw new Ended("the relay is no longer wanted", "asked");
  }

  /** Open the relay's own connection to the remote and wait for it to open. */
  private open(session: Session): Promise<void> {
    return new Promise((resolve, reject) => {
      let opened = false;
      const timer = setTimeout(() => {
        if (!opened) reject(new Ended("the remote daemon's connection did not open in time", "failed"));
      }, this.deps.answerMs ?? 10_000);
      timer.unref?.();
      session.socket = session.remote.client.openSocket({
        onOpen: () => {
          opened = true;
          clearTimeout(timer);
          resolve();
        },
        onMessage: (text) => this.frame(session, text),
        onClose: () => {
          if (!opened) reject(new Ended("the remote daemon's connection did not open", "failed"));
          else void this.end(session, new Ended("the connection to the remote daemon closed", "dropped"));
        },
      });
    });
  }

  /** A request on the relay's connection; its answer, or a refusal when none comes in time. */
  private request(session: Session, method: string, params: unknown): Promise<Answered> {
    return new Promise((resolve) => {
      const id = session.nextId++;
      const timer = setTimeout(() => {
        session.waiting.delete(id);
        resolve({ answered: false, ok: false });
      }, this.deps.answerMs ?? 10_000);
      timer.unref?.();
      session.waiting.set(id, { resolve, timer });
      try {
        session.socket?.send(JSON.stringify({ kind: "request", id, method, params }));
      } catch {
        // A socket that cannot take a frame answers nothing; the timer above says so.
      }
    });
  }

  /** Once live: ask a silent connection whether the remote is there, and drop it when it is not. */
  private listen(session: Session): void {
    if (session.idle) clearTimeout(session.idle);
    session.idle = setTimeout(() => {
      void this.request(session, UNSUBSCRIBE_METHOD, { subscriptionId: "orrery.relay-liveness-probe" }).then(
        (answer) => {
          if (session.ended) return;
          // Any answer at all is the remote still there; none in time is a connection that is gone.
          if (answer.answered) this.listen(session);
          else void this.end(session, new Ended("the remote daemon stopped answering", "dropped"));
        },
      );
    }, this.deps.idleMs ?? 15_000);
    session.idle.unref?.();
  }

  private frame(session: Session, text: string): void {
    if (session.ended) return;
    if (session.live) this.listen(session);
    const message = parseMessage(text);
    if (!message) return;
    if (message.kind === "response") {
      const waiting = typeof message.id === "number" ? session.waiting.get(message.id) : undefined;
      if (!waiting) return;
      session.waiting.delete(message.id as number);
      clearTimeout(waiting.timer);
      waiting.resolve(
        message.ok ? { answered: true, ok: true, result: message.result } : { answered: true, ok: false },
      );
      return;
    }
    if (message.kind !== "notification" || message.method !== COORDINATOR_RELAY_CALL) return;
    const parsed = parseNotification(message);
    if (parsed?.method === COORDINATOR_RELAY_CALL) {
      void this.handle(session, parsed.params);
      return;
    }
    // A call the app cannot read (another method, a malformed start): refused, never forwarded.
    const raw = message.params as { relay?: unknown; call?: unknown } | undefined;
    if (typeof raw?.relay === "string" && typeof raw.call === "string")
      this.answer(session, raw.relay, raw.call, {
        outcome: "error",
        error: { code: RELAY_REFUSED, message: "The app refuses this call: it is not one a relay carries." },
      });
  }

  private answer(
    session: Session,
    relay: string,
    call: string,
    answer: { outcome: "ok"; result: unknown } | { outcome: "error"; error: ProtocolError },
  ): void {
    if (session.ended) return;
    void this.request(session, COORDINATOR_RELAY_RESULT_METHOD, { relay, call, ...answer });
  }

  /** Why a call may not be forwarded now, or undefined. Asked before forwarding, and again after a prompt. */
  private refusal(session: Session, relay: string): ProtocolError | undefined {
    if (relay !== session.relay)
      return { code: RELAY_REFUSED, message: "The app refuses a call for another relay than this connection's." };
    if (!this.current(session))
      return this.deps.local()?.url === session.local.url
        ? { code: RELAY_REFUSED, message: "The app's relay for this remote is switched off or no longer focused." }
        : { code: RELAY_UNREACHABLE, message: "This computer's daemon is not running." };
    return undefined;
  }

  private async handle(session: Session, call: CoordinatorRelayCallParams): Promise<void> {
    if (call.method === COORDINATOR_RELAY_START) return this.start1(session, call.relay, call.call, call.params);
    const refused = this.refusal(session, call.relay);
    if (refused) return this.answer(session, call.relay, call.call, { outcome: "error", error: refused });
    // The allowlist, again here, whatever the remote's daemon sent.
    if (!relayCarries(call.method))
      return this.answer(session, call.relay, call.call, {
        outcome: "error",
        error: { code: RELAY_REFUSED, message: "The app relays only the coordinator's reads." },
      });
    const target = (call.params as { target?: unknown } | null | undefined)?.target;
    if (target !== undefined && !sameIdentity(target as never, session.localIdentity))
      return this.answer(session, call.relay, call.call, {
        outcome: "error",
        error: { code: RELAY_REFUSED, message: "The app refuses a call for another store than this computer's." },
      });
    try {
      const result = await session.local
        .withToken(session.credential!.token)
        .call(call.method, call.params, z.unknown());
      this.answer(session, call.relay, call.call, { outcome: "ok", result });
    } catch (error) {
      this.answer(session, call.relay, call.call, {
        outcome: "error",
        error:
          error instanceof DaemonClientError
            ? { code: error.error.code, message: error.error.message }
            : { code: RELAY_UNREACHABLE, message: "This computer's daemon did not answer." },
      });
    }
  }

  /** One start request: checked, shown to the person, and made only if they approve (file comment). */
  private async start1(
    session: Session,
    relay: string,
    call: string,
    request: CoordinatorRelayStartRequest,
  ): Promise<void> {
    // The app's own deadline, fixed now: the remote's, never later than the protocol's window from receipt.
    const deadline = relayStartDeadline(request.expiresAt, this.now());
    // What is shown and what is admitted: one copy, taken now, never the request object again.
    const command = structuredClone(request.command);
    const coordinator = structuredClone(request.coordinator);
    const decided = (answer: CoordinatorRelayStartAnswer) =>
      this.answer(session, relay, call, { outcome: "ok", result: answer });
    const refused = (code: string) => decided({ decision: "refused", code });
    const check = (): string | undefined => {
      const why = this.refusal(session, relay);
      if (why) return why.code === RELAY_UNREACHABLE ? "computer-daemon-stopped" : "relay-switched-off";
      if (coordinator.workspaceId.toLowerCase() !== session.remote.identity.workspaceId.toLowerCase())
        return "another-coordinator";
      if (!sameIdentity(request.target, session.localIdentity)) return "another-store";
      if (!session.attributes) return "attribution-unsupported";
      return undefined;
    };
    const first = check();
    if (first) return refused(first);
    if (deadline === undefined) return refused("unreadable-expiry");
    if (!(deadline > this.now())) return decided({ decision: "expired" });
    const shown: RelayStartShown = {
      remote: { name: session.remote.name, workspaceId: session.remote.identity.workspaceId },
      thread: coordinator.threadId,
      action: coordinator.actionId,
      workflowId: command.workflowId,
      workflowVersion: command.workflowVersion,
      revision: command.expectedWorkflowRevision,
      configGeneration: command.expectedConfigGeneration,
      inputs: JSON.stringify(command.vars, null, 2),
      ...(command.requestId !== undefined ? { requestId: command.requestId } : {}),
      ...(command.workItemId !== undefined ? { workItemId: command.workItemId } : {}),
      expiresAt: new Date(deadline).toISOString(),
    };
    // All of it can be shown, or the person is not asked and nothing is looked up or started.
    if (!relayStartReviewable(shown)) return refused("too-large-to-review");
    const key = relayStartKey(relay, coordinator.actionId);
    // The admission, as text, fixed now: what an approval's snapshot names, and exactly what is sent.
    const admission = JSON.stringify({ ...command, idempotencyKey: key, coordinator });
    const prompt: RelayStartPrompt = { ...shown, snapshot: relayStartSnapshot(shown, admission) };
    // The same action asked again: answered with what its key already admitted, never asked twice.
    try {
      const found = await session.local.client.call(
        ADMISSIONS_FIND_METHOD,
        { idempotencyKey: key },
        AdmissionsFindResultSchema,
      );
      if (found.state === "in-progress") return decided({ decision: "unknown" });
      if (found.state === "resolved") {
        const admission = RunsAdmitResultSchema.safeParse({
          ...(found.result as object),
          operationId: found.operationId,
        });
        return admission.success
          ? decided({ decision: "started", replayed: true, admission: admission.data })
          : decided({ decision: "unknown" });
      }
    } catch {
      return refused("computer-daemon-unreadable");
    }
    // No live window to ask in: refused now, never queued for a prompt nothing could close.
    if (!this.deps.canAsk()) return refused("no-window");
    if (session.queued >= RELAY_PROMPTS_MAX) return refused("too-many-waiting");
    session.queued += 1;
    // Waiting its turn is bounded by the same deadline: at it, the request is answered expired, and
    // its turn, when it comes, asks nothing.
    const ticket = { deadline, lapsed: false };
    const turn = session.queue.then(() => this.ask(session, prompt, ticket));
    session.queue = turn.then(
      () => undefined,
      () => undefined,
    );
    void turn.finally(() => {
      session.queued -= 1;
    });
    let lapse: ReturnType<typeof setTimeout> | undefined;
    const lapsed = new Promise<"expired">((resolve) => {
      lapse = setTimeout(
        () => {
          ticket.lapsed = true;
          resolve("expired");
        },
        Math.max(0, deadline - this.now()),
      );
      lapse.unref?.();
    });
    let review: RelayStartReview | "expired";
    try {
      review = await Promise.race([turn, lapsed]);
    } finally {
      clearTimeout(lapse);
    }
    if (review === "expired") return decided({ decision: "expired" });
    if (review.decision === "no-window") return refused("no-window");
    if (review.decision !== "approved") return decided({ decision: "denied" });
    // An approval counts only for the snapshot this prompt showed.
    if (review.snapshot !== prompt.snapshot) return refused("not-what-was-shown");
    // Every check again, after the person answered: nothing they approved may land elsewhere or late.
    const again = check();
    if (again) return refused(again);
    if (ticket.lapsed || !(deadline > this.now())) return decided({ decision: "expired" });
    // What is admitted is what was shown, and what the approval's snapshot names.
    if (JSON.stringify(command.vars, null, 2) !== prompt.inputs) return refused("too-large-to-review");
    if (relayStartSnapshot(shown, admission) !== review.snapshot) return refused("not-what-was-shown");
    try {
      const admitted = await session.local.client.call(RUNS_ADMIT_METHOD, JSON.parse(admission), RunsAdmitResultSchema);
      decided({ decision: "started", replayed: false, admission: admitted });
    } catch (error) {
      // Refused by the bundled daemon: its code. Sent and not answered: unknown, never a refusal.
      if (error instanceof DaemonClientError)
        this.answer(session, relay, call, {
          outcome: "error",
          error: { code: error.error.code, message: error.error.message },
        });
      else decided({ decision: "unknown" });
    }
  }

  /**
   * The prompt itself: the person's review, or `expired` when the app's deadline came first (before its
   * turn, or while it was open: the prompt is closed then). A thrown review is a denial.
   */
  private async ask(
    session: Session,
    prompt: RelayStartPrompt,
    ticket: { deadline: number; lapsed: boolean },
  ): Promise<RelayStartReview | "expired"> {
    const left = ticket.deadline - this.now();
    if (session.ended || !this.current(session) || ticket.lapsed || left <= 0) return "expired";
    // The window may have gone while this waited its turn.
    if (!this.deps.canAsk()) return { decision: "no-window" };
    const controller = new AbortController();
    session.prompts.add(controller);
    const timer = setTimeout(() => controller.abort(), left);
    timer.unref?.();
    try {
      const review = await this.deps.confirmStart(prompt, controller.signal);
      if (controller.signal.aborted || ticket.lapsed || !(ticket.deadline > this.now())) return "expired";
      return review;
    } catch {
      return controller.signal.aborted ? "expired" : { decision: "denied" };
    } finally {
      clearTimeout(timer);
      session.prompts.delete(controller);
    }
  }

  /**
   * End `session`: withdraw (when it was live and its connection is still there), close its connection
   * and every prompt, revoke its credential; tell of a drop; then retry when it failed or dropped.
   */
  private async end(session: Session, why: Ended): Promise<void> {
    if (session.ended) return;
    session.ended = true;
    const wasLive = session.live;
    session.live = false;
    if (session.idle) clearTimeout(session.idle);
    for (const prompt of session.prompts) prompt.abort();
    if (session.socket && wasLive && why.kind !== "dropped") {
      try {
        // Best effort: the connection's close ends the relay on the remote either way.
        session.socket.send(
          JSON.stringify({
            kind: "request",
            id: session.nextId++,
            method: COORDINATOR_RELAY_OFFER_METHOD,
            params: { withdraw: true },
          }),
        );
      } catch {
        // Already gone.
      }
    }
    for (const [, waiting] of session.waiting) {
      clearTimeout(waiting.timer);
      waiting.resolve({ answered: false, ok: false });
    }
    session.waiting.clear();
    if (this.session === session) this.session = undefined;
    const revoked = this.teardown(session);
    if (wasLive && why.kind === "dropped")
      this.deps.dropped(`The coordinator relay to ${session.remote.name} dropped: ${why.message}.`);
    if (!this.closed && why.kind !== "asked") {
      this.setStatus({ state: "failed", remote: session.remote.name, problem: why.message });
      this.scheduleRetry();
    } else if (!this.session && this.status.state !== "off") this.setStatus({ state: "off" });
    await revoked;
  }

  /** Close the session's connection and revoke its credential, once each; nothing else. */
  private async teardown(session: Session): Promise<void> {
    const socket = session.socket;
    session.socket = undefined;
    try {
      socket?.close();
    } catch {
      // Already closed.
    }
    const credential = session.credential;
    session.credential = undefined;
    if (credential)
      await session.local.client
        .call(COORDINATOR_RELAY_CREDENTIAL_METHOD, { revoke: credential.id }, CoordinatorRelayCredentialResultSchema)
        .then(
          () => undefined,
          () => undefined,
        );
  }
}

function describe(error: unknown): string {
  if (error instanceof DaemonClientError) return `it answered ${error.error.code}`;
  return "it could not be reached";
}
