//! packages/daemon/test/dashboard-lan-2015.test.ts, the certificate and its key's privacy.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{OrreryError, Result, node_path};
use orrery_js::date;
use orrery_sys::fs::sync as fs;
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;
use x509_parser::pem::parse_x509_pem;

use super::lan_certificate::*;
use super::lan_test::{ADDRESS, NAME};
use super::testing::security_refusal;

fn subject(names: &[&str]) -> LanCertificateSubject {
    LanCertificateSubject {
        addresses: vec![ADDRESS.to_owned()],
        names: names.iter().map(|&name| name.to_owned()).collect(),
    }
}

/// The auth directory of one test, owner-only.
struct Auth {
    _workspace: TempWorkspace,
    dir: String,
}

impl Auth {
    fn new() -> Self {
        let workspace = TempWorkspace::new();
        let dir = workspace.join("auth").to_string_lossy().into_owned();
        fs::mkdir_mode(&dir, 0o700).unwrap();
        Auth {
            _workspace: workspace,
            dir,
        }
    }

    fn file(&self, name: &str) -> String {
        node_path::join(&[&self.dir, name])
    }

    fn home(&self) -> String {
        self.file(LAN_WINDOWS_DIRECTORY)
    }

    fn list(&self, dir: &str) -> Vec<String> {
        let mut names = fs::readdir(dir).unwrap();
        names.sort();
        names
    }

    fn get(&self, storage: &LanKeyStorage) -> Result<LanCertificate> {
        lan_certificate(&self.dir, &subject(&[NAME]), date::now(), storage)
    }
}

/// The certificate itself, read by a parser that shares nothing with what wrote it but the format.
#[test]
fn names_the_address_and_the_names_and_is_p256_and_self_signed() {
    let named = LanCertificateSubject {
        addresses: vec![ADDRESS.to_owned(), "[fd00:1::20]".to_owned()],
        names: vec![NAME.to_owned()],
    };
    let now = date::parse("2026-12-25T06:07:08.900Z").unwrap();
    let pair = make_lan_certificate(&named, now).unwrap();
    let (rest, pem) = parse_x509_pem(pair.cert.as_bytes()).unwrap();
    assert!(rest.is_empty());
    let cert = pem.parse_x509().unwrap();
    assert_eq!(cert.subject().to_string(), "CN=Orrery dashboard (local network)");
    assert_eq!(cert.subject(), cert.issuer());
    let names = cert.subject_alternative_name().unwrap().unwrap();
    assert!(!names.critical);
    let names: Vec<String> = names.value.general_names.iter().map(ToString::to_string).collect();
    assert_eq!(
        names,
        [
            "DNSName(orrery.lan)",
            "IPAddress(c0:a8:01:14)",
            "IPAddress(fd:00:00:01:00:00:00:00:00:00:00:00:00:00:00:20)"
        ]
    );
    assert_eq!(
        cert.public_key()
            .algorithm
            .parameters
            .as_ref()
            .unwrap()
            .as_oid()
            .unwrap()
            .to_id_string(),
        "1.2.840.10045.3.1.7"
    );
    assert!(!cert.is_ca());
    let usage = cert.key_usage().unwrap().unwrap();
    assert!(usage.critical && usage.value.digital_signature());
    let extended = cert.extended_key_usage().unwrap().unwrap().value;
    assert!(extended.server_auth && !extended.client_auth && !extended.any);
    assert_eq!(cert.validity().not_before.timestamp(), 1_798_092_428);
    assert_eq!(cert.validity().not_after.timestamp(), 1_798_178_828 + 397 * 86_400);
    // Signed by its own key: a TLS client that trusts only this certificate accepts it (lan
    // listener tests), and its serial is positive.
    assert_eq!(cert.raw_serial().len(), 16);
    assert!(cert.raw_serial()[0] & 0x80 == 0 && cert.raw_serial()[0] != 0);
}

#[test]
fn writes_a_time_past_2049_as_the_longer_form() {
    let now = date::parse("2049-06-01T00:00:00.000Z").unwrap();
    let pair = make_lan_certificate(&subject(&[]), now).unwrap();
    let (_, pem) = parse_x509_pem(pair.cert.as_bytes()).unwrap();
    let cert = pem.parse_x509().unwrap();
    assert!(cert.validity().not_before.is_utctime());
    assert!(cert.validity().not_after.is_generalizedtime());
    assert_eq!(cert.validity().not_after.timestamp() * 1000, now + 397 * 86_400_000);
}

