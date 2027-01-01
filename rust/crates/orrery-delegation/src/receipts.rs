//! Durable delegation receipts (#883): what this daemon has asked a remote daemon to run for one logical
//! delegation, so that neither an engine retry of the step nor a restart of this daemon submits
//! replacement work before the earlier submission's fate is known. From
//! packages/daemon/src/delegation/receipts.ts.
//!
//! A logical delegation is one parent run's one step, across its retry attempts: the step's first attempt
//! names it (`TurnContext::delegation_id`), and every later attempt of the same visit reads the same
//! receipt. Its remote admission key changes only when a new `generation` starts, and a new generation
//! starts only once the previous remote run is verified finished without success (or verified never
//! admitted).
//!
//! States:
//! - `reserved`: written before the enrollment gate is checked. Nothing was ever sent under it.
//! - `submitting`: an admission was (or is about to be) sent and its answer is not known. The same key is
//!   safe to send again (the remote replays it); anything else first looks it up.
//! - `admitted`: the remote run exists (`remote_run_id`); follow it, never submit.
//! - `cancel-pending`: the parent cancelled, and it is not yet authoritative what that left on the
//!   remote. Without `remote_run_id`, the key is to be fenced (`admissions.fence`), which either makes
//!   any later admission under it impossible or names the run it made; with one, that run is to be
//!   cancelled and seen ended. Nothing in this state submits work.
//! - `settled`: the remote run was seen ended (`outcome`), or the key was fenced before any admission
//!   (`never-admitted`). A succeeded run is the delegation's result for good: a later attempt brings its
//!   artifacts back again. Any other outcome lets a later attempt of the step start a new generation.
//!
//! Every receipt is bound to the scope it was made in (`binding`): the enrolled workspace, principal,
//! credential and enrollment (pinned keys), the remote endpoint, the workflow, and the parent run's
//! configuration generation. A session under any other binding never acts on it, and every remote
//! mutation it makes for the receipt is scoped by it.
//!
//! One JSON file per delegation under `<store>/delegations/`, replaced atomically. Every transition is a
//! compare-and-swap on `revision` under a per-receipt lock file, so two sessions (a sweep and a retry,
//! say) cannot commit a stale decision over a newer one: the loser gets [`ReceiptConflict`] and reads
//! again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{Clock, LocalBoxFuture, OrreryError, Result, SystemClock, json};
use orrery_js::json::{parse, stringify, to_value};
use orrery_schema::Parse;
use orrery_sys::fs::{OpenFlags, RmOptions, WriteOptions, sync as fs};
use orrery_sys::{SysResult, crypto, os, process};

pub use crate::generated::{
    DelegationBinding, DelegationReceipt, DelegationReceiptOutcome, DelegationReceiptPrevious,
    DelegationReceiptPreviousOutcome, DelegationReceiptState,
};

/// Another session replaced the receipt since it was read: read it again and decide anew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiptConflict;

impl ReceiptConflict {
    fn error() -> OrreryError {
        OrreryError::foreign(ReceiptConflict)
    }

    pub fn is(error: &OrreryError) -> bool {
        error.downcast_ref::<ReceiptConflict>().is_some()
    }
}

impl fmt::Display for ReceiptConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the delegation receipt changed since it was read")
    }
}

impl std::error::Error for ReceiptConflict {}

const LOCK_WAIT: Duration = Duration::from_millis(5_000);
const LOCK_RETRY: Duration = Duration::from_millis(10);

/// Set aside a lock whose owner is provably gone; leave every other lock alone.
fn break_if_abandoned(file: &str) {
    let Ok(text) = fs::read_text(file) else { return };
    // Only a dead process on this host is provably gone; a slow or suspended owner, or one on another
    // host, keeps its lock.
    let abandoned = parse(&text).is_ok_and(|owner| {
        let pid = &owner["pid"];
        pid.is_number()
            && owner["host"] == os::hostname().as_str()
            && pid.as_i64() != Some(process::pid().into())
            && !pid.as_i64().is_some_and(process::alive)
    });
    if !abandoned {
        return;
    }
    // Move it aside atomically, then make sure it is the lock that was judged; a lock taken in between
    // goes back where it was.
    let aside = format!("{file}.{}.abandoned", crypto::random_uuid());
    if fs::rename(file, &aside).is_err() {
        return;
    }
    if fs::read_text(&aside).is_ok_and(|moved| moved != text) {
        // Put back if it can be; a lock that cannot be restored was a new one the owner re-takes.
        let _ = fs::link(&aside, file);
    }
    let _ = fs::rm(&aside, RmOptions::force());
}

/// A receipt's lock file, naming its owner (a random token, this process and host). Dropping it releases
/// it, but only while it still holds the owner's token.
struct ReceiptLock {
    file: String,
    body: String,
}

