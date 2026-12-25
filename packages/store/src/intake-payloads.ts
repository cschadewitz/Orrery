/**
 * Protected payloads for the intake journal (#450; feedback triggers #1852, experimental flag
 * `feedback-triggers`): the reviewer's text, which the journal never holds.
 *
 * - **Content-addressed.** A payload's name is its content digest, the same digest the journal
 *   records (`feedbackContentDigest`: SHA-256 of the canonical payload). Writing it again is a
 *   no-op; two observations with the same content share one file.
 * - **Protected.** Each payload is an authenticated, encrypted, owner-only, write-once record
 *   (`protected-file.ts`), synced with its directory before `put` resolves.
 * - **Read for an event, not for a name.** `get` takes the journal event the payload belongs to.
 *   Its repository and content digest (what the journal recorded) must be the ones `payloadRef`
 *   names, or the read is refused before anything is opened; what is decrypted must then have that
 *   digest and be that event's feedback (kind, id, review state, parent review). A reference alone
 *   proves nothing.
 * - **Matched at the write.** `observeWithPayload` refuses a payload that is not the observation's
 *   own feedback: same kind and id, and for a review the same state, for an inline comment the
 *   same parent review.
 * - **Bounded.** A payload is at most `INTAKE_PAYLOAD_MAX_BYTES` as canonical JSON, the batch bound:
 *   one that could never fit in a batch is refused before anything is written.
 * - **Order.** `observeWithPayload` writes the payload first, then the journal record. A crash
 *   between them leaves an orphan payload (harmless: nothing names it, and the next scan names it
 *   again); a crash after the record leaves a record the next scan finds already present. The
 *   checkpoint is the caller's last write, after every record its scan made.
 *
 * Files: `<store>/intake-payloads/github-<repositoryId>/<hex>.json` on every durable backend.
 */
import { join } from "node:path";
import { z } from "zod";
import {
  FeedbackReviewStateSchema,
  GitHubNumericIdSchema,
  OrreryError,
  type FeedbackDigest,
  type FeedbackEvent,
} from "@orrery/core";
import {
  intakeInboxId,
  type IntakeJournal,
  type IntakeObservation,
  type IntakeWriteOptions,
} from "./intake-journal.js";
import { readPrivateJson, writePrivateJson } from "./protected-file.js";
import { documentVersion } from "./store-contracts.js";

export const INTAKE_PAYLOAD_DIR = "intake-payloads";
/** The largest payload, as canonical JSON: the batch bound (docs/feedback-triggers.md). */
export const INTAKE_PAYLOAD_MAX_BYTES = 64 * 1024;

const Id = GitHubNumericIdSchema;
/** A provider allows a body of 65,536 characters; the byte bound below is what decides. */
const Body = z.string().max(65_536);

/** The feedback itself, per kind: what the content digest is over. */
export const FeedbackPayloadSchema = z.discriminatedUnion("kind", [
  z.strictObject({ kind: z.literal("review"), nativeId: Id, state: FeedbackReviewStateSchema, body: Body }),
  z.strictObject({
    kind: z.literal("review_comment"),
    nativeId: Id,
    reviewId: Id.nullable(),
    inReplyToId: Id.optional(),
    path: z.string().min(1).max(4096),
    line: z.number().int().nullable(),
    body: Body,
  }),
  z.strictObject({ kind: z.literal("issue_comment"), nativeId: Id, body: Body }),
]);
export type FeedbackPayload = z.infer<typeof FeedbackPayloadSchema>;

/** SHA-256 of the payload's canonical JSON (sorted keys): the journal's `contentDigest`. */
export function feedbackContentDigest(payload: FeedbackPayload): FeedbackDigest {
  return `sha256:${documentVersion(payload)}`;
}

/** `github-<repositoryId>/<hex>`: what the journal records as `payloadRef`. */
const REF = /^github-(\d+)\/([0-9a-f]{64})$/;

function invalid(reason: string, message: string, details: Record<string, unknown> = {}): OrreryError {
  return new OrreryError("INBOX_INVALID", message, { reason, ...details });
}

function checked(payload: FeedbackPayload): { payload: FeedbackPayload; digest: FeedbackDigest; bytes: number } {
  const parsed = FeedbackPayloadSchema.safeParse(payload);
  if (!parsed.success) throw invalid("payload", "a feedback payload does not match its schema");
  const bytes = Buffer.byteLength(JSON.stringify(parsed.data));
  if (bytes > INTAKE_PAYLOAD_MAX_BYTES)
    throw invalid("payload-too-large", `a feedback payload of ${bytes} bytes is over the bound`, {
      bytes,
      max: INTAKE_PAYLOAD_MAX_BYTES,
    });
  return { payload: parsed.data, digest: feedbackContentDigest(parsed.data), bytes };
}

/** What a payload is read for: the journal event that names it, as the journal returned it. */
export type IntakePayloadOwner = Pick<
  FeedbackEvent,
  "source" | "kind" | "nativeId" | "contentDigest" | "payloadRef" | "reviewId" | "reviewState"
>;

export interface IntakePayloadStore {
  /** Write `payload` for `repositoryId`, durably, once. */
  put(
    repositoryId: number,
    payload: FeedbackPayload,
  ): Promise<{ payloadRef: string; contentDigest: FeedbackDigest; fresh: boolean }>;
  /**
   * The payload of `event`: refused (`INBOX_INVALID`) unless its `payloadRef` names the event's own
   * repository and content digest, checked before anything is opened, and unless what is read has
   * that digest and is that event's feedback. Undefined when the payload is not there.
   */
  get(event: IntakePayloadOwner): Promise<FeedbackPayload | undefined>;
}

