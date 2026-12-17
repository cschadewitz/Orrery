/**
 * How a `message_agent` that waited for the step's next prompt came out (#1888; incubating flag
 * `coordinator`, ADR 0014).
 *
 * A step whose route has no native steer (ACP) takes a person's words only at its next prompt, and
 * a step may end before it sends one. The engine says which, in the run's log, for each message
 * with the approver it carries (`agent.session.controlled` with `guidance`): `held` on the steer,
 * then `sent` (the next prompt took it) or `dropped` (the step let go of its session first). The
 * coordinator's journal marks the action `held` when it was answered `next-prompt`; at the start
 * of a later turn the service reads the run's log here and tells the agent how it came out, once
 * (`action.delivery`).
 *
 * Fail closed, no guessing. A message is `sent` only on its own `sent` record, which the engine
 * writes once the prompt that carried it was answered. Its `dropped` record (no prompt sent it) is
 * `dropped`. Everything ambiguous is `unconfirmed`, never sent and never dropped: its `unconfirmed`
 * record (the prompt was interrupted after it may have reached the agent), the step or run moving
 * on past it with no outcome record (a record that failed, or a daemon that stopped), a steer the
 * agent's route held itself (no `guidance` on its record), a run on a linked daemon, or a log too
 * long to read here. Anything else is still waiting and is told nothing yet.
 *
 * The outcome is not the telling: the service journals it (`action.delivery`) and records it told
 * (`action.notified`) only once the prompt that carried the notice was answered.
 */
import { isCoordinatorVia, type OrreryEvent, type RunActor } from "@orrery/core";
import { WATCH_REPLAY_PAGE, type CoordinatorWatchSource } from "./watches.js";

export type HeldMessageOutcome = "sent" | "dropped" | "unconfirmed";

export interface HeldMessageResolution {
  outcome: HeldMessageOutcome;
  /** The run-log event it was read from; absent for `unconfirmed` with no record. */
  eventSeq?: number;
}

/** The most pages of a run's log one read takes; a longer log is `unconfirmed`, never guessed. */
export const HELD_MESSAGE_PAGES_MAX = 200;

/**
 * Events after which a step's held words can no longer reach a prompt of that visit: it ended, or a
 * new visit or attempt began. Not `step.waiting`, which a running step writes for a turn or a
 * person's answer while it still holds its session.
 */
const STEP_MOVED_ON: ReadonlySet<string> = new Set([
  "step.started",
  "step.completed",
  "step.failed",
  "step.cancelled",
  "step.skipped",
]);
const RUN_MOVED_ON: ReadonlySet<string> = new Set(["run.completed", "run.failed", "run.cancelled", "run.paused"]);

interface ControlPayload {
  stepRunId?: unknown;
  control?: unknown;
  guidance?: unknown;
  actor?: RunActor;
}

function ofAction(event: OrreryEvent, stepRunId: string, actionId: string): ControlPayload | undefined {
  if (event.type !== "agent.session.controlled") return undefined;
  const payload = event.payload as ControlPayload;
  if (payload.stepRunId !== stepRunId || payload.control !== "steer") return undefined;
  const via = payload.actor?.via;
  return isCoordinatorVia(via) && via.action === actionId ? payload : undefined;
}

/**
 * How the message of action `actionId` to step `stepRunId` came out, from the run's log in order;
 * undefined while it still waits (or its steer is not in the log yet).
 */
export function resolveHeldMessage(
  events: readonly OrreryEvent[],
  stepRunId: string,
  actionId: string,
): HeldMessageResolution | undefined {
  let heldAt: number | undefined;
  for (const event of events) {
    const mine = ofAction(event, stepRunId, actionId);
    if (heldAt === undefined) {
      if (!mine) continue;
      // The route held the words itself: nothing in the log will say how they came out.
      if (mine.guidance !== "held") return { outcome: "unconfirmed", eventSeq: event.seq };
      heldAt = event.seq;
      continue;
    }
    if (mine?.guidance === "sent") return { outcome: "sent", eventSeq: event.seq };
    if (mine?.guidance === "dropped") return { outcome: "dropped", eventSeq: event.seq };
    if (mine?.guidance === "unconfirmed") return { outcome: "unconfirmed", eventSeq: event.seq };
    // Moved on with no outcome record: ambiguous, so unconfirmed.
    if (RUN_MOVED_ON.has(event.type)) return { outcome: "unconfirmed", eventSeq: event.seq };
    if (STEP_MOVED_ON.has(event.type) && (event.payload as { stepRunId?: unknown }).stepRunId === stepRunId)
      return { outcome: "unconfirmed", eventSeq: event.seq };
  }
  return undefined;
}

/** Reads `runId`'s log in pages and resolves the message; `unconfirmed` past `HELD_MESSAGE_PAGES_MAX`. */
export async function readHeldMessage(
  source: Pick<CoordinatorWatchSource, "eventsRange">,
  runId: string,
  stepRunId: string,
  actionId: string,
): Promise<HeldMessageResolution | undefined> {
  const events: OrreryEvent[] = [];
  let after: number | undefined;
  for (let page = 0; page < HELD_MESSAGE_PAGES_MAX; page++) {
    const read = await source.eventsRange(runId, {
      ...(after !== undefined ? { after } : {}),
      limit: WATCH_REPLAY_PAGE,
    });
    events.push(...read);
    if (read.length < WATCH_REPLAY_PAGE) return resolveHeldMessage(events, stepRunId, actionId);
    after = read[read.length - 1]!.seq;
  }
  return { outcome: "unconfirmed" };
}

/** Whether a `message_agent` answer says the words wait for the step's next prompt. */
export function heldForNextPrompt(tool: string, result: unknown): boolean {
  if (tool !== "message_agent" || !result || typeof result !== "object") return false;
  const delivery = (result as { delivery?: unknown }).delivery;
  return !!delivery && typeof delivery === "object" && (delivery as { outcome?: unknown }).outcome === "next-prompt";
}
