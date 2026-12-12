/**
 * What a view's bindings hold once the daemon has answered, as the components read them.
 *
 * A spec carries no data. Each binding is answered by the daemon, for the person looking
 * (`ui.data.query`), in the protocol's own shape (`UiBindingResult`): rows, a record or
 * groups, each listing its fields with their types and then values by field name. An answer
 * is as untrusted as the spec was, so `readAnswer` parses it against the protocol's schema
 * again on this side of the bridge; one that does not fit reads as `unavailable`, which the
 * view says, rather than as anything drawn.
 *
 * On top of the wire's four states the app has three of its own: `loading` before the first
 * answer, `failed` when the call itself failed and nothing earlier is held, and `stale` on an
 * answer that is the last good one because the daemon could not be asked again.
 */
import { UiBindingResultSchema, type UiBindingResult } from "@orrery/protocol";

/** A binding the daemon answered with data. */
export interface BindingData {
  readonly state: "ok";
  /** The answer, as the protocol's schema read it. */
  readonly result: Extract<UiBindingResult, { state: "ok" }>;
  /** When the daemon read it. */
  readonly asOf: Date;
  /** The answer is the last good one: the daemon could not be asked again. */
  readonly stale: boolean;
}

export type BindingState =
  | { readonly state: "loading" }
  | BindingData
  /** The person's access lacks the permission the source reads. */
  | { readonly state: "forbidden" }
  /** A run or plan the binding names does not exist, or the person cannot see it. */
  | { readonly state: "not-found" }
  /** This daemon cannot answer the source, or its answer is not one this app reads. */
  | { readonly state: "unavailable" }
  /** The call failed and there is no earlier answer to show. */
  | { readonly state: "failed" };

/** Every binding of a view, by binding id. A binding with no entry is still loading. */
export type ViewData = Readonly<Record<string, BindingState>>;

/** One binding's answer, read: its state, and the notifications after which to ask again. */
export interface Answer {
  readonly state: Exclude<BindingState, { state: "loading" } | { state: "failed" }>;
  readonly refreshOn: readonly string[];
}

const UNAVAILABLE: Answer = { state: { state: "unavailable" }, refreshOn: [] };

/** Read one binding's answer from the bridge. Never throws. */
export function readAnswer(wire: unknown): Answer {
  const parsed = UiBindingResultSchema.safeParse(wire);
  if (!parsed.success) return UNAVAILABLE;
  const result = parsed.data;
  if (result.state !== "ok") return { state: { state: result.state }, refreshOn: [] };
  const asOf = new Date(result.asOf);
  if (Number.isNaN(asOf.getTime())) return UNAVAILABLE;
  return { state: { state: "ok", result, asOf, stale: false }, refreshOn: result.refreshOn };
}

/** The oldest read among the bindings that have data: the frame's "data as of". */
export function oldestRead(data: ViewData): Date | undefined {
  let oldest: Date | undefined;
  for (const binding of Object.values(data)) {
    if (binding.state !== "ok") continue;
    if (oldest === undefined || binding.asOf.getTime() < oldest.getTime()) oldest = binding.asOf;
  }
  return oldest;
}
