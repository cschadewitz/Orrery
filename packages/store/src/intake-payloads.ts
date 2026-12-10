/**
 * Protected payloads for the intake journal (#450; feedback triggers #1852, incubating flag
 * `feedback-triggers`): the reviewer's text, which the journal never holds.
 *
 * - **Content-addressed.** A payload's name is its content digest, the same digest the journal
 *   records (`feedbackContentDigest`: SHA-256 of the canonical payload). Writing it again is a
 *   no-op; two observations with the same content share one file.
 * - **Protected.** Each payload is an authenticated, encrypted, owner-only, write-once record
 *   (`protected-file.ts`), synced with its directory before `put` resolves. A read checks that what
 *   it decrypted still has the digest it is named by; anything else is refused, never returned.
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

export interface IntakePayloadStore {
  /** Write `payload` for `repositoryId`, durably, once. */
  put(
    repositoryId: number,
    payload: FeedbackPayload,
  ): Promise<{ payloadRef: string; contentDigest: FeedbackDigest; fresh: boolean }>;
  /** The payload `payloadRef` names, verified against its digest; undefined when it is not there. */
  get(payloadRef: string): Promise<FeedbackPayload | undefined>;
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

  async get(payloadRef: string): Promise<FeedbackPayload | undefined> {
    const { repositoryId, hex } = parseRef(payloadRef);
    const value = await readPrivateJson(join(this.dir, intakeInboxId(repositoryId)), `${hex}.json`);
    return value === undefined ? undefined : verified(value, hex);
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

  async get(payloadRef: string): Promise<FeedbackPayload | undefined> {
    const { hex } = parseRef(payloadRef);
    const json = this.payloads.get(payloadRef);
    return json === undefined ? undefined : verified(JSON.parse(json), hex);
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
  if (payload.kind !== observation.kind || payload.nativeId !== observation.nativeId)
    throw invalid("payload", "a payload belongs to the observation of the same event");
  const { payloadRef, contentDigest } = await stores.payloads.put(observation.source.repositoryId, payload);
  return stores.journal.observe({ ...observation, contentDigest, payloadRef }, options);
}