/**
 * Whether `payload` is the feedback `observation` describes: the same kind and id, and the fields
 * the journal records about it, the review's state and an inline comment's parent review.
 */
function belongsTo(
  payload: FeedbackPayload,
  observation: Pick<FeedbackEvent, "kind" | "nativeId" | "reviewId" | "reviewState">,
): boolean {
  if (payload.kind !== observation.kind || payload.nativeId !== observation.nativeId) return false;
  if (payload.kind === "review") return payload.state === observation.reviewState;
  if (payload.kind === "review_comment") return payload.reviewId !== null && payload.reviewId === observation.reviewId;
  return observation.reviewId === undefined && observation.reviewState === undefined;
}

/** The checks `get` makes before it opens anything: the reference is the event's own. */
function expected(event: IntakePayloadOwner): { repositoryId: number; hex: string; payloadRef: string } {
  if (event.payloadRef === undefined) throw invalid("payload-ref", "the event names no payload");
  const { repositoryId, hex } = parseRef(event.payloadRef);
  if (repositoryId !== event.source.repositoryId)
    throw invalid("payload-ref", "the payload reference names another repository than its event");
  if (`sha256:${hex}` !== event.contentDigest)
    throw invalid("payload-ref", "the payload reference names another digest than its event");
  return { repositoryId, hex, payloadRef: event.payloadRef };
}

/** The payload read for `event`, which must be its own feedback. */
function owned(payload: FeedbackPayload, event: IntakePayloadOwner): FeedbackPayload {
  if (!belongsTo(payload, event)) throw invalid("payload-mismatch", "an intake payload is not its event's feedback");
  return payload;
}

function parseRef(payloadRef: string): { repositoryId: number; hex: string } {
  const m = REF.exec(payloadRef);
  const repositoryId = Number(m?.[1]);
  if (!m || !Id.safeParse(repositoryId).success) throw invalid("payload-ref", "not an intake payload reference");
  return { repositoryId, hex: m[2]! };
}

/** Throws unless `value` is a payload whose digest is `hex`. */
function verified(value: unknown, hex: string): FeedbackPayload {
  const parsed = FeedbackPayloadSchema.safeParse(value);
  if (!parsed.success || documentVersion(parsed.data) !== hex)
    throw invalid("payload-mismatch", "an intake payload does not match the digest it is named by");
  return parsed.data;
}

/** Payloads under `<storeDir>/intake-payloads`, encrypted per source directory. */
export class ProtectedIntakePayloadStore implements IntakePayloadStore {
  readonly dir: string;
  constructor(storeDir: string) {
    this.dir = join(storeDir, INTAKE_PAYLOAD_DIR);
  }

  async put(repositoryId: number, input: FeedbackPayload) {
    const { payload, digest } = checked(input);
    const hex = digest.slice("sha256:".length);
    const source = intakeInboxId(repositoryId);
    const fresh = await writePrivateJson(join(this.dir, source), `${hex}.json`, payload);
    // Already there: the same name is the same digest, but check what is stored rather than assume it.
    if (!fresh) verified(await readPrivateJson(join(this.dir, source), `${hex}.json`), hex);
    return { payloadRef: `${source}/${hex}`, contentDigest: digest, fresh };
  }

  async get(event: IntakePayloadOwner): Promise<FeedbackPayload | undefined> {
    const { repositoryId, hex } = expected(event);
    const value = await readPrivateJson(join(this.dir, intakeInboxId(repositoryId)), `${hex}.json`);
    return value === undefined ? undefined : owned(verified(value, hex), event);
  }
}

/** Payloads in this process's memory, as JSON copies. No durability, no encryption. */
export class InMemoryIntakePayloadStore implements IntakePayloadStore {
  private readonly payloads = new Map<string, string>();

  async put(repositoryId: number, input: FeedbackPayload) {
    const { payload, digest } = checked(input);
    const payloadRef = `${intakeInboxId(repositoryId)}/${digest.slice("sha256:".length)}`;
    const fresh = !this.payloads.has(payloadRef);
    if (fresh) this.payloads.set(payloadRef, JSON.stringify(payload));
    return { payloadRef, contentDigest: digest, fresh };
  }

  async get(event: IntakePayloadOwner): Promise<FeedbackPayload | undefined> {
    const { hex, payloadRef } = expected(event);
    const json = this.payloads.get(payloadRef);
    return json === undefined ? undefined : owned(verified(JSON.parse(json), hex), event);
  }
}

/**
 * Journal one observation with its payload, in the required order: the payload, synced, then
 * the record that names it. The observation's `contentDigest` and `payloadRef` come from the
 * payload. The caller writes the checkpoint only after every record of its scan.
 */
export async function observeWithPayload(
  stores: { journal: IntakeJournal; payloads: IntakePayloadStore },
  observation: Omit<IntakeObservation, "contentDigest" | "payloadRef">,
  payload: FeedbackPayload,
  options?: IntakeWriteOptions,
): Promise<{ event: FeedbackEvent; fresh: boolean }> {
  const parsed = FeedbackPayloadSchema.safeParse(payload);
  if (!parsed.success) throw invalid("payload", "a feedback payload does not match its schema");
  if (!belongsTo(parsed.data, observation))
    throw invalid("payload", "a payload must be its observation's feedback: kind, id, review state and parent review");
  const { payloadRef, contentDigest } = await stores.payloads.put(observation.source.repositoryId, payload);
  return stores.journal.observe({ ...observation, contentDigest, payloadRef }, options);
}
