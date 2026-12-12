/**
 * The operator's live session methods (2.86, #1887; incubating flag `coordinator`):
 * `operator.liveSession` and `operator.controlSession`, over the guarded `runs.liveSession` and
 * `runs.controlSession` (#1144, #1181, #1174).
 *
 * Like `operator.cancel` and `operator.answer` (operator-mutations.ts), each refreshes the
 * caller's credential, checks the operator target, and then calls the installed guarded run
 * methods as that caller, so the current grant and the caller's sight of the exact run decide.
 * Nothing here reads the session or the run's state before the guarded read has allowed the run.
 *
 * Truth over convenience: a message the step cannot take is answered `not-deliverable` with the
 * reason and what does work instead; a steer is `steered` only when the route confirmed it; a
 * route that did not say is `unknown`. The run's log records the control with the approver (the
 * verified actor) and the route, never the words (engine `LiveSessions`).
 *
 * Authority: the guarded run methods run with the scope and permissions the call was bound with;
 * a grant changed before dispatch (say, during the live-session read) is refused there, before the
 * session is touched. A grant changed after dispatch withholds the result with `details.dispatched`
 * (`dispatchedThenRefused`): the control may have reached the session, so it is not a refusal.
 */
import { featureEnabled, OrreryError } from "@orrery/core";
import {
  OperatorControlSessionParamsSchema,
  OperatorControlSessionResultSchema,
  OperatorLiveSessionParamsSchema,
  OperatorLiveSessionResultSchema,
  RunsControlSessionResultSchema,
  RunsLiveSessionResultSchema,
  type LiveSessionControlParam,
  type OperatorTarget,
  isProtocolFault,
  ProtocolFault,
  type SessionNotDeliverable,
} from "@orrery/protocol";
import type { MethodContext, MethodTable } from "./methods.js";
import { bindPrincipal, principalOf } from "./auth/guard.js";
import { authRequired, type AuthFailureCode } from "./auth/errors.js";

const AUTHORITY_CODES: ReadonlySet<string> = new Set<AuthFailureCode>([
  "AUTH_REQUIRED",
  "AUTH_INVALID",
  "AUTH_FORBIDDEN",
]);

/**
 * The caller's authority changed after its control was handed to the session: the outcome is
 * withheld, and the answer says the control was dispatched and may have taken effect, so it
 * cannot be read as "nothing happened" (a refusal before dispatch is the plain auth error).
 */
export const dispatchedThenRefused = (code: AuthFailureCode): ProtocolFault =>
  new ProtocolFault(
    code,
    "the control was dispatched to the step's session before the caller's authority changed; it may have taken effect, and its outcome is withheld",
    { dispatched: true, outcome: "unknown" },
  );

