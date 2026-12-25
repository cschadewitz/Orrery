/**
 * Enrollment purposes (#2011): what the credential this daemon holds on a remote is for.
 *
 * A remote is enrolled once per purpose. Each purpose has its own enrollment record, its own
 * credential generation file and its own pending-revoke journal beside the config, so one is
 * renewed or revoked without touching another:
 *
 * | Purpose      | Record                  | Credential generation file           |
 * | ------------ | ----------------------- | ------------------------------------ |
 * | `delegation` | `<id>.json`             | `<id>.<credential id>.token`         |
 * | any other    | `<id>.<purpose>.json`   | `<id>.<purpose>.<credential id>.token` |
 *
 * The journal is always `<record>.pending-revoke`. What the purposes share is what says which
 * machine the remote is: the host-key pins (`<id>.known_hosts`, `.jump`), the configured route,
 * and one enrollment lock per remote (`<id>.json.lock`), because any enrollment may pin a key.
 *
 * `delegation` is the purpose that existed before purposes did (#883), and its files are
 * written exactly as they were: its record carries no purpose key and its schema is unchanged.
 * A release from before purposes therefore reads them, and never opens another purpose's files,
 * so rolling back leaves delegation working.
 *
 * A further purpose is one more name in `ENROLLMENT_PURPOSES` and one more entry in `PURPOSES`
 * here. `coordinator` (#1897) is one: a linked daemon's read-only credential for this workspace's
 * coordinator. Since #1898 (protocol 2.89) it is one of the protocol's `REMOTE_ENROLLMENT_PURPOSES`
 * too: `remotes.enroll` takes it and `remotes.list` shows it under `purposes`, both only with the
 * experimental `coordinator` flag and the incubating `coordinator-remote` flag on (#1908).
 */
import { featureTurnOn, OrreryError } from "@orrery/core";
import {
  daemonRelation,
  discoveredOperations,
  discoveredPermissions,
  formatProtocolVersion,
  REMOTE_ENROLLMENT_PURPOSES,
  type HelloResult,
  type OperatorDiscovery,
} from "@orrery/protocol";
import { OPERATIONS } from "../auth/operations.js";
import { PRESETS, type Permission, type PresetName } from "../auth/principal.js";
import { COORDINATOR_ACTION_PERMISSIONS } from "../coordinator/gateway.js";
import { DASHBOARD_FLAG } from "../dashboard/options.js";
import { DELEGATION_METHODS } from "./daemon-session.js";

/**
 * The purposes: those `remotes.enroll` names on the wire (`@orrery/protocol`, remotes.ts). The
 * coordinator's (#1897) is one of them since #1898 (protocol 2.89), enrolled from the CLI or the app.
 */
export const ENROLLMENT_PURPOSES = REMOTE_ENROLLMENT_PURPOSES;
export type EnrollmentPurpose = (typeof ENROLLMENT_PURPOSES)[number];
/** The purpose of an enrollment that names none: every record written before purposes. */
export const DEFAULT_PURPOSE = "delegation" as const satisfies EnrollmentPurpose;
/** A purpose with a record file of its own, which names it. */
export type NamedPurpose = Exclude<EnrollmentPurpose, typeof DEFAULT_PURPOSE>;

/** What a credential proved over the verified connection: the daemon's `hello` and discovery. */
export interface PurposeProof {
  hello: HelloResult;
  discovery: OperatorDiscovery;
  /** The workflows this configuration's agents delegate to the remote. */
  workflows: readonly string[];
  /** Set for a credential enrollment issued: the principal it was issued to. */
  exact: { principal: string } | undefined;
}

/** What `auth issue --json` on the remote said it issued, beyond the token. */
export interface IssuedCredential {
  permissions?: readonly string[] | undefined;
  scope?: { workflows?: unknown; runs?: unknown; plans?: unknown } | undefined;
  expiresAt?: string | undefined;
  /** The grants a record may carry outside `permissions`, by key, when it holds any. */
  extraGrants: readonly string[];
}

