/**
 * Bearer credentials: the smallest mechanism that gives a client a verified identity.
 *
 * A token is `orca1.<id>.<secret>`. The id is public - it names the credential in the audit
 * log, in `orrery auth list` and in a revocation - and the secret is 256 random bits. The daemon
 * keeps only the SHA-256 of the secret, so the credentials file is not itself a credential: a
 * person who can read it cannot call the daemon with it. A fast hash is enough because the
 * secret is random rather than chosen; there is nothing to brute-force from a dictionary.
 *
 * The file is the source of truth and the daemon re-reads it when it changes, so a credential
 * issued or revoked by another process (the CLI) takes effect without a restart - on the next
 * request, and on an open socket within its revalidation interval (socket.ts). An unreadable
 * or malformed file fails closed: every credential is refused until it is fixed.
 *
 * Lifecycle: `issue` (with an optional expiry), `rotate` (a new secret for the same principal
 * and grants, the old one revoked), `revoke` (kept in the file, marked, so the audit trail
 * can still name it). Expired and revoked credentials are refused exactly like an unknown
 * one; the reason is recorded internally and never sent.
 */
import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import {
  chmodSync,
  closeSync,
  fsyncSync,
  mkdirSync,
  openSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname } from "node:path";
import { z } from "zod";
import { NO_FOLDER_FLUSH } from "@orrery/agents";
import { withFileLock } from "@orrery/store";
import { featureEnabled, featureTurnOn, PEER_COLLABORATION_FLAG } from "@orrery/core";
import {
  PRESETS,
  MEMORY_PERMISSIONS,
  DEVICE_ADMIN_PERMISSIONS,
  DeviceBindingSchema,
  MobilePermissionSchema,
  PEER_PERMISSIONS,
  PEER_PARTICIPATE_PERMISSIONS,
  peerParticipationEnabled,
  COORDINATOR_PERMISSIONS,
  TRIGGER_PERMISSIONS,
  UI_PERMISSIONS,
  UI_PERMISSION_NAMES,
  HOOK_PERMISSIONS,
  FILE_PERMISSIONS,
  REMOTE_FILES_FLAG,
  presetPermissions,
  PermissionSchema,
  ResourceScopeSchema,
  SecretGrantSchema,
  CapabilityGrantSchema,
  DisclosureGrantSchema,
  WORKSPACE_PERMISSIONS,
  isUnrestricted,
  plansRestricted,
  PLAN_PERMISSIONS,
  type Permission,
  type PresetName,
  type Principal,
  type ResourceScope,
  type SecretGrant,
  type CapabilityGrant,
  type DisclosureGrant,
  type DeviceBinding,
  type MobilePermission,
  FeedbackSecretGrantSchema,
  type FeedbackSecretGrant,
} from "./principal.js";
import { linkProof } from "./link-proof.js";

export const TOKEN_PREFIX = "orca1";
const TOKEN_RE = /^orca1\.([A-Za-z0-9_-]{12})\.([A-Za-z0-9_-]{43})$/;
const PRINCIPAL_RE = /^[A-Za-z0-9][A-Za-z0-9._@-]{0,63}$/;

type UiPermissionName = (typeof UI_PERMISSION_NAMES)[number];
const UI_NAMES: ReadonlySet<string> = new Set(UI_PERMISSION_NAMES);