/// The first-run layer's steps over this file system, as the boundary is used: it creates only a
/// new directory, and refuses each path in `refused` as one it cannot verify. The real layer's ACL
/// and ancestry checks are the Windows workflow's (`windows-dashboard-lan-key.yml`).
#[derive(Default)]
struct NativeLayer {
    refused: HashSet<String>,
    calls: RefCell<Vec<String>>,
}

impl NativeLayer {
    fn step(&self, call: &str, path: &str) -> Result<()> {
        self.calls.borrow_mut().push(format!("{call} {path}"));
        if self.refused.contains(path) {
            return Err(OrreryError::plain("refused by the verifier"));
        }
        Ok(())
    }
}

impl WindowsLanKeyBoundary for NativeLayer {
    fn directory(&self, path: &str) -> Result<()> {
        self.step("directory", path)?;
        if !fs::lstat(path)?.is_directory() {
            return Err(OrreryError::plain("not a directory"));
        }
        Ok(())
    }

    fn mkdir_private(&self, path: &str) -> Result<()> {
        self.step("mkdir", path)?;
        Ok(fs::mkdir(path)?)
    }

    fn read(&self, path: &str, limit: u32) -> Result<String> {
        self.step("read", path)?;
        let text = fs::read_text(path)?;
        if text.len() > limit as usize {
            return Err(OrreryError::plain("too large"));
        }
        Ok(text)
    }

    fn replace(&self, path: &str, text: &str) -> Result<()> {
        self.step("replace", path)?;
        Ok(fs::write_file(path, text)?)
    }
}

fn windows(boundary: Option<Rc<NativeLayer>>) -> LanKeyStorage {
    LanKeyStorage {
        platform: LanKeyPlatform::Windows(boundary.map(|layer| layer as Rc<dyn WindowsLanKeyBoundary>)),
        ..LanKeyStorage::system()
    }
}

fn refusing(paths: &[&str]) -> Rc<NativeLayer> {
    Rc::new(NativeLayer {
        refused: paths.iter().map(|&path| path.to_owned()).collect(),
        ..Default::default()
    })
}

#[test]
fn on_windows_keeps_no_key_without_the_native_layer() {
    let auth = Auth::new();
    let first = auth.get(&windows(None)).unwrap();
    let second = auth.get(&windows(None)).unwrap();
    assert_eq!((first.made, first.kept), (true, LanKeyKept::Memory));
    assert_ne!(second.fingerprint, first.fingerprint);
    assert!(auth.list(&auth.dir).is_empty());
    // Nor touches or reads a pair that a start with the layer kept.
    let kept = auth.get(&windows(Some(refusing(&[])))).unwrap();
    let files =
        || [LAN_KEY_FILE, LAN_CERT_FILE].map(|file| fs::read_text(node_path::join(&[&auth.home(), file])).unwrap());
    let before = files();
    let without = auth.get(&windows(None)).unwrap();
    assert_eq!((without.made, without.kept), (true, LanKeyKept::Memory));
    assert_ne!(without.fingerprint, kept.fingerprint);
    assert_eq!(files(), before);
    // A later start with the layer reuses it.
    let again = auth.get(&windows(Some(refusing(&[])))).unwrap();
    assert_eq!(again.fingerprint, kept.fingerprint);
}

#[test]
fn on_windows_keeps_the_pair_in_its_own_directory_and_reuses_it_after_a_restart() {
    let auth = Auth::new();
    let layer = refusing(&[]);
    let storage = windows(Some(layer.clone()));
    let home = auth.home();
    let [key, cert] = [LAN_KEY_FILE, LAN_CERT_FILE].map(|file| node_path::join(&[&home, file]));
    let first = auth.get(&storage).unwrap();
    assert_eq!((first.made, first.kept), (true, LanKeyKept::File));
    assert_eq!(auth.list(&auth.dir), [LAN_WINDOWS_DIRECTORY]);
    assert_eq!(auth.list(&home), [LAN_CERT_FILE, LAN_KEY_FILE]);
    // Made, then checked, then the key written before its certificate.
    assert_eq!(
        layer.calls.take(),
        [
            format!("mkdir {home}"),
            format!("directory {home}"),
            format!("replace {key}"),
            format!("replace {cert}"),
        ]
    );
    let again = auth.get(&storage).unwrap();
    assert_eq!((again.made, again.kept), (false, LanKeyKept::File));
    assert_eq!(again.fingerprint, first.fingerprint);
    // A restart checks the directory again and only reads.
    assert_eq!(
        layer.calls.take(),
        [
            format!("directory {home}"),
            format!("read {cert}"),
            format!("read {key}")
        ]
    );
    let renamed = lan_certificate(&auth.dir, &subject(&["other.lan"]), date::now(), &storage).unwrap();
    assert_eq!((renamed.made, renamed.kept), (true, LanKeyKept::File));
    assert_ne!(renamed.fingerprint, first.fingerprint);
    // It replaces a pair it cannot use, such as a lone certificate whose key was removed.
    fs::unlink(&key).unwrap();
    let next = auth.get(&storage).unwrap();
    assert!(next.made);
    assert_eq!(auth.get(&storage).unwrap().fingerprint, next.fingerprint);
}