impl ReceiptLock {
    /// Takes the lock beside `target`. The file is created with its owner already in it (written aside,
    /// then hard-linked into place), so there is never an ownerless lock. Broken only when the owner is
    /// provably gone (a process on this host that no longer exists).
    fn take(target: &str) -> Result<Self> {
        let file = format!("{target}.lock");
        let owner = json!({ "token": crypto::random_uuid(), "pid": process::pid(), "host": os::hostname() });
        let body = stringify(&owner);
        let staged = format!("{file}.{}.tmp", crypto::random_uuid());
        write_new(&staged, &body)?;
        let taken = Self::link(&staged, &file);
        fs::rm(&staged, RmOptions::force())?;
        taken?;
        Ok(ReceiptLock { file, body })
    }

    fn link(staged: &str, file: &str) -> Result<()> {
        let started = Instant::now();
        while let Err(error) = fs::link(staged, file) {
            if !error.is("EEXIST") {
                return Err(error.into());
            }
            break_if_abandoned(file);
            if started.elapsed() > LOCK_WAIT {
                return Err(ReceiptConflict::error());
            }
            std::thread::sleep(LOCK_RETRY);
        }
        Ok(())
    }

    /// Checked again just before a commit.
    fn held(&self) -> bool {
        fs::read_text(&self.file).is_ok_and(|text| text == self.body)
    }
}

impl Drop for ReceiptLock {
    fn drop(&mut self) {
        if self.held() {
            let _ = fs::rm(&self.file, RmOptions::force());
        }
    }
}

/// A file only this user reads, on disk before this returns.
fn write_new(file: &str, text: &str) -> Result<()> {
    let options = WriteOptions {
        flush: true,
        ..WriteOptions::new_file(0o600)
    };
    Ok(fs::write_file_with(file, text, options)?)
}

/// Whether a parent run is still going on (running, waiting or paused): it may yet use its delegations.
pub type ParentActive = Rc<dyn Fn(&str) -> LocalBoxFuture<'static, Result<bool>>>;

/// Tells one version of a file from the next: its inode, size and time.
type FileVersion = (u64, u64, i128);

/// What [`DelegationReceipts::open`] found.
#[derive(Debug, Default)]
pub struct OpenReceipts {
    pub receipts: Vec<DelegationReceipt>,
    /// How many cannot be read.
    pub unreadable: usize,
}

#[derive(Clone, Debug)]
pub struct DelegationReceipts {
    pub dir: String,
    /// The files `open` saw settled, by name.
    settled_files: Rc<RefCell<HashMap<String, FileVersion>>>,
}

impl DelegationReceipts {
    pub fn new(dir: impl Into<String>) -> Self {
        DelegationReceipts {
            dir: dir.into(),
            settled_files: Rc::default(),
        }
    }

    fn path(&self, name: &str) -> String {
        orrery_base::node_path::join(&[&self.dir, name])
    }

    fn file(&self, parent_run_id: &str, delegation_id: &str) -> String {
        let name = crypto::sha256_hex(format!("{parent_run_id}\n{delegation_id}"));
        self.path(&format!("{}.json", &name[..40]))
    }

