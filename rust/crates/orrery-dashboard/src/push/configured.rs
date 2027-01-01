//! The push provider `orrery serve` sends through (#475), from the config's `mobile.push`
//! section. Secrets are read here, from the files the section names, never from config text: the
//! relay credential for `relay`, the `.p8` key for `apns`. A relative path is resolved against
//! the config file's directory.
//!
//! A relay credential file must hold one relay token and nothing else, so a config that points
//! the credential at some other file cannot send that file's contents to the relay URL.

use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use orrery_base::{OrreryError, Result};
use orrery_model::MobilePushConfig;

use super::apns::{ApnsDirectOptions, ApnsDirectProvider};
use super::provider::PushProvider;
use super::relay::{RelayPushOptions, RelayPushProvider, is_relay_credential};

/// The configured provider, or none. An error names the field that cannot be used.
pub fn configured_push_provider(
    config: Option<&MobilePushConfig>,
    config_dir: &Path,
) -> Result<Option<Rc<dyn PushProvider>>> {
    let read = |field: &str, path: &str| match std::fs::read(resolve(config_dir, path)) {
        Ok(bytes) => Ok(orrery_js::buffer::to_utf8(&bytes)),
        Err(_) => Err(OrreryError::plain(format!(
            "mobile.push.{field}: cannot read the file it names"
        ))),
    };
    match config {
        None | Some(MobilePushConfig::None(_)) => Ok(None),
        Some(MobilePushConfig::Relay(relay)) => {
            let text = read("credentialFile", &relay.credential_file)?;
            let credential = orrery_js::string::trim(&text);
            if !is_relay_credential(credential) {
                return Err(OrreryError::plain(
                    "mobile.push.credentialFile: the file must hold one relay token and nothing else",
                ));
            }
            let provider = RelayPushProvider::new(RelayPushOptions::new(&relay.url, credential))?;
            Ok(Some(Rc::new(provider)))
        }
        Some(MobilePushConfig::Apns(apns)) => {
            let key = read("keyFile", &apns.key_file)?;
            match ApnsDirectProvider::new(ApnsDirectOptions::new(&key, &apns.key_id, &apns.team_id, &apns.topic)) {
                Ok(provider) => Ok(Some(Rc::new(provider))),
                Err(_) => Err(OrreryError::plain(
                    "mobile.push.keyFile: the file is not an APNs auth key (a P-256 PKCS#8 PEM)",
                )),
            }
        }
    }
}

/// An absolute path as it is, and any other as Node's `path.resolve(base, path)`: `..` is taken off the
/// text, never followed through a link.
fn resolve(base: &Path, path: &str) -> PathBuf {
    if Path::new(path).is_absolute() {
        return PathBuf::from(path);
    }
    let mut out = PathBuf::new();
    for part in base.join(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}