export const CredentialRecordSchema = z.object({
  id: z.string().regex(/^[A-Za-z0-9_-]{12}$/),
  principal: z.string().regex(PRINCIPAL_RE),
  label: z.string().max(200).optional(),
  /** Hex SHA-256 of the secret half of the token. */
  secretSha256: z.string().regex(/^[0-9a-f]{64}$/),
  permissions: z.array(PermissionSchema),
  scope: ResourceScopeSchema,
  /**
   * The plan grants of a scope that names its plans (#366), kept apart from `permissions` on
   * purpose: a reader from before #366 drops both this and `scope.plans`, and so reads the
   * record as holding no plan grant at all rather than every plan. Honoured only beside a
   * `scope.plans` list.
   */
  planPermissions: z.array(z.enum(["plan.read", "plan.write"])).optional(),
  /**
   * Project memory's grants (#1395), kept apart from `permissions` like `planPermissions`: a
   * reader from before them drops this key and reads the record as holding no memory grant,
   * instead of refusing the whole file over a permission it does not know. Honoured only on an
   * unrestricted scope, as every workspace-wide grant is.
   */
  memoryPermissions: z.array(z.enum(["memory.read", "memory.write"])).optional(),
  /**
   * Device administration's grant (#472), kept apart from `permissions` like the two above: a
   * reader from before it drops this key and reads the record as unable to manage devices,
   * instead of refusing the whole file. Honoured only on an unrestricted scope.
   */
  devicePermissions: z.array(z.enum(["devices.manage"])).optional(),
  /**
   * The enrollment a device credential is bound to (#472). A record with it is a device's: it
   * holds no `permissions` (the list is empty), only `mobilePermissions`, and the guard lets it
   * call nothing outside the mobile operations. A reader from before it drops this key and
   * `mobilePermissions`, and so reads a record that grants nothing.
   */
  device: DeviceBindingSchema.optional(),
  /** A device credential's grants (#472). Honoured only beside `device`. */
  mobilePermissions: z.array(MobilePermissionSchema).optional(),
  /**
   * Peer collaboration's grant (#373, `peers.use`), kept apart from `permissions` like
   * `memoryPermissions`, so a release from before it reads the record as holding none instead of
   * refusing the file. Honoured on any scope: it covers the principal's own runs.
   */
  peerPermissions: z.array(z.enum(["peers.use"])).optional(),
  /**
   * Principal participation's grant (#1890, `peers.participate`), kept apart from `permissions`
   * and from `peerPermissions` (whose older readers know only `peers.use`), so a release from before
   * it reads the record as holding none instead of refusing the file. Counts only while both
   * `peer-collaboration` and `coordinator` are on. Honoured on any scope: every call is still
   * checked against the run it names.
   */
  participatePermissions: z.array(z.enum(["peers.participate"])).optional(),
  /**
   * The coordinator's grant (#1880), kept apart from `permissions` like `memoryPermissions`, for the
   * same reason: a release from before it reads the record as holding no coordinator grant rather
   * than refusing the file. Honoured only on an unrestricted scope.
   */
  coordinatorPermissions: z.array(z.enum(["coordinator.use"])).optional(),
  /**
   * Feedback triggers' grants (#1852), kept apart like `memoryPermissions` and for the same reason:
   * a reader from before them drops this key and grants neither. Honoured only on an unrestricted
   * scope.
   */
  triggerPermissions: z.array(z.enum(["triggers.read", "triggers.manage"])).optional(),
  /**
   * Agent-designed UI's grants (#1965), kept apart from `permissions` for the same reason: a
   * reader from before them reads the record as holding none. Honoured on any scope, because
   * they cover only the principal's own views (`UI_PERMISSIONS`).
   *
   * A name this build does not know grants nothing and does not refuse the file. The grants
   * are incubating and have been renamed once (a build before #1967's review wrote `ui.write`
   * for what is now `ui.propose`, `ui.manage` and `ui.data.read`). Dropping it fails closed: a
   * record that held the old write grant holds no way to change a view until it is issued again.
   */
  uiPermissions: z
    .array(z.string())
    .transform((names) => names.filter((name): name is UiPermissionName => UI_NAMES.has(name)))
    .optional(),
  /**
   * The hooks grant (#1934, experimental flag `hooks`), kept apart from `permissions` like
   * `memoryPermissions` so a release from before it still reads the file and sees no grant.
   * Honoured only on an unrestricted scope.
   */
  hookPermissions: z.array(z.enum(["hooks.trust"])).optional(),
  /**
   * The workspace file grant (#2539, `files.read`), kept apart from `permissions` like
   * `peerPermissions`, so a release from before it reads the record as holding none instead of
   * refusing the file. Counts only while `remote-files` is on. Honoured on any scope: every call
   * is still checked against the run it names.
   */
  filePermissions: z.array(z.enum(["files.read"])).optional(),
  /** The secret references this credential's principal may use (#336). Absent: none. */
  secrets: SecretGrantSchema.optional(),
  /** The catalog capabilities this credential's principal's runs may be given (#337). Absent: none. */
  capabilities: CapabilityGrantSchema.optional(),
  /** What this credential's principal's runs may disclose to a plain-rule review judge (#701). Absent: nothing. */
  disclosures: DisclosureGrantSchema.optional(),
  /**
   * The feedback-trigger tokens Orrery may read for this credential's principal (#1852). Absent:
   * none. A reader from before it drops the key and reads the record as granting none.
   */
  feedbackSecrets: FeedbackSecretGrantSchema.optional(),
  createdAt: z.string(),
  expiresAt: z.string().optional(),
  revokedAt: z.string().optional(),
  /** Issued by the daemon for local clients at startup, and revoked at the next startup. */
  bootstrap: z.literal(true).optional(),
  /**
   * The bootstrap credential that took this one's place when the daemon started again (#2675). Written
   * with `revokedAt`, by `bootstrap` alone and only on a record nobody had revoked: a credential a
   * person revoked or rotated names none, and one revoked by name later stops naming it. It gives this record no authority back; what was granted
   * under it may carry on as its successor (`carriedOn`). A reader from before it drops the key, and
   * nothing carries on.
   */
  succeededBy: z
    .string()
    .regex(/^[A-Za-z0-9_-]{12}$/)
    .optional(),
});
export type CredentialRecord = z.infer<typeof CredentialRecordSchema>;
/** A record as it may be shown: everything but the hash. */
export type CredentialInfo = Omit<CredentialRecord, "secretSha256">;

