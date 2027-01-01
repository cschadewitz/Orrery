/**
 * The dashboard's state (#2009): signed out, or signed in with the session packet and the last
 * packet of each read the page is showing, and how current they are.
 *
 * - **What is read.** The screen on show names its reads (`ReadSpec`: the overview, a page of
 *   runs, one run, its files where the session says the daemon lists them (#2547), a page of
 *   attention, the agents, and on a hub the fleet). A row read may name
 *   one of the hub's members (`daemon`, #2013); its answer must say it is that member's, and a
 *   read of this daemon's own must not carry a member. Each is read with `since` (the fleet has
 *   none), so an `unchanged` answer costs the daemon nothing. The overview is read once beside any other screen, for the
 *   daemon's name in the banner. A read the page stops showing is dropped.
 * - **When.** The event stream (#2007, `events.ts`) says what changed, and the reads it names are
 *   read again at once. An invalidation is a hint, not a guarantee (nothing is replayed, and the
 *   clock changes things no event announces), so every read shown is also read again on a timer:
 *   every `REFRESH_MS` while the stream is open, every `POLL_MS` while it is not (it dropped, the
 *   daemon does not offer it, or fixture playback has none), which keeps a status change within
 *   two seconds either way. Every read goes through the same guarded route, is checked by the
 *   packet reader, and must be for this sign-in (`sameIdentity`) before it is shown. A run's files
 *   are read on the slower timer alone: no event names them, and the daemon looks at each file.
 * - **Reconnecting / disconnected**: the daemon stopped answering. What was shown stays, marked
 *   with when it was last heard, and is never replaced by zeros. After `DISCONNECT_AFTER_MS` the
 *   page says disconnected and keeps asking, less often.
 * - **Busy**: a part answered `unavailable: busy` keeps the value it had, marked as not current.
 * - **Ended**: a `401` ends the session. After a time without answers that means the daemon
 *   restarted (sessions live in its memory), and the page says so.
 * - **The session changed.** A `session` invalidation rereads the session packet before anything
 *   else, and so does the stream opening again (an invalidation may have been missed while it was
 *   down). The grants may have narrowed for the same principal, which `sameIdentity` cannot see,
 *   so after a `session` invalidation, or a reopen that finds the session's data changed, every
 *   packet held is dropped (on an invalidation, at once) and every read shown is read again
 *   without `since`. Until its fresh answer, a screen shows that it is reading, never a packet
 *   read under the grants before.
 * - **Only what is on show is held.** A read the screen no longer names is dropped, and an answer
 *   that arrives for one is not kept, so going back to an earlier screen reads it again.
 *
 * A packet the reader refuses, or one produced for another daemon boot or principal, is never
 * shown: that read's packet is dropped and the reason (a fixed word) is shown instead.
 *
 * Nothing is stored outside this module's memory: no storage, no cookie the page can read. Sign
 * out drops it all, so going back in the history shows the sign-in screen and no data.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { DashboardInvalidatedParams, DashboardMethod } from "@orrery/protocol";
import type { RunStatus } from "@orrery/design";
import type { DashboardClient, WhoAmI } from "./client.js";
import {
  AGENTS_METHOD,
  ATTENTION_METHOD,
  FILES_METHOD,
  FLEET_METHOD,
  OVERVIEW_METHOD,
  RUN_METHOD,
  RUNS_METHOD,
  SESSION_METHOD,
  type ReadKind,
} from "./contract.js";
import {
  readPacket,
  sameIdentity,
  type FleetData,
  type OverviewData,
  type RelayedMember,
  type RowData,
  type SessionPacket,
} from "./read-packet.js";

export const POLL_MS = 1_500;
/** How often a shown read is read again while the event stream is open: the stream is a hint. */
export const REFRESH_MS = 10_000;
export const DISCONNECT_AFTER_MS = 30_000;
const MAX_BACKOFF_MS = 10_000;

