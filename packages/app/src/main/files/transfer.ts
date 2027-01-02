/**
 * One version of one file on its way here (#2537): which pieces are wanted, which have arrived,
 * and what to do when one does not.
 *
 * - **Pieces.** A file is read in `FILE_PIECE_MAX_BYTES` pieces, and only the ones something asked
 *   for: a jump to the end of a video fetches the end and nothing between.
 * - **Parts.** On a slow line a piece comes in parts (`pace.ts`), and is here when all of them are.
 *   The parts that arrived are kept as long as the transfer is: another connection starts anew.
 * - **Resume.** A part or piece that arrived is on disk and is never asked for again. When the connection
 *   drops, only what was under way is asked for again, waiting longer each time.
 * - **One version.** Every request names the hash `files.stat` gave, and every answer has to name
 *   it too. A file that changed on the daemon (`FILE_CHANGED`) ends the transfer: pieces of two
 *   versions are never joined.
 * - **Checked at the end.** `piece` and `read` give bytes as they arrive, and those are not yet
 *   checked against the hash: that is what showing a file before all of it is here means, and it
 *   cannot be checked in part. `whole` gives only checked bytes, and only checked bytes are kept
 *   in the cache (`cache.ts`). When the last piece arrives and the hash is wrong, the transfer
 *   fails, and whatever still reads it gets an error.
 * - **Only what was added** (#2545). A file that may be an earlier version with more after it starts
 *   with the bytes of that one (`startsAs`), and only the rest is asked for. The hash of the whole
 *   then says whether it was: if not, the transfer fails as damaged and is made again without.
 */
import {
  FILE_PIECE_MAX_BYTES,
  type FilesListParams,
  type FilesListResult,
  type FilesReadParams,
  type FilesReadResult,
  type FilesStatParams,
  type FilesStatResult,
  type FileView,
} from "@orrery/protocol";
import { ZodError } from "zod";
import { DaemonClientError } from "../../client/daemon-client.js";
import type { OpenFile, StagedFile } from "./cache.js";
import { FileFailure } from "./failure.js";
import { mostUrgent, type Lane, type LaneJob, type Priority } from "./lane.js";
import type { PartSize } from "./pace.js";

/** The two calls, as `DaemonClient` makes them. */
export interface FilesClient {
  filesStat(params: FilesStatParams, signal?: AbortSignal): Promise<FilesStatResult>;
  filesRead(params: FilesReadParams, signal?: AbortSignal): Promise<FilesReadResult>;
  filesList(params: FilesListParams, signal?: AbortSignal): Promise<FilesListResult>;
}

export interface TransferStore {
  open(hash: string, size: number, holder: string): Promise<OpenFile | undefined>;
  stage(hash: string, size: number, holder: string): Promise<StagedFile>;
}

export interface TransferOptions {
  view: FileView;
  client: FilesClient;
  lane: Lane;
  /** The connection's, like the lane. */
  pace: PartSize;
  store: TransferStore;
  /** The connection, as the cache remembers it. */
  holder: string;
  /**
   * An earlier version, whole, checked and shorter, that this one may be a continuation of. Nothing
   * but `whole` may be asked of such a transfer: until its end its pieces may be of two versions.
   */
  startsAs?: FileTransfer;
  /** The whole file is here and is the one the daemon described. */
  onWhole?: () => void;
  timing?: Partial<TransferTiming>;
}

export interface TransferTiming {
  /** The waits before a piece is asked for again. After the last, whatever waits for it fails. */
  retryDelaysMs: readonly number[];
  /** How long one answer may take: 1 MiB in two minutes is about 9 KiB a second. */
  pieceTimeoutMs: number;
}

/** About a minute in all: longer than the app takes to call a daemon disconnected. */
const TIMING: TransferTiming = {
  retryDelaysMs: [250, 500, 1_000, 2_000, 4_000, ...Array<number>(10).fill(5_000)],
  pieceTimeoutMs: 120_000,
};

interface Want {
  priority: Priority;
  resolve(): void;
  reject(failure: FileFailure): void;
}

/** A piece something asked for that is not here yet. */
interface Piece {
  index: number;
  wants: Set<Want>;
  job: LaneJob;
  /** Waiting in the lane, being fetched, or waiting to be asked for again. */
  state: "waiting" | "fetching" | "retrying";
  failures: number;
  timer?: NodeJS.Timeout;
}

export class FileTransfer {
  /** How many pieces the file has. An empty file has none. */
  readonly count: number;
  private readonly timing: TransferTiming;
  private readonly here = new Set<number>();
  private readonly pieces = new Map<number, Piece>();
  /** Where the next part of a piece starts, for the ones of which a part is here. */
  private readonly parts = new Map<number, number>();
  private readonly ended = new AbortController();
  private opening: Promise<void> | undefined;
  private file: OpenFile | undefined;
  private staged: StagedFile | undefined;
  private checking: Promise<void> | undefined;
  private failed: FileFailure | undefined;
  /** How many bytes at the start are the earlier version's. */
  private taken = 0;