const CredentialFileSchema = z.object({ version: z.literal(1), credentials: z.array(CredentialRecordSchema) });

/**
 * Why a credential was refused - for the audit log only. Every one of these is the same
 * `AUTH_INVALID` on the wire.
 */
export type CredentialFailure = "malformed" | "unknown" | "mismatch" | "expired" | "revoked" | "unavailable";

export type CredentialCheck =
  { ok: true; principal: Principal } | { ok: false; reason: CredentialFailure; credentialId?: string | undefined };

export interface IssueOptions {
  principal: string;
  label?: string | undefined;
  /** A preset, expanded into the record; or give `permissions` and `scope` explicitly. */
  preset?: PresetName | undefined;
  permissions?: readonly Permission[] | undefined;
  scope?: ResourceScope | undefined;
  /** The secret references it may use (#336); a preset's grant when not given. */
  secrets?: SecretGrant | undefined;
  /** The catalog capabilities its runs may be given (#337); a preset's grant when not given. */
  capabilities?: CapabilityGrant | undefined;
  /** What its runs may disclose to a plain-rule review judge (#701). Never from a preset. */
  disclosures?: DisclosureGrant | undefined;
  /** The feedback-trigger tokens it may have read (#1852). Never from a preset. */
  feedbackSecrets?: FeedbackSecretGrant | undefined;
  /** An absolute expiry; or `ttlMs` from now. Neither means it lasts until revoked. */
  expiresAt?: Date | undefined;
  ttlMs?: number | undefined;
  bootstrap?: boolean | undefined;
  /**
   * A device credential (#472): bound to this enrollment, holding `mobilePermissions` and no
   * `permissions`, secrets, capabilities or disclosures. It must expire.
   */
  device?: DeviceBinding | undefined;
  mobilePermissions?: readonly MobilePermission[] | undefined;
}

/** The credentials as an issuing transaction holds them, after its reload (`CredentialStore.issue`). */
export interface HeldCredentials {
  /** As `CredentialStore.current`, over the transaction's records. */
  current(credentialId: string): CredentialCheck;
}

/** Decides an issue inside its transaction: the options to issue with, or a throw to refuse. */
export type IssueGuard = (held: HeldCredentials, opts: IssueOptions) => IssueOptions;

export interface CredentialStoreOptions {
  /** The credentials file. Absent keeps credentials in memory - for tests and embedders. */
  file?: string | undefined;
  now?: (() => Date) | undefined;
}

export class CredentialError extends Error {
  override readonly name = "CredentialError";
}

function sha256(secret: string): Buffer {
  return createHash("sha256").update(secret, "utf8").digest();
}

/**
 * Twelve base64url characters, never starting with `-`: an id is typed as a command-line
 * argument (`orrery auth revoke <id>`), where a leading dash reads as an option.
 */
export function newCredentialId(): string {
  for (;;) {
    const id = randomBytes(9).toString("base64url");
    if (!id.startsWith("-")) return id;
  }
}

/** Split a token into its parts without judging it; `undefined` when it is not a token at all. */
export function parseToken(token: string): { id: string; secret: string } | undefined {
  const m = TOKEN_RE.exec(token);
  return m ? { id: m[1]!, secret: m[2]! } : undefined;
}

/**
 * Every permission a record grants: its `permissions`, its plan grants beside a plan list, and
 * its memory and device administration grants on an unrestricted scope. A device's record
 * grants none, whatever it lists.
 *
 * A stored peer grant (`peerPermissions`, #373) counts only while `peer-collaboration` is on: with
 * the flag off it is dormant, never live, whatever the record holds. The workspace file grant
 * (`filePermissions`, #2539) likewise, with `remote-files`.
 */
export function grantedPermissions(
  record: Pick<
    CredentialRecord,
    | "permissions"
    | "planPermissions"
    | "memoryPermissions"
    | "devicePermissions"
    | "coordinatorPermissions"
    | "triggerPermissions"
    | "uiPermissions"
    | "hookPermissions"
    | "peerPermissions"
    | "participatePermissions"
    | "filePermissions"
    | "scope"
    | "device"
  >,
): Permission[] {
  if (record.device) return [];
  return [
    ...record.permissions.filter(
      (p) =>
        !MEMORY_PERMISSIONS.includes(p) &&
        !DEVICE_ADMIN_PERMISSIONS.includes(p) &&
        !COORDINATOR_PERMISSIONS.includes(p) &&
        !TRIGGER_PERMISSIONS.includes(p) &&
        !UI_PERMISSIONS.includes(p) &&
        !HOOK_PERMISSIONS.includes(p) &&
        !PEER_PERMISSIONS.includes(p) &&
        !PEER_PARTICIPATE_PERMISSIONS.includes(p) &&
        !FILE_PERMISSIONS.includes(p),
    ),
    ...(plansRestricted(record.scope) ? (record.planPermissions ?? []) : []),
    ...(isUnrestricted(record.scope) ? (record.memoryPermissions ?? []) : []),
    ...(isUnrestricted(record.scope) ? (record.devicePermissions ?? []) : []),
    ...(isUnrestricted(record.scope) ? (record.coordinatorPermissions ?? []) : []),
    ...(isUnrestricted(record.scope) ? (record.triggerPermissions ?? []) : []),
    ...(record.uiPermissions ?? []),
    ...(isUnrestricted(record.scope) ? (record.hookPermissions ?? []) : []),
    ...(featureEnabled(PEER_COLLABORATION_FLAG) ? (record.peerPermissions ?? []) : []),
    ...(peerParticipationEnabled() ? (record.participatePermissions ?? []) : []),
    ...(featureEnabled(REMOTE_FILES_FLAG) ? (record.filePermissions ?? []) : []),
  ];
}

