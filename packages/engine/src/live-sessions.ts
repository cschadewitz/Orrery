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
 */
import type {
  AgentSession,
  LiveSessionControl,
  LiveSessionControlKind,
  LiveSessionDiagnostics,
  LiveSettingsCheckpoint,
} from "@orrery/agents";
import { OrreryError, publicActor, type MutationActor, type OrreryEventInput } from "@orrery/core";

export interface LiveSessionEntry {
  runId: string;
  stepRunId: string;
  session: AgentSession;
  /** Writes one event to the run's log, as the run's own driver. */
  emit: (event: Omit<OrreryEventInput, "runId">) => Promise<unknown>;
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

/** What one control came to: Orrery's line, and for a steer where the words went. */
export interface LiveControlApplied {
  record: string;
  /** `steer` only: as the route answered; `unknown` when it did not say. */
  delivery?: "steered" | "next-prompt" | "unknown";
}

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
    if (!controls) return async () => undefined;
    const key = keyOf(entry.runId, entry.stepRunId);
    const checkpoint = controls.checkpoint?.();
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
    const controls = hold?.entry.session.liveControls;
    if (!hold || !controls) return undefined;
    const diagnostics = await controls.diagnostics();
    // The session may have passed to another step meanwhile: its answer is not this step's.
    if (hold.ended) return undefined;
    return {
      stepRunId,
      sessionId: hold.entry.session.id,
      agentId: hold.entry.session.agentId,
      kinds: [...controls.kinds],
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
    const controls = entry?.session.liveControls;
    if (!hold || !entry || !controls || entry.session.id !== sessionId)
      throw new OrreryError(
        "RUN_STATE",
        `step ${stepRunId} of run ${runId} has no live session ${sessionId} that this daemon can control`,
        { runId, stepRunId, sessionId },
      );
    if (!controls.kinds.includes(control.kind))
      throw new OrreryError("NOT_SUPPORTED", `the session of step ${stepRunId} does not take ${control.kind}`, {
        runId,
        stepRunId,
        kind: control.kind,
      });
    // Registered before anything is awaited: letting go of the session waits for it.
    const work = this.run(hold, controls, control, stepRunId, sessionId, actor, route);
    hold.running.add(work);
    try {
      return await work;
    } finally {
      hold.running.delete(work);
    }
  }

  private async run(
    hold: Hold,
    controls: NonNullable<AgentSession["liveControls"]>,
    control: LiveSessionControl,
    stepRunId: string,
    sessionId: string,
    actor: MutationActor | undefined,
    route: LiveControlRoute | undefined,
  ): Promise<LiveControlApplied> {
    const entry = hold.entry;
    const { record, delivery } = await controls.apply(control, { held: () => !hold.ended });
    // The route and the approver, never the words: a steer's text stays out of the run's log.
    await entry.emit({
      type: "agent.session.controlled",
      payload: {
        stepRunId,
        sessionId,
        control: control.kind,
        record: record.slice(0, 400),
        ...(actor ? { actor: publicActor(actor) } : {}),
        ...(route ? { route } : {}),
      },
    });
    // A steer the route did not account for is `unknown`, never `steered`.
    return control.kind === "steer" ? { record, delivery: delivery ?? "unknown" } : { record };
  }
}

function keyOf(runId: string, stepRunId: string): string {
  return `${runId}/${stepRunId}`;
}
