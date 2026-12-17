/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): one consumer's subscription,
 * with a bounded queue.
 *
 * The bus offers each delivery synchronously, as its record becomes durable; the subscription
 * hands them to its consumer one at a time, in the order offered, awaiting each. A slow consumer
 * never slows a run or another consumer: what waits is this queue, and it holds at most
 * `capacity` deliveries.
 *
 * When the queue is full, nothing of a durable log is dropped. The subscription stops holding that
 * log's deliveries, remembers the first it could not hold and the newest offered since, and,
 * once the consumer has taken what is queued, reads the log back (`replayLifecycle`) and delivers
 * that stretch from it, until it has caught up with what the bus offered meanwhile. The consumer sees every delivery of every
 * log once, in log order; only the time it sees them changes. A daemon record has no log to read
 * back, so one that does not fit is recorded as lost (`LifecycleConsumer.lost`) instead.
 */
import type { HookObserveEvent } from "@orrery/core";
import { compareCursors, logKey, type LifecycleCursor, type LifecycleDelivery, type LifecycleLog } from "./cursor.js";

/** Something that reads the bus: the hook journal, a coordinator watch, a peer or trigger feed, plugins. */
export interface LifecycleConsumer {
  /** Names the consumer in the bus's problem reports. */
  readonly name: string;
  /** Only these events; every observe event when absent. */
  readonly names?: readonly HookObserveEvent[] | undefined;
  /**
   * Take one delivery. The next waits until this settles; what it throws is reported and the
   * stream goes on, so a consumer that must not lose one records it before it returns.
   */
  deliver(delivery: LifecycleDelivery): void | Promise<void>;
  /** A daemon record that did not fit in the queue and has no log to be read back from. */
  lost?(cursor: LifecycleCursor, name: string): void;
}

interface Behind {
  readonly log: LifecycleLog;
  /** The first delivery not held: catching up starts here. */
  from: LifecycleCursor;
  /** The newest delivery offered since. Caught up once one at or after it is delivered. */
  latest: LifecycleCursor;
}

export interface LifecycleSubscriptionOptions {
  readonly capacity: number;
  /** Every delivery of `log`, as a replay yields it. */
  readonly replay: (log: LifecycleLog) => Promise<LifecycleDelivery[]>;
  readonly problem: (message: string, cause?: unknown) => void;
  /** Called whenever the subscription may have become idle. */
  readonly changed: () => void;
}

export class LifecycleSubscription {
  private readonly queue: LifecycleDelivery[] = [];
  private readonly behind = new Map<string, Behind>();
  private readonly names: ReadonlySet<string> | undefined;
  private draining = false;
  private closed = false;
  /** Daemon records that did not fit, since the subscription opened. */
  lostCount = 0;

  constructor(
    readonly consumer: LifecycleConsumer,
    private readonly options: LifecycleSubscriptionOptions,
    private readonly detach: () => void,
  ) {
    this.names = consumer.names ? new Set(consumer.names) : undefined;
  }

  /** Whether nothing is queued, being delivered or still to be read back. */
  get idle(): boolean {
    return this.closed || (!this.draining && this.queue.length === 0 && this.behind.size === 0);
  }

  /** Stop: nothing more is delivered. */
  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.queue.length = 0;
    this.behind.clear();
    this.detach();
    this.options.changed();
  }

  /** Called by the bus for every delivery, in order per log. */
  offer(delivery: LifecycleDelivery): void {
    if (this.closed || (this.names && !this.names.has(delivery.event.name))) return;
    const cursor = delivery.cursor;
    const key = logKey(cursor);
    const behind = this.behind.get(key);
    if (behind) {
      behind.latest = cursor;
      return;
    }
    if (this.queue.length >= this.options.capacity) {
      if (cursor.source === "daemon") {
        this.lostCount++;
        try {
          this.consumer.lost?.(cursor, delivery.event.name);
        } catch (error) {
          this.options.problem(`${this.consumer.name} failed to record a lost daemon record`, error);
        }
        return;
      }
      this.behind.set(key, { log: { source: cursor.source, key: cursor.key }, from: cursor, latest: cursor });
      return;
    }
    this.queue.push(delivery);
    this.drain();
  }

  private drain(): void {
    if (this.draining || this.closed) return;
    this.draining = true;
    void this.run().finally(() => {
      this.draining = false;
      if (!this.closed && (this.queue.length || this.behind.size)) this.drain();
      else this.options.changed();
    });
  }

  private async run(): Promise<void> {
    for (;;) {
      if (this.closed) return;
      const next = this.queue.shift();
      if (next) {
        await this.deliver(next);
        continue;
      }
      const [key, behind] = this.behind.entries().next().value ?? [];
      if (!key || !behind) return;
      await this.catchUp(key, behind);
    }
  }

  private async deliver(delivery: LifecycleDelivery): Promise<void> {
    try {
      await this.consumer.deliver(delivery);
    } catch (error) {
      this.options.problem(`${this.consumer.name} failed on ${delivery.event.name}`, error);
    }
  }

  /**
   * Deliver `behind.log` from the log, from `behind.from` up to the newest delivery offered. Only
   * what was offered is read back: anything newer is offered later and queued then, so nothing is
   * delivered twice.
   */
  private async catchUp(key: string, behind: Behind): Promise<void> {
    let last: LifecycleCursor | undefined;
    try {
      const deliveries = await this.options.replay(behind.log);
      for (const delivery of deliveries) {
        if (this.closed) return;
        if (compareCursors(delivery.cursor, behind.from) < 0) continue;
        // Past what the bus has offered: the bus offers it later, and it is queued then.
        if (compareCursors(delivery.cursor, behind.latest) > 0) break;
        if (this.names && !this.names.has(delivery.event.name)) continue;
        await this.deliver(delivery);
        last = delivery.cursor;
      }
    } catch (error) {
      // The log could not be read back: those deliveries are reported, not silently skipped.
      this.behind.delete(key);
      this.options.problem(
        `${this.consumer.name} could not catch up on ${behind.log.source} ${behind.log.key} from seq ${behind.from.seq}`,
        error,
      );
      return;
    }
    if (!last) {
      // Every offered delivery was durable before it was offered, so the log holds `from`. A log
      // that does not has been rewritten under the bus; say so rather than wait for it forever.
      this.behind.delete(key);
      this.options.problem(
        `${this.consumer.name}: ${behind.log.source} ${behind.log.key} no longer holds seq ${behind.from.seq}`,
      );
    } else if (compareCursors(last, behind.latest) >= 0) {
      this.behind.delete(key);
    } else {
      behind.from = { ...last, index: last.index + 1 };
    }
  }
}
