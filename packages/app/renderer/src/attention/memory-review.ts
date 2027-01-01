/**
 * What Attention shows of project memory (#1403, experimental flag `project-memory`), in a plain
 * module with a plain test, like `items.ts`.
 *
 * Two things a person is asked about, both from `memory.digest`:
 *
 * - **Notes waiting for you.** Proposals consolidation learned (or an agent proposed) that no
 *   admission method made active. Each is answered here: accept as written, accept in your own
 *   words, or reject. They block no run, so they are below the waits and out of the count, like
 *   the failures.
 * - **Made active on its own.** What the `auto` admission method admitted in the period, each with
 *   whether it can still be undone. Empty under the default, `ask`.
 *
 * - **Suggested for the pinned core** (#1404). Notes read and confirmed often enough that the
 *   promotion policy would pin them, but pinning is a person's choice. Each is answered here: pin
 *   it, or not now (declined: it is not suggested again until later work confirms it once more).
 *   Both can be taken back, so neither asks to confirm.
 *
 * Orrery has no schedule of its own yet: the digest is read when this surface opens, and again when
 * memory changes. The surface says so rather than calling it weekly.
 */
import type { MemoryDigestResult, MemoryEntryView } from "@orrery/protocol";

export const MEMORY_DIGEST_METHOD = "memory.digest";
export const MEMORY_ANSWER_METHODS = ["memory.accept", "memory.reject", "memory.undo"] as const;
/** A pin suggestion's answers (#1404, protocol 2.20). */
export const MEMORY_PIN_ANSWER_METHODS = ["memory.pin", "memory.declinePin"] as const;

/** Said under the section, every time: the digest is made on open, not on a schedule. */
export const DIGEST_NOTE =
  "Orrery makes this digest when you open Attention and when memory changes. It has no weekly schedule yet.";

/** Whether the daemon offers the digest, and whether it takes answers to it. */
export function memoryReviewSupport(methods: readonly string[]): { read: boolean; answer: boolean; pin: boolean } {
  const read = methods.includes(MEMORY_DIGEST_METHOD);
  return {
    read,
    answer: read && MEMORY_ANSWER_METHODS.every((method) => methods.includes(method)),
    pin: read && MEMORY_PIN_ANSWER_METHODS.every((method) => methods.includes(method)),
  };
}

/** A pin suggestion in the digest: the note, why, and its counts. */
export type MemoryPinSuggestionItem = NonNullable<MemoryDigestResult["suggestions"]>[number];

/** An admission still in the digest: what it admitted, when, and whether undo still applies. */
export type MemoryAdmissionItem = MemoryDigestResult["admitted"][number];

/**
 * What accept sends. The person's own words only when they differ from the note as proposed
 * (spacing at the ends aside): the same words sent back would replace the note with itself and
 * record it as stated rather than confirmed.
 */
export function acceptParams(
  entry: Pick<MemoryEntryView, "id" | "text">,
  words?: string,
): { id: string; text?: string } {
  const text = words?.trim();
  return text && text !== entry.text.trim() ? { id: entry.id, text } : { id: entry.id };
}

/** What the person sees an entry as, in the card's eyebrow: its kind and where it applies. */
export function entryEyebrow(entry: Pick<MemoryEntryView, "kind" | "place" | "owner">): string {
  const where =
    entry.place.kind === "everywhere" ? "everywhere" : entry.place.kind === "repo" ? "this repository" : "this project";
  const whose = entry.owner.kind === "user" ? "yours" : "shared";
  return `${entry.kind} · ${whose} · ${where}`;
}

/** A source that names a coordinator thread and the call in it (`coordinatorSourceRef`, the engine). */
const COORDINATOR_SOURCE = /^thr_[0-9A-HJKMNP-TV-Z]{26}\//;

/** Why a note waits, in a sentence: who proposed it. Never a guess at why a policy passed it over. */
export function proposedBy(
  entry: Pick<MemoryEntryView, "origin" | "trust"> & { sources?: MemoryEntryView["sources"] | undefined },
): string {
  switch (entry.origin.kind) {
    case "agent":
      // The coordinator's proposals are inferred too, and cite its conversation, not a run (#2255).
      if (entry.sources?.some((source) => source.kind === "event" && COORDINATOR_SOURCE.test(source.ref)))
        return "Proposed by the coordinator in a conversation.";
      return entry.trust === "inferred" ? "Learned from a finished request." : "Proposed by an agent.";
    case "person":
      return "Proposed by someone without their own memory here.";
    case "policy":
      return "Proposed by a policy.";
    default:
      return "Proposed by Orrery.";
  }
}

/** The digest's waiting notes and admissions, oldest first as the daemon gives them. */
export function reviewItems(digest: MemoryDigestResult | undefined): {
  waiting: readonly MemoryEntryView[];
  admitted: readonly MemoryAdmissionItem[];
  /** Absent from a daemon before 2.20, which suggests nothing. */
  suggestions: readonly MemoryPinSuggestionItem[] | undefined;
  /** Why the daemon could not say what to suggest, when it could not. */
  suggestionsUnknown: string | undefined;
} {
  return {
    waiting: digest?.waiting ?? [],
    admitted: digest?.admitted ?? [],
    suggestions: digest?.suggestions,
    suggestionsUnknown: digest?.suggestionsUnknown,
  };
}
