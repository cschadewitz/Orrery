/**
 * Who a daemon actor is to project memory (#1395, experimental flag `project-memory`; ADR 0012).
 *
 * User memory is the daemon owner's only for now. The decision is made from the exact credential
 * that authenticated the actor, never from the principal's name or its other credentials:
 * - With token authentication, an actor is the daemon owner when the credential it names is
 *   current, belongs to the same principal, and is an owner credential: an unrestricted scope that
 *   holds the grants only the owner preset gives (`OWNER_ONLY`). The local bootstrap credential is
 *   one. A bounded credential is nobody, even when its principal also holds an owner credential.
 * - In the loopback compatibility mode, which is the pre-authentication daemon and so the owner,
 *   the loopback principal is the daemon owner.
 * Every other actor (an operator, a viewer, a bounded client such as an adapter or a bot, an
 * actor with no credential under token authentication) is nobody: its runs read shared entries
 * only, and it may only propose shared entries.
 *
 * The credential must be current when memory is read or written, so a run whose root credential
 * was revoked or rotated reads shared entries only from then on; the local bootstrap credential is
 * rotated at every daemon start, so a run started before a restart does too. Keeping an owner's
 * access across rotation needs a verified authority record, not an inference from another
 * credential. This is the one place the mapping is made, so per-person memory is a change here.
 */
import type { MutationActor } from "@orrery/core";
import type { MemoryPeople } from "@orrery/engine";
import { LOCAL_OWNER } from "./auth/bootstrap.js";
import type { CredentialStore } from "./auth/credentials.js";
import { holds, LOCAL_PRINCIPAL, type Permission } from "./auth/principal.js";

/** The person every daemon-owner actor maps to: the principal the user-memory home is bound to. */
export const DAEMON_OWNER_PERSON = LOCAL_OWNER;

/** Grants the owner preset gives and no other preset does. */
const OWNER_ONLY: readonly Permission[] = ["config.write", "daemon.maintenance", "permissions.grant"];

/** Token authentication: pass the daemon's credential store. Loopback compatibility mode: pass none. */
export function memoryPeople(credentials?: Pick<CredentialStore, "current">): MemoryPeople {
  return {
    personFor(actor: MutationActor) {
      if (!credentials)
        return actor.principalId === LOCAL_PRINCIPAL.id && actor.credentialId === undefined
          ? DAEMON_OWNER_PERSON
          : undefined;
      if (!actor.credentialId) return undefined;
      const current = credentials.current(actor.credentialId);
      if (!current.ok || current.principal.id !== actor.principalId) return undefined;
      return OWNER_ONLY.every((permission) => holds(current.principal, permission)) ? DAEMON_OWNER_PERSON : undefined;
    },
  };
}
