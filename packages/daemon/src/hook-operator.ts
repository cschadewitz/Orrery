/**
 * Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): the
 * daemon's side of an `orrery` hook's call. `hookOperatorExecute` makes one call of one operator
 * tool as the principal that trusted the hook, through the guarded method table, so every
 * operation, scope, resource and ownership check of that principal's current credential applies,
 * and `via: { hook, delivery }` rides on the bound actor into the events the call writes and onto
 * every audit record of it (transport `hook`).
 *
 * Checked here again, whatever the engine already checked:
 *
 * - the tool is in the operator registry and is a `read` tool, or `cancel_run` (or `pause`, once
 *   the registry has it), and its kind is the one the engine asked for;
 * - a run tool acts only on the run that triggered the hook, and a `runId` argument of any tool is
 *   that run;
 * - the principal has a current credential that may act for the hook and covers the call alone
 *   (`hookCredentials`): it holds `hooks.trust` and may call the tool's operation. The first that
 *   does is bound, and the guard then decides on it as on any caller;
 * - the hook's trust and the principal's credential, bound together as one synchronous check
 *   (`confirmCurrent`: the engine's `confirm`, which reads the trust record with `currentSync` and
 *   holds it to the grant the engine saw, and the principal's credential, which must be the very one
 *   the call was bound with). It is asked once before the guard, and then - the binding one - by the
 *   guard itself as `RequestMeta.beforeHandle`: after every resource, ownership and credential
 *   await of the guard, immediately before the inner handler, with no await in between. A guarded
 *   method the operation dispatches to (`operator.cancel` to `runs.cancel`, by `invokeLegacy`)
 *   carries the same binding and asks it again before its own handler. A grant revoked or re-trusted
 *   to another digest, or a credential revoked or replaced, by then calls nothing: `untrusted`,
 *   `sent: "no"`, audited by the guard as `authz.denied` (`hook-trust-changed`, with `via`). A read
 *   tool's answer is also dropped (`untrusted`) when the binding no longer holds once it returns.
 *
 * Every refusal is audited as `authz.denied` with the hook's `via`, by fixed reason.
 * `startDaemon` builds the executor over its own guarded table (`hooksSource.onOperator`).
 */
import { hookOrreryToolKind } from "@orrery/core";
import type { HookOrreryAnswer, HookOrreryCall } from "@orrery/engine";
import { OPERATOR_TOOLS, toolCollection, untargetedOperation, type OperatorToolDefinition } from "@orrery/protocol";
import { z } from "zod";
import { bindPrincipal, type Authorizer, type RequestMeta } from "./auth/guard.js";
import { hookCredentialNow, hookCredentials, type PrincipalsNow } from "./auth/hook-credential.js";
import type { Principal } from "./auth/principal.js";
import type { MethodContext, MethodTable } from "./methods.js";

export interface HookOperatorExecuteOptions {
  /** The guarded method table (`Authorizer.guard`): every call goes through the guard. */
  readonly methods: MethodTable;
  readonly ctx: MethodContext;
  /** The principal's current authorities, one per credential, read at each call. */
  readonly principals: PrincipalsNow;
  readonly authorizer: Pick<Authorizer, "deny" | "permittedMethods">;
  /** The operator registry; `OPERATOR_TOOLS` by default. */
  readonly tools?: readonly OperatorToolDefinition[] | undefined;
}

/** Whether `tool` may be called by an `orrery` hook as `kind`, by the registry itself. */
function allowedByRegistry(tool: OperatorToolDefinition, kind: "read" | "run"): boolean {
  if (hookOrreryToolKind(tool.name) !== kind) return false;
  return kind === "read" ? tool.effect === "read" : tool.name === "cancel_run" || tool.name === "pause";
}