export type Link = "live" | "reconnecting" | "disconnected";
/** Why the sign-in screen is showing, when it is not the first visit. */
export type Notice = "signing-out" | "signed-out" | "sign-out-unconfirmed" | "ended" | "restarted";
/** `ask-ended`: the owner denied the request, or it expired or was voided (#2018). */
export type SignInError = "refused" | "offline" | "rate-limited" | "ask-ended";
/** A request waiting for the owner's approval (#2018): the code the page shows, and its end. */
export interface Asking {
  readonly code: string;
  readonly expiresAt: string;
}
/**
 * Why a read shows nothing, in fixed words only: the reader's reason (`invalid`, `schema-major`,
 * …), the daemon's refusal code (`RUN_NOT_FOUND`, …), `identity` for a packet produced for
 * another sign-in, or `member` for one about another daemon than the read named.
 */
export type Problem = string;

/**
 * One read the page shows. A page of a list names its cursor; the first page has none. A row read
 * with `daemon` is of that member of the hub (#2013); without, of the daemon the page is on.
 */
export type ReadSpec =
  | { readonly kind: "overview" }
  | { readonly kind: "fleet" }
  | {
      readonly kind: "runs";
      readonly status?: readonly RunStatus[] | undefined;
      readonly cursor?: string | undefined;
      readonly daemon?: string | undefined;
    }
  | { readonly kind: "run"; readonly runId: string; readonly daemon?: string | undefined }
  | { readonly kind: "files"; readonly runId: string; readonly daemon?: string | undefined }
  | { readonly kind: "attention"; readonly cursor?: string | undefined; readonly daemon?: string | undefined }
  | { readonly kind: "agents"; readonly daemon?: string | undefined };

/** The member a read names, if any. */
const daemonOf = (spec: ReadSpec): string | undefined => ("daemon" in spec ? spec.daemon : undefined);

/** The key a read is held under: equal keys are the same read. Never shown, never put in a URL. */
export function readKey(spec: ReadSpec): string {
  const on = daemonOf(spec) ?? null;
  switch (spec.kind) {
    case "runs":
      return JSON.stringify(["runs", spec.status ?? null, spec.cursor ?? null, on]);
    case "run":
    case "files":
      return JSON.stringify([spec.kind, spec.runId, on]);
    case "attention":
      return JSON.stringify(["attention", spec.cursor ?? null, on]);
    case "agents":
      return JSON.stringify(["agents", on]);
    default:
      return JSON.stringify([spec.kind]);
  }
}
export const OVERVIEW_READ: Extract<ReadSpec, { kind: "overview" }> = { kind: "overview" };
const OVERVIEW_KEY = readKey(OVERVIEW_READ);

type DataOf<K extends ReadSpec["kind"]> = K extends "overview"
  ? OverviewData
  : K extends "fleet"
    ? FleetData
    : K extends keyof RowData
      ? RowData[K]
      : never;

/** The packet shown for one read. */
export interface Shown<D> {
  readonly asOf: string;
  readonly revision: string;
  readonly data: D;
  /** Parts kept from an earlier packet because the daemon was busy, with when they were read. */
  readonly held: Partial<Record<string, string | undefined>>;
  /** The hub's member that answered a relayed read, and how. */
  readonly member?: RelayedMember | undefined;
}
export type ShownOverview = Shown<OverviewData>;

/** What the page holds for one read: its packet, or why there is none. */
export interface ReadState<D = unknown> {
  readonly shown?: Shown<D> | undefined;
  readonly problem?: Problem | undefined;
}

export type DashboardState =
  | { readonly phase: "starting" }
  | {
      readonly phase: "signed-out";
      readonly notice?: Notice;
      readonly error?: SignInError;
      readonly busy: boolean;
      /** Waiting for the owner to approve this browser (#2018). */
      readonly asking?: Asking;
    }
  | {
      readonly phase: "signed-in";
      readonly who: WhoAmI;
      readonly session: SessionPacket;
      /** By `readKey`. */
      readonly reads: Readonly<Record<string, ReadState>>;
      readonly link: Link;
      /** When the daemon last answered, by this page's clock. */
      readonly lastHeard: number;
    };
export type SignedIn = Extract<DashboardState, { phase: "signed-in" }>;

/** The state of `spec` in a signed-in page. */
export function readOf<K extends ReadSpec["kind"]>(
  state: SignedIn,
  spec: Extract<ReadSpec, { kind: K }>,
): ReadState<DataOf<K>> {
  return (state.reads[readKey(spec)] ?? {}) as ReadState<DataOf<K>>;
}

const isPart = (value: unknown): value is { state: string; reason?: string } =>
  typeof value === "object" && value !== null && "state" in value;

