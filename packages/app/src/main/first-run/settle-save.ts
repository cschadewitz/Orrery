/**
 * Keeps the app's own workspace reopenable when the app quits right after a configuration save (#2604).
 *
 * The window reviews and binds each save for reopening (`renderer/src/first-run/reopen-binding.ts`), and a quit takes
 * the window away in the middle of that. Main saw the save go through, so before it closes the workspace it finishes
 * the same review and bind, for exactly the revision the daemon said it wrote. Every check of the review still
 * applies: a configuration the app cannot reopen with stays unbound, and nothing else is ever bound.
 */
import { dirname } from "node:path";
import type { ConfigSetParams, ConfigSetResult } from "@orrery/protocol";
import type { FirstRunSetup } from "./setup.js";

/** How long a quit waits for a save. A daemon that does not answer must not keep the app open. */
export const SAVE_SETTLE_MS = 5_000;
const BUSY_POLL_MS = 20;

export class SavedConfiguration {
  private readonly writing = new Set<Promise<unknown>>();
  private last: { revision: string; path: string } | undefined;

  constructor(
    private readonly setup: Pick<FirstRunSetup, "isBusy" | "status" | "reviewConfiguration" | "bindConfiguration">,
  ) {}

  /** Follows one `config.set` of this app. */
  track(params: ConfigSetParams, write: Promise<ConfigSetResult>): Promise<ConfigSetResult> {
    if (params.document !== "config" || params.validateOnly) return write;
    const followed = write.then(
      ({ document }) => {
        this.last = { revision: document.revision, path: document.path };
      },
      () => undefined,
    );
    this.writing.add(followed);
    void followed.then(() => this.writing.delete(followed));
    return write;
  }

  /** Whether a quit has anything to wait for: a save was made, or is being made, by this app. */
  get unsettled(): boolean {
    return this.writing.size > 0 || this.last !== undefined;
  }

  /** Binds the last save if the window did not get to it. Never rejects, and takes at most `limitMs`. */
  async settle(limitMs = SAVE_SETTLE_MS): Promise<void> {
    let expired = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const limit = new Promise<void>((resolve) => {
      timer = setTimeout(() => {
        expired = true;
        resolve();
      }, limitMs);
    });
    const assertCurrent = () => {
      if (expired) throw new Error("The quit stopped waiting for the saved configuration");
    };
    try {
      await Promise.race([this.bind(assertCurrent).catch(() => undefined), limit]);
    } finally {
      clearTimeout(timer);
    }
  }

  private async bind(assertCurrent: () => void): Promise<void> {
    while (this.writing.size > 0) await Promise.all(this.writing);
    const saved = this.last;
    if (!saved) return;
    // The window's own review or bind may still be running.
    const idle = async () => {
      while (this.setup.isBusy) {
        assertCurrent();
        await new Promise((resolve) => setTimeout(resolve, BUSY_POLL_MS));
      }
      assertCurrent();
    };
    await idle();
    const status = await this.setup.status();
    if (
      status.state !== "selection-required" ||
      !status.changedConfiguration ||
      status.changedConfiguration.workspace !== dirname(saved.path)
    )
      return;
    await idle();
    const reviewed = await this.setup.reviewConfiguration(assertCurrent);
    if (reviewed.state !== "configuration-review" || reviewed.review.revision !== saved.revision) return;
    await this.setup.bindConfiguration(reviewed.review.id, assertCurrent);
  }
}
