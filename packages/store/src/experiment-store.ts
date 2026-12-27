/**
 * The experiment journal (#2466, incubating flag `evals`; ADR 0017): one append-only log per
 * experiment, `<store>/evals/<experimentId>.jsonl`, from which an experiment that was interrupted
 * goes on without running, or paying for, a trial twice.
 *
 * An append reads the log, checks the event against it (`ExperimentFold`), writes it and syncs it,
 * all under the log's lock. So of two writers starting one trial, in this process or another, the
 * second is checked against the first one's event and refused, and nothing is acknowledged that a
 * power cut could take back.
 *
 * A final line with no newline is an append that was never acknowledged: reads leave it out and the
 * next append removes it. Any other line that is not the next valid event means the file is damaged.
 * It is refused as `EXPERIMENT_INVALID`, reason `damaged`, and never skipped or repaired, because a
 * skipped `trial.started` would run that trial again. Other experiments are other files.
 *
 * Files on every backend, in a directory an older Orrery never opens, so no store format or SQLite
 * schema changes. With the flag off every call is refused before any I/O; a read never creates the
 * directory.
 */
import { isUtf8 } from "node:buffer";
import { open, readdir, readFile, stat } from "node:fs/promises";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { ZodError } from "zod";
import {
  EVALS_FLAG,
  EvalEventSchema,
  ExperimentFold,
  ExperimentIdSchema,
  featureEnabled,
  OrreryError,
  systemClock,
  type Clock,
  type EvalEvent,
  type EvalEventInput,
  type ExperimentRefusal,
  type ExperimentState,
  type FeatureContext,
  type Logger,
} from "@orrery/core";
import { JsonlLogDir } from "./jsonl-log.js";

/** The directory under a store root that holds experiment journals. */
export const EXPERIMENT_JOURNAL_DIR = "evals";

export interface ExperimentJournalOptions {
  clock?: Clock;
  logger?: Logger;
  /** Where the `evals` flag is read from; the process's environment by default. */
  features?: FeatureContext;
}

/** What an append came to: the state after it, and whether this call recorded the event. */
export interface ExperimentAppend {
  state: ExperimentState;
  /**
   * False when the journal already held the event: nothing was written, it was synced. Only a fresh
   * `trial.started` is leave to launch the trial's run. After one that is not, the run may exist
   * already, so its writer looks for the run with that id and goes on from what it finds.
   */
  fresh: boolean;
}

export interface ExperimentJournal {
  /**
   * Check `input` against the experiment, append it, and answer once it is on disk. An event that
   * does not apply is refused with `EXPERIMENT_INVALID` (`experimentRefusal` says why) and nothing
   * is written. An event the journal already holds is not written again (`fresh: false`), so an
   * append that failed in doubt can be repeated.
   */
  append(experimentId: string, input: EvalEventInput): Promise<ExperimentAppend>;
  /** Every event in order; `[]` for an experiment never created. */
  read(experimentId: string): Promise<EvalEvent[]>;
  /** The journal folded; `undefined` for an experiment never created. */
  state(experimentId: string): Promise<ExperimentState | undefined>;
  /** The ids of the experiments in this store, oldest first, damaged ones included. */
  list(): Promise<string[]>;
}

const NEWLINE = 0x0a;

const refused = (
  experimentId: string,
  reason: ExperimentRefusal,
  message: string,
  details: Record<string, unknown> = {},
): OrreryError =>
  new OrreryError("EXPERIMENT_INVALID", `experiment ${experimentId}: ${message}`, { reason, experimentId, ...details });

export class JsonlExperimentJournal implements ExperimentJournal {
  private readonly logs: JsonlLogDir;
  private readonly clock: Clock;
  private readonly features: FeatureContext;

  constructor(dir: string, options: ExperimentJournalOptions = {}) {
    // Constructing touches nothing on disk; only an append makes the directory.
    this.logs = new JsonlLogDir(join(dir, EXPERIMENT_JOURNAL_DIR), options.logger ? { logger: options.logger } : {});
    this.clock = options.clock ?? systemClock;
    this.features = options.features ?? {};
  }

