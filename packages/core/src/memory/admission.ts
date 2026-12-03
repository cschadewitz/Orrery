/**
 * Admission (#1403, incubating flag `project-memory`; ADR 0012): whether a checked proposal may
 * become active without a person. Pure and deterministic, so the rule a person reads in the docs is
 * the rule applied, and a model cannot argue with it.
 *
 * A proposal is admitted only when every rule holds; the first that fails is the reason it waits
 * for a person instead:
 * - it is a proposal, `inferred` (learned, not said), and an L1 note;
 * - it is narrowest on both axes: one person's own note (`user`), private, at the narrowest place
 *   there is where it was learned (the repository when memory knows one, else the workspace);
 * - it changes nothing else: it names no note it would replace, copies none, supersedes none;
 * - it is not about a person (`kind: person`);
 * - it rests on at least two different events of the record it was learned from, and every one of
 *   its sources is a person's own words there (`origin: person`). Text that came from tool
 *   output, a repository file or a web page is an agent's, ORCA's or outside words, never a
 *   person's, so it can only ever make a proposal.
 *
 * Reaching the pinned core, leaving memory and changing owner are never admission's: they need a
 * person whatever this says.
 */
import type { MemoryEntry, MemoryPlace } from "../model/memory.js";
import type { MemoryEvidenceOrigin } from "./consolidate.js";
import type { MemorySessionPlace } from "./place.js";

/** The policy's name, recorded on every admission it makes (`origin.policy`). */
export const MEMORY_ADMISSION_POLICY = "admission-v1";

/** At least this many different person-origin events, for a note to be admitted unreviewed. */
export const MEMORY_ADMISSION_MIN_SOURCES = 2;

export type MemoryAdmission = { readonly admit: true } | { readonly admit: false; readonly reason: string };

export interface MemoryAdmissionContext {
  /** Where the proposal was learned: its narrowest place is the repo when there is one. */
  readonly place: MemorySessionPlace;
  /** Whose words each item of the record holds, by the id a source cites. */
  readonly origins: ReadonlyMap<string, MemoryEvidenceOrigin>;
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

/** Whether `entry` may become active without a person, and if not, why. */
export function memoryAdmission(entry: MemoryEntry, context: MemoryAdmissionContext): MemoryAdmission {
  const wait = (reason: string): MemoryAdmission => ({ admit: false, reason });
  if (entry.status !== "proposed") return wait(`it is ${entry.status}, not a proposal`);
  if (entry.trust !== "inferred") return wait(`its trust is ${entry.trust}; only inferred notes are admitted`);
  if (entry.level !== "L1") return wait(`it is at ${entry.level}; only an L1 note is admitted`);
  if (entry.owner.kind !== "user") return wait("it is shared; only one person's own note is admitted");
  if (entry.visibility !== "private") return wait("it is shareable; only a private note is admitted");
  if (!samePlace(entry.place, narrowestPlace(context.place)))
    return wait("it is kept wider than the narrowest place it was learned at");
  if (entry.replaces !== undefined) return wait(`it would replace ${entry.replaces}; a person decides that`);
  if (entry.copyOf !== undefined || entry.supersedes.length > 0)
    return wait("it changes another note; a person decides that");
  if (entry.kind === "person") return wait("it is about a person; a person reviews those");
  const refs = new Set<string>();
  for (const source of entry.sources) {
    const origin = context.origins.get(source.ref);
    if (origin !== "person")
      return wait(
        `source ${source.ref} is ${origin === undefined ? "not in the record it was learned from" : `${origin}'s words`}, not a person's`,
      );
    refs.add(source.ref);
  }
  if (refs.size < MEMORY_ADMISSION_MIN_SOURCES)
    return wait(
      `it rests on ${refs.size} of a person's words; it needs ${MEMORY_ADMISSION_MIN_SOURCES} different ones`,
    );
  return { admit: true };
}
