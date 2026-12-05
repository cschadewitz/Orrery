/**
 * "Connect an agent" (#1371): writing the new entry through Config's own studio.
 *
 * The flow edits nothing until its last step, and then only through `ConfigurationStudio`'s
 * edit, validate, save and apply: the same review, the same permission-policy confirmation and
 * the same reopen binding a hand edit in Config gets. It refuses to start over a draft somebody
 * left in Config, so what it saves is exactly the one entry, and it discards its own edit when
 * validation refuses it, so a refused connect leaves nothing behind.
 */
import type { ConfigApplyResult } from "@orrery/protocol";
import type { EditorSnapshot } from "../config/structured-form/editor-session.js";
import type { EditAccess, EditIntent } from "../config/structured-form/contracts.js";

/** The part of `ConfigurationStudio` the flow uses. */
export interface StudioPort {
  readonly dirty: boolean;
  readonly retained: boolean;
  readonly busy: boolean;
  readonly mode: "form" | "raw";
  readonly value: unknown;
  readonly state: EditorSnapshot;
  reason(action: "validate" | "save" | "apply"): string | undefined;
  editAccess(edits: readonly EditIntent[]): EditAccess;
  edit(edits: readonly EditIntent[]): void;
  validate(): Promise<void>;
  save(policyConfirmed?: boolean): Promise<void>;
  apply(): Promise<void>;
  policyChange(): boolean;
  discard(): void;
  switchMode(mode: "form" | "raw", discard?: boolean): boolean;
}

export type StageOutcome =
  /** Validated and reviewed: save it. */
  | { kind: "ready" }
  /** Validated, but it changes a permission policy: the person confirms that first. */
  | { kind: "policy" }
  /** Nothing was written, and no draft is left. */
  | { kind: "refused"; message: string };

export type CommitOutcome =
  | { kind: "applied"; outcome: ConfigApplyResult["outcome"] }
  /** Saved, but the apply did not answer: the entry is in the file, not active. */
  | { kind: "saved"; message: string }
  /** Not saved. `draft`: the edit is still held in Config, which says what happened. */
  | { kind: "refused"; message: string; draft: boolean };

/** Why the flow cannot write at all right now, or undefined. */
export function writeBlocked(studio: StudioPort | undefined): string | undefined {
  if (!studio) return "The configuration has not been read yet.";
  if (studio.busy) return "Settings is busy with another action. Try again in a moment.";
  if (studio.dirty || studio.retained)
    return "Settings has changes that are not saved. Save or discard them in Settings first, so that connecting writes only this agent.";
  return studio.reason("save");
}

/** The edit that adds `entry` at the end of `agents:`, creating the list when there is none. */
export function addAgentEdits(value: unknown, entry: Record<string, unknown>): EditIntent[] {
  const agents = (value as { agents?: unknown } | null)?.agents;
  return Array.isArray(agents)
    ? [{ kind: "insert", path: ["agents"], index: agents.length, value: entry }]
    : [{ kind: "set", path: ["agents"], value: [entry] }];
}

/** Edits and validates the entry. Anything but a clean review is discarded before it returns. */
export async function stageAgentEntry(studio: StudioPort, entry: Record<string, unknown>): Promise<StageOutcome> {
  const blocked = writeBlocked(studio);
  if (blocked) return { kind: "refused", message: blocked };
  if (studio.mode !== "form" && !studio.switchMode("form"))
    return { kind: "refused", message: "The Settings form is not available, so the entry cannot be added here." };
  const edits = addAgentEdits(studio.value, entry);
  const access = studio.editAccess(edits);
  if (!access.allowed) return { kind: "refused", message: access.reason };
  studio.edit(edits);
  if (!studio.dirty) return { kind: "refused", message: "Settings did not take the new entry. Nothing was written." };
  await studio.validate();
  const state = studio.state;
  if (state.phase !== "reviewed") {
    const errors = state.errors.map((error) => `${error.path.join(".")}: ${error.message}`);
    const message = errors.length
      ? `The daemon refused the entry: ${errors.join("; ")}`
      : (state.message ?? "Validation did not finish.");
    studio.discard();
    return { kind: "refused", message: `${message} Nothing was written.` };
  }
  return studio.policyChange() ? { kind: "policy" } : { kind: "ready" };
}

/** Saves the reviewed entry (with the person's policy confirmation, when it needed one) and applies it. */
export async function commitAgentEntry(studio: StudioPort, policyConfirmed: boolean): Promise<CommitOutcome> {
  await studio.save(policyConfirmed);
  if (studio.state.phase !== "saved")
    return {
      kind: "refused",
      message: studio.state.message ?? "The save did not finish.",
      draft: studio.retained,
    };
  await studio.apply();
  const outcome = studio.state.applyOutcome;
  if (outcome === undefined)
    return {
      kind: "saved",
      message: `Saved, but not applied: ${studio.state.message ?? "the apply did not finish"}. Apply it from Settings.`,
    };
  return { kind: "applied", outcome };
}
