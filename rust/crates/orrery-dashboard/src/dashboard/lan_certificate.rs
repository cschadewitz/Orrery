//! The certificate the daemon makes for its local network listener (#2015) when the owner names
//! none: P-256, self-signed, the bound address and the configured names as subject alternative
//! names, kept in the auth directory (key mode 0600) and reused across restarts, so the
//! fingerprint a person compared once stays the same.
//!
//! The certificate's DER is written here: a fixed, minimal X.509 v3 shape (no library, nothing
//! parsed from outside), byte for byte the one the TypeScript daemon makes, so either daemon
//! reuses what the other kept. An X.509 parser reads the result back before it is used.
//!
//! A certificate on file is reused while it parses, matches its key, names exactly the addresses
//! and names asked for, and has more than 30 days left. Otherwise a new one is made, and the
//! fingerprint changes; `orrery serve` and `orrery dashboard status` print it either way.
//!
//! The key's privacy is established, not assumed (`LanKeyStorage`):
//!
//! - **POSIX.** The auth directory must be a real directory owned by this user with no group or
//!   other bits, or nothing is written and the start is refused. A new key is created through
//!   `O_CREAT | O_EXCL | O_NOFOLLOW` at mode 0600 (never wider, whatever the umask), checked by
//!   its open handle, flushed and renamed into place. A key on file is opened `O_NOFOLLOW` and
//!   trusted only when that handle is a regular file with one link, owned by this user, with no
//!   group or other bits; anything else refuses the start and names the file, because a key
//!   others could read is no longer the owner's alone. The certificate beside it must be a
//!   regular file of this user's that no one else can write.
//! - **Windows (#2330).** Mode bits are not an ACL, so the plain file steps are not used. The key
//!   is kept through the first-run native layer (`orrery_sys::first_run_windows`), as the judge's
//!   budget is: in its own directory, `auth\dashboard-lan`, created by that layer with a protected
//!   DACL naming only this user and SYSTEM (never adopted from an existing one), checked with its
//!   whole ancestry and ownership on every start, and written through a flushed temporary file
//!   renamed by handle. Where that layer is not present or refuses the directory (a workspace under
//!   a folder others can write, say), nothing is written: the start makes a certificate in memory
//!   only, as before, and its fingerprint changes on every restart. An owner who wants one that
//!   lasts there names their own with `--dashboard-tls-cert`/`--dashboard-tls-key`.

use std::net::IpAddr;
use std::rc::Rc;
use std::sync::Arc;

use orrery_base::{OrreryError, Result, node_path};
use orrery_js::{buffer, date};
use orrery_sys::crypto;
use orrery_sys::error::SysResult;
use orrery_sys::first_run_windows::{
    WindowsDirectoryMode, windows_available, windows_directory, windows_private_child, windows_read, windows_write,
};
use orrery_sys::fs::{OpenFlags, RmOptions, Stat, sync as fs};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey as EcdsaKey};
use p256::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::{CertifiedKey, SigningKey, SingleCertAndKey};
use rustls::version::{TLS12, TLS13};
use x509_parser::asn1_rs::{Error, Integer, OctetString, Oid, Sequence, Tag, TaggedExplicit};
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{AlgorithmIdentifier, FromDer, X509Certificate};

use super::lan::{address_bytes, plain_address};
use crate::http_client::crypto_provider;
use orrery_auth::transport::security_error;

/// The files in the auth directory (on Windows, in its `dashboard-lan` directory).
pub const LAN_KEY_FILE: &str = "dashboard-lan.key.pem";
pub const LAN_CERT_FILE: &str = "dashboard-lan.cert.pem";
/// The Windows key's own directory under the auth directory, private by the native layer.
pub const LAN_WINDOWS_DIRECTORY: &str = "dashboard-lan";
/// The most a key or certificate file is read: either is well under 4 KiB.
const PEM_LIMIT: u32 = 16_384;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How long a made certificate lasts, and how close to its end it is replaced.
const LIFETIME_DAYS: i64 = 397;
const RENEW_DAYS: i64 = 30;

