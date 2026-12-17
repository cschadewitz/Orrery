/**
 * The agent sessions a person can steer while their step runs (#1144, #1181).
 *
 * A step's session is registered here for as long as the step holds it, when the session
 * offers live controls (`AgentSession.liveControls`: the Claude Agent SDK and Codex app-server routes). A
 * daemon method finds it by run and step, reads its diagnostics, and applies a control; each
 * control that took effect is written to the run's log as `agent.session.controlled`, with the
 * verified actor and Orrery's own line for what changed.
 *
 * Only the process driving the run holds its sessions: a run driven elsewhere, parked or
 * finished has none here, and a control for it is refused.
 *
 * **Step-scoped** (#1181, Cal on PR 1639). A pooled session passes from step to step, and a
 * live control is the step's own, never the run's:
 *
 * - A control is bound to the hold it was asked under, through its mutation. Letting go of a
 *   session waits for the controls in flight on that hold. A control whose step began to let go
 *   while it was being read changes nothing (`LiveControlScope`), and one asked after that is
 *   refused.
 * - The settings a control changed (model, effort, and on the Claude route the permission mode
 *   and MCP servers) are put back before the session reaches the
 *   next step (`LiveSessionControls.checkpoint`). Each one put back is recorded in the run's log
 *   as `agent.session.controlled` with no actor, so the log says the change ended with the step.
 * - Diagnostics do not hold the session up. An answer that arrives after its hold ended is
 *   dropped (`session: null`).
 *
 * **One live delivery path** (#1888; incubating `coordinator`). A step that carries the shared
 * steer-or-checkpoint module (`LiveDelivery`, #1854) takes a person's words only through it: a
 * `steer` here becomes an `operator` source there, under the same bounds and audit as every other
 * live delivery, and never a second prompt. Its outcome is told as `delivery`: `steered` (or
 * `unknown` when the route could not confirm the turn took it), `next-prompt` when it waits for the
 * step's next checkpoint, and a refusal (`refused`) when it goes nowhere. A step whose session has
 * no live controls of its own (ACP) is held here too, for that one control, so its words reach its
 * next checkpoint; what is still held when the step lets go is dropped and the log says so, so
 * nothing carries into the next step.
 */
import type {
  AgentSession,
  LiveSessionControl,
  LiveSessionControlKind,
  LiveSessionDiagnostics,
  LiveSettingsCheckpoint,
} from "@orrery/agents";
import { OrreryError, publicActor, type MutationActor, type OrreryEventInput } from "@orrery/core";
import type { LiveDelivery, LiveOutcome } from "./peers/live-delivery.js";

export interface LiveSessionEntry {
  runId: string;
  stepRunId: string;
  session: AgentSession;
  /** Writes one event to the run's log, as the run's own driver. */
  emit: (event: Omit<OrreryEventInput, "runId">) => Promise<unknown>;
  /**
   * The step's live delivery (#1888), when it has one: every `steer` goes through it. A session
   * with no live controls of its own is held for `steer` alone while this is set.
   */
  live?: LiveDelivery | undefined;
}

export interface LiveSessionView {
  stepRunId: string;
  sessionId: string;
  agentId: string;
  kinds: LiveSessionControlKind[];
  diagnostics: LiveSessionDiagnostics;
}

/**
 * The route a control came by when it is not a client's own `runs.controlSession` (#1887):
 * recorded in the run's log beside the actor.
 */
export type LiveControlRoute = "operator" | "coordinator";

/** A steer the step's live delivery refused (#1888): nothing was sent and nothing is held. */
export interface LiveControlRefused {
  code: Extract<LiveOutcome, { outcome: "refused" }>["code"];
  /** The live delivery's own words. */
  reason: string;
}

/** What one control came to: Orrery's line, and for a steer where the words went. */
export interface LiveControlApplied {
  record: string;
  /** `steer` only: as the route answered; `unknown` when it did not say. */
  delivery?: "steered" | "next-prompt" | "unknown";
  /** `steer` through a live delivery only: it went nowhere, and why. No event was written. */
  refused?: LiveControlRefused;
}

/** The record for a steer through the live delivery: never the words. */
const DELIVERY_RECORD = {
  steered: "guidance sent into the running turn",
  unknown: "guidance sent, but the agent did not confirm the running turn took it",
  "next-prompt": "guidance held for the step's next prompt",
} as const;

