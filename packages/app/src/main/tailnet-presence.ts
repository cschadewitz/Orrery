/**
 * Tailnet presence for the Machines view (#1230): for each profile on the view's screen that is
 * bound to a tailnet node, and each saved HTTPS connection there whose URL names one (#1811),
 * whether that node is online, read from this computer's Tailscale client without connecting to it.
 *
 * It reads only while some window shows the Machines view: the first watcher starts a read and
 * a modest interval, the last one leaving stops it. One read runs at a time. What it says is a
 * hint beside a machine; the connection state still comes from its own connection. With Tailscale not
 * running here, or the flags off, it says nothing. With no such machine on screen it never asks.
 *
 * Electron-free, so its timing and watcher bookkeeping are a plain test.
 */
import { isIP } from "node:net";
import type { TailnetBinding, TailnetPresence, TailnetRead } from "@orrery/protocol/tailnet";
import { tailnetNamePresence, tailnetPresence } from "@orrery/protocol/tailnet";

/** How often the client is asked while the view is open. */
export const PRESENCE_INTERVAL_MS = 30_000;

/** Presence by machine key (`profile:<id>`, `https:<id>`). Empty when there is nothing to say. */
export type PresenceSnapshot = Record<string, TailnetPresence>;

/**
 * How a machine on screen is found on the tailnet: by the node its profile is bound to, or, for a
 * saved HTTPS connection, which has no binding, by the host name in its URL.
 */
export type PresenceBinding = { key: string } & ({ tailnet: TailnetBinding } | { host: string });

export interface TailnetPresenceOptions {
  /** One read of the local tailnet (`readTailnet`); never throws. */
  read: () => Promise<TailnetRead>;
  /** The machines the view shows that may be on the tailnet, read fresh each time. */
  bindings: () => readonly PresenceBinding[];
  /** Called with every new snapshot, for the watchers. */
  onChange: (snapshot: PresenceSnapshot) => void;
  intervalMs?: number;
  setInterval?: (run: () => void, ms: number) => unknown;
  clearInterval?: (handle: unknown) => void;
}

/**
 * The bindings presence is read for: only the profiles bound to a node whose machine is on the
 * view's screen (`profile:<id>` keys), never every saved tailnet profile.
 */
export function shownBindings(
  profiles: readonly { id: string; tailnet?: TailnetBinding | undefined }[],
  machineKeys: readonly string[],
): PresenceBinding[] {
  const shown = new Set(machineKeys);
  return profiles.flatMap((profile) => {
    const key = `profile:${profile.id}`;
    return profile.tailnet && shown.has(key) ? [{ key, tailnet: profile.tailnet }] : [];
  });
}

/**
 * The saved HTTPS connections on the view's screen whose URL could name a tailnet machine (#1811):
 * a full DNS name, never an address or a bare host name.
 */
export function shownHttpsBindings(
  connections: readonly { id: string; url: string }[],
  machineKeys: readonly string[],
): PresenceBinding[] {
  const shown = new Set(machineKeys);
  return connections.flatMap((connection) => {
    const key = `https:${connection.id}`;
    if (!shown.has(key)) return [];
    const host = new URL(connection.url).hostname;
    return host.includes(".") && isIP(host) === 0 ? [{ key, host }] : [];
  });
}

export class TailnetPresenceWatch {
  private readonly watchers = new Set<number>();
  private timer: unknown;
  private reading = false;
  private current: PresenceSnapshot = {};
  /** Counts starts and stops, so a read that finishes after the last watcher left says nothing. */
  private epoch = 0;

  constructor(private readonly o: TailnetPresenceOptions) {}

  /** What is known now, only for the machines shown now: never one that has left the screen. */
  get snapshot(): PresenceSnapshot {
    this.prune();
    return this.current;
  }

  /** A window started or stopped showing the Machines view. */
  watch(watcher: number, on: boolean): void {
    const before = this.watchers.size;
    if (on) this.watchers.add(watcher);
    else this.watchers.delete(watcher);
    if (before === 0 && this.watchers.size > 0) this.start();
    else if (before > 0 && this.watchers.size === 0) this.stop();
  }

  /** The machines on screen changed: read again now, while a window watches. */
  refresh(): void {
    // A machine that left the screen is dropped now, not when the next read finishes.
    if (this.prune()) this.o.onChange(this.current);
    if (this.watchers.size > 0) void this.poll();
  }

  /** Drop entries for machines no longer shown. Whether anything was dropped. */
  private prune(): boolean {
    const shown = new Set(this.o.bindings().map((binding) => binding.key));
    const kept = Object.fromEntries(Object.entries(this.current).filter(([key]) => shown.has(key)));
    if (Object.keys(kept).length === Object.keys(this.current).length) return false;
    this.current = kept;
    return true;
  }

  close(): void {
    this.watchers.clear();
    this.stop();
  }

  private start(): void {
    this.epoch++;
    void this.poll();
    this.timer = (this.o.setInterval ?? setInterval)(() => void this.poll(), this.o.intervalMs ?? PRESENCE_INTERVAL_MS);
  }

  private stop(): void {
    this.epoch++;
    if (this.timer !== undefined) (this.o.clearInterval ?? ((handle) => clearInterval(handle as never)))(this.timer);
    this.timer = undefined;
    this.current = {};
  }

  private async poll(): Promise<void> {
    // With no such machine on screen there is nothing to ask Tailscale.
    if (this.reading || this.o.bindings().length === 0) return;
    this.reading = true;
    const epoch = this.epoch;
    try {
      const read = await this.o.read();
      if (epoch !== this.epoch || this.watchers.size === 0) return;
      const next: PresenceSnapshot = {};
      if (read.state === "running")
        for (const binding of this.o.bindings()) {
          const presence =
            "tailnet" in binding
              ? tailnetPresence(read.snapshot, binding.tailnet)
              : tailnetNamePresence(read.snapshot, binding.host);
          if (presence) next[binding.key] = presence;
        }
      if (JSON.stringify(next) === JSON.stringify(this.current)) return;
      this.current = next;
      this.o.onChange(next);
    } finally {
      this.reading = false;
    }
  }
}