export interface PurposeSpec {
  /**
   * The incubating flag the purpose is behind, when it has one: on this daemon, and on the remote
   * that issues its preset.
   */
  flag?: string;
  /** Other flags the purpose needs on this daemon, checked before `flag`. */
  needs?: readonly string[];
  /** The purpose in a sentence: "delegation", "the dashboard". */
  noun: string;
  /** The preset the remote issues the credential from. */
  preset: PresetName;
  /**
   * Whether enrollment takes a credential a person saved or pasted. A purpose that does not is
   * enrolled only with a credential the remote issues for it, checked as issued.
   */
  takesSaved: boolean;
  /** Whether running delegations bind the enrollment, so a re-enrollment waits for them. */
  bindsDelegations: boolean;
  /** Whether an issued credential is scoped to the delegated workflows, and so needs one. */
  scopedToWorkflows: boolean;
  /** How long an issued credential lasts when no date is asked for. Absent: until revoked. */
  lifetimeMs?: number;
  /** An issued credential this close to its expiry is replaced by the next enrollment. */
  renewWithinMs?: number;
  /** Why what the remote says it issued is not what this purpose may hold, or undefined. */
  issued?: (credential: IssuedCredential) => string | undefined;
  /** Why the proven credential does not fit the purpose, or undefined. */
  authority: (proof: PurposeProof) => string | undefined;
  /** Arguments `auth issue` on the remote gets beyond the preset (the coordinator's `--permission`s). */
  issueArgs?: readonly string[];
  /**
   * Whether a credential on file is sent again only after the remote proves, without it, that it
   * is the enrolled workspace (`POST /link/proof`, which only a daemon with the purpose's flag on
   * answers).
   */
  provesWorkspace?: boolean;
  /** Whether the journal entry of an issue the remote refused outright is dropped. */
  forgetsRefusedIssue?: boolean;
  /** Whether the issuing principal names this machine (`<purpose>-<machine>-<workspace id>`). */
  principalNamesMachine?: boolean;
}

const DAY = 24 * 60 * 60 * 1000;

/** What delegation needs of a credential: start runs there, within the delegated workflows. */
function delegationAuthority({ hello, discovery, workflows, exact }: PurposeProof): string | undefined {
  if (!daemonRelation(hello.protocol))
    return `it speaks protocol ${formatProtocolVersion(hello.protocol)}, which this daemon cannot delegate to`;
  const missing = DELEGATION_METHODS.filter((m) => !hello.methods?.includes(m));
  if (missing.length) return `it does not answer ${missing.join(", ")}`;
  if (!discovery.operations.includes("runs.admit")) return "the credential may not start runs there";
  const scope = discovery.scope;
  if (exact) {
    // An issued credential is exactly what was asked for: this daemon's principal, its own runs,
    // and the delegated workflows, no more and no fewer.
    if (discovery.principalId !== exact.principal) return `the credential answers for ${discovery.principalId}`;
    if (scope.runs !== "owned") return "the credential may see runs it did not start";
    const granted = scope.workflows === "*" ? ["*"] : [...scope.workflows].sort();
    if (JSON.stringify(granted) !== JSON.stringify([...workflows].sort()))
      return `the credential is scoped to ${granted.join(", ") || "no workflow"}, not ${workflows.join(", ")}`;
    return undefined;
  }
  const uncovered = scope.workflows === "*" ? [] : workflows.filter((w) => !scope.workflows.includes(w));
  if (uncovered.length) return `the credential may not start ${uncovered.join(", ")} there`;
  return undefined;
}

/** The permissions a hub's member credential may hold: the `dashboard` preset's, all reads. */
const DASHBOARD_READS: ReadonlySet<string> = new Set(PRESETS.dashboard.permissions);