/** A device record's mobile grants; none for any other record. */
export function grantedMobilePermissions(
  record: Pick<CredentialRecord, "device" | "mobilePermissions">,
): MobilePermission[] {
  return record.device ? [...new Set(record.mobilePermissions ?? [])] : [];
}

/**
 * Write JSON to `file` atomically, readable by its owner alone. The text is on the disk before the file gets
 * its name, so a power cut leaves no empty file. The name itself may not be: see `writePrivateFile`.
 */
export function replacePrivateFile(file: string, text: string): void {
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  const tmp = `${file}.${process.pid}.${randomBytes(4).toString("hex")}.tmp`;
  try {
    writeFileSync(tmp, text, { mode: 0o600, flush: true });
    chmodSync(tmp, 0o600);
    renameSync(tmp, file);
  } catch (e) {
    rmSync(tmp, { force: true });
    throw e;
  }
}

/**
 * `replacePrivateFile`, and the new file is still there after a power cut once this returns. Without that the
 * old one can come back, and with it a credential that was revoked.
 */
export function writePrivateFile(file: string, text: string): void {
  replacePrivateFile(file, text);
  if (process.platform === "win32") return;
  try {
    const folder = openSync(dirname(file), "r");
    try {
      fsyncSync(folder);
    } finally {
      closeSync(folder);
    }
  } catch (e) {
    if (!NO_FOLDER_FLUSH.has((e as NodeJS.ErrnoException).code ?? "")) throw e;
  }
}

export class CredentialStore {
  private readonly file: string | undefined;
  private readonly now: () => Date;
  private records: CredentialRecord[] = [];
  /** The file's identity when last read: re-read when it moves. */
  private seen: string | undefined;
  /** Set when the file could not be read or parsed: everything is refused until it can be. */
  private broken = false;
  /** Keys the workspace proof of an id this store does not hold (`linkProof`). Never leaves it. */
  private readonly unheld = randomBytes(32);

  constructor(opts: CredentialStoreOptions = {}) {
    this.file = opts.file;
    this.now = opts.now ?? (() => new Date());
    if (this.file) {
      // A malformed file at startup is a configuration error, not a quiet empty store.
      this.reload(true);
    }
  }

  /**
   * Issue a credential. The token is returned once and is not recoverable afterwards.
   *
   * `guard`, when given, decides inside the write's transaction: under the credentials lock,
   * after the file is reloaded and before anything is persisted. It reads the credentials as
   * that transaction holds them and returns the options to issue with (narrowed, say an earlier
   * expiry), or throws to refuse; refused, nothing is written and its error is the call's. A
   * revocation or narrowing that another writer made while this call waited for the lock is
   * therefore seen.
   */
  async issue(opts: IssueOptions, guard?: IssueGuard): Promise<{ token: string; credential: CredentialInfo }> {
    return this.mutate(() => this.create(guard ? guard({ current: (id) => this.held(id) }, opts) : opts));
  }

