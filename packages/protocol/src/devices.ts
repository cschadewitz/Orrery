/**
 * Device pairing, inventory and revocation (#472, protocol 2.120; experimental flag
 * `mobile-companion`).
 *
 * A phone is paired once, from a desktop that holds `devices.manage`, and then holds a
 * credential bound to one enrollment. Nine methods, in two audiences:
 *
 * - The owner's, under the workspace permission `devices.manage` (owner preset only):
 *   `devices.pairBegin`, `devices.pairConfirm`, `devices.list`, `devices.rename`,
 *   `devices.revoke`, `devices.setPolicy` and `devices.setMode` (protocol 2.171).
 * - The phone's, under the mobile grant `mobile.pair`, which only the single-use pairing
 *   credential holds: `devices.pairClaim` and `devices.pairStatus`. A credential that is not a
 *   device credential is refused these, and a device credential is refused everything else.
 *
 * The flow:
 *
 * 1. `devices.pairBegin` issues a pairing credential that expires with the pairing (ten minutes
 *    at most) and returns the `payload` the desktop renders as a QR code. The payload is scanned
 *    by the app's own scanner and is never a URL.
 * 2. The phone creates a P-256 key and calls `devices.pairClaim` with the pairing token. `proof`
 *    is an ECDSA P-256 SHA-256 signature (DER) by that key over `pairingProofMessage(...)`, so the
 *    key holder states which pairing, workspace and endpoint it means. A pairing is claimed once:
 *    a second claim, a claim for another workspace or a claim after expiry voids it, and so do
 *    three claims that fail their proof.
 * 3. Both screens show a six-digit code the daemon and the phone each derive from the device key
 *    and the pairing id (`PAIRING_CODE_DERIVATION`). The desktop reads it from `devices.list` and
 *    sends it back in `devices.pairConfirm`. A different key gives a different code, so someone
 *    who photographed the QR code and claimed first is seen on the desktop before anything is
 *    issued.
 * 4. The phone polls `devices.pairStatus`. Once the pairing is confirmed the answer is `confirmed`
 *    and carries a `challenge`: a nonce the daemon made for this pairing, good for one use and
 *    for `PAIRING_DELIVERY_NONCE_TTL_SECONDS`. The phone signs `pairingDeliveryProofMessage(...)`
 *    with the key it claimed with and calls `devices.pairStatus` again with that `proof`. Only
 *    that call returns the device credential, exactly once, and the pairing credential is
 *    revoked. The pairing token alone never yields a credential: a caller without the confirmed
 *    key gets none, and three proofs that fail void the pairing.
 *
 * The methods are in `hello.methods` only while the flag is on: with it off they are not
 * registered, so a 2.119 client and a newer daemon with the flag off see nothing new. A
 * `--read-only` daemon still pairs and revokes: none of this writes the workspace's store.
 */
import { z } from "zod";
import { DevicePushHealthSchema } from "./mobile-push.js";

export const DEVICES_PAIR_BEGIN_METHOD = "devices.pairBegin";
export const DEVICES_PAIR_CLAIM_METHOD = "devices.pairClaim";
export const DEVICES_PAIR_CONFIRM_METHOD = "devices.pairConfirm";
export const DEVICES_PAIR_STATUS_METHOD = "devices.pairStatus";
export const DEVICES_LIST_METHOD = "devices.list";
export const DEVICES_RENAME_METHOD = "devices.rename";
export const DEVICES_REVOKE_METHOD = "devices.revoke";
export const DEVICES_SET_POLICY_METHOD = "devices.setPolicy";
export const DEVICES_SET_MODE_METHOD = "devices.setMode";

