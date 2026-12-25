//! The push address file, `auth/device-push.json` (#475): one address per enrollment, written by
//! `mobile.pushRegister` and `mobile.pushUnregister`, read by the attention outbox, and shrunk by
//! revocation (`remove_push_address` in orrery-auth's devices.rs) and by a provider's
//! `unregistered` answer.
//!
//! It is kept apart from the credential store and the device registry on purpose: an address is
//! where an alert goes, never who may read. Nothing here can create, restore or widen an
//! enrollment, and the outbox sends only to an enrollment the registry and the credential store
//! both still call live. Every change runs under the same cross-process lock as
//! `remove_push_address` and re-reads the file first. An entry that does not parse is read as no
//! address; a file that does not parse is read as no addresses, and the next write replaces it.
//!
//! Every `register` gives the address a new `generation`, one more than any the file has held (the
//! file keeps its high-water mark, so a removed and re-registered token is a new generation too).
//! A provider's `unregistered` answer removes the address only if it is still exactly the one the
//! alert went to, generation included ([`PushAddressBook::remove_if_current`]), so a delayed
//! answer can never remove a newer registration of the same token. A record or file written
//! before generations reads as generation 0.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use orrery_auth::private_file;
use orrery_base::{Json, Result, iso_from_ms};
use orrery_js::json;

use super::provider::PushAddress;
use crate::generated::push_addresses::{AddressFile, FILE_SCHEMA};
pub use crate::generated::push_addresses::{ApnsRecord, FcmRecord, PUSH_ADDRESS_RECORD_SCHEMA, PushAddressRecord};

/// The record `register` writes for `address`: its provider named, and nothing else kept.
fn record_of(address: &PushAddress, at: i64, generation: i64) -> PushAddressRecord {
    let registered_at = iso_from_ms(at);
    match address.clone() {
        PushAddress::Fcm { token, topic } => PushAddressRecord::FcmRecord(FcmRecord {
            token,
            topic,
            registered_at,
            generation,
        }),
        PushAddress::Apns {
            token,
            environment,
            topic,
        } => PushAddressRecord::ApnsRecord(ApnsRecord {
            token,
            environment,
            topic,
            registered_at,
            generation,
        }),
    }
}

/// Whether two records are the same registration: the same service, token, environment, topic,
/// time and generation. What the outbox sent to is compared this way before anything is removed.
pub fn same_push_registration(a: &PushAddressRecord, b: &PushAddressRecord) -> bool {
    a == b
}

impl PushAddressRecord {
    pub fn registered_at(&self) -> &str {
        match self {
            PushAddressRecord::FcmRecord(record) => &record.registered_at,
            PushAddressRecord::ApnsRecord(record) => &record.registered_at,
        }
    }

    /// Which `register` wrote this record; 0 for one written before generations.
    pub fn generation(&self) -> i64 {
        match self {
            PushAddressRecord::FcmRecord(record) => record.generation,
            PushAddressRecord::ApnsRecord(record) => record.generation,
        }
    }
}

fn parsed(value: &Json) -> Option<PushAddressRecord> {
    PUSH_ADDRESS_RECORD_SCHEMA.read(value).ok()
}

pub struct PushAddressBook {
    file: PathBuf,
}

impl PushAddressBook {
    pub fn new(file: impl Into<PathBuf>) -> Self {
        PushAddressBook { file: file.into() }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Every well-formed address, by enrollment id.
    pub fn read(&self) -> Result<IndexMap<String, PushAddressRecord>> {
        let addresses = self.read_file_state()?.addresses;
        Ok(addresses
            .into_iter()
            .filter_map(|(id, value)| Some((id, parsed(&value)?)))
            .collect())
    }

    /// Store `address` for `enrollment_id`, replacing any before it. `check` runs inside the lock,
    /// after the file is re-read and before it is written, and refuses by failing: a revocation
    /// that lands first is seen, and one that lands after waits for this lock and deletes the entry.
    pub async fn register(
        &self,
        enrollment_id: &str,
        address: &PushAddress,
        at: i64,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.change(|file| {
            check()?;
            let held = file.addresses.values().filter_map(parsed);
            let highest = held.map(|record| record.generation()).max().unwrap_or(0);
            let generation = highest.max(file.generation.unwrap_or(0)) + 1;
            let record = json::to_value(&record_of(address, at, generation));
            let record = PUSH_ADDRESS_RECORD_SCHEMA.parse(&record)?;
            file.generation = Some(generation);
            file.addresses.insert(enrollment_id.to_owned(), record);
            Ok(())
        })
        .await
    }

    /// Remove `enrollment_id`'s address. Returns whether there was one.
    pub async fn unregister(&self, enrollment_id: &str, check: impl FnOnce() -> Result<()>) -> Result<bool> {
        self.change(|file| {
            check()?;
            Ok(file.addresses.shift_remove(enrollment_id).is_some())
        })
        .await
    }

    /// Remove `enrollment_id`'s address only if it is still exactly `sent`, the registration the
    /// alert went to (service, token, environment, topic, time and generation): a provider's
    /// `unregistered` answer is about that registration, never one written since, even of the same
    /// token.
    pub async fn remove_if_current(&self, enrollment_id: &str, sent: &PushAddressRecord) -> Result<bool> {
        self.change(|file| {
            let current = file.addresses.get(enrollment_id).and_then(parsed);
            if !current.is_some_and(|current| same_push_registration(&current, sent)) {
                return Ok(false);
            }
            file.addresses.shift_remove(enrollment_id);
            Ok(true)
        })
        .await
    }

    fn read_file_state(&self) -> Result<AddressFile> {
        let none = || AddressFile::new(IndexMap::new());
        let text = match private_file::read(&self.file) {
            Ok(text) => text,
            Err(error) if error.errno() == Some("ENOENT") => return Ok(none()),
            Err(error) => return Err(error),
        };
        let file = json::parse(&text).ok().and_then(|file| FILE_SCHEMA.read(&file).ok());
        Ok(file.unwrap_or_else(none))
    }

    async fn change<T>(&self, edit: impl FnOnce(&mut AddressFile) -> Result<T>) -> Result<T> {
        private_file::create_parent(&self.file)?;
        private_file::locked(&self.file, async || {
            let mut file = self.read_file_state()?;
            let result = edit(&mut file)?;
            let text = json::stringify_indent(&json::to_value(&file), 2);
            private_file::write_private_file(&self.file, &format!("{text}\n"))?;
            Ok(result)
        })
        .await
    }
}