/// A certificate chain and its private key, PEM.
#[derive(Clone)]
pub struct LanTls {
    pub cert: String,
    pub key: String,
}

impl LanTls {
    /// The certificate and key checked as a pair, and the certificate's fingerprint.
    pub(super) fn checked_fingerprint(&self) -> Result<String> {
        let certificate = Certificate::read(&self.cert).ok_or_else(not_a_certificate)?;
        let matches = match signing_key_of(&self.key).as_deref().and_then(public_key_of) {
            Some(public_key) => public_key == certificate.public_key,
            // Not a key this daemon can sign with. It is still told apart from a text that is no key.
            None => match KeyKind::of_private(&self.key) {
                Some(kind) if kind == certificate.key_kind => return Err(key_not_served()),
                Some(_) => false,
                None => {
                    return Err(security_error(
                        "the dashboard's local network key is not a PEM private key",
                    ));
                }
            },
        };
        if !matches {
            return Err(security_error(
                "the dashboard's local network certificate and key do not match each other",
            ));
        }
        // What cannot be served refuses the start before a port opens.
        self.server_config()?;
        Ok(certificate.fingerprint)
    }

    /// What the local network listener serves with: TLS 1.2 or later, and HTTP/1.1 where a client asks.
    pub fn server_config(&self) -> Result<Arc<ServerConfig>> {
        let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(self.cert.as_bytes())
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| not_a_certificate())?;
        if chain.iter().any(|der| X509Certificate::from_der(der).is_err()) {
            return Err(not_a_certificate());
        }
        let key = signing_key_of(&self.key).ok_or_else(key_not_served)?;
        // `with_single_cert` would also refuse a certificate that only its verifier cannot read, such
        // as one of X.509 version 1. That is for the browser to judge.
        let served = SingleCertAndKey::from(CertifiedKey::new(chain, key));
        let mut config = ServerConfig::builder_with_provider(crypto_provider())
            .with_protocol_versions(&[&TLS13, &TLS12])
            .map_err(OrreryError::foreign)?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(served));
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(config))
    }
}

fn not_a_certificate() -> OrreryError {
    security_error("the dashboard's local network certificate is not a PEM certificate")
}

/// Node's TLS also signs with a few rarer keys, such as P-521 and RSA of other sizes.
fn key_not_served() -> OrreryError {
    security_error(
        "the dashboard's local network listener cannot serve with this key: it takes an RSA key of 2048 to 4096 bits, or a P-256, P-384 or Ed25519 key, as 'openssl genpkey' writes them",
    )
}

/// What is read of a certificate.
struct Certificate {
    /// `fingerprint256`: SHA-256 of the DER, `AB:CD:…`.
    fingerprint: String,
    /// The subject's public key, as its DER SubjectPublicKeyInfo.
    public_key: Vec<u8>,
    key_kind: KeyKind,
    /// The subject alternative names it carries, as `IP Address:…` and `DNS:…` entries, sorted.
    names: Vec<String>,
    valid_to: i64,
}

impl Certificate {
    /// The first certificate in `pem`, or `None` when there is none that parses.
    fn read(pem: &str) -> Option<Self> {
        let der = CertificateDer::from_pem_slice(pem.as_bytes()).ok()?;
        let (_, parsed) = X509Certificate::from_der(&der).ok()?;
        let names = parsed.subject_alternative_name().ok()?;
        let mut names: Vec<String> = names
            .iter()
            .flat_map(|names| &names.value.general_names)
            .map(name_text)
            .collect();
        names.sort();
        let digest = crypto::sha256(&der);
        let fingerprint: Vec<String> = digest.iter().map(|byte| format!("{byte:02X}")).collect();
        Some(Certificate {
            fingerprint: fingerprint.join(":"),
            public_key: parsed.public_key().raw.to_vec(),
            key_kind: KeyKind::of(&parsed.public_key().algorithm),
            names,
            valid_to: parsed.validity().not_after.timestamp() * 1000,
        })
    }
}