/** The methods a desktop calls, each under `devices.manage`. */
export const DEVICE_OWNER_METHODS = [
  DEVICES_PAIR_BEGIN_METHOD,
  DEVICES_PAIR_CONFIRM_METHOD,
  DEVICES_LIST_METHOD,
  DEVICES_RENAME_METHOD,
  DEVICES_REVOKE_METHOD,
  DEVICES_SET_POLICY_METHOD,
  DEVICES_SET_MODE_METHOD,
] as const;
/** The methods a phone calls with its pairing credential (`mobile.pair`). */
export const DEVICE_PAIRING_METHODS = [DEVICES_PAIR_CLAIM_METHOD, DEVICES_PAIR_STATUS_METHOD] as const;
export const DEVICE_METHODS = [...DEVICE_OWNER_METHODS, ...DEVICE_PAIRING_METHODS] as const;

/** A pairing lives at most this long, and so does its credential. */
export const PAIRING_MAX_TTL_SECONDS = 600;
export const PAIRING_MIN_TTL_SECONDS = 30;
/** Pairings that are neither finished, voided nor expired. `devices.pairBegin` refuses a sixth. */
export const PAIRING_MAX_OPEN = 5;
/**
 * Claims that fail their proof, confirmations with the wrong code, and delivery proofs that fail,
 * each counted on its own, before a pairing is voided.
 */
export const PAIRING_MAX_FAILED_ATTEMPTS = 3;
/** How long a delivery challenge's nonce can be answered. It never outlives the pairing. */
export const PAIRING_DELIVERY_NONCE_TTL_SECONDS = 60;
/** How long a device credential lasts from the moment it is delivered. */
export const DEVICE_CREDENTIAL_TTL_DAYS = 30;

/**
 * How both sides derive the code they show: SHA-256 over the device key's SPKI DER bytes, then
 * the one byte `|`, then the pairing id as UTF-8; the first four bytes of the digest as a
 * big-endian unsigned integer, modulo 1,000,000, written as six decimal digits with leading zeros.
 */
export const PAIRING_CODE_DERIVATION = "sha256(spki | '|' | pairingId)[0..4] as uint32be mod 1e6";

/**
 * The exact text a device signs in `devices.pairClaim`. The lines are fixed and none of the three
 * values can contain a newline, so one signature cannot be read as another pairing's.
 */
export function pairingProofMessage(pairing: {
  pairingId: string;
  workspaceId: string;
  endpoint: string;
  /**
   * The confirmation key the claim registers (protocol 2.124), when it registers one. It is then
   * a fifth line, so the device key's signature vouches for it and nobody can add, drop or swap
   * it on the way. Without one the message is the four lines it always was.
   */
  confirmKey?: string | undefined;
}): string {
  return [
    "orrery-pairing-v1",
    pairing.pairingId,
    pairing.workspaceId,
    pairing.endpoint,
    ...(pairing.confirmKey !== undefined ? [`confirm-key ${pairing.confirmKey}`] : []),
  ].join("\n");
}

/**
 * The exact text a device signs to be given its credential (`devices.pairStatus` with `proof`).
 * The first line differs from the claim's, so a claim's signature is never a delivery proof. The
 * nonce is the daemon's, fresh for each challenge; the enrollment id is the one the confirmed
 * pairing becomes, so a proof made for one enrollment is not a proof for another.
 */
export function pairingDeliveryProofMessage(delivery: {
  pairingId: string;
  enrollmentId: string;
  workspaceId: string;
  nonce: string;
}): string {
  return [
    "orrery-pairing-delivery-v1",
    delivery.pairingId,
    delivery.enrollmentId,
    delivery.workspaceId,
    delivery.nonce,
  ].join("\n");
}

const Id = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9_-]{7,63}$/);
const Label = z.string().trim().min(1).max(100);
const Base64 = (max: number) =>
  z
    .string()
    .min(1)
    .max(max)
    .regex(/^[A-Za-z0-9+/]+={0,2}$/);

/**
 * Where the phone reaches the daemon: an origin and nothing more (`https://host` or
 * `https://host:port`). The daemon does not know its own tailnet name, so the desktop states it,
 * and the device's proof signs it. Plain `http` is accepted only for a loopback address.
 */