/** The record for guidance a step let go of with no prompt to take it (#1888). */
export const GUIDANCE_DROPPED_RECORD =
  "guidance held for the step's next prompt was dropped unsent: the step let go of its session";
/** The record for guidance the step's next prompt took, its turn answered (#1888). */
export const GUIDANCE_SENT_RECORD = "guidance held for the step's next prompt went with that prompt";
/** The record for guidance whose prompt was interrupted after it may have reached the agent (#1888). */
export const GUIDANCE_UNCONFIRMED_RECORD =
  "guidance held for the step's next prompt was sent, but the turn was interrupted: whether the agent read it is unknown";

/** The controls a session with none of its own takes while the step has a live delivery. */
const DELIVERY_ONLY_KINDS: readonly LiveSessionControlKind[] = ["steer"];

/** One step's hold on a session: ended once, and the controls running under it. */
interface Hold {
  entry: LiveSessionEntry;
  ended: boolean;
  running: Set<Promise<unknown>>;
  /** The step-scoped settings as the step took the session. */
  checkpoint?: LiveSettingsCheckpoint;
}

export class LiveSessions {
  /** By `runId/stepRunId`; a step holds one session at a time. */
  private readonly entries = new Map<string, Hold>();

  /**
   * Register a step's session while it holds it. Returns the unregistration, which settles once
   * every control begun under this hold has finished: the session must not reach another step
   * before it does.
   */
  hold(entry: LiveSessionEntry): () => Promise<void> {
    const controls = entry.session.liveControls;
    if (!controls && !entry.live) return async () => undefined;
    const key = keyOf(entry.runId, entry.stepRunId);
    const checkpoint = controls?.checkpoint?.();
    const hold: Hold = {
      entry,
      ended: false,
      running: new Set(),
      ...(checkpoint ? { checkpoint } : {}),
    };
    this.entries.set(key, hold);
    return async () => {
      hold.ended = true;
      if (this.entries.get(key) === hold) this.entries.delete(key);
      while (hold.running.size) await Promise.allSettled([...hold.running]);
      // A person's words the live delivery still holds for a prompt this step will not send: they
      // are dropped, never carried into the next step, and the log says so, one event for each
      // with who approved it (`guidance: "dropped"`), so whoever sent them can be told (#1888).
      for (const dropped of entry.live?.takeQueued() ?? [])
        await entry
          .emit({
            type: "agent.session.controlled",
            payload: {
              stepRunId: entry.stepRunId,
              sessionId: entry.session.id,
              control: "steer",
              record: GUIDANCE_DROPPED_RECORD,
              guidance: "dropped",
              ...(dropped.actor ? { actor: dropped.actor } : {}),
              ...(dropped.route ? { route: dropped.route } : {}),
            },
          })
          .catch(() => undefined);
      // Whatever its controls' outcome: a refused control may have changed a setting all the
      // same, and the put-back compares the settings with the checkpoint.
      if (!hold.checkpoint) return;
      // A put-back may talk to the agent (the Claude Agent SDK route): it finishes first. One
      // that fails has stopped the session itself, which the next step finds.
      const restored = await Promise.resolve()
        .then(() => hold.checkpoint!.restore())
        .catch(() => [] as const);
      for (const put of restored)
        await entry
          .emit({
            type: "agent.session.controlled",
            payload: {
              stepRunId: entry.stepRunId,
              sessionId: entry.session.id,
              control: put.kind,
              record: put.record.slice(0, 400),
            },
          })
          .catch(() => undefined);
    };
  }

  /** The step's current hold, when it has one that has not begun to end. */
  private current(runId: string, stepRunId: string): Hold | undefined {
    const hold = this.entries.get(keyOf(runId, stepRunId));
    return hold && !hold.ended ? hold : undefined;
  }

  /** The live session of a step, with what it reports now; undefined when it has none here. */
  async view(runId: string, stepRunId: string): Promise<LiveSessionView | undefined> {
    const hold = this.current(runId, stepRunId);
    if (!hold) return undefined;
    const controls = hold.entry.session.liveControls;
    const diagnostics = controls ? await controls.diagnostics() : deliveryOnlyDiagnostics(hold.entry.session);
    // The session may have passed to another step meanwhile: its answer is not this step's.
    if (hold.ended) return undefined;
    return {
      stepRunId,
      sessionId: hold.entry.session.id,
      agentId: hold.entry.session.agentId,
      kinds: [...kindsOf(hold.entry)],
      diagnostics,
    };
  }

