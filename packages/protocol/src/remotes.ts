/**
 * Remote enrollment through the daemon that owns the workspace (#1206, protocol 2.13).
 *
 * `orrery remote enroll` (#883) writes the workspace's enrollment files itself, so in a workspace
 * the desktop app set up in first-run its first-run fence refuses it: only the daemon the app
 * launched is admitted to write there. These two methods are that admitted route. The daemon
 * serving the workspace pins the remote's host keys and proves (or has the remote issue) the
 * credential, under the same enrollment lock and with the same checks as the CLI, and refuses
 * when it no longer holds the workspace's first-run writer fence.
 *
 * - `remotes.list` (`config.read`): the active configuration's remotes, each with what its
 *   enrollment record says. Never a token, never a credential's secret half.
 * - `remotes.enroll` (`config.write`, `config.read`): enroll one of them. A mutation, written to
 *   the audit log with the remote's id and nothing else from the params.
 *
 * New method names in `hello.methods`: a 2.12 client never calls them, and the app offers its
 * Remote daemons section only to a daemon that lists them. A `--read-only` daemon lists neither.
 *
 * Enrollment purposes (#2011, protocol 2.95): an enrollment is for a purpose, `delegation` (all
 * of the above, and the default), `dashboard` (a hub's read-only credential on a member, behind
 * the experimental `daemon-dashboard` flag) or, from 2.89 (#1898), `coordinator` (the coordinator's
 * read-only credential on a linked daemon, behind the incubating `coordinator` flag). `remotes.enroll` takes `purpose`, and with the flag on
 * each `remotes.list` row carries `purposes`: the enrollment state of every purpose but
 * delegation, by name. Each purpose has its own credential on the remote, so one is renewed or
 * revoked without the other.
 */
import { z } from "zod";

export const REMOTES_LIST_METHOD = "remotes.list";
export const REMOTES_ENROLL_METHOD = "remotes.enroll";
/**
 * `remotes.binding` (#1229, `config.read`): one remote as the daemon resolves it now, with an
 * opaque `binding` over everything an enrollment of it would use (the whole `remotes[]` entry,
 * its credential file and the public id of the credential on file there or in its enrollment,
 * the enrollment record and the pins). `remotes.enroll` with that `expect` refuses, before any
 * host is contacted or credential read, saved or issued, when the remote no longer resolves to
 * the same binding: what the person reviewed is what is enrolled. A new method name in
 * `hello.methods`: the app sends `expect` only to a daemon that lists it.
 */
export const REMOTES_BINDING_METHOD = "remotes.binding";

/**
 * `remotes.tailnetBinding` (#1229, protocol 2.21, `config.read`): `remotes.binding`'s answer, plus
 * the tailnet node the remote is bound to (`remotes[].tailnet`), so a client that reads host keys
 * from its own tailnet looks up that node, never the name in `destination`. Listed in
 * `hello.methods` only with the experimental `tailnet-hosts` flag on. A remote bound to a node is
 * reviewed only through this method: `remotes.binding` refuses it (`DELEGATION_REFUSED`, reason
 * `tailnet-bound`), so a client that cannot see the binding never enrolls it, and `remotes.enroll`
 * refuses it without an `expect`.
 */
export const REMOTES_TAILNET_BINDING_METHOD = "remotes.tailnetBinding";

export const RemotesBindingParamsSchema = z.object({ id: z.string().min(1).max(200) }).strict();
export type RemotesBindingParams = z.infer<typeof RemotesBindingParamsSchema>;

/** `sha256:` and 64 hex digits. Says nothing a person reads; only compared. */
const Binding = z.string().regex(/^sha256:[0-9a-f]{64}$/);

export const RemotesListParamsSchema = z.object({}).strict();
export type RemotesListParams = z.infer<typeof RemotesListParamsSchema>;

/** A fingerprint as `ssh-keygen -l` prints it. The daemon normalizes and checks it again. */
const Fingerprint = z.string().trim().min(1).max(100);