export const PairingEndpointSchema = z
  .string()
  .max(300)
  .refine((value) => {
    let url: URL;
    try {
      url = new URL(value);
    } catch {
      return false;
    }
    if (url.origin !== value) return false;
    if (url.protocol === "https:") return true;
    return url.protocol === "http:" && ["127.0.0.1", "localhost", "[::1]"].includes(url.hostname);
  }, "an https origin, with no path");

/** Which runs and workflows a device may be shown. Never a plan list: a device holds no plan grant. */
export const DeviceScopeSchema = z
  .object({
    workflows: z.union([z.literal("*"), z.array(z.string().min(1).max(200)).min(1).max(100)]),
    runs: z.enum(["all", "owned"]),
  })
  .strict();
export type DeviceScope = z.infer<typeof DeviceScopeSchema>;

/** Most workflows one enrollment's launch catalog may list. */
export const DEVICE_LAUNCH_CATALOG_MAX = 20;

/** What artifact body text an enrollment may be sent. See {@link DevicePolicySchema}. */
export const DEVICE_ARTIFACT_BODIES = ["none", "allowlisted"] as const;
export type DeviceArtifactBodies = (typeof DEVICE_ARTIFACT_BODIES)[number];

/**
 * Reserved: one workflow a device would start (`mobile.commandSubmit` kind `launch`), pinned to
 * the revision the owner reviewed. No daemon serves `launch` yet, so `devices.setPolicy` refuses
 * a non-empty list (`NOT_SUPPORTED`, `reason: "launch-not-available"`) rather than store a grant
 * that would start to mean something later without the owner being asked again.
 */
export const DeviceLaunchEntrySchema = z
  .object({
    workflowId: z.string().min(1).max(200),
    workflowRevision: z.string().min(1).max(200),
    workflowVersion: z.string().min(1).max(100).optional(),
  })
  .strict();
export type DeviceLaunchEntry = z.infer<typeof DeviceLaunchEntrySchema>;

/**
 * What an enrollment may do beyond reading. `commands` (protocol 2.124) lets the device answer
 * durable gates and cancel runs in its own scope, each confirmed with its confirmation key: the
 * daemon gives the device's own credential exactly the grant those two kinds need, and takes it
 * away again with `read-only`. Only the owner sets it (`devices.setPolicy`, `devices.manage`); a
 * device can never call that method, so it can never upgrade itself. A daemon that does not
 * serve commands refuses `commands`, so a stored policy never names something a daemon would
 * later start honouring by itself. `launch` is reserved (see {@link DeviceLaunchEntrySchema}),
 * and allowed only with `commands`.
 */
export const DevicePolicySchema = z
  .object({
    mode: z.enum(["read-only", "commands"]),
    /**
     * Whether a phone may be sent artifact body text (#472). A media type on the mobile allowlist
     * is a format, not a disclosure decision: a note or a log can hold user data no secret catalog
     * knows. `none` (the default, and what an absent value means) keeps every body on the desktop
     * and the phone sees artifact metadata only. `allowlisted` is the owner's explicit grant to
     * send the text of allowlisted prose types (plain text, Markdown) to this one enrollment. On
     * a daemon with the `remote-files` flag on it is also the grant to send the pictures, sounds,
     * videos and PDFs of a run (`MOBILE_FILE_TYPES`, protocol 2.198).
     */
    artifactBodies: z.enum(DEVICE_ARTIFACT_BODIES).optional(),
    launch: z.array(DeviceLaunchEntrySchema).max(DEVICE_LAUNCH_CATALOG_MAX).optional(),
  })
  .strict()
  .refine((policy) => policy.mode === "commands" || policy.launch === undefined, {
    path: ["launch"],
    message: "a launch catalog needs the commands mode",
  })
  .refine(
    (policy) =>
      policy.launch === undefined ||
      new Set(policy.launch.map((entry) => entry.workflowId)).size === policy.launch.length,
    { path: ["launch"], message: "a workflow is listed once" },
  );
