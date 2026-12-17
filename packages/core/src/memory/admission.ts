/**
 * Admission (#1403, experimental flag `project-memory`; ADR 0012): whether a checked proposal may
 * become active without a person. The owner chooses how, with `memory.admission`; each choice is
 * a method here, so another (a judge, say) is one more entry in `MEMORY_ADMISSION_METHODS`:
 *
 * - `ask` (the default): never. Every learned note waits for a person to accept or reject it.
 * - `auto`: only the narrowest note that its owner said, as it is worded, in two different actions.
 *   Pure and deterministic, so the rule a person reads in the docs is the rule applied, and a model
 *   cannot argue with it. Every rule must hold; the first that fails is the reason it waits:
 *   - it is a proposal, `inferred` (learned, not said), and an L1 note;
 *   - it is narrowest on both axes: the note of the person the record was learned for (`user`),
 *     private, at the narrowest place there is where it was learned (the repository when memory
 *     knows one, else the workspace);
 *   - it changes nothing else: it names no note it would replace, copies none, supersedes none;
 *   - it is not about a person (`kind: person`);
 *   - it rests on at least two different actions of its owner in the record: each in the record
 *     exactly once, a person's (`origin: person`) with the verified actor of the run that works for
 *     the owner (another person's action is never assigned to the owner), and what they typed in it
 *     is the note's text itself, whole: only case, spacing and a final full stop may differ. Nothing
 *     is stripped to make it match, so a question ("…?"), a negation ("No. …"), a quotation they
 *     mentioned ("The README said "…"") or a sentence with a qualifier or condition is not the note
 *     and waits. A choice among a workflow's options with no words of their own holds none.
 *   Text that came from tool output, a repository file or a web page is an agent's, Orrery's or
 *   outside words, never a person's, so under any method it can only ever make a proposal.
 *
 * Reaching the pinned core, leaving memory and changing owner are never admission's: they need a
 * person whatever a method says.
 */
import type { OrreryConfig } from "../config.js";
import type { MemoryEntry, MemoryPlace } from "../model/memory.js";
import type { MemoryEvidence } from "./consolidate.js";
import type { MemorySessionPlace } from "./place.js";

/** The `auto` method's policy name, recorded on every admission it makes (`origin.policy`). */
export const MEMORY_ADMISSION_POLICY = "admission-v1";

/** At least this many different actions of the owner, for `auto` to admit a note. */
export const MEMORY_ADMISSION_MIN_SOURCES = 2;

export type MemoryAdmission = { readonly admit: true } | { readonly admit: false; readonly reason: string };

export interface MemoryAdmissionContext {
  /** Where the proposal was learned: its narrowest place is the repo when there is one. */
  readonly place: MemorySessionPlace;
  /** The record it was learned from, as consolidation was shown it: who said what, verified. */
  readonly evidence: readonly MemoryEvidence[];
  /**
   * Whom the record was learned for: the person, and the verified principal of the run that works
   * for them. A person's event names its principal; the request names the person it was made for.
   */
  readonly owner: { readonly person: string; readonly principal: string };
}

/** One way of deciding admission. A method that admits names the policy its admissions record. */
export interface MemoryAdmissionMethod {
  /** Recorded as `origin.policy` on each admission; absent for a method that never admits. */
  readonly policy?: string;
  decide(entry: MemoryEntry, context: MemoryAdmissionContext): MemoryAdmission | Promise<MemoryAdmission>;
}

/** The narrowest place a note learned at `place` can be kept. */
export function narrowestPlace(place: MemorySessionPlace): MemoryPlace {
  return place.repo !== undefined
    ? { kind: "repo", repo: place.repo }
    : { kind: "project", workspace: place.workspace };
}

const samePlace = (a: MemoryPlace, b: MemoryPlace): boolean =>
  a.kind === b.kind &&
  (a.kind === "everywhere" ||
    (a.kind === "project" && b.kind === "project" && a.workspace === b.workspace) ||
    (a.kind === "repo" && b.kind === "repo" && a.repo === b.repo));

