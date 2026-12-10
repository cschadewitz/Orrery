/**
 * Reading a view spec before anything is drawn.
 *
 * A spec is untrusted wherever it came from. The daemon validated it before storing it and
 * the app validates it again, because the app must not depend on that: a spec may come from
 * a daemon this app trusts less than itself. `readSpec` is the one door, in two steps:
 *
 * 1. **The render budget** (`budget.ts`): a cheap, non-recursive measure of the raw value. A
 *    value that is too big, too deep or too wordy never reaches the validator.
 * 2. **`validateUiSpec`** from `@orrery/protocol`, the same pure function the daemon ran,
 *    reading as a reader does (`newerMinor: "placeholder"`): strict schemas over the closed
 *    catalog, every limit, every text rule, every binding and field checked.
 *
 * What comes out is either a typed spec every component may walk without a second look, or a
 * reason. A reason carries nothing from the spec, not even a validator message: an invalid
 * view is drawn as one fixed state.
 *
 * Versions: a `major` this app does not speak is not drawn at all. A higher `minor` is drawn;
 * a node of a kind this app does not know arrives as a `$placeholder` node, holding its id
 * and the kind it named and none of its props or children, and draws a placeholder.
 */
import { UI_SPEC_VERSION, validateUiSpec, type UiSpecIssueCode, type UiViewSpec } from "@orrery/protocol";
import { measureSpec, type BudgetCode } from "./budget.js";

export type SpecRefusal =
  /** Too big, too deep or too wordy to draw. */
  | { readonly reason: "over-budget"; readonly code: BudgetCode }
  /** A spec major this app does not speak. */
  | { readonly reason: "unsupported-version" }
  /** Not a view spec. */
  | { readonly reason: "invalid" };

export type SpecReading = { readonly ok: true; readonly spec: UiViewSpec } | ({ readonly ok: false } & SpecRefusal);

/** The validator's own words for "too much", as this module's budget codes. */
const OVER: Readonly<Partial<Record<UiSpecIssueCode, BudgetCode>>> = {
  "too-large": "too-large",
  "too-deep": "too-deep",
  "too-many-nodes": "too-many-nodes",
  "too-many-bindings": "too-many-bindings",
};

/** The spec's own `major`, read from the raw value: only to tell a newer format from a bad one. */
function majorOf(input: unknown): unknown {
  const version = (input as { spec?: unknown }).spec;
  return typeof version === "object" && version !== null ? (version as { major?: unknown }).major : undefined;
}

export function readSpec(input: unknown): SpecReading {
  const measured = measureSpec(input);
  if (!measured.ok) {
    return measured.code === "not-a-spec"
      ? { ok: false, reason: "invalid" }
      : { ok: false, reason: "over-budget", code: measured.code };
  }

  const validation = validateUiSpec(input, { newerMinor: "placeholder" });
  if (validation.ok) return { ok: true, spec: validation.spec };

  const major = majorOf(input);
  if (typeof major === "number" && Number.isSafeInteger(major) && major >= 0 && major !== UI_SPEC_VERSION.major) {
    return { ok: false, reason: "unsupported-version" };
  }
  for (const issue of validation.issues) {
    const code = OVER[issue.code];
    if (code !== undefined) return { ok: false, reason: "over-budget", code };
  }
  return { ok: false, reason: "invalid" };
}
