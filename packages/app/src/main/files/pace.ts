/**
 * How much one `files.read` asks for (#2781), one for each connection.
 *
 * The lane leaves the transport's other sockets free (`lane.ts`), but over SSH all of them share one
 * line, and a call made while a file comes down waits behind every byte of it that is on its way.
 * Three whole pieces are about 4 MB as they are sent, which takes 7 seconds at 5 Mbit/s. So on a slow
 * line a piece is fetched in parts, as large as keeps that wait at about `WAIT_MS`. On a fast one a
 * part is the whole piece.
 *
 * It goes by how long each answer took. What an answer takes with nothing before it is the shortest
 * time seen, which a description of a file, a small answer, tells well. What goes beyond that is
 * waiting. The calls still overlap, so the line is never idle between two of them.
 *
 * The shortest time is kept for as long as the connection is: one whose way becomes much longer gets
 * smaller parts than it needs until it connects again.
 */
import { FILE_PIECE_MAX_BYTES } from "@orrery/protocol";

/** How long a call may wait behind file traffic, about. */
const WAIT_MS = 300;
/** Smaller ones would be mostly overhead, for the line and for the daemon, which answers each. */
export const PART_MIN_BYTES = 32 * 1024;
/** Before anything is known: a slow line is not blocked for long, and a fast one loses a round trip or two. */
const PART_FIRST_BYTES = 128 * 1024;

/** What a transfer needs of it. */
export type PartSize = Pick<Pace, "bytes" | "answered">;

export class Pace {
  private shortest = Infinity;
  private part = PART_FIRST_BYTES;

  /** The most the next `files.read` asks for. */
  get bytes(): number {
    return this.part;
  }

  /** An answer came after `ms`: with `bytes` of a file, or with none, as a description has. */
  answered(ms: number, bytes = 0): void {
    const took = Math.max(ms, 1);
    this.shortest = Math.min(this.shortest, took);
    if (bytes === 0) return;
    const fits = Math.round((bytes * (this.shortest + WAIT_MS)) / took);
    // The short end of a piece says little about a whole part, unless even more would have fit.
    if (bytes < this.part && fits < this.part) return;
    this.part = Math.min(Math.max(fits, PART_MIN_BYTES), FILE_PIECE_MAX_BYTES);
  }
}