/**
 * Whether this release knows `method` as something a read-only credential must not reach: a
 * mutation or a decision, or a method behind a permission outside the dashboard preset. A method
 * this release does not know is not judged here; the issued record's own permission list is.
 */
function beyondDashboardReads(method: string): boolean {
  const spec = OPERATIONS[method];
  if (!spec) return false;
  if (spec.audit) return true;
  return [spec.permission, ...(spec.additionalPermissions ?? [])].some((p) => p !== null && !DASHBOARD_READS.has(p));
}

/**
 * A hub's member credential (#2011) is read-only by what the member issued, not by what the hub
 * asks of it: every permission in the record `auth issue` printed is one of the `dashboard`
 * preset's reads, it carries no grant outside `permissions`, and it expires.
 */
function dashboardIssued(credential: IssuedCredential): string | undefined {
  if (!credential.permissions) return "the remote did not say what the credential may do";
  const beyond = credential.permissions.filter((p) => !DASHBOARD_READS.has(p));
  if (beyond.length) return `the credential holds ${beyond.join(", ")}, which a read-only credential must not`;
  if (credential.extraGrants.length)
    return `the credential carries ${credential.extraGrants.join(", ")}, which a read-only credential must not`;
  if (!credential.expiresAt || !Number.isFinite(Date.parse(credential.expiresAt)))
    return "the credential does not expire";
  return undefined;
}

function dashboardAuthority({ hello, discovery, exact }: PurposeProof): string | undefined {
  if (!daemonRelation(hello.protocol))
    return `it speaks protocol ${formatProtocolVersion(hello.protocol)}, which this daemon cannot read`;
  if (!exact) return "it was not issued by this enrollment";
  if (discovery.principalId !== exact.principal) return `the credential answers for ${discovery.principalId}`;
  // What the daemon itself says the credential holds and may call, against what this release knows.
  const beyond = discoveredPermissions(discovery).filter((p) => !DASHBOARD_READS.has(p));
  if (beyond.length) return `the credential holds ${beyond.join(", ")} there`;
  const writes = discoveredOperations(discovery).filter(beyondDashboardReads);
  if (writes.length)
    return `the credential may call ${writes.slice(0, 5).join(", ")}${writes.length > 5 ? " and more" : ""} there`;
  return undefined;
}

/** The methods a credential holding exactly the `coordinator` preset may call: those whose every grant it holds. */
function coordinatorPresetCovers(method: string): boolean {
  const spec = OPERATIONS[method];
  if (!spec) return false;
  const preset: readonly Permission[] = PRESETS.coordinator.permissions;
  return [spec.permission, ...(spec.additionalPermissions ?? [])].every((p) => p === null || preset.includes(p));
}

/**
 * What a coordinator credential proved it may do on the remote (#1897), checked against the
 * `coordinator` preset as this release defines it: this daemon's principal, every workflow and
 * run, the remote's own reading of its permissions exactly the preset's, and no method it may call
 * that the preset does not cover here. A method this release does not know is not covered: an
 * answer this daemon cannot judge is refused, never assumed narrow. So a remote that would read
 * the credential as broader (an older or different release, a preset that differs there) is
 * refused before the credential is saved, and the journal revokes it. Only a credential this
 * enrollment issued is ever one.
 */
