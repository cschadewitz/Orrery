/**
 * The agent sessions a person can steer while their step runs (#1144, #1181).
 *
 * A step's session is registered here for as long as the step holds it, when the session
 * offers live controls (`AgentSession.liveControls`: the Claude Agent SDK and Codex app-server routes). A
 * daemon method finds it by run and step, reads its diagnostics, and applies a control; each
 * control that took effect is written to the run's log as `agent.session.controlled`, with the
 * verified actor and ORCA's own line for what changed.
 *
 * Only the process driving the run holds its sessions: a run driven elsewhere, parked or
 * finished has none here, and a control for it is refused.
 *
 * **Bound to the step's hold** (#1181, Cal on PR 1639). A pooled session passes from step to
 * step, so a control is bound to the hold it was asked for, through its mutation: letting go of
 * a session waits for the controls in flight on that hold, and only then can the session reach
 * the next step. A control asked after the hold began to end is refused. Diagnostics do not hold
 * the session up; an answer that arrives after its hold ended is dropped (`session: null`).
 */
import type { AgentSession, LiveSessionControl, LiveSessionControlKind, LiveSessionDiagnostics } from "@orca/agents";
import { OrcaError, publicActor, type MutationActor, type OrcaEventInput } from "@orca/core";

export interface LiveSessionEntry {
  runId: string;
  stepRunId: string;
  session: AgentSession;
  /** Writes one event to the run's log, as the run's own driver. */
  emit: (event: Omit<OrcaEventInput, "runId">) => Promise<unknown>;
}

export interface LiveSessionView {
  stepRunId: string;
  sessionId: string;
  agentId: string;
  kinds: LiveSessionControlKind[];
  diagnostics: LiveSessionDiagnostics;
}

/** One step's hold on a session: ended once, and the controls running under it. */
interface Hold {
  entry: LiveSessionEntry;
  ended: boolean;
  running: Set<Promise<unknown>>;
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
    if (!entry.session.liveControls) return async () => undefined;
    const key = keyOf(entry.runId, entry.stepRunId);
    const hold: Hold = { entry, ended: false, running: new Set() };
    this.entries.set(key, hold);
    return async () => {
      hold.ended = true;
      if (this.entries.get(key) === hold) this.entries.delete(key);
      while (hold.running.size) await Promise.allSettled([...hold.running]);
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
  ): Promise<{ record: string }> {
    const hold = this.current(runId, stepRunId);
    const entry = hold?.entry;
    const controls = entry?.session.liveControls;
    if (!hold || !entry || !controls || entry.session.id !== sessionId)
      throw new OrcaError(
        "RUN_STATE",
        `step ${stepRunId} of run ${runId} has no live session ${sessionId} that this daemon can control`,
        { runId, stepRunId, sessionId },
      );
    if (!controls.kinds.includes(control.kind))
      throw new OrcaError("NOT_SUPPORTED", `the session of step ${stepRunId} does not take ${control.kind}`, {
        runId,
        stepRunId,
        kind: control.kind,
      });
    // Registered before anything is awaited: letting go of the session waits for it.
    const work = this.run(entry, controls, control, stepRunId, sessionId, actor);
    hold.running.add(work);
    try {
      return await work;
    } finally {
      hold.running.delete(work);
    }
  }

  private async run(
    entry: LiveSessionEntry,
    controls: NonNullable<AgentSession["liveControls"]>,
    control: LiveSessionControl,
    stepRunId: string,
    sessionId: string,
    actor: MutationActor | undefined,
  ): Promise<{ record: string }> {
    const { record } = await controls.apply(control);
    await entry.emit({
      type: "agent.session.controlled",
      payload: {
        stepRunId,
        sessionId,
        control: control.kind,
        record: record.slice(0, 400),
        ...(actor ? { actor: publicActor(actor) } : {}),
      },
    });
    return { record };
  }
}

function keyOf(runId: string, stepRunId: string): string {
  return `${runId}/${stepRunId}`;
}
