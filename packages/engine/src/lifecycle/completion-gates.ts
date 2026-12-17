/**
 * Gates (#1941, experimental flag `hooks`; docs/hooks.md): the `step.completing` and
 * `memory.admitting` decision points, as an agent step's completion loop and project memory's
 * admission ask them. Kept apart from `gates.ts`, which asks the gates; this file builds each
 * event and turns a verdict into what the decision point does and records.
 *
 * `step.completing` (after deliverables are collected and pass Orrery's own checks, before the
 * step completes):
 * - `continue`: the step completes as it would have.
 * - `retry`: one more turn, using one of `completion.maxFollowUps`, never more: the loop's bound is
 *   the step's own. Its prompt is each retrying gate's reason in a labelled
 *   `<orrery-hook id="..." event="step.completing">` block, redacted by the run's redaction and
 *   defused so it cannot close its block. With no follow-up left the step fails `HOOK_BLOCKED`,
 *   naming the gate. The turn's record never holds that text: its preview is `[REDACTED]`.
 * - `fail` (or a failure that counts as one): the step fails `HOOK_BLOCKED`, not retried, naming
 *   the gate and, when it failed, the fixed failure code; a reason only for a gate that opted in,
 *   redacted and bounded (`retainedGateReason`), in `details.reason`, never in the message.
 *
 * `memory.admitting` (before a note the `auto` method would admit becomes active): `hold` keeps it
 * waiting for a person, recorded by the gate's id and fixed codes only. Nothing a gate answers can
 * make a note active: the gate is asked only once the owner's method has said yes, and its only
 * effect is to say no. A gate runner that throws holds the note.
 */
import { createHash } from "node:crypto";
import type { Artifact, MemoryEntry } from "@orrery/core";
import type { MemoryAdmittingGate, MemoryAdmittingVerdict } from "../memory/service.js";
import { gateEvent } from "./event.js";
import { GATE_FAILURE_CODES, retainedGateReason, type GateAnswerRecord, type LifecycleGateRunner } from "./gates.js";

/** How a decision point redacts: the run's `redactSecrets`. */
type Redact = (text: string) => string;

/** What the completion loop does after asking `step.completing`. */
export type StepCompletingOutcome =
  | { readonly kind: "continue" }
  /** One more turn with `prompt`: each retrying gate's reason, labelled. `gates` names them. */
  | { readonly kind: "retry"; readonly prompt: string; readonly gates: readonly string[] }
  | {
      readonly kind: "failed";
      readonly error: { code: string; message: string; details: Record<string, unknown> };
    };

export interface StepCompletingInput {
  /** The follow-up this turn was: 0 for the first prompt. */
  readonly followUp: number;
  /** The step's `completion.maxFollowUps`. */
  readonly maxFollowUps: number;
  /** The deliverables collected, after Orrery's own checks. */
  readonly artifacts: readonly Pick<Artifact, "id" | "kind" | "size">[];
}

export interface StepCompletingContext {
  readonly runId: string;
  readonly stepRunId: string;
  readonly now: () => string;
  readonly redact: Redact;
  readonly signal?: AbortSignal | undefined;
  /** Told of a retry, by gate id and follow-up only. */
  readonly retried?: ((info: { gates: readonly string[]; followUp: number }) => void) | undefined;
}

/** A gate id as a label carries it: only characters that cannot end the attribute. */
function labelId(id: string): string {
  return id.replace(/[^A-Za-z0-9._:/-]/g, "_").slice(0, 64);
}

/** Text with every spelling of the label defused, so it cannot open or close a block. */
function defused(text: string): string {
  return text.replace(/<(\/?)(\s*)(orrery-hook)/gi, "&lt;$1$2$3");
}

/** The follow-up prompt a `retry` sends: each retrying gate's reason in its own labelled block. */
export function stepRetryPrompt(
  answers: readonly GateAnswerRecord<"step.completing">[],
  redact: Redact,
): { prompt: string; gates: string[] } {
  const blocks: string[] = [];
  const gates: string[] = [];
  for (const { gateId, answer } of answers) {
    if (answer.decision !== "retry") continue;
    const reason = retainedGateReason(answer.reason ?? "", redact).trim();
    if (!reason) continue;
    const gate = labelId(redact(gateId));
    gates.push(gate);
    blocks.push(`<orrery-hook id="${gate}" event="step.completing">\n${defused(reason)}\n</orrery-hook>`);
  }
  return {
    prompt:
      "Before this step completes, a step.completing check asked for one more try. Address what it " +
      "says below, then finish the step. Do not start unrelated work.\n\n" +
      blocks.join("\n\n"),
    gates,
  };
}

