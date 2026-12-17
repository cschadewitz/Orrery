/**
 * Consolidation (#1402, experimental flag `project-memory`; ADR 0012): turning what happened in a
 * request into proposed notes, with every proposal checked against the record before it is kept.
 *
 * Two pure halves, both deterministic:
 *
 * - `memoryEvidence` reads a request's record (the request itself and the events of its runs)
 *   into the bounded evidence a consolidator is shown: what people answered and wrote, what
 *   agents marked, which steps failed, which decisions and artifacts were made or refused. Each
 *   item keeps the id it can be cited by and says whose words it holds (`origin`). Agent
 *   transcripts and tool output are not evidence: they hold repository and web text anyone can
 *   plant.
 * - `checkConsolidation` checks what the consolidator answered. The consolidator reads tool
 *   output and repository text, so it can be steered; this check cannot. A candidate is kept only
 *   when every event it cites is in the evidence it was shown, is of the kind it claims, and
 *   every quote it gives appears verbatim in that event's own words. So a statement planted in a
 *   repository file cannot be passed off as something a person said: no person's event holds it.
 *   A kept candidate is reconciled with the notes the reader already has: one that repeats an
 *   active note confirms it and adds nothing, and one that repeats any other note is dropped.
 *
 * What survives is still only a proposal: `MemoryService.consolidate` writes it as one, and
 * whether it becomes active is the admission policy's (#1403).
 */
import { z } from "zod";
import type { OrreryEvent } from "../events/events.js";
import {
  MemoryKindSchema,
  MemoryTopicSchema,
  type MemoryEntry,
  type MemoryKind,
  type MemorySource,
} from "../model/memory.js";
import type { Request } from "../model/request.js";

/** The event types consolidation reads. Everything else (transcripts, tool output) is left out. */
export const MEMORY_EVIDENCE_TYPES = [
  "human.requested",
  "human.answered",
  "step.effect.reviewed",
  "agent.memory.marked",
  "step.failed",
  "decision.resolved",
  "artifact.rejected",
  "plan.signals.rejected",
] as const satisfies readonly OrreryEvent["type"][];

/** The longest text one item of evidence keeps. */
export const MEMORY_EVIDENCE_ITEM_CHARS = 1_000;
/** The default and largest amount of evidence one consolidation is shown, in characters. */
export const MEMORY_EVIDENCE_CHARS = 24_000;
export const MEMORY_EVIDENCE_MAX_CHARS = 100_000;
/** The most candidates one consolidation may answer; the rest are dropped. */
export const MEMORY_CONSOLIDATION_MAX_CANDIDATES = 20;

/**
 * Whose words an item holds. `person`: a person typed them (an answer's note or free text, a
 * review note, a request written by hand). `agent`: an agent (a mark, a question it asked).
 * `system`: Orrery or a workflow (a failure, a decision, a refusal, a gate's question).
 * `external`: text from elsewhere (a request taken from an issue or another tool).
 */
export type MemoryEvidenceOrigin = "person" | "agent" | "system" | "external";

export interface MemoryEvidence {
  /** What it is cited by: the event's id, or the request's for the request itself. */
  readonly id: string;
  /** The event's type, or `request`. */
  readonly kind: string;
  readonly origin: MemoryEvidenceOrigin;
  readonly at: string;
  readonly runId?: string;
  /** The principal who answered or reviewed, for a person's event that records one. */
  readonly actor?: string;
  /** The item's own words, verbatim, at most `MEMORY_EVIDENCE_ITEM_CHARS`. Quotes are checked against this alone. */
  readonly text: string;
  /** What it was about (the question answered, the choice made), never quotable. */
  readonly context?: string;
}

export interface MemoryEvidenceResult {
  /** Oldest first. */
  readonly items: readonly MemoryEvidence[];
  /** Items left out over the size bound. */
  readonly omitted: number;
  /**
   * The request and every item of its record, bound or not, as one stable string: the same
   * record gives the same key, and any new event gives another (#1402: a journal takes a key once).
   */
  readonly key: string;
}

const clip = (text: string, max = MEMORY_EVIDENCE_ITEM_CHARS): string =>
  text.length > max ? text.slice(0, max) : text;
const size = (item: MemoryEvidence) => item.text.length + (item.context?.length ?? 0) + 64;

/**
 * The evidence of a request: `request` (its title and body: a person's words only when it was
 * written by hand in Orrery and `requestBy` names the verified person who started its run) and `events`, the events of its runs (any order; other types are
 * ignored). Bounded by `maxChars`: a person's words are kept first, then agents', then the rest,
 * each oldest first, and what does not fit is counted in `omitted`.
 */
