/**
 * A feedback trigger's tokens (#1852, incubating flag `feedback-triggers`): the read token
 * (`feedback-source`) and the publish token (`feedback-publisher`), modelled on the review
 * judge's pinned key (#701, `secret-credentials.ts` in `@orrery/agents`).
 *
 *   secrets:
 *     gh-read:    { host: local, provider: env, name: GH_READ_TOKEN,
 *                   destination: "https://api.github.com", purpose: feedback-source }
 *
 * - Only a secret **pinned** to a destination **for that purpose** is ever read for it. A pinned
 *   secret is never delivered to an agent or MCP server (core `validateSecretReferences`), its
 *   variable is withheld from every agent (`pinnedEnvNames`), and a judge refuses any purpose but
 *   its own. A value read from the same source as a secret with another pin is refused.
 * - Only `provider: env` on a local host: the daemon's own machine reads it.
 * - The use is decided for a **principal** (the trigger's own, issued at enrollment), not a run:
 *   one of that principal's current credentials must hold a `feedbackSecrets` entry naming exactly
 *   this secret, provider, host and its endpoint binding, purpose, destination and source. There is
 *   no wildcard; `secrets: "*"` does not cover it. A revoked or expired credential stops the next
 *   read.
 * - Nothing is cached. Every read checks the catalog and the grant, reads the value, then checks
 *   both again synchronously before handing it over, so a re-pin, a re-bind or a revocation while
 *   the read was awaited refuses it.
 * - Refusals are fixed codes, never a value or a provider's words. Each decision is audited as a
 *   `secret.use` by ids only.
 *
 * What this is not: it keeps the value away from agents and from Orrery's records. It does not
 * stop a process with the daemon's own privileges from reading the daemon's environment.
 */
import {
  featureEnabled,
  secretPurpose,
  secretSource,
  sharesPinnedSource,
  type HostSpec,
  type SecretDefinition,
  type SecretSource,
  type SecretsConfig,
} from "@orrery/core";
import { readLocalSecret, secretHostBinding, secretSourceBinding } from "@orrery/agents";
import type { AuditSink } from "./audit.js";
import { feedbackGrantCovers, type FeedbackSecretGrantEntry, type Principal } from "./principal.js";

export type FeedbackSecretPurpose = FeedbackSecretGrantEntry["purpose"];

/** Fixed reasons a read is refused. */
export type FeedbackSecretRefusal =
  | "disabled"
  | "undefined"
  | "not-pinned"
  | "wrong-purpose"
  | "wrong-destination"
  | "file-unsupported"
  | "aliased-source"
  | "unsupported-host"
  | "unauthorized"
  | "missing"
  | "reconfigured";

export class FeedbackSecretRefused extends Error {
  constructor(readonly code: FeedbackSecretRefusal) {
    super(`feedback trigger token refused: ${code}`);
    this.name = "FeedbackSecretRefused";
  }
}

export interface FeedbackSecretRequest {
  /** The principal the read is for: the trigger's own. */
  principalId: string;
  secret: string;
  purpose: FeedbackSecretPurpose;
  /** Where the caller will send it. Must be exactly the secret's pin. */
  destination: string;
}

export interface FeedbackSecretsOptions {
  /** The secrets catalog as configured now. */
  secrets: () => SecretsConfig | undefined;
  /** The configured host `id` now, if any. */
  host: (id: string) => HostSpec | undefined;
  /** That principal's current authorities: unrevoked, unexpired, read now. */
  principals: (principalId: string) => readonly Principal[];
  /** Reads one value. Defaults to the local host's reader; tests inject a fake. */
  read?: (id: string, source: SecretSource, hostId: string) => Promise<string>;
  audit?: AuditSink | undefined;
  /** Defaults to the `feedback-triggers` flag. */
  enabled?: () => boolean;
}

/**
 * The grant entry that covers reading secret `id` for its pinned purpose, as configured now: what
 * enrollment writes on the trigger principal's credential. Refuses like a read would.
 */
export function feedbackSecretGrantEntry(
  secrets: SecretsConfig | undefined,
  host: (id: string) => HostSpec | undefined,
  id: string,
): FeedbackSecretGrantEntry {
  const def = pinned(secrets ?? {}, host, id);
  return entryOf(id, def.def, def.spec);
}

type Pinned = { def: SecretDefinition & { provider: "env"; destination: string }; spec: HostSpec };

