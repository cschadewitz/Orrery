/**
 * The addresses the page may use, and what each stands for (#2537). An address is 256 random bits
 * after a fixed prefix; it names no host, no path and no run. It works for the one window it was
 * given to, and stops when that window closes or leaves its page, when the connection changes, or
 * when the page releases it. Whoever asks with any other is told the same as for one that never
 * was.
 *
 * That ends what is answered, not what a page already has: a picture it loaded stays in its own
 * memory, and the same page can show it again without asking.
 */
import { randomBytes } from "node:crypto";
import type { FileView } from "@orrery/protocol";
import type { FileTransfer } from "./transfer.js";

export const FILE_SCHEME = "orrery-file";

export interface Grant {
  /** The window it was given to (`webContents.id`). */
  readonly window: number;
  /** What the daemon described, with the hash of that version. */
  readonly view: FileView;
  readonly transfer: FileTransfer;
}

export interface LiveGrant extends Grant {
  readonly url: string;
  /** Aborted when the address stops working. */
  readonly ended: AbortSignal;
}

export class TokenTable {
  private readonly grants = new Map<string, { grant: LiveGrant; end: AbortController }>();

  /** `onEnd` hears once when the address stops working, whatever ended it. */
  constructor(private readonly onEnd: (grant: LiveGrant) => void) {}

  issue(grant: Grant): LiveGrant {
    const end = new AbortController();
    const url = `${FILE_SCHEME}://file/${randomBytes(32).toString("base64url")}`;
    const live = { ...grant, url, ended: end.signal };
    this.grants.set(url, { grant: live, end });
    return live;
  }

  /** What the address stands for, if it is this window's. */
  find(url: string, window: number): LiveGrant | undefined {
    const grant = this.grants.get(url)?.grant;
    return grant?.window === window ? grant : undefined;
  }

  release(url: string, window: number): void {
    if (this.find(url, window)) this.end(url);
  }

  endWindow(window: number): void {
    for (const [url, { grant }] of [...this.grants]) if (grant.window === window) this.end(url);
  }

  endAll(): void {
    for (const url of [...this.grants.keys()]) this.end(url);
  }

  private end(url: string): void {
    const entry = this.grants.get(url);
    // What ended just before gave this one back itself.
    if (!entry) return;
    this.grants.delete(url);
    entry.end.abort();
    this.onEnd(entry.grant);
  }
}
