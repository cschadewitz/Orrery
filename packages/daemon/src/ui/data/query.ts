/**
 * Resolving a revision's bindings (#1968): the one place a binding turns into rows.
 *
 * `resolveUiBindings` is given a spec that was stored and validated, never a source or params a
 * caller sent, and a way to call daemon methods as the viewer. For each binding it validates the
 * params against the source's strict schema again, asks the guard whether the viewer may call the
 * source's method at all, runs the source's resolver, and bounds what comes back.
 *
 * Each binding answers on its own:
 * - `ok`, with the shapes its source declares, `asOf` and `refreshOn`.
 * - `forbidden`: the viewer lacks the permission the source's method needs. Decided by the guard's
 *   own answer before the call, and by the guard again if the call is refused.
 * - `not-found`: a run, plan or workflow the binding names that the viewer cannot see. The guard
 *   answers that exactly as it answers an id that names nothing, so this does too.
 * - `unavailable`: a source or params this daemon does not know, a read that failed, or an answer
 *   that does not fit the bounds even with no rows.
 *
 * A credential that stopped being valid is not a binding's state: it ends the whole call.
 *
 * Bounds: 100 rows and 64 KiB a binding, 256 KiB a result (`UI_LIMITS`, `UI_DATA_LIMITS`). Rows
 * past a byte bound are left out from the end and the answer says `truncated`.
 */
import { isOrreryError, OrreryError } from "@orrery/core";
import {
  UI_DATA_LIMITS,
  UI_LIMITS,
  uiDataSource,
  type UiBinding,
  type UiBindingResult,
  type UiDataSourceDefinition,
} from "@orrery/protocol";
import { uiDataResolver } from "./resolvers.js";
import type { UiDataAnswer, UiDataEnv, UiDataInvoke } from "./types.js";

/** The not-founds the guard and the read models give for an object the viewer cannot see. */
const NOT_FOUND: ReadonlySet<string> = new Set(["RUN_NOT_FOUND", "PLAN_NOT_FOUND", "WORKFLOW_NOT_FOUND"]);
/** A credential that is missing, revoked or expired: the call's failure, never a binding's state. */
const CALL_ENDS: ReadonlySet<string> = new Set(["AUTH_REQUIRED", "AUTH_INVALID"]);
/** Kept back from a result's byte bound for its envelope (`viewId`, `revision`, `asOf`, braces). */
const ENVELOPE_BYTES = 512;

export interface UiBindingsQuery {
  /** The `data` of a stored, validated spec: binding id to its query. */
  readonly data: Readonly<Record<string, UiBinding>>;
  /** Which bindings to answer; all of them when absent. Each must be one the spec declares. */
  readonly bindings?: readonly string[] | undefined;
  /** Call a daemon method through the guarded table, as the viewer. */
  readonly invoke: UiDataInvoke;
  /** Whether the viewer may call `method` at all, as the guard decides it. */
  readonly permitted: (method: string) => boolean;
  /** The daemon's clock, read once: every window in this query is resolved against one instant. */
  readonly now: Date;
  /**
   * Run after each binding's read, before its answer is kept: the caller's authority, checked
   * again. It throws to end the call, and nothing read so far is answered.
   */
  readonly recheck?: (() => void | Promise<void>) | undefined;
  /** Told about a read that failed for a reason the viewer is not shown. */
  readonly report?: ((binding: string, error: unknown) => void) | undefined;
}

const errorCode = (error: unknown): string | undefined =>
  isOrreryError(error)
    ? error.code
    : typeof (error as { code?: unknown } | null)?.code === "string"
      ? (error as { code: string }).code
      : undefined;

const jsonBytes = (value: unknown): number => Buffer.byteLength(JSON.stringify(value), "utf8");

/** One read per method and params within a query: two bindings over one list share its answer. */
function sharing(invoke: UiDataInvoke): UiDataInvoke {
  const calls = new Map<string, Promise<unknown>>();
  return (method, params) => {
    const key = `${method}\u0000${JSON.stringify(params)}`;
    let call = calls.get(key);
    if (!call) {
      call = invoke(method, params);
      calls.set(key, call);
    }
    return call;
  };
}