/// The first private key in `pem`, or `None` when it holds none that this daemon can serve with.
fn signing_key_of(pem: &str) -> Option<Arc<dyn SigningKey>> {
    let key = PrivateKeyDer::from_pem_slice(pem.as_bytes()).ok()?;
    crypto_provider().key_provider.load_private_key(key).ok()
}

/// The public half of a key, as its DER SubjectPublicKeyInfo.
fn public_key_of(key: &dyn SigningKey) -> Option<Vec<u8>> {
    Some(key.public_key()?.to_vec())
}

/// Which algorithm a key is for, and on which curve if it names one.
#[derive(PartialEq, Eq)]
struct KeyKind {
    algorithm: String,
    curve: Option<String>,
}

impl KeyKind {
    fn of(identifier: &AlgorithmIdentifier<'_>) -> Self {
        let curve = identifier.parameters().filter(|named| named.tag() == Tag::Oid);
        KeyKind {
            algorithm: identifier.oid().to_id_string(),
            curve: curve.and_then(|curve| Some(curve.as_oid().ok()?.to_id_string())),
        }
    }

    /// The kind of the first private key in `pem`, or `None` when there is none.
    fn of_private(pem: &str) -> Option<Self> {
        const RSA: &str = "1.2.840.113549.1.1.1";
        const ELLIPTIC_CURVE: &str = "1.2.840.10045.2.1";
        let key = PrivateKeyDer::from_pem_slice(pem.as_bytes()).ok()?;
        let (_, fields) = Sequence::from_der(key.secret_der()).ok()?;
        // Every form begins with its version.
        let (fields, _) = Integer::from_der(&fields.content).ok()?;
        match key {
            PrivateKeyDer::Pkcs8(_) => Some(Self::of(&AlgorithmIdentifier::from_der(fields).ok()?.1)),
            PrivateKeyDer::Pkcs1(_) => Some(KeyKind {
                algorithm: RSA.to_owned(),
                curve: None,
            }),
            PrivateKeyDer::Sec1(_) => {
                let (fields, _) = OctetString::from_der(fields).ok()?;
                let curve = TaggedExplicit::<Oid<'_>, Error, 0>::from_der(fields).ok();
                Some(KeyKind {
                    algorithm: ELLIPTIC_CURVE.to_owned(),
                    curve: curve.map(|(_, curve)| curve.into_inner().to_id_string()),
                })
            }
            _ => None,
        }
    }
}

fn name_text(name: &GeneralName<'_>) -> String {
    match name {
        GeneralName::DNSName(name) => format!("DNS:{name}"),
        GeneralName::IPAddress(bytes) => {
            if let Ok(v4) = <[u8; 4]>::try_from(*bytes) {
                ip_name(v4.into())
            } else if let Ok(v6) = <[u8; 16]>::try_from(*bytes) {
                ip_name(v6.into())
            } else {
                "IP Address:<invalid>".to_owned()
            }
        }
        // Never a name this daemon asks for, so the certificate is not reused.
        other => format!("other:{other}"),
    }
}

/// An address as a certificate's names are listed: IPv6 in full and upper case, with no `::`.
fn ip_name(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => format!("IP Address:{address}"),
        IpAddr::V6(address) => {
            let groups = address.segments().map(|group| format!("{group:X}"));
            format!("IP Address:{}", groups.join(":"))
        }
    }
}

// --- DER, only the few shapes a certificate needs -------------------------------------------

pub(super) mod der {
    fn length(n: usize) -> Vec<u8> {
        if n < 0x80 {
            return vec![n as u8];
        }
        let bytes: Vec<u8> = n.to_be_bytes().into_iter().skip_while(|byte| *byte == 0).collect();
        [vec![0x80 | bytes.len() as u8], bytes].concat()
    }