export type DevicePolicy = z.infer<typeof DevicePolicySchema>;

// ------------------------------------------------------------------ pairBegin

export const DevicesPairBeginParamsSchema = z
  .object({
    /** The device's name in the inventory until the owner renames it. */
    label: Label,
    endpoint: PairingEndpointSchema,
    /** Default: every workflow and every run. */
    scope: DeviceScopeSchema.optional(),
    /** Default and most: `PAIRING_MAX_TTL_SECONDS`. */
    ttlSeconds: z.number().int().min(PAIRING_MIN_TTL_SECONDS).max(PAIRING_MAX_TTL_SECONDS).optional(),
  })
  .strict();
export type DevicesPairBeginParams = z.infer<typeof DevicesPairBeginParamsSchema>;

/** What the QR code holds. `pairingToken` is a bearer credential: show it, never log or store it. */
export const PairingPayloadSchema = z
  .object({
    v: z.literal(1),
    endpoint: PairingEndpointSchema,
    workspaceId: z.string().min(1).max(200),
    pairingId: Id,
    pairingToken: z.string().min(1).max(200),
    expiresAt: z.string(),
  })
  .strict();
export type PairingPayload = z.infer<typeof PairingPayloadSchema>;

export const DevicesPairBeginResultSchema = z.object({
  pairingId: Id,
  /** The enrollment this pairing becomes. `devices.revoke` with it cancels the pairing. */
  enrollmentId: Id,
  payload: PairingPayloadSchema,
  expiresAt: z.string(),
});
export type DevicesPairBeginResult = z.infer<typeof DevicesPairBeginResultSchema>;

// ------------------------------------------------------------------ pairClaim

export const DevicesPairClaimParamsSchema = z
  .object({
    pairingId: Id,
    /** The workspace the phone read from the payload. Another workspace voids the pairing. */
    workspaceId: z.string().min(1).max(200),
    /** The device's P-256 public key: SubjectPublicKeyInfo, DER, base64. */
    deviceKey: Base64(200),
    deviceName: Label,
    platform: z.string().regex(/^[a-z][a-z0-9-]{0,31}$/),
    appVersion: z.string().regex(/^[A-Za-z0-9][A-Za-z0-9.+_-]{0,63}$/),
    /** ECDSA P-256 SHA-256 over `pairingProofMessage`, DER, base64. */
    proof: Base64(200),
    /**
     * A second P-256 public key (SubjectPublicKeyInfo, DER, base64), made with user-presence
     * access control, that signs mobile commands (protocol 2.124). Optional: a device paired
     * without one reads, and its owner cannot enable commands for it until it pairs again. It
     * must differ from `deviceKey`, and `proof` covers it (`pairingProofMessage`).
     */
    confirmKey: Base64(200).optional(),
  })
  .strict();
export type DevicesPairClaimParams = z.infer<typeof DevicesPairClaimParamsSchema>;

export const DevicesPairClaimResultSchema = z.object({
  pairingId: Id,
  state: z.literal("claimed"),
  expiresAt: z.string(),
});
export type DevicesPairClaimResult = z.infer<typeof DevicesPairClaimResultSchema>;

// ---------------------------------------------------------------- pairConfirm

export const PairingCodeSchema = z.string().regex(/^[0-9]{6}$/);

export const DevicesPairConfirmParamsSchema = z.object({ pairingId: Id, code: PairingCodeSchema }).strict();
export type DevicesPairConfirmParams = z.infer<typeof DevicesPairConfirmParamsSchema>;

export const DevicesPairConfirmResultSchema = z.object({
  pairingId: Id,
  enrollmentId: Id,
  state: z.literal("confirmed"),
});
export type DevicesPairConfirmResult = z.infer<typeof DevicesPairConfirmResultSchema>;