  async append(experimentId: string, input: EvalEventInput): Promise<ExperimentAppend> {
    this.check(experimentId);
    // A detached copy, and the same JSON the log will hold: what is checked is what is stored.
    let body: Record<string, unknown>;
    try {
      body = JSON.parse(JSON.stringify(input)) as Record<string, unknown>;
    } catch {
      throw refused(experimentId, "event", "an experiment event is plain JSON");
    }
    const eventAt = (seq: number): EvalEvent => {
      const parsed = EvalEventSchema.safeParse({ ...body, v: 1, experimentId, seq, at: this.clock.isoNow() });
      if (parsed.success) return parsed.data;
      const issues = parsed.error.issues.map((i) => ({ path: i.path.join("."), message: i.message }));
      throw refused(experimentId, "event", "not an experiment event", { issues });
    };
    // Settled before the lock is taken, because taking it creates the directory and the file.
    if (!(await this.exists(experimentId))) new ExperimentFold(experimentId).apply(eventAt(0));

    return this.logs.withLockedLog(experimentId, async (log) => {
      const { events, fold, end } = replay(experimentId, log.bytes);
      const event = eventAt(fold.nextSeq);
      const fresh = !events.some((stored) => isDeepStrictEqual({ ...stored, seq: event.seq, at: event.at }, event));
      if (fresh) {
        fold.apply(event); // throws EXPERIMENT_INVALID: nothing is written
        await log.stillHeld();
        if (end < log.bytes.length) await log.truncate(end);
        await log.append(JSON.stringify(event) + "\n");
      }
      await log.sync();
      return { state: fold.state!, fresh };
    });
  }

  async read(experimentId: string): Promise<EvalEvent[]> {
    return (await this.replayed(experimentId)).events;
  }

  async state(experimentId: string): Promise<ExperimentState | undefined> {
    return (await this.replayed(experimentId)).fold.state;
  }

  async list(): Promise<string[]> {
    this.check();
    let names: string[];
    try {
      names = await readdir(this.logs.dir);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    const ids: string[] = [];
    for (const name of names.sort()) {
      const id = name.endsWith(".jsonl") ? name.slice(0, -".jsonl".length) : "";
      // A file cut off inside its first event is an experiment that was never created.
      if (ExperimentIdSchema.safeParse(id).success && (await hasWholeLine(this.logs.file(id)))) ids.push(id);
    }
    return ids;
  }

  private check(experimentId?: string): void {
    if (!featureEnabled(EVALS_FLAG, this.features))
      throw new OrreryError("NOT_SUPPORTED", `evals are off (incubating flag \`${EVALS_FLAG}\`)`);
    // The id is also a file name, so it has one spelling and is never a path.
    if (experimentId !== undefined && !ExperimentIdSchema.safeParse(experimentId).success)
      throw refused(String(experimentId), "event", "not an experiment id");
  }

  private async exists(experimentId: string): Promise<boolean> {
    try {
      await stat(this.logs.file(experimentId));
      return true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
      throw error;
    }
  }

  private async replayed(experimentId: string): Promise<Replayed> {
    this.check(experimentId);
    let bytes: Buffer;
    try {
      bytes = await readFile(this.logs.file(experimentId));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      bytes = Buffer.alloc(0);
    }
    return replay(experimentId, bytes);
  }
}

interface Replayed {
  events: EvalEvent[];
  fold: ExperimentFold;
  /** Where the acknowledged part of the file ends. */
  end: number;
}

function replay(experimentId: string, bytes: Buffer): Replayed {
  const end = bytes.lastIndexOf(NEWLINE) + 1;
  const events: EvalEvent[] = [];
  const fold = new ExperimentFold(experimentId);
  for (let start = 0; start < end;) {
    const stop = bytes.indexOf(NEWLINE, start);
    const line = bytes.subarray(start, stop);
    try {
      if (!isUtf8(line)) throw new SyntaxError();
      const event = EvalEventSchema.parse(JSON.parse(line.toString("utf8")));
      fold.apply(event);
      events.push(event);
    } catch (error) {
      throw refused(
        experimentId,
        "damaged",
        `line ${events.length + 1} of its journal is not the event that belongs there`,
        { line: events.length + 1, problem: problemIn(error) },
      );
    }
    start = stop + 1;
  }
  return { events, fold, end };
}

/** What was wrong with a stored line, without its text: a JSON parser quotes what it could not read. */
function problemIn(error: unknown): string {
  if (error instanceof OrreryError) return error.message;
  if (error instanceof ZodError)
    return `not an experiment event, at: ${error.issues.map((i) => i.path.join(".") || "its top level").join(", ")}`;
  return "not a line of JSON";
}

/** Whether a file has a newline in it, reading no further than the first. */
async function hasWholeLine(file: string): Promise<boolean> {
  const handle = await open(file, "r");
  try {
    const chunk = Buffer.allocUnsafe(64 * 1024);
    for (;;) {
      const { bytesRead } = await handle.read(chunk, 0, chunk.length, null);
      if (bytesRead === 0) return false;
      if (chunk.subarray(0, bytesRead).includes(NEWLINE)) return true;
    }
  } finally {
    await handle.close();
  }
}