    pub fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        [&[tag], &*length(body.len()), body].concat()
    }

    pub fn seq(items: &[Vec<u8>]) -> Vec<u8> {
        tlv(0x30, &items.concat())
    }

    pub fn set(items: &[Vec<u8>]) -> Vec<u8> {
        tlv(0x31, &items.concat())
    }

    pub fn octets(body: &[u8]) -> Vec<u8> {
        tlv(0x04, body)
    }

    pub fn bits(body: &[u8]) -> Vec<u8> {
        tlv(0x03, &[&[0], body].concat())
    }

    pub fn explicit(n: u8, body: &[u8]) -> Vec<u8> {
        tlv(0xa0 | n, body)
    }

    pub fn oid(first: u32, second: u32, rest: &[u32]) -> Vec<u8> {
        let mut out = vec![(first * 40 + second) as u8];
        for part in rest {
            let mut chunk = vec![(part & 0x7f) as u8];
            let mut left = part >> 7;
            while left > 0 {
                chunk.insert(0, (left & 0x7f) as u8 | 0x80);
                left >>= 7;
            }
            out.extend(chunk);
        }
        tlv(0x06, &out)
    }

    /// A non-negative integer, from its bytes.
    pub fn integer(bytes: &[u8]) -> Vec<u8> {
        match bytes.first() {
            Some(first) if first & 0x80 != 0 => tlv(0x02, &[&[0], bytes].concat()),
            _ => tlv(0x02, bytes),
        }
    }

    /// `at` is an ISO time.
    pub fn time(at: &str) -> Vec<u8> {
        let digits: String = at.chars().filter(char::is_ascii_digit).take(14).collect();
        // UTCTime until 2049, GeneralizedTime from 2050 on (RFC 5280, 4.1.2.5).
        if digits.as_str() < "2050" {
            tlv(0x17, format!("{}Z", &digits[2..]).as_bytes())
        } else {
            tlv(0x18, format!("{digits}Z").as_bytes())
        }
    }

    pub fn common_name(name: &str) -> Vec<u8> {
        seq(&[set(&[seq(&[oid(2, 5, &[4, 3]), tlv(0x0c, name.as_bytes())])])])
    }

    pub fn extension(id: Vec<u8>, critical: bool, value: &[u8]) -> Vec<u8> {
        let mut items = vec![id];
        if critical {
            items.push(tlv(0x01, &[0xff]));
        }
        items.push(octets(value));
        seq(&items)
    }
}

/// What a made certificate names: IP addresses (no zone) and DNS names.
#[derive(Clone, Debug, Default)]
pub struct LanCertificateSubject {
    pub addresses: Vec<String>,
    pub names: Vec<String>,
}

impl LanCertificateSubject {
    /// The addresses as they are read. One that is no address is left out: the binding they come
    /// from was checked.
    fn ips(&self) -> impl Iterator<Item = IpAddr> {
        self.addresses
            .iter()
            .filter_map(|address| plain_address(address).parse().ok())
    }

    /// The names a certificate for it carries, as `Certificate::names` lists them.
    fn wanted(&self) -> Vec<String> {
        let mut wanted: Vec<String> = self
            .ips()
            .map(ip_name)
            .chain(self.names.iter().map(|name| format!("DNS:{name}")))
            .collect();
        wanted.sort();
        wanted
    }
}

/// `-----BEGIN CERTIFICATE-----` and the rest, 64 characters to a line.
fn certificate_pem(der: &[u8]) -> String {
    let base64 = buffer::to_base64(der);
    let mut lines = String::new();
    for (at, character) in base64.chars().enumerate() {
        if at > 0 && at % 64 == 0 {
            lines.push('\n');
        }
        lines.push(character);
    }
    format!("-----BEGIN CERTIFICATE-----\n{lines}\n-----END CERTIFICATE-----\n")
}

/// A new P-256 key. A draw outside the curve's order (one in 2^32) is drawn again.
fn new_key() -> EcdsaKey {
    loop {
        if let Ok(key) = EcdsaKey::from_slice(&crypto::random_bytes::<32>()) {
            return key;
        }
    }
}