// ----------------------------------------------------------------- pairStatus

export const DevicesPairStatusParamsSchema = z
  .object({
    pairingId: Id,
    /**
     * Only in answer to a `confirmed` status: an ECDSA P-256 SHA-256 signature (DER, base64) by
     * the claimed device key over `pairingDeliveryProofMessage(...)` with that answer's nonce.
     * Absent, the call is a poll and never returns a credential.
     */
    proof: Base64(200).optional(),
  })
  .strict();
export type DevicesPairStatusParams = z.infer<typeof DevicesPairStatusParamsSchema>;

/** The device credential, delivered once. `token` is the bearer the phone keeps in its keychain. */
export const DeviceCredentialSchema = z.object({
  token: z.string().min(1).max(200),
  credentialId: z.string().min(1).max(64),
  enrollmentId: Id,
  workspaceId: z.string().min(1).max(200),
  principalId: z.string().min(1).max(64),
  policyRevision: z.string().min(1).max(64),
  expiresAt: z.string(),
});
export type DeviceCredential = z.infer<typeof DeviceCredentialSchema>;

/** What a confirmed pairing asks the device to sign. Not a secret: only the key's signature counts. */
export const PairingDeliveryChallengeSchema = z.object({
  nonce: z.string().regex(/^[A-Za-z0-9_-]{32,64}$/),
  /** After this the nonce is refused. Poll again for a new one. */
  expiresAt: z.string(),
});
export type PairingDeliveryChallenge = z.infer<typeof PairingDeliveryChallengeSchema>;

export const DevicesPairStatusResultSchema = z.discriminatedUnion("state", [
  /** Not claimed yet: only a phone that lost its claim's answer sees this. */
  z.object({ pairingId: Id, state: z.literal("open"), expiresAt: z.string() }),
  /** Claimed, and waiting for the desktop to confirm the code. */
  z.object({ pairingId: Id, state: z.literal("claimed"), expiresAt: z.string() }),
  /**
   * Confirmed by the owner, and waiting for the device to prove it holds the confirmed key. Polls
   * get the same challenge while it is live. A new nonce is made only after it expires or after a
   * proof, valid or not, has spent it.
   */
  z.object({
    pairingId: Id,
    state: z.literal("confirmed"),
    /** The enrollment the pairing becomes: part of what the device signs. */
    enrollmentId: Id,
    challenge: PairingDeliveryChallengeSchema,
    expiresAt: z.string(),
  }),
  /**
   * The answer to a valid `proof`. It is given once; the pairing token is refused afterwards.
   */
  z.object({ pairingId: Id, state: z.literal("paired"), credential: DeviceCredentialSchema }),
]);
export type DevicesPairStatusResult = z.infer<typeof DevicesPairStatusResultSchema>;

// ------------------------------------------------------------------ inventory

/** One enrollment. The device key is shown as its SHA-256 fingerprint, never whole. */
export const DeviceViewSchema = z.object({
  enrollmentId: Id,
  /** The human principal the device acts as. */
  principal: z.string(),
  credentialId: z.string(),
  label: z.string(),
  platform: z.string(),
  appVersion: z.string(),
  /** `sha256:` and the hex digest of the device key's SPKI DER bytes. */
  deviceKeyFingerprint: z.string().regex(/^sha256:[0-9a-f]{64}$/),
  /**
   * The confirmation key's fingerprint, when the device registered one at pairing (protocol
   * 2.124). Without one, `devices.setPolicy` refuses the `commands` mode.
   */
  confirmKeyFingerprint: z
    .string()
    .regex(/^sha256:[0-9a-f]{64}$/)
    .optional(),
  scope: DeviceScopeSchema,
  policy: DevicePolicySchema,
  /** Opaque; compared for equality only. Changes whenever the policy is set. */
  policyRevision: z.string(),
  state: z.enum(["active", "expired", "revoked"]),
  createdAt: z.string(),
  lastSeenAt: z.string().optional(),
  expiresAt: z.string(),
  revokedAt: z.string().optional(),
  /** Whether alerts reach this device (#475, protocol 2.123). Absent from a daemon before it. */
  push: DevicePushHealthSchema.optional(),
});
export type DeviceView = z.infer<typeof DeviceViewSchema>;

