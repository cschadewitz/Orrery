/**
 * Saved SSH connection profiles for remote daemons (#874), main process only.
 *
 * A profile is nonsecret typed fields (`user@host`, ports, key path, one jump host) and lives in
 * `<dir>/profiles.json`. Beside it, per profile: the pinned host key
 * (`known_hosts/<id>`) and the encrypted daemon credential (`credentials/<id>.credential`,
 * sealed with the OS keychain through `safeStorage`). The renderer sees only
 * `RemoteProfileView`: never the credential, never the pinned key material.
 *
 * The credential sets itself up (#875): the first connect without one has Orrery's command line
 * on the server issue it over the pinned SSH connection (`remote-credentials.ts`), an open
 * connection renews it before it expires, and removing the profile revokes it.
 *
 * Tunnels are shared per profile and reference counted, so a reconnect to the profile that
 * is already on screen reuses the open tunnel instead of starting a second ssh.
 */
import {
  closeSync,
  fsyncSync,
  mkdirSync,
  openSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import type { Duplex } from "node:stream";
import { hostname as osHostname } from "node:os";
import { join } from "node:path";
import { z } from "zod";
import { ServerPathSchema } from "@orrery/protocol";
import {
  ConnectionProfileSchema,
  CredentialSlots,
  CredentialUnreadable,
  DEFAULT_SERVER_COMMAND,
  forgetPin,
  tunnelKeyIdentity,
  pinState,
  profileIdFor,
  SshTunnel,
  TunnelRefusal,
  type ConnectionProfile,
  type RemoteCommand,
  type RemoteResult,
  type SecretCipher,
  type SshTunnelOptions,
  type TunnelState,
  withLegacyServerCommand,
} from "@orrery/protocol/remote-access";
import { discoveredPermissions, OperatorDiscoverySchema } from "@orrery/protocol";
import { CredentialTransportUnavailable, type DaemonTokenSource } from "../client/auth.js";
import { DaemonClient, DaemonClientError } from "../client/daemon-client.js";
import { streamTransport, type StreamTransport } from "../client/stream-transport.js";
import type { HostAgentView, RemoteProfileView } from "../daemon-connection.js";
import {
  HOST_AGENTS,
  hostAgent,
  hostAgentSettings,
  hostAgentsProgram,
  hostAgentStatus,
  HostAgentRefused,
  installHostAgent,
  prepareHostAgent,
  signInHostAgent,
  type HostAgentLoginPrompt,
  type HostAgentPackage,
} from "@orrery/protocol/server-agents";
import { hostRepositories, RepositoryRefused, type HostRepository } from "@orrery/protocol/server-repository";
import { serverTransport } from "@orrery/protocol/server-host";
import {
  copyWorkflowFiles,
  serverRoot,
  WorkflowCopyRefused,
  type WorkflowCopyResult,
  type WorkflowFileCopy,
} from "@orrery/protocol/server-workflows";

/** A refused workflow copy, as the sentence a connection refusal shows. */
const workflowRefusal = (error: unknown): never => {
  throw error instanceof WorkflowCopyRefused ? new ConnectionRefusal(error.message) : error;
};

/** What agent work was checked against when it began (#1236). */
interface AgentTarget {
  profile: ConnectionProfile;
  revision: number;
  keys: string;
}
import { ConnectionRefusal } from "./connection-target.js";
import {
  confirmationCode,
  confirmedResult,
  discoverServer,
  dropDiscovery,
  enrollDiscovered,
  keyFingerprints,
  launcherCommand,
  readSetup,
  serverOs,
  setupInvocation,
  type Discovery,
  type InspectOutcome,
  type SetupOutcome,
} from "@orrery/protocol/server-setup";
import {
  AdvertisedPinRefused,
  readTailnet,
  resolveTailnetBinding,
  tailnetEnabled,
  tailnetHostResolver,
  tailnetLoginOrigins,
  writeAdvertisedPin,
  type ReadTailnetOptions,
  type TailnetRead,
} from "@orrery/protocol/tailnet";
import {
  dropCourier,
  httpsFetch,
  prepareCourier,
  pushCourier,
  type CourierFetch,
  type CourierPackage,
} from "@orrery/protocol/server-courier";
import {
  ATTEMPT_MAY_STILL_ISSUE_MS,
  CredentialRecords,
  CredentialSetupRefusal,
  DEFAULT_CREDENTIAL_POLICY,
  newCredentialLabel,
  credentialRefusal,
  dueForRenewal,
  issueCommand,
  issuedFrom,
  leftBy,
  listCommand,
  principalFor,
  revokeCommand,
  installationId,
  serverKey,
  SignInAttempts,
  classifyFailure,
  tokenCredentialId,
  targetOf,
  newSlotId,
  WORKSPACE_FILES_PERMISSION,
  type CredentialEntry,
  type CredentialRecord,
  type CredentialPolicy,
  type SignInAttempt,
  type IssuedEntry,
  type Issued,
} from "./remote-credentials.js";
import {
  presetReadsWorkspaceFiles,
  replaces,
  execCredentials,
  isList,
  WorkspaceFilesNotes,
  type Grants,
} from "./workspace-files-sign-in.js";

const ProfilesFileSchema = z.object({ version: z.literal(1), profiles: z.array(ConnectionProfileSchema) }).strict();

/**
 * Profiles that sign in as the owner (#1740), whole, in a file of their own beside
 * `profiles.json`. That file keeps the version-1 format every earlier app reads with a strict
 * schema, and holds only the client and read-only profiles, so an older app reads every one
 * of those, never sees an owner profile, and so can neither sign one in nor edit it. A profile
 * listed in both files is a client: one just being made the owner or no longer the owner, or
 * one an older app made under the same id. Owner is only ever the person's current, explicit
 * choice: it takes effect last, and is withdrawn first (`write`). `order` is where each profile
 * sits in the list the person sees.
 */
const OwnerProfilesFileSchema = z
  .object({
    version: z.literal(1),
    profiles: z.array(ConnectionProfileSchema),
    order: z.array(z.string()).max(1024),
  })
  .strict();

/** Write `text` to `file` in one rename, flushed first, so a crash leaves the old or the new. */
function writeDurably(file: string, text: string): void {
  const tmp = `${file}.${process.pid}.tmp`;
  const fd = openSync(tmp, "w", 0o600);
  try {
    writeSync(fd, text);
    fsyncSync(fd);
  } finally {
    closeSync(fd);
  }
  renameSync(tmp, file);
}

/**
 * Where an owner profile's credential record is kept (#1740): under a key of its own, which no
 * profile id can be (`profileIdFor` never makes two dashes in a row), so an older app never
 * signs in with an owner token as a client profile. Its record still parses there, so the
 * older app's sweep keeps the slot it names.
 */
const OWNER_RECORD_SUFFIX = "--owner";
/** The longest profile id whose owner record key still fits a record name. */
const OWNER_ID_MAX = 63 - OWNER_RECORD_SUFFIX.length;

/**
 * The server updater a person entered and approved for a profile (#879): where it is, and the
 * server it was approved on, by the host key its tunnel authenticated and the daemon's
 * workspace. It applies to that server only; a daemon's `hello.deployment` is a hint that must
 * match it.
 */
export const SavedServerUpdaterSchema = z
  .object({
    adapter: ServerPathSchema,
    manifest: ServerPathSchema,
    hostKey: z.string().regex(/^SHA256:[A-Za-z0-9+/=]+$/),
    workspaceId: z.uuid(),
  })
  .strict();
export type SavedServerUpdater = z.infer<typeof SavedServerUpdaterSchema>;
const ApprovalsFileSchema = z
  .object({ version: z.literal(1), approvals: z.record(z.string(), SavedServerUpdaterSchema) })
  .strict();

/** What the connect dialog sends to create or edit a profile. `id` absent creates. */
export const RemoteProfileInputSchema = ConnectionProfileSchema.omit({ id: true })
  .extend({ id: ConnectionProfileSchema.shape.id.optional() })
  .strict();

/** One profile's tunnel and credential, held while a client uses them. */
export interface ProfileLease {
  readonly profile: ConnectionProfile;
  readonly url: string;
  readonly auth: DaemonTokenSource;
  /**
   * The only way the client reaches the daemon: each connection is its own authenticated
   * ssh stream, refused once the lease is released or the profile changed.
   */
  readonly transport: StreamTransport;
  /** The remote refused the forwarded connection just now: ssh works, no daemon listens. */
  remoteRefused(): boolean;
  /**
   * Run one command on the server over this profile's own ssh and follow its lines (#879):
   * through the pins this lease's tunnel sealed, the person's key, no forwards. Refused like
   * `transport` once the lease is released or the profile changed.
   */
  exec(
    command: readonly string[],
    onLine: (stream: "stdout" | "stderr", line: string) => void,
    input?: string,
  ): RemoteCommand;
  /** The server's host key as this tunnel authenticated it (`SHA256:…`), once it has. */
  hostKey(): string | undefined;
  /**
   * The pins this lease's tunnel sealed (`tunnelKeyIdentity`: server, and jump host), which
   * every stream and command of the lease is verified against. Fixed for the lease's life,
   * unlike `hostKey()`, the last key observed; `undefined` once the lease is unusable.
   */
  pinnedKeys(): string | undefined;
  release(): Promise<void>;
}

/**
 * What a pending import was started against. The file picker can stay open for minutes;
 * the credential is written only if the profile is still that one (same revision, same
 * destination), never into a profile that was edited, removed or reset meanwhile.
 */
export interface ProfileTicket {
  readonly id: string;
  readonly revision: number;
  readonly destination: string;
}

interface SharedTunnel {
  tunnel: SshTunnel;
  url: Promise<string>;
  users: number;
  /** Leases that may sign in and renew (`open`), as opposed to only observe (`observe`). */
  signers?: number;
  /** Checks the credential for renewal while a signing lease holds the tunnel open. */
  renewal?: ReturnType<typeof setInterval> | undefined;
}

/**
 * What the daemon made of a credential. `accepted` only on positive proof that the daemon
 * authenticated this credential (see `helloVerdict`). `unproven`: the daemon answered, but
 * nothing shows it authenticated the credential (a daemon that does not authenticate
 * callers ignores the token, say). `unknown`: it could not be asked (no daemon, say).
 */
export type CredentialVerdict = "accepted" | "refused" | "unproven" | "unknown";

/** The daemon's answer, and on acceptance which workspace gave it. */
export interface HelloAnswer {
  verdict: CredentialVerdict;
  workspaceId?: string | undefined;
}

/** `HelloAnswer`, and on acceptance what the credential holds. */
export interface GrantsAnswer extends HelloAnswer {
  grants?: Grants;
}

/** What setting up a profile's server came to (#881), and whether this computer then signed in. */
export interface ServerSetupResult {
  setup: SetupOutcome;
  /** Set when the setup was `ready`: the first connect signed in (#875), or why it did not. */
  signIn?: { ok: true } | { ok: false; message: string };
}

/**
 * What the person confirms before a server is set up (#881 review): read from the server by a
 * read-only inspection, over keys that are shown here before they are ever enrolled.
 */
export interface ServerInspection {
  /** Bound to everything below and the profile's revision: what `setUpServer` takes back. */
  confirmation: string;
  destination: string;
  /** The account the setup will run as, and install for. */
  account: string;
  /** SHA-256 fingerprints of the server's host keys, and the jump host's. */
  fingerprints: { server: string[]; jump?: string[] };
  /** The keys are not pinned for this profile yet: confirming enrolls them. */
  firstUse: boolean;
  /** The keys are the ones the machine's tailnet advertises (#1227): ssh refused any other. */
  advertised?: true;
  version: string;
  root: string;
  /** The version already set up there, if any (then this verifies and repairs it). */
  current: string | null;
  scope: "install-and-sign-in";
}

/** What an inspection came to: something to confirm, or why the server cannot be set up. */
export interface ServerInspectionResult {
  inspection?: ServerInspection;
  outcome: InspectOutcome;
}

/** A confirmation waits this long for the person; then the server is inspected again. */
const CONFIRMATION_MS = 15 * 60_000;

/** What became of the server's credential when its profile was removed. */
export type RevokeOutcome = "revoked" | "not-reached" | "none";

/** A server answer that means the credential is not live there any more: nothing left to revoke or renew. */
function alreadyGone(result: RemoteResult): boolean {
  return result.code !== 0 && result.serverLines.some((line) => /no live credential/.test(line));
}

export interface RemoteProfilesDeps {
  dir: string;
  cipher: SecretCipher;
  sshBinary?: string;
  /** Test seam over `new SshTunnel`. */
  tunnel?: (options: SshTunnelOptions) => SshTunnel;
  /** Test seam (#1236): agent packages instead of the pinned ones. */
  hostAgentPackages?: Readonly<Record<string, readonly HostAgentPackage[]>>;
  /** Tunnel state changes, for the console. Never carries ssh output. */
  onTunnelState?: (profileId: string, state: TunnelState) => void;
  /** Names this computer in the principal of issued credentials. Default: the OS host name. */
  hostname?: string;
  /** Test seam: runs before each credential record write, and may throw to interrupt it. */
  beforeRecordWrite?: (id: string, record: CredentialRecord) => void;
  /** Test seam: runs before each write of a profiles file (#1740), and may throw to interrupt it. */
  beforeProfilesWrite?: (file: "profiles" | "owner-profiles") => void;
  /** Test seam: this installation's id. Default: made once and kept in `<dir>/installation.json`. */
  installationId?: string;
  credentialPolicy?: CredentialPolicy;
  now?: () => number;
  /**
   * A login is waiting for the person to approve it in a browser (Tailscale SSH check mode,
   * #1228): show them `url`. The login waits for the approval, up to the tunnel's limit.
   */
  onLoginApproval?: (profileId: string, url: string) => void;
  /** Test seam: how the courier downloads (#1234). Default: HTTPS from this computer. */
  courierFetch?: CourierFetch;
  /** Test seam over how the local tailnet is read (`@orrery/protocol/tailnet`, #1226). */
  tailnet?: ReadTailnetOptions;
  /** Test seam: the platform the credential slots act for (#1460: Linux asks the keyring asynchronously). */
  platform?: NodeJS.Platform;
  /** Test seam: ask the daemon, over the tunnel's streams, whether it accepts `token`. */
  verify?: (connect: () => Duplex, url: string, token: string, principal?: string) => Promise<HelloAnswer>;
  /** Test seam: as `verify`, and what `token` holds (#2540). */
  verifyGrants?: (connect: () => Duplex, url: string, token: string, principal: string) => Promise<GrantsAnswer>;
}

/** What `renewForFiles` is told about the connection it was asked on (#2540). */
export interface FilesRenewalContext {
  /** `hello.orreryVersion` of the daemon. */
  daemonVersion: string;
  /** Still the same connection, and nothing is changing or updating it. */
  mayGoOn: () => boolean;
  /**
   * The new credential is the profile's now: move what was opened with the one before to it. `false`
   * when that did not work in time, and the old one is then revoked by a later connect.
   */
  handOver: () => Promise<boolean>;
}

/**
 * What came of `renewForFiles`. `held`: the sign-in reads workspace files already. `not-ours`:
 * imported, or nothing on record says that this app issued it. `not-in-preset`: a read-only
 * profile. `not-offered`: this server gives no such credential. `not-now`: something else is going
 * on, or the daemon or the server did not answer; whatever was begun, the next try ends.
 */
export type FilesRenewal = "renewed" | "held" | "not-ours" | "not-in-preset" | "not-offered" | "not-now";

/** The server issued a credential without the permission it was asked for. It is not kept. */
class FilesNotGranted extends Error {
  constructor() {
    super("The server issued a credential that does not read workspace files");
  }
}

/**
 * Ask the daemon, over one of the tunnel's own streams, whether it authenticates `token`.
 * A `hello` answer proves nothing about the token: a daemon that does not authenticate its
 * callers answers it while ignoring the token. Acceptance is `operator.discover` answered
 * for this credential, which a daemon serves only to an authenticated credential: it says
 * `authentication: "credential"`, names the principal the credential was issued to (when
 * `principal` is given), and names the same workspace as the handshake.
 */
export async function helloVerdict(
  connect: () => Duplex,
  url: string,
  token: string,
  principal?: string,
): Promise<HelloAnswer> {
  const { grants: _, ...answer } = await grantsVerdict(connect, url, token, principal);
  return answer;
}

/** `helloVerdict`, and what the same answer says the credential holds. */
export async function grantsVerdict(
  connect: () => Duplex,
  url: string,
  token: string,
  principal?: string,
): Promise<GrantsAnswer> {
  const transport = streamTransport(connect);
  try {
    const client = new DaemonClient(url, transport.fetch, { auth: { read: () => token, refresh: () => false } });
    const hello = await client.hello("orrery-app/sign-in", false);
    if (!hello.methods?.includes("operator.discover")) return { verdict: "unproven" };
    const found = await client.call("operator.discover", {}, OperatorDiscoverySchema, false);
    if (
      found.authentication !== "credential" ||
      (principal !== undefined && found.principalId !== principal) ||
      (hello.identity !== undefined && hello.identity.workspaceId !== found.target.workspaceId)
    )
      return { verdict: "unproven" };
    const { runs, workflows } = found.scope;
    return {
      verdict: "accepted",
      workspaceId: found.target.workspaceId,
      grants: { permissions: discoveredPermissions(found), runs, workflows },
    };
  } catch (error) {
    if (
      error instanceof DaemonClientError &&
      (error.error.code === "AUTH_INVALID" || error.error.code === "AUTH_REQUIRED")
    )
      return { verdict: "refused" };
    return { verdict: "unknown" };
  } finally {
    transport.close();
  }
}

/** A slot holds a credential that could not be read: never a token to send. */
const UNREADABLE = Symbol("unreadable");

export class RemoteProfiles {
  /** Immutable token slots; the record says which one is current, staged or imported. */
  private readonly vault: CredentialSlots;
  /** Before #875 an imported token sat in `credentials/<id>.credential`: moved into the vault on first use. */
  private readonly legacy: CredentialSlots;
  /** The profile's record under the key its sign-in choice keeps it at (`recordKey`). */
  private readonly records: Pick<CredentialRecords, "read" | "write" | "remove" | "referencedSlots">;
  private readonly store: CredentialRecords;
  private readonly tunnels = new Map<string, SharedTunnel>();
  /** One credential setup at a time per profile: concurrent connects share it. */
  private readonly setups = new Map<string, Promise<void>>();
  /** Profiles signing in again for workspace files (#2540). A connect meanwhile waits for it. */
  private readonly renewals = new Map<string, Promise<FilesRenewal>>();
  private readonly filesNotes: WorkspaceFilesNotes;
  /** Bumped whenever a profile's stored credential changes, so leases drop their cached copy. */
  private readonly generations = new Map<string, number>();
  /** Profiles being removed: their revoke is on the way, nothing may connect meanwhile. */
  private readonly removing = new Set<string>();
  /** Profiles whose server is being set up (#881): nothing may connect, edit or remove them meanwhile. */
  private readonly serverSetups = new Set<string>();
  /** Agent work running on a profile's server (#1236), with the tunnels it has open. */
  private readonly agentLeases = new Map<string, Set<SshTunnel>>();
  /** The inspection each profile's confirmation was given for (#881): one at a time, used once. */
  private readonly inspections = new Map<
    string,
    {
      code: string;
      discovery: Discovery;
      account: string;
      root: string;
      current: string | null;
      version: string;
      revision: number;
      until: number;
    }
  >();
  /** Bumped by every edit, removal and pin reset of a profile (in memory: pending work is too). */
  private readonly revisions = new Map<string, number>();
  /** Profiles whose last connect could not read a sign-in it needed (#2378), for showing them. */
  private readonly unread = new Set<string>();
  private closed = false;

  private readonly attempts: SignInAttempts;

  constructor(private readonly deps: RemoteProfilesDeps) {
    this.attempts = new SignInAttempts(deps.dir);
    this.vault = new CredentialSlots(join(deps.dir, "credentials", "vault"), deps.cipher, deps.platform);
    this.legacy = new CredentialSlots(join(deps.dir, "credentials"), deps.cipher, deps.platform);
    const store = new CredentialRecords(join(deps.dir, "credentials"), deps.beforeRecordWrite);
    this.store = store;
    this.records = {
      read: (id) => store.read(this.recordKey(id)),
      write: (id, record) => store.write(this.recordKey(id), record),
      remove: (id) => store.remove(this.recordKey(id)),
      referencedSlots: () => store.referencedSlots(),
    };
    this.filesNotes = new WorkspaceFilesNotes(join(deps.dir, "workspace-files.json"));
    this.sweep();
  }

  private installationNow: string | undefined;
  /** This installation's durable id, which names it in every principal it is issued. */
  private get installation(): string {
    return (this.installationNow ??= this.deps.installationId ?? installationId(this.deps.dir));
  }

  private get policy(): CredentialPolicy {
    return this.deps.credentialPolicy ?? DEFAULT_CREDENTIAL_POLICY;
  }
  private now(): number {
    return (this.deps.now ?? Date.now)();
  }
  private generation(id: string): number {
    return this.generations.get(id) ?? 0;
  }
  private changed(id: string): void {
    this.generations.set(id, this.generation(id) + 1);
    for (const load of this.credentialWatchers.get(id) ?? []) void load();
  }

  /** Linux (#1460): leases that decrypt the profile's credential again whenever its record changes. */
  private readonly credentialWatchers = new Map<string, Set<() => Promise<void>>>();
  private watchCredential(id: string, load: () => Promise<void>): void {
    const watchers = this.credentialWatchers.get(id) ?? new Set();
    watchers.add(load);
    this.credentialWatchers.set(id, watchers);
  }
  private unwatchCredential(id: string, load: () => Promise<void>): void {
    const watchers = this.credentialWatchers.get(id);
    watchers?.delete(load);
    if (watchers?.size === 0) this.credentialWatchers.delete(id);
  }

  /**
   * The profile's record, after moving a token imported before #875 (a bare slot named for
   * the profile) into the vault as an import. The token's sealed bytes are copied into a slot
   * of their own, the record that names it is committed, and only then is the old file
   * deleted. Nothing is decrypted, so this never asks the keyring (#1460): the copy is checked
   * like any slot when a connect reads it.
   */
  private record(id: string): CredentialRecord | undefined {
    const record = this.records.read(id);
    if (record?.current || record?.imported || !this.legacy.has(id)) return record;
    const slot = newSlotId();
    if (!this.legacy.copyTo(id, this.vault, slot)) return record;
    try {
      this.records.write(id, { ...(record ?? { version: 1 as const }), imported: { slot } });
    } catch (error) {
      this.vault.remove(slot);
      throw error;
    }
    this.legacy.remove(id);
    return this.records.read(id);
  }

  /** The token the profile uses now: Orrery's current one, or the person's import. */
  private activeSlot(record: CredentialRecord | undefined): string | undefined {
    const slot = record?.current?.slot ?? record?.imported?.slot;
    return slot && this.vault.has(slot) ? slot : undefined;
  }

  /**
   * A slot's token, or `UNREADABLE` when the keychain is available and did not open it (#2378).
   * Why is not known, so nothing is replaced for it unless the person asks. A keychain that is
   * not available still throws.
   */
  private async readable(slot: string): Promise<string | typeof UNREADABLE | undefined> {
    try {
      return await this.vault.read(slot);
    } catch (error) {
      if (error instanceof CredentialUnreadable) return UNREADABLE;
      throw error;
    }
  }

  /**
   * Seal a token into a new slot of its own. On Linux this waits for the keyring without
   * blocking (#1460), so whoever calls it decides what to do with the slot only after it
   * returns, from the record as it is then.
   */
  private async put(token: string): Promise<string> {
    const slot = newSlotId();
    await this.vault.write(slot, token);
    return slot;
  }

  /**
   * Commit a record, then delete the slots it no longer names; if the commit fails, delete
   * the new slots instead, so the previous record and its slots stay exactly as they were.
   */
  private commit(id: string, next: CredentialRecord | undefined, created: string[] = []): void {
    const before = this.records.read(id);
    try {
      if (next) this.records.write(id, next);
      else this.records.remove(id);
    } catch (error) {
      for (const slot of created) this.vault.remove(slot);
      throw error;
    }
    this.unread.delete(id);
    // The credential a connection signs in with (`activeSlot`).
    if ((before?.current?.slot ?? before?.imported?.slot) !== (next?.current?.slot ?? next?.imported?.slot))
      this.credentialChanges.set(id, (this.credentialChanges.get(id) ?? 0) + 1);
    const kept = new Set([next?.current?.slot, next?.next?.slot, next?.imported?.slot]);
    for (const slot of [before?.current?.slot, before?.next?.slot, before?.imported?.slot])
      if (slot && !kept.has(slot)) this.vault.remove(slot);
    this.changed(id);
  }

  /**
   * Delete vault slots no record names: what an interrupted write left behind. Only when
   * every record could be read: a record that cannot be may name any slot, so then nothing
   * is swept, and what is left over waits for a later start.
   */
  private sweep(): void {
    try {
      const referenced = this.records.referencedSlots();
      if (!referenced) {
        console.warn("Not sweeping unused credential slots: a credential record could not be read");
        return;
      }
      for (const name of readdirSync(join(this.deps.dir, "credentials", "vault"))) {
        const slot = /^([a-z0-9]{20})\.credential$/.exec(name)?.[1];
        if (slot && !referenced.has(slot)) this.vault.remove(slot);
      }
    } catch {
      // No vault yet.
    }
  }
  private tunnelOptions(profile: ConnectionProfile, expectKeys?: string): SshTunnelOptions {
    return {
      profile,
      knownHostsFile: this.pins(profile.id),
      ...(expectKeys !== undefined ? { expectKeys } : {}),
      ...(this.deps.sshBinary ? { sshBinary: this.deps.sshBinary } : {}),
      onState: (state) => this.deps.onTunnelState?.(profile.id, state),
      // A tailnet profile dials its node's current address, read on every connect (#1226).
      ...(profile.tailnet ? { resolveHost: tailnetHostResolver(profile.tailnet, this.deps.tailnet) } : {}),
      // Only a connection to a machine on the tailnet passes an approval page on, and only
      // from the tailnet's control plane (#1228): any other banner stays the server's text.
      ...(profile.tailnet && this.deps.onLoginApproval
        ? {
            onLoginApproval: (url: string) => this.deps.onLoginApproval?.(profile.id, url),
            approvalOrigins: tailnetLoginOrigins(),
          }
        : {}),
    };
  }
  /**
   * `pinnedOnly`: an administrative connection, which never trusts a key on first use.
   * `expectKeys`: it carries nothing unless its sealed pins vouch for exactly these keys.
   */
  private newTunnel(profile: ConnectionProfile, pinnedOnly = false, expectKeys?: string): SshTunnel {
    return (this.deps.tunnel ?? ((options) => new SshTunnel(options)))({
      ...this.tunnelOptions(profile, expectKeys),
      ...(pinnedOnly ? { pinnedOnly: true } : {}),
    });
  }

  private get file(): string {
    return join(this.deps.dir, "profiles.json");
  }
  private get ownerFile(): string {
    return join(this.deps.dir, "owner-profiles.json");
  }
  /** The owner profiles; `readable` false when the file exists but cannot be read or is invalid. */
  private ownerProfiles(): { profiles: ConnectionProfile[]; order: string[]; readable: boolean } {
    let text: string;
    try {
      text = readFileSync(this.ownerFile, "utf8");
    } catch (error) {
      // None yet is certain; anything else is not.
      return { profiles: [], order: [], readable: (error as NodeJS.ErrnoException).code === "ENOENT" };
    }
    try {
      const parsed = OwnerProfilesFileSchema.safeParse(JSON.parse(text));
      if (parsed.success) return { ...parsed.data, readable: true };
    } catch {
      // Invalid below.
    }
    console.warn("Ignoring invalid owner profiles");
    return { profiles: [], order: [], readable: false };
  }

  /** The key the profile's credential record is kept under: its own id, or its owner key. */
  private recordKey(id: string): string {
    return this.get(id)?.owner ? `${id}${OWNER_RECORD_SUFFIX}` : id;
  }

  /**
   * Bring what the profile's other record key holds under the one it uses now (#1740): after
   * the sign-in choice changed, or after an older app signed a profile it saw as a client in
   * under the plain key. Orrery's credentials there go to the list still to revoke; an import
   * comes along if the profile has none here. Nothing in the other record is ever signed in with.
   */
  private absorbOtherRecord(id: string): void {
    const here = this.recordKey(id);
    const otherKey = here === id ? `${id}${OWNER_RECORD_SUFFIX}` : id;
    if (otherKey.length > 63) return;
    const other = this.store.read(otherKey);
    if (!other) return;
    const record = this.record(id);
    const retired = [...(record?.retired ?? []), ...this.retiredWith(other, other.current, other.next)].slice(-64);
    const takeImport = other.imported && !record?.current && !record?.imported;
    const merged: CredentialRecord = {
      ...(record ?? { version: 1 as const }),
      ...(retired.length ? { retired } : {}),
      ...(takeImport ? { imported: other.imported } : {}),
    };
    this.store.write(here, merged);
    this.store.remove(otherKey);
    for (const slot of [other.current?.slot, other.next?.slot, takeImport ? undefined : other.imported?.slot])
      if (slot) this.vault.remove(slot);
    this.changed(id);
  }
  private get approvalsFile(): string {
    return join(this.deps.dir, "server-updaters.json");
  }
  private approvals(): Record<string, SavedServerUpdater> {
    try {
      const parsed = ApprovalsFileSchema.safeParse(JSON.parse(readFileSync(this.approvalsFile, "utf8")));
      if (parsed.success) return parsed.data.approvals;
    } catch {
      // Missing or unreadable: nothing is approved, which only means the app asks again.
    }
    return {};
  }
  private writeApprovals(approvals: Record<string, SavedServerUpdater>): void {
    mkdirSync(this.deps.dir, { recursive: true });
    const tmp = `${this.approvalsFile}.${process.pid}.tmp`;
    writeFileSync(tmp, `${JSON.stringify({ version: 1, approvals }, null, 2)}\n`);
    renameSync(tmp, this.approvalsFile);
  }

  /** The server updater approved for this profile, if any, with the server it was approved on (#879). */
  serverUpdater(id: string): SavedServerUpdater | undefined {
    return this.get(id) ? this.approvals()[id] : undefined;
  }

  /** Record what the person approved. It lasts until the profile points elsewhere or its key is reset. */
  approveServerUpdater(id: string, approval: SavedServerUpdater): void {
    if (!this.get(id)) throw new ConnectionRefusal("That profile no longer exists.");
    const parsed = SavedServerUpdaterSchema.parse(approval);
    this.writeApprovals({ ...this.approvals(), [id]: parsed });
  }

  private forgetServerUpdater(id: string): void {
    const approvals = this.approvals();
    if (!(id in approvals)) return;
    delete approvals[id];
    this.writeApprovals(approvals);
  }

  private pins(id: string): string {
    return join(this.deps.dir, "known_hosts", id);
  }

  private revision(id: string): number {
    return this.revisions.get(id) ?? 0;
  }
  private bump(id: string): void {
    this.revisions.set(id, this.revision(id) + 1);
  }
  /**
   * How often the credential a profile signs in with has changed: imported, reset to
   * automatic sign-in, issued or renewed. A change does not end open leases, so it has its
   * own count rather than a revision bump.
   */
  private readonly credentialChanges = new Map<string, number>();

  /**
   * Rises whenever the profile, its pinned key or the credential it signs in with changes, so
   * a watcher can drop what it learned under the old one (#882). Both counts only rise, so
   * their sum only rises.
   */
  revisionOf(id: string): number {
    return this.revision(id) + (this.credentialChanges.get(id) ?? 0);
  }

  /** Every profile the person sees: the version-1 list, then the owner ones it does not hold. */
  private read(): ConnectionProfile[] {
    const { profiles: plain, readable } = this.readPlain();
    const ids = new Set(plain.map((profile) => profile.id));
    const owner = this.ownerProfiles();
    // An owner profile is the owner only when the version-1 list is known not to hold it: with
    // that list missing or unreadable, an interrupted change back to a client cannot be ruled
    // out, so the owner profiles are not offered at all (fail closed) until it can be read.
    if (!readable && owner.profiles.length) {
      console.warn("Not offering owner profiles: the profile list could not be read");
      return plain;
    }
    // In both files: a client. Owner is never inferred from a profile that matches.
    const owners = owner.profiles
      .filter((profile) => !ids.has(profile.id))
      .map((profile) => ({ ...profile, owner: true as const }));
    const all = [...plain, ...owners];
    const at = new Map(owner.order.map((id, index) => [id, index]));
    return all
      .map((profile, index) => ({ profile, index }))
      .sort((a, b) => (at.get(a.profile.id) ?? a.index) - (at.get(b.profile.id) ?? b.index) || a.index - b.index)
      .map(({ profile }) => profile);
  }

  /**
   * The version-1 list, and whether it was read: `readable` is false for a file that is
   * missing, cannot be read or is invalid, which is never the same as an empty list (#1740).
   */
  private readPlain(): { profiles: ConnectionProfile[]; readable: boolean } {
    let text: string;
    try {
      text = readFileSync(this.file, "utf8");
    } catch {
      return { profiles: [], readable: false };
    }
    try {
      const parsed = ProfilesFileSchema.safeParse(JSON.parse(text));
      // `owner` is never written here; one found here is not a choice anyone made.
      if (parsed.success)
        return { profiles: parsed.data.profiles.map(({ owner: _owner, ...profile }) => profile), readable: true };
    } catch {
      // Fall through: an unreadable file is no profiles, never a crash.
    }
    console.warn("Ignoring invalid remote daemon profiles");
    return { profiles: [], readable: false };
  }

  /**
   * Publish `profiles` across the two files (#1740), each write flushed and renamed in one step.
   * Owner is withdrawn first and granted last, so an interruption at any point leaves a profile
   * whose choice is changing a client:
   * 1. `profiles.json` gets every client profile, plus each profile becoming the owner, still
   *    as a client. A profile no longer the owner is a client from here on.
   * 2. `owner-profiles.json` gets the owner profiles.
   * 3. Only when a profile became the owner: `profiles.json` without it. It is the owner now.
   */
  private write(profiles: ConnectionProfile[]): void {
    mkdirSync(this.deps.dir, { recursive: true });
    const current = this.readPlain();
    const ownerNow = this.ownerProfiles();
    // Never rewrite the inventories from a partial read: the list the person saw left out
    // whatever could not be read, and writing it would drop it, or bring an owner one back.
    if (!ownerNow.readable || (!current.readable && ownerNow.profiles.length))
      throw new ConnectionRefusal(
        `The SSH profile list could not be read, so profiles cannot be changed until it can. Check profiles.json and owner-profiles.json in ${this.deps.dir}.`,
      );
    const before = new Set(current.profiles.map((profile) => profile.id));
    const wasOwner = new Set(ownerNow.profiles.map((profile) => profile.id));
    const plain = profiles.filter((profile) => !profile.owner);
    const owners = profiles.filter((profile) => profile.owner).map(({ owner: _owner, ...profile }) => profile);
    const becoming = owners.filter((profile) => !wasOwner.has(profile.id) || before.has(profile.id));
    const publish = (list: ConnectionProfile[]) => {
      this.deps.beforeProfilesWrite?.("profiles");
      writeDurably(
        this.file,
        `${JSON.stringify({ version: 1, profiles: list.map(({ owner: _o, ...p }) => p) }, null, 2)}\n`,
      );
    };
    publish([...plain, ...becoming]);
    this.deps.beforeProfilesWrite?.("owner-profiles");
    writeDurably(
      this.ownerFile,
      `${JSON.stringify({ version: 1, profiles: owners, order: profiles.map((profile) => profile.id) }, null, 2)}\n`,
    );
    if (becoming.length) publish(plain);
  }

  private view(profile: ConnectionProfile): RemoteProfileView {
    return {
      id: profile.id,
      name: profile.name,
      destination: profile.destination,
      ...(profile.sshPort ? { sshPort: profile.sshPort } : {}),
      ...(profile.identityFile ? { identityFile: profile.identityFile } : {}),
      ...(profile.jump
        ? {
            jump: {
              destination: profile.jump.destination,
              ...(profile.jump.sshPort ? { sshPort: profile.jump.sshPort } : {}),
              ...(profile.jump.identityFile ? { identityFile: profile.jump.identityFile } : {}),
            },
          }
        : {}),
      remotePort: profile.remotePort,
      ...(profile.serverCommand ? { serverCommand: profile.serverCommand } : {}),
      ...(profile.serverConfig ? { serverConfig: profile.serverConfig } : {}),
      ...(profile.readOnly ? { readOnly: true as const } : {}),
      ...(profile.owner ? { owner: true as const } : {}),
      ...(profile.tailnet ? { tailnet: { node: profile.tailnet.node, name: profile.tailnet.name } } : {}),
      hasCredential: this.activeSlot(this.record(profile.id)) !== undefined,
      ...this.credentialView(profile.id),
      ...this.pinView(profile),
    };
  }

  private credentialView(id: string): {
    credentialUnreadable?: true;
    credentialExpiresAt?: string;
    credentialImported?: true;
    pendingRevocations?: number;
  } {
    const record = this.record(id);
    const pending = record?.retired?.length ?? 0;
    const slot = this.activeSlot(record);
    const active = slot !== undefined;
    return {
      ...((active && this.vault.unreadable(slot)) || this.unread.has(id)
        ? { credentialUnreadable: true as const }
        : {}),
      ...(active && record?.imported ? { credentialImported: true as const } : {}),
      ...(active && record?.current?.expiresAt ? { credentialExpiresAt: record.current.expiresAt } : {}),
      ...(pending ? { pendingRevocations: pending } : {}),
    };
  }

  private pinView(profile: ConnectionProfile): { hostKeyPinned: boolean; hostKeyMissing?: true } {
    const states = [
      pinState(this.pins(profile.id)),
      ...(profile.jump ? [pinState(`${this.pins(profile.id)}.jump`)] : []),
    ];
    return {
      hostKeyPinned: states.every((state) => state === "pinned"),
      ...(states.includes("broken") ? { hostKeyMissing: true as const } : {}),
    };
  }

  list(): RemoteProfileView[] {
    return this.read().map((profile) => this.view(profile));
  }

  get(id: string): ConnectionProfile | undefined {
    return this.read().find((profile) => profile.id === id);
  }

  describe(id: string): RemoteProfileView | undefined {
    const profile = this.get(id);
    return profile && this.view(profile);
  }

  /**
   * Create or edit. Pointing a profile at another server forgets its pinned keys and moves
   * its credentials to the list still to revoke; so does changing the server command,
   * workspace config or preset, since the credential was issued under the old ones.
   */
  save(input: unknown): RemoteProfileView {
    const parsed = RemoteProfileInputSchema.safeParse(input);
    if (!parsed.success) throw new ConnectionRefusal(parsed.error.issues[0]?.message ?? "Invalid profile");
    const profiles = this.read();
    const { id: requested, ...fields } = parsed.data;
    if (fields.readOnly && fields.owner)
      throw new ConnectionRefusal("A profile signs in either read only or as the owner, not both.");
    if (fields.tailnet) {
      if (!tailnetEnabled(this.deps.tailnet?.features))
        throw new ConnectionRefusal(
          "Machines from your tailnet are turned off. Turn on Tailnet hosts under Config, App preferences, and restart the app.",
        );
      if (fields.jump)
        throw new ConnectionRefusal("A machine on your tailnet is reached directly, without a jump host.");
    }
    const id = requested ?? profileIdFor(fields.name, new Set(profiles.map((p) => p.id)));
    if (fields.owner && id.length > OWNER_ID_MAX)
      throw new ConnectionRefusal(
        "That profile's id is too long to sign in as the owner. Add it again under a shorter name.",
      );
    const existing = profiles.find((p) => p.id === id);
    if (requested && !existing) throw new ConnectionRefusal("That profile no longer exists.");
    if (existing) this.assertIdle(id, "editing");
    // A server command left empty is the default, saved as such (#1207), except on a profile
    // that already omits it: one saved before 0.8.1, whose server answers to `orrery` and keeps
    // doing so until someone enters another command.
    const keepsLegacy = existing !== undefined && existing.serverCommand === undefined;
    // An edit from a form that does not show the binding keeps it: a tailnet profile never
    // turns into a typed one by accident (#1226).
    const tailnet = fields.tailnet ?? existing?.tailnet;
    if (tailnet && fields.jump)
      throw new ConnectionRefusal("A machine on your tailnet is reached directly, without a jump host.");
    const profile = ConnectionProfileSchema.parse({
      ...fields,
      ...(tailnet ? { tailnet } : {}),
      ...(fields.serverCommand === undefined && !keepsLegacy ? { serverCommand: DEFAULT_SERVER_COMMAND } : {}),
      id,
    });
    if (existing) {
      const otherServer = serverKey(existing) !== serverKey(profile) || existing.remotePort !== profile.remotePort;
      const otherIssue =
        existing.serverCommand !== profile.serverCommand ||
        existing.serverConfig !== profile.serverConfig ||
        Boolean(existing.readOnly) !== Boolean(profile.readOnly) ||
        Boolean(existing.owner) !== Boolean(profile.owner);
      // The old credentials keep where they were issued, so they are revoked there, not here.
      if (otherServer || otherIssue) this.retireCredentials(id, otherServer ? "drop" : "keep");
      if (otherServer) {
        this.forgetPins(id);
        // Another server: what was approved on the old one is not carried over (#879).
        this.forgetServerUpdater(id);
      }
      this.bump(id);
    }
    this.write(existing ? profiles.map((p) => (p.id === id ? profile : p)) : [...profiles, profile]);
    // The sign-in choice changed: what the old record key held, already retired above, moves
    // under the new one, to be revoked from there.
    if (existing && Boolean(existing.owner) !== Boolean(profile.owner)) this.absorbOtherRecord(id);
    return this.view(this.get(id) ?? profile);
  }

  /**
   * Nothing may change a profile while it is connected, signing in, or being removed: each of
   * those runs against the profile as it was when it started.
   */
  private assertIdle(id: string, what: "editing" | "removing" | "importing" | "resetting"): void {
    if (this.removing.has(id)) throw new ConnectionRefusal("That profile is being removed.");
    if (this.serverSetups.has(id)) throw new ConnectionRefusal("That profile's server is being set up.");
    if (this.agentLeases.has(id)) throw new ConnectionRefusal("An agent action is running on that machine.");
    if (this.tunnels.has(id) || this.setups.has(id) || this.renewals.has(id)) {
      const verb = {
        editing: "editing",
        removing: "removing",
        importing: "importing a credential for",
        resetting: "resetting",
      }[what];
      throw new ConnectionRefusal(`Connect to another daemon before ${verb} this profile.`);
    }
  }

  /**
   * Move the profile's Orrery-issued credentials (current and staged) to the list still to
   * revoke, each with where it was issued, and empty the slots. An imported credential is
   * the person's: dropped from the slot only when it no longer fits the profile.
   */
  private retireCredentials(id: string, imported: "drop" | "keep" | "reauthorize"): void {
    const record = this.record(id);
    const retired = this.retiredWith(record, record?.current, record?.next);
    const keep = record?.imported && imported !== "drop" ? record.imported : undefined;
    const importState = keep
      ? { imported: { ...keep, ...(imported === "reauthorize" ? { reauthorize: true as const } : {}) } }
      : {};
    this.commit(
      id,
      retired.length || keep ? { version: 1, ...(retired.length ? { retired } : {}), ...importState } : undefined,
    );
  }

  /** The record's list to revoke, plus these entries, each with where it was issued. */
  private retiredWith(
    record: CredentialRecord | undefined,
    ...entries: (IssuedEntry | undefined)[]
  ): CredentialEntry[] {
    return [
      ...(record?.retired ?? []),
      ...entries
        .filter((entry): entry is IssuedEntry => entry !== undefined)
        .map(({ credentialId, target }) => ({ credentialId, target })),
    ].slice(-64);
  }

  /**
   * Delete the profile, its pinned key and its credential, after revoking every credential
   * Orrery issued for it where it was issued, as far as the pinned server can be reached.
   * Refused while the profile is in use; nothing may edit or connect it meanwhile.
   */
  async remove(id: string): Promise<RevokeOutcome> {
    this.assertIdle(id, "removing");
    const profile = this.get(id);
    if (!profile) return "none";
    this.removing.add(id);
    this.bump(id);
    try {
      // A credential an older app issued under the other record key is revoked too.
      this.absorbOtherRecord(id);
      this.retireCredentials(id, "drop");
      // Through a tunnel sealed with exactly the keys the credentials were issued through.
      const keys = this.hostKeys(profile);
      // Through the CLI each credential records; one recorded under today's name on a server
      // installed before the rename (which has only the old one) falls back to that.
      const run = withLegacyServerCommand(async (command) => {
        const tunnel = this.newTunnel(profile, true, keys);
        if (!isList(command)) return tunnel.runOnce(command);
        try {
          await tunnel.open();
          return await execCredentials(tunnel, command);
        } finally {
          await tunnel.close();
        }
      });
      // What a sign-in that broke off may have left there joins the list to revoke.
      const { unsettled } = await this.settleAttempts(profile, run, keys);
      const left = await this.revokeRetired(profile, run, keys);
      const outcome: RevokeOutcome =
        left?.length || unsettled ? "not-reached" : left === undefined ? "none" : "revoked";
      const profiles = this.read();
      this.commit(id, undefined);
      try {
        this.attempts.forget(id);
      } catch {
        // What stays on record names no profile any more.
      }
      this.legacy.remove(id);
      this.forgetPins(id);
      this.forgetServerUpdater(id);
      this.filesNotes.forget(id);
      this.write(profiles.filter((p) => p.id !== id));
      return outcome;
    } finally {
      this.removing.delete(id);
    }
  }

  /**
   * The first half of setting a profile's machine up (#881): connect without enrolling any
   * key, and inspect the server read-only. What comes back is everything the person confirms:
   * the host keys, the account, the version and what will be done. Nothing on the server or in
   * the profile's pins changes.
   */
  async inspectServer(id: string, options: { version: string; scripts: string }): Promise<ServerInspectionResult> {
    if (this.closed) throw new ConnectionRefusal("The app is closing.");
    this.assertIdle(id, "editing");
    const profile = this.get(id);
    if (!profile) throw new ConnectionRefusal("That profile no longer exists.");
    const revision = this.revision(id);
    this.dropInspection(id);
    this.serverSetups.add(id);
    let discovery: Discovery;
    try {
      const advertised = await this.advertisedKeys(profile);
      discovery = await discoverServer({
        base: this.tunnelOptions(profile),
        tunnel: (tunnelOptions) => (this.deps.tunnel ?? ((o) => new SshTunnel(o)))(tunnelOptions),
        version: options.version,
        scripts: options.scripts,
        ...(advertised ? { advertised: { alias: `orca-${profile.id}`, keys: advertised } } : {}), // rename-keep: the HostKeyAlias tunnelHops pins under
      });
    } finally {
      this.serverSetups.delete(id);
    }
    const { outcome } = discovery;
    if (outcome.kind !== "inspected" || this.revision(id) !== revision || this.closed) {
      dropDiscovery(discovery);
      if (outcome.kind === "inspected")
        throw new ConnectionRefusal("The profile changed while its server was inspected. Try again.");
      return { outcome };
    }
    const { account, root, current } = outcome.inspected;
    const code = confirmationCode({
      profile,
      revision,
      keys: discovery.keys,
      account,
      root,
      current,
      version: options.version,
      scope: "install-and-sign-in",
      ...(discovery.os === "windows" ? { os: discovery.os } : {}),
    });
    this.inspections.set(id, {
      code,
      discovery,
      account,
      root,
      current,
      version: options.version,
      revision,
      until: Date.now() + CONFIRMATION_MS,
    });
    return {
      outcome,
      inspection: {
        confirmation: code,
        destination: profile.destination,
        account,
        fingerprints: keyFingerprints(discovery.keys),
        firstUse: discovery.firstUse,
        ...(discovery.advertised ? { advertised: true as const } : {}),
        version: options.version,
        root,
        current,
        scope: "install-and-sign-in",
        ...(discovery.os === "windows" ? { os: "windows" as const } : {}),
      },
    };
  }

  private dropInspection(id: string): void {
    const pending = this.inspections.get(id);
    this.inspections.delete(id);
    if (pending) dropDiscovery(pending.discovery);
  }

  /**
   * The second half (#881): make the profile's machine a managed Orrery server, or verify and
   * repair one set up before, exactly as the person confirmed `confirmation` (from
   * `inspectServer`, used once). Only then are the inspected keys enrolled; the setup runs over
   * a pinned-only connection that carries nothing unless its pins vouch for exactly those keys,
   * as exactly the confirmed account. It stages the signed server bundle of `version` (the app's
   * own). Once the server is ready, the profile runs the server's managed launcher, and the
   * first connect signs this computer in (#875): the sign-in the confirmation covered. Nothing
   * may connect, edit or remove the profile meanwhile. `scripts`: the directory holding the
   * setup and the managed adapter.
   */
  async setUpServer(
    id: string,
    options: {
      version: string;
      scripts: string;
      confirmation: string;
      /**
       * Carry the signed bundle, cosign and Sigstore's trusted root from this computer instead of
       * having the server download them (#1234): for a host with no internet access. The server
       * still verifies the signature. Only with the `tailnet-hosts` flag on.
       */
      pushBundle?: boolean;
    },
  ): Promise<ServerSetupResult> {
    if (this.closed) throw new ConnectionRefusal("The app is closing.");
    if (options.pushBundle && !tailnetEnabled(this.deps.tailnet?.features))
      throw new ConnectionRefusal(
        "Setting up a server from this computer's copy is turned off. Turn on Tailnet hosts under Config, App preferences, and restart the app.",
      );
    this.assertIdle(id, "editing");
    const profile = this.get(id);
    if (!profile) throw new ConnectionRefusal("That profile no longer exists.");
    const pending = this.inspections.get(id);
    const revision = this.revision(id);
    // Used once, whatever comes of it.
    this.inspections.delete(id);
    if (
      !pending ||
      pending.code !== options.confirmation ||
      pending.revision !== revision ||
      pending.version !== options.version ||
      Date.now() > pending.until
    ) {
      if (pending) dropDiscovery(pending.discovery);
      throw new ConnectionRefusal("That confirmation is not current. Check the server again, then confirm.");
    }
    // Held from here, before anything is awaited, so no agent action (or anything else
    // `assertIdle` guards) starts while the bundle is fetched; released on every way out.
    this.serverSetups.add(id);
    const { os } = pending.discovery;
    let courier: CourierPackage | undefined;
    try {
      // Checked before anything is gathered: the command is built again with the scratch directory.
      setupInvocation(os, options.scripts, options.version, profile.remotePort, pending);
      // Everything the server would download, fetched and checked here before it is enrolled.
      if (options.pushBundle)
        courier = await prepareCourier({
          version: options.version,
          os,
          cacheDir: join(this.deps.dir, "courier"),
          ...(this.deps.courierFetch ? { fetch: this.deps.courierFetch } : {}),
        });
    } catch (error) {
      this.serverSetups.delete(id);
      dropDiscovery(pending.discovery);
      throw error;
    }
    let setup: SetupOutcome;
    try {
      if (this.revision(id) !== revision || this.closed) {
        dropDiscovery(pending.discovery);
        throw new ConnectionRefusal("The profile changed while the server bundle was fetched. Check it again.");
      }
      enrollDiscovered(pending.discovery, this.pins(id), profile.jump !== undefined);
      const tunnel = this.newTunnel(profile, true, pending.discovery.keys);
      try {
        await tunnel.open();
        const scratch = courier ? await pushCourier(tunnel, courier, os) : undefined;
        try {
          const run = setupInvocation(os, options.scripts, options.version, profile.remotePort, pending, scratch?.path);
          // Only the setup that was confirmed counts: what the server reports must match it.
          setup = confirmedResult(
            readSetup(await tunnel.exec(run.command, run.timeoutMs, run.input)),
            { version: options.version, port: profile.remotePort, account: pending.account, root: pending.root },
            os,
          );
        } finally {
          if (scratch) await dropCourier(tunnel, scratch);
        }
      } finally {
        await tunnel.close();
      }
    } finally {
      this.serverSetups.delete(id);
    }
    if (setup.kind !== "ready") return { setup };
    if (this.revision(id) !== revision || this.closed)
      throw new ConnectionRefusal("The profile changed while its server was set up. Set it up again.");
    // Still pinned to exactly the confirmed keys: what signs in is the server that was set up.
    if (this.hostKeys(profile) !== pending.discovery.keys)
      throw new ConnectionRefusal(
        "The profile's pinned host keys changed while its server was set up. Set it up again.",
      );
    // Repointed only at a launcher derived here from the confirmed directory (confirmedResult
    // checked it: today's, or the one a server set up before the rename keeps), on the same
    // server and port (so the verified pins stay). The managed launcher passes the server's
    // config itself, so the profile names none.
    const latest = this.get(id)!;
    // On Linux the launcher the setup reported (one of managedLaunchers); a Windows server is
    // set up only under today's names, written as a server command.
    const launcher = os === "linux" ? setup.command : launcherCommand(pending.root, os);
    // Inspection refuses a directory no server command can name, so this is never reached.
    if (launcher === undefined) throw new ConnectionRefusal(`Orrery cannot run a server from ${pending.root} yet.`);
    if (latest.serverCommand !== launcher || latest.serverConfig !== undefined) {
      const { serverConfig: _config, ...rest } = latest;
      this.save({ ...rest, serverCommand: launcher });
      if (this.hostKeys(profile) !== pending.discovery.keys)
        throw new ConnectionRefusal("The profile's pinned host keys changed while its server was set up.");
    }
    try {
      await (await this.open(id)).release();
      return { setup, signIn: { ok: true } };
    } catch (error) {
      return { setup, signIn: { ok: false, message: error instanceof Error ? error.message : String(error) } };
    }
  }

  /**
   * The agents on the profile's managed server (#1236): each one this Orrery pins, whether that
   * exact install is there and whether it is signed in. Over a pinned-only connection; only with
   * the `tailnet-hosts` flag on.
   */
  async hostAgents(id: string, scripts: string): Promise<HostAgentView[]> {
    return this.agentWork(id, async (target) => {
      const found = await this.withAgentTunnel(target, async (tunnel) =>
        hostAgentStatus(tunnel, hostAgentsProgram(scripts, await serverOs(tunnel))),
      );
      return Object.values(HOST_AGENTS).map((agent): HostAgentView => {
        const status = found.find((item) => item.agent === agent.id);
        return {
          agent: agent.id,
          name: agent.name,
          version: agent.version,
          installed: status?.versions.includes(agent.version) ?? false,
          signedIn: status?.signedIn ?? "unknown",
          ...(status?.problem ? { problem: status.problem } : {}),
          signIn: agent.signIn,
          ...(status?.signInCommand ? { signInCommand: status.signInCommand } : {}),
          ...(status?.entry ? { entry: status.entry } : {}),
        };
      });
    });
  }

  /**
   * The repositories pushes put on the profile's managed server (#1235), each with a checkout a
   * daemon there can work in. Read over a pinned-only connection, changing nothing; only with
   * the `tailnet-hosts` flag on.
   */
  async hostRepositories(id: string): Promise<HostRepository[]> {
    return this.agentWork(id, (target) =>
      this.withAgentTunnel(target, (tunnel) =>
        serverTransport(tunnel)
          .then(hostRepositories)
          .catch((error: unknown) => {
            throw error instanceof RepositoryRefused ? new ConnectionRefusal(error.message) : error;
          }),
      ),
    );
  }

  /**
   * The profile's managed server root (#1235), where copied workflows go. Read over a
   * pinned-only connection, changing nothing; only with the `tailnet-hosts` flag on.
   */
  async workflowServerRoot(id: string): Promise<string> {
    return this.agentWork(id, (target) =>
      this.withAgentTunnel(target, (tunnel) => serverTransport(tunnel).then(serverRoot).catch(workflowRefusal)),
    );
  }

  /**
   * Put workflow and template files on the profile's managed server under `copied/` (#1235),
   * over a pinned-only connection, never over a different file; only with `tailnet-hosts` on.
   */
  async copyWorkflowFiles(id: string, files: WorkflowFileCopy[]): Promise<WorkflowCopyResult> {
    return this.agentWork(id, (target) =>
      this.withAgentTunnel(target, (tunnel) =>
        serverTransport(tunnel)
          .then((transport) => copyWorkflowFiles(transport, files))
          .catch(workflowRefusal),
      ),
    );
  }

  /**
   * Install the agent's pinned packages on the profile's managed server from this computer
   * (#1236), and return the server config that runs it. Nothing is fetched or cached unless the
   * profile may take it, and the install goes only to the machine the profile named, with the
   * host keys it had, when the fetch began.
   */
  async installHostAgent(id: string, agentId: string, scripts: string): Promise<{ settings: string }> {
    const agent = this.knownAgent(agentId);
    return this.agentWork(id, async (target) => {
      // Which build it takes, asked of the machine before anything is fetched.
      const os = await this.withAgentTunnel(target, (tunnel) => serverOs(tunnel));
      const program = hostAgentsProgram(scripts, os);
      const prepared = await prepareHostAgent(agent.id, {
        os,
        cacheDir: join(this.deps.dir, "courier", "agents"),
        fetch: this.deps.courierFetch ?? httpsFetch,
        ...(this.deps.hostAgentPackages?.[agent.id] ? { packages: this.deps.hostAgentPackages[agent.id] } : {}),
      }).catch((error: unknown) => {
        throw error instanceof HostAgentRefused ? new ConnectionRefusal(error.message) : error;
      });
      try {
        return await this.withAgentTunnel(target, async (tunnel) => ({
          settings: hostAgentSettings(await installHostAgent(tunnel, prepared, program)),
        }));
      } finally {
        rmSync(prepared.dir, { recursive: true, force: true });
      }
    });
  }

  /**
   * Sign the agent in on the profile's managed server with its own device code (#1236).
   * `onPrompt` gets the sign-in page and code to show; the credential stays on the server.
   * `signal` ends the sign-in there.
   */
  async signInHostAgent(
    id: string,
    agentId: string,
    scripts: string,
    onPrompt: (prompt: HostAgentLoginPrompt) => void,
    signal?: AbortSignal,
  ): Promise<void> {
    const agent = this.signInOffered(agentId);
    await this.agentWork(id, (target) =>
      this.withAgentTunnel(target, async (tunnel) =>
        signInHostAgent(
          (command, onLine, input) => tunnel.execStreaming(command, onLine, input),
          agent.id,
          hostAgentsProgram(scripts, await serverOs(tunnel)),
          onPrompt,
          undefined,
          signal,
        ),
      ),
    );
  }

  /**
   * The agent, if Orrery offers its sign-in: refused before any connection or prompt for one the
   * person signs in themselves (Claude Code).
   */
  signInOffered(agentId: string) {
    const agent = this.knownAgent(agentId);
    if (agent.signIn === "yourself")
      throw new ConnectionRefusal(`Orrery does not sign ${agent.name} in. Sign it in on that machine yourself.`);
    return agent;
  }

  private knownAgent(agentId: string) {
    try {
      return hostAgent(agentId);
    } catch (error) {
      throw new ConnectionRefusal(error instanceof Error ? error.message : "Unknown agent.");
    }
  }

  /**
   * Agent work on one profile's server, as a lease the profile's lifecycle sees: while it runs,
   * the profile cannot be edited, removed, reset or set up (`assertIdle`), and a second agent
   * action on it is refused. Everything is checked before any work: the flag, the profile, a
   * pinned host key. `work` gets the target as it was then: the profile, its revision and keys.
   */
  private async agentWork<T>(id: string, work: (target: AgentTarget) => Promise<T>): Promise<T> {
    if (this.closed) throw new ConnectionRefusal("The app is closing.");
    if (!tailnetEnabled(this.deps.tailnet?.features))
      throw new ConnectionRefusal(
        "Agents on a server are turned off. Turn on Tailnet hosts under Config, App preferences, and restart the app.",
      );
    if (this.removing.has(id)) throw new ConnectionRefusal("That profile is being removed.");
    if (this.serverSetups.has(id)) throw new ConnectionRefusal("That profile's server is being set up.");
    if (this.agentLeases.has(id)) throw new ConnectionRefusal("Another agent action is running on that machine.");
    const profile = this.get(id);
    if (!profile) throw new ConnectionRefusal("That profile no longer exists.");
    if (pinState(this.pins(id)) !== "pinned")
      throw new ConnectionRefusal("Set up the Orrery server on this machine first.");
    const target: AgentTarget = { profile, revision: this.revision(id), keys: this.hostKeys(profile) };
    this.agentLeases.set(id, new Set());
    try {
      return await work(target);
    } finally {
      this.agentLeases.delete(id);
    }
  }

  /**
   * One pinned-only connection for agent work, only to the target as it was when the work began:
   * the same profile revision, carrying nothing unless its pins vouch for the same host keys.
   * Closed with the work, or when the app closes.
   */
  private async withAgentTunnel<T>(target: AgentTarget, work: (tunnel: SshTunnel) => Promise<T>): Promise<T> {
    const id = target.profile.id;
    const lease = this.agentLeases.get(id);
    if (this.closed || !lease || this.revision(id) !== target.revision || this.hostKeys(target.profile) !== target.keys)
      throw new ConnectionRefusal("The profile changed while the agent was being prepared. Nothing was installed.");
    const tunnel = this.newTunnel(target.profile, true, target.keys);
    lease.add(tunnel);
    try {
      await tunnel.open();
      return await work(tunnel);
    } catch (error) {
      if (error instanceof HostAgentRefused) throw new ConnectionRefusal(error.message);
      throw error;
    } finally {
      lease.delete(tunnel);
      await tunnel.close();
    }
  }

  /** Pin what an import is about to be for, before anything slow (a file picker) runs. */
  ticket(id: string): ProfileTicket {
    const profile = this.get(id);
    if (!profile) throw new ConnectionRefusal("That profile no longer exists.");
    return { id, revision: this.revision(id), destination: profile.destination };
  }

  /**
   * Store a credential for the profile. The token is validated and sealed; it is never
   * returned. With a ticket, refused unless the profile is still the one the ticket names.
   * A credential Orrery had issued moves to the list still to revoke; the import is never
   * renewed, replaced or revoked by Orrery.
   */
  async importCredential(id: string, token: string, ticket?: ProfileTicket): Promise<RemoteProfileView> {
    const pinned = ticket ?? this.ticket(id);
    const profile = this.importable(id, pinned);
    // The import gets a slot of its own, and becomes the profile's credential in one record
    // commit, which also moves what Orrery had issued to the list still to revoke. Interrupted
    // before that commit, the previous credential and record stand as they were.
    let slot: string;
    try {
      slot = await this.put(token);
    } catch (error) {
      throw new ConnectionRefusal(error instanceof Error ? error.message : "The credential could not be stored.");
    }
    // Sealing can wait on the keyring's prompt (#1460): everything is checked again, and the
    // record read, decided on and committed below in one step, from the profile as it is now.
    try {
      this.importable(id, pinned);
    } catch (error) {
      this.vault.remove(slot);
      throw error;
    }
    const record = this.record(id);
    const retired = this.retiredWith(record, record?.current, record?.next);
    try {
      this.commit(id, { version: 1, ...(retired.length ? { retired } : {}), imported: { slot } }, [slot]);
    } catch {
      throw new ConnectionRefusal("The credential could not be stored.");
    }
    return this.view(profile);
  }

  /**
   * Refuse an import before a file is picked (#1741): a profile that is connected, signing
   * in, being set up or removed would refuse the write after the pick.
   */
  checkImportable(ticket: ProfileTicket): void {
    this.importable(ticket.id, ticket);
  }

  /** The profile an import may still be written into: the one `ticket` names, and idle. */
  private importable(id: string, ticket: ProfileTicket): ConnectionProfile {
    const profile = this.get(id);
    if (!profile) throw new ConnectionRefusal("That profile no longer exists.");
    if (ticket.id !== id || ticket.revision !== this.revision(id) || ticket.destination !== profile.destination)
      throw new ConnectionRefusal("The profile changed while the credential was being chosen. Import it again.");
    this.assertIdle(id, "importing");
    return profile;
  }

  /** Drop an imported credential, so the next connect signs in automatically. */
  useAutomaticSignIn(id: string): RemoteProfileView {
    const profile = this.get(id);
    if (!profile) throw new ConnectionRefusal("That profile no longer exists.");
    this.assertIdle(id, "resetting");
    const record = this.record(id);
    if (record?.imported) {
      const { imported: _dropped, ...rest } = record;
      this.commit(id, rest.retired?.length || rest.next ? rest : undefined);
    }
    return this.view(profile);
  }

  /**
   * For a server whose key changed on purpose, or a pin that went missing: the next connect
   * pins whatever it presents. Refused while a tunnel of the profile is starting or open,
   * or while it is being removed, so nothing in flight can enroll a key the person did not
   * ask to reset for.
   */
  forgetHostKey(id: string): void {
    if (!/^[a-z0-9][a-z0-9-]{0,62}$/.test(id)) throw new ConnectionRefusal("Invalid profile");
    if (this.removing.has(id)) throw new ConnectionRefusal("That profile is being removed.");
    if (this.agentLeases.has(id)) throw new ConnectionRefusal("An agent action is running on that machine.");
    const shared = this.tunnels.get(id);
    if (
      this.setups.has(id) ||
      this.renewals.has(id) ||
      this.serverSetups.has(id) ||
      (shared && shared.tunnel.state.phase !== "failed" && shared.tunnel.state.phase !== "closed")
    )
      throw new ConnectionRefusal("Connect to another daemon before forgetting this profile's host key.");
    this.bump(id);
    // The credentials belong to the server behind the old key: never sent to whatever
    // answers under a new one. Orrery's go on the list to revoke (through the old key only);
    // an import waits for the person to authorize it again.
    this.retireCredentials(id, "reauthorize");
    this.forgetPins(id);
    // Another key may be another server: what was approved on the old one is not carried over.
    this.forgetServerUpdater(id);
  }

  /**
   * The machines on this computer's tailnet (#1226), for Add a machine and Add profile. Hidden
   * (`off`, `absent`, …) unless the `tailnet-hosts` flag is on and Tailscale is running here.
   */
  tailnetMachines(): Promise<TailnetRead> {
    return readTailnet(this.deps.tailnet);
  }

  /**
   * Pin a tailnet profile's host keys from what its node advertises (#1227), instead of a
   * fingerprint the person checks by hand. Only into a profile with no pin yet; a node that
   * advertises none (no Tailscale SSH, a Windows machine) keeps the ordinary confirm flow.
   * Returns whether it pinned.
   */
  async pinFromTailnet(id: string): Promise<boolean> {
    const profile = this.get(id);
    if (!profile?.tailnet) throw new ConnectionRefusal("That profile is not a machine on your tailnet.");
    this.assertIdle(id, "resetting");
    const read = await this.tailnetMachines();
    if (read.state !== "running") throw new ConnectionRefusal("Tailscale is not running on this computer.");
    const resolved = resolveTailnetBinding(read.snapshot, profile.tailnet);
    if (!resolved.ok) throw new ConnectionRefusal(resolved.message);
    if (!resolved.peer.sshHostKeys.length) return false;
    // The profile may have changed or connected while the tailnet was read.
    this.assertIdle(id, "resetting");
    if (JSON.stringify(this.get(id)?.tailnet) !== JSON.stringify(profile.tailnet))
      throw new ConnectionRefusal("That profile changed; try again.");
    try {
      // The person asked for this profile to be pinned from the tailnet (Add a machine, #1227).
      writeAdvertisedPin(this.pins(id), `orca-${id}`, resolved.peer, { source: "tailnet-advertised" }); // rename-keep: the HostKeyAlias tunnelHops pins under
    } catch (error) {
      if (error instanceof AdvertisedPinRefused) throw new ConnectionRefusal(error.message);
      throw error;
    }
    this.bump(id);
    return true;
  }

  /**
   * The host keys a tailnet profile's node advertises (#1227), for an inspection to check the
   * server against strictly. None for any other profile, or a node that advertises none.
   */
  private async advertisedKeys(profile: ConnectionProfile): Promise<string[] | undefined> {
    if (!profile.tailnet) return undefined;
    const read = await this.tailnetMachines();
    if (read.state !== "running") return undefined;
    const resolved = resolveTailnetBinding(read.snapshot, profile.tailnet);
    // A machine shared in from another tailnet is vouched for by that tailnet, not yours.
    return resolved.ok && resolved.peer.sshHostKeys.length && !resolved.peer.sharedIn
      ? resolved.peer.sshHostKeys
      : undefined;
  }

  /** The host keys the profile's pins vouch for now (server, and jump host). */
  private hostKeys(profile: ConnectionProfile): string {
    return tunnelKeyIdentity(this.pins(profile.id), profile.jump !== undefined);
  }

  private forgetPins(id: string): void {
    forgetPin(this.pins(id));
    forgetPin(`${this.pins(id)}.jump`);
  }

  /**
   * Open (or share) the profile's tunnel and hand out its credential source. `signInAgain` is the
   * person's explicit choice to replace a sign-in that could not be read (#2378), for this
   * connect only; without it such a sign-in is refused and nothing is issued or revoked for it.
   */
  open(id: string, options: { signInAgain?: boolean } = {}): Promise<ProfileLease> {
    return this.lease(id, "sign-in", options.signInAgain === true);
  }

  /**
   * A lease for watching only (#882): the credential the profile already has, over host keys
   * already pinned. It never issues, renews, replaces or revokes a credential, never pins a
   * key on first use and never moves a legacy token, so watching a machine changes nothing
   * on disk or on the server. A profile with no credential yet is refused: focusing it once
   * signs in.
   */
  observe(id: string): Promise<ProfileLease> {
    return this.lease(id, "observe");
  }

  private async lease(id: string, mode: "sign-in" | "observe", signInAgain = false): Promise<ProfileLease> {
    if (this.closed) throw new ConnectionRefusal("The app is closing.");
    const profile = this.get(id);
    if (!profile) throw new ConnectionRefusal("That profile no longer exists.");
    if (this.removing.has(id)) throw new ConnectionRefusal("That profile is being removed.");
    if (this.serverSetups.has(id)) throw new ConnectionRefusal("That profile's server is being set up.");
    let shared = this.tunnels.get(id);
    if (!shared || shared.tunnel.state.phase === "failed" || shared.tunnel.state.phase === "closed") {
      const tunnel = this.newTunnel(profile, mode === "observe");
      shared = { tunnel, url: tunnel.open(), users: 0 };
      this.tunnels.set(id, shared);
    }
    const current = shared;
    current.users += 1;
    const revision = this.revision(id);
    let url: string;
    try {
      url = await current.url;
      // Sign in: issue, renew or replace the credential as needed, before anyone uses it.
      if (mode === "sign-in" && this.revision(id) === revision)
        await this.ensureCredential(id, current, url, signInAgain);
      if (mode === "observe") {
        const slot = this.activeSlot(this.records.read(id));
        if (!slot)
          throw new ConnectionRefusal("Not signed in yet. Focus this machine once to sign in; watching never does.");
        if ((await this.readable(slot)) === UNREADABLE)
          throw new ConnectionRefusal(
            "The saved sign-in could not be read from this computer's keychain. Focus this machine once to retry or sign in again; watching never does.",
          );
      }
    } catch (error) {
      await this.releaseTunnel(id, current);
      throw error;
    }
    // Nothing that started before an edit, removal or pin reset may finish after it.
    if (this.revision(id) !== revision) {
      await this.releaseTunnel(id, current);
      throw new ConnectionRefusal("The profile changed while connecting. Connect again.");
    }
    if (mode === "sign-in") {
      current.signers = (current.signers ?? 0) + 1;
      this.watchRenewal(id, current, url);
    }
    let released = false;
    let cached: string | undefined;
    let cachedKeys: string | undefined;
    let cachedGeneration = -1;
    // Linux (#1460): what reading the slot last threw, for the generation it was read at.
    let cachedError: { generation: number; error: unknown } | undefined;
    // The keys this tunnel sealed: every stream of this lease is verified against them, and
    // they cannot change while the tunnel lives.
    const sealed = current.tunnel.pinnedKeys;
    // Whatever the record names as the profile's credential now, from its own slot, with the
    // keys it is bound to.
    const source = () => {
      const record = mode === "observe" ? this.records.read(id) : this.record(id);
      const slot = this.activeSlot(record);
      return { slot, keys: record?.current ? record.current.target.hostKeys : record?.imported?.hostKeys };
    };
    // On Linux the slot is decrypted without blocking (#1460), ahead of the daemon client's
    // synchronous `read`: once before the lease is handed out, and again each time the
    // record changes. A read in between finds no token for the current record and is refused
    // as an unreachable daemon, never answered with the credential a renewal replaced.
    // One load at a time. It is stored before it runs and cleared only after it settled, and
    // only if it is still the stored one, so a load that finds no slot or fails before its first
    // await can never be left behind as the answer to every later change (#1460 review).
    let loading: Promise<void> | undefined;
    let loads = 0;
    const loadOnce = async (run: number): Promise<void> => {
      // Start on a later tick: nothing below runs before `loading` holds this load.
      await Promise.resolve();
      try {
        for (;;) {
          const generation = this.generation(id);
          let token: string | undefined;
          let keys: string | undefined;
          try {
            const found = source();
            keys = found.keys;
            token = found.slot ? await this.vault.read(found.slot) : undefined;
          } catch (error) {
            if (this.generation(id) !== generation) continue;
            cachedError = { generation, error };
            cachedGeneration = -1;
            return;
          }
          if (this.generation(id) !== generation) continue;
          cached = token;
          cachedKeys = keys;
          cachedGeneration = generation;
          cachedError = undefined;
          return;
        }
      } finally {
        // Cleared in the same step as the last check of the record, so any later change starts
        // a new load.
        if (loads === run) loading = undefined;
      }
    };
    const load = (): Promise<void> => {
      if (loading) return loading;
      loads += 1;
      loading = loadOnce(loads);
      return loading;
    };
    const asynchronous = this.vault.asynchronous;
    if (asynchronous) {
      await load();
      this.watchCredential(id, load);
    }
    // Nothing of this lease outlives its release or a change to the profile.
    const usable = () => !released && this.revision(id) === revision && sealed !== undefined;
    const transport = streamTransport(() => {
      if (!usable() || current.tunnel.pinnedKeys !== sealed) throw new CredentialTransportUnavailable();
      return current.tunnel.connect();
    });
    return {
      profile,
      url,
      // The credential only ever travels on `transport`: every connection is its own
      // authenticated ssh stream, so it goes to the pinned server or nowhere. Reads stop
      // once the tunnel has failed for good, the lease is released or the profile changed.
      auth: {
        read: () => {
          const phase = current.tunnel.state.phase;
          if (!usable() || phase === "failed" || phase === "closed") throw new CredentialTransportUnavailable();
          // A renewal replaces the credential: read the new one, never the revoked one.
          if (cachedGeneration !== this.generation(id)) {
            if (asynchronous) {
              if (cachedError?.generation === this.generation(id)) throw cachedError.error;
              void load();
              throw new CredentialTransportUnavailable();
            }
            const { slot, keys } = source();
            cached = slot ? this.vault.readSync(slot) : undefined;
            cachedKeys = keys;
            cachedGeneration = this.generation(id);
          }
          // Sent only on streams verified against the keys it is bound to. An import not yet
          // bound (never accepted by a daemon) goes where the person imported it for.
          if (cached !== undefined && cachedKeys !== undefined && cachedKeys !== sealed)
            throw new CredentialTransportUnavailable();
          return cached;
        },
        refresh: () => {
          // Linux: the slot was decrypted for this very record, so a re-read gives the same
          // token; a changed record is read again by `read` itself.
          if (asynchronous) return false;
          cachedGeneration = -1;
          return true;
        },
      },
      transport,
      remoteRefused: () => current.tunnel.remoteRefused(),
      exec: (command, onLine, input) => {
        // Through the pins this lease's tunnel sealed, like every stream of it.
        if (!usable() || current.tunnel.pinnedKeys !== sealed) throw new TunnelRefusal("closed");
        return current.tunnel.execStreaming(command, onLine, input);
      },
      hostKey: () => current.tunnel.hostKeyFingerprint,
      pinnedKeys: () => (usable() && current.tunnel.pinnedKeys === sealed ? sealed : undefined),
      release: async () => {
        if (released) return;
        released = true;
        this.unwatchCredential(id, load);
        transport.close();
        // Renewal belongs to signing leases: a tunnel only observed renews nothing.
        if (mode === "sign-in") {
          current.signers = (current.signers ?? 1) - 1;
          if (current.signers === 0 && current.renewal) {
            clearInterval(current.renewal);
            current.renewal = undefined;
          }
        }
        await this.releaseTunnel(id, current);
      },
    };
  }

  /**
   * Stop opening a tunnel that one caller alone waits for (#2679): its open is refused. One that is
   * open, or that somebody else shares, is left as it is.
   */
  async abandon(id: string): Promise<void> {
    const shared = this.tunnels.get(id);
    if (shared?.users === 1 && shared.tunnel.state.phase === "starting") await shared.tunnel.close();
  }

  private async releaseTunnel(id: string, shared: SharedTunnel): Promise<void> {
    shared.users -= 1;
    if (shared.users > 0) return;
    if (this.tunnels.get(id) === shared) this.tunnels.delete(id);
    if (shared.renewal) clearInterval(shared.renewal);
    await shared.tunnel.close();
  }

  /** Quit: stop every tunnel. */
  async close(): Promise<void> {
    this.closed = true;
    for (const id of [...this.inspections.keys()]) this.dropInspection(id);
    const all = [...this.tunnels.values()];
    this.tunnels.clear();
    for (const shared of all) if (shared.renewal) clearInterval(shared.renewal);
    const agentTunnels = [...this.agentLeases.values()].flatMap((lease) => [...lease]);
    await Promise.all([...all.map((shared) => shared.tunnel.close()), ...agentTunnels.map((tunnel) => tunnel.close())]);
  }

  /** While the tunnel is open, renew its credential when it comes due. */
  private watchRenewal(id: string, shared: SharedTunnel, url: string): void {
    if (shared.renewal) return;
    shared.renewal = setInterval(() => {
      const current = this.record(id)?.current;
      if (!current || !dueForRenewal(current, this.policy, this.now())) return;
      if (shared.tunnel.state.phase !== "open") return;
      this.ensureCredential(id, shared, url).catch(() => {
        // Never the server's output: the next check, or the next connect, tries again.
        console.warn(`The credential of SSH profile ${id} could not be renewed yet`);
      });
    }, this.policy.checkEveryMs);
    shared.renewal.unref?.();
  }

  /** Concurrent connects of one profile share a single setup, so the server issues one credential. */
  private ensureCredential(id: string, shared: SharedTunnel, url: string, signInAgain = false): Promise<void> {
    const running = this.setups.get(id);
    if (running) {
      if (!signInAgain) return running;
      // Started without the person's leave to replace anything: only once it could not read.
      return running.catch((error: unknown) => {
        if (!(error instanceof CredentialSetupRefusal) || error.code !== "credential-unreadable") throw error;
        return this.ensureCredential(id, shared, url, true);
      });
    }
    // Two sign-ins at once would each take the other's staged credential for its own.
    const renewal = this.renewals.get(id);
    if (renewal) return renewal.then(() => this.ensureCredential(id, shared, url, signInAgain));
    const setup = this.setUpCredential(id, shared, url, signInAgain)
      .then(
        () => void this.unread.delete(id),
        (error: unknown) => {
          if (error instanceof CredentialSetupRefusal && error.code === "credential-unreadable") this.unread.add(id);
          throw error;
        },
      )
      .finally(() => this.setups.delete(id));
    this.setups.set(id, setup);
    return setup;
  }

  /** The server's CLI for one profile, as it is now, over `tunnel`. */
  private commandsOn(id: string, tunnel: SshTunnel): (command: string[]) => Promise<RemoteResult> {
    const revision = this.revision(id);
    // A server set up before the rename has its CLI only under the old name.
    return withLegacyServerCommand(async (command) => {
      const result = await execCredentials(tunnel, command);
      // Nothing that started before an edit, removal or pin reset may write after it.
      if (this.revision(id) !== revision)
        throw new ConnectionRefusal("The profile changed while connecting. Connect again.");
      return result;
    });
  }

  /**
   * Make sure the slot holds a credential the daemon accepts, issuing one if needed. A new
   * credential is staged first and switches in only once the daemon has accepted it; the one
   * it replaces is revoked after that. A daemon that cannot be asked (`unknown`) switches
   * nothing: the staged one waits for the next connect. One that could not be read (#2378) is
   * replaced only when the person asked to sign in again (`signInAgain`): the original may be
   * valid, so until then nothing is issued or revoked.
   */
  private async setUpCredential(id: string, shared: SharedTunnel, url: string, signInAgain: boolean): Promise<void> {
    const profile = this.get(id);
    if (!profile) throw new ConnectionRefusal("That profile no longer exists.");
    const run = this.commandsOn(id, shared.tunnel);
    const ask = (token: string, principal?: string) =>
      (this.deps.verify ?? helloVerdict)(() => shared.tunnel.connect(), url, token, principal);

    // Credentials are bound to the host keys they were issued through: the keys this tunnel
    // sealed, which every command and question below goes through. Any issued through keys
    // the pins no longer hold are quarantined: never sent here, revoked only there.
    const keys = shared.tunnel.pinnedKeys;
    if (keys === undefined || keys !== this.hostKeys(profile))
      throw new ConnectionRefusal("The server's pinned host key changed while connecting. Connect again.");
    // A client credential an older app issued for an owner profile, or the reverse: revoked below.
    this.absorbOtherRecord(id);
    const bound = this.record(id);
    if (
      (bound?.current && bound.current.target.hostKeys !== keys) ||
      (bound?.next && bound.next.target.hostKeys !== keys)
    )
      this.retireCredentials(id, "keep");

    // An earlier sign-in whose answer was lost: revoke what it left on the server.
    if (this.unsettled(id)?.length) {
      await this.settleAttempts(profile, run, keys);
      await this.revokeRetired(profile, run, keys);
    }

    // A replacement staged by an earlier connect: switch to it, or take it back.
    let nextUnreadable = false;
    if (this.record(id)?.next) {
      const outcome = await this.settleNext(profile, run, ask, keys, signInAgain);
      if (outcome === "promoted") return;
      nextUnreadable = outcome === "unreadable";
    }
    let record = this.record(id);
    const active = this.activeSlot(record);
    if (!active) {
      if (nextUnreadable) throw credentialRefusal("credential-unreadable", profile);
      if (!record?.next) {
        await this.stage(profile, run, keys);
        await this.settleNext(profile, run, ask, keys);
      }
      return;
    }
    if (record?.imported) {
      // Imported: kept as it is, and sent only through the host keys it was first accepted
      // through. Refused, or its server's key reset, it is the person's to act on, never Orrery's.
      const imported = record.imported;
      if (imported.reauthorize || (imported.hostKeys !== undefined && imported.hostKeys !== keys))
        throw credentialRefusal("imported-reauthorize", profile);
      const token = await this.readable(active);
      if (token === UNREADABLE) throw credentialRefusal("imported-unreadable", profile);
      const answer = token ? await ask(token) : { verdict: "unknown" as const };
      if (answer.verdict === "refused") throw credentialRefusal("imported-refused", profile);
      // Bound only on positive proof; an unproven answer leaves it as the person imported it.
      if (answer.verdict === "accepted") {
        const latest = this.record(id);
        if (latest?.imported?.slot === imported.slot && !latest.imported.hostKeys) {
          this.records.write(id, { ...latest, imported: { ...latest.imported, hostKeys: keys } });
          this.changed(id);
        }
        // What Orrery had issued before the import is still revoked where it came from.
        await this.revokeRetired(profile, run, keys);
      }
      return;
    }
    const current = record!.current!;
    // Before a renewal too: it would issue a replacement and revoke this one.
    if ((await this.readable(active)) === UNREADABLE) {
      if (!signInAgain) throw credentialRefusal("credential-unreadable", profile);
      // The old one is revoked by its id once the replacement is proven, for the same workspace.
      await this.replaceCredential(profile, run, ask, keys, "replacement-failed");
      return;
    }
    if (dueForRenewal(current, this.policy, this.now()) && !record!.next) {
      try {
        await this.stage(profile, run, keys);
        if ((await this.settleNext(profile, run, ask, keys)) === "promoted") return;
      } catch (error) {
        // A renewal that fails leaves the current credential in place while it is still valid.
        if (!current.expiresAt || Date.parse(current.expiresAt) <= this.now()) throw error;
        if (error instanceof CredentialSetupRefusal && error.code === "wrong-workspace") throw error;
      }
    }
    record = this.record(id);
    const slot = this.activeSlot(record);
    const token = slot ? await this.readable(slot) : undefined;
    if (token === UNREADABLE) throw credentialRefusal("credential-unreadable", profile);
    const answer = token ? await ask(token, record?.current?.principal) : { verdict: "refused" as const };
    if (answer.verdict === "unproven") throw credentialRefusal("unverified", profile);
    if (answer.verdict === "accepted") {
      // The daemon must say which workspace it is, and be the one this credential is bound to.
      if (!answer.workspaceId) throw credentialRefusal("unverified", profile);
      if (record?.current && record.current.workspaceId !== answer.workspaceId)
        throw credentialRefusal("wrong-workspace", profile);
      await this.revokeRetired(profile, run, keys);
      return;
    }
    if (answer.verdict === "unknown") return;
    // Refused (expired or revoked on the server): one replacement, then a clear refusal.
    if (nextUnreadable) throw credentialRefusal("credential-unreadable", profile);
    await this.replaceCredential(profile, run, ask, keys, "credential-refused");
  }

  /** Issue one replacement, unless one is staged already, and switch to it; `failed` when it cannot. */
  private async replaceCredential(
    profile: ConnectionProfile,
    run: (command: string[]) => Promise<RemoteResult>,
    ask: (token: string, principal?: string) => Promise<HelloAnswer>,
    keys: string,
    failed: "credential-refused" | "replacement-failed",
  ): Promise<void> {
    if (!this.record(profile.id)?.next) {
      try {
        await this.stage(profile, run, keys);
      } catch (error) {
        if (error instanceof CredentialSetupRefusal && error.code === "cli-failed")
          throw credentialRefusal(failed, profile);
        throw error;
      }
    }
    if ((await this.settleNext(profile, run, ask, keys)) !== "promoted") throw credentialRefusal(failed, profile);
  }

  /**
   * Issue a credential and stage it: its token in a new slot of its own, then one record
   * commit that names the slot as staged. Until the daemon accepts it, nothing uses it; if it
   * cannot be kept, it is taken back on the server.
   */
  private async stage(
    profile: ConnectionProfile,
    run: (command: string[]) => Promise<RemoteResult>,
    keys: string,
  ): Promise<void> {
    const { entry, token, attempt } = await this.issue(profile, run, keys);
    const revision = this.revision(profile.id);
    try {
      const slot = await this.put(token);
      // Sealing can wait on the keyring's prompt (#1460): the record is read and committed
      // after it, in one step, and only into the profile as it was when the credential was issued.
      if (this.revision(profile.id) !== revision) {
        this.vault.remove(slot);
        throw new ConnectionRefusal("The profile changed while connecting. Connect again.");
      }
      const record = this.record(profile.id) ?? { version: 1 as const };
      this.commit(profile.id, { ...record, next: { ...entry, slot } }, [slot]);
    } catch {
      // Not kept: take it back now, or remember to.
      if (await this.takeBack(profile, run, entry)) this.settledAttempt(attempt);
      throw credentialRefusal("store-failed", profile);
    }
    this.settledAttempt(attempt);
  }

  /**
   * Have the server issue a credential. Only its attempt is on record: whoever asked keeps it or
   * takes it back, and then settles the attempt. Cut off before that, the next connect revokes it.
   */
  private async issue(
    profile: ConnectionProfile,
    run: (command: string[]) => Promise<RemoteResult>,
    keys: string,
    /** Signing in again for workspace files (#2540): the same principal, and only a credential that reads them. */
    files?: { principal: string },
  ): Promise<{ entry: Omit<IssuedEntry, "slot">; token: string; attempt: SignInAttempt }> {
    const principal = files?.principal ?? principalFor(this.deps.hostname ?? osHostname(), this.installation);
    const expiresAt = new Date(this.now() + this.policy.ttlMs);
    // On record before the server is asked: until the answer is dealt with, it may hold a
    // credential nobody has. A lost answer leaves this for the next connect to settle.
    const attempt: SignInAttempt = {
      profile: profile.id,
      principal,
      label: newCredentialLabel(profile),
      expiresAt: expiresAt.toISOString(),
      startedAt: new Date(this.now()).toISOString(),
      target: targetOf(profile, keys),
    };
    let full: boolean;
    try {
      full = this.attempts.full(profile.id);
      if (!full) this.attempts.start(attempt);
    } catch {
      throw credentialRefusal("store-failed", profile);
    }
    // Too many the server's list has not settled: no more until it can be read. Say why it cannot.
    if (full) {
      const list = await run(listCommand(attempt.target));
      throw credentialRefusal(list.code === 0 ? "cli-failed" : classifyFailure(list), profile);
    }
    const result = await run(issueCommand(profile, principal, expiresAt, attempt.label));
    // Where it was issued: through the CLI that actually ran (a server installed before the
    // rename has only the old name), so it is revoked through that one.
    const target = { ...targetOf(profile, keys), ...(result.ranAs ? { serverCommand: result.ranAs } : {}) };
    let issued: Issued;
    try {
      const record = this.record(profile.id);
      issued = issuedFrom(result, profile, attempt, [record?.current?.credentialId, record?.next?.credentialId]);
    } catch (error) {
      // 255 is ssh's own: the connection was lost, and with it the answer. Any other answer
      // means the command ended, and no exit code tells what it did before: also a "command not
      // found" may be a wrapper's, after issuing. The server's list says what it issued.
      if (result.code !== 255) {
        try {
          this.attempts.ended(attempt);
        } catch {
          // Then it counts as one that may still be running.
        }
        await this.settleAttempts(profile, run, keys, attempt);
      }
      throw error;
    }
    const entry = {
      credentialId: issued.credentialId,
      target,
      principal,
      expiresAt: issued.expiresAt,
      issuedAt: new Date(this.now()).toISOString(),
    };
    if (files && !issued.readsWorkspaceFiles) {
      if (await this.takeBack(profile, run, entry)) this.settledAttempt(attempt);
      throw new FilesNotGranted();
    }
    return { entry, token: issued.token, attempt };
  }

  /** Revoke a credential that will not be used, or put it on the list still to revoke. */
  private async takeBack(
    profile: ConnectionProfile,
    run: (command: string[]) => Promise<RemoteResult>,
    entry: CredentialEntry,
  ): Promise<boolean> {
    const revoked = await run(revokeCommand(entry.target, entry.credentialId)).then(
      (r) => r.code === 0 || alreadyGone(r),
      () => false,
    );
    return revoked || this.handOver(profile.id, entry);
  }

  /**
   * Put what an attempt issued on the list still to revoke. True only once that is committed.
   * Not when the list is long: it drops its oldest at 64, and the attempt itself still holds this one.
   */
  private handOver(id: string, entry: CredentialEntry): boolean {
    const retired = this.record(id)?.retired ?? [];
    if (retired.some((r) => r.credentialId === entry.credentialId)) return true;
    return retired.length < 32 && this.remember(id, entry);
  }

  /** The profile's attempts on record; `undefined` when the file cannot be read. */
  private unsettled(id: string): SignInAttempt[] | undefined {
    try {
      return this.attempts.of(id);
    } catch {
      return undefined;
    }
  }

  private settledAttempt(attempt: SignInAttempt): void {
    try {
      this.attempts.settled(attempt);
    } catch {
      // Still on record: the next connect looks for it again, and finds nothing unknown.
    }
  }

  /**
   * Find what sign-ins with no usable answer left on the server, in its own credential list, and
   * put it on the list still to revoke. Only over the server and host keys each ran through.
   * Returns how many are still unsettled, and whether that is so because nothing could tell what
   * they left; never fails the connect. `ended`: only this one, whose command is known to have ended.
   */
  private async settleAttempts(
    profile: ConnectionProfile,
    run: (command: string[]) => Promise<RemoteResult>,
    keys: string,
    ended?: SignInAttempt,
  ): Promise<{ unsettled: number; unread: boolean }> {
    const attempts = ended ? [ended] : this.unsettled(profile.id);
    // The file cannot be read: what is unsettled is not known.
    if (!attempts) return { unsettled: 1, unread: true };
    let left = 0;
    let unread = false;
    const lists = new Map<string, RemoteResult | undefined>();
    for (const attempt of attempts) {
      const { target } = attempt;
      if (Date.parse(attempt.expiresAt) <= this.now()) {
        // Whatever it issued has expired.
        this.settledAttempt(attempt);
        continue;
      }
      if (target.server !== serverKey(profile) || target.hostKeys !== keys) {
        left += 1;
        continue;
      }
      const command = listCommand(target);
      const key = command.join(" ");
      if (!lists.has(key)) lists.set(key, await run(command).catch(() => undefined));
      const result = lists.get(key);
      const found = result && leftBy(attempt, result);
      // Nothing yet, and the command may still be running there: look again later.
      const age = this.now() - Date.parse(attempt.startedAt);
      if (!result || !found || (!found.length && !ended && !attempt.ended && age < ATTEMPT_MAY_STILL_ISSUE_MS)) {
        left += 1;
        unread ||= !found;
        continue;
      }
      const record = this.record(profile.id);
      const known = [record?.current?.credentialId, record?.next?.credentialId];
      const from = { ...target, ...(result.ranAs ? { serverCommand: result.ranAs } : {}) };
      let secured = true;
      for (const credentialId of found) {
        if (known.includes(credentialId)) continue;
        const entry = { credentialId, target: from };
        const done = ended ? await this.takeBack(profile, run, entry) : this.handOver(profile.id, entry);
        if (!done) secured = false;
      }
      // Kept while anything it issued is neither revoked nor on the list still to revoke.
      if (secured) this.settledAttempt(attempt);
      else left += 1;
    }
    return { unsettled: left, unread };
  }

  /** Move a credential (and the staged one, if it is that) to the list still to revoke. Best effort. */
  private remember(id: string, entry: CredentialEntry): boolean {
    try {
      const record = this.record(id) ?? { version: 1 as const };
      const staged = record.next?.credentialId === entry.credentialId;
      const { next, ...rest } = record;
      this.commit(id, {
        ...rest,
        ...(next && !staged ? { next } : {}),
        retired: [...(record.retired ?? []), { credentialId: entry.credentialId, target: entry.target }].slice(-64),
      });
      return true;
    } catch {
      // Not kept there: it expires on the server, unless its sign-in attempt still finds it.
      return false;
    }
  }

  /**
   * Sign in again, with the same preset and for the same principal, so that a profile signed in
   * before workspace files existed reads them (#2540). Only for a credential this app issued, and
   * only on an open connection. Never throws and never says anything to the person.
   *
   * The daemon proves the new credential first. Then it becomes the profile's in one record write,
   * then the connection moves to it, and only then is the old one revoked. Until it is proven it is
   * never staged, because any connect, also an older app's, switches to what is staged without asking
   * what it holds. It is only an attempt on record, and a later connect or try has the server revoke
   * what an attempt left (`settleAttempts`). So stopped anywhere, the record names a sign-in that works.
   */
  renewForFiles(id: string, connected: FilesRenewalContext): Promise<FilesRenewal> {
    const running = this.renewals.get(id);
    if (running) return running;
    const renewal = this.signInForFiles(id, connected)
      // Never the server's output. What was under way is on record.
      .catch((): FilesRenewal => "not-now")
      .finally(() => this.renewals.delete(id));
    this.renewals.set(id, renewal);
    return renewal;
  }

  private async signInForFiles(id: string, connected: FilesRenewalContext): Promise<FilesRenewal> {
    // A sign-in or a renewal that is under way goes first.
    await this.setups.get(id)?.catch(() => undefined);
    const profile = this.get(id);
    const shared = this.tunnels.get(id);
    const keys = shared?.tunnel.pinnedKeys;
    if (
      this.closed ||
      !profile ||
      !shared?.signers ||
      shared.tunnel.state.phase !== "open" ||
      keys === undefined ||
      keys !== this.hostKeys(profile) ||
      this.agentLeases.has(id)
    )
      return "not-now";
    // Held open to the end, so that leaving this machine does not cut a command short.
    shared.users += 1;
    try {
      return await this.replaceForFiles(profile, shared, keys, connected);
    } finally {
      await this.releaseTunnel(id, shared);
    }
  }

  private async replaceForFiles(
    profile: ConnectionProfile,
    shared: SharedTunnel,
    keys: string,
    connected: FilesRenewalContext,
  ): Promise<FilesRenewal> {
    const { id } = profile;
    const url = await shared.url;
    const run = this.commandsOn(id, shared.tunnel);
    const ask = (token: string, principal: string) =>
      (this.deps.verifyGrants ?? grantsVerdict)(() => shared.tunnel.connect(), url, token, principal);

    // What an earlier sign-in with no answer left on the server, also an ordinary one.
    const { unread } = await this.settleAttempts(profile, run, keys);
    const slot = this.activeSlot(this.record(id));
    // Recorded as issued by this app, and nothing else: an import, or no record, is not its to replace.
    if (!this.record(id)?.current || !slot) return "not-ours";
    await this.revokeRetired(profile, run, keys);
    const { current, next } = this.record(id) ?? {};
    if (!current) return "not-ours";
    if (!presetReadsWorkspaceFiles(profile)) return "not-in-preset";
    if (current.target.hostKeys !== keys) return "not-now";
    const token = await this.readable(slot);
    if (!token || token === UNREADABLE) return "not-now";
    const held = await ask(token, current.principal);
    if (held.verdict !== "accepted" || !held.grants || held.workspaceId !== current.workspaceId) return "not-now";
    if (held.grants.permissions.includes(WORKSPACE_FILES_PERMISSION)) return "held";

    // Staged by an ordinary sign-in: the next connect's to settle.
    if (next) return "not-now";

    const target = targetOf(profile, keys);
    if (this.filesNotes.cannot(id, target, connected.daemonVersion)) return "not-offered";
    // Nothing new while the server cannot say what an earlier try left there.
    if (unread || !connected.mayGoOn()) return "not-now";
    let issued: Awaited<ReturnType<RemoteProfiles["issue"]>>;
    try {
      issued = await this.issue(profile, run, keys, { principal: current.principal });
    } catch (error) {
      if (!(error instanceof FilesNotGranted)) throw error;
      this.filesNotes.setCannot(id, target, connected.daemonVersion);
      return "not-offered";
    }
    let outcome: Awaited<ReturnType<RemoteProfiles["switchForFiles"]>>;
    try {
      outcome = await this.switchForFiles(profile, issued, current, ask, keys, held.grants, connected);
    } finally {
      // The record says whether it was kept, also when something failed after that write. One that was
      // not is taken back, or stays an attempt to settle.
      const kept = this.record(id)?.current?.credentialId === issued.entry.credentialId;
      if (kept || (await this.takeBack(profile, run, issued.entry))) this.settledAttempt(issued.attempt);
    }
    if (outcome === "not-offered") this.filesNotes.setCannot(id, target, connected.daemonVersion);
    if (outcome !== "renewed") return outcome;
    // Linux: the leases have the new token before anything asks for it.
    await Promise.all([...(this.credentialWatchers.get(id) ?? [])].map((load) => load()));
    if (await connected.handOver()) await this.revokeRetired(profile, run, keys).catch(() => undefined);
    return outcome;
  }

  /** Make the issued credential the profile's once the daemon says it differs from the one in use by workspace files alone. */
  private async switchForFiles(
    profile: ConnectionProfile,
    { entry, token }: { entry: Omit<IssuedEntry, "slot">; token: string },
    current: IssuedEntry,
    ask: (token: string, principal: string) => Promise<GrantsAnswer>,
    keys: string,
    held: Grants,
    connected: FilesRenewalContext,
  ): Promise<"renewed" | "not-offered" | "not-now"> {
    const { id } = profile;
    const revision = this.revision(id);
    const answer = await ask(token, entry.principal);
    if (answer.verdict === "unknown") return "not-now";
    const { workspaceId } = answer;
    if (
      answer.verdict !== "accepted" ||
      workspaceId === undefined ||
      workspaceId !== current.workspaceId ||
      answer.grants === undefined ||
      !replaces(answer.grants, held)
    )
      return "not-offered";
    const slot = await this.put(token);
    // Sealing can wait on the keyring. Still the profile and the credential that were asked about,
    // and the pins still vouch for the keys they were asked through.
    const latest = this.record(id);
    if (
      !connected.mayGoOn() ||
      this.revision(id) !== revision ||
      latest?.current?.slot !== current.slot ||
      latest.next !== undefined ||
      this.hostKeys(profile) !== keys
    ) {
      this.vault.remove(slot);
      return "not-now";
    }
    this.commit(
      id,
      { version: 1, current: { ...entry, slot, workspaceId }, retired: this.retiredWith(latest, current) },
      [slot],
    );
    return "renewed";
  }

  /**
   * Ask the daemon about the staged credential. Proven: it becomes the profile's in one
   * record commit, which also moves the one it replaces to the list still to revoke; the
   * replaced slot is deleted only after that commit. Refused, or accepted without proof: it
   * is taken back and the connect refused. Unknown: nothing changes.
   */
  private async settleNext(
    profile: ConnectionProfile,
    run: (command: string[]) => Promise<RemoteResult>,
    ask: (token: string, principal?: string) => Promise<HelloAnswer>,
    keys: string,
    /** The person asked to sign in again: one that cannot be read is given up (#2378). */
    signInAgain = false,
  ): Promise<"promoted" | "unknown" | "unreadable"> {
    const id = profile.id;
    const record = this.record(id);
    const next = record?.next;
    if (!record || !next) return "unknown";
    const token = this.vault.has(next.slot) ? await this.readable(next.slot) : undefined;
    if (token === UNREADABLE && !signInAgain) return "unreadable";
    if (!token || token === UNREADABLE) {
      // Staged on record, but its token is gone, or given up as unreadable: only still to revoke.
      this.remember(id, next);
      return "unknown";
    }
    // Only through the keys it was issued through.
    if (next.target.hostKeys !== keys) return "unknown";
    const answer = await ask(token, next.principal);
    if (answer.verdict === "unknown") return "unknown";
    // Promotion needs positive proof: this token is the credential the CLI issued for this
    // installation's principal (checked when it was staged, and again here), the daemon
    // accepts it, and the daemon names its workspace, the same one as before if there was one.
    const workspaceId = answer.verdict === "accepted" ? answer.workspaceId : undefined;
    const proven =
      answer.verdict === "accepted" &&
      workspaceId !== undefined &&
      tokenCredentialId(token) === next.credentialId &&
      (!record.current?.workspaceId || record.current.workspaceId === workspaceId);
    if (proven) {
      // Recheck before promotion: still the staged one, and the pins still vouch for the keys
      // the daemon was asked through.
      const latest = this.record(id);
      if (latest?.next?.slot !== next.slot || this.hostKeys(profile) !== keys) return "unknown";
      const retired = this.retiredWith(latest, latest.current);
      try {
        this.commit(id, { version: 1, current: { ...next, workspaceId }, ...(retired.length ? { retired } : {}) });
      } catch {
        // Still staged, the current one untouched: the next connect settles it again.
        throw credentialRefusal("store-failed", profile);
      }
      await this.revokeRetired(profile, run, keys);
      return "promoted";
    }
    // Not proven for this daemon's workspace: take it back.
    this.remember(id, next);
    await this.revokeRetired(profile, run, keys).catch(() => undefined);
    throw credentialRefusal(
      answer.verdict === "unproven" || (answer.verdict === "accepted" && !workspaceId)
        ? "unverified"
        : "wrong-workspace",
      profile,
    );
  }

  /**
   * Revoke the credentials still to revoke, each with the CLI and workspace config it was
   * issued under, and only on the server it was issued on, behind the same pinned host keys.
   * What could not be revoked stays on the list. `undefined`: there was nothing to revoke.
   */
  private async revokeRetired(
    profile: ConnectionProfile,
    run: (command: string[]) => Promise<RemoteResult>,
    /** The keys `run` goes through: sealed, so they cannot change under it. */
    keys: string,
  ): Promise<CredentialEntry[] | undefined> {
    const record = this.record(profile.id);
    if (!record?.retired?.length) return undefined;
    const here = serverKey(profile);
    const left: CredentialEntry[] = [];
    for (const entry of record.retired) {
      // Only through the server, and the very host keys, it was issued through.
      if (entry.target.server !== here || entry.target.hostKeys !== keys) {
        left.push(entry);
        continue;
      }
      try {
        const result = await run(revokeCommand(entry.target, entry.credentialId));
        if (result.code !== 0 && !alreadyGone(result)) left.push(entry);
      } catch {
        left.push(entry);
      }
    }
    const latest = this.record(profile.id) ?? record;
    const done = new Set(record.retired.filter((entry) => !left.includes(entry)).map((entry) => entry.credentialId));
    const retired = (latest.retired ?? []).filter((entry) => !done.has(entry.credentialId));
    const { retired: _old, ...rest } = latest;
    this.commit(
      profile.id,
      retired.length || rest.current || rest.next || rest.imported
        ? { ...rest, ...(retired.length ? { retired } : {}) }
        : undefined,
    );
    return left;
  }
}