/// A new P-256 key and a self-signed certificate for `subject`, both PEM. `now` is in milliseconds.
pub fn make_lan_certificate(subject: &LanCertificateSubject, now: i64) -> Result<LanTls> {
    use der::{bits, common_name, explicit, extension, integer, oid, seq, time, tlv};
    let failed = |_| security_error("the dashboard's local network certificate could not be made");
    let key = new_key();
    let public_key = key.verifying_key().to_public_key_der().map_err(failed)?;
    let ecdsa_sha256 = seq(&[oid(1, 2, &[840, 10045, 4, 3, 2])]);
    let mut sans: Vec<Vec<u8>> = subject.names.iter().map(|name| tlv(0x82, name.as_bytes())).collect();
    sans.extend(subject.ips().map(|address| tlv(0x87, &address_bytes(address))));
    let mut serial = crypto::random_bytes::<16>();
    serial[0] &= 0x7f;
    if serial[0] == 0 {
        serial[0] = 0x01;
    }
    let issuer = common_name("Orrery dashboard (local network)");
    let tbs = seq(&[
        explicit(0, &integer(&[2])),
        integer(&serial),
        ecdsa_sha256.clone(),
        issuer.clone(),
        seq(&[
            time(&date::to_iso_string(now - DAY_MS)),
            time(&date::to_iso_string(now + LIFETIME_DAYS * DAY_MS)),
        ]),
        issuer,
        public_key.as_bytes().to_vec(),
        explicit(
            3,
            &seq(&[
                extension(oid(2, 5, &[29, 17]), false, &seq(&sans)),
                extension(oid(2, 5, &[29, 19]), true, &seq(&[])),
                // digitalSignature only.
                extension(oid(2, 5, &[29, 15]), true, &tlv(0x03, &[0x07, 0x80])),
                // serverAuth only.
                extension(oid(2, 5, &[29, 37]), false, &seq(&[oid(1, 3, &[6, 1, 5, 5, 7, 3, 1])])),
            ]),
        ),
    ]);
    let signature: Signature = key.sign(&tbs);
    let certificate = seq(&[tbs, ecdsa_sha256, bits(signature.to_der().as_bytes())]);
    let key = key
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|_| security_error("the dashboard's local network key could not be made"))?;
    Ok(LanTls {
        cert: certificate_pem(&certificate),
        key: key.to_string(),
    })
}

/// How the key's privacy is established on this machine. `LanKeyStorage::system()` outside tests;
/// tests replace the user and what a stat reports, to reach every refusal without a second account
/// or a Windows runner.
#[derive(Clone)]
pub struct LanKeyStorage {
    pub platform: LanKeyPlatform,
    /// `lstat`: a path's own entry, never a link's target.
    pub lstat: Rc<dyn Fn(&str) -> SysResult<Stat>>,
    /// `fstat`: what an open handle is.
    pub fstat: Rc<dyn Fn(&fs::File) -> SysResult<Stat>>,
}

#[derive(Clone)]
pub enum LanKeyPlatform {
    /// Owner and mode bits say who can read a file. `uid` is this process's user.
    Posix { uid: u32 },
    /// The first-run native layer, or `None` where it is not present: the key is then kept in
    /// memory only.
    Windows(Option<Rc<dyn WindowsLanKeyBoundary>>),
}

impl LanKeyStorage {
    /// `NODE_LAN_KEY_STORAGE`: this machine.
    pub fn system() -> Self {
        #[cfg(unix)]
        let platform = LanKeyPlatform::Posix {
            uid: rustix::process::getuid().as_raw(),
        };
        #[cfg(windows)]
        let platform = LanKeyPlatform::Windows(windows_lan_key_boundary());
        LanKeyStorage {
            platform,
            lstat: Rc::new(|path| fs::lstat(path)),
            fstat: Rc::new(fs::File::stat),
        }
    }
}

