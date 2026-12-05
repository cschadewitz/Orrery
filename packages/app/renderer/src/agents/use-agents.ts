/**
 * The Agents surface's data: one `agents.list` for the page, then `agent.changed` for
 * everything after it.
 *
 * The rule is the one every list in this app keeps — updates without refetching. A screen
 * that re-read `agents.list` whenever a handshake moved would ask the daemon for every
 * agent *and* every claim in the store on each frame, and would still flicker. So the list
 * is read once and each later change is folded into the agent it is about
 * (`agent-groups.ts`).
 *
 * Here that costs nothing extra, because `agent.changed` carries the whole `AgentView`:
 * there is no equivalent of the `runs.get` that `use-runs.ts` has to make for a run it has
 * never seen. One subscription, one method, no second path and no polling.
 *
 * Health is in the daemon's memory and not in any log (#222), so a reconnect replays
 * nothing: the notification has no cursor and asking for one would be asking for a lie. The
 * subscription generation triggers a fresh snapshot after reattachment; `reload` also reads it.
 *
 * `claims` is the other half of the same result and is *not* updated by `agent.changed` —
 * a claim moves when a run takes or releases one, which is not a change in agent health.
 * It is as fresh as the last read says it is, and the surface says which read that was.
 *
 * **Nothing pushes when a claim is released (#176), so the list is re-read once.** A release
 * is `ClaimStore.release` — a file under `<store>/claims/` being deleted — and it appends no
 * event to any run's log, so `notificationsFor` has nothing to fold and no notification
 * exists to listen for. `planChangeKindsFor` is about journal entries and a release writes
 * none either. So `releaseClaim` below does the one thing that can be done honestly: it
 * calls, and on success re-reads `claims.list` and replaces the claims with what came back.
 * That is one read per release and not a poll.
 *
 * **Test connection (#1361) is `agents.ping`, one call per agent.** The daemon spawns the agent,
 * completes the handshake, closes it and pushes `agent.changed`, so the card moves through the
 * same fold as any other change. The answer carries the same `AgentView`, and it is folded too:
 * a push that arrived first is the same view again, and one that never arrives (a subscription
 * between reconnects) cannot leave the card behind the answer the person is looking at.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { AgentView, AgentsPingResult, ClaimView, ProtocolError, ViewError } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { applyAgentChanged, releasedSentence } from "./agent-groups.js";

export type AgentsState =
  | { phase: "loading" }
  | { phase: "error"; error: ProtocolError }
  | {
      phase: "ready";
      agents: readonly AgentView[];
      /** What is claimed right now, as of the read; pushes do not move it. */
      claims: readonly ClaimView[];
      /** When the daemon answered the read the claims came from. */
      asOf: string;
    };

/** What the last release said, against the work item it was about. */
export interface ReleaseReport {
  workItemId: string;
  message: string;
  failed: boolean;
}

/**
 * What the last Test connection on one agent said. `ok` and `failed` are the handshake's own
 * answer; `not-started` is the daemon declining to start an agent that uses secret references,
 * because a ping cannot deliver them (#336), and is not a failure of the agent.
 */
export type TestReport =
  { outcome: "ok"; roundTripMs?: number } | { outcome: "failed"; error: ViewError } | { outcome: "not-started" };

/**
 * Whether a failed ping is the daemon refusing to start an agent with secret references
 * (`AgentModel.ping`). The daemon says so only in its message, under `CONFIG_INVALID`, and it
 * leaves the agent's health untouched, so this is how the card tells "not tested" from "down".
 */
export function secretRefusal(result: Pick<AgentsPingResult, "ok" | "error">): boolean {
  return !result.ok && result.error?.code === "CONFIG_INVALID" && /\bsecret references\b/.test(result.error.message);
}

export interface AgentsFeed {
  state: AgentsState;
  /** Re-read the list: the error state's retry, and what a person reaches for after a blip. */
  reload: () => void;
  /** Work item ids with a release in flight: one call per claim, never two. */
  releasing: ReadonlySet<string>;
  /**
   * What the last release said, shown on the row it was about — or, once a re-read has taken
   * that row away, under the claims section's heading.
   */
  release: ReleaseReport | undefined;
  /**
   * Take a work item back from the run that claimed it. Never `force`: forcing a release
   * out of a run that could still resume is a CLI act (`orrery claims release --force`), and
   * a keyless palette entry for it here would be a destructive command with no undo behind
   * one keystroke. A claim the daemon will refuse is disabled with the reason instead
   * (`releaseRefusal`).
   */
  releaseClaim: (workItemId: string) => void;
  /** Agent ids with a Test connection in flight: one call per agent, never two. */
  testing: ReadonlySet<string>;
  /** The last Test connection's answer, per agent, until the list is read again. */
  tests: ReadonlyMap<string, TestReport>;
  /** Test one agent's connection (`agents.ping`). A no-op where the bridge has no `ping`. */
  testAgent: (agentId: string) => void;
}

