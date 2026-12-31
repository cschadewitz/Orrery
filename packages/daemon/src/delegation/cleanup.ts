/**
 * Stopping the work an ended parent run left on a remote (#2606).
 *
 * A session settles its own delegation, but only while it lives: a remote that could not be
 * reached for the length of a cancel, or that refused the credential mid-step, keeps running work
 * nobody waits for. This looks at the receipts (`receipts.ts`) from the daemon itself, and settles
 * what is left once the remote answers again:
 *
 * - a `cancel-pending` receipt, whatever its parent run does now: the cancel was already decided;
 * - any other receipt that is not settled, once its parent run has ended and no session of that run
 *   is open here. An ended run is never taken up again, so nothing will follow that work.
 *
 * It acts only on the workspace the receipt was made in, as the remote's current enrollment names
 * it, and proves the daemon there like a session does. So it also stops the work of an earlier
 * enrollment, whose credential may be gone. A key can be fenced only by the principal that sent
 * it. A run can be cancelled by any principal that may control it there: the same one under a new
 * credential, as a renewed enrollment is, or one that is not limited to its own runs. To another
 * such a run is not there; it goes on, and its receipt stays open.
 *
 * Nothing is dialled while there is nothing to settle. A remote that cannot be reached is tried
 * again after a wait that doubles up to `MAX_WAIT_MS`; a session that opens there, or a new
 * enrollment, ends the wait.
 */
import { silentLogger, systemClock, type Clock, type Logger, type RemoteDaemonSpec } from "@orrery/core";
import { settleLeftDelegations } from "./daemon-session.js";
import { enrollmentInProgress, readEnrollment, type Enrollment } from "./enrollment.js";
import { connectEnrolled, remoteFiles, remoteProfile, type DelegationOptions } from "./index.js";
import { DelegationReceipts, type DelegationReceipt, type ParentActive } from "./receipts.js";

/** How often the receipts are looked at. */
const LOOK_MS = 5_000;
/** The first wait after a remote could not be settled with, and the longest. */
const FIRST_WAIT_MS = 5_000;
const MAX_WAIT_MS = 5 * 60_000;

/** The delegated sessions open in this process, by parent run. */
export class DelegationActivity {
  private readonly runs = new Map<string, number>();
  private readonly listeners = new Set<(remoteId: string) => void>();

  /** A session to `remoteId` opened for `runId`; it is over once `ended` settles. */
  opened(remoteId: string, runId: string | undefined, ended: Promise<void>): void {
    if (runId !== undefined) {
      this.runs.set(runId, (this.runs.get(runId) ?? 0) + 1);
      const over = () => {
        const left = this.runs.get(runId)! - 1;
        if (left > 0) this.runs.set(runId, left);
        else this.runs.delete(runId);
      };
      void ended.then(over, over);
    }
    for (const listener of this.listeners) listener(remoteId);
  }

  /** Whether a session of this parent run is open here. */
  has(runId: string): boolean {
    return this.runs.has(runId);
  }