function coordinatorAuthority({ hello, discovery, exact }: PurposeProof): string | undefined {
  if (!exact) return "a coordinator credential is only ever one this enrollment issued";
  if (!daemonRelation(hello.protocol))
    return `it speaks protocol ${formatProtocolVersion(hello.protocol)}, which this daemon cannot reach`;
  if (discovery.principalId !== exact.principal) return `the credential answers for ${discovery.principalId}`;
  if (discovery.scope.workflows !== "*" || discovery.scope.runs !== "all")
    return "the credential is not scoped to every workflow and run, as the coordinator preset is";
  const expected = [...PRESETS.coordinator.permissions].sort();
  const read = [...new Set(discoveredPermissions(discovery))].sort();
  // Named first: a write grant is what the remote must never hand the coordinator yet.
  const writes = read.filter((p) => (COORDINATOR_ACTION_PERMISSIONS as readonly string[]).includes(p));
  if (writes.length)
    return `the daemon there reads the credential as granting ${writes.join(", ")}, and a coordinator credential is read-only until the remote can check an approved action itself`;
  if (JSON.stringify(read) !== JSON.stringify(expected))
    return `the daemon there reads the credential as granting ${read.join(", ") || "nothing"}, not the coordinator preset (${expected.join(", ")})`;
  const beyond = discoveredOperations(discovery).filter((m) => !coordinatorPresetCovers(m));
  if (beyond.length)
    return `the credential may call ${[...beyond].sort().join(", ")} there, beyond the coordinator preset`;
  if (!discoveredOperations(discovery).includes("runs.list")) return "the credential may not read runs there";
  return undefined;
}

/**
 * The same check, for a credential already on file (#1898): the linked-daemon reach applies it to
 * every remote it calls, before each authenticated call, as enrollment applied it at issue.
 */
export function checkCoordinatorAuthority(
  hello: HelloResult,
  discovery: OperatorDiscovery,
  principal: string,
): string | undefined {
  return coordinatorAuthority({ hello, discovery, workflows: [], exact: { principal } });
}

export const PURPOSES: Readonly<Record<EnrollmentPurpose, PurposeSpec>> = {
  delegation: {
    noun: "delegation",
    preset: "client",
    takesSaved: true,
    bindsDelegations: true,
    scopedToWorkflows: true,
    authority: delegationAuthority,
  },
  /**
   * The hub's read-only credential on a member (#2011, experimental flag `daemon-dashboard`): the
   * `dashboard` preset, issued by the member during enrollment and never taken from a person, so
   * the hub cannot be handed a broader one. It expires, and enrolling again renews it.
   */
  dashboard: {
    flag: DASHBOARD_FLAG,
    noun: "the dashboard",
    preset: "dashboard",
    takesSaved: false,
    bindsDelegations: false,
    scopedToWorkflows: false,
    lifetimeMs: 90 * DAY,
    renewWithinMs: 30 * DAY,
    issued: dashboardIssued,
    authority: dashboardAuthority,
    provesWorkspace: true,
    forgetsRefusedIssue: true,
    principalNamesMachine: true,
  },
  /**
   * This workspace's coordinator reaching the remote as a linked daemon (#1897; the coordinator's
   * remote use, behind the incubating flag `coordinator-remote` until #1902 passes, #1908): the `coordinator` preset narrowed by `--permission` to exactly its reads,
   * issued by the remote during enrollment and never taken from a person, for the principal
   * `coordinator-<workspace id>`. It expires (#1898): 90 days from issue unless another date is
   * asked for, and enrolling again within a week of that, or with no recorded expiry, issues a new
   * one and revokes the old. `unenrollRemote` takes it back before then.
   */
  coordinator: {
    flag: "coordinator-remote",
    needs: ["coordinator"],
    noun: "the coordinator",
    preset: "coordinator",
    takesSaved: false,
    bindsDelegations: false,
    scopedToWorkflows: false,
    lifetimeMs: 90 * DAY,
    renewWithinMs: 7 * DAY,
    authority: coordinatorAuthority,
    issueArgs: PRESETS.coordinator.permissions.flatMap((p) => ["--permission", p]),
  },
};

export function isEnrollmentPurpose(value: unknown): value is EnrollmentPurpose {
  return typeof value === "string" && (ENROLLMENT_PURPOSES as readonly string[]).includes(value);
}

/** A purpose's record file name for a remote. Delegation's is the one from before purposes. */
export function purposeRecordName(remoteId: string, purpose: EnrollmentPurpose): string {
  return purpose === DEFAULT_PURPOSE ? `${remoteId}.json` : `${remoteId}.${purpose}.json`;
}

