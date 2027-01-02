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

/** How many runs are looked at at once. Most of the wait is for small files. */
const AT_ONCE = 16;

/**
 * What `look` answers for each run, in the order of `runIds`. It fails as a look at one run after
 * another would, with the first run that cannot be looked at, once those begun with it are done.
 */
export async function ofEachRun<T>(runIds: readonly string[], look: (runId: string) => Promise<T>): Promise<T[]> {
  const answers: T[] = [];
  for (let at = 0; at < runIds.length; at += AT_ONCE)
    for (const looked of await Promise.allSettled(runIds.slice(at, at + AT_ONCE).map(look))) {
      if (looked.status === "rejected") throw looked.reason;
      answers.push(looked.value);
    }
  return answers;
}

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
    return revision === undefined ? read() : this.at(runId, revision, read);
  }

  /** The same for who asked for the log's revision a moment ago, before reading anything of it. */
  async at(runId: string, revision: string, read: () => Promise<T>): Promise<T> {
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
