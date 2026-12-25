/**
 * When a file on screen is asked about again (#2545): the clock, with no file and no bridge in it.
 *
 * - **Only while somebody can see it and something may write it.** Out of view it asks nothing. In
 *   view again it asks at once, for what happened meanwhile.
 * - **Soon after a tool call that named the file, and otherwise less and less often:** after 2 s,
 *   then 4 s, up to 30 s while nothing changes, and from 2 s again after a change.
 * - **One question at a time**, and between two at least four times as long as the last one took, so
 *   a large file that is written all the time takes a part of a connection and not all of it. After
 *   a tool call it is as long as the last one took.
 * - **Once more at the end.** When nothing writes it any more, the last question is asked, as soon as
 *   somebody can see the answer, and then no other.
 */
export const FIRST_WAIT_MS = 2_000;
export const LONGEST_WAIT_MS = 30_000;
/** A tool call is several notifications, and the file may be written just after the last of them. */
export const SOON_MS = 250;

export class AskAgain {
  private live = false;
  private seen = false;
  /** It was in view and is not now. */
  private left = false;
  /** The last question is still to be asked. */
  private owed = false;
  private asking = false;
  private stopped = false;
  private wait = FIRST_WAIT_MS;
  private took = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  /** The next question is due soon, and not only after `wait`. */
  private hurry = false;

  /** `ask` answers whether the file had changed. One that fails is one that had not. */
  constructor(private readonly ask: () => Promise<boolean>) {}

  set({ live, seen }: { live: boolean; seen: boolean }): void {
    if (live === this.live && seen === this.seen) return;
    const over = this.live && !live;
    const back = seen && this.left;
    this.left = !seen && (this.seen || this.left);
    this.live = live;
    this.seen = seen;
    if (over) this.owed = true;
    if (live) this.owed = false;
    if (over || back) this.hurry = true;
    this.plan();
  }

  /** Something that names the file just happened. */
  soon(): void {
    // One that waits already is not put off, or a tool that reports all the time would never end the wait.
    if (!this.live || !this.seen || this.hurry) return;
    this.hurry = true;
    this.plan();
  }

  stop(): void {
    this.stopped = true;
    clearTimeout(this.timer);
  }

  private plan(): void {
    clearTimeout(this.timer);
    if (this.stopped || this.asking || !this.seen || !(this.live || this.owed)) return;
    const wait = this.hurry ? Math.max(SOON_MS, this.took) : Math.max(this.wait, 4 * this.took);
    this.timer = setTimeout(() => void this.now(), wait);
  }

  private async now(): Promise<void> {
    this.asking = true;
    this.hurry = this.owed = false;
    const began = performance.now();
    const changed = await this.ask().catch(() => false);
    this.took = performance.now() - began;
    this.asking = false;
    this.wait = changed ? FIRST_WAIT_MS : Math.min(2 * this.wait, LONGEST_WAIT_MS);
    this.plan();
  }
}