/**
 * A newer packet over the one shown: a part the daemon was too busy to read keeps the value it
 * had, with when that was read. A part is any member of the data that has a `state`.
 */
export function mergeParts<D extends object>(previous: Shown<D> | undefined, asOf: string, revision: string, data: D) {
  const held: Shown<D>["held"] = {};
  const merged = { ...data } as Record<string, unknown>;
  for (const [name, next] of Object.entries(data)) {
    const before = (previous?.data as Record<string, unknown> | undefined)?.[name];
    if (
      isPart(next) &&
      next.state === "unavailable" &&
      next.reason === "busy" &&
      isPart(before) &&
      before.state === "ok"
    ) {
      merged[name] = before;
      held[name] = previous?.held[name] ?? previous?.asOf;
    }
  }
  return { asOf, revision, data: merged as D, held };
}
/** {@link mergeParts} for the overview. */
export const mergeOverview = (
  previous: ShownOverview | undefined,
  asOf: string,
  revision: string,
  data: OverviewData,
) => mergeParts(previous, asOf, revision, data);

/** The method and params of a read, `since` aside. */
function request(spec: ReadSpec): { method: DashboardMethod; kind: ReadKind; params: Record<string, unknown> } {
  const daemon = daemonOf(spec);
  const on = daemon === undefined ? {} : { daemon };
  switch (spec.kind) {
    case "overview":
      return { method: OVERVIEW_METHOD, kind: "overview", params: {} };
    case "fleet":
      return { method: FLEET_METHOD, kind: "fleet", params: {} };
    case "runs":
      return {
        method: RUNS_METHOD,
        kind: "runs",
        params: {
          ...(spec.status ? { status: [...spec.status] } : {}),
          ...(spec.cursor ? { cursor: spec.cursor } : {}),
          ...on,
        },
      };
    case "run":
      return { method: RUN_METHOD, kind: "run", params: { runId: spec.runId, ...on } };
    case "files":
      return { method: FILES_METHOD, kind: "files", params: { runId: spec.runId, ...on } };
    case "attention":
      return {
        method: ATTENTION_METHOD,
        kind: "attention",
        params: { ...(spec.cursor ? { cursor: spec.cursor } : {}), ...on },
      };
    case "agents":
      return { method: AGENTS_METHOD, kind: "agents", params: { ...on } };
  }
}

/**
 * Whether an invalidation names something `spec` shows. `seq` at or before what is shown names
 * nothing. A `fleet` invalidation names the fleet and the rows of the member it names; the hub's
 * own collections name nothing of a member's, which the timer reads again. Nothing names a run's
 * files.
 */
export function invalidates(params: DashboardInvalidatedParams, spec: ReadSpec, shownSeq?: number): boolean {
  if (spec.kind === "files") return false;
  if (params.collection === "fleet")
    return spec.kind === "fleet" || (params.daemon !== undefined && daemonOf(spec) === params.daemon);
  if (daemonOf(spec) !== undefined) return false;
  switch (params.collection) {
    case "overview":
      return spec.kind === "overview";
    case "agents":
      return spec.kind === "agents";
    case "runs":
    case "attention":
      if (spec.kind === params.collection) return true;
      if (spec.kind !== "run") return false;
      if (params.runId === undefined) return true;
      if (params.runId !== spec.runId) return false;
      return params.seq === undefined || shownSeq === undefined || params.seq > shownSeq;
    default:
      // `session` is handled before any read.
      return false;
  }
}

export interface Dashboard {
  readonly state: DashboardState;
  /** The latest sentence for the page's one polite live region, while signed in. */
  readonly announcement: string;
  readonly signIn: (credential: string) => Promise<void>;
  readonly signOut: () => Promise<void>;
  /** Ask the owner to approve this browser (#2018); absent where the client cannot. */
  readonly askOwner?: (() => Promise<void>) | undefined;
  /** Stop waiting for the owner. The daemon's request ends on its own. */
  readonly cancelAsk: () => void;
}