  constructor(private readonly options: TransferOptions) {
    this.timing = { ...TIMING, ...options.timing };
    this.count = Math.ceil(options.view.size / FILE_PIECE_MAX_BYTES);
  }

  get size(): number {
    return this.options.view.size;
  }

  /** Why it failed for good. A transfer that did is not used again. */
  get failure(): FileFailure | undefined {
    return this.failed;
  }

  /** Every piece is here, so `checked` settles. */
  get complete(): boolean {
    return this.checking !== undefined;
  }

  /** How many of its bytes are here. */
  get received(): number {
    if (this.complete) return this.size;
    const missing = this.count * FILE_PIECE_MAX_BYTES - this.size;
    let bytes = this.here.size * FILE_PIECE_MAX_BYTES - (this.here.has(this.count - 1) ? missing : 0);
    for (const [index, next] of this.parts) bytes += next - index * FILE_PIECE_MAX_BYTES;
    return bytes;
  }

  /** Resolves when this piece is here to `read`. Aborting `signal` stops wanting it. */
  async piece(index: number, priority: Priority, signal: AbortSignal): Promise<void> {
    await this.open();
    signal.throwIfAborted();
    if (this.failed) throw this.failed;
    if (this.complete || this.here.has(index)) return;
    await new Promise<void>((resolve, reject) => {
      const piece = this.pieces.get(index) ?? this.start(index, priority);
      const settle = (done: () => void) => () => {
        signal.removeEventListener("abort", stop);
        done();
      };
      const want: Want = {
        priority,
        resolve: settle(resolve),
        reject: (failure) => settle(() => reject(failure))(),
      };
      const stop = () => {
        piece.wants.delete(want);
        this.unwanted(piece);
        reject(signal.reason as Error);
      };
      signal.addEventListener("abort", stop, { once: true });
      piece.wants.add(want);
      this.options.lane.prioritize(piece.job, urgency(piece));
    });
  }

  /** Bytes of pieces that are here. */
  async read(offset: number, length: number): Promise<Buffer> {
    if (this.failed) throw this.failed;
    if (!this.file) throw new FileFailure("closed");
    return this.file.read(offset, length);
  }

  /** Once every piece is here: resolves if the whole file is the one the daemon described. */
  checked(): Promise<void> {
    return this.checking ?? Promise.reject(new Error("The file is not all here"));
  }

  /** Resolves when the whole file is here and is the one the daemon described. */
  async whole(signal: AbortSignal, priority: Priority = "interactive"): Promise<void> {
    await this.open();
    if (!this.complete) {
      // One piece that cannot be had ends the wait for the others.
      const stop = new AbortController();
      const both = AbortSignal.any([signal, stop.signal]);
      try {
        await Promise.all(Array.from({ length: this.count }, (_, index) => this.piece(index, priority, both)));
      } finally {
        stop.abort();
      }
    }
    await this.checked();
  }

  /** Nobody wants the file: what is under way stops, and an unfinished file is removed. */
  async close(): Promise<void> {
    this.fail(new FileFailure("closed"));
    await this.opening?.catch(() => undefined);
    await this.file?.close();
  }

  private open(): Promise<void> {
    return (this.opening ??= (async () => {
      const { view, store, holder } = this.options;
      try {
        this.file = await store.open(view.contentHash, view.size, holder);
        if (this.file) {
          this.checking = Promise.resolve();
          this.options.onWhole?.();
          return;
        }
        if (this.failed) throw this.failed;
        this.file = this.staged = await store.stage(view.contentHash, view.size, holder);
        if (this.options.startsAs) await this.take(this.options.startsAs, this.staged);
      } catch (error) {
        throw this.fail(new FileFailure("storage", error));
      }
      if (this.count === 0) this.check();
    })());
  }

  private async take(earlier: FileTransfer, staged: StagedFile): Promise<void> {
    for (let at = 0; at < earlier.size; at += FILE_PIECE_MAX_BYTES)
      await staged.write(at, await earlier.read(at, Math.min(FILE_PIECE_MAX_BYTES, earlier.size - at)));
    this.taken = earlier.size;
    for (let index = 0; (index + 1) * FILE_PIECE_MAX_BYTES <= this.taken; index++) this.here.add(index);
  }