/** A pairing in progress. `device` and its `code` appear once a phone has claimed it. */
export const PairingViewSchema = z.object({
  pairingId: Id,
  enrollmentId: Id,
  label: z.string(),
  state: z.enum(["open", "claimed", "confirmed"]),
  createdAt: z.string(),
  expiresAt: z.string(),
  device: z
    .object({
      name: z.string(),
      platform: z.string(),
      appVersion: z.string(),
      deviceKeyFingerprint: z.string().regex(/^sha256:[0-9a-f]{64}$/),
      /** The code the phone shows too, when its key is the one that claimed. */
      code: PairingCodeSchema,
    })
    .optional(),
});
export type PairingView = z.infer<typeof PairingViewSchema>;

export const DevicesListParamsSchema = z.object({}).strict();
export type DevicesListParams = z.infer<typeof DevicesListParamsSchema>;

export const DevicesListResultSchema = z.object({
  /** Every enrollment, revoked ones included, newest first. */
  devices: z.array(DeviceViewSchema),
  /** Pairings that can still finish. */
  pairings: z.array(PairingViewSchema),
  asOf: z.string(),
});
export type DevicesListResult = z.infer<typeof DevicesListResultSchema>;

export const DevicesRenameParamsSchema = z.object({ enrollmentId: Id, label: Label }).strict();
export type DevicesRenameParams = z.infer<typeof DevicesRenameParamsSchema>;

export const DeviceResultSchema = z.object({ device: DeviceViewSchema });
export type DevicesRenameResult = z.infer<typeof DeviceResultSchema>;
export type DevicesSetPolicyResult = z.infer<typeof DeviceResultSchema>;

export const DevicesRevokeParamsSchema = z.object({ enrollmentId: Id }).strict();
export type DevicesRevokeParams = z.infer<typeof DevicesRevokeParamsSchema>;

export const DevicesRevokeResultSchema = z.object({
  enrollmentId: Id,
  /** What the id named: an enrolled device, or a pairing that had not finished. */
  kind: z.enum(["device", "pairing"]),
  /** False when it was already revoked. */
  revoked: z.boolean(),
});
export type DevicesRevokeResult = z.infer<typeof DevicesRevokeResultSchema>;

/**
 * The whole policy is replaced: a call that does not name `artifactBodies` withdraws it. To
 * change the mode alone and keep the grant, call `devices.setMode` (protocol 2.171).
 */
export const DevicesSetPolicyParamsSchema = z.object({ enrollmentId: Id, policy: DevicePolicySchema }).strict();
export type DevicesSetPolicyParams = z.infer<typeof DevicesSetPolicyParamsSchema>;

/**
 * `devices.setMode` (#476, protocol 2.171): set an enrollment's mode alone. The daemon keeps the
 * artifact-body grant it holds, read in the same registry transaction that sets the mode, so a
 * caller switching modes from a list that has gone stale neither restores a withdrawn grant nor
 * widens one. Everything else is as `devices.setPolicy`: `devices.manage`, a new
 * `policyRevision`, `commands` refused without a confirmation key or where commands are not
 * served, and a revoked or unknown enrollment refused. A daemon before 2.171 does not list it in
 * `hello.methods`; a client then refuses rather than read the policy and write it back.
 */
export const DevicesSetModeParamsSchema = z
  .object({ enrollmentId: Id, mode: z.enum(["read-only", "commands"]) })
  .strict();
export type DevicesSetModeParams = z.infer<typeof DevicesSetModeParamsSchema>;
export type DevicesSetModeResult = z.infer<typeof DeviceResultSchema>;