/** Every check on the catalog as configured now, for secret `id`. Synchronous. */
function pinned(secrets: SecretsConfig, host: (id: string) => HostSpec | undefined, id: string): Pinned {
  const def = Object.hasOwn(secrets, id) ? secrets[id] : undefined;
  if (def === undefined) throw new FeedbackSecretRefused("undefined");
  if (def.destination === undefined) throw new FeedbackSecretRefused("not-pinned");
  const purpose = secretPurpose(def);
  if (purpose !== "feedback-source" && purpose !== "feedback-publisher")
    throw new FeedbackSecretRefused("wrong-purpose");
  if (def.provider !== "env") throw new FeedbackSecretRefused("file-unsupported");
  if (sharesPinnedSource(secrets, id)) throw new FeedbackSecretRefused("aliased-source");
  const spec = host(def.host);
  if (spec?.type !== "local") throw new FeedbackSecretRefused("unsupported-host");
  return { def: def as Pinned["def"], spec };
}

function entryOf(id: string, def: Pinned["def"], spec: HostSpec): FeedbackSecretGrantEntry {
  return {
    secret: id,
    provider: "env",
    host: def.host,
    binding: secretHostBinding(spec),
    purpose: secretPurpose(def) as FeedbackSecretPurpose,
    destination: def.destination,
    source: secretSourceBinding(secretSource(def)),
  };
}

export interface FeedbackSecrets {
  /** The value, read now, for this one use. Throws `FeedbackSecretRefused`. */
  read(request: FeedbackSecretRequest): Promise<string>;
}

export function feedbackSecrets(opts: FeedbackSecretsOptions): FeedbackSecrets {
  const read = opts.read ?? readLocalSecret;
  const enabled = opts.enabled ?? (() => featureEnabled("feedback-triggers"));

  /** The catalog checks plus this request's purpose and destination; the grant entry it needs. */
  const decide = (request: FeedbackSecretRequest): { entry: FeedbackSecretGrantEntry; source: SecretSource } => {
    if (!enabled()) throw new FeedbackSecretRefused("disabled");
    const { def, spec } = pinned(opts.secrets() ?? {}, opts.host, request.secret);
    if (secretPurpose(def) !== request.purpose) throw new FeedbackSecretRefused("wrong-purpose");
    if (def.destination !== request.destination) throw new FeedbackSecretRefused("wrong-destination");
    return { entry: entryOf(request.secret, def, spec), source: secretSource(def) };
  };
  const granted = (principalId: string, entry: FeedbackSecretGrantEntry) =>
    opts.principals(principalId).some((p) => p.id === principalId && feedbackGrantCovers(p.feedbackSecrets, entry));

  return Object.freeze({
    async read(request: FeedbackSecretRequest): Promise<string> {
      const audit = (outcome: "succeeded" | "denied", reason?: string) =>
        opts.audit?.record({
          at: new Date().toISOString(),
          event: "secret.use",
          transport: "engine",
          actor: { principal: request.principalId.slice(0, 200), kind: "credential" },
          target: { secrets: request.secret.slice(0, 200), purpose: request.purpose },
          outcome,
          ...(outcome === "denied" ? { code: "CONFIG_INVALID", ...(reason ? { reason } : {}) } : {}),
        });
      const refused = (code: FeedbackSecretRefusal): never => {
        audit("denied", code);
        throw new FeedbackSecretRefused(code);
      };
      let before: ReturnType<typeof decide>;
      try {
        before = decide(request);
      } catch (error) {
        if (error instanceof FeedbackSecretRefused) refused(error.code);
        throw error;
      }
      if (!granted(request.principalId, before.entry)) refused("unauthorized");
      let value: string;
      try {
        value = await read(request.secret, before.source, before.entry.host);
      } catch {
        return refused("missing");
      }
      // The hand-off, synchronous: the catalog is the one the value was read for, and the grant
      // still covers it from the principal's credentials as they are now.
      let after: ReturnType<typeof decide>;
      try {
        after = decide(request);
      } catch (error) {
        if (error instanceof FeedbackSecretRefused) refused(error.code);
        throw error;
      }
      if (JSON.stringify(after.entry) !== JSON.stringify(before.entry)) refused("reconfigured");
      if (!granted(request.principalId, after.entry)) refused("unauthorized");
      audit("succeeded");
      return value;
    },
  });
}
