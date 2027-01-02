/**
 * @orrery/daemon - the long-lived `orrery serve` process. Exposes the orchestrator over the
 * wire contract in `@orrery/protocol` so several clients (the desktop app, a CLI in client
 * mode, an editor integration) can watch and steer the same runs. Today: the transport, the
 * method table, the handshake, the read methods over a store, the WebSocket endpoint that
 * pushes run, step, agent and input notifications, and - as of v0.4.0 - the four methods
 * that write.
 *
 * Writing makes the daemon one of the interpreters rather than a spectator of them, which
 * is a real change of role: it takes a run's single-writer lease before it appends, exactly
 * as a CLI does, and refuses a run another live process holds (ADR 0008, #101). `orrery serve
 * --read-only` leaves the whole of it out.
 */
export * from "./read-model.js";
export * from "./run-media.js";
export { delegatedWorkspaces } from "./files/delegated.js";
export { Snapshots, workspaceCopiesDir } from "./files/snapshots.js";
export * from "./workflow-model.js";
export * from "./plan-model.js";
export * from "./control.js";
export * from "./plan-control.js";
export * from "./config-model.js";
export * from "./config-schema.js";
export * from "./agent-model.js";
export * from "./secrets-model.js";
export * from "./methods.js";
export * from "./notifications.js";
export * from "./subscriptions.js";
export * from "./socket.js";
export * from "./server.js";
export { prepareIngressSocket, type IngressSocketChecks } from "./tailnet-ingress.js";
export * from "./dashboard/options.js";
export {
  LAN_PRIVATE_RANGES,
  NODE_LAN_PLATFORM,
  lanAddressRefusal,
  lanRangeRefusal,
  parseLanBind,
  parseLanRange,
  resolveLan,
  resolveLanBinding,
  type DashboardLanBinding,
  type DashboardLanMount,
  type DashboardLanOptions,
  type DashboardLanPlatform,
} from "./dashboard/lan.js";
export {
  LAN_CERT_FILE,
  LAN_KEY_FILE,
  NODE_LAN_KEY_STORAGE,
  lanCertificate,
  makeLanCertificate,
  type LanKeyStorage,
} from "./dashboard/lan-certificate.js";
export { DASHBOARD_CSP, DASHBOARD_HEADERS } from "./dashboard/headers.js";
export * from "./dashboard/facade.js";
export * from "./dashboard/hub.js";
export * from "./auth/index.js";
export * from "./workflow-inputs.js";

export * from "./request-submission.js";

export * from "./live-input-authority.js";
export * from "./live-input-notifications.js";

export * from "./daemon-identity.js";
export * from "./execution-runtime.js";

export * from "./admission-retry.js";
export * from "./memory-people.js";
export * from "./memory-model.js";
export * from "./devices-model.js";
export * from "./mobile-facade.js";
export * from "./mobile-watch.js";
export * from "./mobile-commands.js";
export * from "./mobile-outbox.js";
export * from "./push/index.js";
export * from "./peers-model.js";
export * from "./peers-principal.js";
export * from "./coordinator-model.js";
export * from "./coordinator/index.js";
export * from "./ui/index.js";
export * from "./triggers-model.js";
export * from "./intake-model.js";
export * from "./triggers-control.js";
export * from "./evals/index.js";

export * from "./revision-input.js";

export * from "./operator-read-model.js";
export * from "./operator-workspace-collections.js";
export * from "./continuation-admission.js";
export * from "./operator-commands.js";

export * from "./host-resources/index.js";
export * from "./host-workstreams.js";
export * from "./operator-host-resources.js";
export * from "./delegation/index.js";
export * from "./judge-budget.js";
export * from "./judge-agents.js";
export * from "./plain-rule-judge.js";
export * from "./judge-status.js";
export * from "./usage-model.js";
export * from "./session-rpc.js";
export * from "./peers-toolset.js";
export * from "./triggers/trigger-principal.js";
export * from "./triggers/trigger-admission.js";
export * from "./triggers/trigger-recovery.js";
export * from "./triggers/trigger-publication.js";
// Hooks (#1934, experimental flag `hooks`): trust and revoke acts, and untrusted-hook attention.
export * from "./hook-trust.js";
export * from "./hook-operator.js";
export * from "./hook-trust-attention.js";
// Hooks (#1938, protocol 2.130): `hooks.list`, `hooks.get` and `hooks.changed`.
export * from "./hooks-model.js";
