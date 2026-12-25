//! The device registry (#472): which phones are enrolled, and which pairings are in progress.
//!
//! It is a record of enrollments, not a second principal store. Authority is the credential
//! (credentials.rs): each enrollment names the one credential that speaks for it, and revoking
//! that credential is what ends the device's access. The registry adds what a credential does
//! not hold: the device's public key, its label and platform, its policy, and the pairing that
//! has not finished yet. Nothing here is a secret. A pairing's token and a device's token are
//! credentials, hashed in the credentials file and never written here.
//!
//! The file is `devices.json` beside the credentials file, readable by its owner alone, replaced
//! atomically and changed only under a cross-process lock, so the daemon and `orrery devices`
//! never interleave. Every change re-reads the file under that lock first. A file that cannot be
//! read or parsed fails closed: nothing pairs and nothing is listed until it is fixed, and no
//! credential gains anything from that, because the registry grants nothing.
//!
//! Push addresses live in a separate file, `device-push.json`, on purpose: a push token is an
//! address, and a file of addresses can never create or restore an enrollment. This module only
//! removes an entry from it, when a device is revoked.

use std::cell::RefCell;
use std::fmt;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject, OrreryError, Result, json};
use p256::ecdsa::signature::Verifier as _;
use p256::ecdsa::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

use crate::credentials::{check_scope, enrollment_id};
use crate::parse::present;
use crate::principal::ResourceScope;
use crate::private_file::{self, write_private_file};
use crate::stand_in::with_file_lock;

pub const DEVICES_FILE: &str = "devices.json";
pub const DEVICE_PUSH_FILE: &str = "device-push.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceMode {
    ReadOnly,
    Commands,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactBodies {
    None,
    Allowlisted,
}

/// A workflow a device may start, pinned to a reviewed revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLaunch {
    pub workflow_id: String,
    pub workflow_revision: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePolicyRecord {
    pub mode: DeviceMode,
    /// Absent is `none`: artifact bodies stay on the desktop unless the owner granted more.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub artifact_bodies: Option<ArtifactBodies>,
    /// The workflows the device may start (protocol 2.124), each pinned to a reviewed revision.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub launch: Option<Vec<DeviceLaunch>>,
}

/// One command a device submitted (protocol 2.124), kept so that a resubmission of the same
/// `command_id` is checked against what was first signed, and so that `mobile.commandGet` answers
/// only for this enrollment. `digest` covers the kind, target, payload and presentation revision;
/// `nonce` is the one the first submission spent, which a resubmission must have signed too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCommandRecord {
    pub command_id: String,
    pub kind: String,
    pub digest: String,
    pub nonce: String,
    pub presentation_revision: String,
    /// What the presentation rested on (an answer's #474 revision), handed back on a resubmission.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    pub target: IndexMap<String, String>,
    pub at: String,
}

/// Commands kept per enrollment; the oldest is forgotten first.
pub const DEVICE_COMMANDS_KEPT: usize = 200;

/// A challenge that can be answered until it expires.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Challenge {
    pub nonce: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRecord {
    pub enrollment_id: String,
    /// The human principal the device acts as.
    pub principal: String,
    /// The credential that speaks for this enrollment now.
    pub credential_id: String,
    /// The device's P-256 public key: SubjectPublicKeyInfo, DER, base64.
    pub device_key: String,
    /// The user-presence key that signs commands (protocol 2.124): P-256 SPKI, DER, base64, set
    /// only from the claim the owner confirmed. Absent: the owner cannot enable commands.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub confirm_key: Option<String>,
    pub label: String,
    pub platform: String,
    pub app_version: String,
    pub scope: ResourceScope,
    pub policy: DevicePolicyRecord,
    pub policy_revision: String,
    pub created_at: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    pub expires_at: String,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    /// The renewal challenge that can be answered now (`mobile.renew`, protocol 2.122). One at a
    /// time, removed by the first proof that names it, whether or not that proof holds: the same
    /// rule as a pairing's delivery challenge. A daemon from before renewal drops the key.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub renewal: Option<Challenge>,
    /// The commands this enrollment submitted, newest last (protocol 2.124).
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<DeviceCommandRecord>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PairingState {
    Open,
    Claimed,
    Confirmed,
}

/// What the claiming phone said about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimedDevice {
    pub key: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    /// The confirmation key the claim registered, if any (protocol 2.124).
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub confirm_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingRecord {
    pub pairing_id: String,
    /// The enrollment this pairing becomes when it finishes.
    pub enrollment_id: String,
    /// Who began it, and so who the device will act as and who may confirm it.
    pub principal: String,
    /// The single-use pairing credential.
    pub credential_id: String,
    pub label: String,
    pub endpoint: String,
    pub scope: ResourceScope,
    pub state: PairingState,
    /// Claims that failed their proof, and confirmations with the wrong code.
    pub failed_claims: i64,
    pub failed_confirms: i64,
    /// Delivery proofs that failed: a wrong key, a nonce already used or expired, or none issued.
    pub failed_deliveries: i64,
    /// The delivery challenge that can be answered now, once the pairing is confirmed. One at a
    /// time, returned to every poll until it expires, and removed by the first proof that arrives,
    /// whether or not that proof holds. A nonce is
    /// not a secret: only a signature by the claimed key over it earns the credential.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Challenge>,
    pub created_at: String,
    pub expires_at: String,
    /// What the claiming phone said about itself, once it has claimed.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub device: Option<ClaimedDevice>,
}

/// `devices.json`, without its `version: 1`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceFile {
    pub devices: Vec<DeviceRecord>,
    pub pairings: Vec<PairingRecord>,
}

