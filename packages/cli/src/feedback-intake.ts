/**
 * Feedback triggers' intake in the daemon (#451; #1852, incubating flag `feedback-triggers`):
 * `orrery serve` starts the poller (`@orrery/integrations/github`) only with the flag on, only
 * when it may write its store and has an auth directory, and closes it on shutdown.
 *
 * - **Sources** are the workspace's GitHub bindings in the binding store (`auth/feedback-bindings.json`,
 *   written by `orrery triggers`). The poller reads them each cycle. It enables an enrolling binding
 *   once its baseline is complete and suspends one with a reason. Both writes name the revision it
 *   read, so a change a person made in between wins (`REVISION_STALE`).
 * - **The token** is the binding's source secret, read for the binding's own trigger principal with
 *   purpose `feedback-source` and destination the GitHub API URL (`feedbackSecrets`). A binding
 *   without a principal, or a principal without the grant, is blocked with
 *   `source-secret-unavailable`.
 * - **Storage:** the intake journal under `<store>/intake` and payloads under
 *   `<store>/intake-payloads`, the same on every store backend.
 */
import { featureEnabled, type FeedbackBinding, type Logger, type OrreryConfig } from "@orrery/core";
import {
  FileFeedbackBindingStore,
  jsonlIntakeJournal,
  ProtectedIntakePayloadStore,
  type FeedbackBindingStore,
  type LeaseStore,
} from "@orrery/store";
import { feedbackSecrets, type AuditSink, type CredentialStore, type FeedbackSecrets } from "@orrery/daemon";
import {
  FeedbackIntakePoller,
  GITHUB_API_URL,
  GitHubReadClient,
  type IntakeSource,
  type IntakeSources,
} from "@orrery/integrations/github";

export interface FeedbackIntakeWiring {
  configDir: string;
  storeDir: string;
  workspaceId: string;
  /** The configuration in effect now (secrets and hosts). */
  config: () => OrreryConfig;
  credentials: Pick<CredentialStore, "currentForPrincipal">;
  audit?: AuditSink | undefined;
  leases: LeaseStore;
  holder: string;
  logger: Logger;
  /** Defaults to the `feedback-triggers` flag. */
  enabled?: () => boolean;
  /** Tests: another binding store, token service or API URL. */
  store?: FeedbackBindingStore;
  secrets?: FeedbackSecrets;
  baseUrl?: string;
}

/** Start the intake poller, or return undefined when the flag is off. */
export function startFeedbackIntake(wiring: FeedbackIntakeWiring): FeedbackIntakePoller | undefined {
  if (!(wiring.enabled ?? (() => featureEnabled("feedback-triggers")))()) return undefined;
  const store = wiring.store ?? FileFeedbackBindingStore.forConfigDir(wiring.configDir);
  const baseUrl = wiring.baseUrl ?? GITHUB_API_URL;
  const secrets =
    wiring.secrets ??
    feedbackSecrets({
      secrets: () => wiring.config().secrets,
      host: (id) => wiring.config().hosts.find((h) => h.id === id),
      principals: (id) => wiring.credentials.currentForPrincipal(id),
      audit: wiring.audit,
    });
  const poller = new FeedbackIntakePoller({
    sources: bindingSources(store, wiring.workspaceId),
    journal: jsonlIntakeJournal(wiring.storeDir, { logger: wiring.logger }),
    payloads: new ProtectedIntakePayloadStore(wiring.storeDir),
    token: async (source) => {
      // The binding as it is now: its principal and source secret, at the revision listed.
      const binding = await store.get(source.bindingId);
      if (!binding?.principal || binding.revision !== source.revision)
        throw new Error("no trigger principal for this binding revision");
      return secrets.read({
        principalId: binding.principal.id,
        secret: binding.sourceSecret,
        purpose: "feedback-source",
        destination: baseUrl,
      });
    },
    reader: (_source, token, etags) => new GitHubReadClient({ baseUrl, token, etags }),
    leases: wiring.leases,
    holder: wiring.holder,
    logger: wiring.logger.child({ component: "feedback-intake" }),
  });
  poller.start();
  return poller;
}

/** The workspace's GitHub bindings as intake sources. */
export function bindingSources(store: FeedbackBindingStore, workspaceId: string): IntakeSources {
  const source = (b: FeedbackBinding): IntakeSource => ({
    bindingId: b.bindingId,
    revision: b.revision,
    repositoryId: b.repositoryId,
    repositoryName: b.repositoryName,
    state: b.state,
    reviewerIds: b.reviewers.map((r) => r.id),
  });
  return {
    list: async () =>
      (await store.list()).filter((b) => b.workspaceId === workspaceId && b.provider === "github").map(source),
    enable: async (s, baseline) => {
      await store.update(s.bindingId, s.revision, (b) => {
        if (b.state !== "enrolling") throw new Error(`binding ${b.bindingId} is no longer enrolling`);
        return {
          ...b,
          state: "enabled",
          baseline: { maxPrNumber: baseline.maxPrNumber, completedAt: baseline.completedAt },
        };
      });
    },
    suspend: async (s, reason) => {
      await store.update(s.bindingId, s.revision, (b) => ({ ...b, state: "suspended", reason }));
    },
  };
}