/** What a remote's enrollment record says, as far as the daemon could read it. */
export const RemoteEnrollmentViewSchema = z.discriminatedUnion("state", [
  /** No record: nothing is pinned for delegation and no credential is sent. */
  z.object({ state: z.literal("none") }).strict(),
  /** A record is on file, but it cannot be read or is for another remote: enroll again. */
  z.object({ state: z.literal("unreadable") }).strict(),
  z
    .object({
      state: z.literal("enrolled"),
      /** The remote's workspace and the principal its credential answers for. */
      workspaceId: z.string(),
      principalId: z.string(),
      /** The credential's public id, never its secret. */
      credentialId: z.string(),
      enrolledAt: z.string(),
      /** Whether the remote issued the credential during enrollment. */
      issued: z.boolean(),
      /**
       * Whether the configured route (destination, port, jump host) is the one the record was
       * enrolled over. A changed route is refused at delegation until it is enrolled again.
       */
      routeCurrent: z.boolean(),
    })
    .strict(),
]);
export type RemoteEnrollmentView = z.infer<typeof RemoteEnrollmentViewSchema>;

/**
 * What a remote's credential is for (#2011, protocol 2.95). `delegation` is what enrollment
 * meant before purposes, and what a request that names none means. A further purpose is one
 * more name here: `coordinator` (#1897, #1898, protocol 2.89), this workspace's coordinator
 * reaching the remote as a linked daemon, behind the incubating `coordinator` flag. Its
 * credential is always issued by the remote over the pinned ssh (the `coordinator` preset,
 * narrowed to its reads and proven read-only before it is saved), expires 90 days from issue
 * unless `expiresAt` says otherwise, and lives in its own record, so delegation's is never
 * touched. A daemon without it (before 2.89, or a 2.92-2.99 from before it landed) refuses the name
 * (the enum is closed): a client sends it only for
 * a row whose `purposes` carries `coordinator`.
 */
export const REMOTE_ENROLLMENT_PURPOSES = ["delegation", "dashboard", "coordinator"] as const;
export const RemoteEnrollmentPurposeSchema = z.enum(REMOTE_ENROLLMENT_PURPOSES);
export type RemoteEnrollmentPurpose = z.infer<typeof RemoteEnrollmentPurposeSchema>;

/**
 * What a remote's enrollment for a purpose other than delegation says (#2011): the credential's
 * public id and when it expires, never a token. Not strict, so a later field is dropped by a
 * client that does not know it instead of failing the row.
 */
export const RemotePurposeEnrollmentViewSchema = z.discriminatedUnion("state", [
  /** No record: the remote holds no credential of this daemon's for the purpose. */
  z.object({ state: z.literal("none") }),
  /** A record is on file, but it cannot be read or is for another remote: enroll again. */
  z.object({ state: z.literal("unreadable") }),
  z.object({
    state: z.literal("enrolled"),
    workspaceId: z.string(),
    principalId: z.string(),
    /** The credential's public id, never its secret. */
    credentialId: z.string(),
    enrolledAt: z.string(),
    /** When the credential expires on the remote. Enrolling again before then renews it. */
    expiresAt: z.string().optional(),
    /** Whether the configured route is the one the record was enrolled over. */
    routeCurrent: z.boolean(),
  }),
]);
export type RemotePurposeEnrollmentView = z.infer<typeof RemotePurposeEnrollmentViewSchema>;

/**
 * The workspace proof (#2011, protocol 2.95): how a daemon that holds a credential on another
 * daemon learns, before it sends that credential, that the daemon answering is the workspace
 * that issued it.
 *
 * `POST /link/proof` on the daemon's own listener, with two headers and no body: the
 * credential's public id and a nonce the asker just drew. The answer is
 * `{ "proof": <HMAC-SHA256, base64url> }`, keyed with what the daemon keeps of the credential
 * (the SHA-256 of its secret half, which the holder can compute and nobody else has) over
 * `LINK_PROOF_CONTEXT`, the credential id, the nonce and the daemon's own workspace id, joined
 * by newlines. The asker computes the same value for the workspace it enrolled and compares.
 *
 * The request carries no credential and the answer says nothing readable: not the workspace id,
 * and not whether the credential exists (an id the daemon does not hold is answered with a
 * value under a key drawn at start-up, which looks the same). A daemon answers it only with the
 * experimental `daemon-dashboard` flag on, in token mode, on its TCP listener; anywhere else the
 * path is not found, as on every daemon before 2.95. Where it is answered, a peer that is not
 * loopback is refused with 403, and past a per-minute bound across every asker the answer is 429
 * (`RATE_LIMITED`, with `Retry-After`); neither reads the daemon's credentials. It is not a method and is in no
 * `hello.methods`: the asker has no credentialed answer to read yet.
 */
