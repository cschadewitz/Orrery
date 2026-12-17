/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md "A definition's fields"): a command hook's
 * `env`, with each `{ secret: <id> }` reference read on the daemon's own host.
 *
 * - A hook runs on the daemon's host, so a reference must name a secret bound to that host
 *   (`HookSecrets.hostId`). One bound elsewhere, or pinned to a destination (#701), is refused:
 *   there is no fallback to a value found anywhere else.
 * - Every use is put to `authorize` in one call before anything is read, so an unauthorized use
 *   reads nothing. `authorize` is where the use is decided and audited as `secret.use`; the
 *   dispatcher (#1937) supplies it. Without one, no secret is delivered at all.
 * - Values are read with `readLocalSecret` at every run; nothing is cached, so a rotated value is
 *   picked up and a removed one stops the hook.
 *
 * A refusal is a `HookSecretUnavailable` with a fixed reason and the secret's id, never a value.
 */
import { isSecretRef, secretSource, type EnvValue, type SecretSource, type SecretsConfig } from "@orrery/core";
import { readLocalSecret } from "../hosts/local-host.js";

/** One use of a secret a command hook is about to make: what the use check decides on. */
export interface HookSecretUse {
  readonly secret: string;
  readonly provider: SecretSource["provider"];
  readonly hostId: string;
  readonly hookId: string;
  readonly deliveryId: string;
}

/** Resolves when every use is allowed now (and is audited as `secret.use`); throws when not. */
export type AuthorizeHookSecretUse = (uses: readonly HookSecretUse[]) => Promise<void>;

export interface HookSecrets {
  /** The `secrets:` catalogue as configured now. */
  readonly catalog: SecretsConfig;
  /** The id of the local host that is the daemon's own machine. */
  readonly hostId: string;
  readonly authorize: AuthorizeHookSecretUse;
  /** Reads one value; `readLocalSecret` unless a test replaces it. */
  readonly read?: typeof readLocalSecret;
}

/** Why a hook's secret could not be delivered. Never a value or a provider's own words. */
export type HookSecretRefusal = "unauthorized" | "undefined" | "wrong-host" | "pinned" | "missing";

export class HookSecretUnavailable extends Error {
  constructor(
    readonly secret: string,
    readonly reason: HookSecretRefusal,
  ) {
    super(`secret '${secret}' is unavailable to the hook: ${reason}`);
    this.name = "HookSecretUnavailable";
  }
}

/** `env` with every reference read, and the values read (for redaction). */
export async function resolveHookSecretEnv(
  env: Readonly<Record<string, EnvValue>> | undefined,
  o: { readonly hookId: string; readonly deliveryId: string; readonly secrets?: HookSecrets | undefined },
): Promise<{ env: Record<string, string>; values: string[] }> {
  const literal: Record<string, string> = {};
  const refs: [name: string, id: string][] = [];
  for (const [name, value] of Object.entries(env ?? {}))
    if (isSecretRef(value)) refs.push([name, value.secret]);
    else literal[name] = value;
  if (!refs.length) return { env: literal, values: [] };

  const secrets = o.secrets;
  if (secrets === undefined) throw new HookSecretUnavailable(refs[0]![1], "unauthorized");
  const ids = [...new Set(refs.map(([, id]) => id))];
  const definitions = ids.map((id) => {
    const def = Object.hasOwn(secrets.catalog, id) ? secrets.catalog[id] : undefined;
    if (def === undefined) throw new HookSecretUnavailable(id, "undefined");
    if (def.host !== secrets.hostId) throw new HookSecretUnavailable(id, "wrong-host");
    if (def.destination !== undefined) throw new HookSecretUnavailable(id, "pinned");
    return [id, def] as const;
  });
  try {
    await secrets.authorize(
      definitions.map(([id, def]) => ({
        secret: id,
        provider: def.provider,
        hostId: secrets.hostId,
        hookId: o.hookId,
        deliveryId: o.deliveryId,
      })),
    );
  } catch {
    throw new HookSecretUnavailable(ids[0]!, "unauthorized");
  }
  const read = secrets.read ?? readLocalSecret;
  const values = new Map<string, string>();
  for (const [id, def] of definitions) {
    try {
      values.set(id, await read(id, secretSource(def), secrets.hostId));
    } catch {
      throw new HookSecretUnavailable(id, "missing");
    }
  }
  const resolved = { ...literal };
  for (const [name, id] of refs) resolved[name] = values.get(id)!;
  return { env: resolved, values: [...values.values()] };
}