/** The `step.completing` decision point for one step, asked by its completion loop. */
export function stepCompletingGate(
  gates: LifecycleGateRunner,
  context: StepCompletingContext,
): (input: StepCompletingInput) => Promise<StepCompletingOutcome> {
  return async ({ followUp, maxFollowUps, artifacts }) => {
    const followUpsLeft = Math.max(0, maxFollowUps - followUp);
    const event = gateEvent(
      "step.completing",
      context.now(),
      { runId: context.runId, stepRunId: context.stepRunId },
      {
        artifacts: artifacts.map((artifact) => ({ id: artifact.id, kind: artifact.kind, size: artifact.size })),
        followUpsLeft,
      },
    );
    const verdict = await gates.decide(event, "continue", context.signal);
    if (verdict.decision === "continue") return { kind: "continue" };
    const by = verdict.decidedBy;
    const gate = context.redact(by?.gateId ?? "(unknown)");
    const kept = by?.reason === undefined ? undefined : retainedGateReason(by.reason, context.redact);
    const details = {
      gate,
      failed: by?.failed ?? false,
      ...(by?.failure === undefined ? {} : { failure: by.failure }),
      ...(kept === undefined ? {} : { reason: kept }),
      followUp,
    };
    if (verdict.decision === "retry") {
      const retry = stepRetryPrompt(verdict.answers, context.redact);
      if (followUpsLeft === 0 || retry.gates.length === 0)
        return {
          kind: "failed",
          error: {
            code: "HOOK_BLOCKED",
            message:
              `step.completing gate ${gate} asked for another try, but the step has no follow-ups left ` +
              `(completion.maxFollowUps: ${maxFollowUps})`,
            details: { ...details, decision: "retry", maxFollowUps },
          },
        };
      try {
        context.retried?.({ gates: retry.gates, followUp });
      } catch {
        // The listener's failure is its own.
      }
      return { kind: "retry", prompt: retry.prompt, gates: retry.gates };
    }
    return {
      kind: "failed",
      error: {
        code: "HOOK_BLOCKED",
        message: by?.failure
          ? `step.completing gate ${gate} failed (${by.failure}), which counts as a failure`
          : `step.completing gate ${gate} failed the step`,
        details: { ...details, decision: "fail" },
      },
    };
  };
}

export interface MemoryAdmittingContext {
  /** The consolidation run admitting the note, when there is one. */
  readonly runId?: string | undefined;
  readonly now: () => string;
  readonly signal?: AbortSignal | undefined;
}

/** The `memory.admitting` decision point, as `MemoryService.admit` asks it for each note. */
export function memoryAdmittingGate(gates: LifecycleGateRunner, context: MemoryAdmittingContext): MemoryAdmittingGate {
  return async (entry: MemoryEntry): Promise<MemoryAdmittingVerdict> => {
    const event = gateEvent("memory.admitting", context.now(), context.runId ? { runId: context.runId } : {}, {
      noteId: entry.id,
      kind: entry.kind,
      owner: entry.owner.kind,
      place: entry.place.kind,
      level: entry.level,
      // In process only: the envelope builder recomputes length and digest from the redacted text,
      // and keeps the text only for a hook with `payload: full`.
      text: {
        length: entry.text.length,
        digest: `sha256:${createHash("sha256").update(entry.text, "utf8").digest("hex")}`,
        text: entry.text,
      },
    });
    try {
      const verdict = await gates.decide(event, "continue", context.signal);
      if (verdict.decision === "continue") return { hold: false };
      const by = verdict.decidedBy;
      return {
        hold: true,
        gate: by?.gateId ?? "(unknown)",
        failed: by?.failed ?? false,
        ...(by?.failure === undefined ? {} : { failure: by.failure }),
      };
    } catch {
      // Nothing says whether a gate would have held it: closed.
      return { hold: true, gate: "hooks", failed: true, failure: GATE_FAILURE_CODES.threw };
    }
  };
}