fn need(holds: bool, what: &str) -> std::result::Result<(), String> {
    if holds {
        Ok(())
    } else {
        Err(format!("{what}: Invalid input"))
    }
}

impl DeviceFile {
    fn parse(text: &str) -> std::result::Result<DeviceFile, String> {
        #[derive(Deserialize)]
        struct Versioned {
            version: i64,
            devices: Vec<DeviceRecord>,
            pairings: Vec<PairingRecord>,
        }
        let value = orrery_js::json::parse(text).map_err(|e| e.to_string())?;
        let Versioned {
            version,
            devices,
            pairings,
        } = orrery_js::json::from_value(value).map_err(|e| e.to_string())?;
        need(version == 1, "version")?;
        let file = DeviceFile { devices, pairings };
        file.check()?;
        Ok(file)
    }

    /// What `DeviceFileSchema` checks beyond the shape.
    fn check(&self) -> std::result::Result<(), String> {
        let some = |text: &String| !text.is_empty();
        let some_if = |text: &Option<String>| text.as_ref().is_none_or(some);
        for device in &self.devices {
            need(enrollment_id(&device.enrollment_id), "enrollmentId")?;
            need(some(&device.principal), "principal")?;
            need(some(&device.credential_id), "credentialId")?;
            need(some(&device.device_key), "deviceKey")?;
            need(some_if(&device.confirm_key), "confirmKey")?;
            check_scope(&device.scope)?;
            for launch in device.policy.launch.iter().flatten() {
                let named = some(&launch.workflow_id) && some(&launch.workflow_revision);
                need(named && some_if(&launch.workflow_version), "policy.launch")?;
            }
            need(some(&device.policy_revision), "policyRevision")?;
            need(
                device.renewal.as_ref().is_none_or(|renewal| some(&renewal.nonce)),
                "renewal.nonce",
            )?;
            for command in device.commands.iter().flatten() {
                let DeviceCommandRecord {
                    command_id,
                    kind,
                    digest,
                    nonce,
                    presentation_revision,
                    ..
                } = command;
                need(
                    [command_id, kind, digest, nonce, presentation_revision]
                        .into_iter()
                        .all(some),
                    "commands",
                )?;
            }
        }
        for pairing in &self.pairings {
            need(enrollment_id(&pairing.pairing_id), "pairingId")?;
            need(enrollment_id(&pairing.enrollment_id), "enrollmentId")?;
            need(some(&pairing.principal), "principal")?;
            need(some(&pairing.credential_id), "credentialId")?;
            check_scope(&pairing.scope)?;
            let counts = [
                pairing.failed_claims,
                pairing.failed_confirms,
                pairing.failed_deliveries,
            ];
            need(counts.iter().all(|count| *count >= 0), "failedClaims")?;
            need(
                pairing.delivery.as_ref().is_none_or(|delivery| some(&delivery.nonce)),
                "delivery.nonce",
            )?;
            let keyed = |device: &ClaimedDevice| some(&device.key) && some_if(&device.confirm_key);
            need(pairing.device.as_ref().is_none_or(keyed), "device.key")?;
        }
        Ok(())
    }

    fn text(&self) -> String {
        let devices = orrery_js::json::to_value(&self.devices);
        let pairings = orrery_js::json::to_value(&self.pairings);
        let file = json!({ "version": 1, "devices": devices, "pairings": pairings });
        format!("{}\n", orrery_js::json::stringify_indent(&file, 2))
    }
}

/// `DeviceRegistryError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceRegistryError(pub String);