  /**
   * `carried` is rotation's: a stored peer or file grant copied verbatim from the credential it
   * replaces, never re-checked against the flag and never newly issued (see `rotate`).
   */
  private create(
    opts: IssueOptions,
    carried: {
      peerPermissions?: readonly "peers.use"[] | undefined;
      participatePermissions?: readonly "peers.participate"[] | undefined;
      filePermissions?: readonly "files.read"[] | undefined;
    } = {},
  ): { token: string; credential: CredentialInfo } {
    if (!PRINCIPAL_RE.test(opts.principal))
      throw new CredentialError("a principal is 1-64 letters, digits and . _ @ -, starting with a letter or digit");
    const preset = opts.preset ? PRESETS[opts.preset] : undefined;
    const permissions = [...new Set(opts.permissions ?? (opts.preset ? presetPermissions(opts.preset) : []))];
    const scope = opts.scope ?? preset?.scope;
    const secrets = opts.secrets ?? (preset && "secrets" in preset ? preset.secrets : undefined);
    const capabilities = opts.capabilities ?? (preset && "capabilities" in preset ? preset.capabilities : undefined);
    // Never from a preset: a disclosure is granted only by naming it.
    const disclosures = opts.disclosures;
    const feedbackSecrets = opts.feedbackSecrets;
    if (!scope) throw new CredentialError("a credential needs a preset or an explicit scope");
    const mobile = [...new Set(opts.mobilePermissions ?? [])].map((p) => MobilePermissionSchema.parse(p));
    const device = opts.device ? DeviceBindingSchema.parse(opts.device) : undefined;
    if (device) {
      // A device credential is only ever what the mobile table lets it be.
      if (opts.preset || permissions.length || secrets !== undefined || capabilities !== undefined || disclosures)
        throw new CredentialError("a device credential holds mobile grants only");
      if (mobile.length === 0) throw new CredentialError("a device credential needs at least one mobile grant");
      if (opts.bootstrap) throw new CredentialError("a device credential is never a bootstrap credential");
      if (opts.expiresAt === undefined && opts.ttlMs === undefined)
        throw new CredentialError("a device credential must expire");
    } else {
      if (mobile.length) throw new CredentialError("mobile grants belong to a device credential");
      if (permissions.length === 0) throw new CredentialError("a credential needs at least one permission");
    }
    const parsedScope = ResourceScopeSchema.parse(scope);
    if (!isUnrestricted(parsedScope)) {
      // A scope that names its plans may hold the plan grants, for those plans only (#366).
      const wide = permissions.filter(
        (p) => WORKSPACE_PERMISSIONS.includes(p) && !(plansRestricted(parsedScope) && PLAN_PERMISSIONS.includes(p)),
      );
      if (wide.length)
        throw new CredentialError(
          `${wide.join(", ")} cover the whole workspace and cannot be granted to a restricted scope`,
        );
    }
    const expiresAt =
      opts.expiresAt ?? (opts.ttlMs === undefined ? undefined : new Date(this.now().getTime() + opts.ttlMs));
    // Stored apart from `permissions` so an older reader fails closed (see `planPermissions`).
    const planGrants = plansRestricted(parsedScope) ? permissions.filter((p) => PLAN_PERMISSIONS.includes(p)) : [];
    // Memory grants likewise, so a release from before them still reads the file (#1395).
    const memoryGrants = permissions.filter((p) => MEMORY_PERMISSIONS.includes(p));
    // And device administration's grant, for the same reason (#472).
    const deviceGrants = permissions.filter((p) => DEVICE_ADMIN_PERMISSIONS.includes(p));
    // And the coordinator's (#1880).
    const coordinatorGrants = permissions.filter((p) => COORDINATOR_PERMISSIONS.includes(p));
    // And the trigger grants (#1852).
    const triggerGrants = permissions.filter((p) => TRIGGER_PERMISSIONS.includes(p));
    // And the view grants (#1965).
    const uiGrants = permissions.filter((p) => UI_PERMISSIONS.includes(p));
    // And the hooks grant (#1934).
    const hookGrants = permissions.filter((p) => HOOK_PERMISSIONS.includes(p));
    // And the peer grant (#373). A new one is refused while its flag is off, whichever way it was
    // asked for (a preset, `--peers`, `--permission peers.use`, an embedder's `issue`), so no
    // credential acquires a dormant grant that a later enable would make live.
    const asked = permissions.filter((p) => PEER_PERMISSIONS.includes(p));
    if (asked.length && !featureEnabled(PEER_COLLABORATION_FLAG))
      throw new CredentialError(
        `${asked.join(", ")} is experimental and off here (it needs ${featureTurnOn(PEER_COLLABORATION_FLAG)}); it cannot be granted`,
      );
    const peerGrants = [...new Set([...asked, ...(carried.peerPermissions ?? [])])];
    // And principal participation's (#1890), on the same terms, under both of its flags.
    const participating = permissions.filter((p) => PEER_PARTICIPATE_PERMISSIONS.includes(p));
    if (participating.length && !peerParticipationEnabled())
      throw new CredentialError(
        `${participating.join(", ")} is experimental and off here (it needs the experimental 'peer-collaboration' and 'coordinator' flags both on); it cannot be granted`,
      );
    const participateGrants = [...new Set([...participating, ...(carried.participatePermissions ?? [])])];
    // And the workspace file grant (#2539), refused while its flag is off like the peer grant.
    const filing = permissions.filter((p) => FILE_PERMISSIONS.includes(p));
    if (filing.length && !featureEnabled(REMOTE_FILES_FLAG))
      throw new CredentialError(
        `${filing.join(", ")} is incubating and off here (it needs ${featureTurnOn(REMOTE_FILES_FLAG)}); it cannot be granted`,
      );
    const fileGrants = [...new Set([...filing, ...(carried.filePermissions ?? [])])];
    const stored = permissions.filter(
      (p) =>
        !planGrants.includes(p) &&
        !memoryGrants.includes(p) &&
        !deviceGrants.includes(p) &&
        !coordinatorGrants.includes(p) &&
        !triggerGrants.includes(p) &&
        !uiGrants.includes(p) &&
        !hookGrants.includes(p) &&
        !peerGrants.includes(p) &&
        !participateGrants.includes(p) &&
        !fileGrants.includes(p),
    );
    const id = newCredentialId();
    const secret = randomBytes(32).toString("base64url");
    const record: CredentialRecord = {
      id,
      principal: opts.principal,
      ...(opts.label ? { label: opts.label } : {}),
      secretSha256: sha256(secret).toString("hex"),
      permissions: stored.map((p) => PermissionSchema.parse(p)),
      scope: parsedScope,
      ...(planGrants.length ? { planPermissions: planGrants as ("plan.read" | "plan.write")[] } : {}),
      ...(memoryGrants.length ? { memoryPermissions: memoryGrants as ("memory.read" | "memory.write")[] } : {}),
      ...(deviceGrants.length ? { devicePermissions: deviceGrants as "devices.manage"[] } : {}),
      ...(device ? { device, mobilePermissions: mobile } : {}),
      ...(peerGrants.length ? { peerPermissions: peerGrants as "peers.use"[] } : {}),
      ...(participateGrants.length ? { participatePermissions: participateGrants as "peers.participate"[] } : {}),
      ...(coordinatorGrants.length ? { coordinatorPermissions: coordinatorGrants as "coordinator.use"[] } : {}),
      ...(triggerGrants.length ? { triggerPermissions: triggerGrants as ("triggers.read" | "triggers.manage")[] } : {}),
      ...(uiGrants.length ? { uiPermissions: uiGrants as UiPermissionName[] } : {}),
      ...(hookGrants.length ? { hookPermissions: hookGrants as "hooks.trust"[] } : {}),
      ...(fileGrants.length ? { filePermissions: fileGrants as "files.read"[] } : {}),
      ...(secrets !== undefined ? { secrets: SecretGrantSchema.parse(secrets) } : {}),
      ...(capabilities !== undefined ? { capabilities: CapabilityGrantSchema.parse(capabilities) } : {}),
      ...(disclosures !== undefined ? { disclosures: DisclosureGrantSchema.parse(disclosures) } : {}),
      ...(feedbackSecrets !== undefined ? { feedbackSecrets: FeedbackSecretGrantSchema.parse(feedbackSecrets) } : {}),
      createdAt: this.now().toISOString(),
      ...(expiresAt ? { expiresAt: expiresAt.toISOString() } : {}),
      ...(opts.bootstrap ? { bootstrap: true as const } : {}),
    };
    this.records = [...this.records, record];
    return { token: `${TOKEN_PREFIX}.${id}.${secret}`, credential: info(record) };
  }

