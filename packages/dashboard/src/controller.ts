/**
 * The dashboard's state (#2009): signed out, or signed in with the session packet and the last
 * overview, and how current that overview is.
 *
 * - **Live**: the overview is read again every `POLL_MS` with `since`, so an `unchanged` answer
 *   costs the daemon nothing and a status change shows within two seconds. (The event stream of
 *   #2007 replaces the timer when it lands; `poll` is the one place that changes.)
 * - **Reconnecting / disconnected**: the daemon stopped answering. What was shown stays, marked
 *   with when it was last heard, and is never replaced by zeros. After `DISCONNECT_AFTER_MS` the
 *   page says disconnected and keeps asking, less often.
 * - **Busy**: a part answered `unavailable: busy` keeps the value it had, marked as not current.
 * - **Ended**: a `401` ends the session. After a time without answers that means the daemon
 *   restarted (sessions live in its memory), and the page says so.
 *
 * A packet the reader refuses, or one produced for another daemon boot or principal, is never
 * shown: the overview is dropped and the reason (a fixed word) is.
 *
 * Nothing is stored outside this module's memory: no storage, no cookie the page can read. Sign
 * out drops it all, so going back in the history shows the sign-in screen and no data.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { DashboardSectionName } from "@orrery/protocol";
import type { DashboardClient, WhoAmI } from "./client.js";
import { OVERVIEW_METHOD, SECTIONS, SESSION_METHOD } from "./contract.js";
import { readPacket, sameIdentity, type OverviewData, type SessionPacket } from "./read-packet.js";

export const POLL_MS = 1_500;
export const DISCONNECT_AFTER_MS = 30_000;
const MAX_BACKOFF_MS = 10_000;

export type Link = "live" | "reconnecting" | "disconnected";
/** Why the sign-in screen is showing, when it is not the first visit. */
export type Notice = "signed-out" | "ended" | "restarted";
export type SignInError = "refused" | "offline" | "rate-limited";
/**
 * Why no overview is shown, in fixed words only: the reader's reason (`invalid`, `schema-major`,
 * …), the daemon's refusal code, or `identity` for a packet produced for another sign-in.
 */
export type Problem = string;

export interface ShownOverview {
  readonly asOf: string;
  readonly revision: string;
  readonly data: OverviewData;
  /** Parts kept from an earlier packet because the daemon was busy, with when they were read. */
  readonly held: Partial<Record<DashboardSectionName, string | undefined>>;
}

export type DashboardState =
  | { readonly phase: "starting" }
  | {
      readonly phase: "signed-out";
      readonly notice?: Notice;
      readonly error?: SignInError;
      readonly busy: boolean;
    }
  | {
      readonly phase: "signed-in";
      readonly who: WhoAmI;
      readonly session: SessionPacket;
      readonly overview?: ShownOverview | undefined;
      readonly problem?: Problem | undefined;
      readonly link: Link;
      /** When the daemon last answered, by this page's clock. */
      readonly lastHeard: number;
    };

/** A newer packet over the one shown: a part the daemon was too busy to read keeps its value. */
export function mergeOverview(previous: ShownOverview | undefined, asOf: string, revision: string, data: OverviewData) {
  const held: ShownOverview["held"] = {};
  const merged = { ...data } as Record<DashboardSectionName, OverviewData[DashboardSectionName]>;
  for (const name of SECTIONS) {
    const next = data[name];
    const before = previous?.data[name];
    if (next.state === "unavailable" && next.reason === "busy" && before?.state === "ok") {
      merged[name] = before;
      held[name] = previous?.held[name] ?? previous?.asOf;
    }
  }
  return { asOf, revision, data: merged as unknown as OverviewData, held };
}

export interface Dashboard {
  readonly state: DashboardState;
  /** The latest sentence for the page's one polite live region, while signed in. */
  readonly announcement: string;
  readonly signIn: (credential: string) => Promise<void>;
  readonly signOut: () => Promise<void>;
}

export function useDashboard(client: DashboardClient): Dashboard {
  const [state, setState] = useState<DashboardState>({ phase: "starting" });
  const [announcement, setAnnouncement] = useState("");
  const current = useRef(state);
  current.current = state;
  /** Bumped at every sign-in and sign-out, so an answer to an older session is dropped. */
  const generation = useRef(0);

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
      setState({ phase: "signed-in", who, session: read.value, link: "live", lastHeard: Date.now() });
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

  const signOut = useCallback(async () => {
    generation.current++;
    setState({ phase: "signed-out", notice: "signed-out", busy: false });
    await client.signOut();
  }, [client]);

  // The live loop, while signed in.
  const signedIn = state.phase === "signed-in";
  useEffect(() => {
    if (!signedIn) return;
    const gen = generation.current;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let failingSince: number | undefined;
    let backoff = POLL_MS;
    const live = () => gen === generation.current;
    const update = (change: (s: Extract<DashboardState, { phase: "signed-in" }>) => DashboardState) =>
      setState((s) => (s.phase === "signed-in" && live() ? change(s) : s));
    const linkTo = (link: Link) => {
      const was = current.current.phase === "signed-in" ? current.current.link : undefined;
      if (was === link) return;
      update((s) => ({ ...s, link }));
      setAnnouncement(link === "live" ? "Connected." : link === "reconnecting" ? "Reconnecting." : "Disconnected.");
    };
    const heard = () => {
      failingSince = undefined;
      backoff = POLL_MS;
      linkTo("live");
      update((s) => ({ ...s, lastHeard: Date.now() }));
    };

    const poll = async () => {
      const s = current.current;
      if (s.phase !== "signed-in" || !live()) return;
      const since = s.overview?.revision;
      const answer = await client.call(OVERVIEW_METHOD, since ? { since } : {});
      if (!live()) return;
      if (!answer.ok) {
        if (answer.kind === "signed-out") return ended(failingSince !== undefined);
        if (answer.kind === "offline") {
          failingSince ??= Date.now();
          linkTo(Date.now() - failingSince >= DISCONNECT_AFTER_MS ? "disconnected" : "reconnecting");
          backoff = Math.min(backoff * 2, MAX_BACKOFF_MS);
        } else if (answer.kind === "rate-limited") {
          heard();
          backoff = Math.max(answer.retryAfterMs ?? MAX_BACKOFF_MS, POLL_MS);
        } else {
          heard();
          update((x) => ({ ...x, overview: undefined, problem: answer.code }));
        }
        return;
      }
      heard();
      const read = readPacket(answer.value, "overview");
      if (!read.ok) return update((x) => ({ ...x, overview: undefined, problem: read.reason }));
      const packet = read.value;
      if (!sameIdentity(packet, s.session)) return update((x) => ({ ...x, overview: undefined, problem: "identity" }));
      update((x) => {
        const { problem: _, ...rest } = x;
        if (packet.data)
          return { ...rest, overview: mergeOverview(x.overview, packet.asOf, packet.revision, packet.data) };
        // Unchanged: every count and state still holds; only the time it is as of moves.
        return x.overview ? { ...rest, overview: { ...x.overview, asOf: packet.asOf } } : x;
      });
    };

    const loop = async () => {
      await poll();
      if (live()) timer = setTimeout(() => void loop(), backoff);
    };
    void loop();
    return () => clearTimeout(timer);
  }, [signedIn, client, ended]);

  return { state, announcement, signIn, signOut };
}