  private start(index: number, priority: Priority): Piece {
    const piece: Piece = {
      index,
      wants: new Set(),
      state: "waiting",
      failures: 0,
      job: { priority, of: this, start: () => this.fetch(piece) },
    };
    this.pieces.set(index, piece);
    // After the caller has added its want: the lane may start the job at once.
    queueMicrotask(() => {
      if (this.pieces.get(index) === piece) this.options.lane.add(piece.job);
    });
    return piece;
  }

  /** Forgets a piece nobody wants. What is on its way is kept when it arrives, as what is here. */
  private unwanted(piece: Piece): void {
    if (piece.wants.size > 0) {
      this.options.lane.prioritize(piece.job, urgency(piece));
      return;
    }
    if (piece.state === "fetching") return;
    clearTimeout(piece.timer);
    this.options.lane.remove(piece.job);
    this.pieces.delete(piece.index);
  }

  private async fetch(piece: Piece): Promise<void> {
    piece.state = "fetching";
    const { pace } = this.options;
    const { ref, contentHash, size } = this.options.view;
    const start = piece.index * FILE_PIECE_MAX_BYTES;
    const end = Math.min(start + FILE_PIECE_MAX_BYTES, size);
    const offset = this.parts.get(piece.index) ?? Math.max(start, this.taken);
    const length = Math.min(end - offset, pace.bytes);
    try {
      const asked = performance.now();
      const answer = await this.options.client.filesRead(
        { ref, contentHash, offset, length },
        AbortSignal.any([this.ended.signal, AbortSignal.timeout(this.timing.pieceTimeoutMs)]),
      );
      pace.answered(performance.now() - asked, length);
      const bytes = Buffer.from(answer.data, "base64");
      if (
        answer.contentHash !== contentHash ||
        answer.offset !== offset ||
        answer.size !== size ||
        bytes.length !== length
      )
        throw new FileFailure("damaged");
      await this.staged!.write(offset, bytes).catch((error: unknown) => {
        throw new FileFailure("storage", error);
      });
    } catch (error) {
      if (this.failed) return;
      const failure = failureOf(error);
      if (failure.kind === "unavailable") this.retry(piece, failure);
      else this.fail(failure);
      return;
    }
    if (this.failed) return;
    if (offset + length < end) {
      this.parts.set(piece.index, offset + length);
      piece.failures = 0;
      piece.state = "waiting";
      if (piece.wants.size > 0) this.options.lane.again(piece.job);
      else this.pieces.delete(piece.index);
      return;
    }
    this.parts.delete(piece.index);
    this.here.add(piece.index);
    this.pieces.delete(piece.index);
    if (this.here.size === this.count) this.check();
    for (const want of piece.wants) want.resolve();
  }

  private retry(piece: Piece, failure: FileFailure): void {
    const wait = this.timing.retryDelaysMs[piece.failures];
    piece.failures += 1;
    if (piece.wants.size === 0 || wait === undefined) {
      this.pieces.delete(piece.index);
      for (const want of piece.wants) want.reject(failure);
      return;
    }
    piece.state = "retrying";
    // Its place in the lane is free meanwhile. What has arrived stays.
    piece.timer = setTimeout(() => {
      piece.state = "waiting";
      this.options.lane.add(piece.job);
    }, wait);
  }

  private check(): void {
    this.checking = this.staged!.finish().then(
      (right) => {
        if (!right) throw this.fail(new FileFailure("damaged"));
        this.options.onWhole?.();
      },
      (error: unknown) => {
        throw this.fail(new FileFailure("storage", error));
      },
    );
    // Whoever reads the end waits for it (`scheme.ts`); with nobody there it is still settled.
    this.checking.catch(() => undefined);
  }

  /** Ends it for good. The first reason stands. */
  private fail(failure: FileFailure): FileFailure {
    if (this.failed) return this.failed;
    this.failed = failure;
    this.ended.abort();
    for (const piece of this.pieces.values()) {
      clearTimeout(piece.timer);
      this.options.lane.remove(piece.job);
      for (const want of piece.wants) want.reject(failure);
    }
    this.pieces.clear();
    return failure;
  }
}

function urgency(piece: Piece): Priority {
  return mostUrgent([...piece.wants].map((want) => want.priority));
}

/** A refusal is the daemon's answer. Anything that is not an answer may be there next time. */
export function failureOf(error: unknown): FileFailure {
  if (error instanceof FileFailure) return error;
  if (error instanceof ZodError) return new FileFailure("damaged", error);
  // `PROTOCOL_MESSAGE` is what an answer cut off halfway, or a proxy's own page, reads as.
  if (error instanceof DaemonClientError && error.error.code !== "PROTOCOL_MESSAGE")
    return new FileFailure(error.error.code === "FILE_CHANGED" ? "changed" : "refused", error);
  return new FileFailure("unavailable", error);
}