impl fmt::Display for DeviceRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DeviceRegistryError {}

/// Where a registry is kept. One in memory, for tests and embedders, serializes its own transactions;
/// a file's lock does it otherwise.
enum Kept {
    File(PathBuf),
    Memory {
        file: RefCell<DeviceFile>,
        queue: tokio::sync::Mutex<()>,
    },
}

pub struct DeviceRegistry(Kept);

impl DeviceRegistry {
    pub fn in_memory() -> Self {
        DeviceRegistry(Kept::Memory {
            file: RefCell::default(),
            queue: tokio::sync::Mutex::new(()),
        })
    }

    pub fn open(file: impl Into<PathBuf>) -> Result<Self> {
        let registry = DeviceRegistry(Kept::File(file.into()));
        // A malformed file at startup is a configuration error, not a quiet empty registry.
        registry.read()?;
        Ok(registry)
    }

    /// The registry as it is on disk now. Fails when the file cannot be read or parsed.
    pub fn read(&self) -> Result<DeviceFile> {
        let file = match &self.0 {
            Kept::Memory { file, .. } => return Ok(file.borrow().clone()),
            Kept::File(file) => file,
        };
        let text = match private_file::read(file) {
            Ok(text) => text,
            // No file is an empty registry: nothing has been paired yet.
            Err(error) if error.errno() == Some("ENOENT") => return Ok(DeviceFile::default()),
            Err(error) => {
                let message = format!("cannot read the device registry: {}", error.message());
                return Err(OrreryError::foreign(DeviceRegistryError(message)));
            }
        };
        // The message names the problem; the file holds no secret it could repeat.
        DeviceFile::parse(&text).map_err(|message| {
            OrreryError::foreign(DeviceRegistryError(format!(
                "the device registry is not valid: {message}"
            )))
        })
    }

    /// Change the registry under its lock. `change` gets the file as it is now and may edit it in
    /// place; what it leaves is written when it returns, and nothing is written when it fails. It
    /// may await, so a credential can be issued or revoked inside the same critical section.
    pub async fn transaction<T>(&self, change: impl AsyncFnOnce(&mut DeviceFile) -> Result<T>) -> Result<T> {
        let run = async || {
            let mut draft = self.read()?;
            let result = change(&mut draft).await?;
            draft.check().map_err(OrreryError::plain)?;
            match &self.0 {
                Kept::File(file) => write_private_file(file, &draft.text())?,
                Kept::Memory { file, .. } => {
                    file.replace(draft);
                }
            }
            Ok(result)
        };
        match &self.0 {
            Kept::Memory { queue, .. } => {
                let _turn = queue.lock().await;
                run().await
            }
            Kept::File(file) => {
                private_file::create_parent(file)?;
                with_file_lock(&private_file::lock_of(file), run).await
            }
        }
    }
}

/// Delete one enrollment's push address, if the address file has one. The file belongs to the
/// push work that follows this (#475); here it is only ever shrunk. A file that cannot be parsed
/// is replaced by an empty one: losing every address is safe, keeping a revoked device's is not.
/// Returns whether an address was removed.
pub async fn remove_push_address(file: &Path, enrollment_id: &str) -> Result<bool> {
    private_file::create_parent(file)?;
    with_file_lock(&private_file::lock_of(file), async || {
        let text = match private_file::read(file) {
            Ok(text) => text,
            Err(error) if error.errno() == Some("ENOENT") => return Ok(false),
            Err(error) => return Err(error),
        };
        // The file's generation high-water mark (push/addresses) is kept, so a later registration
        // is still newer than this removed one.
        let (generation, addresses) = match push_addresses(&text) {
            Some((generation, addresses)) => (generation, Some(addresses)),
            None => (None, None),
        };
        let had = addresses
            .as_ref()
            .is_some_and(|addresses| addresses.contains_key(enrollment_id));
        if addresses.is_some() && !had {
            return Ok(false);
        }
        let mut kept = addresses.unwrap_or_default();
        kept.shift_remove(enrollment_id);
        let mut out = JsonObject::new();
        out.insert("version".to_owned(), 1.into());
        if let Some(generation) = generation {
            out.insert("generation".to_owned(), generation.into());
        }
        out.insert("addresses".to_owned(), kept.into());
        write_private_file(
            file,
            &format!("{}\n", orrery_js::json::stringify_indent(&Json::Object(out), 2)),
        )?;
        Ok(had)
    })
    .await
}