/// The first-run native Windows layer as the key uses it (`orrery_sys::first_run_windows`). Each call
/// fails on anything it cannot verify.
pub trait WindowsLanKeyBoundary {
    /// Verifies a directory: plain, owned by this user, a protected owner-only DACL, safe ancestry.
    fn directory(&self, path: &str) -> Result<()>;
    /// Creates one directory under an existing parent with a protected owner-only DACL. Never
    /// adopts one.
    fn mkdir_private(&self, path: &str) -> Result<()>;
    /// Reads a regular, single-link file with a safe ACL in a verified private directory.
    fn read(&self, path: &str, limit: u32) -> Result<String>;
    /// Replaces one of the two fixed files: owner-only temporary file, flushed, renamed by handle.
    fn replace(&self, path: &str, text: &str) -> Result<()>;
}

/// That layer itself.
pub(super) struct FirstRunLayer;

impl WindowsLanKeyBoundary for FirstRunLayer {
    fn directory(&self, path: &str) -> Result<()> {
        windows_directory(path, WindowsDirectoryMode::Directory).map(drop)
    }

    fn mkdir_private(&self, path: &str) -> Result<()> {
        windows_private_child(path, None).map(drop)
    }

    fn read(&self, path: &str, limit: u32) -> Result<String> {
        windows_read(path, limit)
    }

    fn replace(&self, path: &str, text: &str) -> Result<()> {
        windows_write(path, text, true)
    }
}

/// The first-run layer, or `None` where there is none. That is settled first, so that every later
/// failure is a refusal by the layer.
pub fn windows_lan_key_boundary() -> Option<Rc<dyn WindowsLanKeyBoundary>> {
    windows_available().then(|| Rc::new(FirstRunLayer) as _)
}

/// Why `info` is not a file only its owner can read and write, or `None`.
fn private_file_refusal(info: &Stat, uid: u32) -> Option<String> {
    if !info.is_file() {
        return Some("it is not a regular file".to_owned());
    }
    if info.nlink != 1 {
        return Some("it has more than one link".to_owned());
    }
    if info.uid != uid {
        return Some("another user owns it".to_owned());
    }
    if info.mode & 0o077 != 0 {
        return Some(format!(
            "its mode is {:04o}, readable or writable by others",
            info.mode & 0o777
        ));
    }
    None
}

/// The auth directory checked: a real directory, this user's, with no group or other bits.
fn check_directory(dir: &str, storage: &LanKeyStorage, uid: u32) -> Result<()> {
    let info = (storage.lstat)(dir).map_err(|_| {
        security_error(format!(
            "the auth directory '{dir}' cannot be read to keep the dashboard's key there"
        ))
    })?;
    let why = if !info.is_directory() {
        "it is not a directory".to_owned()
    } else if info.uid != uid {
        "another user owns it".to_owned()
    } else if info.mode & 0o077 != 0 {
        format!("its mode is {:04o}, open to others", info.mode & 0o777)
    } else {
        return Ok(());
    };
    Err(security_error(format!(
        "the dashboard's local network key cannot be kept private in '{dir}': {why}. Make it 0700 and yours, or name your own certificate with --dashboard-tls-cert and --dashboard-tls-key"
    )))
}

fn what(path: &str) -> &'static str {
    if path.ends_with(LAN_KEY_FILE) {
        "key"
    } else {
        "certificate"
    }
}

/// A file read through one handle that was checked first; `None` when it does not exist.
fn read_checked(
    path: &str,
    storage: &LanKeyStorage,
    check: impl Fn(&Stat) -> Option<String>,
) -> Result<Option<String>> {
    let file = match fs::open(path, OpenFlags::RDONLY | OpenFlags::NOFOLLOW) {
        Ok(file) => file,
        Err(error) if error.is("ENOENT") => return Ok(None),
        Err(error) => {
            return Err(security_error(format!(
                "the dashboard's local network {} '{path}' cannot be opened safely ({}); remove it and a new one is made",
                what(path),
                error.code
            )));
        }
    };
    if let Some(why) = check(&(storage.fstat)(&file)?) {
        return Err(security_error(format!(
            "the dashboard's local network {} '{path}' is not private: {why}. Remove it and a new one is made (its fingerprint changes), or name your own with --dashboard-tls-cert and --dashboard-tls-key",
            what(path)
        )));
    }
    Ok(Some(buffer::to_utf8(&file.read_file()?)))
}