/** The call one hook makes. Never throws: every refusal is an answer, by fixed code. */
export function hookOperatorExecute(
  options: HookOperatorExecuteOptions,
): (call: HookOrreryCall) => Promise<HookOrreryAnswer> {
  const registry = options.tools ?? OPERATOR_TOOLS;
  return async (call) => {
    let principal: Principal | undefined = hookCredentials(options.principals, call.principalId)[0];
    // The binding: the hook's trust is still the very grant the engine saw, and the principal's
    // credential is still the one this call is bound with. Synchronous; a throw is `false`.
    let refusedAtGuard = false;
    const confirmCurrent = (): boolean => {
      try {
        if (call.confirm() !== true) return false;
        return principal !== undefined && hookCredentialNow(options.principals, principal) !== undefined;
      } catch {
        return false;
      }
    };
    const meta: RequestMeta = {
      transport: "hook",
      via: { hook: call.via.hook, delivery: call.via.delivery },
      // Asked by the guard as the last step before the inner handler (and audited there on refusal).
      beforeHandle: () => {
        const current = confirmCurrent();
        if (!current) refusedAtGuard = true;
        return current;
      },
    };
    const refuse = (
      code: Extract<HookOrreryAnswer, { ok: false }>["code"],
      reason: string,
      wire = "AUTH_FORBIDDEN",
    ): HookOrreryAnswer => {
      options.authorizer.deny(principal, meta, tool?.method, { runId: call.runId }, wire, reason);
      return { ok: false, code, sent: "no" };
    };
    const tool = registry.find((candidate) => candidate.name === call.tool);
    if (!tool || !allowedByRegistry(tool, call.kind)) return refuse("tool-not-allowed", "hook-tool-not-allowed");
    if (!principal) return refuse("forbidden", "hook-principal-not-current", "AUTH_INVALID");
    const args: Record<string, unknown> = { ...call.arguments };
    if (Object.hasOwn(args, "runId") && args.runId !== call.runId) return refuse("run-not-allowed", "hook-other-run");
    if (call.kind === "run") {
      if (call.runId === undefined) return refuse("run-not-allowed", "hook-no-run");
      args.runId = call.runId;
    }
    // The tool's own input, then the method's params, as the coordinator's gateway builds them.
    const input =
      tool.input instanceof z.ZodObject && "target" in tool.input.shape ? { ...args, target: call.target } : args;
    const parsed = tool.input.safeParse(input);
    if (!parsed.success || tool.operation === "daemons") return { ok: false, code: "tool-error", sent: "no" };
    const takesTarget =
      tool.input instanceof z.ZodObject && "target" in tool.input.shape && !untargetedOperation(tool.operation);
    const { target: _target, ...rest } = parsed.data as Record<string, unknown>;
    const collection = toolCollection(tool, rest);
    const params = { ...rest, ...(collection ? { collection } : {}), ...(takesTarget ? { target: call.target } : {}) };
    const method = Object.hasOwn(options.methods, tool.method) ? options.methods[tool.method] : undefined;
    if (!method) return { ok: false, code: "tool-error", sent: "no" };
    // The one credential the call is bound with: the first that covers it alone.
    const covering = hookCredentials(options.principals, call.principalId).find(
      (candidate) => options.authorizer.permittedMethods(candidate, [tool.method]).length === 1,
    );
    if (!covering) return refuse("forbidden", "hook-no-covering-credential");
    principal = covering;
    let methodParams: unknown;
    try {
      methodParams = method.params.parse(params);
    } catch {
      return { ok: false, code: "tool-error", sent: "no" };
    }
    const bound = bindPrincipal(options.ctx, principal, meta);
    // An early answer only: the guard asks the binding again, last, before the inner handler.
    if (!confirmCurrent()) return refuse("untrusted", "hook-trust-changed");
    try {
      const result = await method.handle(methodParams, bound);
      // A read's answer is released only while the binding still holds; a run tool's effect, made
      // under a binding the guard confirmed, is reported as it happened.
      if (call.kind === "read" && !confirmCurrent()) return refuse("untrusted", "hook-trust-changed");
      return { ok: true, result };
    } catch (error) {
      // The guard refused at its last step (and audited it): no inner handler was called.
      if (refusedAtGuard) return { ok: false, code: "untrusted", sent: "no" };
      // The guard decides before the handler runs: its refusals called nothing.
      const code = (error as { code?: unknown } | null)?.code;
      if (typeof code === "string" && code.startsWith("AUTH_")) return { ok: false, code: "forbidden", sent: "no" };
      return { ok: false, code: "tool-error", sent: "unknown" };
    }
  };
}