fn push_addresses(text: &str) -> Option<(Option<i64>, JsonObject)> {
    let Json::Object(mut file) = orrery_js::json::parse(text).ok()? else {
        return None;
    };
    if file.get("version")?.as_i64()? != 1 {
        return None;
    }
    let generation = match file.get("generation") {
        None => None,
        Some(generation) => Some(generation.as_i64().filter(|generation| *generation >= 0)?),
    };
    match file.shift_remove("addresses")? {
        Json::Object(addresses) => Some((generation, addresses)),
        _ => None,
    }
}

// ------------------------------------------------------------------ device keys

/// A device key that passed every check: its canonical SPKI DER bytes and the key itself.
#[derive(Clone, Debug)]
pub struct DeviceKey {
    pub der: Vec<u8>,
    key: VerifyingKey,
}

/// A P-256 SubjectPublicKeyInfo in DER up to the point: `id-ecPublicKey` with the named curve
/// `prime256v1`, then a bit string of 65 bytes, or of 33 for a compressed point.
const SPKI_UNCOMPRESSED: &[u8] = &[
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce,
    0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];
const SPKI_COMPRESSED: &[u8] = &[
    0x30, 0x39, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce,
    0x3d, 0x03, 0x01, 0x07, 0x03, 0x22, 0x00,
];

/// `Buffer.from(encoded, "base64")`, when `encoded` is the one text Node writes for those bytes.
fn strict_base64(encoded: &str) -> Option<Vec<u8>> {
    let bytes = orrery_js::buffer::from_base64(encoded);
    (orrery_js::buffer::to_base64(&bytes) == encoded).then_some(bytes)
}

/// Read a device's public key: base64 of a P-256 SubjectPublicKeyInfo in DER, in the one
/// encoding Node writes for it. Anything else (another curve, an RSA key, trailing bytes, a
/// second encoding of the same point) is refused, so one key has one byte string and the code
/// derived from those bytes means one key.
pub fn parse_device_key(encoded: &str) -> Option<DeviceKey> {
    let der = strict_base64(encoded)?;
    let compressed = der.strip_prefix(SPKI_COMPRESSED).filter(|point| point.len() == 33);
    let point = compressed.or_else(|| der.strip_prefix(SPKI_UNCOMPRESSED).filter(|point| point.len() == 65))?;
    let key = match point {
        [2 | 3, ..] if point.len() == 33 => VerifyingKey::from_sec1_bytes(point),
        [4, ..] if point.len() == 65 => VerifyingKey::from_sec1_bytes(point),
        // OpenSSL reads the hybrid form, whose first byte also says whether y is odd, and writes it back.
        [form @ (6 | 7), rest @ .., last] if point.len() == 65 && (form & 1) == (last & 1) => {
            VerifyingKey::from_sec1_bytes(&[&[4], rest, &[*last]].concat())
        }
        _ => return None,
    }
    .ok()?;
    Some(DeviceKey { der, key })
}

/// Whether `proof` (base64 DER) is the key's ECDSA P-256 SHA-256 signature over `message`.
pub fn verify_device_signature(key: &DeviceKey, message: &str, proof: &str) -> bool {
    let signature = strict_base64(proof).and_then(|bytes| Signature::from_der(&bytes).ok());
    signature.is_some_and(|signature| {
        key.key
            .verify(orrery_js::string::to_utf8(message).as_bytes(), &signature)
            .is_ok()
    })
}

/// The six digits both screens show (`PAIRING_CODE_DERIVATION` in orrery-protocol): SHA-256
/// over the key's DER bytes, `|` and the pairing id; the first four bytes as a big-endian
/// unsigned integer, modulo a million, padded to six digits.
pub fn pairing_code(device_key_der: &[u8], pairing_id: &str) -> String {
    let digest: [u8; 32] = Sha256::new()
        .chain_update(device_key_der)
        .chain_update("|")
        .chain_update(pairing_id)
        .finalize()
        .into();
    let [a, b, c, d, ..] = digest;
    format!("{:06}", u32::from_be_bytes([a, b, c, d]) % 1_000_000)
}

/// Compare two codes without telling a caller how many digits matched.
pub fn same_code(a: &str, b: &str) -> bool {
    let digest = |text: &str| <[u8; 32]>::from(Sha256::digest(text.as_bytes()));
    digest(a).ct_eq(&digest(b)).into()
}

/// `sha256:` and the hex digest of a device key's DER bytes: how the inventory names a key.
pub fn device_key_fingerprint(encoded: &str) -> String {
    let digest = Sha256::digest(orrery_js::buffer::from_base64(encoded));
    format!("sha256:{}", orrery_js::buffer::to_hex(&digest))
}
