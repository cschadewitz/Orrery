/**
 * Enrolling a remote daemon (#883): the one deliberate step after which this daemon may send
 * that remote a bearer credential unattended.
 *
 * `orrery remote enroll <id>` connects once and trusts nothing it has not verified first. Each
 * hop's host key must be either already pinned beside the config (`auth/remotes/<id>.known_hosts`
 * and `.jump`, placed there by the person) or match a fingerprint the person supplies
 * (`--host-key` / `--jump-host-key`, `SHA256:…` as `ssh-keygen -l` prints it on the remote).
 * A hop that is neither is refused before ssh starts; a presented key that matches no supplied
 * fingerprint is refused before any byte reaches the daemon, so the bearer is never sent to an
 * unverified host. Then the credential is checked: the daemon there must name one workspace,
 * and the principal it answers for is recorded with it in `auth/remotes/<id>.json`.
 *
 * Every later delegation session then:
 *
 * - opens its tunnel with `pinnedOnly` and `expectKeys` set to the recorded keys, so no ssh
 *   carries a byte to a host whose key is not the enrolled one;
 * - sends the bearer only if its credential id is the enrolled one;
 * - refuses before any mutation unless the daemon names the enrolled workspace and principal,
 *   and binds every admission to them with `expectedScope`.
 *
 * Enrollment can also issue the credential itself (#883 part 4): once the hops are verified,
 * it runs the remote's Orrery CLI over the same pinned ssh (`auth issue … --preset client
 * --workflow-scope …`), checks the credential it got back like any other, and saves it (0600)
 * in its own generation file beside the config. The record is the commit point: until it is
 * replaced the previous generation stays in use. Credentials enrollment issued and no longer
 * uses are revoked only on the daemon that issued them, and listed as pending until they are.
 *
 * An enrollment has a **purpose** (#2011, `purposes.ts`): `delegation`, everything above and the
 * default, or another (`dashboard`, a hub's read-only credential on a member). Each purpose has
 * its own record, credential generation file and pending-revoke journal, so one is renewed or
 * revoked without touching another. The host-key pins and the enrollment lock are per remote and
 * shared: every purpose verifies the same hops the same way.
 *
 * The coordinator's purpose (#1897, incubating flag `coordinator`) is one more: a coordinator
 * credential, which this workspace's coordinator uses to reach the remote as a linked daemon. It
 * is always issued over the pinned ssh, with the remote's `coordinator` preset narrowed by name to
 * its reads (every workflow and run; read only: no start, control or answer until the remote can
 * check an approved action itself, #1898/#1899), for the principal `coordinator-<this workspace
 * id>`, and it is proven to be exactly that before it is saved: a credential the remote reads as
 * anything broader (a write grant above all), or that may call a method the preset does not cover,
 * is refused and revoked. It lives in `auth/remotes/<id>.coordinator.json` and its own token files
 * (`<id>.coordinator.<credential id>.token`) with its own pending-revoke journal, so either one
 * can be enrolled, rotated or revoked without touching the other. `unenrollRemote` takes it back:
 * the record goes first (nothing here uses the credential after that), then the remote that issued
 * it revokes it, proven as above, or it stays in the journal until it can. Neither name can be read
 * as the other: a remote id has no dot, and a delegation record or token file never has the
 * purpose in its name.
 */