export function memoryEvidence(
  input: {
    readonly request?: Request | undefined;
    /** The person the request's run works for, from its sealed actor; absent: nobody verified. */
    readonly requestBy?: string | undefined;
    readonly events: readonly OrreryEvent[];
  },
  options: { readonly maxChars?: number } = {},
): MemoryEvidenceResult {
  const maxChars = Math.min(options.maxChars ?? MEMORY_EVIDENCE_CHARS, MEMORY_EVIDENCE_MAX_CHARS);
  const all: MemoryEvidence[] = [];
  const { request } = input;
  if (request)
    all.push({
      id: request.id,
      kind: "request",
      origin: request.source.kind === "manual" && input.requestBy !== undefined ? "person" : "external",
      ...(request.source.kind === "manual" && input.requestBy !== undefined ? { actor: input.requestBy } : {}),
      at: request.createdAt,
      text: clip(`${request.title}\n\n${request.body}`.trim()),
    });
  const questions = new Map<string, Extract<OrreryEvent, { type: "human.requested" }>>();
  for (const event of input.events)
    if (event.type === "human.requested") questions.set(`${event.runId}\0${event.payload.requestId}`, event);
  for (const event of input.events) {
    const item = evidenceOf(event, questions);
    if (item) all.push(item);
  }
  const chronological = (a: MemoryEvidence, b: MemoryEvidence) =>
    a.at < b.at ? -1 : a.at > b.at ? 1 : a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  const priority: MemoryEvidenceOrigin[] = ["person", "agent", "external", "system"];
  const ranked = [...all].sort(
    (a, b) => priority.indexOf(a.origin) - priority.indexOf(b.origin) || chronological(a, b),
  );
  const kept: MemoryEvidence[] = [];
  let used = 0;
  for (const item of ranked) {
    if (used + size(item) > maxChars) continue;
    used += size(item);
    kept.push(item);
  }
  const key = `${request?.id ?? "-"}:${all.length}:${digest(
    all
      .map((item) => `${item.kind}\0${item.id}`)
      .sort()
      .join("\n"),
  )}`;
  return { items: kept.sort(chronological), omitted: all.length - kept.length, key };
}

/** A 64-bit FNV-1a digest of `text`, in hex: stable everywhere, no platform crypto needed. */
function digest(text: string): string {
  let hash = 0xcbf29ce484222325n;
  for (const byte of new TextEncoder().encode(text))
    hash = ((hash ^ BigInt(byte)) * 0x100000001b3n) & 0xffffffffffffffffn;
  return hash.toString(16).padStart(16, "0");
}

function evidenceOf(
  event: OrreryEvent,
  questions: ReadonlyMap<string, Extract<OrreryEvent, { type: "human.requested" }>>,
): MemoryEvidence | undefined {
  const base = { id: event.id, kind: event.type, at: event.at, runId: event.runId };
  switch (event.type) {
    case "human.answered": {
      const { answer, note, actor } = event.payload;
      const asked = questions.get(`${event.runId}\0${event.payload.requestId}`);
      const options = asked?.payload.options ?? [];
      const chosen = options.find((option) => option.id === answer);
      // With options the answer is a choice the workflow wrote; without, it is the person's text.
      const typed = options.length ? (note ?? "") : [answer, note].filter((part) => part).join("\n");
      const context = [
        asked ? `Asked: ${clip(asked.payload.question, 300)}` : undefined,
        options.length ? `Chose: ${clip(chosen?.label ?? answer, 100)}` : undefined,
      ].filter((part) => part !== undefined);
      // A person's words only with a verified actor and the question it answers: an unattended
      // default or a legacy answer records neither, and its text is context, never quotable.
      if (!actor || !asked)
        return {
          ...base,
          origin: "system",
          text: "",
          context: clip(
            [...context, typed ? `Answered, by no verified person: ${typed}` : "Answered, by no verified person"].join(
              "\n",
            ),
          ),
        };
      return {
        ...base,
        origin: "person",
        actor: actor.principalId,
        text: clip(typed),
        ...(context.length ? { context: context.join("\n") } : {}),
      };
    }
    case "step.effect.reviewed": {
      const { actor, note, decision } = event.payload;
      if (!actor)
        return {
          ...base,
          origin: "system",
          text: "",
          context: clip(`Reviewed a step's effect, by no verified person: ${decision}${note ? `: ${note}` : ""}`),
        };
      return {
        ...base,
        origin: "person",
        actor: actor.principalId,
        text: clip(note ?? ""),
        context: `Reviewed a step's effect: ${decision}`,
      };
    }
    case "human.requested":
      return {
        ...base,
        origin: event.payload.agent ? "agent" : "system",
        text: clip(event.payload.question),
        context: `Asked a person (${event.payload.kind})`,
      };
    case "agent.memory.marked":
      return {
        ...base,
        origin: "agent",
        text: clip([event.payload.label, event.payload.line].filter((part) => part).join("\n")),
      };
    case "step.failed":
      return {
        ...base,
        origin: "system",
        text: clip(`${event.payload.error.code}: ${event.payload.error.message}`),
        ...(event.payload.willRetry ? { context: "retried" } : {}),
      };
    case "decision.resolved":
      return {
        ...base,
        origin: "system",
        text: clip(`chose ${event.payload.choice}`),
        context: `Decided by ${clip(event.payload.source, 100)}`,
      };
    case "artifact.rejected":
      return {
        ...base,
        origin: "system",
        text: clip(event.payload.reason),
        context: `Refused the ${clip(event.payload.kind, 100)} deliverable`,
      };
    case "plan.signals.rejected":
      return {
        ...base,
        origin: "system",
        text: clip(event.payload.issues.join("\n")),
        context: "Refused plan signals",
      };
    default:
      return undefined;
  }
}