/** Text as compared: case and spacing aside, and one final full stop. Nothing else is removed. */
const asTyped = (text: string): string => text.replace(/\s+/g, " ").trim().replace(/\.$/, "").trimEnd().toLowerCase();

/** The `auto` method's rules: whether `entry` may become active without a person, and if not, why. */
export function memoryAdmission(entry: MemoryEntry, context: MemoryAdmissionContext): MemoryAdmission {
  const wait = (reason: string): MemoryAdmission => ({ admit: false, reason });
  if (entry.status !== "proposed") return wait(`it is ${entry.status}, not a proposal`);
  if (entry.trust !== "inferred") return wait(`its trust is ${entry.trust}; only inferred notes are admitted`);
  if (entry.level !== "L1") return wait(`it is at ${entry.level}; only an L1 note is admitted`);
  if (entry.owner.kind !== "user") return wait("it is shared; only one person's own note is admitted");
  if (entry.owner.principal !== context.owner.person)
    return wait("it is not the note of the person its record was learned for");
  if (entry.visibility !== "private") return wait("it is shareable; only a private note is admitted");
  if (!samePlace(entry.place, narrowestPlace(context.place)))
    return wait("it is kept wider than the narrowest place it was learned at");
  if (entry.replaces !== undefined) return wait(`it would replace ${entry.replaces}; a person decides that`);
  if (entry.copyOf !== undefined || entry.supersedes.length > 0)
    return wait("it changes another note; a person decides that");
  if (entry.kind === "person") return wait("it is about a person; a person reviews those");

  const items = new Map<string, MemoryEvidence[]>();
  for (const item of context.evidence) items.set(item.id, [...(items.get(item.id) ?? []), item]);
  const note = asTyped(entry.text);
  const actions = new Set<string>();
  for (const source of entry.sources) {
    const found = items.get(source.ref) ?? [];
    if (found.length === 0) return wait(`source ${source.ref} is not in the record it was learned from`);
    if (found.length > 1) return wait(`source ${source.ref} is in the record more than once`);
    const item = found[0]!;
    if (item.origin !== "person") return wait(`source ${source.ref} is ${item.origin}'s words, not a person's`);
    const byOwner =
      item.kind === "request" ? item.actor === context.owner.person : item.actor === context.owner.principal;
    if (!byOwner)
      return wait(
        item.actor === undefined
          ? `source ${source.ref} names no verified person`
          : `source ${source.ref} is another person's action, not the note's owner's`,
      );
    if ((source.kind === "request") !== (item.kind === "request"))
      return wait(`source ${source.ref} is cited as ${source.kind}, but it is ${item.kind}`);
    if (!item.text.trim()) return wait(`source ${source.ref} holds no words the person typed`);
    if (asTyped(item.text) !== note)
      return wait(`what the person typed in ${source.ref} is not the note as worded; a person weighs the difference`);
    actions.add(item.id);
  }
  if (actions.size < MEMORY_ADMISSION_MIN_SOURCES)
    return wait(
      `it rests on ${actions.size} action${actions.size === 1 ? "" : "s"} of its owner; it needs ${MEMORY_ADMISSION_MIN_SOURCES}`,
    );
  return { admit: true };
}

/** A value of `memory.admission`: the name of one method below. */
export type MemoryAdmissionMethodName = NonNullable<OrreryConfig["memory"]>["admission"];

/**
 * The admission methods an owner may choose (`memory.admission`), exactly one per value the
 * configuration accepts. To offer another, add its value there and its method here.
 */
export const MEMORY_ADMISSION_METHODS = {
  ask: {
    decide: () => ({ admit: false, reason: "admission is set to ask: a person accepts every learned note" }),
  },
  auto: { policy: MEMORY_ADMISSION_POLICY, decide: memoryAdmission },
} as const satisfies Record<MemoryAdmissionMethodName, MemoryAdmissionMethod>;