#[test]
fn on_windows_keeps_nothing_where_the_layer_will_not_make_the_directory() {
    let auth = Auth::new();
    let storage = windows(Some(refusing(&[&auth.home()])));
    let first = auth.get(&storage).unwrap();
    assert_eq!((first.made, first.kept), (true, LanKeyKept::Memory));
    assert_ne!(auth.get(&storage).unwrap().fingerprint, first.fingerprint);
    assert!(auth.list(&auth.dir).is_empty());
}

#[test]
fn on_windows_refuses_to_start_changing_nothing_when_the_layer_refuses_what_is_there() {
    let auth = Auth::new();
    auth.get(&windows(Some(refusing(&[])))).unwrap();
    let home = auth.home();
    let paths = [LAN_KEY_FILE, LAN_CERT_FILE].map(|file| node_path::join(&[&home, file]));
    let before = paths.clone().map(|path| fs::read_text(path).unwrap());
    for path in [&home, &paths[0], &paths[1]] {
        let layer = refusing(&[path]);
        let refusal = security_refusal(auth.get(&windows(Some(layer.clone()))));
        assert!(
            refusal.contains(&format!("'{path}' is not private to you (refused by the verifier)")),
            "{refusal}"
        );
        let calls = layer.calls.take();
        assert!(
            !calls
                .iter()
                .any(|call| call.starts_with("replace") || call.starts_with("mkdir"))
        );
    }
    assert_eq!(paths.map(|path| fs::read_text(path).unwrap()), before);
}

#[test]
fn the_first_run_layer_is_there_only_on_windows_and_its_refusal_is_named() {
    assert_eq!(windows_lan_key_boundary().is_some(), cfg!(windows));
    let auth = Auth::new();
    let home = auth.home();
    // An ordinary directory, whose privacy the layer cannot confirm on any system.
    fs::mkdir(&home).unwrap();
    let layer = FirstRunLayer;
    let why = layer.directory(&home).unwrap_err();
    let storage = LanKeyStorage {
        platform: LanKeyPlatform::Windows(Some(Rc::new(layer))),
        ..LanKeyStorage::system()
    };
    let refusal = security_refusal(auth.get(&storage));
    let named = format!("key directory '{home}' is not private to you ({})", why.message());
    assert!(refusal.contains(&named), "{refusal}");
    assert!(auth.list(&home).is_empty());
}

/// The layer itself, where the user's temporary directory passes its checks: what it then keeps, it
/// takes again. Its ACL and ancestry checks have a Windows workflow of their own.
#[cfg(windows)]
#[test]
fn on_windows_this_machines_storage_keeps_the_pair_it_made() {
    let auth = Auth::new();
    let system = LanKeyStorage::system();
    let first = auth.get(&system).unwrap();
    let again = auth.get(&system).unwrap();
    let kept = first.kept == LanKeyKept::File;
    assert_eq!((again.made, again.fingerprint == first.fingerprint), (!kept, kept));
    if kept {
        assert_eq!(auth.list(&auth.home()), [LAN_CERT_FILE, LAN_KEY_FILE]);
    } else {
        assert!(auth.list(&auth.dir).is_empty());
    }
}

#[cfg(unix)]
mod posix {
    use super::*;
    use orrery_sys::fs::{LinkKind, Stat};
    use pretty_assertions::assert_eq;

    fn uid() -> u32 {
        rustix::process::getuid().as_raw()
    }

    fn as_user(uid: u32) -> LanKeyStorage {
        LanKeyStorage {
            platform: LanKeyPlatform::Posix { uid },
            ..LanKeyStorage::system()
        }
    }

