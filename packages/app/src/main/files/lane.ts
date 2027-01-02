/**
 * Who asks the daemon next (#2537): one lane per connection, through which every `files.*` call
 * goes. It lets a few run at once and makes the rest wait, so file traffic leaves the transport's
 * other sockets (8 over SSH, `client/stream-transport.ts`) to the calls the screens make.
 *
 * Among calls that are as urgent, files take turns: the one with the fewest calls running goes next,
 * and then the one whose last call is longest ago. A call for no file in particular, such as asking
 * what a file is, counts as a file with none. So a large file that fills the lane keeps a newly opened
 * one waiting until its next answer, not until all of it is here (#2781).
 *
 * What something on screen waits for goes before what is only fetched ahead for it. A running call
 * is never interrupted for a more urgent one: that would throw its bytes away, and over SSH its
 * connection too. A piece of a file that comes in parts (`pace.ts`) gives its place up after each.
 *
 * What nobody has asked to see (`ahead.ts`, #2546) goes one call at a time and only into an empty
 * lane, so it holds one place and one of the transport's sockets at most, and the other places are
 * free for whatever is opened meanwhile.
 */

/**
 * `interactive`: something on screen waits for it. `refresh`: a newer version of what is on screen,
 * which nobody asked for (#2545). `background`: the next part of what is on screen, nothing waits
 * yet. `idle`: for nobody yet.
 */
export type Priority = "interactive" | "refresh" | "background" | "idle";

const ORDER: readonly Priority[] = ["interactive", "refresh", "background", "idle"];

/** The most urgent of these; `idle` for none. */
export const mostUrgent = (priorities: Iterable<Priority>): Priority => {
  const all = new Set(priorities);
  return ORDER.find((priority) => all.has(priority)) ?? "idle";
};

export interface LaneJob {
  /** Read when a place comes free, so a waiting job can become more urgent. */
  priority: Priority;
  /** Whose job it is, for jobs that take turns with those of others. */
  readonly of?: object;
  /** Runs once a place is free. A rejection is the job's own business and only frees the place. */
  start(): Promise<unknown>;
}

/** How many `files.*` calls one connection runs at once. */
export const FILE_CALLS_AT_ONCE = 3;

export class Lane {
  private running = 0;
  private readonly waiting: LaneJob[] = [];
  /** How many calls of each owner run, and when its last one started, counted in starts. */
  private readonly owners = new WeakMap<object, { running: number; last: number }>();
  private starts = 0;

  constructor(private readonly limit = FILE_CALLS_AT_ONCE) {}

  add(job: LaneJob): void {
    this.waiting.push(job);
    this.next();
  }

  /** A job that has more to do: before the other jobs of its owner that are as urgent. */
  again(job: LaneJob): void {
    this.waiting.unshift(job);
    this.next();
  }

  /** A waiting job became more or less urgent. A running one is not touched. */
  prioritize(job: LaneJob, priority: Priority): void {
    job.priority = priority;
    this.next();
  }

  /** Takes a waiting job out. A running one is not touched. */
  remove(job: LaneJob): void {
    const at = this.waiting.indexOf(job);
    if (at >= 0) this.waiting.splice(at, 1);
  }

  /** `work` as one job; resolves with its answer. */
  run<T>(priority: Priority, work: () => Promise<T>): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      this.add({ priority, start: () => work().then(resolve, reject) });
    });
  }

  private next(): void {
    while (this.running < this.limit && this.waiting.length > 0) {
      const urgent = mostUrgent(this.waiting.map((job) => job.priority));
      if (urgent === "idle" && this.running > 0) return;
      const job = this.turn(urgent);
      this.waiting.splice(this.waiting.indexOf(job), 1);
      const running = this.owner(job)?.running ?? 0;
      if (job.of) this.owners.set(job.of, { running: running + 1, last: ++this.starts });
      this.running += 1;
      const done = () => {
        this.running -= 1;
        const now = this.owner(job);
        if (now) now.running -= 1;
        this.next();
      };
      job.start().then(done, done);
    }
  }

  private owner({ of }: LaneJob) {
    return of && this.owners.get(of);
  }

  /** Of the waiting jobs that are this urgent, the one whose turn it is: the first of its owner. */
  private turn(urgent: Priority): LaneJob {
    const NONE = { running: 0, last: 0 };
    return this.waiting
      .filter((job) => job.priority === urgent)
      .reduce((first, job) => {
        const [a, b] = [this.owner(first) ?? NONE, this.owner(job) ?? NONE];
        return b.running < a.running || (b.running === a.running && b.last < a.last) ? job : first;
      });
  }
}
