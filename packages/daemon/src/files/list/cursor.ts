/**
 * The cursor of `files.list` (#2544): where the next page starts, sealed.
 *
 * It holds the last name that was looked at, which may be of a file that was left out, so it is
 * encrypted: nothing in it can be read, or made up. It is bound to its run and step. The key is this
 * daemon's while it runs, so a cursor from before a restart is refused, and the client starts again.
 */
import { createCipheriv, createDecipheriv, randomBytes } from "node:crypto";
import { ProtocolFault } from "@orrery/protocol";
import type { Gap } from "./gaps.js";

export interface Place {
  /** The last event of the run's log that counts for this listing: what came later is for the next one. */
  upTo: number;
  /** After which file the log recorded, newest first; or after which path of which folder. */
  after: { event: number; n: number } | { folder: string; path: string };
  /** What the pages before could not cover. */
  gaps: Gap[];
}

const NONCE_BYTES = 12;
const TAG_BYTES = 16;

export class Cursors {
  private readonly key = randomBytes(32);

  seal(runId: string, stepRunId: string | undefined, place: Place): string {
    const nonce = randomBytes(NONCE_BYTES);
    const cipher = createCipheriv("aes-256-gcm", this.key, nonce).setAAD(boundTo(runId, stepRunId));
    const sealed = Buffer.concat([cipher.update(JSON.stringify(place), "utf8"), cipher.final()]);
    return Buffer.concat([nonce, cipher.getAuthTag(), sealed]).toString("base64url");
  }

  open(runId: string, stepRunId: string | undefined, cursor: string): Place {
    const bytes = Buffer.from(cursor, "base64url");
    try {
      const cipher = createDecipheriv("aes-256-gcm", this.key, bytes.subarray(0, NONCE_BYTES), {
        authTagLength: TAG_BYTES,
      })
        .setAAD(boundTo(runId, stepRunId))
        .setAuthTag(bytes.subarray(NONCE_BYTES, NONCE_BYTES + TAG_BYTES));
      const text = Buffer.concat([cipher.update(bytes.subarray(NONCE_BYTES + TAG_BYTES)), cipher.final()]);
      return JSON.parse(text.toString("utf8")) as Place;
    } catch {
      throw new ProtocolFault("PROTOCOL_MESSAGE", "this cursor is not one for this list; start the list again");
    }
  }
}

const boundTo = (runId: string, stepRunId: string | undefined): Buffer =>
  Buffer.from(JSON.stringify([runId, stepRunId ?? null]));
