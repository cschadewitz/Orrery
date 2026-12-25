/**
 * The app relay's credential (#1903, part 2; protocol 2.90, incubating flag `coordinator`), on the
 * app's bundled daemon: `coordinator.relay.credential`, with which the desktop app obtains, with its
 * own credential, the `coordinator` preset credential its relay carries for a remote coordinator, and
 * revokes it when the relay ends. coordinator-relay.ts in the protocol has the wire.
 *
 * A remote coordinator's daemon accepts a relay only when every session through it finds exactly the
 * `coordinator` preset's reads for `coordinator-<its own workspace id>` (`coordinatorHandshake`), so
 * this issues exactly that and nothing else:
 *
 * - The principal is `coordinator-<coordinator>` and the preset is `coordinator`: no other principal,
 *   preset, permission, scope, secret or capability can be asked for. A coordinator that names this
 *   daemon's own workspace is refused: a daemon is never its own linked daemon.
 * - The issuer may confer authority and holds everything it hands out: `permissions.grant`,
 *   `config.write` and `coordinator.use` (the guard checks those first), an unrestricted scope, and
 *   every read the preset grants. Checked from the credential as the file holds it before
 *   anything happens, and again inside the issuing transaction, so an issuer revoked or narrowed while
 *   the issue waited for the lock issues nothing.
 * - Short-lived: it ends within `COORDINATOR_RELAY_CREDENTIAL_TTL_MS`, and never after the issuer's
 *   own credential. Its label names it as a relay credential and names the issuer.
 * - `{ revoke }` revokes only a credential this method issued for the same issuer (by its label and
 *   principal), so it cannot be used to revoke anything else; anything else answers `revoked: false`.
 *
 * The token is answered once, to the issuer, and kept nowhere here; the app holds it in its main
 * process only. Never on a `--read-only` daemon.
 */
import {
  COORDINATOR_RELAY_CREDENTIAL_LABEL,
  COORDINATOR_RELAY_CREDENTIAL_TTL_MS,
  type CoordinatorRelayCredentialParams,
  type CoordinatorRelayCredentialResult,
} from "@orrery/protocol";
import { OrreryError } from "@orrery/core";
import type { CredentialStore, HeldCredentials } from "../auth/credentials.js";
import { authForbidden, authInvalid, authRequired } from "../auth/errors.js";
import { holds, isUnrestricted, PRESETS, type Permission } from "../auth/principal.js";

/** What the method needs: the credentials file, this daemon's workspace and a clock. */
export interface RelayCredentialSource {
  credentials: CredentialStore;
  /** This daemon's workspace id, which no relay credential may name. */
  workspaceId: string;
  now?: () => number;
}

/** The issuer of a call, as the guard bound it. Only a credential may issue. */
export interface RelayCredentialIssuer {
  principalId: string;
  credentialId: string | undefined;
}

/** The grants an issuer must hold beyond the preset's own. */
const ISSUER_PERMISSIONS: readonly Permission[] = ["permissions.grant", "config.write", "coordinator.use"];

/**
 * What a relay credential grants: exactly the `coordinator` preset's reads, as enrollment asks of a
 * dialled daemon (`issueArgs`, purposes.ts). Named, not left to the preset, which with peer
 * collaboration on also grants `peers.participate`: that reaches no peer method from another daemon,
 * and the remote refuses a credential that holds anything beyond the reads (#1902).
 */
const RELAY_PERMISSIONS: readonly Permission[] = PRESETS.coordinator.permissions;

/** The label of a relay credential `issuer` issued: the only kind it may revoke. */
export function relayCredentialLabel(issuer: string): string {
  return `${COORDINATOR_RELAY_CREDENTIAL_LABEL} for ${issuer}`.slice(0, 200);
}

/**
 * Whether `issuer` may issue a relay credential now, from `held` (the file as read, or as the issuing
 * transaction holds it): its credential still good and still its own, an unrestricted scope, and every
 * grant above. Answers the issuer's own end, if it has one. Throws `AUTH_INVALID` or `AUTH_FORBIDDEN`.
 */
export function relayCredentialIssuer(held: HeldCredentials, issuer: RelayCredentialIssuer): { end?: number } {
  if (!issuer.credentialId) throw authRequired();
  const current = held.current(issuer.credentialId);
  if (!current.ok) throw authInvalid();
  const principal = current.principal;
  if (principal.id !== issuer.principalId) throw authForbidden();
  const needed = [...ISSUER_PERMISSIONS, ...RELAY_PERMISSIONS];
  if (!isUnrestricted(principal.scope) || needed.some((permission) => !holds(principal, permission)))
    throw authForbidden();
  return principal.expiresAt !== undefined ? { end: Date.parse(principal.expiresAt) } : {};
}

/** `coordinator.relay.credential`: issue one relay credential, or revoke one this issuer was issued. */
export async function relayCredential(
  source: RelayCredentialSource,
  params: CoordinatorRelayCredentialParams,
  issuer: RelayCredentialIssuer,
): Promise<CoordinatorRelayCredentialResult> {
  relayCredentialIssuer(source.credentials, issuer);
  const label = relayCredentialLabel(issuer.principalId);
  if ("revoke" in params) {
    const record = source.credentials
      .list()
      .find((c) => c.id === params.revoke && c.label === label && c.principal.startsWith("coordinator-"));
    return { revoked: record ? await source.credentials.revoke(record.id) : false };
  }
  const coordinator = params.coordinator.toLowerCase();
  if (coordinator === source.workspaceId.toLowerCase())
    throw new OrreryError("COORDINATOR_INVALID", "a relay credential names another daemon's workspace, not this one");
  const now = (source.now ?? Date.now)();
  const end = now + COORDINATOR_RELAY_CREDENTIAL_TTL_MS;
  const { token, credential } = await source.credentials.issue(
    {
      principal: `coordinator-${coordinator}`,
      preset: "coordinator",
      permissions: [...RELAY_PERMISSIONS],
      label,
      expiresAt: new Date(end),
    },
    // Again inside the transaction: the issuer as the reloaded file holds it, its end the latest.
    (held, opts) => {
      const { end: issuerEnd } = relayCredentialIssuer(held, issuer);
      return issuerEnd !== undefined && issuerEnd < end ? { ...opts, expiresAt: new Date(issuerEnd) } : opts;
    },
  );
  return {
    issued: {
      token,
      credentialId: credential.id,
      principalId: credential.principal,
      expiresAt: credential.expiresAt ?? new Date(end).toISOString(),
    },
  };
}
