/**
 * The page's reader of the dashboard event stream's text (#2007, #2009): the same rules as the
 * contract's `dashboardEventDecoder()`, written out here because that one decodes params with zod,
 * which the embedded budget cannot carry (contract.ts says why). `test/event-reader.test.ts` holds
 * the two equal on every case in `fixtures/dashboard-v1/invalidations.json`, on text cut anywhere,
 * and on the stream's edge cases (comments, other event names, bad JSON, over-long events).
 *
 * It answers `invalidated` with the params of a `dashboard.invalidated` event the contract reads,
 * built from the members the contract names and nothing else, or `unreadable` for anything else;
 * a comment (the heartbeat) answers nothing. Like the contract's decoder it never passes on text
 * it could not read: the page rereads everything instead.
 */
import type { DashboardInvalidatedParams } from "@orrery/protocol";
import {
  COLLECTIONS,
  EVENT_LENGTH,
  ID_LENGTH,
  INVALIDATED,
  INVALIDATION_REASONS,
  RUN_COLLECTIONS,
} from "./contract.js";

export type StreamSignal =
  { readonly kind: "invalidated"; readonly params: DashboardInvalidatedParams } | { readonly kind: "unreadable" };

const MAX_DEPTH = 16;
const isObj = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
const own = (v: Record<string, unknown>, key: string): unknown => (Object.hasOwn(v, key) ? v[key] : undefined);
const id = (v: unknown) => typeof v === "string" && v.length > 0 && v.length <= ID_LENGTH;

/** The contract's bounds: nesting no deeper than 16, and no number outside a double's range. */
function inBounds(value: unknown, depth = 0): boolean {
  if (depth > MAX_DEPTH) return false;
  if (typeof value === "number") return Number.isFinite(value);
  if (value === null || typeof value !== "object") return true;
  return (Array.isArray(value) ? value : Object.values(value)).every((item) => inBounds(item, depth + 1));
}

/** `DashboardInvalidatedParamsSchema`, by hand: the params, or `undefined` when the contract refuses them. */
export function readInvalidated(value: unknown): DashboardInvalidatedParams | undefined {
  if (!inBounds(value) || !isObj(value)) return undefined;
  const collection = own(value, "collection");
  const runId = own(value, "runId");
  const seq = own(value, "seq");
  const reason = own(value, "reason");
  const daemon = own(value, "daemon");
  if (!(COLLECTIONS as readonly unknown[]).includes(collection)) return undefined;
  if (runId !== undefined && !id(runId)) return undefined;
  if (seq !== undefined && !(Number.isSafeInteger(seq) && (seq as number) >= 0)) return undefined;
  if (!(INVALIDATION_REASONS as readonly unknown[]).includes(reason)) return undefined;
  if (daemon !== undefined && !id(daemon)) return undefined;
  // A position needs its run; only a run collection narrows to a run; and only `session` says why it ended.
  if (seq !== undefined && runId === undefined) return undefined;
  if (runId !== undefined && !(RUN_COLLECTIONS as readonly unknown[]).includes(collection)) return undefined;
  if ((reason === "changed") === (collection === "session")) return undefined;
  return {
    collection,
    ...(runId === undefined ? {} : { runId }),
    ...(seq === undefined ? {} : { seq }),
    reason,
    ...(daemon === undefined ? {} : { daemon }),
  } as DashboardInvalidatedParams;
}

/** A reader of the response text as it arrives, cut anywhere. */
export function eventReader(): { push(text: string): StreamSignal[] } {
  let buffer = "";
  /** The rest of an event that was too long is skipped up to its end. */
  let skipping = false;
  const read = (block: string): StreamSignal | undefined => {
    let name = "message";
    const data: string[] = [];
    for (const line of block.split("\n")) {
      if (!line || line.startsWith(":")) continue;
      const colon = line.indexOf(":");
      const field = colon < 0 ? line : line.slice(0, colon);
      const value = colon < 0 ? "" : line.slice(colon + 1).replace(/^ /, "");
      if (field === "event") name = value;
      else if (field === "data") data.push(value);
    }
    // Only comments: a heartbeat.
    if (name === "message" && !data.length) return undefined;
    if (name !== INVALIDATED) return { kind: "unreadable" };
    let value: unknown;
    try {
      value = JSON.parse(data.join("\n"));
    } catch {
      return { kind: "unreadable" };
    }
    const params = readInvalidated(value);
    return params ? { kind: "invalidated", params } : { kind: "unreadable" };
  };
  return {
    push(text) {
      const out: StreamSignal[] = [];
      buffer += text.replaceAll("\r\n", "\n").replaceAll("\r", "\n");
      for (;;) {
        const end = buffer.indexOf("\n\n");
        if (end < 0) break;
        const block = buffer.slice(0, end);
        buffer = buffer.slice(end + 2);
        if (skipping) {
          skipping = false;
          continue;
        }
        const signal = block.length > EVENT_LENGTH ? ({ kind: "unreadable" } as const) : read(block);
        if (signal) out.push(signal);
      }
      if (buffer.length > EVENT_LENGTH) {
        // Too long to be an event of this contract: say so once and drop it as it arrives.
        if (!skipping) out.push({ kind: "unreadable" });
        skipping = true;
        buffer = buffer.slice(-1);
      }
      return out;
    },
  };
}
