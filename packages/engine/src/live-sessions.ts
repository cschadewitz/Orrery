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

export class LiveSessions {
  /** By `runId/stepRunId`; a step holds one session at a time. */
  private readonly entries = new Map<string, LiveSessionEntry>();

  /** Register a step's session while it holds it. Returns the unregistration. */
  hold(entry: LiveSessionEntry): () => void {
    if (!entry.session.liveControls) return () => undefined;
    const key = keyOf(entry.runId, entry.stepRunId);
    this.entries.set(key, entry);
    return () => {
      if (this.entries.get(key) === entry) this.entries.delete(key);
    };
  }

  /** The live session of a step, with what it reports now; undefined when it has none here. */
  async view(runId: string, stepRunId: string): Promise<LiveSessionView | undefined> {
    const entry = this.entries.get(keyOf(runId, stepRunId));
    const controls = entry?.session.liveControls;
    if (!entry || !controls) return undefined;
    return {
      stepRunId,
      sessionId: entry.session.id,
      agentId: entry.session.agentId,
      kinds: [...controls.kinds],
      diagnostics: await controls.diagnostics(),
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
    const entry = this.entries.get(keyOf(runId, stepRunId));
    const controls = entry?.session.liveControls;
    if (!entry || !controls || entry.session.id !== sessionId)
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