/** One event a candidate cites, as it claims it: its id, its kind, and optionally a verbatim quote. */
export const ConsolidationCitationSchema = z
  .object({
    event: z.string().min(1).max(128),
    kind: z.string().min(1).max(64),
    quote: z.string().min(1).max(500).optional(),
  })
  .strict();

const citations = z.array(ConsolidationCitationSchema).min(1).max(10);
const note = {
  kind: MemoryKindSchema,
  text: z.string().trim().min(1).max(1_000),
  why: z.string().trim().min(1).max(1_000).optional(),
  topic: MemoryTopicSchema.optional(),
  citations,
};

/**
 * What a consolidator answers for one candidate: `add` a new note; `update` an existing note it
 * refines, or `supersede` one the record contradicts (each a proposed replacement for `entry`);
 * or `confirm` that an existing note still holds. Nothing worth keeping is no candidate at all.
 */
export const ConsolidationCandidateSchema = z.discriminatedUnion("action", [
  z.object({ action: z.literal("add"), ...note }).strict(),
  z.object({ action: z.literal("update"), entry: z.string().min(1).max(128), ...note }).strict(),
  z.object({ action: z.literal("supersede"), entry: z.string().min(1).max(128), ...note }).strict(),
  z.object({ action: z.literal("confirm"), entry: z.string().min(1).max(128), citations }).strict(),
]);
export type ConsolidationCandidate = z.infer<typeof ConsolidationCandidateSchema>;

/** A candidate that checked out, with its citations made into sources. */
export type CheckedCandidate =
  | {
      readonly action: "add" | "update" | "supersede";
      readonly index: number;
      readonly kind: MemoryKind;
      readonly text: string;
      readonly why?: string;
      readonly topic?: string;
      /** The note it would replace, for `update` and `supersede`. */
      readonly entry?: string;
      readonly sources: readonly MemorySource[];
    }
  | {
      readonly action: "confirm";
      readonly index: number;
      readonly entry: string;
      readonly sources: readonly MemorySource[];
    };

export interface DroppedCandidate {
  readonly index: number;
  readonly reason: string;
}

export interface ConsolidationCheck {
  readonly kept: readonly CheckedCandidate[];
  readonly dropped: readonly DroppedCandidate[];
}

export interface ConsolidationCheckOptions {
  /**
   * Whether `entry` is kept in the journal a consolidation writes to, so it may be replaced or
   * confirmed there (#1402: one consolidation is one write to one journal). Default: every entry.
   * A repeat of an entry kept elsewhere adds nothing and confirms nothing.
   */
  readonly writable?: (entry: MemoryEntry) => boolean;
}

const spaced = (text: string) => text.replace(/\s+/g, " ").trim();
/** Two notes say the same when their words do, whatever the case, spacing and punctuation. */
const sameWords = (text: string) => (text.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? []).join(" ");

/**
 * Check a consolidator's `candidates` (its answer, untrusted) against the `evidence` it was shown
 * and the `entries` its reader may see (any status). Every candidate is either kept, possibly
 * reconciled into a `confirm`, or dropped with the reason.
 */