    /// The delegation's receipt, or `None`. A receipt that cannot be read refuses: never guess.
    pub fn read(&self, parent_run_id: &str, delegation_id: &str) -> Result<Option<DelegationReceipt>> {
        let text = match fs::read_text(self.file(parent_run_id, delegation_id)) {
            Ok(text) => text,
            Err(error) if error.is("ENOENT") => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let receipt = parse_receipt(&text)?;
        if receipt.parent_run_id != parent_run_id || receipt.delegation_id != delegation_id {
            return Err(OrreryError::plain("delegation receipt does not match its delegation"));
        }
        Ok(Some(receipt))
    }

    /// Write a delegation's first receipt. Its `revision`, `instance` and `updated_at` are given here,
    /// whatever `receipt` has. Fails with [`ReceiptConflict`] and writes nothing if there is one.
    pub fn create(&self, receipt: DelegationReceipt) -> Result<DelegationReceipt> {
        self.commit(receipt, None)
    }

    /// Replace the receipt if it is still at `receipt.revision`: written, flushed and renamed into place
    /// before this returns, at the next revision. Anything else fails with [`ReceiptConflict`] and
    /// writes nothing.
    pub fn write(&self, receipt: DelegationReceipt) -> Result<DelegationReceipt> {
        let read = (receipt.revision, receipt.instance.clone());
        self.commit(receipt, Some(read))
    }

    fn commit(&self, receipt: DelegationReceipt, read: Option<(i64, Option<String>)>) -> Result<DelegationReceipt> {
        fs::mkdir_all(&self.dir)?;
        let target = self.file(&receipt.parent_run_id, &receipt.delegation_id);
        let lock = ReceiptLock::take(&target)?;
        let current = self.read(&receipt.parent_run_id, &receipt.delegation_id)?;
        if current.map(|current| (current.revision, current.instance)) != read {
            return Err(ReceiptConflict::error());
        }
        let (revision, instance) = read.unwrap_or((-1, None));
        let full = DelegationReceipt {
            revision: revision + 1,
            instance: Some(instance.unwrap_or_else(crypto::random_uuid)),
            updated_at: SystemClock.iso_now(),
            ..receipt
        };
        let full = DelegationReceipt::parse(&to_value(&full))?;
        // The lock must still be ours at the commit: never write over a successor's decision.
        if !lock.held() {
            return Err(ReceiptConflict::error());
        }
        let temp = format!("{target}.{}.tmp", crypto::random_uuid());
        write_new(&temp, &stringify(&full))?;
        fs::rename(&temp, &target)?;
        self.sync_dir();
        Ok(full)
    }

    /// Directory fsync is not available everywhere (Windows); what was done there stands.
    fn sync_dir(&self) {
        if let Ok(dir) = fs::open(&self.dir, OpenFlags::R) {
            let _ = dir.sync();
            let _ = dir.close();
        }
    }

    /// Back a `reserved` receipt out, if it is still the revision read: nothing was ever sent under it. A
    /// next generation goes back to the settled generation it would have replaced; a first one leaves no
    /// receipt. Anything else fails with [`ReceiptConflict`] and changes nothing.
    pub fn unreserve(&self, receipt: &DelegationReceipt) -> Result<()> {
        if receipt.state != DelegationReceiptState::Reserved {
            return Err(ReceiptConflict::error());
        }
        let Some(previous) = receipt.previous.clone() else {
            return self.discard(receipt);
        };
        self.write(DelegationReceipt {
            generation: previous.generation,
            key: previous.key,
            state: DelegationReceiptState::Settled,
            outcome: Some(settled_as(previous.outcome)),
            remote_run_id: previous.remote_run_id,
            origin: previous.origin,
            collaboration: previous.collaboration,
            previous: None,
            ..receipt.clone()
        })?;
        Ok(())
    }

    /// Back out every `reserved` receipt for `profile` (an enrollment does this under its lock): a
    /// reservation is never sent under until a session promotes it after checking that lock, so one
    /// backed out here is either promoted never or re-reserved under the new enrollment.
    pub fn unreserve_all(&self, profile: &str) {
        for receipt in self.receipts().into_iter().flatten().flatten() {
            if receipt.profile == profile && receipt.state == DelegationReceiptState::Reserved {
                // One that moved on meanwhile: `in_use` counts what is left.
                let _ = self.unreserve(&receipt);
            }
        }
    }

    /// Remove a receipt that nothing was ever sent under, if it is still the revision written: a
    /// delegation that backed out before submitting leaves no receipt to strand. Anything else fails with
    /// [`ReceiptConflict`] and removes nothing.
    pub fn discard(&self, receipt: &DelegationReceipt) -> Result<()> {
        let target = self.file(&receipt.parent_run_id, &receipt.delegation_id);
        let lock = ReceiptLock::take(&target)?;
        let current = self.read(&receipt.parent_run_id, &receipt.delegation_id)?;
        let unchanged =
            current.is_some_and(|current| current.revision == receipt.revision && current.instance == receipt.instance);
        if !unchanged || !lock.held() {
            return Err(ReceiptConflict::error());
        }
        fs::rm(&target, RmOptions::default())?;
        self.sync_dir();
        Ok(())
    }

    /// Every receipt here, each read when it is reached; an error for one that cannot be read. The outer
    /// error is of the directory.
    fn receipts(&self) -> SysResult<impl Iterator<Item = Result<DelegationReceipt>> + '_> {
        let names = fs::readdir(&self.dir)?;
        Ok(names
            .into_iter()
            .filter(|name| name.ends_with(".json"))
            .map(|name| parse_receipt(&fs::read_text(self.path(&name))?)))
    }

    /// Every receipt that is not settled yet, and how many cannot be read. A file seen settled is not read
    /// again until it is replaced, so the daemon's clean-up can look often.
    pub fn open(&self) -> Result<OpenReceipts> {
        let names = match fs::readdir(&self.dir) {
            Ok(names) => names,
            Err(error) if error.is("ENOENT") => return Ok(OpenReceipts::default()),
            Err(error) => return Err(error.into()),
        };
        let mut open = OpenReceipts::default();
        for name in names.into_iter().filter(|name| name.ends_with(".json")) {
            match self.open_file(name) {
                Ok(receipt) => open.receipts.extend(receipt),
                Err(_) => open.unreadable += 1,
            }
        }
        Ok(open)
    }

