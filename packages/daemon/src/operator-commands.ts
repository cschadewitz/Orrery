/**
 * Keyed operator answer and cancel (#474): `operator.answer` and `operator.cancel` with a retry
 * key, claimed in the shared admission retry journal under the registered kinds `input.answer`
 * and `run.cancel`, and looked up by that key through `operator.commandStatus`.
 *
 * The journal is the receipt. A claim is bound to its run before any effect, so a crash after
 * binding is recovered by the next same-key submission, never by answering or cancelling a
 * second time on inference:
 *
 * - An answer finds its own `human.answered` by the `commandId` it recorded (the claim's
 *   operation id). Found: the receipt is `recorded`. Not found and the request still waits: the
 *   answer is applied again, with every check. Answered by anything else: the ordinary
 *   `INPUT_ANSWERED` refusal, every time.
 * - A cancel finds its own `run.cancelled` by the `commandId` it recorded, written with the
 *   event under the run's lease (or carried by the live context it aborted to the event its
 *   interpreter writes). Found: the receipt is `cancelled`, and nothing is cancelled again. Not
 *   found and the run has not ended: this operation's cancellation never took effect on the run
 *   (a parked run's marker is the effect; a live run's abort does not outlive its process and,
 *   within it, a second abort is a no-op), so it is applied, with every check. Not found and the
 *   run has ended: the outcome of the interrupted attempt cannot be read from the log, so the
 *   receipt is `unknown`, never an inferred `ended` or `cancelled`. Only a first attempt that
 *   found the run already ended says `ended`.
 *
 * Effects go through the installed, guarded legacy methods with the invocation's current
 * credential; this model holds no authority of its own and no effect outside a same-key call.
 */
import { AsyncLocalStorage } from "node:async_hooks";
import { createHash } from "node:crypto";
import { z } from "zod";
import { OrreryError, type HumanInputRequest, type OrreryEvent, type RunState } from "@orrery/core";
import { ProtocolFault, type OperatorCommandOutcome } from "@orrery/protocol";
import type { AnswerGuard, CancelGuard, RegisteredRetryClaims } from "@orrery/engine";
import type {
  JsonValue,
  RetryAuthority,
  RetryContext,
  RetryOperation,
  RetryOptions,
  RetryResult,
} from "../../core/src/model/admission-retry.js";

const AnswerCommandSchema = z.strictObject({
  runId: z.string().min(1),
  stepRunId: z.string().min(1),
  requestId: z.string().min(1),
  optionId: z.string().min(1),
  note: z.string().optional(),
  presentationRevision: z.string().min(1).optional(),
});
export type OperatorAnswerCommand = z.infer<typeof AnswerCommandSchema>;
const CancelCommandSchema = z.strictObject({ runId: z.string().min(1), reason: z.string().optional() });
export type OperatorCancelCommand = z.infer<typeof CancelCommandSchema>;
const BindingSchema = z.strictObject({ runId: z.string().min(1), requestId: z.string().min(1).optional() });

export interface OperatorCommandEffects {
  /** The guarded legacy durable answer, `guard` passed through to the run's writer lease. */
  answer(command: OperatorAnswerCommand, guard: AnswerGuard): Promise<void>;
  /** The guarded legacy cancel, `guard` passed through to the run's lease or live context. */
  cancel(command: OperatorCancelCommand, guard: CancelGuard): Promise<void>;
}
export interface OperatorCommandRuns {
  getState(runId: string): Promise<RunState>;
  /** The run's public log, where an answer's or a cancel's `commandId` is recorded. */
  events(runId: string): Promise<OrreryEvent[]>;
}

const unavailable = () => new OrreryError("RUN_STATE", "Operator command is unavailable");
const TERMINAL = new Set(["completed", "failed", "cancelled"]);

/**
 * The revision of a pending input as it was asked (#474): its identity and when it was asked.
 * A request asked again (same id or not) has a new `requestedAt`, so a revision shown before
 * names a question that is no longer the one waiting. Built only from fields the public and the
 * protected projections share, so `inputs.list`, `operator.page` and the writer agree.
 */
