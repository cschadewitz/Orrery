/**
 * Admission (#1403, incubating flag `project-memory`; ADR 0012): whether a checked proposal may
 * become active without a person. Pure and deterministic, so the rule a person reads in the docs is
 * the rule applied, and a model cannot argue with it.
 *
 * A proposal is admitted only when every rule holds; the first that fails is the reason it waits
 * for a person instead:
 * - it is a proposal, `inferred` (learned, not said), and an L1 note;
 * - it is narrowest on both axes: the note of the person the record was learned for (`user`),
 *   private, at the narrowest place there is where it was learned (the repository when memory
 *   knows one, else the workspace);
 * - it changes nothing else: it names no note it would replace, copies none, supersedes none;
 * - it is not about a person (`kind: person`);
 * - it says exactly what that person said: it rests on at least two different actions of theirs in
 *   the record, and each of them, as typed, is the note's words and nothing else (case, spacing and
 *   punctuation aside, after at most leading words such as "No." or "Again:"), quoted as such. A
 *   paraphrase, a retraction after it ("… Just kidding."), a fragment that drops a qualifier
 *   ("…, except on Windows"), a sentence that negates or conditions it ("Don't …", "When …, …") or
 *   a quote that merely shares words with the note waits for a person. An item cited must be
 *   in the record exactly once, a person's (`origin: person`), with the verified actor of the note's
 *   owner (another person's words are never assigned to the owner), and hold typed words (a choice
 *   among a workflow's options with no note of their own holds none). Two actions with the same
 *   words count once, so a duplicate or a replay does not make a second.
 *   Text that came from tool output, a repository file or a web page is an agent's, ORCA's or
 *   outside words, never a person's, so it can only ever make a proposal.
 *
 * Reaching the pinned core, leaving memory and changing owner are never admission's: they need a
 * person whatever this says.
 */
import type { MemoryEntry, MemoryPlace } from "../model/memory.js";
import { memoryWords, type MemoryEvidence } from "./consolidate.js";
import type { MemorySessionPlace } from "./place.js";

/** The policy's name, recorded on every admission it makes (`origin.policy`). */
export const MEMORY_ADMISSION_POLICY = "admission-v1";

/** At least this many different actions of the owner, for a note to be admitted unreviewed. */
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

/** Words that may lead a correction without changing what it says ("No. …", "Again: …"). */
const LEADING = new Set(["no", "nope", "again", "please", "sorry", "actually", "reminder"]);

/**
 * Whether `text`, typed by a person, says exactly `note` (as words, case, spacing and punctuation
 * aside): all of it is the note, after at most leading words such as "No," or "Again:". Anything
 * else around the note (a condition, a qualifier, a negation, a retraction) is for a person to weigh.
 */
const saysExactly = (text: string, note: string): boolean => {
  const words = memoryWords(text).split(" ");
  for (let start = 0; start < words.length; start++) {
    if (words.slice(start).join(" ") === note) return true;
    if (!LEADING.has(words[start]!)) return false;
  }
  return false;
};

/** Whether `entry` may become active without a person, and if not, why. */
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
  const noteWords = memoryWords(entry.text);
  if (!noteWords) return wait("it holds no words");
  const actions = new Set<string>();
  const said = new Set<string>();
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
          : `source ${source.ref} is another person's words, not the note's owner's`,
      );
    if ((source.kind === "request") !== (item.kind === "request"))
      return wait(`source ${source.ref} is cited as ${source.kind}, but it is ${item.kind}`);
    const words = memoryWords(item.text);
    if (!words) return wait(`source ${source.ref} holds no words the person typed`);
    const quote = source.quote === undefined ? "" : memoryWords(source.quote);
    if (!quote) return wait(`source ${source.ref} is cited without a quote of the person's words`);
    if (!` ${words} `.includes(` ${quote} `)) return wait(`source ${source.ref} is quoted in words it does not hold`);
    if (quote !== noteWords)
      return wait(`the quote of source ${source.ref} is not the note's own words; a paraphrase is reviewed`);
    if (!saysExactly(item.text, noteWords))
      return wait(`source ${source.ref} says more than the note; a person weighs what else it says`);
    actions.add(item.id);
    said.add(words);
  }
  const distinct = Math.min(actions.size, said.size);
  if (distinct < MEMORY_ADMISSION_MIN_SOURCES)
    return wait(
      `it rests on ${distinct} different action${distinct === 1 ? "" : "s"} of its owner; it needs ${MEMORY_ADMISSION_MIN_SOURCES}`,
    );
  return { admit: true };
}