    /// The receipt in the file, unless it is settled.
    fn open_file(&self, name: String) -> Result<Option<DelegationReceipt>> {
        let file = self.path(&name);
        let stat = fs::stat(&file)?;
        let version = (stat.ino, stat.size, stat.mtime_ns);
        if self.settled_files.borrow().get(&name) == Some(&version) {
            return Ok(None);
        }
        let receipt = parse_receipt(&fs::read_text(&file)?)?;
        if receipt.state == DelegationReceiptState::Settled {
            self.settled_files.borrow_mut().insert(name, version);
            return Ok(None);
        }
        Ok(Some(receipt))
    }

    /// How many delegations to `profile` (under `credential_id`, when given) still matter to their parent: not
    /// settled, and of a parent run that `parent_active` says has not ended (#2606; left out, every parent
    /// counts as active). What an ended parent left behind is not in use: the daemon's clean-up settles it,
    /// under a later enrollment too where that one may (`cleanup`). A receipt that cannot be read counts, so an enrollment never strands what
    /// it cannot see.
    pub async fn in_use(
        &self,
        profile: &str,
        parent_active: Option<&ParentActive>,
        credential_id: Option<&str>,
    ) -> Result<usize> {
        let open = self.open()?;
        let mut count = open.unreadable;
        for receipt in open.receipts {
            if receipt.profile != profile || credential_id.is_some_and(|id| receipt.binding.credential_id != id) {
                continue;
            }
            let active = match parent_active {
                Some(active) => active(&receipt.parent_run_id).await?,
                None => true,
            };
            count += usize::from(active);
        }
        Ok(count)
    }

    /// Cancellations still being settled under one binding (never another's), at most 20.
    pub fn cancel_pending(&self, binding: &DelegationBinding) -> Vec<DelegationReceipt> {
        // An unreadable receipt is left for its own delegation to refuse on.
        let receipts = self.receipts().into_iter().flatten().flatten();
        receipts
            .filter(|receipt| receipt.state == DelegationReceiptState::CancelPending && receipt.binding == *binding)
            .take(20)
            .collect()
    }
}

fn parse_receipt(text: &str) -> Result<DelegationReceipt> {
    let value = parse(text).map_err(OrreryError::foreign)?;
    Ok(DelegationReceipt::parse(&value)?)
}

/// The outcome a generation settled with, as the receipt states it once that generation is back.
pub(crate) fn settled_as(outcome: DelegationReceiptPreviousOutcome) -> DelegationReceiptOutcome {
    match outcome {
        DelegationReceiptPreviousOutcome::Succeeded => DelegationReceiptOutcome::Succeeded,
        DelegationReceiptPreviousOutcome::Failed => DelegationReceiptOutcome::Failed,
        DelegationReceiptPreviousOutcome::Cancelled => DelegationReceiptOutcome::Cancelled,
        DelegationReceiptPreviousOutcome::NeverAdmitted => DelegationReceiptOutcome::NeverAdmitted,
    }
}

impl DelegationReceipt {
    /// This settled generation, as the one that replaces it records it. One that does not say how it ended is
    /// never replaced.
    pub(crate) fn as_previous(&self) -> Result<DelegationReceiptPrevious> {
        let Some(outcome) = self.outcome else {
            return Err(OrreryError::plain(
                "a settled delegation receipt does not say how its run ended",
            ));
        };
        Ok(DelegationReceiptPrevious {
            generation: self.generation,
            key: self.key.clone(),
            remote_run_id: self.remote_run_id.clone(),
            outcome: match outcome {
                DelegationReceiptOutcome::Succeeded => DelegationReceiptPreviousOutcome::Succeeded,
                DelegationReceiptOutcome::Failed => DelegationReceiptPreviousOutcome::Failed,
                DelegationReceiptOutcome::Cancelled => DelegationReceiptPreviousOutcome::Cancelled,
                DelegationReceiptOutcome::NeverAdmitted => DelegationReceiptPreviousOutcome::NeverAdmitted,
            },
            origin: self.origin.clone(),
            collaboration: self.collaboration.clone(),
        })
    }
}

/// The remote admission key for one generation of one delegation: at most 128 bytes, stable.
pub fn delegation_key(parent_run_id: &str, delegation_id: &str, generation: i64) -> String {
    let digest = crypto::sha256_hex(format!("{parent_run_id}\n{delegation_id}\n{generation}"));
    format!("orca-delegate-{}", &digest[..48]) // rename-keep: idempotency key a remote daemon already holds for in-flight delegations
}
