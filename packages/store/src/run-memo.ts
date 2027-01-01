/**
 * What was worked out from a run's log, kept for as long as that log does not change (#2683).
 *
 * A list over every run asks the same few things of each run's log, and most runs ended long ago.
 * Reading them again each time costs several small file reads a run, its private records included,
 * so the list grew slower with every run ever made. Here a run whose log is unchanged costs one
 * look at the file.
 *
 * Only what the store answered for the run is held, and only in this process. A store that cannot
 * tell whether a log changed is read every time.
 */
import type { EventStore } from "./event-store.js";

/** Well above a large store: past it the oldest entries go first, and are worked out again. */
const MAX_HELD = 100_000;

export class RunMemo<T> {
  private readonly held = new Map<string, { revision: string; value: Promise<T> }>();

  constructor(
    private readonly events: () => Pick<EventStore, "revision">,
    private readonly max = MAX_HELD,
  ) {}

  /** What `read` answers for the run, or what it answered when the log was last this long. */
  async get(runId: string, read: () => Promise<T>): Promise<T> {
    // Taken before the read: an append in between makes the entry one that is read again.
    const revision = await this.events().revision?.(runId);
    if (revision === undefined) return read();
    const held = this.held.get(runId);
    if (held?.revision === revision) return held.value;
    const entry = { revision, value: read() };
    this.held.delete(runId);
    if (this.held.size >= this.max) this.held.delete(this.held.keys().next().value!);
    this.held.set(runId, entry);
    try {
      return await entry.value;
    } catch (error) {
      // A log that could not be read may be readable a moment from now.
      if (this.held.get(runId) === entry) this.held.delete(runId);
      throw error;
    }
  }
}
