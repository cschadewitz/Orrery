/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the secret references in a hook's
 * definition. A hook runs on the daemon's host, so every `{ secret: <id> }` it names (in `env`, in
 * an `http` handler's `headers` or as its `signingKey`) must be defined in `secrets:` and bound to
 * a local host, where the daemon reads it. A secret pinned to a destination is only for Orrery's
 * own connection to that destination and is refused here. Issues name secret ids, never values.
 */
import { hostRealms, isSecretRef, secretDefinition, type SecretsConfig } from "../model/secrets.js";
import type { HookDefinition } from "./definition.js";

export interface HookSecretIssue {
  /** Path segments below the hook definition. */
  readonly path: readonly (string | number)[];
  readonly message: string;
}

/** Each secret reference in `hook`, with its path below the definition. */
export function hookSecretRefs(hook: HookDefinition): { path: (string | number)[]; secret: string }[] {
  const refs: { path: (string | number)[]; secret: string }[] = [];
  for (const [name, value] of Object.entries(hook.env ?? {}))
    if (isSecretRef(value)) refs.push({ path: ["env", name], secret: value.secret });
  if (hook.http?.signingKey) refs.push({ path: ["http", "signingKey"], secret: hook.http.signingKey.secret });
  for (const [name, value] of Object.entries(hook.http?.headers ?? {}))
    if (isSecretRef(value)) refs.push({ path: ["http", "headers", name], secret: value.secret });
  return refs;
}

/** Why each secret reference in `hook` cannot be read on the daemon's host, if it cannot. */
export function hookSecretIssues(
  hook: HookDefinition,
  config: { secrets?: SecretsConfig | undefined; hosts: readonly { id: string; type?: string }[] },
): HookSecretIssue[] {
  const realm = hostRealms(config.hosts);
  return hookSecretRefs(hook).flatMap(({ path, secret }) => {
    const def = secretDefinition(config.secrets, secret);
    const message = !def
      ? `no secret '${secret}' is defined in secrets`
      : def.destination !== undefined
        ? `secret '${secret}' is pinned to a destination, which only Orrery's own connection to it may use`
        : realm(def.host) !== "local"
          ? `secret '${secret}' is bound to host '${def.host}', but hooks run on the daemon's own host`
          : undefined;
    return message ? [{ path, message }] : [];
  });
}
