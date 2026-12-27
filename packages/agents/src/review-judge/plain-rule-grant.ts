/** The disclosure grant a plain-rule judge is prepared under, and whether it still stands (#701). */
import type { PlainRuleDisclosureGrant, PlainRuleDisclosureQuery } from "./plain-rule-connection.js";

const QUERY_KEYS = ["purpose", "destination", "providerVersion", "requestSchema"] as const;

const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);
const text = (value: unknown): value is string => typeof value === "string" && value.length > 0;
const live = (expiresAt: unknown, now: number) =>
  text(expiresAt) && Number.isFinite(Date.parse(expiresAt)) && Date.parse(expiresAt) > now;

export interface ApprovedGrant {
  readonly ref: string;
  readonly revision: string;
}

export type GrantRefusal =
  | "cancelled"
  | "disclosure-unavailable"
  | "disclosure-grant-missing"
  | "disclosure-grant-mismatch"
  | "disclosure-grant-expired";

/** The person's approval for exactly `query`, or why there is none. */
export async function approvedGrant(
  find: (query: PlainRuleDisclosureQuery, signal: AbortSignal) => Promise<PlainRuleDisclosureGrant | null>,
  query: PlainRuleDisclosureQuery,
  now: () => number,
  signal: AbortSignal,
): Promise<ApprovedGrant | GrantRefusal> {
  let found: unknown;
  try {
    found = await find(query, signal);
  } catch {
    return signal.aborted ? "cancelled" : "disclosure-unavailable";
  }
  if (signal.aborted) return "cancelled";
  if (found === null) return "disclosure-grant-missing";
  if (!record(found) || !QUERY_KEYS.every((key) => found[key] === query[key])) return "disclosure-grant-mismatch";
  if (!text(found.grantRef) || !text(found.revision)) return "disclosure-grant-mismatch";
  if (!live(found.expiresAt, now())) return "disclosure-grant-expired";
  return Object.freeze({ ref: found.grantRef, revision: found.revision });
}

/** Whether `state`, the grant as it is now, is still the approved and unexpired revision. */
export function grantUnchanged(grant: ApprovedGrant, state: unknown, now: number): boolean {
  return record(state) && state.revision === grant.revision && live(state.expiresAt, now);
}
