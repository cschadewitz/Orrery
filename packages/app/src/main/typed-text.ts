/**
 * Text typed into a field that hands itself over only when the field is left (#2684): the
 * window says when it holds some, and is asked to hand it over before it closes or the app
 * quits. Electron-free for tests.
 *
 * A window that holds nothing is never asked, so an ordinary close is unchanged. The wait is
 * bounded, and a window is asked once per close: a field whose text is refused, or a daemon that
 * does not answer, must not keep the app open.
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
  private readonly waiting = new Map<number, () => void>();
  constructor(private readonly deadlineMs = HAND_OVER_MS) {}

  /** What the window `id` says about its fields. */
  hold(id: number, held: boolean): void {
    if (held) this.holding.add(id);
    else {
      this.holding.delete(id);
      this.asked.delete(id);
    }
  }

  /** The window has handed its text over and the daemon has answered for it. */
  handedOver(id: number): void {
    this.waiting.get(id)?.();
  }

  /** The window or its document is gone. */
  forget(id: number): void {
    this.hold(id, false);
    this.handedOver(id);
  }

  /** Whether closing `id` has to wait for it. */
  waits(id: number): boolean {
    return this.holding.has(id) && !this.asked.has(id);
  }

  /** Ask each window that holds text, and settle when all have answered or time is up. */
  async handOver(windows: readonly TypedTextWindow[]): Promise<void> {
    await Promise.all(
      windows
        .filter(({ id }) => this.waits(id))
        .map(
          (window) =>
            new Promise<void>((resolve) => {
              const finish = () => {
                clearTimeout(timer);
                this.waiting.delete(window.id);
                resolve();
              };
              const timer = setTimeout(finish, this.deadlineMs);
              this.asked.add(window.id);
              this.waiting.set(window.id, finish);
              try {
                window.ask();
              } catch {
                finish();
              }
            }),
        ),
    );
  }
}
