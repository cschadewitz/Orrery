/**
 * Who a daemon principal is to project memory (#1395, incubating flag `project-memory`; ADR 0012).
 *
 * User memory is the daemon owner's only for now. The daemon owner is:
 * - the local bootstrap principal (`LOCAL_OWNER`), which local clients (the CLI, the desktop app)
 *   authenticate as;
 * - the loopback compatibility principal (`LOCAL_PRINCIPAL`), which is the pre-authentication
 *   daemon and so the owner;
 * - any principal with a current credential issued from the owner preset: one with an unrestricted
 *   scope that holds the grants only that preset gives (`OWNER_ONLY`).
 * Every other principal (an operator, a viewer, a bounded client such as an adapter or a bot) is
 * nobody: its runs read shared entries only, and it may only propose shared entries. This is the
 * one place the mapping is made, so per-person memory is a change here and nowhere else.
 */
import { daemonOwnerPeople, type MemoryPeople } from "@orca/engine";
import { LOCAL_OWNER } from "./auth/bootstrap.js";
import type { CredentialStore } from "./auth/credentials.js";
import { holds, LOCAL_PRINCIPAL, type Permission } from "./auth/principal.js";

/** The person every daemon-owner principal maps to: the principal the user-memory home is bound to. */
export const DAEMON_OWNER_PERSON = LOCAL_OWNER;

/** Grants the owner preset gives and no other preset does. */
const OWNER_ONLY: readonly Permission[] = ["config.write", "daemon.maintenance", "permissions.grant"];

export function memoryPeople(credentials?: Pick<CredentialStore, "currentForPrincipal">): MemoryPeople {
  const fixed = daemonOwnerPeople(DAEMON_OWNER_PERSON, [LOCAL_OWNER, LOCAL_PRINCIPAL.id]);
  return {
    personFor(principalId) {
      const person = fixed.personFor(principalId);
      if (person !== undefined || !credentials) return person;
      const owner = credentials
        .currentForPrincipal(principalId)
        .some((principal) => OWNER_ONLY.every((permission) => holds(principal, permission)));
      return owner ? DAEMON_OWNER_PERSON : undefined;
    },
  };
}