  /** Told each remote a session opened to: it can be reached. */
  onOpened(listener: (remoteId: string) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
}

export interface DelegationCleanupOptions extends Pick<
  DelegationOptions,
  "remotes" | "configDir" | "receiptsDir" | "tunnel" | "pollMs"
> {
  /** Whether a parent run is still going on. A throw leaves its delegations alone for now. */
  parentActive: ParentActive;
  activity?: DelegationActivity | undefined;
  logger?: Logger | undefined;
  clock?: Clock | undefined;
  /** Test seam: how often the receipts are looked at. */
  lookMs?: number;
}

export interface DelegationCleanup {
  /** Stop looking and give up what is under way; its receipts stay for the next start. */
  close(): Promise<void>;
}

interface Waiting {
  /** Not before this time. */
  until: number;
  /** How long the next failure waits. */
  next: number;
  /** The enrollment the last attempt was made under. */
  credentialId: string;
}

/** Whether `receipt` can be settled under `enrollment`: the same workspace, and an identity that may. */
function settleableUnder(receipt: DelegationReceipt, enrollment: Enrollment): boolean {
  return (
    receipt.binding.workspaceId === enrollment.workspaceId &&
    (receipt.remoteRunId !== undefined || receipt.binding.principalId === enrollment.principalId)
  );
}

export function startDelegationCleanup(options: DelegationCleanupOptions): DelegationCleanup {
  const logger = options.logger ?? silentLogger;
  const clock = options.clock ?? systemClock;
  const receipts = new DelegationReceipts(options.receiptsDir);
  const waiting = new Map<string, Waiting>();
  const stop = new AbortController();

  /** What is left to settle on each remote. */
  const left = async (): Promise<Map<string, DelegationReceipt[]>> => {
    const byRemote = new Map<string, DelegationReceipt[]>();
    for (const receipt of receipts.open().receipts) {
      if (receipt.state !== "cancel-pending") {
        if (options.activity?.has(receipt.parentRunId)) continue;
        if (await options.parentActive(receipt.parentRunId).catch(() => true)) continue;
      }
      const same = byRemote.get(receipt.profile);
      if (same) same.push(receipt);
      else byRemote.set(receipt.profile, [receipt]);
    }
    return byRemote;
  };

  const settle = async (remote: RemoteDaemonSpec, found: readonly DelegationReceipt[]): Promise<void> => {
    const files = remoteFiles(options.configDir, remote);
    if (enrollmentInProgress(files.enrollmentFile)) return;
    let record: Enrollment | undefined;
    try {
      record = readEnrollment(files.enrollmentFile);
    } catch {
      // Whatever delegates there refuses and says so; nothing can be settled under it.
    }
    if (!record) return;
    const mine = found.filter((receipt) => settleableUnder(receipt, record));
    if (!mine.length) return;
    const before = waiting.get(remote.id);
    if (before && before.credentialId === record.credentialId && clock.now() < before.until) return;
    let failure: unknown;
    let open = mine.length;
    try {
      const profile = remoteProfile(remote);
      const { enrollment, token, transport } = await connectEnrolled(
        remote,
        profile,
        files,
        options.tunnel,
        stop.signal,
      );
      const allowed = mine.filter((receipt) => settleableUnder(receipt, enrollment));
      const left = await settleLeftDelegations(
        {
          profile: remote.id,
          remoteName: profile.name,
          transport,
          token,
          binding: enrollment,
          receipts,
          logger,
          clock,
          stop: stop.signal,
          ...(options.pollMs ? { pollMs: options.pollMs } : {}),
        },
        allowed,
      );
      // An enrollment that changed since it was first read may not settle all of them: those stay open.
      open = mine.length - allowed.length + left;
    } catch (error) {
      failure = error;
    }
    if (stop.signal.aborted) return;
    const done = mine.length - open;
    if (done > 0)
      logger.info("work left on a remote by ended runs was stopped", { remote: remote.id, delegations: done });
    if (open === 0) {
      waiting.delete(remote.id);
      return;
    }
    const wait = before && before.credentialId === record.credentialId ? before.next : FIRST_WAIT_MS;
    waiting.set(remote.id, {
      until: clock.now() + wait,
      next: Math.min(wait * 2, MAX_WAIT_MS),
      credentialId: record.credentialId,
    });
    // Said once for each time it starts, not at every attempt.
    if (wait === FIRST_WAIT_MS)
      logger.warn("work left on a remote by ended runs is not stopped yet; it is tried again", {
        remote: remote.id,
        delegations: open,
        ...(failure !== undefined ? { error: failure instanceof Error ? failure.message : "unknown" } : {}),
      });
  };

  const look = async (): Promise<void> => {
    const remotes = options.remotes();
    if (!remotes.length) return;
    const byRemote = await left();
    for (const id of waiting.keys()) if (!byRemote.has(id)) waiting.delete(id);
    // Side by side: one remote that does not answer never holds up another.
    await Promise.all(
      remotes.map(async (remote) => {
        const found = byRemote.get(remote.id);
        if (found && !stop.signal.aborted) await settle(remote, found);
      }),
    );
  };

  let looking: Promise<void> | undefined;
  let failing = false;
  const tick = () => {
    if (looking || stop.signal.aborted) return;
    looking = look()
      .then(
        () => void (failing = false),
        (error: unknown) => {
          // Once each time it starts to fail, not at every look.
          if (!failing) logger.warn("delegation receipts could not be looked at", { error: String(error) });
          failing = true;
        },
      )
      .finally(() => {
        looking = undefined;
      });
  };
  // A session that opened there proves the remote answers: its wait is over.
  const unlisten = options.activity?.onOpened((remoteId) => {
    const held = waiting.get(remoteId);
    if (held) held.until = 0;
  });
  const timer = setInterval(tick, options.lookMs ?? LOOK_MS);
  timer.unref();
  tick();

  return {
    close: async () => {
      stop.abort();
      clearInterval(timer);
      unlisten?.();
      await looking;
    },
  };
}