export const LINK_PROOF_PATH = "/link/proof";
export const LINK_PROOF_CREDENTIAL_HEADER = "orrery-link-credential";
export const LINK_PROOF_NONCE_HEADER = "orrery-link-nonce";
/** The first line of what the proof is computed over. Another use of the key never signs it. */
export const LINK_PROOF_CONTEXT = "orrery-link-proof-v1";
/** A credential's public id, as the proof request names it. */
export const LinkProofCredentialIdSchema = z.string().regex(/^[A-Za-z0-9_-]{12}$/);
/** 32 random bytes, base64url: the asker's nonce, and the shape of the proof. */
export const LinkProofValueSchema = z.string().regex(/^[A-Za-z0-9_-]{43}$/);
export const LinkProofResultSchema = z.object({ proof: LinkProofValueSchema }).strict();
export type LinkProofResult = z.infer<typeof LinkProofResultSchema>;

export const RemoteViewSchema = z
  .object({
    id: z.string(),
    name: z.string(),
    /** `user@host` as configured. */
    destination: z.string(),
    sshPort: z.number().int().optional(),
    /** The jump host's destination, when the route has one: its key is pinned too. */
    jump: z.string().optional(),
    /** The workflows this configuration's agents delegate to the remote, sorted. */
    workflows: z.array(z.string()),
    /** The fingerprints pinned for the server and, with a jump host, for it. */
    pinned: z.array(z.string()),
    jumpPinned: z.array(z.string()),
    /** Whether a credential file is saved at the configured path (never its contents). */
    credentialSaved: z.boolean(),
    enrollment: RemoteEnrollmentViewSchema,
    /**
     * The remote's enrollment for each purpose other than delegation that this daemon can enroll
     * (#2011, protocol 2.95), by purpose name: `dashboard` with the experimental `daemon-dashboard`
     * flag on, and `coordinator` (#1898, protocol 2.89) with the incubating `coordinator` flag on.
     * Absent when the daemon offers none, which is every daemon with both flags off, so such a row
     * is what it was before 2.95. A client offers coordinator enrollment only for a row that
     * carries `coordinator` here, never by the minor. A record keyed by name: a purpose added later
     * arrives as one more key, which a client that does not know it leaves alone.
     */
    purposes: z.record(z.string().max(40), RemotePurposeEnrollmentViewSchema).optional(),
  })
  .strict();
export type RemoteView = z.infer<typeof RemoteViewSchema>;

export const RemotesListResultSchema = z
  .object({
    remotes: z.array(RemoteViewSchema),
    /**
     * Whether this daemon can have the remote issue the credential during enrollment. False
     * on Windows, which cannot order the files it writes across a power loss: there enrollment
     * takes a credential issued on the remote (`orrery auth issue <name> --preset client`).
     */
    canIssue: z.boolean(),
  })
  .strict();
export type RemotesListResult = z.infer<typeof RemotesListResultSchema>;