/// The certificate on file, when it may be used again for `subject` at `now`. Fails when it is not
/// private.
fn reusable(
    dir: &str,
    subject: &LanCertificateSubject,
    now: i64,
    storage: &LanKeyStorage,
    uid: u32,
) -> Result<Option<LanTls>> {
    let key = read_checked(&node_path::join(&[dir, LAN_KEY_FILE]), storage, |info| {
        private_file_refusal(info, uid)
    })?;
    let cert = read_checked(&node_path::join(&[dir, LAN_CERT_FILE]), storage, |info| {
        let why = if !info.is_file() {
            "it is not a regular file"
        } else if info.uid != uid {
            "another user owns it"
        } else if info.mode & 0o022 != 0 {
            "others can write it"
        } else {
            return None;
        };
        Some(why.to_owned())
    })?;
    Ok(fits(cert, key, subject, now))
}

/// The pair, when it parses, matches, still names `subject` and has more than 30 days left.
fn fits(cert: Option<String>, key: Option<String>, subject: &LanCertificateSubject, now: i64) -> Option<LanTls> {
    let (cert, key) = (cert?, key?);
    let parsed = Certificate::read(&cert)?;
    if public_key_of(&*signing_key_of(&key)?)? != parsed.public_key
        || parsed.valid_to - now < RENEW_DAYS * DAY_MS
        || parsed.names != subject.wanted()
    {
        return None;
    }
    Some(LanTls { cert, key })
}

/// Whether `path` has an entry of its own (a link counts; the native layer then refuses it).
fn present(path: &str, storage: &LanKeyStorage) -> Result<bool> {
    match (storage.lstat)(path) {
        Ok(_) => Ok(true),
        Err(error) if error.is("ENOENT") => Ok(false),
        Err(error) => Err(security_error(format!(
            "the dashboard's local network key '{path}' cannot be checked ({})",
            error.code
        ))),
    }
}

/// Windows (#2330): the pair kept in `auth\dashboard-lan` through the native layer, and whether it
/// was made now; or `None` when that layer cannot make a new directory private, so the caller keeps
/// a pair in memory only. A directory or file already there that the layer refuses stops the start:
/// a key others could read or replace is no longer the owner's alone.
fn windows_pair(
    dir: &str,
    subject: &LanCertificateSubject,
    now: i64,
    storage: &LanKeyStorage,
    boundary: &dyn WindowsLanKeyBoundary,
) -> Result<Option<(LanTls, bool)>> {
    let home = node_path::join(&[dir, LAN_WINDOWS_DIRECTORY]);
    // Only a loaded verifier reaches here, so an error is its finding about this path, named in the
    // refusal.
    let refuse = |what: &str, path: &str, error: &orrery_base::OrreryError| {
        security_error(format!(
            "the dashboard's local network {what} '{path}' is not private to you ({}). Remove it and a new one is made (its fingerprint changes), or name your own certificate with --dashboard-tls-cert and --dashboard-tls-key",
            error.message()
        ))
    };
    if !present(&home, storage)? && boundary.mkdir_private(&home).is_err() {
        // A parent the layer will not build on (one others can write, a network drive): no key is
        // kept.
        return Ok(None);
    }
    boundary
        .directory(&home)
        .map_err(|error| refuse("key directory", &home, &error))?;
    let read = |file: &str| -> Result<Option<String>> {
        let path = node_path::join(&[&home, file]);
        if !present(&path, storage)? {
            return Ok(None);
        }
        boundary
            .read(&path, PEM_LIMIT)
            .map(Some)
            .map_err(|error| refuse(what(file), &path, &error))
    };
    let cert = read(LAN_CERT_FILE)?;
    if let Some(kept) = fits(cert, read(LAN_KEY_FILE)?, subject, now) {
        return Ok(Some((kept, false)));
    }
    let pair = make_lan_certificate(subject, now)?;
    // Key first, so a crash leaves no certificate without its key.
    boundary.replace(&node_path::join(&[&home, LAN_KEY_FILE]), &pair.key)?;
    boundary.replace(&node_path::join(&[&home, LAN_CERT_FILE]), &pair.cert)?;
    Ok(Some((pair, true)))
}