  /**
   * Mark a credential revoked. One that a start of the daemon already replaced is revoked, but what was
   * granted under it carries on as its successor: revoking it by name ends that (#2675), and leaves the
   * successor as it is. False when there was neither a live credential nor a line to end.
   */
  async revoke(id: string): Promise<boolean> {
    return this.mutate(() => this.markRevoked(id) || this.endLine(id));
  }

  /** Nothing granted under `id` carries on from here. False when nothing did. */
  private endLine(id: string): boolean {
    const replaced = this.records.find((r) => r.id === id && r.succeededBy !== undefined);
    if (!replaced) return false;
    const { succeededBy: _ended, ...record } = replaced;
    this.records = this.records.map((r) => (r === replaced ? record : r));
    return true;
  }

  private markRevoked(id: string): boolean {
    const at = this.now().toISOString();
    let changed = false;
    this.records = this.records.map((r) => {
      if (r.id !== id || r.revokedAt) return r;
      changed = true;
      return { ...r, revokedAt: at };
    });
    return changed;
  }

  /**
   * Add or remove a live device credential's `mobile.command` grant (#476), leaving its secret,
   * scope, expiry and every other grant as they are. Only `devices.setPolicy` and `devices.setMode`
   * call it, after the enrollment's policy is written. False when there is no such live device credential.
   */
  async setDeviceCommandGrant(id: string, granted: boolean): Promise<boolean> {
    return this.mutate(() => {
      let changed = false;
      this.records = this.records.map((r) => {
        if (r.id !== id || r.revokedAt || !r.device) return r;
        const others = grantedMobilePermissions(r).filter((p) => p !== "mobile.command");
        const next: MobilePermission[] = granted ? [...others, "mobile.command"] : others;
        if (next.length === 0) return r;
        changed = true;
        return { ...r, mobilePermissions: next };
      });
      return changed;
    });
  }

