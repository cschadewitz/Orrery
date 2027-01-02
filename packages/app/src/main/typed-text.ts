/**
 * Text typed into a field that hands itself over only when the field is left (#2684): the
 * window says when it holds some, and is asked to hand it over before it closes or the app
 * quits. Electron-free for tests.
 *
 * A window holds text until the daemon has answered for it. One that holds nothing is never asked,
 * so an ordinary close is unchanged. The wait is bounded, and a window is asked once: a field whose
 * text is refused, or a daemon that does not answer, must not keep the app open. Closing or quitting
 * again meanwhile waits for the same answer.
 */
export const HAND_OVER_MS = 3000;

export interface TypedTextWindow {
  readonly id: number;
  /** Ask the window to hand its text over; it answers through `handedOver`. */
  ask(): void;
}

export class TypedText {
  private readonly holding = new Set<number>();
  private readonly asked = new Set<number>();
  private readonly waiting = new Map<number, { answered: Promise<void>; finish: () => void }>();
  private quitting = false;
  constructor(private readonly deadlineMs = HAND_OVER_MS) {}

  /** What the window `id` says about its fields. */
  hold(id: number, held: boolean): void {
    if (held) this.holding.add(id);
    else {
      this.holding.delete(id);
      this.asked.delete(id);
      this.handedOver(id);
    }
  }

  /** The window has handed its text over and the daemon has answered for it. */
  handedOver(id: number): void {
    this.waiting.get(id)?.finish();
  }

  /** The window or its document is gone. */
  forget(id: number): void {
    this.hold(id, false);
  }

  /** Whether closing `id` has to wait for it. */
  waits(id: number): boolean {
    return this.waiting.has(id) || (this.holding.has(id) && !this.asked.has(id));
  }

  /** Whether the window must stay open for now. `again` closes it once the text is handed over. */
  deferClose(window: TypedTextWindow, again: () => void): boolean {
    if (!this.waits(window.id)) return false;
    if (!this.waiting.has(window.id)) void this.handOver([window]).finally(again);
    return true;
  }

  /** The same for a quit, over every window. */
  deferQuit(windows: readonly TypedTextWindow[], again: () => void): boolean {
    if (!windows.some(({ id }) => this.waits(id))) return false;
    if (!this.quitting) {
      this.quitting = true;
      void this.handOver(windows).finally(() => {
        this.quitting = false;
        again();
      });
    }
    return true;
  }

  /** Ask each window that holds text, and settle when all have answered or time is up. */
  async handOver(windows: readonly TypedTextWindow[]): Promise<void> {
    await Promise.all(windows.filter(({ id }) => this.waits(id)).map((window) => this.ask(window)));
  }

  private ask(window: TypedTextWindow): Promise<void> {
    const before = this.waiting.get(window.id);
    if (before) return before.answered;
    let finish = (): void => {};
    const answered = new Promise<void>((resolve) => {
      const timer = setTimeout(() => finish(), this.deadlineMs);
      finish = () => {
        clearTimeout(timer);
        this.waiting.delete(window.id);
        resolve();
      };
    });
    this.asked.add(window.id);
    this.waiting.set(window.id, { answered, finish });
    try {
      window.ask();
    } catch {
      finish();
    }
    return answered;
  }
}