/// Write `text` to `file` through a new temporary file made owner-only at creation
/// (`O_EXCL | O_NOFOLLOW`, mode 0600), checked by its handle, flushed, then renamed into place.
fn write_owner_only(file: &str, text: &str, storage: &LanKeyStorage, uid: u32) -> Result<()> {
    let temporary = format!(
        "{file}.{}.{}.tmp",
        std::process::id(),
        buffer::to_hex(&crypto::random_bytes::<4>())
    );
    let handle = fs::open_mode(
        &temporary,
        OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::EXCL | OpenFlags::NOFOLLOW,
        0o600,
    )?;
    let written = (|| -> Result<()> {
        if let Some(why) = private_file_refusal(&(storage.fstat)(&handle)?, uid) {
            return Err(security_error(format!(
                "the dashboard's local network key could not be made private: {why}"
            )));
        }
        handle.write_all(text.as_bytes())?;
        handle.sync()?;
        Ok(())
    })();
    let closed = handle.close();
    if written.is_err() {
        fs::rm(&temporary, RmOptions::force())?;
    }
    closed?;
    written?;
    fs::rename(&temporary, file)?;
    Ok(())
}

/// Where a pair is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanKeyKept {
    File,
    Memory,
}

/// The local network listener's certificate and key.
#[derive(Clone)]
pub struct LanCertificate {
    pub tls: LanTls,
    pub fingerprint: String,
    /// Whether it was made now rather than read from file.
    pub made: bool,
    pub kept: LanKeyKept,
}

impl LanCertificate {
    fn of(tls: LanTls, made: bool, kept: LanKeyKept) -> Result<Self> {
        let certificate = Certificate::read(&tls.cert)
            .ok_or_else(|| security_error("the dashboard's local network certificate is not a PEM certificate"))?;
        Ok(LanCertificate {
            tls,
            fingerprint: certificate.fingerprint,
            made,
            kept,
        })
    }
}

/// The certificate and key for the local network listener at `now` (milliseconds): in `dir` (the
/// auth directory), the ones on file when they are private and still fit `subject`, or a new pair
/// written there owner-only; on Windows, the same in `auth\dashboard-lan` through the native layer;
/// where privacy cannot be established there, a new pair in memory only. A `DaemonSecurityError`,
/// with nothing written, when the directory or a key on file is not private.
pub fn lan_certificate(
    dir: &str,
    subject: &LanCertificateSubject,
    now: i64,
    storage: &LanKeyStorage,
) -> Result<LanCertificate> {
    let uid = match &storage.platform {
        LanKeyPlatform::Posix { uid } => *uid,
        LanKeyPlatform::Windows(boundary) => {
            if let Some(boundary) = boundary
                && let Some((pair, made)) = windows_pair(dir, subject, now, storage, &**boundary)?
            {
                return LanCertificate::of(pair, made, LanKeyKept::File);
            }
            return LanCertificate::of(make_lan_certificate(subject, now)?, true, LanKeyKept::Memory);
        }
    };
    check_directory(dir, storage, uid)?;
    if let Some(kept) = reusable(dir, subject, now, storage, uid)? {
        return LanCertificate::of(kept, false, LanKeyKept::File);
    }
    let pair = make_lan_certificate(subject, now)?;
    // Key first, so a crash leaves no certificate without its key.
    for (file, text) in [(LAN_KEY_FILE, &pair.key), (LAN_CERT_FILE, &pair.cert)] {
        write_owner_only(&node_path::join(&[dir, file]), text, storage, uid)?;
    }
    LanCertificate::of(pair, true, LanKeyKept::File)
}