/** The dashboard's state, following `reads` (the screen on show's) while signed in. */
export function useDashboard(client: DashboardClient, reads: readonly ReadSpec[] = [OVERVIEW_READ]): Dashboard {
  const [state, setState] = useState<DashboardState>({ phase: "starting" });
  const [announcement, setAnnouncement] = useState("");
  const current = useRef(state);
  current.current = state;
  /** Bumped at every sign-in and sign-out, so an answer to an older session is dropped. */
  const generation = useRef(0);
  const wanted = useRef(reads);
  wanted.current = reads;
  /** Wakes the read loop: the reads changed, or an invalidation named one. */
  const wake = useRef<() => void>(() => undefined);
  /** Tells the read loop to forget the reads the screen stopped naming: none is held for later. */
  const forget = useRef<() => void>(() => undefined);
  const signature = reads.map(readKey).join("\n");

  const ended = useCallback((restarted: boolean) => {
    generation.current++;
    setState({ phase: "signed-out", notice: restarted ? "restarted" : "ended", busy: false });
  }, []);

  /** Read the session packet for `who` and show the signed-in page. */
  const open = useCallback(
    async (who: WhoAmI, gen: number): Promise<SignInError | "ended" | undefined> => {
      const answer = await client.call(SESSION_METHOD, {});
      if (gen !== generation.current) return undefined;
      if (!answer.ok) {
        if (answer.kind === "signed-out") return "ended";
        return answer.kind === "rate-limited" ? answer.kind : "offline";
      }
      const read = readPacket(answer.value, "session");
      if (!read.ok || read.value.context.principalId !== who.principal) return "offline";
      setState({ phase: "signed-in", who, session: read.value, reads: {}, link: "live", lastHeard: Date.now() });
      return undefined;
    },
    [client],
  );

  useEffect(() => {
    const gen = generation.current;
    void (async () => {
      const answer = await client.whoAmI();
      if (gen !== generation.current) return;
      if (answer.ok) {
        const failed = await open(answer.value, gen);
        if (failed === undefined) return;
        setState({ phase: "signed-out", busy: false, ...(failed === "ended" ? {} : { error: failed }) });
        return;
      }
      setState({
        phase: "signed-out",
        busy: false,
        ...(answer.kind === "offline" ? { error: "offline" as const } : {}),
      });
    })();
  }, [client, open]);

  const signIn = useCallback(
    async (credential: string) => {
      const gen = ++generation.current;
      setState({ phase: "signed-out", busy: true });
      const answer = await client.signIn(credential);
      if (gen !== generation.current) return;
      let error: SignInError | undefined;
      if (answer.ok) {
        const failed = await open(answer.value, gen);
        if (gen !== generation.current) return;
        if (failed === undefined) {
          setAnnouncement("Signed in.");
          return;
        }
        error = failed === "ended" ? "refused" : failed;
      } else error = answer.kind === "signed-out" ? "refused" : answer.kind;
      setState({ phase: "signed-out", busy: false, error });
    },
    [client, open],
  );

  /**
   * Ask the owner (#2018): show the code, then ask the daemon every `pollMs` whether the owner
   * approved, until it says so, the request ends, or another sign-in or a cancel supersedes it.
   * The approved answer is a sign-in's, read the same way.
   */
  const askOwner = useCallback(async () => {
    if (!client.askOwner || !client.awaitOwner) return;
    const gen = ++generation.current;
    setState({ phase: "signed-out", busy: true });
    const asked = await client.askOwner();
    if (gen !== generation.current) return;
    if (!asked.ok) {
      const error: SignInError = asked.kind === "rate-limited" || asked.kind === "offline" ? asked.kind : "refused";
      setState({ phase: "signed-out", busy: false, error });
      return;
    }
    const { code, expiresAt, pollMs } = asked.value;
    setState({ phase: "signed-out", busy: false, asking: { code, expiresAt } });
    const end = Date.parse(expiresAt);
    for (;;) {
      await new Promise((resolve) => setTimeout(resolve, pollMs));
      if (gen !== generation.current) return;
      const waited = await client.awaitOwner();
      if (gen !== generation.current) return;
      if (waited.ok && waited.value.state === "approved") {
        const failed = await open(waited.value.who, gen);
        if (gen !== generation.current) return;
        if (failed === undefined) {
          setAnnouncement("Signed in.");
          return;
        }
        setState({ phase: "signed-out", busy: false, error: failed === "ended" ? "ask-ended" : failed });
        return;
      }
      // Waiting, or the daemon did not answer this time: ask again until the request's end.
      const ended = !waited.ok && (waited.kind === "signed-out" || waited.kind === "refused");
      if (ended || Date.now() >= end) {
        setState({ phase: "signed-out", busy: false, error: "ask-ended" });
        return;
      }
    }
  }, [client, open]);

  const cancelAsk = useCallback(() => {
    generation.current++;
    setState({ phase: "signed-out", busy: false });
  }, []);

  // The protected view goes at once, but "You signed out" waits for the daemon to confirm it:
  // a refused or unanswered request leaves the session possibly live there, and the page says so.
  const signOut = useCallback(async () => {
    const mine = ++generation.current;
    setState({ phase: "signed-out", notice: "signing-out", busy: false });
    const answer = await client.signOut();
    if (generation.current !== mine) return;
    setState({ phase: "signed-out", notice: answer.ok ? "signed-out" : "sign-out-unconfirmed", busy: false });
  }, [client]);

  // The reads the screen names changed: drop the ones no longer shown, read the new ones now.
  useEffect(() => {
    const keep = new Set([OVERVIEW_KEY, ...wanted.current.map(readKey)]);
    setState((s) => {
      if (s.phase !== "signed-in" || Object.keys(s.reads).every((key) => keep.has(key))) return s;
      return { ...s, reads: Object.fromEntries(Object.entries(s.reads).filter(([key]) => keep.has(key))) };
    });
    forget.current();
    wake.current();
  }, [signature]);

  // The live loop, while signed in.
  const signedIn = state.phase === "signed-in";
  useEffect(() => {
    if (!signedIn) return;
    const gen = generation.current;
    const live = () => gen === generation.current;
    let failingSince: number | undefined;
    /** When each read is next due, by key; absent: now. */
    const due = new Map<string, number>();
    /** Reads an invalidation named, or everything (`"*"`), to read before the timer says so. */
    const dirty = new Set<string>();
    /**
     * The session packet to read again: `changed`, the stream said so (drop every packet held);
     * `check`, the stream opened again (drop them if the session's data differs).
     */
    let session: "none" | "check" | "changed" = "none";
    /**
     * The reads that have shown a packet since the session was last found changed. Only these are
     * read with `since`: the page's state may not have caught up with a drop yet.
     */
    const fresh = new Set<string>();
    /** Bumped when the grants change: an answer to a read asked before is dropped, not shown. */
    let grants = 0;
    /** Whether `key` is still on show: the overview, or a read the screen names. */
    const onShow = (key: string) => key === OVERVIEW_KEY || wanted.current.some((spec) => readKey(spec) === key);
    /** A read no longer on show is forgotten, so coming back to it reads it at once, in full. */
    const prune = () => {
      for (const key of fresh) if (!onShow(key)) fresh.delete(key);
      for (const key of due.keys()) if (!onShow(key)) due.delete(key);
    };
    forget.current = prune;
    /** While the stream is open the timer is a backstop; otherwise it is how changes are seen. */
    let streaming = false;
    let sleeping: { timer: ReturnType<typeof setTimeout>; done: () => void } | undefined;

    const update = (change: (s: SignedIn) => DashboardState) =>
      setState((s) => (s.phase === "signed-in" && live() ? change(s) : s));
    const linkTo = (link: Link) => {
      const was = current.current.phase === "signed-in" ? current.current.link : undefined;
      if (was === link) return;
      update((s) => ({ ...s, link }));
      setAnnouncement(link === "live" ? "Connected." : link === "reconnecting" ? "Reconnecting." : "Disconnected.");
    };
    const heard = () => {
      failingSince = undefined;
      linkTo("live");
      update((s) => ({ ...s, lastHeard: Date.now() }));
    };
    const setRead = (key: string, change: (r: ReadState) => ReadState) =>
      update((s) => ({ ...s, reads: { ...s.reads, [key]: change(s.reads[key] ?? {}) } }));
    const interval = () => (streaming ? REFRESH_MS : POLL_MS);
    /** Every read is due after `ms`: the daemon is away or asked for room. */
    const holdAll = (ms: number) => {
      for (const spec of wanted.current) due.set(readKey(spec), Date.now() + ms);
      due.set(OVERVIEW_KEY, Date.now() + ms);
    };
    let backoff = POLL_MS;

    /** Handle a refusal common to every read. `true`: the loop stops. */
    const refused = (answer: Exclude<Awaited<ReturnType<DashboardClient["call"]>>, { ok: true }>): boolean => {
      if (answer.kind === "signed-out") {
        ended(failingSince !== undefined);
        return true;
      }
      if (answer.kind === "offline") {
        failingSince ??= Date.now();
        linkTo(Date.now() - failingSince >= DISCONNECT_AFTER_MS ? "disconnected" : "reconnecting");
        backoff = Math.min(backoff * 2, MAX_BACKOFF_MS);
        holdAll(backoff);
      } else if (answer.kind === "rate-limited") {
        heard();
        holdAll(Math.max(answer.retryAfterMs ?? MAX_BACKOFF_MS, POLL_MS));
      }
      return false;
    };

    /**
     * Read the session packet again: the grants changed (`changed`), or the stream opened again
     * and they may have. A change drops every packet held, so each read is made again without
     * `since` and only its fresh answer is shown.
     */
    const rereadSession = async (why: "check" | "changed"): Promise<boolean> => {
      const answer = await client.call(SESSION_METHOD, {});
      if (!live()) return true;
      if (!answer.ok) return refused(answer);
      heard();
      const read = readPacket(answer.value, "session");
      const s = current.current;
      if (s.phase !== "signed-in") return true;
      if (!read.ok || !sameIdentity(read.value, s.session)) {
        ended(false);
        return true;
      }
      const changed = why === "changed" || JSON.stringify(read.value.data) !== JSON.stringify(s.session.data);
      if (changed) {
        grants++;
        fresh.clear();
        due.clear();
      }
      update((x) => ({ ...x, session: read.value, ...(changed ? { reads: {} } : {}) }));
      dirty.add("*");
      return false;
    };

    /** Read one spec, with `since` when a packet is shown. */
    const readOne = async (spec: ReadSpec): Promise<boolean> => {
      const key = readKey(spec);
      const s = current.current;
      if (s.phase !== "signed-in") return true;
      // `dashboard.fleet` takes no `since`: it is answered from what the hub holds, in full.
      const since = spec.kind !== "fleet" && fresh.has(key) ? s.reads[key]?.shown?.revision : undefined;
      const { method, kind, params } = request(spec);
      const asked = grants;
      const answer = await client.call(method, since ? { ...params, since } : params);
      if (!live()) return true;
      // Asked under the grants before a change: read it again under the new ones.
      if (asked !== grants) {
        dirty.add(key);
        return false;
      }
      due.set(key, Date.now() + (kind === "files" ? REFRESH_MS : interval()));
      // The screen moved on while this was read: hold nothing it no longer shows.
      if (!onShow(key)) {
        prune();
        if (answer.ok || answer.kind === "refused") {
          heard();
          return false;
        }
        return refused(answer);
      }
      if (!answer.ok) {
        if (answer.kind === "refused") {
          heard();
          setRead(key, () => ({ problem: answer.code }));
          return false;
        }
        return refused(answer);
      }
      heard();
      backoff = POLL_MS;
      const read = readPacket(answer.value, kind);
      if (!read.ok) {
        setRead(key, () => ({ problem: read.reason }));
        return false;
      }
      const packet = read.value;
      if (!sameIdentity(packet, s.session)) {
        setRead(key, () => ({ problem: "identity" }));
        return false;
      }
      // About the daemon the read named, and no other: the member asked for, or this daemon.
      const member = "member" in packet ? packet.member : undefined;
      if (member?.id !== daemonOf(spec)) {
        setRead(key, () => ({ problem: "member" }));
        return false;
      }
      // `unchanged` answers only a `since`, which only a fresh read sends; one that answers
      // anything else is not counted as fresh, so the next read asks for the whole packet.
      if (packet.data || since) fresh.add(key);
      const about = member ? { member } : {};
      setRead(key, (r) => {
        if (packet.data)
          return {
            shown: {
              ...mergeParts(r.shown as Shown<object> | undefined, packet.asOf, packet.revision, packet.data),
              ...about,
            },
          };
        // Unchanged: every count and state still holds; only the time it is as of moves.
        return r.shown ? { shown: { ...r.shown, asOf: packet.asOf, ...about } } : r;
      });
      return false;
    };

    const sleep = (ms: number) =>
      new Promise<void>((done) => {
        const timer = setTimeout(() => {
          sleeping = undefined;
          done();
        }, ms);
        sleeping = { timer, done };
      });
    wake.current = () => {
      if (!sleeping) return;
      clearTimeout(sleeping.timer);
      const { done } = sleeping;
      sleeping = undefined;
      done();
    };

    /**
     * The reads on show that this daemon is asked: one that reads no members is asked nothing about
     * one (#2013), and one that does not say it lists files is not asked for them (#2547).
     */
    const asked = () => {
      const s = current.current;
      const hub = s.phase === "signed-in" && s.session.data.role === "hub";
      const files = s.phase === "signed-in" && s.session.data.files === true;
      return wanted.current.filter(
        (spec) => (hub || (spec.kind !== "fleet" && daemonOf(spec) === undefined)) && (files || spec.kind !== "files"),
      );
    };

    const loop = async () => {
      while (live()) {
        if (session !== "none") {
          const why = session;
          session = "none";
          if (await rereadSession(why)) return;
        }
        prune();
        const specs = asked();
        // The overview beside another screen is read once, for the banner (again after a change).
        const overview = !fresh.has(OVERVIEW_KEY) || dirty.has(OVERVIEW_KEY);
        const all = specs.some((spec) => spec.kind === "overview") || !overview ? specs : [OVERVIEW_READ, ...specs];
        // A mark on a read this pass will not make is dropped: left, it would send the loop round
        // again at once, for ever, with nothing awaited, and the page would freeze.
        const keysNow = new Set(all.map(readKey));
        for (const key of dirty) if (key !== "*" && !keysNow.has(key)) dirty.delete(key);
        for (const spec of all) {
          const key = readKey(spec);
          const now = Date.now();
          if (!dirty.has("*") && !dirty.has(key) && (due.get(key) ?? 0) > now) continue;
          dirty.delete(key);
          if (await readOne(spec)) return;
          if (!live()) return;
        }
        dirty.delete("*");
        if (session !== "none" || dirty.size) continue;
        const keys = asked().map(readKey);
        const next = Math.min(...keys.map((key) => due.get(key) ?? 0));
        const wait = Math.max(0, next - Date.now());
        if (wait > 0 || keys.length === 0) await sleep(keys.length === 0 ? interval() : wait);
      }
    };

    const pollSoon = () => {
      const by = Date.now() + POLL_MS;
      for (const [key, at] of due) if (at > by) due.set(key, by);
      wake.current();
    };
    const markAll = () => {
      dirty.add("*");
      wake.current();
    };
    const stream = client.events?.({
      onReread: () => {
        streaming = true;
        // A `session` invalidation may have been missed while the stream was down.
        if (session === "none") session = "check";
        markAll();
      },
      onInvalidated: (params) => {
        if (params.collection === "session") {
          // The grants changed: what was read under them goes now, before the session is reread.
          session = "changed";
          grants++;
          fresh.clear();
          update((x) => (Object.keys(x.reads).length ? { ...x, reads: {} } : x));
        } else {
          const s = current.current;
          for (const spec of wanted.current) {
            const key = readKey(spec);
            const run =
              s.phase === "signed-in"
                ? (
                    s.reads[key]?.shown?.data as
                      { run?: { state: string; value?: { observedSeq?: number } } } | undefined
                  )?.run
                : undefined;
            if (invalidates(params, spec, run?.state === "ok" ? run.value?.observedSeq : undefined)) dirty.add(key);
          }
          if (invalidates(params, OVERVIEW_READ)) dirty.add(OVERVIEW_KEY);
          if (!dirty.size) return;
        }
        wake.current();
      },
      onDrop: () => {
        // Until it is open again, the timer is how a change is seen: no read waits past a poll.
        streaming = false;
        pollSoon();
      },
      onEnd: () => {
        streaming = false;
        // A 401 on the stream is found by the next read, which ends the session as any 401 does.
        markAll();
      },
    });

    void loop();
    return () => {
      stream?.stop();
      if (sleeping) clearTimeout(sleeping.timer);
      wake.current = () => undefined;
      forget.current = () => undefined;
    };
  }, [signedIn, client, ended]);

  return {
    state,
    announcement,
    signIn,
    signOut,
    ...(client.askOwner && client.awaitOwner ? { askOwner } : {}),
    cancelAsk,
  };
}