/** A credential generation's own file, beside its purpose's record. */
export function purposeTokenFileName(remoteId: string, credentialId: string, purpose: EnrollmentPurpose): string {
  return purpose === DEFAULT_PURPOSE
    ? `${remoteId}.${credentialId}.token`
    : `${remoteId}.${purpose}.${credentialId}.token`;
}

/** The label a purpose's issued credential carries on the remote: unique to the issuing request. */
export function purposeLabelPattern(purpose: EnrollmentPurpose): RegExp {
  return new RegExp(`^orrery-${purpose}-[a-z0-9][a-z0-9-]{0,62}-[0-9a-f]{16}$`);
}

/** What a purpose's token file may be called. Anchored on the purpose, so one never names another's. */
export function purposeTokenFilePattern(purpose: EnrollmentPurpose): RegExp {
  return purpose === DEFAULT_PURPOSE
    ? /^[a-z0-9][a-z0-9-]{0,62}\.[A-Za-z0-9_-]{12}\.token$/
    : new RegExp(`^[a-z0-9][a-z0-9-]{0,62}\\.${purpose}\\.[A-Za-z0-9_-]{12}\\.token$`);
}

/**
 * The principal a remote issues this daemon's credential to, per purpose. Delegation's is
 * `delegate-<workspace id>`, as ever, and the coordinator's `coordinator-<workspace id>` (#1897).
 * The dashboard's names the purpose, this machine and the workspace
 * (`dashboard-<hub name>-<workspace id>`), so the remote's owner can tell in `orrery auth list`
 * which daemon holds it and for what. At most 64 characters, and only what
 * a principal name and a remote command word both allow.
 */
export function issuingPrincipal(
  purpose: EnrollmentPurpose,
  from: { workspaceId: string; machineName: string },
): string {
  if (purpose === DEFAULT_PURPOSE) return `delegate-${from.workspaceId}`;
  if (!PURPOSES[purpose].principalNamesMachine) return `${purpose}-${from.workspaceId}`;
  const room = 64 - purpose.length - from.workspaceId.length - 2;
  const label = trimDashes(from.machineName.split(".")[0]!.replace(/[^A-Za-z0-9-]+/g, "-"));
  const name = trimDashes(label.slice(0, Math.max(room, 0)));
  return name ? `${purpose}-${name}-${from.workspaceId}` : `${purpose}-${from.workspaceId}`;
}

/**
 * `text` without its leading and trailing dashes. By hand, not `/^-+|-+$/`: that regex backtracks
 * polynomially on a long run of dashes, and a machine name is not ours to bound.
 */
function trimDashes(text: string): string {
  let from = 0;
  let to = text.length;
  while (from < to && text.charCodeAt(from) === 45) from += 1;
  while (to > from && text.charCodeAt(to - 1) === 45) to -= 1;
  return text.slice(from, to);
}

/** The first flag a purpose needs that is off here (its `needs`, then its `flag`), or undefined. */
export function purposeFlagOff(purpose: EnrollmentPurpose, enabled: (flag: string) => boolean): string | undefined {
  const spec = PURPOSES[purpose];
  return [...(spec.needs ?? []), ...(spec.flag !== undefined ? [spec.flag] : [])].find((flag) => !enabled(flag));
}

/** Refuse a purpose whose flag is off, naming the flag. Nothing is read or sent before this. */
export function assertPurposeEnabled(purpose: EnrollmentPurpose, enabled: (flag: string) => boolean): void {
  const flag = purposeFlagOff(purpose, enabled);
  if (flag !== undefined)
    throw new OrreryError(
      "CONFIG_INVALID",
      `Enrolling a remote for ${PURPOSES[purpose].noun} needs ${featureTurnOn(flag)}`,
      { purpose, flag },
    );
}