  /**
   * A new secret for the same principal and grants; the old credential is revoked.
   *
   * A stored peer grant (`peerPermissions`, and `participatePermissions`, #1890) and file grant
   * (`filePermissions`, #2539) is copied verbatim, whatever the flags say now: it was
   * authorized when it was issued, rotation is not a new issuance, and `grantedPermissions` keeps it
   * dormant while the flag is off. A record without one (an older format included) gets none.
   */
  async rotate(id: string, opts: { ttlMs?: number | undefined; expiresAt?: Date | undefined } = {}) {
    return this.mutate(() => {
      const old = this.records.find((r) => r.id === id && !r.revokedAt);
      if (!old) throw new CredentialError(`no live credential ${id}`);
      const issued = this.create(
        {
          principal: old.principal,
          label: old.label,
          permissions: grantedPermissions(old).filter(
            (p) =>
              !PEER_PERMISSIONS.includes(p) &&
              !PEER_PARTICIPATE_PERMISSIONS.includes(p) &&
              !FILE_PERMISSIONS.includes(p),
          ),
          scope: old.scope,
          secrets: old.secrets,
          capabilities: old.capabilities,
          disclosures: old.disclosures,
          feedbackSecrets: old.feedbackSecrets,
          expiresAt: opts.expiresAt,
          ttlMs: opts.ttlMs,
          bootstrap: old.bootstrap,
          ...(old.device ? { device: old.device, mobilePermissions: grantedMobilePermissions(old) } : {}),
        },
        {
          peerPermissions: old.peerPermissions,
          participatePermissions: old.participatePermissions,
          filePermissions: old.filePermissions,
        },
      );
      this.markRevoked(id);
      return issued;
    });
  }

  /** Replace all bootstrap credentials and publish the matching token under the same lock. */
  async bootstrap(opts: IssueOptions, tokenFile: string): Promise<{ credentialId: string }> {
    return this.mutate(
      () => {
        const replaced = new Set(this.records.filter((r) => r.bootstrap && !r.revokedAt).map((r) => r.id));
        for (const id of replaced) this.markRevoked(id);
        const issued = this.create({ ...opts, bootstrap: true });
        this.records = this.records.map((r) =>
          replaced.has(r.id) && r.principal === issued.credential.principal
            ? { ...r, succeededBy: issued.credential.id }
            : r,
        );
        return issued;
      },
      (issued) => writePrivateFile(tokenFile, `${issued.token}\n`),
    ).then((issued) => ({ credentialId: issued.credential.id }));
  }

  /** Lock covers reload, mutation, persistence and bootstrap publication across all writers. */
  private async mutate<T>(change: () => T, publish?: (result: T) => void): Promise<T> {
    const transaction = async () => {
      this.seen = undefined;
      this.reload();
      if (this.broken) throw new CredentialError("the credentials file cannot be read; fix or remove it first");
      const previous = this.records;
      try {
        const result = change();
        this.persist();
        publish?.(result);
        return result;
      } catch (error) {
        // Do not let a failed write become an in-memory authority change.
        this.records = previous;
        this.seen = undefined;
        this.reload();
        throw error;
      }
    };
    if (!this.file) return transaction();
    mkdirSync(dirname(this.file), { recursive: true, mode: 0o700 });
    return withFileLock(`${this.file}.lock`, transaction);
  }

  list(): CredentialInfo[] {
    this.reload();
    return this.records.map(info);
  }

  /** Verify a presented token. Constant-time on the secret; the reason is for audit only. */
  authenticate(token: string): CredentialCheck {
    const parts = parseToken(token);
    if (!parts) return { ok: false, reason: "malformed" };
    this.reload();
    if (this.broken) return { ok: false, reason: "unavailable", credentialId: parts.id };
    const record = this.records.find((r) => r.id === parts.id);
    // Hash the presented secret either way, so an unknown id costs what a known one does.
    const presented = sha256(parts.secret);
    const expected = record ? Buffer.from(record.secretSha256, "hex") : sha256("");
    const match = timingSafeEqual(presented, expected);
    if (!record) return { ok: false, reason: "unknown", credentialId: parts.id };
    if (!match) return { ok: false, reason: "mismatch", credentialId: parts.id };
    return this.check(record);
  }

  /**
   * The workspace proof for one of this store's credentials (#2011, link-proof.ts): an HMAC over
   * the id, the asker's nonce and `workspaceId`, keyed with the record's secret hash, which the
   * credential's holder can compute and compare. The hash itself is never returned. A revoked
   * or expired record still proves: holding it is what is proven, not that it is usable. An id
   * this store does not hold, or a file it cannot read, is answered under a key of its own, so
   * the answer does not say whether a credential exists.
   */
  linkProof(credentialId: string, nonce: string, workspaceId: string): string {
    this.reload();
    const record = this.broken ? undefined : this.records.find((r) => r.id === credentialId);
    const key = record ? Buffer.from(record.secretSha256, "hex") : this.unheld;
    return linkProof(key, { credentialId, nonce, workspaceId });
  }

