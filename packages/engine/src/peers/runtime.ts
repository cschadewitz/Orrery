/**
 * Peer collaboration's runtime for one daemon (#373, #375; experimental flag `peer-collaboration`):
 * the one `JournalPeerService` over the store's mailbox journal, the orchestrator's step seam and
 * the sweeper, wired together, with live presence (`livePeerPresence`, #2254) unless a test passes
 * its own. `orrery serve` builds it only with the flag on and a store that keeps a mailbox durably;
 * the daemon's operator methods and the peer tools take `service`.
 */
import { featureEnabled, PEER_COLLABORATION_FLAG, type PeerCollaborationConfig } from "@orrery/core";
import { requireDurableMailbox, type Stores } from "@orrery/store";
import type { Orchestrator } from "../orchestrator.js";
import { JournalPeerService, type JournalPeerServiceOptions } from "./service.js";
import { PeerStepSeam, type PeerStepSeamOptions } from "./lifecycle.js";
import { PeerSweeper, type PeerRecoveryReport } from "./sweeper.js";
import { livePeerPresence } from "./presence.js";

export interface PeerRuntimeOptions
  extends
    Omit<JournalPeerServiceOptions, "journal" | "guard" | "limits">,
    Pick<PeerStepSeamOptions, "servers" | "deliveryMode" | "refusal" | "shim"> {
  readonly stores: Stores;
  readonly orchestrator: Orchestrator;
  /** The workspace's live `collaboration` configuration. */
  readonly collaboration: () => PeerCollaborationConfig | undefined;
  /** Refuse a store that cannot keep a mailbox durably; tests pass `true` for the memory store. */
  readonly allowMemory?: boolean;
  readonly onError?: (error: unknown, scopeId?: string) => void;
}

export interface PeerRuntime {
  readonly service: JournalPeerService;
  readonly seam: PeerStepSeam;
  readonly sweeper: PeerSweeper;
  /** Recover, then sweep on time, and give the orchestrator its seam. */
  start(): Promise<PeerRecoveryReport>;
  stop(): Promise<void>;
}

/** The runtime, or undefined with the flag off. Throws `PEER_UNAVAILABLE` on a store without a durable mailbox. */
export function createPeerRuntime(options: PeerRuntimeOptions): PeerRuntime | undefined {
  if (!featureEnabled(PEER_COLLABORATION_FLAG)) return undefined;
  const journal = requireDurableMailbox(options.stores, { allowMemory: options.allowMemory === true });
  const {
    stores: _stores,
    orchestrator,
    collaboration,
    allowMemory: _allow,
    servers,
    deliveryMode,
    refusal,
    shim,
    onError,
    ...rest
  } = options;
  // Live presence (#2254) from the run's lease and what this daemon's steps hold; a test may pass its own.
  const presence =
    rest.presence ??
    livePeerPresence({
      holder: (runId) => orchestrator.peerRunHolder(runId),
      held: (participant) => seam.heldPresence(participant),
    });
  const service = new JournalPeerService({
    ...rest,
    journal,
    limits: collaboration()?.limits ?? {},
    guard: (runId) => orchestrator.peerWriteFence(runId),
    presence,
  });
  const seam: PeerStepSeam = new PeerStepSeam({
    service,
    // A turn or session of a step moved its participant's presence: the service tells it, coalesced.
    presenceChanged: (scopeId) => service.presenceChanged(scopeId),
    collaboration,
    ...(servers ? { servers } : {}),
    ...(deliveryMode ? { deliveryMode } : {}),
    ...(refusal ? { refusal } : {}),
    ...(shim ? { shim } : {}),
    ...(rest.clock ? { now: rest.clock } : {}),
  });
  const sweeper = new PeerSweeper({
    service,
    journal,
    ...(rest.clock ? { clock: rest.clock } : {}),
    runStatus: (runId) => orchestrator.peerRunStatus(runId),
    ...(onError ? { onError } : {}),
  });
  return {
    service,
    seam,
    sweeper,
    async start() {
      const report = await sweeper.start();
      orchestrator.peers = seam;
      return report;
    },
    async stop() {
      if (orchestrator.peers === seam) orchestrator.peers = undefined;
      await sweeper.stop();
    },
  };
}
