/**
 * Project memory (#1387, experimental flag `project-memory`): what Orrery learned across requests
 * that no plan, run or artifact already answers. A preference, a convention, a lesson, a note
 * about a person, the rationale behind a choice, or context.
 *
 * An entry has a scope on two axes (ADR 0012): an **owner** (shared, or one user) and a
 * **place** (everywhere, one project, one repository). Whether an entry may reach a session is
 * decided by `memoryInScope` (memory/scope.ts) when memory is read, never by where it is stored.
 *
 * Everything here is data (zod schemas). Behaviour lives in `memory/*`. Nothing outside those
 * files reads this model yet: the store (#1394), service (#1395) and brief (#1396) arrive later,
 * each behind the flag.
 */
import { z } from "zod";

/** What an entry is about. */
export const MemoryKindSchema = z.enum(["preference", "convention", "lesson", "person", "rationale", "context"]);
export type MemoryKind = z.infer<typeof MemoryKindSchema>;

/**
 * Who an entry belongs to. `shared` entries are the project's; a `user` entry is one
 * principal's own and reaches only runs that work for that principal. Stored on every entry
 * from the first version, so per-person memory is additive later (today the service writes user
 * entries for the daemon owner only, #1395).
 */
export const MemoryOwnerSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("shared") }),
  z.object({ kind: z.literal("user"), principal: z.string().min(1) }),
]);
export type MemoryOwner = z.infer<typeof MemoryOwnerSchema>;

/**
 * Where an entry applies.
 * - `everywhere`: every session (of the owner, for a user entry).
 * - `project`: one Orrery workspace, by its workspace identity (the UUID the store keeps in
 *   `workspace-identity/id`; packages/store/src/workspace-identity.ts). Not a path: a moved
 *   checkout keeps its memory, a copied store is told apart by renewing its identity.
 * - `repo`: one repository, by the identity `repoIdentity` (memory/place.ts) derives from the
 *   remote a workspace's checkout fetches from. The same repository in two workspaces shares
 *   repo entries.
 */
export const MemoryPlaceSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("everywhere") }),
  z.object({ kind: z.literal("project"), workspace: z.string().min(1) }),
  z.object({ kind: z.literal("repo"), repo: z.string().min(1) }),
]);
export type MemoryPlace = z.infer<typeof MemoryPlaceSchema>;
export type MemoryPlaceKind = MemoryPlace["kind"];
/** Narrowest first: a user's own entry at a narrower place wins over a wider one on the same topic. */
export const MEMORY_PLACE_PRECEDENCE: readonly MemoryPlaceKind[] = ["repo", "project", "everywhere"];

/** How much an entry is believed: a person said it, a person confirmed it, or it was inferred. */
export const MemoryTrustSchema = z.enum(["stated", "confirmed", "inferred"]);
export type MemoryTrust = z.infer<typeof MemoryTrustSchema>;

/**
 * The rung of the promotion ladder an entry holds (ADR 0012). L0 (the record and marks) is not
 * an entry, and L4 leaves memory for a rule, a workflow step or `AGENTS.md`, so an entry is one
 * of L1 note, L2 topic page, L3 pinned core. Level is separate from trust.
 */
export const MemoryLevelSchema = z.enum(["L1", "L2", "L3"]);
export type MemoryLevel = z.infer<typeof MemoryLevelSchema>;

export const MemoryStatusSchema = z.enum(["proposed", "active", "stale", "superseded"]);
export type MemoryStatus = z.infer<typeof MemoryStatusSchema>;

/** `private` never leaves Orrery (no `AGENTS.md`, no export); `shareable` may. */
export const MemoryVisibilitySchema = z.enum(["private", "shareable"]);
export type MemoryVisibility = z.infer<typeof MemoryVisibilitySchema>;

/**
 * What an entry was learned from. No source, no entry. `ref` is the record's id (a run, an
 * event, an artifact, a request, a plan journal entry, another memory entry) or, for a
 * `statement`, the principal who said it. `quote` is a short verbatim excerpt.
 */
export const MemorySourceSchema = z.object({
  kind: z.enum(["run", "event", "artifact", "request", "plan-event", "statement", "entry"]),
  ref: z.string().min(1),
  quote: z.string().optional(),
  at: z.string().optional(),
});
export type MemorySource = z.infer<typeof MemorySourceSchema>;

/**
 * Who made a change: a person (by principal), an agent, a named policy, or Orrery itself.
 * Recorded on every entry and journal event. A move to L3 needs a `person` or a `policy` that
 * names itself.
 */
export const MemoryOriginSchema = z.object({
  kind: z.enum(["person", "agent", "policy", "system"]),
  /** The principal for a person, the agent id for an agent. */
  actor: z.string().optional(),
  /** The policy's name, for `kind: policy`. */
  policy: z.string().optional(),
  runId: z.string().optional(),
});
export type MemoryOrigin = z.infer<typeof MemoryOriginSchema>;

/** A topic key: kebab-case. Entries on one topic are compared for precedence and conflicts. */
export const MemoryTopicSchema = z
  .string()
  .max(64)
  .regex(/^[a-z0-9]+(?:-[a-z0-9]+)*$/, "a memory topic is kebab-case");

export const MemoryEntrySchema = z.object({
  /** `mem_…`. */
  id: z.string().min(1),
  kind: MemoryKindSchema,
  owner: MemoryOwnerSchema,
  place: MemoryPlaceSchema,
  /** What is remembered, as it would be told to an agent. */
  text: z.string().min(1),
  why: z.string().optional(),
  /**
   * What the entry is about, when it can be compared with others (`test-runner`, `commit-style`).
   * Entries without a topic never override or conflict with anything.
   */
  topic: MemoryTopicSchema.optional(),
  sources: z.array(MemorySourceSchema).min(1, "a memory entry needs at least one source"),
  trust: MemoryTrustSchema,
  level: MemoryLevelSchema.default("L1"),
  status: MemoryStatusSchema.default("proposed"),
  visibility: MemoryVisibilitySchema.default("private"),
  validFrom: z.string(),
  lastConfirmed: z.string().optional(),
  /** Entries this one replaced. */
  supersedes: z.array(z.string()).default([]),
  /**
   * For a proposal only: the entry it would replace once accepted (#1402: consolidation's
   * `update` and `supersede`). Proposing a replacement changes nothing; accepting it does (#1403).
   */
  replaces: z.string().optional(),
  /** Set by the journal when another entry replaces this one. */
  supersededBy: z.string().optional(),
  /** The entry this one is a linked copy of (a scope change copies, never moves). */
  copyOf: z.string().optional(),
  /** Linked copies of this entry, kept by the journal. */
  copies: z.array(z.string()).default([]),
  origin: MemoryOriginSchema,
  createdAt: z.string(),
  updatedAt: z.string(),
});
export type MemoryEntry = z.infer<typeof MemoryEntrySchema>;
export type MemoryEntryInput = z.input<typeof MemoryEntrySchema>;

/** `private` is stricter than `shareable`. */
export const moreOrEquallyPrivate = (copy: MemoryVisibility, original: MemoryVisibility): boolean =>
  original === "shareable" || copy === "private";

export const sameOwner = (a: MemoryOwner, b: MemoryOwner): boolean =>
  a.kind === b.kind && (a.kind === "shared" || a.principal === (b as { principal: string }).principal);

export const samePlace = (a: MemoryPlace, b: MemoryPlace): boolean => {
  if (a.kind !== b.kind) return false;
  if (a.kind === "project") return a.workspace === (b as { workspace: string }).workspace;
  if (a.kind === "repo") return a.repo === (b as { repo: string }).repo;
  return true;
};