  /**
   * Re-check a credential that was verified earlier - an open socket asks this before every
   * message and notification, so a revocation or expiry ends the connection's authority.
   */
  current(credentialId: string): CredentialCheck {
    this.reload();
    if (this.broken) return { ok: false, reason: "unavailable", credentialId };
    const record = this.records.find((r) => r.id === credentialId);
    if (!record) return { ok: false, reason: "unknown", credentialId };
    return this.check(record);
  }

  /**
   * The credential that stands for `credentialId` now (#2675): itself, or the last of the bootstrap
   * credentials that took its place, one at each start of the daemon, for the same principal. A
   * credential a person revoked ends the line, so the answer is then a revoked one. Only an id: what it
   * may do is `current`'s to say, and an old token is refused as before.
   */
  carriedOn(credentialId: string): string {
    this.reload();
    const byId = new Map(this.records.map((r) => [r.id, r]));
    let record = byId.get(credentialId);
    for (let steps = this.records.length; record?.succeededBy !== undefined && steps > 0; steps--) {
      const next = byId.get(record.succeededBy);
      if (!record.bootstrap || !next?.bootstrap || next.principal !== record.principal) break;
      record = next;
    }
    return record?.id ?? credentialId;
  }

  /** `current` over the records as last read, without reading the file again: for a transaction's guard. */
  private held(credentialId: string): CredentialCheck {
    if (this.broken) return { ok: false, reason: "unavailable", credentialId };
    const record = this.records.find((r) => r.id === credentialId);
    if (!record) return { ok: false, reason: "unknown", credentialId };
    return this.check(record);
  }

  private check(record: CredentialRecord): CredentialCheck {
    if (record.revokedAt) return { ok: false, reason: "revoked", credentialId: record.id };
    if (record.expiresAt && Date.parse(record.expiresAt) <= this.now().getTime())
      return { ok: false, reason: "expired", credentialId: record.id };
    return {
      ok: true,
      principal: {
        id: record.principal,
        kind: "credential",
        credentialId: record.id,
        permissions: new Set(grantedPermissions(record)),
        scope: record.scope,
        ...(record.secrets !== undefined ? { secrets: record.secrets } : {}),
        ...(record.capabilities !== undefined ? { capabilities: record.capabilities } : {}),
        ...(record.disclosures !== undefined ? { disclosures: record.disclosures } : {}),
        ...(record.feedbackSecrets !== undefined ? { feedbackSecrets: record.feedbackSecrets } : {}),
        ...(record.expiresAt !== undefined ? { expiresAt: record.expiresAt } : {}),
        ...(record.device
          ? { device: record.device, mobilePermissions: new Set(grantedMobilePermissions(record)) }
          : {}),
      },
    };
  }

  /**
   * Every principal record `principalId` holds right now: its credentials that are neither
   * revoked nor expired, re-read from the file. Empty when the file cannot be read. A device's
   * credential is left out: it acts as its human principal on the mobile surface only, and
   * never lends that principal a scope or a grant anywhere else.
   */
  currentForPrincipal(principalId: string): Principal[] {
    this.reload();
    if (this.broken) return [];
    return this.records
      .filter((r) => r.principal === principalId && !r.device)
      .map((r) => this.check(r))
      .flatMap((c) => (c.ok ? [c.principal] : []));
  }

  private reload(strict = false): void {
    if (!this.file) return;
    let stamp: string;
    try {
      const st = statSync(this.file);
      stamp = `${st.ino}:${st.size}:${st.mtimeMs}`;
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code === "ENOENT") {
        // No file is an empty store, not a broken one: nothing has been issued yet.
        this.records = [];
        this.seen = "absent";
        this.broken = false;
        return;
      }
      this.broken = true;
      if (strict) throw new CredentialError(`cannot read the credentials file: ${(e as Error).message}`);
      return;
    }
    if (stamp === this.seen && !this.broken) return;
    try {
      const parsed = CredentialFileSchema.parse(JSON.parse(readFileSync(this.file, "utf8")));
      this.records = parsed.credentials;
      this.seen = stamp;
      this.broken = false;
    } catch (e) {
      this.broken = true;
      this.seen = undefined;
      // The message names the file and the problem; it can never contain a secret, which the
      // file does not hold.
      if (strict)
        throw new CredentialError(
          `the credentials file ${this.file} is not valid: ${(e as Error).message}. Put a good copy of it back. ` +
            "Without one, delete it: the daemon then makes a new token of its own, and every other login and every paired device has to be set up again",
        );
    }
  }

  private persist(): void {
    if (!this.file) return;
    writePrivateFile(this.file, `${JSON.stringify({ version: 1, credentials: this.records }, null, 2)}\n`);
    const st = statSync(this.file);
    this.seen = `${st.ino}:${st.size}:${st.mtimeMs}`;
  }
}

function info(record: CredentialRecord): CredentialInfo {
  const { secretSha256: _hidden, ...rest } = record;
  return rest;
}