export function useAgents(): AgentsFeed {
  const stream = useNotifications();
  const generation = useSubscriptionGeneration();
  const pending = useRef(new Map<string, AgentView>());
  const announce = useAnnounce();
  const [attempt, setAttempt] = useState(0);
  const [state, setState] = useState<AgentsState>({ phase: "loading" });
  const [releasing, setReleasing] = useState<ReadonlySet<string>>(new Set());
  const [release, setRelease] = useState<ReleaseReport | undefined>(undefined);
  const [testing, setTesting] = useState<ReadonlySet<string>>(new Set());
  const [tests, setTests] = useState<ReadonlyMap<string, TestReport>>(new Map());
  const reload = useCallback(() => setAttempt((n) => n + 1), []);
  /* Which read the screen is on: bumped with every fresh `agents.list` (a reload or a new
     subscription generation, which may be another daemon) and on unmount. A ping is owned by
     the read it started under, and its answer is dropped once that read has been replaced. */
  const epoch = useRef(0);
  /* The newest ping per agent, by token, so an older ping that settles late cannot clear or
     overwrite a newer one's in-flight state or report. */
  const inFlight = useRef(new Map<string, number>());
  const nextToken = useRef(0);
  /* The claims as last read, for naming the one a release was about once it lands. */
  const held = useRef(state);
  held.current = state;

  useEffect(() => {
    let live = true;
    epoch.current += 1;
    pending.current.clear();
    inFlight.current.clear();
    setState({ phase: "loading" });
    setTests(new Map());
    setTesting(new Set());
    void window.orrery.agents.list().then((result) => {
      if (!live) return;
      setState(
        result.ok
          ? {
              phase: "ready",
              agents: [...pending.current.values()].reduce(applyAgentChanged, result.result.agents),
              claims: result.result.claims,
              asOf: result.result.asOf,
            }
          : { phase: "error", error: result.error },
      );
    });
    return () => {
      live = false;
      epoch.current += 1;
    };
  }, [attempt, generation]);

  useEffect(() => {
    /* No `runId` filter: `agent.changed` is about the process and carries no run, so a
       filtered listener would never be woken (#241). The daemon only sends it to
       store-wide subscriptions, which is the one the main process holds. */
    const off = stream.on("agent.changed", (params) => {
      pending.current.set(params.agent.id, params.agent);
      setState((prev) =>
        prev.phase === "ready" ? { ...prev, agents: applyAgentChanged(prev.agents, params.agent) } : prev,
      );
    });
    return off;
  }, [stream]);

  const releaseClaim = useCallback(
    (workItemId: string) => {
      if (releasing.has(workItemId)) return;
      setReleasing((current) => new Set([...current, workItemId]));
      void window.orrery.claims
        .release({ workItemId })
        .then(async (result) => {
          if (!result.ok) {
            const message = `${result.error.code}: ${result.error.message}`;
            setRelease({ workItemId, failed: true, message });
            announce(`Claim not released: ${result.error.message}`);
            return;
          }
          /* The daemon explains any child execution that remains protected after release.
             Missing or safely cancelled abandoned children are repaired for dispatch;
             live/parked children and recorded terminal outcomes keep their own state. */
          const note = result.result.note;
          const now = held.current;
          const claim = now.phase === "ready" ? now.claims.find((c) => c.workItemId === workItemId) : undefined;
          const message = note ?? releasedSentence(claim, workItemId);
          setRelease({ workItemId, failed: false, message });
          announce(message);
          // Nothing pushes for a release — see the file header. One read, on purpose.
          const claims = await window.orrery.claims.list();
          if (claims.ok) {
            setState((prev) =>
              prev.phase === "ready" ? { ...prev, claims: claims.result.claims, asOf: claims.result.asOf } : prev,
            );
          }
        })
        .finally(() =>
          setReleasing((current) => {
            const next = new Set(current);
            next.delete(workItemId);
            return next;
          }),
        );
    },
    [announce, releasing],
  );

  const testAgent = useCallback(
    (agentId: string) => {
      const ping = window.orrery.agents.ping;
      if (ping === undefined || inFlight.current.has(agentId)) return;
      const token = ++nextToken.current;
      const startedIn = epoch.current;
      inFlight.current.set(agentId, token);
      setTesting((current) => new Set([...current, agentId]));
      /* Still this agent's newest ping, on the read it started under. Anything else is a stale
         answer — another daemon's, or one a reload has already replaced — and says nothing
         about the card now on screen. */
      const current = (): boolean => epoch.current === startedIn && inFlight.current.get(agentId) === token;
      const report = (next: TestReport): void => setTests((was) => new Map(was).set(agentId, next));
      const failed = (error: ViewError): void => {
        report({ outcome: "failed", error });
        announce(`${agentId}: connection test failed. ${error.message}`);
      };
      void ping({ agentId })
        .then((answer) => {
          if (!current()) return;
          if (!answer.ok) return failed(answer.error);
          const result = answer.result;
          if (secretRefusal(result)) {
            report({ outcome: "not-started" });
            announce(`${agentId} was not tested: it uses secret references.`);
            return;
          }
          pending.current.set(result.agent.id, result.agent);
          setState((prev) =>
            prev.phase === "ready" ? { ...prev, agents: applyAgentChanged(prev.agents, result.agent) } : prev,
          );
          if (result.ok) {
            report({ outcome: "ok", ...(result.roundTripMs === undefined ? {} : { roundTripMs: result.roundTripMs }) });
            announce(`${agentId} connected.`);
          } else {
            failed(result.error ?? { code: "AGENT_FAILED", message: "The handshake did not complete." });
          }
        })
        /* The preload's `invoke` can reject before there is a `BridgeResult` — the main process
           went away mid-call. Its text is another process's stack, so the card says what it
           means instead. */
        .catch(() => {
          if (!current()) return;
          failed({ code: "APP_IPC", message: "The app could not get an answer from the daemon. Try again." });
        })
        .finally(() => {
          if (!current()) return;
          inFlight.current.delete(agentId);
          setTesting((was) => {
            const next = new Set(was);
            next.delete(agentId);
            return next;
          });
        });
    },
    [announce],
  );

  return { state, reload, releasing, release, releaseClaim, testing, tests, testAgent };
}