export const RemotesEnrollParamsSchema = z
  .object({
    /** The `remotes[].id` to enroll. Named `id` so the audit record names it. */
    id: z.string().min(1).max(200),
    /** The server's fingerprints, from a source already trusted. Needed while nothing is pinned. */
    hostKeys: z.array(Fingerprint).max(8).default([]),
    /** The same for the jump host. */
    jumpHostKeys: z.array(Fingerprint).max(8).default([]),
    /**
     * A credential the remote issued (`orrery auth issue <name> --preset client --json`, as the
     * bare token or that JSON). Saved at the remote's configured credential path, readable only
     * by this user, then proved. Without one, the remote issues it over the verified ssh.
     */
    credential: z.string().max(4096).optional(),
    /** Have the remote issue a new credential even when the one issued earlier still serves. */
    rotate: z.boolean().optional(),
    /**
     * The `binding` `remotes.binding` answered for the remote the person reviewed (#1229). When
     * the remote now resolves to another binding, enrollment refuses (`DELEGATION_REFUSED`,
     * `details.reason` `remote-changed`) with nothing contacted, saved or issued. Sent only to
     * a daemon that lists `remotes.binding`.
     */
    expect: Binding.optional(),
    /**
     * What the credential is for (#2011, protocol 2.95). Left out: `delegation`. A daemon from
     * before 2.95 refuses the key (these params are strict), so it never enrolls for delegation
     * what was asked for another purpose. `dashboard` needs the daemon's experimental
     * `daemon-dashboard` flag, and its credential is always issued by the remote (the `dashboard`
     * preset, read-only, with an expiry): `credential` is refused with it. Enrolling again
     * before the expiry renews it; `rotate` replaces it at once. `coordinator` (#1898, 2.89) is
     * on the same terms behind the incubating `coordinator` flag, with the `coordinator` preset;
     * a daemon without it refuses the name, so a client sends it only for a row whose `purposes`
     * carries `coordinator`.
     */
    purpose: RemoteEnrollmentPurposeSchema.optional(),
    /**
     * When the issued credential is to expire, for a purpose whose credentials do (`dashboard`,
     * `coordinator`).
     * Left out: the purpose's own lifetime from now. Naming one always issues a new credential.
     */
    expiresAt: z.iso.datetime().optional(),
  })
  .strict()
  .refine((p) => !(p.credential !== undefined && p.rotate), {
    message: "rotate asks the remote to issue a credential; it cannot be combined with a saved one",
    path: ["rotate"],
  })
  .refine((p) => !(p.credential !== undefined && (p.purpose ?? "delegation") !== "delegation"), {
    message: "a credential for this purpose is issued by the remote during enrollment; it cannot be pasted",
    path: ["credential"],
  })
  .refine((p) => !(p.expiresAt !== undefined && (p.purpose ?? "delegation") === "delegation"), {
    message: "a delegation credential does not expire; expiresAt goes with another purpose",
    path: ["expiresAt"],
  });
export type RemotesEnrollParams = z.input<typeof RemotesEnrollParamsSchema>;

export const RemotesEnrollResultSchema = z
  .object({
    remote: RemoteViewSchema,
    /** Things left to tidy by hand, such as a stale credential that could not be revoked. */
    warnings: z.array(z.string()),
  })
  .strict();
export type RemotesEnrollResult = z.infer<typeof RemotesEnrollResultSchema>;

export const RemotesBindingResultSchema = z
  .object({
    remote: RemoteViewSchema,
    binding: Binding,
  })
  .strict();
export type RemotesBindingResult = z.infer<typeof RemotesBindingResultSchema>;

/**
 * A tailnet node binding as `remotes.tailnetBinding` reports it: the stable node ID and the name
 * that explains a refusal. The same shape as `@orrery/protocol/remote-access`'s `TailnetBinding`,
 * restated here because this module is read by the renderer, which may not load that one.
 */
const RemoteTailnetSchema = z
  .object({
    node: z.string().regex(/^[A-Za-z0-9_-]{1,64}$/),
    name: z.string().min(1).max(253),
  })
  .strict();

export const RemotesTailnetBindingResultSchema = z
  .object({
    remote: RemoteViewSchema,
    binding: Binding,
    /** The node the remote is bound to; absent for a remote reached by `destination`'s host. */
    tailnet: RemoteTailnetSchema.optional(),
  })
  .strict();
export type RemotesTailnetBindingResult = z.infer<typeof RemotesTailnetBindingResultSchema>;

/**
 * The field edits that put a remote, and its pool membership, into a config document (#1233,
 * #1229): `@orrery/core`'s planner, re-exported here for the app's renderer, which may not import
 * core (ADR 0008). The same edits the CLI and the daemon plan.
 */
export {
  withRemote,
  hasPoolAgent,
  withPoolAgent,
  withDraining,
  withoutPoolMember,
  remoteIdFor,
  type RemoteConfigEdit,
  type RemoteConfigPlan,
} from "@orrery/core/schemas";
