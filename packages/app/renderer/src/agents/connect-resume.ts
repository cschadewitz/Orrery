/**
 * The test still owed to an agent "Connect an agent" just saved (#1371), across the remount a
 * daemon restart causes. Restarting reconnects, and a reconnect remounts the whole app under the
 * connection boundary, so the panel that asked for the restart is gone by the time the daemon is
 * back; the Agents surface the app lands on takes this, once, and finishes with the test.
 *
 * Module state, like `chrome/resume-surface.ts`: it lives as long as this window's document and
 * is never persisted. Taking it withdraws it, so exactly one mount runs the test.
 */
export interface PendingConnect {
  agentId: string;
  /** What the panel calls the agent while it tests it. */
  label: string;
}

let pending: PendingConnect | undefined;

export function rememberConnect(next: PendingConnect | undefined): void {
  pending = next;
}

/** The pending test for this agent (or any, without an id), once: taking it withdraws it. */
export function takeConnect(agentId?: string): PendingConnect | undefined {
  if (!pending || (agentId !== undefined && pending.agentId !== agentId)) return undefined;
  const taken = pending;
  pending = undefined;
  return taken;
}