import { createHash, randomUUID } from "node:crypto";
import {
  closeSync,
  copyFileSync,
  existsSync,
  fsyncSync,
  linkSync,
  mkdirSync,
  openSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { hostname } from "node:os";
import { dirname, join, resolve } from "node:path";
import { z } from "zod";
import { featureEnabled, featureTurnOn, OrreryError, type RemoteDaemonSpec } from "@orrery/core";
import { HelloResultSchema, helloOffer, OperatorDiscoverySchema } from "@orrery/protocol";
import {
  LEGACY_SERVER_COMMAND,
  listedJson,
  markPinEnrolled,
  pinState,
  SshTunnel,
  TunnelRefusal,
  type ConnectionProfile,
  withLegacyServerCommand,
} from "@orrery/protocol/remote-access";
import { tailnetHostResolver, tailnetLoginOrigins } from "@orrery/protocol/tailnet";
import {
  DEFAULT_PURPOSE,
  PURPOSES,
  purposeFlagOff,
  purposeLabelPattern,
  purposeRecordName,
  purposeTokenFileName,
  purposeTokenFilePattern,
  isEnrollmentPurpose,
  type EnrollmentPurpose,
  type IssuedCredential,
  type NamedPurpose,
} from "./purposes.js";
import { askLinkProof } from "../auth/link-proof.js";

export { checkCoordinatorAuthority } from "./purposes.js";
import { DelegationReceipts, type ParentActive } from "./receipts.js";
import { RemoteDaemonClient, RemoteFault, type ConnectionCall } from "./remote-client.js";

/**
 * The route a remote was enrolled over: where ssh goes (and through which jump host) and which
 * daemon port and server it reaches there. A session over any other route is refused before
 * the bearer is used, even on the same pinned host.
 */
export const EnrolledRouteSchema = z
  .object({
    destination: z.string().min(1),
    sshPort: z.number().int().nullable(),
    jump: z
      .object({ destination: z.string().min(1), sshPort: z.number().int().nullable() })
      .strict()
      .nullable(),
    remotePort: z.number().int().nullable(),
    serverCommand: z.string().nullable(),
    serverConfig: z.string().nullable(),
    /**
     * The tailnet node the remote is bound to (#1229), whose current address ssh dials. Absent
     * on an unbound route, and on every record written before bindings existed.
     */
    tailnet: z.string().min(1).optional(),
  })
  .strict();
export type EnrolledRoute = z.infer<typeof EnrolledRouteSchema>;

/** A profile's route, as enrollment records and sessions compare it. */
export function routeOf(profile: ConnectionProfile): EnrolledRoute {
  return {
    destination: profile.destination,
    sshPort: profile.sshPort ?? null,
    jump: profile.jump ? { destination: profile.jump.destination, sshPort: profile.jump.sshPort ?? null } : null,
    remotePort: profile.remotePort ?? null,
    serverCommand: profile.serverCommand ?? null,
    serverConfig: profile.serverConfig ?? null,
    ...(profile.tailnet ? { tailnet: profile.tailnet.node } : {}),
  };
}

/**
 * The tunnel's `resolveHost` for a remote bound to a tailnet node (#1229): the node's current
 * address, read at each connect. For every remote, bound or not, also the control planes whose
 * login approval pages count (a remote may be named by its MagicDNS name only): the daemon has
 * nobody to show one to, so the tunnel refuses such a login as `approval-needed`.
 */
export function tailnetDial(profile: ConnectionProfile): {
  resolveHost?: () => Promise<string>;
  approvalOrigins: readonly string[];
} {
  return {
    ...(profile.tailnet ? { resolveHost: tailnetHostResolver(profile.tailnet) } : {}),
    approvalOrigins: tailnetLoginOrigins(),
  };
}

export function sameRoute(a: EnrolledRoute, b: EnrolledRoute): boolean {
  return JSON.stringify(EnrolledRouteSchema.parse(a)) === JSON.stringify(EnrolledRouteSchema.parse(b));
}

const CREDENTIAL_ID = /^[A-Za-z0-9_-]{12}$/;

/** What every purpose's record holds. The delegation record is exactly this (see below). */
const enrollmentShape = (purpose: EnrollmentPurpose) => ({
  version: z.literal(1),
  profile: z.string().min(1),
  route: EnrolledRouteSchema,
  /** `SshTunnel.pinnedKeys` after the enrolling connect: the server's (and jump host's) keys. */
  keys: z.string().min(1),
  workspaceId: z.string().min(1),
  principalId: z.string().min(1),
  /** The id half of the enrolled credential (`orca1.<id>.<secret>`). Never the secret. */
  credentialId: z.string().regex(CREDENTIAL_ID),
  enrolledAt: z.string(),
  /** Enrollment issued this credential (#883 part 4), so a later enrollment may revoke it. */
  issued: z.literal(true).optional(),
  /**
   * The credential's own file beside this record (`<id>.<credential id>.token`, or
   * `<id>.<purpose>.<credential id>.token` for a purpose other than delegation): one enrollment
   * issued, or (without `issued`) one a person pasted for the app to save (#1206). A
   * generation file of its own, so the previous record's credential stays where it was until
   * this record replaces it.
   */
  tokenFile: z.string().regex(purposeTokenFilePattern(purpose)).optional(),
  /** The unique label it was issued under on the remote: how its issuer finds it to revoke it. */
  label: z.string().regex(purposeLabelPattern(purpose)).optional(),
});

const coherent = <T extends z.ZodType<Enrollment>>(schema: T, purpose: EnrollmentPurpose) =>
  schema
    .refine(
      (r) => (r.issued === true) === (r.label !== undefined) && (r.issued !== true || r.tokenFile !== undefined),
      "issued, tokenFile and label go together",
    )
    .refine(
      (r) => r.tokenFile === undefined || r.tokenFile === purposeTokenFileName(r.profile, r.credentialId, purpose),
      "tokenFile names another credential",
    );

/**
 * A remote's enrollment. `purpose` and `expiresAt` are only ever on a record of a purpose other
 * than delegation (#2011), which lives in a file of its own.
 */
export interface Enrollment {
  version: 1;
  profile: string;
  route: EnrolledRoute;
  keys: string;
  workspaceId: string;
  principalId: string;
  credentialId: string;
  enrolledAt: string;
  issued?: true | undefined;
  tokenFile?: string | undefined;
  label?: string | undefined;
  /** What the credential is for. Absent on a delegation record. */
  purpose?: NamedPurpose | undefined;
  /** When the issued credential expires on the remote, as the remote stated it. */
  expiresAt?: string | undefined;
  /**
   * Coordinator records only (#1899): the principal on this daemon who enrolled the link, as the
   * enrolling call authenticated it. ADR 0014: only that person's coordinator threads may use the
   * link. A record without it (one written before #1899) has no verified owner, and no thread may
   * use it until it is enrolled again.
   */
  enrolledBy?: string | undefined;
}

/**
 * The delegation record, `<id>.json`: the shape from before purposes, strict, and never given a
 * key that release does not know, so it still reads what this one writes.
 */
export const EnrollmentSchema = coherent(z.object(enrollmentShape(DEFAULT_PURPOSE)).strict(), DEFAULT_PURPOSE);

/**
 * A record of any other purpose, `<id>.<purpose>.json`: it names its purpose, and may expire. A
 * coordinator record may also name the local principal who enrolled it (`enrolledBy`, #1899).
 */
const purposeEnrollmentSchema = (purpose: NamedPurpose) =>
  coherent(
    z
      .object({
        ...enrollmentShape(purpose),
        purpose: z.literal(purpose),
        expiresAt: z.iso.datetime().optional(),
        // Never on another purpose's record: no value but absence parses there.
        enrolledBy: purpose === "coordinator" ? z.string().min(1).max(256).optional() : z.undefined().optional(),
      })
      .strict(),
    purpose,
  );

function enrollmentSchemaFor(purpose: EnrollmentPurpose): z.ZodType<Enrollment> {
  return purpose === DEFAULT_PURPOSE ? EnrollmentSchema : purposeEnrollmentSchema(purpose);
}

/**
 * The enrollment record for `purpose`: `<id>.json` for delegation, `<id>.<purpose>.json` for any
 * other. The delegation record's lock (`.lock`) is the remote's one enrollment lock.
 */
export function enrollmentFile(
  configDir: string,
  remoteId: string,
  purpose: EnrollmentPurpose = DEFAULT_PURPOSE,
): string {
  return resolve(configDir, "auth", "remotes", purposeRecordName(remoteId, purpose));
}

/**
 * The purpose a record or journal file belongs to, by its name (`<id>.<purpose>.json`), so a
 * journal read without naming one is read under its own purpose's schema.
 */
function purposeOfFile(file: string): EnrollmentPurpose {
  const named = /^[a-z0-9][a-z0-9-]{0,62}\.([a-z-]+)\.json(?:\.pending-revoke)?$/.exec(file.split(/[\\/]/).pop() ?? "");
  return named && isEnrollmentPurpose(named[1]) ? named[1] : DEFAULT_PURPOSE;
}

/** A purpose's record file for a remote (#2011). Delegation's is `enrollmentFile`. */
export function purposeEnrollmentFile(configDir: string, remoteId: string, purpose: EnrollmentPurpose): string {
  return resolve(configDir, "auth", "remotes", purposeRecordName(remoteId, purpose));
}

/** The credential id of an Orrery token. */
export function credentialIdOf(token: string): string {
  return token.split(".")[1] ?? "";
}

/**
 * The enrollment record, or undefined when the remote was never enrolled. Unreadable refuses,
 * and so does a record of another purpose than the one asked for: a coordinator record is never
 * read as a delegation one, nor the reverse.
 */
export function readEnrollment(file: string, purpose: EnrollmentPurpose = DEFAULT_PURPOSE): Enrollment | undefined {
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
  const json: unknown = JSON.parse(text);
  const named = json !== null && typeof json === "object" ? (json as { purpose?: unknown }).purpose : undefined;
  const recorded = named === undefined ? DEFAULT_PURPOSE : named;
  if (recorded !== purpose)
    throw new OrreryError(
      "CONFIG_INVALID",
      `${file} is a ${typeof recorded === "string" ? recorded : "malformed"} enrollment, not a ${purpose} one`,
    );
  return enrollmentSchemaFor(purpose).parse(json);
}

/**
 * Replace `file` with `text`: written aside and flushed, renamed into place, and the directory
 * flushed so the rename itself survives power loss. With `durable`, a directory that cannot be
 * flushed throws: the caller's ordering depends on it. Without, it is best effort.
 */
function writeAtomic(file: string, text: string, durable = false): void {
  // Credential and enrollment records live under auth/: private to this user, whatever the umask.
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  const temp = `${file}.${randomUUID()}.tmp`;
  writeNew(temp, text);
  try {
    renameSync(temp, file);
  } catch (error) {
    // It may hold a credential, and nothing else would remove it before the next enrollment.
    rmSync(temp, { force: true });
    throw error;
  }
  syncDir(dirname(file), durable);
}

/** What `writeAtomic` writes aside for a record, journal or token file of any purpose, after the remote's id. */
const WRITTEN_ASIDE = new RegExp(
  `^(?:\\.(?:${Object.keys(PURPOSES).join("|")}))?(?:\\.json(?:\\.pending-revoke)?|\\.[A-Za-z0-9_-]{12}\\.token)` +
    "\\.[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\\.tmp$",
);

/**
 * Remove what an enrollment of this remote wrote aside and was killed before renaming: it may
 * hold a credential. Only under the remote's enrollment lock, which every such write is made
 * under, so none of these is still being written. Another remote's files never match: an id has
 * no dot. Best effort: a leftover that cannot be removed does not refuse the enrollment.
 */
function clearWrittenAside(dir: string, remoteId: string): void {
  try {
    for (const name of readdirSync(dir))
      if (name.startsWith(`${remoteId}.`) && WRITTEN_ASIDE.test(name.slice(remoteId.length)))
        rmSync(join(dir, name), { force: true });
  } catch {
    // The next enrollment tries again.
  }
}

/**
 * Create `dir` and any missing ancestors, flushing each new directory's entry in its parent
 * (top down), so none of them can vanish in a power loss. With `durable`, a flush that fails
 * throws.
 */
function ensureDir(dir: string, durable: boolean): void {
  const missing: string[] = [];
  for (let at = resolve(dir); !existsSync(at); at = dirname(at)) {
    missing.unshift(at);
    if (dirname(at) === at) break;
  }
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  for (const created of missing) {
    syncDir(created, durable);
    syncDir(dirname(created), durable);
  }
}

/** Flush a directory's entries (a rename or removal in it). */
function syncDir(dir: string, durable: boolean): void {
  try {
    const fd = openSync(dir, "r");
    try {
      fsyncSync(fd);
    } finally {
      closeSync(fd);
    }
  } catch (error) {
    if (durable) throw error;
  }
}

/**
 * Whether this platform can order enrollment's files across power loss (a flushed directory
 * after each rename). Issuing and rotating credentials depend on it; Windows cannot flush a
 * directory, so there enrollment uses only a credential the person saved.
 */
export function durableEnrollment(): boolean {
  return process.platform !== "win32";
}

/** A fingerprint as the person may type it: `SHA256:<base64>`, padding optional. */
export function normalizeFingerprint(value: string): string {
  const match = /^SHA256:([A-Za-z0-9+/]{43})=?$/.exec(value.trim());
  if (!match)
    throw new OrreryError(
      "CONFIG_INVALID",
      `${value} is not a host key fingerprint; give it as ssh-keygen -l prints it, SHA256:…`,
    );
  return `SHA256:${match[1]}`;
}

/** The fingerprints (`SHA256:…`) of every key a known_hosts file holds. */
export function pinFingerprints(knownHostsFile: string): string[] {
  let text: string;
  try {
    text = readFileSync(knownHostsFile, "utf8");
  } catch {
    return [];
  }
  return [...text.matchAll(/^[^#\s]\S*\s+\S+\s+([A-Za-z0-9+/]+=*)(?:\s|$)/gm)].map(
    (m) => `SHA256:${createHash("sha256").update(Buffer.from(m[1]!, "base64")).digest("base64").replace(/=+$/, "")}`,
  );
}

/** Issue the credential on the remote rather than read one the person saved (#883 part 4). */
export interface IssueRequest {
  /** The principal the remote issues it to: this daemon's own, one per delegating workspace. */
  principal: string;
  /** Issue a new credential even when the one an earlier enrollment issued still serves. */
  rotate?: boolean;
  /**
   * When the credential is to expire, for a purpose whose credentials do (#2011). Left out, the
   * purpose's own lifetime from now. Naming a date always issues a new credential.
   */
  expiresAt?: Date;
  /**
   * The coordinator purpose only (#1899): the principal on this daemon enrolling the link, as the
   * caller authenticated it (the `remotes.enroll` call's principal; `local-owner` for the CLI, which
   * holds the same proof as the local bootstrap credential). Recorded as `enrolledBy`. A credential
   * an earlier enrollment issued is never reused for another enrolling principal.
   */
  enrolledBy?: string;
}

export interface EnrollOptions {
  remote: RemoteDaemonSpec;
  profile: ConnectionProfile;
  knownHostsFile: string;
  /**
   * What the credential is for (#2011). Left out: delegation. Any other purpose is enrolled only
   * with `issue`, into `file`, its own record (`purposeEnrollmentFile`).
   */
  purpose?: EnrollmentPurpose;
  /** The purpose's record: `enrollmentFile` for delegation, else `purposeEnrollmentFile`. */
  file: string;
  /**
   * The workflows this config's agents delegate to the remote. An issued credential must be
   * scoped to exactly these; a saved one must at least cover them.
   */
  workflows: readonly string[];
  /**
   * This daemon's delegation receipts (the store's `delegations/`): what still depends on the
   * current enrollment. Read only for the delegation purpose.
   */
  receiptsDir: string;
  /**
   * Whether a parent run is still going on. With it, only the delegations of such runs hold back an
   * enrollment or a revocation (#2606); without it, every receipt that is not settled does.
   */
  parentActive?: ParentActive;
  /** A credential the person saved; or `issue`, to have the remote issue one. */
  token?: string;
  /**
   * With `token`: it is a new credential, not yet on file (#1206, pasted in the app). Once it is
   * proved, under the enrollment lock, it is saved in its own generation file, which the new
   * record names; nothing the current record uses is touched unless this enrollment commits.
   */
  saveToken?: boolean;
  /**
   * In place of `token` (#1206): the credential already on file, chosen here, under the
   * enrollment lock, never by the caller before it: the one an earlier pasted enrollment saved in
   * its own generation file (what the current record names), else what `configured` reads from
   * the remote's configured credential file. With neither, enrollment refuses and changes nothing.
   */
  stored?: { configured: () => string | undefined };
  issue?: IssueRequest;
  /** Told about anything left to tidy by hand (a stale credential that could not be revoked). */
  warn?: (message: string) => void;
  /** Fingerprints the server's key may have, from the remote itself (`ssh-keygen -l` there). */
  hostKeys?: readonly string[];
  /** The same for the jump host, when the profile has one. */
  jumpHostKeys?: readonly string[];
  /**
   * Runs first once the enrollment lock is held, before anything is read, sent or issued: the
   * caller's check that what it decided on before the lock still holds (#1229). A throw refuses
   * there, with nothing changed.
   */
  locked?: () => void;
  /** Test seam: the tunnel over a pin file. */
  tunnel?: (knownHostsFile: string, pinnedOnly: boolean) => SshTunnel;
  /** Test seam: runs just before the new generation commits; a throw interrupts enrollment there. */
  beforeCommit?: () => void | Promise<void>;
  /** Test seam: runs just after it commits, before anything is retired; a throw interrupts there. */
  afterCommit?: () => void | Promise<void>;
}

interface Hop {
  name: string;
  file: string;
  supplied: string[];
  state: ReturnType<typeof pinState>;
}

/** An issued credential's own file, beside the record: one per credential generation and purpose. */
export function tokenFileName(
  remoteId: string,
  credentialId: string,
  purpose: EnrollmentPurpose = DEFAULT_PURPOSE,
): string {
  return purposeTokenFileName(remoteId, credentialId, purpose);
}

/** The token a record binds through its own generation file, or undefined when it has none or it is unreadable. */
export function readIssuedToken(file: string, record: Enrollment | undefined): string | undefined {
  if (!record?.tokenFile) return undefined;
  try {
    const token = readFileSync(join(dirname(file), record.tokenFile), "utf8").trim();
    return credentialIdOf(token) === record.credentialId ? token : undefined;
  } catch {
    return undefined;
  }
}

/**
 * The journal of credentials enrollment issued and that are not (or no longer) the active
 * one. An entry is written before the request that issues it and before any record that
 * replaces it is published, so neither a lost answer nor a crash leaves a credential valid on
 * the remote and unknown here. It leaves the journal only once the daemon that issued it is
 * proven (the entry's unique label found in that daemon's own credential list, over the same
 * route and keys, at the same workspace when known) and has revoked it.
 */
const pendingRevokeSchema = (purpose: EnrollmentPurpose) =>
  z
    .object({
      /** The unique label it was issued under: how the issuing store is found, even without an id. */
      label: z.string().regex(purposeLabelPattern(purpose)),
      principal: z.string().min(1),
      /** Unknown when the issuing answer never arrived or could not be trusted. */
      credentialId: z.string().regex(CREDENTIAL_ID).optional(),
      /** Its generation file (`<remote>.<credential id>.token`), kept until it is revoked. */
      tokenFile: z.string().regex(purposeTokenFilePattern(purpose)).optional(),
      route: EnrolledRouteSchema,
      keys: z.string().min(1),
      /** Unknown when enrollment stopped before the daemon named its workspace. */
      workspaceId: z.string().min(1).optional(),
      reason: z.string(),
      since: z.string(),
      /** Why the last attempt left it here, for the person. */
      unresolved: z.string().optional(),
    })
    .strict()
    .refine(
      (p) =>
        p.tokenFile === undefined || (p.credentialId !== undefined && p.tokenFile.endsWith(`.${p.credentialId}.token`)),
      "tokenFile names another credential",
    );
type PendingRevoke = z.infer<ReturnType<typeof pendingRevokeSchema>>;
/**
 * One journal per purpose, beside its record. Delegation's is the file and the schema from
 * before purposes; another purpose's entries are never written into it.
 */
const pendingRevokesSchema = (purpose: EnrollmentPurpose) =>
  z.object({ version: z.literal(1), entries: z.array(pendingRevokeSchema(purpose)) }).strict();

export function pendingRevokeFile(file: string): string {
  return `${file}.pending-revoke`;
}

/** Credentials still to be revoked for this remote. Unreadable refuses, so none is forgotten. */
export function readPendingRevokes(file: string, purpose: EnrollmentPurpose = purposeOfFile(file)): PendingRevoke[] {
  let text: string;
  try {
    text = readFileSync(pendingRevokeFile(file), "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
    throw error;
  }
  return pendingRevokesSchema(purpose).parse(JSON.parse(text)).entries;
}

function writePendingRevokes(file: string, entries: readonly PendingRevoke[]): void {
  if (entries.length) writeAtomic(pendingRevokeFile(file), JSON.stringify({ version: 1, entries }, null, 2), true);
  else {
    rmSync(pendingRevokeFile(file), { force: true });
    syncDir(dirname(file), durableEnrollment());
  }
}

/**
 * The remote's one enrollment lock, whatever the purpose (#2011): beside the delegation record,
 * where it was before purposes. Every purpose's enrollment may pin a host key, and the pins are
 * shared, so two never run at once.
 */
function enrollmentLockBase(options: Pick<EnrollOptions, "file" | "remote" | "purpose">): string {
  return (options.purpose ?? DEFAULT_PURPOSE) === DEFAULT_PURPOSE
    ? options.file
    : join(dirname(options.file), purposeRecordName(options.remote.id, DEFAULT_PURPOSE));
}

/**
 * Whether an enrollment of this remote is under way: its lock is held by a live process (or
 * by one this host cannot judge). Delegation does not start new work while it is, so nothing
 * new binds the generation the enrollment may replace. `file` is the delegation record, whose
 * lock every purpose's enrollment takes.
 */
export function enrollmentInProgress(file: string): boolean {
  let text: string;
  try {
    text = readFileSync(`${file}.lock`, "utf8");
  } catch (error) {
    // Only a lock that is not there is no lock: one that cannot be read counts as held.
    return (error as NodeJS.ErrnoException).code !== "ENOENT";
  }
  return !deadOwner(text);
}

/**
 * One enrollment per remote at a time: `<record>.lock`, published exclusively with its owner's
 * name already in it, and only ever removed by its owner. A lock left by a process on this
 * host that no longer runs is taken over through a claim file named by that lock's exact
 * contents, which only one contender can create: only the claimant removes the dead lock, and
 * every other contender only ever creates one, so no live lock is removed by anyone else. One
 * that does not say who made it, as an older release could leave, is never taken over: whoever
 * made it may only have been suspended.
 */
function lockEnrollment(file: string, remoteId: string, durable: boolean): () => void {
  const lock = `${file}.lock`;
  // Before anything can be issued, the directory chain the journal lives in is itself durable.
  ensureDir(dirname(file), durable);
  const owner = JSON.stringify({
    pid: process.pid,
    host: hostname(),
    since: new Date().toISOString(),
    nonce: randomUUID(),
  });
  const create = (): boolean => {
    // Written in full beside it, then linked into place: the lock never exists without its owner.
    const aside = `${lock}.${randomUUID()}.tmp`;
    try {
      writeNew(aside, owner);
      try {
        linkSync(aside, lock);
      } catch (error) {
        if (!NO_HARD_LINKS.has((error as NodeJS.ErrnoException).code ?? "")) throw error;
        // Exclusive all the same. Cut off before the name is in it, it stays until a person removes it.
        writeNew(lock, owner);
      }
      return true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "EEXIST") return false;
      throw error;
    } finally {
      rmSync(aside, { force: true });
    }
  };
  const busy = (detail: string) =>
    new OrreryError("DELEGATION_REFUSED", `Remote ${remoteId} is already being enrolled (${lock}). ${detail}`, {
      reason: "enrollment-in-progress",
      profile: remoteId,
    });
  if (!create()) {
    let held: string;
    try {
      held = readFileSync(lock, "utf8");
    } catch {
      throw busy("Try again.");
    }
    if (!deadOwner(held)) throw busy(`Wait for it to finish; if none is running, remove ${lock}.`);
    const claim = `${lock}.claim-${createHash("sha256").update(held).digest("hex").slice(0, 32)}`;
    try {
      closeSync(openSync(claim, "wx", 0o600));
    } catch {
      throw busy(
        `Its process is gone and another enrollment is taking it over; if none is, remove ${lock} and ${claim}.`,
      );
    }
    try {
      // Only this claimant may remove that dead lock, and nobody else can have replaced it.
      if (readFileSync(lock, "utf8") === held) rmSync(lock);
      if (!create()) throw busy("Wait for it to finish.");
    } finally {
      rmSync(claim, { force: true });
    }
  }
  clearWrittenAside(dirname(file), remoteId);
  return () => {
    try {
      if (readFileSync(lock, "utf8") === owner) rmSync(lock, { force: true });
    } catch {
      // Already gone.
    }
  };
}

/** What `link` fails with on a file system that has none (EISDIR is Windows' "invalid function"). */
const NO_HARD_LINKS = new Set(["EPERM", "ENOTSUP", "EOPNOTSUPP", "ENOSYS", "EINVAL", "EISDIR"]);

/** A new file with all of `text`, flushed; removed again when that fails. Throws EEXIST for one that is there. */
function writeNew(file: string, text: string): void {
  const fd = openSync(file, "wx", 0o600);
  try {
    try {
      // Every byte, or a throw: `writeSync` may stop short on a disk that is nearly full.
      writeFileSync(fd, text);
      fsyncSync(fd);
    } finally {
      closeSync(fd);
    }
  } catch (error) {
    rmSync(file, { force: true });
    throw error;
  }
}

/**
 * Whether a lock names a process of this host that no longer runs. Everything else counts as held:
 * another host's, one that names nobody, and one with this process's own id, which may be this
 * process's or that of another container with the same host name. Not told apart: another
 * container that shares both the host name and this directory, whose process ids mean nothing here.
 * Enrolling from both at once is not supported.
 */
function deadOwner(text: string): boolean {
  try {
    const owner = z.object({ pid: z.number().int(), host: z.string() }).parse(JSON.parse(text));
    if (owner.host !== hostname() || owner.pid === process.pid) return false;
    try {
      process.kill(owner.pid, 0);
      return false;
    } catch (error) {
      return (error as NodeJS.ErrnoException).code === "ESRCH";
    }
  } catch {
    return false;
  }
}

/**
 * Verify the hops' keys, then prove the credential and record what was proven. The person
 * runs this; it is the only place a delegating daemon pins a host key, and only one it was
 * given the fingerprint of.
 *
 * The record is the commit point. Everything a new credential generation needs (its token
 * file, any newly pinned key) is written before it, and nothing the previous generation uses
 * is touched until it has been replaced, so an enrollment that fails or is cut off at any step
 * leaves the previous one working. Every issued credential that is not the active one is in
 * the revocation journal from before the step that could orphan it (see `pendingRevokeSchema`).
 */
export async function enrollRemote(options: EnrollOptions): Promise<Enrollment> {
  const id = options.remote.id;
  const purpose = options.purpose ?? DEFAULT_PURPOSE;
  const spec = PURPOSES[purpose];
  const refuse = (message: string, details: Record<string, unknown> = {}) =>
    new OrreryError("DELEGATION_REFUSED", message, {
      reason: "not-enrolled",
      profile: id,
      ...(purpose === DEFAULT_PURPOSE ? {} : { purpose }),
      ...details,
    });
  if ([options.token, options.stored, options.issue].filter((o) => o !== undefined).length !== 1)
    throw new OrreryError(
      "INTERNAL",
      "enrollRemote needs exactly one of a token, the stored credential or an issue request",
    );
  // Checked here, not only by the caller: no credential for a purpose behind a flag is asked for
  // with the flag off.
  const off = purposeFlagOff(purpose, (flag) => featureEnabled(flag));
  if (off !== undefined) throw refuse(`Enrolling remote ${id} for ${spec.noun} needs ${featureTurnOn(off)}.`);
  // A purpose that takes no saved credential holds only what the remote issued for it.
  if (!spec.takesSaved && !options.issue)
    throw refuse(
      `The credential for ${spec.noun} on remote ${id} is issued by the remote during enrollment; one saved or pasted here is not taken. Nothing was sent.`,
    );
  if (options.issue?.expiresAt !== undefined && spec.lifetimeMs === undefined)
    throw new OrreryError("INTERNAL", `a credential for ${spec.noun} does not expire`);
  if (options.issue?.expiresAt !== undefined && !(options.issue.expiresAt.getTime() > Date.now()))
    throw new OrreryError("CONFIG_INVALID", "The credential's expiry must be a future date and time.");
  if (options.issue && spec.scopedToWorkflows && !options.workflows.length)
    throw refuse(`No agent delegates to remote ${id}, so there is no workflow to issue a credential for.`);
  if (options.issue && !durableEnrollment())
    throw refuse(
      spec.takesSaved
        ? `Issuing the credential for remote ${id} during enrollment is not available on this platform yet: it cannot order the files it writes across a power loss. On the remote run \`orrery auth issue <name> --preset ${spec.preset} --json\`, save the token beside this config, then enroll again.`
        : `Enrolling remote ${id} for ${spec.noun} is not available on this platform yet: it cannot order the files it writes across a power loss, and the credential for ${spec.noun} is only ever issued during enrollment.`,
    );
  const unlock = lockEnrollment(enrollmentLockBase(options), id, options.issue !== undefined);
  try {
    options.locked?.();
    return await enrollLocked(options, refuse);
  } finally {
    unlock();
  }
}

async function enrollLocked(
  options: EnrollOptions,
  refuse: (message: string, details?: Record<string, unknown>) => OrreryError,
): Promise<Enrollment> {
  const id = options.remote.id;
  const purpose = options.purpose ?? DEFAULT_PURPOSE;
  const spec = PURPOSES[purpose];
  const route = routeOf(options.profile);
  const dir = dirname(options.file);
  // Only delegation's enrollment is bound by running delegations; another purpose reads none.
  const receipts = spec.bindsDelegations ? new DelegationReceipts(options.receiptsDir) : undefined;
  // Read before anything is sent: an unreadable record or journal refuses here.
  const previous = readEnrollment(options.file, purpose);
  // The active generation's credential is never pending, whatever a cut-off run left listed:
  // this is how a run cut off just before or after its commit is reconciled. For a purpose other
  // than delegation, an entry whose id was never learned is no generation's: it stays, even
  // while no record is on file, so a credential issued by a first enrollment that was cut off is
  // still found by its label. Delegation's journal is read exactly as it was before purposes.
  let pending = readPendingRevokes(options.file, purpose).filter(
    (p) => (purpose !== DEFAULT_PURPOSE && p.credentialId === undefined) || p.credentialId !== previous?.credentialId,
  );
  const previousToken = readIssuedToken(options.file, previous);
  // The stored credential, resolved only now that this process holds the lock: another
  // enrollment that finished while this one waited has already replaced what was on file then.
  let storedToken: string | undefined;
  if (options.stored) {
    storedToken = previous?.tokenFile && !previous.issued ? previousToken : undefined;
    storedToken ??= options.stored.configured();
    if (storedToken === undefined)
      throw refuse(
        `No credential for remote ${id} is on file now: a pasted one or one saved at its configured credential path. Nothing was changed. Paste the credential, or have the remote issue one, and enroll again.`,
      );
  }
  // A re-enrollment is a new binding: delegations still running under the current one would be
  // stranded (and lose their credential on a rotation). They finish first.
  if (previous && receipts) {
    // Reservations were never sent under; backed out here, a session re-reserves them under
    // whatever this enrollment leaves active (it checks this lock before promoting one).
    receipts.unreserveAll(id);
    const busy = await receipts.inUse(id, options.parentActive);
    if (busy)
      throw new OrreryError(
        "DELEGATION_REFUSED",
        `${busy} delegation${busy === 1 ? " is" : "s are"} still running on remote ${id} under its current enrollment. Re-enrolling now would strand ${busy === 1 ? "it" : "them"}; wait for ${busy === 1 ? "it" : "them"} to finish (or cancel ${busy === 1 ? "it" : "them"}), then enroll again.`,
        { reason: "enrollment-in-use", profile: id, delegations: busy },
      );
  }
  const hops: Hop[] = [
    {
      name: "server",
      file: options.knownHostsFile,
      supplied: (options.hostKeys ?? []).map(normalizeFingerprint),
      state: pinState(options.knownHostsFile),
    },
  ];
  if (options.profile.jump)
    hops.push({
      name: "jump host",
      file: `${options.knownHostsFile}.jump`,
      supplied: (options.jumpHostKeys ?? []).map(normalizeFingerprint),
      state: pinState(`${options.knownHostsFile}.jump`),
    });
  else if (options.jumpHostKeys?.length) throw refuse(`Remote ${id} has no jump host; drop --jump-host-key.`);

  for (const hop of hops) {
    if (hop.state === "broken")
      throw refuse(`The ${hop.name} pin for remote ${id} (${hop.file}) is damaged. Remove it, then enroll again.`);
    if (hop.state === "none" && hop.supplied.length === 0)
      throw refuse(
        `The ${hop.name} of remote ${id} has no pinned host key, so this daemon cannot tell it is the right machine. On that machine, run \`ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub\` and pass its SHA256:… fingerprint with ${hop.name === "server" ? "--host-key" : "--jump-host-key"}.`,
      );
    // A pin already on file must still be the key the person says it is.
    if (
      hop.state === "pinned" &&
      hop.supplied.length &&
      !pinFingerprints(hop.file).some((f) => hop.supplied.includes(f))
    )
      throw refuse(`The ${hop.name} key pinned for remote ${id} is not the one given; nothing was sent.`);
  }

  // Unpinned hops are pinned into a staging copy first, and checked against the supplied
  // fingerprints before anything else crosses the tunnel; only then do they become the pins.
  // A pin already on file is never rewritten, so the previous generation's pins stay as they were.
  const fresh = hops.filter((h) => h.state === "none");
  const staging = fresh.length ? join(dirname(options.knownHostsFile), `.enroll-${randomUUID()}`) : undefined;
  const pinFile = staging ? join(staging, "known_hosts") : options.knownHostsFile;
  if (staging) {
    mkdirSync(staging, { recursive: true, mode: 0o700 });
    for (const hop of hops)
      if (hop.state === "pinned")
        copyFileSync(hop.file, hop.file === options.knownHostsFile ? pinFile : `${pinFile}.jump`);
  }
  const stagedOf = (hop: Hop) => (hop.file === options.knownHostsFile ? pinFile : `${pinFile}.jump`);

  const tunnel =
    options.tunnel?.(pinFile, !staging) ??
    new SshTunnel({
      profile: options.profile,
      knownHostsFile: pinFile,
      ...(staging ? { markEnrolled: () => undefined } : { pinnedOnly: true }),
      ...tailnetDial(options.profile),
    });
  let issuing: PendingRevoke | undefined;
  /** The label of an issuing request the remote answered with a refusal (see `answeredRefusals`). */
  let refusedLabel: string | undefined;
  let committed = false;
  /** A pasted credential's generation file this enrollment wrote, taken back unless it commits. */
  let staged: string | undefined;
  // Once the record's publication has begun, whether it is the active one is not known until
  // it is read back: what it names is never revoked on that doubt.
  let publishing = false;
  let keys: string | undefined;
  let workspaceId: string | undefined;
  const journal = () => writePendingRevokes(options.file, pending);
  /** When the credential this enrollment ends with expires, for a purpose whose credentials do. */
  let expiresAt: string | undefined;
  try {
    try {
      await tunnel.open();
    } catch (error) {
      throw new OrreryError("DELEGATION_REFUSED", `SSH to ${id} failed: ${(error as Error).message}`, {
        reason: "tunnel",
        profile: id,
        ...(error instanceof TunnelRefusal ? { tunnel: error.code } : {}),
      });
    }
    for (const hop of fresh) {
      const presented = pinFingerprints(stagedOf(hop));
      if (!presented.some((f) => hop.supplied.includes(f)))
        throw refuse(
          `The ${hop.name} of remote ${id} presented ${presented.join(", ") || "no key"}, which is not a fingerprint you gave. Nothing was sent to it.`,
          { presented },
        );
    }
    const pinned = tunnel.pinnedKeys;
    if (!pinned)
      throw new OrreryError("DELEGATION_REFUSED", `The host keys of ${id} could not be pinned.`, {
        reason: "tunnel",
        profile: id,
      });
    keys = pinned;
    // Verified: commands and the bearer may cross now.

    /** Prove a credential against the daemon: its identity and the authority it was granted. */
    const prove = async (token: string, exact: { principal: string } | undefined) => {
      const client = new RemoteDaemonClient({ connect: () => tunnel.connect(), token });
      try {
        return await proveWith((method, params) => client.call(method, params), exact);
      } catch (error) {
        throw notAccepted(error);
      } finally {
        client.close();
      }
    };
    /** The remote refusing the bearer is an answer about the credential, not a fault here. */
    const notAccepted = (error: unknown): unknown =>
      error instanceof RemoteFault && error.code.startsWith("AUTH_")
        ? new OrreryError(
            "DELEGATION_REFUSED",
            `The daemon on ${id} did not accept the credential (${error.code}); nothing was changed here.`,
            { reason: "auth", profile: id },
          )
        : error;
    /**
     * Like `prove`, for a credential on file of a purpose with `provesWorkspace`: the daemon first
     * proves, without being sent `token`, that it is `workspace` and holds that credential's record
     * (#2011, `auth/link-proof.ts`). Undefined when it does not, and then the credential was not
     * sent. Proof and credential travel on one connection, so it goes to the daemon that proved and
     * to nothing that takes its port afterwards.
     */
    const proveEnrolled = async (token: string, workspace: string, exact: { principal: string }) => {
      const client = new RemoteDaemonClient({ connect: () => tunnel.connect(), token });
      const unproven = new Error("the daemon did not prove it is the enrolled workspace");
      try {
        return await client.onConfirmedConnection(
          async (ask) => {
            if (!(await askLinkProof(ask, { token, workspaceId: workspace })).proven) throw unproven;
          },
          (call) => proveWith(call, exact),
        );
      } catch (error) {
        if (error === unproven) return undefined;
        throw notAccepted(error);
      } finally {
        client.close();
      }
    };
    const proveWith = async (call: ConnectionCall, exact: { principal: string } | undefined) => {
      const hello = HelloResultSchema.parse(await call("hello", { client: "orrery-daemon/enroll", ...helloOffer() }));
      const discovery = OperatorDiscoverySchema.parse(await call("operator.discover", {}));
      if (hello.identity && hello.identity.workspaceId !== discovery.target.workspaceId)
        throw new OrreryError("DELEGATION_REFUSED", `The daemon on ${id} named two different workspaces.`, {
          reason: "scope-changed",
          profile: id,
        });
      return { discovery, problem: spec.authority({ hello, discovery, workflows: options.workflows, exact }) };
    };

    let token: string;
    let tokenFile: string | undefined;
    let label: string | undefined;
    let proven: z.infer<typeof OperatorDiscoverySchema> | undefined;
    // A credential this enrollment issued earlier is reused, provenance and all, while it is
    // still bound to this very route and these keys and still grants exactly what the config
    // delegates; `--issue` (`rotate`), or any of those changing, issues a new one instead. One
    // that expires is reused only while it is not yet due for renewal, and never when a date is
    // asked for: enrolling again before the expiry is how it is renewed (#2011). A renewal is said
    // (#1898), so the person sees why the credential changed.
    if (
      options.issue &&
      !options.issue.rotate &&
      options.issue.expiresAt === undefined &&
      previous?.issued &&
      renewalDue(previous, spec.lifetimeMs, spec.renewWithinMs)
    )
      options.warn?.(
        `The credential for ${spec.noun} issued for remote ${id} earlier ${
          previous.expiresAt === undefined ? "has no recorded expiry" : `expires at ${previous.expiresAt}`
        }; issuing a new one.`,
      );
    if (
      purpose === "coordinator" &&
      options.issue &&
      previous?.issued &&
      previous.enrolledBy !== options.issue.enrolledBy
    )
      options.warn?.(
        `The coordinator credential for remote ${id} was enrolled ${
          previous.enrolledBy === undefined ? "with no recorded owner" : "by another person"
        }; issuing a new one for this enrollment.`,
      );
    if (
      options.issue &&
      !options.issue.rotate &&
      options.issue.expiresAt === undefined &&
      previous?.issued &&
      previousToken &&
      sameRoute(previous.route, route) &&
      previous.keys === keys &&
      !renewalDue(previous, spec.lifetimeMs, spec.renewWithinMs) &&
      // A link belongs to the person who enrolled it (#1899): its credential is never carried over
      // to another, nor to one whose record named nobody.
      (purpose !== "coordinator" ||
        (previous.enrolledBy !== undefined && previous.enrolledBy === options.issue.enrolledBy))
    ) {
      // For a purpose with `provesWorkspace` (the dashboard's) the daemon first proves, without the
      // credential, that it is the workspace enrolled; one that does not is not sent it, and a new
      // one is issued for what answers now. Delegation and the coordinator ask for no proof: their
      // remotes need not answer one (it is served with the `daemon-dashboard` flag only), so the
      // pinned host key says where the credential goes, and the workspace is checked by its answer.
      const exact = { principal: options.issue.principal };
      const reused = spec.provesWorkspace
        ? await proveEnrolled(previousToken, previous.workspaceId, exact)
        : await prove(previousToken, exact);
      if (reused && !reused.problem && reused.discovery.target.workspaceId === previous.workspaceId) {
        token = previousToken;
        tokenFile = previous.tokenFile;
        label = previous.label;
        proven = reused.discovery;
        expiresAt = previous.expiresAt;
      } else
        options.warn?.(
          `The credential issued for remote ${id} earlier no longer fits (${
            reused
              ? (reused.problem ?? "the daemon names another workspace")
              : "the daemon did not prove it is the workspace that was enrolled, so the credential was not sent to it"
          }); issuing a new one.`,
        );
    }
    if (!proven && options.issue) {
      label = `orrery-${purpose}-${id}-${randomUUID().replace(/-/g, "").slice(0, 16)}`;
      const until =
        spec.lifetimeMs === undefined
          ? undefined
          : (options.issue.expiresAt ?? new Date(Date.now() + spec.lifetimeMs)).toISOString();
      // Journaled before the request: whatever becomes of the answer, the label finds it.
      issuing = {
        label,
        principal: options.issue.principal,
        route,
        keys,
        reason: "issued, not yet enrolled",
        since: new Date().toISOString(),
      };
      pending = [...pending, issuing];
      journal();
      const got = await issueOver(tunnel, options.remote, purpose, {
        principal: options.issue.principal,
        workflows: options.workflows,
        label,
        expiresAt: until,
      });
      tokenFile = tokenFileName(id, got.credentialId, purpose);
      issuing.credentialId = got.credentialId;
      issuing.tokenFile = tokenFile;
      journal();
      const fresh = await prove(got.token, { principal: options.issue.principal });
      if (fresh.problem)
        throw new OrreryError(
          "DELEGATION_REFUSED",
          purpose === DEFAULT_PURPOSE
            ? `The daemon on ${id} did not grant the credential it issued what delegation needs: ${fresh.problem}.`
            : `The credential remote ${id} issued for ${spec.noun} is not what ${spec.noun} may hold: ${fresh.problem}.`,
          { reason: "credential-missing", profile: id, ...(purpose === DEFAULT_PURPOSE ? {} : { purpose }) },
        );
      token = got.token;
      expiresAt = got.expiresAt;
      proven = fresh.discovery;
      workspaceId = issuing.workspaceId = proven.target.workspaceId;
      journal();
      // The new generation's own token file: never the file the previous record names, so the
      // previous generation keeps working until the record below replaces it.
      writeAtomic(join(dir, tokenFile), `${token}\n`, true);
    }
    if (!proven) {
      token = storedToken ?? options.token!;
      const saved = await prove(token, undefined);
      if (saved.problem)
        throw new OrreryError(
          "DELEGATION_REFUSED",
          `The credential saved for remote ${id} cannot delegate there: ${saved.problem}.`,
          { reason: "auth", profile: id },
        );
      proven = saved.discovery;
      // The exact credential an earlier enrollment issued keeps its provenance, however it was
      // handed back in.
      if (previous?.issued && previous.credentialId === credentialIdOf(token)) {
        tokenFile = previous.tokenFile;
        label = previous.label;
      } else if (previous?.tokenFile && !previous.issued && previous.credentialId === credentialIdOf(token)) {
        // The same pasted credential again: its generation file is already the one in use.
        tokenFile = previous.tokenFile;
      } else if (options.saveToken) {
        // Proved, under the lock: its own generation file, never the file the current record
        // names, so a refusal from here to the commit leaves the current enrollment working.
        tokenFile = tokenFileName(id, credentialIdOf(token), purpose);
        writeAtomic(join(dir, tokenFile), `${token}\n`, durableEnrollment());
        staged = tokenFile;
      }
    }
    workspaceId = proven.target.workspaceId;
    const credentialId = credentialIdOf(token!);
    for (const hop of fresh) {
      writeAtomic(hop.file, readFileSync(stagedOf(hop), "utf8"));
      markPinEnrolled(hop.file);
    }
    const record: Enrollment = {
      version: 1,
      profile: id,
      route,
      keys,
      workspaceId,
      principalId: proven.principalId,
      credentialId,
      enrolledAt: new Date().toISOString(),
      ...(tokenFile && label ? { issued: true as const, tokenFile, label } : tokenFile ? { tokenFile } : {}),
      // Only a purpose other than delegation names itself: the delegation record keeps the shape
      // a release from before purposes reads.
      ...(purpose === DEFAULT_PURPOSE ? {} : { purpose, ...(expiresAt !== undefined ? { expiresAt } : {}) }),
      // The coordinator link's owner (#1899), as the enrolling call authenticated them.
      ...(purpose === "coordinator" && options.issue?.enrolledBy !== undefined
        ? { enrolledBy: options.issue.enrolledBy }
        : {}),
    };
    // The generation being replaced is journaled before the record stops naming it, so a crash
    // right after the commit still finds it; until then the filter above ignores it.
    if (previous?.issued && previous.credentialId !== credentialId && previous.label)
      pending = [
        ...pending.filter((p) => p.label !== previous.label),
        {
          label: previous.label,
          principal: previous.principalId,
          credentialId: previous.credentialId,
          ...(previous.tokenFile ? { tokenFile: previous.tokenFile } : {}),
          route: previous.route,
          keys: previous.keys,
          workspaceId: previous.workspaceId,
          reason: "replaced by a newer enrollment",
          since: new Date().toISOString(),
        },
      ];
    journal();
    await options.beforeCommit?.();
    // Commit: the one rename that makes this generation the active one. The journal and the
    // generation file above were flushed, directory and all, before it.
    publishing = true;
    writeAtomic(
      options.file,
      JSON.stringify(record, null, 2),
      options.issue !== undefined || previous?.issued === true,
    );
    committed = true;
    // A pasted credential the replaced record named in its own file is no longer used by anything.
    if (previous?.tokenFile && !previous.issued && previous.tokenFile !== tokenFile)
      rmSync(join(dir, previous.tokenFile), { force: true });
    await options.afterCommit?.();
    pending = pending.filter((p) => p.credentialId !== credentialId);
    journal();
    pending = await settlePending(tunnel, options, receipts, pending, { route, keys, workspaceId, credentialId });
    return record;
  } catch (error) {
    // Delegation and the coordinator keep the entry of a refused issue, as they did before purposes.
    if (spec.forgetsRefusedIssue && error instanceof Error && answeredRefusals.has(error))
      refusedLabel = issuing?.label;
    throw error;
  } finally {
    // Cut off before the commit: the credential it issued must not stay valid. It is taken
    // back only through the journal's proof of its issuer, like any other.
    if (issuing && !committed && publishing)
      options.warn?.(
        `Enrollment of remote ${id} stopped while publishing its record, so whether credential ${issuing.credentialId ?? issuing.label} is now the active one is not known. It was left in ${pendingRevokeFile(options.file)}; the next \`orrery remote enroll ${id}${purpose === DEFAULT_PURPOSE ? "" : ` --${purpose}`}\` settles it against whichever record is active.`,
      );
    else if (issuing && !committed && keys && pending.includes(issuing)) {
      try {
        pending = await settlePending(tunnel, options, receipts, pending, {
          route,
          keys,
          ...(workspaceId ? { workspaceId } : {}),
          credentialId: previous?.credentialId,
          only: issuing.label,
          ...(refusedLabel !== undefined ? { refused: refusedLabel } : {}),
        });
      } catch {
        // The journal entry stays for the next enrollment.
      }
    }
    await tunnel.close().catch(() => undefined);
    if (staging && existsSync(staging)) rmSync(staging, { recursive: true, force: true });
    // Refused or cut off before the record was published: the pasted credential's file goes.
    if (staged && !committed && !publishing) rmSync(join(dirname(options.file), staged), { force: true });
  }
}

export interface UnenrollOptions {
  remote: RemoteDaemonSpec;
  profile: ConnectionProfile;
  knownHostsFile: string;
  /** The coordinator enrollment record (`enrollmentFile(configDir, id, "coordinator")`). */
  file: string;
  /** Only `coordinator` for now: taking back a delegation enrollment is not offered here. */
  purpose: "coordinator";
  warn?: (message: string) => void;
  /** Test seam: the tunnel over the pin file. */
  tunnel?: (knownHostsFile: string, pinnedOnly: boolean) => SshTunnel;
}

export interface Unenrolled {
  /** The record that was removed, if there was one. */
  removed: Enrollment | undefined;
  /** Credentials still to be revoked on the remote, with why each is not yet. */
  pending: PendingRevoke[];
}

/**
 * Take back a coordinator enrollment (#1897), leaving the delegation enrollment of the same remote
 * as it was. Under the enrollment's own lock: the active credential joins the pending-revoke
 * journal first, then the record is removed (from then on nothing here uses it), then every
 * journaled credential is revoked on the daemon that issued it, proven by its label over the
 * pinned route and keys exactly as a re-enrollment would. The workspace is confirmed with the
 * credential being revoked; when it cannot be (the remote is down, or already revoked it), the
 * entry stays in the journal, the warning says so, and the next enrollment or unenrollment
 * retries. Allowed with the flag off: taking authority back is never gated.
 */
export async function unenrollRemote(options: UnenrollOptions): Promise<Unenrolled> {
  const id = options.remote.id;
  const purpose = options.purpose;
  if (purpose !== "coordinator")
    throw new OrreryError("INTERNAL", "only a coordinator enrollment can be taken back here");
  // The remote's one enrollment lock, as every purpose's enrollment takes it (#2011).
  const unlock = lockEnrollment(enrollmentLockBase(options), id, true);
  try {
    const dir = dirname(options.file);
    const previous = readEnrollment(options.file, purpose);
    let pending = readPendingRevokes(options.file);
    if (previous?.issued && previous.label && !pending.some((p) => p.label === previous.label))
      pending = [
        ...pending,
        {
          label: previous.label,
          principal: previous.principalId,
          credentialId: previous.credentialId,
          ...(previous.tokenFile ? { tokenFile: previous.tokenFile } : {}),
          route: previous.route,
          keys: previous.keys,
          workspaceId: previous.workspaceId,
          reason: "unenrolled",
          since: new Date().toISOString(),
        },
      ];
    // Journaled before the record goes, so a crash between the two still finds the credential.
    writePendingRevokes(options.file, pending);
    if (previous) {
      rmSync(options.file, { force: true });
      syncDir(dir, true);
    }
    if (!pending.length) return { removed: previous, pending };
    if (pinState(options.knownHostsFile) !== "pinned") {
      const why = "the remote's host key is not pinned here, so the daemon that issued it cannot be proven";
      pending = pending.map((p) => ({ ...p, unresolved: why }));
      writePendingRevokes(options.file, pending);
      options.warn?.(
        `${pending.length} coordinator credential${pending.length === 1 ? "" : "s"} for remote ${id} not revoked yet: ${why}. Run \`orrery auth revoke <id>\` on that daemon.`,
      );
      return { removed: previous, pending };
    }
    const tunnel =
      options.tunnel?.(options.knownHostsFile, true) ??
      new SshTunnel({
        profile: options.profile,
        knownHostsFile: options.knownHostsFile,
        pinnedOnly: true,
        ...tailnetDial(options.profile),
      });
    try {
      try {
        await tunnel.open();
      } catch (error) {
        const why = `ssh to the remote failed (${error instanceof TunnelRefusal ? error.code : (error as Error).message})`;
        pending = pending.map((p) => ({ ...p, unresolved: why }));
        writePendingRevokes(options.file, pending);
        options.warn?.(
          `${pending.length} coordinator credential${pending.length === 1 ? "" : "s"} for remote ${id} not revoked yet: ${why}. They stay in ${pendingRevokeFile(options.file)}; run this again, or \`orrery auth revoke <id>\` on that daemon.`,
        );
        return { removed: previous, pending };
      }
      const keys = tunnel.pinnedKeys;
      // The workspace, confirmed by a journaled credential that daemon still accepts.
      let workspaceId: string | undefined;
      for (const entry of pending) {
        const token = entry.tokenFile ? readTokenFile(join(dir, entry.tokenFile), entry.credentialId) : undefined;
        if (!token) continue;
        const client = new RemoteDaemonClient({ connect: () => tunnel.connect(), token });
        try {
          const discovery = OperatorDiscoverySchema.parse(await client.call("operator.discover", {}));
          workspaceId = discovery.target.workspaceId;
          break;
        } catch {
          // Refused or unreachable: try the next, or leave the workspace unconfirmed.
        } finally {
          client.close();
        }
      }
      if (!keys) return { removed: previous, pending };
      pending = await settlePending(tunnel, { ...options }, undefined, pending, {
        route: routeOf(options.profile),
        keys,
        ...(workspaceId ? { workspaceId } : {}),
        credentialId: undefined,
      });
      return { removed: previous, pending };
    } finally {
      await tunnel.close().catch(() => undefined);
    }
  } finally {
    unlock();
  }
}

/** The token in a generation file, if it is the named credential's. */
function readTokenFile(file: string, credentialId: string | undefined): string | undefined {
  try {
    const token = readFileSync(file, "utf8").trim();
    return credentialId !== undefined && credentialIdOf(token) === credentialId ? token : undefined;
  } catch {
    return undefined;
  }
}

const RemoteCredentialsSchema = z.array(
  z.object({ id: z.string(), principal: z.string(), label: z.string().optional(), revokedAt: z.string().optional() }),
);

/**
 * Revoke journaled credentials, but only on the daemon that issued them. That daemon is the one
 * reached over the entry's route and keys (and at its workspace, when known) whose own
 * credential list holds the entry's unique label for the entry's principal (and id, when
 * known): only then is the id it lists revoked. Anything that cannot be proven, is still used
 * by a running delegation, or cannot be revoked stays in the journal, with a warning saying why.
 */
async function settlePending(
  tunnel: SshTunnel,
  options: Pick<EnrollOptions, "remote" | "file" | "warn" | "purpose" | "parentActive">,
  receipts: DelegationReceipts | undefined,
  pending: readonly PendingRevoke[],
  here: {
    route: EnrolledRoute;
    keys: string;
    workspaceId?: string;
    credentialId: string | undefined;
    only?: string;
    /**
     * The label of an issuing request the remote's CLI ran to its end and refused. When the
     * remote's own list then holds nothing under it, nothing was issued and the entry goes.
     */
    refused?: string;
  },
): Promise<PendingRevoke[]> {
  const id = options.remote.id;
  const dir = dirname(options.file);
  const left: PendingRevoke[] = [];
  let listed: z.infer<typeof RemoteCredentialsSchema> | undefined | null;
  const list = async () => {
    if (listed !== undefined) return listed;
    try {
      const result = await execCli(tunnel, remoteCliCommand(options.remote, "auth", "list", "--json"));
      // Also when the ssh user's shell printed lines before it: the issuing whose answer
      // could not be read for the same reason is taken back here.
      listed = result.code === 0 ? RemoteCredentialsSchema.parse(listedJson(result.stdout)) : null;
    } catch {
      listed = null;
    }
    return listed;
  };
  const keep = (entry: PendingRevoke, why: string) => {
    left.push({ ...entry, unresolved: why });
    options.warn?.(
      `The credential ${entry.credentialId ?? `labelled ${entry.label}`} for remote ${id} is not revoked yet: ${why}. It stays in ${pendingRevokeFile(options.file)}; the next enrollment retries, or run \`orrery auth revoke <id>\` on the daemon that issued it and remove the entry.`,
    );
  };
  for (const entry of pending) {
    if (entry.credentialId !== undefined && entry.credentialId === here.credentialId) continue;
    if (here.only !== undefined && entry.label !== here.only) {
      left.push(entry);
      continue;
    }
    if (!sameRoute(entry.route, here.route) || entry.keys !== here.keys) {
      keep(entry, "it was issued over another address or host key than this enrollment reached");
      continue;
    }
    if (entry.workspaceId && here.workspaceId && entry.workspaceId !== here.workspaceId) {
      keep(entry, "it was issued by a daemon at another workspace");
      continue;
    }
    if (entry.workspaceId && !here.workspaceId) {
      keep(entry, "this daemon's workspace could not be confirmed");
      continue;
    }
    const busy =
      entry.credentialId && receipts ? await receipts.inUse(id, options.parentActive, entry.credentialId) : 0;
    if (busy) {
      keep(entry, `${busy} delegation${busy === 1 ? " still uses" : "s still use"} it`);
      continue;
    }
    const credentials = await list();
    if (!credentials) {
      keep(entry, "the daemon's credential list could not be read over ssh");
      continue;
    }
    const matches = credentials.filter(
      (c) =>
        c.label === entry.label &&
        c.principal === entry.principal &&
        (entry.credentialId === undefined || c.id === entry.credentialId),
    );
    // The remote's CLI ran, refused to issue and exited; its own list, read after that, holds
    // nothing under the label. Nothing exists to revoke, so nothing is left behind (#2011).
    if (!matches.length && here.refused === entry.label && entry.credentialId === undefined) continue;
    if (!matches.length) {
      keep(
        entry,
        entry.credentialId
          ? "this daemon does not hold it"
          : "this daemon holds nothing under its label (its issuing request may never have arrived)",
      );
      continue;
    }
    let revoked = true;
    for (const match of matches)
      if (!match.revokedAt)
        revoked =
          (await revokeOver(tunnel, options.remote, match.id).then(
            () => true,
            () => false,
          )) && revoked;
    if (!revoked) {
      keep(entry, "the daemon refused to revoke it");
      continue;
    }
    // Only the exact generation file of this remote and this credential is ever removed.
    if (
      entry.tokenFile &&
      entry.credentialId &&
      entry.tokenFile === tokenFileName(id, entry.credentialId, options.purpose ?? DEFAULT_PURPOSE)
    )
      rmSync(join(dir, entry.tokenFile), { force: true });
  }
  writePendingRevokes(options.file, left);
  return left;
}

/** The grants a credential record may carry outside `permissions` (credentials.ts). */
const EXTRA_GRANT_KEYS = [
  "planPermissions",
  "memoryPermissions",
  "filePermissions",
  "secrets",
  "capabilities",
  "disclosures",
] as const;

const IssuedSchema = z.object({
  token: z.string().regex(/^orca1\.[A-Za-z0-9_-]{12}\.[A-Za-z0-9_-]{43}$/),
  credential: z.looseObject({
    id: z.string().regex(/^[A-Za-z0-9_-]{12}$/),
    principal: z.string(),
    label: z.string().optional(),
    permissions: z.array(z.string()).optional(),
    scope: z.looseObject({}).optional(),
    expiresAt: z.string().optional(),
  }),
});

/**
 * Refusals to issue that the remote's CLI itself gave: it ran to its end and exited non-zero.
 * Only then can its credential list, read afterwards, show that nothing was issued.
 */
const answeredRefusals = new WeakSet<Error>();

/**
 * Whether an issued credential that expires is due for renewal: it has no stated expiry, or the
 * expiry is within the purpose's renewal window. Never for a purpose whose credentials last
 * until revoked.
 */
function renewalDue(previous: Enrollment, lifetimeMs: number | undefined, renewWithinMs: number | undefined): boolean {
  if (lifetimeMs === undefined) return false;
  const expires = previous.expiresAt === undefined ? Number.NaN : Date.parse(previous.expiresAt);
  return !Number.isFinite(expires) || expires - Date.now() <= (renewWithinMs ?? 0);
}

/**
 * A configured remote's CLI on its server. An omitted `serverCommand` keeps its meaning from
 * before 0.8.1, `orrery` (#1207): the config is the user's file, enrollments and bindings record
 * the field as written, and the server need not have been upgraded with this machine. The docs
 * name `orrery` explicitly; nothing falls back from one name to the other.
 */
export function remoteCliCommand(remote: RemoteDaemonSpec, ...args: string[]): string[] {
  return [
    remote.serverCommand ?? LEGACY_SERVER_COMMAND,
    ...args,
    ...(remote.serverConfig ? ["--config", remote.serverConfig] : []),
  ];
}

/** Run the remote's CLI; one installed before the rename has the default CLI only under its old name. */
const execCli = (tunnel: SshTunnel, command: string[]) =>
  withLegacyServerCommand((argv) => tunnel.exec(argv, 60_000))(command);

/**
 * Have the remote's Orrery CLI issue this daemon a credential for `purpose`, from that purpose's
 * preset (delegation: a client credential for exactly `workflows`; another purpose: its own
 * preset, with an expiry), under a label no other credential has, over the verified tunnel. Its
 * output is parsed, never shown or logged; an answer that is not exactly what was asked for is
 * not trusted for anything, and the journal entry's label is what finds the credential later.
 */
async function issueOver(
  tunnel: SshTunnel,
  remote: RemoteDaemonSpec,
  purpose: EnrollmentPurpose,
  request: { principal: string; workflows: readonly string[]; label: string; expiresAt: string | undefined },
): Promise<{ token: string; credentialId: string; expiresAt: string | undefined }> {
  const spec = PURPOSES[purpose];
  const { principal, label } = request;
  const fail = (why: string) =>
    new OrreryError("DELEGATION_REFUSED", `Remote ${remote.id} did not issue a credential: ${why}.`, {
      reason: "credential-missing",
      profile: remote.id,
      ...(purpose === DEFAULT_PURPOSE ? {} : { purpose }),
    });
  const command = remoteCliCommand(
    remote,
    "auth",
    "issue",
    principal,
    "--preset",
    spec.preset,
    ...(spec.scopedToWorkflows ? request.workflows.flatMap((w) => ["--workflow-scope", w]) : []),
    ...(spec.issueArgs ?? []),
    ...(request.expiresAt !== undefined ? ["--expires-at", request.expiresAt] : []),
    "--label",
    label,
    "--json",
  );
  let result;
  try {
    result = await execCli(tunnel, command);
  } catch (error) {
    throw fail(error instanceof TunnelRefusal ? `ssh ${error.code}` : "its command could not be run");
  }
  if (result.code !== 0) {
    const refusal = fail(issueRefusal(purpose, command[0]!, result.code, result.serverLines));
    // 255 is ssh's own: the connection may be lost, and the command still issue.
    if (result.code !== 255) answeredRefusals.add(refusal);
    throw refusal;
  }
  let parsed: z.infer<typeof IssuedSchema>;
  try {
    parsed = IssuedSchema.parse(JSON.parse(result.stdout));
  } catch {
    throw fail("its answer was not a credential");
  }
  if (
    parsed.credential.principal !== principal ||
    parsed.credential.label !== label ||
    credentialIdOf(parsed.token) !== parsed.credential.id ||
    // An expiry was asked for: the credential must carry exactly it.
    (request.expiresAt !== undefined &&
      (parsed.credential.expiresAt === undefined ||
        Date.parse(parsed.credential.expiresAt) !== Date.parse(request.expiresAt)))
  )
    throw fail("it answered with a credential other than the one asked for");
  const issued: IssuedCredential = {
    permissions: parsed.credential.permissions,
    scope: parsed.credential.scope,
    expiresAt: parsed.credential.expiresAt,
    extraGrants: EXTRA_GRANT_KEYS.filter((key) => holdsGrant(parsed.credential[key])),
  };
  const unfit = spec.issued?.(issued);
  if (unfit) throw fail(`${unfit}, so it was not kept`);
  return {
    token: parsed.token,
    credentialId: parsed.credential.id,
    expiresAt: request.expiresAt === undefined ? undefined : new Date(parsed.credential.expiresAt!).toISOString(),
  };
}

/** Whether a record's optional grant key holds anything: an empty list grants nothing. */
function holdsGrant(value: unknown): boolean {
  return value !== undefined && value !== null && !(Array.isArray(value) && value.length === 0);
}

/**
 * Why the remote's `auth issue` exited non-zero, as far as its error lines classify it. The
 * lines themselves are never shown. A purpose with a preset of its own is refused by a release
 * that predates the preset, and by a CLI running without the purpose's flag.
 */
function issueRefusal(purpose: EnrollmentPurpose, cli: string, code: number, serverLines: readonly string[]): string {
  const spec = PURPOSES[purpose];
  if (purpose === DEFAULT_PURPOSE)
    return `\`${cli} auth issue\` exited ${code} (is Orrery installed there, and serverConfig right?)`;
  if (purpose === "coordinator")
    return `\`${cli} auth issue --preset coordinator\` exited ${code} (is a release with the coordinator preset installed there, with the incubating coordinator-remote flag on for its ssh commands, and serverConfig right?)`;
  const said = (pattern: RegExp) => serverLines.some((line) => pattern.test(line));
  const ran = `\`${cli} auth issue --preset ${spec.preset}\` exited ${code} there`;
  if (said(/--preset must be one of/))
    return `${ran}: its Orrery release has no \`${spec.preset}\` preset. Update Orrery on that machine, then enroll again. Nothing was saved here`;
  if (spec.flag !== undefined && said(new RegExp(`'${spec.flag}' flag`)))
    return `${ran}: its CLI runs without the '${spec.flag}' flag, so it does not issue the \`${spec.preset}\` preset. Orrery on that machine needs ${featureTurnOn(spec.flag)}. Then enroll again. Nothing was saved here`;
  return `${ran}. Its Orrery may predate the \`${spec.preset}\` preset${spec.flag !== undefined ? `, or run without the '${spec.flag}' flag` : ""} (or serverConfig is wrong). Nothing was saved here`;
}

async function revokeOver(tunnel: SshTunnel, remote: RemoteDaemonSpec, credentialId: string): Promise<void> {
  // After `--`, an id starting with `-` is never read as an option.
  const result = await execCli(tunnel, [...remoteCliCommand(remote, "auth", "revoke", "--json"), "--", credentialId]);
  if (result.code !== 0) throw new Error("revoke failed");
}