/**
 * `answer` within `budget` bytes: rows are left out from the end until it fits, then groups, and
 * what was left out is said (`truncated`). `undefined` when it does not fit even empty.
 */
function bounded(answer: UiBindingResult & { state: "ok" }, budget: number): UiBindingResult | undefined {
  if (jsonBytes(answer) <= budget) return answer;
  const fitted = structuredClone(answer);
  for (const shape of [fitted.rows, fitted.groups]) {
    if (!shape) continue;
    shape.truncated = true;
    // Halve until it fits: a few measurements, never one per row.
    while (shape.items.length > 0 && jsonBytes(fitted) > budget)
      shape.items.length = Math.floor(shape.items.length / 2);
    if (jsonBytes(fitted) <= budget) return fitted;
  }
  return undefined;
}

function failed(error: unknown, definition: UiDataSourceDefinition): UiBindingResult {
  const code = errorCode(error);
  if (code === "AUTH_FORBIDDEN") return { state: "forbidden", permission: definition.permission };
  if (code !== undefined && NOT_FOUND.has(code)) return { state: "not-found" };
  return { state: "unavailable" };
}

async function resolveOne(binding: UiBinding, env: UiDataEnv, query: UiBindingsQuery): Promise<UiBindingResult> {
  const definition = uiDataSource(binding.source);
  const resolver = uiDataResolver(binding.source);
  // A source from a newer catalog: an older daemon says it has none, and guesses nothing.
  if (!definition || !resolver) return { state: "unavailable" };
  const params = definition.params.safeParse(binding.params ?? {});
  if (!params.success) return { state: "unavailable" };
  if (!resolver.methods.every((method) => query.permitted(method)))
    return { state: "forbidden", permission: definition.permission };
  const rows = definition.shapes.rows;
  const max = rows?.max ?? UI_LIMITS.rows;
  const limit = Math.min(Math.max(1, binding.limit ?? rows?.default ?? UI_LIMITS.rowsDefault), max, UI_LIMITS.rows);
  let answer: UiDataAnswer;
  try {
    answer = await resolver.resolve({ params: params.data, limit }, env);
  } catch (error) {
    const code = errorCode(error);
    if (code !== undefined && CALL_ENDS.has(code)) throw error;
    const state = failed(error, definition);
    if (state.state === "unavailable") query.report?.(binding.source, error);
    return state;
  }
  return { state: "ok", ...answer, refreshOn: [...definition.refreshOn] };
}

/**
 * Answer the bindings of one stored revision, each on its own, within the result's bounds. A
 * binding the revision does not declare is refused with `UI_VIEW_INVALID`, reason
 * `binding-missing`, before anything is read.
 */
export async function resolveUiBindings(query: UiBindingsQuery): Promise<Record<string, UiBindingResult>> {
  const ids = query.bindings ? [...new Set(query.bindings)] : Object.keys(query.data);
  for (const id of ids)
    if (!Object.hasOwn(query.data, id))
      throw new OrreryError("UI_VIEW_INVALID", `this revision declares no binding "${id}"`, {
        reason: "binding-missing",
        binding: id,
      });
  const env: UiDataEnv = { invoke: sharing(query.invoke), now: () => new Date(query.now.getTime()) };
  const results: Record<string, UiBindingResult> = {};
  let remaining = UI_DATA_LIMITS.resultBytes - ENVELOPE_BYTES;
  for (const id of ids) {
    let result = await resolveOne(query.data[id]!, env, query);
    await query.recheck?.();
    if (result.state === "ok")
      result = bounded(result, Math.min(UI_DATA_LIMITS.bindingBytes, remaining)) ?? { state: "unavailable" };
    remaining -= jsonBytes(result) + jsonBytes(id) + 2;
    results[id] = result;
  }
  return results;
}
