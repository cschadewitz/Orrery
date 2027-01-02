/**
 * Who asks the daemon next (#2537): one lane per connection, through which every `files.*` call
 * goes. It lets a few run at once and makes the rest wait, so file traffic leaves the transport's
 * other sockets (8 over SSH, `client/stream-transport.ts`) to the calls the screens make.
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
  /** Runs once a place is free. A rejection is the job's own business and only frees the place. */
  start(): Promise<unknown>;
}

/** How many `files.*` calls one connection runs at once. */
export const FILE_CALLS_AT_ONCE = 3;

export class Lane {
  private running = 0;
  private readonly waiting: LaneJob[] = [];

  constructor(private readonly limit = FILE_CALLS_AT_ONCE) {}

  add(job: LaneJob): void {
    this.waiting.push(job);
    this.next();
  }

  /** A job that has more to do: before the others that are as urgent, and after any more urgent one. */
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
      const [job] = this.waiting.splice(
        this.waiting.findIndex((waiting) => waiting.priority === urgent),
        1,
      );
      this.running += 1;
      const done = () => {
        this.running -= 1;
        this.next();
      };
      job!.start().then(done, done);
    }
  }
}