export function presentationRevision(
  request: Pick<HumanInputRequest, "runId" | "stepRunId" | "id" | "kind" | "requestedAt">,
): string {
  const digest = createHash("sha256")
    .update(
      JSON.stringify([
        "presentation-v1",
        request.runId,
        request.stepRunId,
        request.id,
        request.kind,
        request.requestedAt,
      ]),
    )
    .digest("hex");
  return `pr1_${digest.slice(0, 40)}`;
}

/** Refuse an answer to a request that is not the one its revision names. */
export function assertPresentation(
  command: Pick<OperatorAnswerCommand, "runId" | "requestId" | "presentationRevision">,
  request: Pick<HumanInputRequest, "runId" | "stepRunId" | "id" | "kind" | "requestedAt">,
): void {
  if (command.presentationRevision === undefined) return;
  if (presentationRevision(request) !== command.presentationRevision)
    throw new ProtocolFault("INPUT_STALE", "The input changed after it was shown; read it again before answering", {
      runId: command.runId,
      requestId: command.requestId,
    });
}

export class OperatorCommandModel {
  private readonly effects = new AsyncLocalStorage<OperatorCommandEffects>();
  private readonly answerOperation: RetryOperation<OperatorAnswerCommand, OperatorCommandOutcome>;
  private readonly cancelOperation: RetryOperation<OperatorCancelCommand, OperatorCommandOutcome>;

  constructor(
    private readonly options: {
      claims: RegisteredRetryClaims;
      runs: OperatorCommandRuns;
    },
  ) {
    this.answerOperation = options.claims.register({
      kind: "input.answer",
      canonicalize: (command: OperatorAnswerCommand): JsonValue => {
        const parsed = AnswerCommandSchema.safeParse(command);
        if (!parsed.success) throw new OrreryError("WORKFLOW_INPUT_INVALID", "Invalid answer command");
        const { note, presentationRevision: revision, ...rest } = parsed.data;
        return {
          ...rest,
          ...(note !== undefined ? { note } : {}),
          ...(revision !== undefined ? { presentationRevision: revision } : {}),
        };
      },
      // Effect-free: a refusal here publishes no claim, so the key is not spent on it.
      validateFresh: (command) => this.validateAnswer(command),
      prepare: (command, context) => this.applyAnswer(command, context, true),
      recover: (command, context) => this.applyAnswer(command, context, false),
    });
    this.cancelOperation = options.claims.register({
      kind: "run.cancel",
      canonicalize: (command: OperatorCancelCommand): JsonValue => {
        const parsed = CancelCommandSchema.safeParse(command);
        if (!parsed.success) throw new OrreryError("WORKFLOW_INPUT_INVALID", "Invalid cancel command");
        return {
          runId: parsed.data.runId,
          ...(parsed.data.reason !== undefined ? { reason: parsed.data.reason } : {}),
        };
      },
      validateFresh: async (command) => {
        await this.options.runs.getState(command.runId);
      },
      prepare: (command, context) => this.applyCancel(command, context, true),
      recover: (command, context) => this.applyCancel(command, context, false),
    });
  }

  answer(
    command: OperatorAnswerCommand,
    retry: RetryOptions,
    authority: RetryAuthority<OperatorAnswerCommand>,
    effects: OperatorCommandEffects,
  ): Promise<RetryResult<OperatorCommandOutcome>> {
    return this.effects.run(effects, () =>
      this.options.claims.execute(this.answerOperation, command, retry, authority),
    );
  }

  cancel(
    command: OperatorCancelCommand,
    retry: RetryOptions,
    authority: RetryAuthority<OperatorCancelCommand>,
    effects: OperatorCommandEffects,
  ): Promise<RetryResult<OperatorCommandOutcome>> {
    return this.effects.run(effects, () =>
      this.options.claims.execute(this.cancelOperation, command, retry, authority),
    );
  }

  /**
   * A keyed command's receipt by its key, or `absent` (a fact about this moment only). Reads
   * only: never claims, publishes, repairs or recovers anything, and never applies the command.
   */
  async status(
    command: "answer" | "cancel",
    idempotencyKey: string,
    authority: RetryAuthority<unknown>,
  ): Promise<{ state: "absent" } | RetryResult<OperatorCommandOutcome>> {
    const kind = command === "answer" ? "input.answer" : "run.cancel";
    return this.options.claims.find(kind, idempotencyKey, authority) as Promise<
      { state: "absent" } | RetryResult<OperatorCommandOutcome>
    >;
  }