export function createOperatorSessionMethods(ctx: MethodContext): MethodTable {
  const composition = ctx.operatorMutations;
  const identity = ctx.identity;
  const control = ctx.control;
  // Behind the flag, and like `runs.liveSession` itself never on a `--read-only` daemon.
  if (!featureEnabled("coordinator") || !composition || !identity || !ctx.operatorReads || !control) return {};
  const sameTarget = (target: OperatorTarget) => {
    if (target.workspaceId !== identity.workspaceId || target.instanceId !== identity.instanceId)
      throw new OrreryError("RUN_STATE", "Target changed; discover the deployment again");
  };
  /** The step's live session as the guarded read answers it for this caller. */
  const readLive = async (runId: string, stepRunId: string, call: MethodContext) =>
    RunsLiveSessionResultSchema.parse(await composition.invokeLegacy("runs.liveSession", { runId, stepRunId }, call));

  const table: MethodTable = {};
  table["operator.liveSession"] = {
    params: OperatorLiveSessionParamsSchema,
    handle: async (raw: unknown, invocation: MethodContext) => {
      const params = OperatorLiveSessionParamsSchema.parse(raw);
      const call = await composition.current(invocation, "operator.liveSession");
      sameTarget(params.target);
      const live = await readLive(params.runId, params.stepRunId, call);
      const absent = live.session ? undefined : await control.sessionAbsence(params.runId, params.stepRunId);
      await composition.current(invocation, "operator.liveSession");
      return OperatorLiveSessionResultSchema.parse({
        runId: params.runId,
        stepRunId: params.stepRunId,
        session: live.session,
        ...(absent ? { absent } : {}),
        asOf: live.asOf,
      });
    },
  };
  table["operator.controlSession"] = {
    params: OperatorControlSessionParamsSchema,
    handle: async (raw: unknown, invocation: MethodContext) => {
      const params = OperatorControlSessionParamsSchema.parse(raw);
      const call = await composition.current(invocation, "operator.controlSession");
      sameTarget(params.target);
      const wanted: LiveSessionControlParam =
        params.text !== undefined ? { kind: "steer", text: params.text } : params.control!;
      const notDelivered = (delivery: SessionNotDeliverable, sessionId?: string) =>
        OperatorControlSessionResultSchema.parse({
          runId: params.runId,
          stepRunId: params.stepRunId,
          control: wanted.kind,
          applied: false,
          ...(sessionId ? { sessionId } : {}),
          delivery,
          asOf: new Date().toISOString(),
        });
      const live = await readLive(params.runId, params.stepRunId, call);
      const session = live.session;
      if (!session) return notDelivered(await control.sessionAbsence(params.runId, params.stepRunId));
      if (params.sessionId !== undefined && params.sessionId !== session.sessionId)
        return notDelivered(
          {
            outcome: "not-deliverable",
            reason: "session-changed",
            message: "the step holds a different session from the one named; read it again with get_agent_session",
          },
          session.sessionId,
        );
      if (!session.kinds.includes(wanted.kind))
        return notDelivered(
          {
            outcome: "not-deliverable",
            reason: "not-supported",
            message:
              wanted.kind === "steer"
                ? "the step's agent session takes no live message"
                : `the step's agent session does not take ${wanted.kind}`,
          },
          session.sessionId,
        );
      // The approver is the verified caller; the route says it came through the operator, or the
      // coordinator's gateway on its approver's authority. Both go in the run's log; the words do not.
      const binding = principalOf(call);
      if (!binding) throw authRequired();
      const route = binding.meta.transport === "coordinator" ? "coordinator" : "operator";
      const applied = RunsControlSessionResultSchema.parse(
        await composition.invokeLegacy(
          "runs.controlSession",
          { runId: params.runId, stepRunId: params.stepRunId, sessionId: session.sessionId, control: wanted },
          bindPrincipal({ ...call, liveControlRoute: route }, binding.principal, binding.meta),
        ),
      );
      // #1888: the step's live delivery refused the words, so nothing was sent or held. An answer,
      // like any other undeliverable message, never an error.
      if (applied.delivery?.outcome === "not-deliverable") {
        await composition.current(invocation, "operator.controlSession");
        return notDelivered(applied.delivery, session.sessionId);
      }
      // The control has been dispatched. A grant changed while it ran withholds its result, but
      // must not read as a refusal: the steer or setting may already have reached the session.
      try {
        await composition.current(invocation, "operator.controlSession");
      } catch (error) {
        if (isProtocolFault(error) && AUTHORITY_CODES.has(error.code))
          throw dispatchedThenRefused(error.code as AuthFailureCode);
        throw error;
      }
      return OperatorControlSessionResultSchema.parse({
        runId: params.runId,
        stepRunId: params.stepRunId,
        control: wanted.kind,
        applied: true,
        sessionId: session.sessionId,
        record: applied.record.slice(0, 400),
        // A steer whose route said nothing is `unknown`, never `steered`.
        ...(wanted.kind === "steer" ? { delivery: applied.delivery ?? { outcome: "unknown" } } : {}),
        asOf: applied.asOf,
      });
    },
  };
  return table;
}