    #[test]
    fn keeps_the_key_0600_and_reuses_the_pair_until_the_names_change_or_it_nears_its_end() {
        let auth = Auth::new();
        let system = LanKeyStorage::system();
        let first = auth.get(&system).unwrap();
        assert_eq!((first.made, first.kept), (true, LanKeyKept::File));
        for file in [LAN_KEY_FILE, LAN_CERT_FILE] {
            assert_eq!(fs::stat(auth.file(file)).unwrap().mode & 0o777, 0o600);
        }
        assert_eq!(auth.list(&auth.dir), [LAN_CERT_FILE, LAN_KEY_FILE]);
        let again = auth.get(&system).unwrap();
        assert!(!again.made);
        assert_eq!(again.fingerprint, first.fingerprint);
        let other = subject(&["other.lan"]);
        let renamed = lan_certificate(&auth.dir, &other, date::now(), &system).unwrap();
        assert!(renamed.made);
        assert_ne!(renamed.fingerprint, first.fingerprint);
        for (days, made) in [(366, false), (380, true)] {
            let later = date::now() + days * 86_400_000;
            assert_eq!(lan_certificate(&auth.dir, &other, later, &system).unwrap().made, made);
        }
    }

    #[test]
    fn refuses_a_key_on_file_that_the_group_or_others_can_read_and_leaves_it_as_it_is() {
        let auth = Auth::new();
        let system = LanKeyStorage::system();
        auth.get(&system).unwrap();
        let key = auth.file(LAN_KEY_FILE);
        let before = fs::read_text(&key).unwrap();
        for mode in [0o640, 0o604, 0o660, 0o606] {
            fs::chmod(&key, mode).unwrap();
            let refusal = security_refusal(auth.get(&system));
            assert!(
                refusal.contains(&format!("is not private: its mode is {mode:04o}")),
                "{refusal}"
            );
            assert_eq!(fs::read_text(&key).unwrap(), before);
        }
        fs::chmod(&key, 0o600).unwrap();
        assert!(!auth.get(&system).unwrap().made);
    }

    #[test]
    fn refuses_a_key_on_file_another_user_owns() {
        let auth = Auth::new();
        auth.get(&LanKeyStorage::system()).unwrap();
        // This process speaks as another user that owns the directory, so only the key's owner
        // differs.
        let other = uid() + 1;
        let dir = auth.dir.clone();
        let storage = LanKeyStorage {
            lstat: Rc::new(move |path| {
                let held = fs::lstat(path)?;
                Ok(if path == dir { Stat { uid: other, ..held } } else { held })
            }),
            ..as_user(other)
        };
        assert!(security_refusal(auth.get(&storage)).contains("is not private: another user owns it"));
    }

    #[test]
    fn refuses_a_key_on_file_that_is_a_link_or_has_a_second_name() {
        let auth = Auth::new();
        let system = LanKeyStorage::system();
        auth.get(&system).unwrap();
        let (key, elsewhere) = (auth.file(LAN_KEY_FILE), auth.file("elsewhere.pem"));
        fs::link(&key, &elsewhere).unwrap();
        assert!(security_refusal(auth.get(&system)).contains("more than one link"));
        fs::unlink(&key).unwrap();
        fs::symlink(&elsewhere, &key, LinkKind::File).unwrap();
        let refusal = security_refusal(auth.get(&system));
        assert!(refusal.contains("cannot be opened safely (ELOOP)"), "{refusal}");
    }

    #[test]
    fn refuses_a_certificate_on_file_that_others_can_write() {
        let auth = Auth::new();
        let system = LanKeyStorage::system();
        auth.get(&system).unwrap();
        fs::chmod(auth.file(LAN_CERT_FILE), 0o666).unwrap();
        let refusal = security_refusal(auth.get(&system));
        assert!(refusal.contains("network certificate '"), "{refusal}");
        assert!(refusal.contains("is not private: others can write it"), "{refusal}");
    }

    #[test]
    fn writes_nothing_into_a_directory_that_is_not_private() {
        let auth = Auth::new();
        fs::chmod(&auth.dir, 0o755).unwrap();
        let refusal = security_refusal(auth.get(&LanKeyStorage::system()));
        assert!(refusal.contains("its mode is 0755, open to others"), "{refusal}");
        assert!(auth.list(&auth.dir).is_empty());
        fs::chmod(&auth.dir, 0o700).unwrap();
        assert!(security_refusal(auth.get(&as_user(uid() + 1))).contains("another user owns it"));
        assert!(auth.list(&auth.dir).is_empty());
    }

    #[test]
    fn refuses_a_key_whose_new_file_is_not_owner_only_by_its_handle() {
        let auth = Auth::new();
        // A filesystem that ignored the creation mode: the handle's own mode is checked before
        // writing.
        let storage = LanKeyStorage {
            fstat: Rc::new(|file| {
                Ok(Stat {
                    mode: 0o100_644,
                    ..file.stat()?
                })
            }),
            ..LanKeyStorage::system()
        };
        assert!(security_refusal(auth.get(&storage)).contains("could not be made private"));
        assert!(auth.list(&auth.dir).is_empty());
    }
}