  private current(): OperatorCommandEffects {
    // A generic reconciliation (`admissions.reconcile`) has no effects: it never applies these.
    const effects = this.effects.getStore();
    if (!effects) throw unavailable();
    return effects;
  }

  private async bound(context: RetryContext, fresh: boolean, binding: z.infer<typeof BindingSchema>): Promise<void> {
    if (fresh)
      await context.bind({
        runId: binding.runId,
        ...(binding.requestId !== undefined ? { requestId: binding.requestId } : {}),
      });
    const parsed = BindingSchema.safeParse(await context.readBinding());
    if (!parsed.success || parsed.data.runId !== binding.runId || parsed.data.requestId !== binding.requestId)
      throw unavailable();
  }

  private async validateAnswer(command: OperatorAnswerCommand): Promise<void> {
    const state = await this.options.runs.getState(command.runId);
    const request = state.humanInputs[command.requestId];
    if (!request || request.runId !== command.runId || request.stepRunId !== command.stepRunId)
      throw new OrreryError("RUN_STATE", "The exact decision is no longer available");
    if (request.answer !== undefined || request.answeredAt !== undefined)
      throw new ProtocolFault("INPUT_ANSWERED", `'${command.requestId}' was already answered`, {
        requestId: command.requestId,
        runId: command.runId,
      });
    assertPresentation(command, request);
  }

  private async applyAnswer(
    command: OperatorAnswerCommand,
    context: RetryContext,
    fresh: boolean,
  ): Promise<OperatorCommandOutcome> {
    const effects = this.current();
    await this.bound(context, fresh, { runId: command.runId, requestId: command.requestId });
    const recorded: OperatorCommandOutcome = {
      runId: command.runId,
      requestId: command.requestId,
      outcome: "recorded",
    };
    if (await this.answeredBy(command, context.operationId)) return recorded;
    await context.reauthorize();
    await effects.answer(command, {
      commandId: context.operationId,
      // Under the run's writer lease, immediately before the answer is appended: a revoked
      // credential or a question asked again since it was shown refuses here, with no effect.
      beforeAnswer: async (request) => {
        await context.reauthorize();
        assertPresentation(command, request);
      },
    });
    return recorded;
  }

  private async answeredBy(command: OperatorAnswerCommand, commandId: string): Promise<boolean> {
    return (await this.options.runs.events(command.runId)).some(
      (event) =>
        event.type === "human.answered" &&
        event.payload.requestId === command.requestId &&
        event.payload.commandId === commandId,
    );
  }

  private async applyCancel(
    command: OperatorCancelCommand,
    context: RetryContext,
    fresh: boolean,
  ): Promise<OperatorCommandOutcome> {
    const effects = this.current();
    await this.bound(context, fresh, { runId: command.runId });
    const runId = command.runId;
    const cancelled: OperatorCommandOutcome = { runId, outcome: "cancelled", status: "cancelled" };
    // Ended without this operation's marker: only a first attempt, which has done nothing yet,
    // may say the run had already ended. After an interrupted attempt that cannot be told apart.
    const ended = (status: string): OperatorCommandOutcome => ({ runId, outcome: fresh ? "ended" : "unknown", status });
    if (await this.cancelledBy(runId, context.operationId)) return cancelled;
    const before = (await this.options.runs.getState(runId)).run.status;
    if (TERMINAL.has(before)) return ended(before);
    await context.reauthorize();
    await effects.cancel(command, {
      commandId: context.operationId,
      // At the mutation boundary: under the run's lease before `run.cancelled` is appended, or
      // before a live run's abort. A revoked credential refuses here, with no effect on the run.
      beforeCancel: () => context.reauthorize(),
    });
    if (await this.cancelledBy(runId, context.operationId)) return cancelled;
    const after = (await this.options.runs.getState(runId)).run.status;
    return TERMINAL.has(after) ? ended(after) : { runId, outcome: "requested", status: after };
  }

  private async cancelledBy(runId: string, commandId: string): Promise<boolean> {
    return (await this.options.runs.events(runId)).some(
      (event) => event.type === "run.cancelled" && event.payload.commandId === commandId,
    );
  }
}
