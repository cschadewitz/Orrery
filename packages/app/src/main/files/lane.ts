/**
 * Who asks the daemon next (#2537): one lane per connection, through which every `files.*` call
 * goes. It lets a few run at once and makes the rest wait, so file traffic leaves the transport's
 * other sockets (8 over SSH, `client/stream-transport.ts`) to the calls the screens make.
 *
 * What something on screen waits for goes before what is only fetched ahead for it. A running call
 * is never interrupted for a more urgent one: that would throw its bytes away, and over SSH its
 * connection too.
 */

/** `interactive`: something on screen waits for it. `background`: fetched ahead, nothing waits yet. */
export type Priority = "interactive" | "background";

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
      const urgent = this.waiting.findIndex((job) => job.priority === "interactive");
      const [job] = this.waiting.splice(Math.max(urgent, 0), 1);
      this.running += 1;
      const done = () => {
        this.running -= 1;
        this.next();
      };
      job!.start().then(done, done);
    }
  }
}