export function checkConsolidation(
  candidates: unknown,
  evidence: readonly MemoryEvidence[],
  entries: readonly MemoryEntry[],
  options: ConsolidationCheckOptions = {},
): ConsolidationCheck {
  if (!Array.isArray(candidates))
    return { kept: [], dropped: [{ index: 0, reason: "the answer holds no list of candidates" }] };
  const byId = new Map(evidence.map((item) => [item.id, item]));
  const live = entries.filter((entry) => entry.status !== "superseded");
  const entryById = new Map(live.map((entry) => [entry.id, entry]));
  const kept: CheckedCandidate[] = [];
  const dropped: DroppedCandidate[] = [];
  const said = new Map<string, number>();
  const confirmed = new Map<string, number>();
  const drop = (index: number, reason: string): void => {
    dropped.push({ index, reason });
  };

  candidates.forEach((raw: unknown, index) => {
    if (index >= MEMORY_CONSOLIDATION_MAX_CANDIDATES)
      return drop(index, `over the limit of ${MEMORY_CONSOLIDATION_MAX_CANDIDATES} candidates`);
    const parsed = ConsolidationCandidateSchema.safeParse(raw);
    if (!parsed.success) {
      const issue = parsed.error.issues[0]!;
      return drop(index, `malformed: ${issue.path.join(".") || "candidate"}: ${issue.message}`);
    }
    const candidate = parsed.data;

    const sources: MemorySource[] = [];
    const cited = new Set<string>();
    for (const citation of candidate.citations) {
      if (cited.has(citation.event)) return drop(index, `cites ${citation.event} twice`);
      cited.add(citation.event);
      const item = byId.get(citation.event);
      if (!item) return drop(index, `cites ${citation.event}, which is not in the record it was shown`);
      if (item.kind !== citation.kind)
        return drop(index, `cites ${citation.event} as ${citation.kind}, but it is ${item.kind}`);
      if (citation.quote !== undefined && !spaced(item.text).includes(spaced(citation.quote)))
        return drop(index, `quotes words that are not in ${citation.event}`);
      sources.push({
        kind: item.kind === "request" ? "request" : "event",
        ref: item.id,
        ...(citation.quote !== undefined ? { quote: spaced(citation.quote) } : {}),
        at: item.at,
      });
    }

    const confirm = (entry: MemoryEntry, why: string): void => {
      if (entry.status !== "active") return drop(index, `${why} ${entry.id}, which is ${entry.status}`);
      if (options.writable && !options.writable(entry))
        return drop(index, `${why} ${entry.id}, which is kept where this consolidation does not write`);
      const first = confirmed.get(entry.id);
      if (first !== undefined) return drop(index, `confirms ${entry.id} again, as candidate ${first} did`);
      confirmed.set(entry.id, index);
      kept.push({ action: "confirm", index, entry: entry.id, sources });
    };

    if (candidate.action === "confirm") {
      const target = entryById.get(candidate.entry);
      if (!target) return drop(index, `names ${candidate.entry}, which is not a note its reader has`);
      return confirm(target, "confirms");
    }

    const words = sameWords(candidate.text);
    let target: MemoryEntry | undefined;
    if (candidate.action !== "add") {
      target = entryById.get(candidate.entry);
      if (!target) return drop(index, `names ${candidate.entry}, which is not a note its reader has`);
      if (target.status !== "active" && target.status !== "stale")
        return drop(index, `would replace ${target.id}, which is ${target.status}`);
      if (options.writable && !options.writable(target))
        return drop(index, `would replace ${target.id}, which is kept where this consolidation does not write`);
      if (sameWords(target.text) === words) return confirm(target, "repeats");
    }
    // Reconcile before adding: the same words as a note the reader has confirm it, or add nothing.
    const duplicate = live.find((entry) => entry.id !== target?.id && sameWords(entry.text) === words);
    if (duplicate) {
      if (duplicate.status === "active") return confirm(duplicate, "repeats");
      return drop(index, `repeats ${duplicate.id}, which is ${duplicate.status}`);
    }
    const repeated = said.get(words);
    if (repeated !== undefined) return drop(index, `repeats candidate ${repeated}`);
    said.set(words, index);
    kept.push({
      action: candidate.action,
      index,
      kind: candidate.kind,
      text: candidate.text,
      ...(candidate.why !== undefined ? { why: candidate.why } : {}),
      ...(candidate.topic !== undefined ? { topic: candidate.topic } : {}),
      ...(target ? { entry: target.id } : {}),
      sources,
    });
  });
  return { kept, dropped };
}
