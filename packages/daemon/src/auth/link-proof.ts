/**
 * The workspace proof (#2011, protocol 2.153, `@orrery/protocol` remotes.ts): how a daemon that
 * holds a credential on this one learns that this is the workspace that issued it, before it
 * sends the credential.
 *
 * A pinned ssh host key says which machine answered, not which workspace the daemon on its port
 * serves. Until now the holder learned that from the daemon's first credentialed answer, so a
 * different store behind the same host key and port was sent the bearer before it was refused.
 * This exchange carries no credential. The holder names the credential's public id and a nonce;
 * the daemon answers an HMAC over them and its own workspace id, keyed with the SHA-256 of the
 * credential's secret half, which is all the daemon keeps of it and which the holder can
 * compute. The holder compares that with the value for the workspace it enrolled. A daemon of
 * another workspace, or one that does not hold the credential's record, cannot produce it.
 *
 * What an uncredentialed caller gets from it is nothing it can read:
 *
 * - The answer never names the workspace. It is a pseudo-random value under a key the caller
 *   does not have; guessing the key is guessing 256 random bits.
 * - Its response does not say whether a credential exists. An id this daemon does not hold, and
 *   a credentials file it cannot read, are answered under a key drawn when the store was made,
 *   in the same response shape. That is a matching shape, not matching timing: no claim is made
 *   that the two take the same time.
 * - It changes nothing and grants nothing. The key is not the credential: `/rpc` still takes
 *   only the token, whose secret half the daemon never had.
 *
 * A revoked or expired credential is still proven. The daemon holding its record is the
 * workspace that issued it, which is all this says; the credential itself is then refused as
 * any revoked one is.
 *
 * Who may ask, and how often (server.ts): only a peer whose socket address is loopback, and not a
 * trusted proxy, on the TCP listener, whatever that listener is bound to; and at most
 * `LINK_PROOF_ANSWERS_PER_MINUTE` a minute across every asker, reserved before the credential
 * store is read. Past either, the request is refused and the store is not read.
 *
 * What it does not prove: that nothing sits between the two daemons on the member's own
 * machine. A process there that took the daemon's port and forwards to the daemon passes the
 * proof along with everything else, as it would for any local client of that port. The ssh pin
 * is what says the machine is the enrolled one.
 */
import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import type { IncomingHttpHeaders } from "node:http";
import {
  LINK_PROOF_CONTEXT,
  LINK_PROOF_CREDENTIAL_HEADER,
  LINK_PROOF_NONCE_HEADER,
  LINK_PROOF_PATH,
  LinkProofCredentialIdSchema,
  LinkProofResultSchema,
  LinkProofValueSchema,
} from "@orrery/protocol";

/**
 * The proofs this daemon answers in a minute, across every asker: a hub asks one for each
 * connection it opens to a member, so a few a minute is the expected load. Past it the request
 * is refused with 429 before the credential store is read. The answer itself is synchronous once
 * the headers are in, so no two are ever in progress at once.
 */
export const LINK_PROOF_ANSWERS_PER_MINUTE = 60;

/** What a proof is computed over, beside the key. */
export interface LinkProofInput {
  credentialId: string;
  nonce: string;
  workspaceId: string;
}

/**
 * The proof key of a token's secret half: its SHA-256, which is what the issuing daemon keeps.
 * The holder computes it from the token; the issuer reads it from its record.
 */
export function linkProofKey(secret: string): Buffer {
  return createHash("sha256").update(secret, "utf8").digest();
}

/**
 * The proof itself. The id and the nonce cannot hold a newline and the workspace id comes last,
 * so no two inputs join to the same text.
 */
export function linkProof(key: Buffer, input: LinkProofInput): string {
  return createHmac("sha256", key)
    .update(`${LINK_PROOF_CONTEXT}\n${input.credentialId}\n${input.nonce}\n${input.workspaceId}`, "utf8")
    .digest("base64url");
}

/** A nonce for one proof request: 32 random bytes. */
export function linkProofNonce(): string {
  return randomBytes(32).toString("base64url");
}

/** What this daemon needs to answer: the proof for one of its credentials, by public id. */
export interface LinkProver {
  /** `CredentialStore.linkProof`: never the key, and the same shape for an id it does not hold. */
  linkProof(credentialId: string, nonce: string, workspaceId: string): string;
}

/**
 * This daemon's answer to a proof request, from its headers alone: no body is read. The caller
 * has already held the request to its listener's rules (`TransportGate.admitTransport`).
 *
 * A request with an `Origin` is refused: only another daemon asks this, never a page. A request
 * that names no well-formed id and nonce is a bad request, and says only that.
 */
export function answerLinkProof(
  headers: IncomingHttpHeaders,
  from: { prover: LinkProver; workspaceId: string },
): { status: 200; body: { proof: string } } | { status: 400 | 403 } {
  if (headers.origin !== undefined) return { status: 403 };
  const credentialId = LinkProofCredentialIdSchema.safeParse(headers[LINK_PROOF_CREDENTIAL_HEADER]);
  const nonce = LinkProofValueSchema.safeParse(headers[LINK_PROOF_NONCE_HEADER]);
  if (!credentialId.success || !nonce.success) return { status: 400 };
  return {
    status: 200,
    body: { proof: from.prover.linkProof(credentialId.data, nonce.data, from.workspaceId) },
  };
}

/** One uncredentialed request on a connection, and what came back (`RemoteDaemonClient`). */
export type LinkProofAsk = (
  path: string,
  headers: Record<string, string>,
) => Promise<{ status: number; body: unknown }>;

export type LinkProofOutcome =
  /** The daemon proved it is the enrolled workspace and holds the credential's record. */
  | { proven: true }
  /** It answered a proof, and not the enrolled workspace's for this credential. */
  | { proven: false; why: "mismatch" }
  /** It did not answer a proof at all: an earlier release, or one without the flag. */
  | { proven: false; why: "unanswered"; status: number };

/**
 * Ask the daemon on a connection to prove it is `workspaceId` and holds `token`'s record, without
 * sending the token: only its public id and a fresh nonce leave this process. The caller sends
 * the credential on that connection only when this says `proven`.
 */
export async function askLinkProof(
  ask: LinkProofAsk,
  enrolled: { token: string; workspaceId: string },
): Promise<LinkProofOutcome> {
  const [, credentialId = "", secret = ""] = enrolled.token.split(".");
  const nonce = linkProofNonce();
  const answer = await ask(LINK_PROOF_PATH, {
    [LINK_PROOF_CREDENTIAL_HEADER]: credentialId,
    [LINK_PROOF_NONCE_HEADER]: nonce,
  });
  const parsed = answer.status === 200 ? LinkProofResultSchema.safeParse(answer.body) : undefined;
  if (!parsed?.success) return { proven: false, why: "unanswered", status: answer.status };
  const expected = linkProof(linkProofKey(secret), { credentialId, nonce, workspaceId: enrolled.workspaceId });
  const same = timingSafeEqual(Buffer.from(parsed.data.proof, "utf8"), Buffer.from(expected, "utf8"));
  return same ? { proven: true } : { proven: false, why: "mismatch" };
}