  /**
   * Apply `control` to the step's session `sessionId`, and record it in the run's log. Refused
   * when the step holds no such session here, or the session does not take that control.
   */
  async control(
    runId: string,
    stepRunId: string,
    sessionId: string,
    control: LiveSessionControl,
    actor: MutationActor | undefined,
    route?: LiveControlRoute,
  ): Promise<LiveControlApplied> {
    const hold = this.current(runId, stepRunId);
    const entry = hold?.entry;
    if (!hold || !entry || entry.session.id !== sessionId)
      throw new OrreryError(
        "RUN_STATE",
        `step ${stepRunId} of run ${runId} has no live session ${sessionId} that this daemon can control`,
        { runId, stepRunId, sessionId },
      );
    if (!kindsOf(entry).includes(control.kind))
      throw new OrreryError("NOT_SUPPORTED", `the session of step ${stepRunId} does not take ${control.kind}`, {
        runId,
        stepRunId,
        kind: control.kind,
      });
    // Registered before anything is awaited: letting go of the session waits for it.
    const work = this.run(hold, control, stepRunId, sessionId, actor, route);
    hold.running.add(work);
    try {
      return await work;
    } finally {
      hold.running.delete(work);
    }
  }

  private async run(
    hold: Hold,
    control: LiveSessionControl,
    stepRunId: string,
    sessionId: string,
    actor: MutationActor | undefined,
    route: LiveControlRoute | undefined,
  ): Promise<LiveControlApplied> {
    const entry = hold.entry;
    let applied: { record: string; delivery?: LiveControlApplied["delivery"] };
    /** Held by the live delivery for the step's next prompt (#1888): its fate is logged later. */
    let heldHere = false;
    if (control.kind === "steer" && entry.live) {
      const outcome = await entry.live.deliver({
        kind: "operator",
        principalId: actor?.principalId ?? "unattributed",
        text: control.text,
        ...(actor ? { actor: publicActor(actor) } : {}),
        ...(route ? { route } : {}),
      });
      // Refused: nothing was sent and nothing is held, so nothing goes in the run's log.
      if (outcome.outcome === "refused")
        return {
          record: `guidance not delivered: ${outcome.reason}`.slice(0, 400),
          refused: { code: outcome.code, reason: outcome.reason },
        };
      const delivery =
        outcome.outcome === "queued-for-checkpoint" ? "next-prompt" : outcome.uncertain ? "unknown" : "steered";
      heldHere = outcome.outcome === "queued-for-checkpoint" && outcome.heldHere === true;
      applied = { record: DELIVERY_RECORD[delivery], delivery };
    } else {
      // `kindsOf` let only `steer` through for a session with no controls, and it has a live delivery.
      applied = await entry.session.liveControls!.apply(control, { held: () => !hold.ended });
    }
    const { record, delivery } = applied;
    // The route and the approver, never the words: a steer's text stays out of the run's log.
    await entry.emit({
      type: "agent.session.controlled",
      payload: {
        stepRunId,
        sessionId,
        control: control.kind,
        record: record.slice(0, 400),
        // Words held here for the next prompt: a later event of this actor says whether that prompt
        // took them (`sent`) or the step dropped them (`dropped`).
        ...(heldHere ? { guidance: "held" as const } : {}),
        ...(actor ? { actor: publicActor(actor) } : {}),
        ...(route ? { route } : {}),
      },
    });
    // A steer the route did not account for is `unknown`, never `steered`.
    return control.kind === "steer" ? { record, delivery: delivery ?? "unknown" } : { record };
  }
}

/** The controls the step's session takes here: its own, and `steer` whenever it has a live delivery. */
function kindsOf(entry: LiveSessionEntry): readonly LiveSessionControlKind[] {
  const own = entry.session.liveControls?.kinds ?? [];
  if (!entry.live || own.includes("steer")) return own;
  return [...own, ...DELIVERY_ONLY_KINDS];
}

/** What a session with no live controls of its own reports (#1888): whether a turn runs, no more. */
function deliveryOnlyDiagnostics(session: AgentSession): LiveSessionDiagnostics {
  return {
    permissionModes: [],
    turnRunning: session.activeTurnId?.() !== undefined,
    models: [],
    commands: [],
    mcpServers: [],
    tasks: [],
    unavailable: ["commands", "context", "mcpServers", "models", "hooks"],
  };
}

function keyOf(runId: string, stepRunId: string): string {
  return `${runId}/${stepRunId}`;
}
