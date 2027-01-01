//! Store format marker and cross-version carryover policy (#566).
//!
//! A store records the format (store epoch) and the Orrery version that last wrote it in
//! `store-format.json`. Every writer checks it before touching anything else:
//!
//! - Same format, or an unmarked store with positive evidence that a released build of this format
//!   wrote it (see [`ADOPTABLE_UNMARKED_FORMAT`]): open in place (and stamp). An app update that keeps
//!   the format, the automatic desktop path, needs nothing else.
//! - The previous supported format, or an unmarked store from before that line: ordinary startup
//!   refuses (`CARRYOVER_REQUIRED`). `orrery store carry-forward`, run with every other Orrery process
//!   stopped, converts it explicitly ([`store_format_carryover`](crate::store_format_carryover)): a
//!   verified whole-store backup into `format-backups/`, a check that nothing else wrote meanwhile, a
//!   read of the store under the current format, and only then the marker. Any failure leaves the prior
//!   format in charge. The desktop app's bundled daemon does the same automatically on the first start
//!   after an update, and only then, when the caller hands [`enter_store_format`] a
//!   [`CarryoverAuthority`]: proof that this process holds the store's exclusive writer fence and that
//!   the updater handed it the store (#897). The fence must hold throughout.
//! - An older format this build no longer reads: refuse, naming the release to open it with first.
//! - A format this build does not know (in practice, one written by a newer Orrery): refuse for reads
//!   and writes alike. The store is never rewritten.
//!
//! `STORE_FORMAT_EPOCH` must equal `storeEpoch` in `release-compatibility.json`; a test holds them
//! together. Changing the epoch means appending to [`STORE_FORMAT_HISTORY`].
//!
//! The switch between files and SQLite (#339) is in [`store_format_switch`](crate::store_format_switch).

use std::rc::Rc;

use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, finish, json, node_path};
use orrery_js::{date, json as js, regexp};
use orrery_schema::Parse as _;
use orrery_store::{
    PosixPrivateCopy, PrivateCopyBackend, SQLITE_STORE_FORMAT_EPOCH, STORE_FORMAT_FILE, StoreBackend, backend_of_epoch,
};
use orrery_sys::durable_file::{create_durable, replace_file, sync_directory, sync_file};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{self, RmOptions};
use orrery_sys::{SysResultExt as _, crypto, os, process};

use crate::generated::{StoreFormatMarker, StoreFormatMarkerConvertedFrom};
use crate::sqlite::legacy_fence::read_sqlite_switch_journal;
use crate::store_format_carryover::{
    CarryoverFailure, CarryoverHooks, Hook, STORE_FORMAT_BACKUP_DIR, SlotChoice, choose_backup_slot,
    ensure_backup_slots, find_recovery_record, prune_format_backups, stage_carryover, store_matches_archive,
    windows_boot_id,
};
use crate::store_format_lock::STORE_FORMAT_LOCK;
use crate::store_format_switch::{settle_sqlite_switch, switch_interrupted};

/// Windows store format carryover (#910). On since the automated power-cut test (#947,
/// `.github/workflows/windows-power-cut.yml`) found the slot archive and the recovery record intact in
/// every NTFS state it replayed: each flush point, plus sampled cuts and torn writes between flushes
/// (not every possible order). Switched off, every Windows carryover is refused (`UNDURABLE`) and
/// nothing is touched; tests and probes still pass `windows_carryover: Some(false)` to check that path.
pub const WINDOWS_STORE_CARRYOVER: bool = true;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreFormatRelease {
    pub epoch: &'static str,
    /// The first release line that wrote the format.
    pub release: &'static str,
}

/// Oldest first.
pub const STORE_FORMAT_HISTORY: [StoreFormatRelease; 2] = [
    StoreFormatRelease {
        epoch: "ownership-fences-v1",
        release: "0.6",
    },
    StoreFormatRelease {
        epoch: "operator-journals-v4",
        release: "0.7",
    },
];
pub const STORE_FORMAT_EPOCH: &str = STORE_FORMAT_HISTORY[STORE_FORMAT_HISTORY.len() - 1].epoch;
/// This format and the one before it are read in place.
pub const SUPPORTED_STORE_FORMATS: [&str; 2] = [
    STORE_FORMAT_HISTORY[STORE_FORMAT_HISTORY.len() - 2].epoch,
    STORE_FORMAT_EPOCH,
];

fn history() -> [&'static str; STORE_FORMAT_HISTORY.len()] {
    STORE_FORMAT_HISTORY.map(|format| format.epoch)
}

/// `NEWER`, `TOO_OLD` and `DAMAGED` describe the marker; the rest are carryover refusals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreFormatReason {
    Newer,
    SwitchRefused,
    TooOld,
    Damaged,
    CarryoverRequired,
    Busy,
    Unreadable,
    BackupsUnsafe,
    FenceLost,
    AppOwned,
    Undurable,
    Interrupted,
    SourceChanged,
}

impl StoreFormatReason {
    pub fn as_str(self) -> &'static str {
        match self {
            StoreFormatReason::Newer => "NEWER",
            StoreFormatReason::SwitchRefused => "SWITCH_REFUSED",
            StoreFormatReason::TooOld => "TOO_OLD",
            StoreFormatReason::Damaged => "DAMAGED",
            StoreFormatReason::CarryoverRequired => "CARRYOVER_REQUIRED",
            StoreFormatReason::Busy => "BUSY",
            StoreFormatReason::Unreadable => "UNREADABLE",
            StoreFormatReason::BackupsUnsafe => "BACKUPS_UNSAFE",
            StoreFormatReason::FenceLost => "FENCE_LOST",
            StoreFormatReason::AppOwned => "APP_OWNED",
            StoreFormatReason::Undurable => "UNDURABLE",
            StoreFormatReason::Interrupted => "INTERRUPTED",
            StoreFormatReason::SourceChanged => "SOURCE_CHANGED",
        }
    }
}

/// `new StoreFormatError(reason, message, storeDir)`. An error of this kind carries its reason, which
/// [`store_format_reason`] reads.
pub fn store_format_error(reason: StoreFormatReason, message: impl AsRef<str>, store_dir: &str) -> OrreryError {
    OrreryError::new(ErrorCode::StoreFormat, message)
        .with_details(json!({ "reason": reason.as_str(), "storeDir": store_dir }))
        .attach(reason)
}

/// `error instanceof StoreFormatError ? error.reason : undefined`
pub fn store_format_reason(error: &OrreryError) -> Option<StoreFormatReason> {
    error.attached().copied()
}

/// A carryover refusal as the store's own; any other error as it is.
pub(crate) fn refused(error: OrreryError, store_dir: &str) -> OrreryError {
    let reason = match error.attached::<CarryoverFailure>() {
        Some(CarryoverFailure::Busy) => StoreFormatReason::Busy,
        Some(CarryoverFailure::Unreadable) => StoreFormatReason::Unreadable,
        Some(CarryoverFailure::BackupsUnsafe) => StoreFormatReason::BackupsUnsafe,
        Some(CarryoverFailure::FenceLost) => StoreFormatReason::FenceLost,
        None => return error,
    };
    store_format_error(reason, error.message(), store_dir)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreFormatStatus {
    Fresh,
    Current,
    /// An unmarked store this format's line wrote, now stamped without conversion.
    Adopted,
    /// Carried forward, after a verified backup. `from` is the format it had, or "unmarked".
    Carried {
        from: String,
        backup: String,
    },
}

impl StoreFormatStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            StoreFormatStatus::Fresh => "fresh",
            StoreFormatStatus::Current => "current",
            StoreFormatStatus::Adopted => "adopted",
            StoreFormatStatus::Carried { .. } => "carried",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreFormatOutcome {
    pub status: StoreFormatStatus,
    pub epoch: &'static str,
    pub backend: StoreBackend,
}

impl StoreFormatOutcome {
    fn new(status: StoreFormatStatus, epoch: &'static str) -> Self {
        StoreFormatOutcome {
            status,
            epoch,
            backend: backend_of_epoch(epoch),
        }
    }
}

/// A writer fence this process holds over the store.
pub trait StoreWriteFence {
    /// True only while it still holds it.
    fn check(&self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarryoverSettled {
    Carried,
    Refused,
}

/// Permission to carry an older-format store forward during startup (#897). Only the desktop app's
/// bundled daemon gets one, on the first start after an update, from proof that it holds the store's
/// exclusive writer fence and that the updater handed it this exact store.
#[derive(Clone)]
pub struct CarryoverAuthority {
    pub fence: Rc<dyn StoreWriteFence>,
    /// Where private copies may go; defaults to the POSIX owner-only backups directory.
    pub privacy: Option<Rc<dyn PrivateCopyBackend>>,
    /// Called once with how it ended; not called when the carryover was interrupted by an error.
    pub settle: Rc<dyn Fn(CarryoverSettled) -> LocalBoxFuture<'static, Result<()>>>,
    /// Injected for tests.
    pub after_copy: Option<Hook>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreFormatMode {
    Write,
    /// Checks only and never writes (closed update validation).
    Read,
}

pub type AskCarryover = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Option<CarryoverAuthority>>>>;

#[derive(Clone)]
pub struct StoreFormatOptions {
    /// The Orrery version doing the open, recorded in the marker.
    pub app_version: String,
    pub mode: StoreFormatMode,
    /// Asked only when the store needs carrying forward (`CARRYOVER_REQUIRED`) in write mode. An
    /// answer of `None` keeps the refusal, exactly as without this option.
    pub carryover: Option<AskCarryover>,
    /// Windows (#910): where private files may be created. With it, a Windows write-mode open of a
    /// store this build may write also creates the store's two backup slots if they are missing, so
    /// that a later format carryover finds slots older than the current boot.
    pub privacy: Option<Rc<dyn PrivateCopyBackend>>,
    pub injected: Injected,
}

impl StoreFormatOptions {
    pub fn new(app_version: impl Into<String>, mode: StoreFormatMode) -> Self {
        StoreFormatOptions {
            app_version: app_version.into(),
            mode,
            carryover: None,
            privacy: None,
            injected: Injected::default(),
        }
    }
}

/// What only tests and the NTFS probes give.
#[derive(Clone, Default)]
pub struct Injected {
    pub now: Option<Rc<dyn Fn() -> i64>>,
    /// Defaults to this process's platform.
    pub platform: Option<&'static str>,
    /// Windows' boot counter ([`windows_boot_id`]).
    pub boot_id: Option<Rc<dyn Fn() -> Option<i64>>>,
    /// Overrides [`WINDOWS_STORE_CARRYOVER`].
    pub windows_carryover: Option<bool>,
}

impl Injected {
    pub(crate) fn now(&self) -> i64 {
        self.now.as_ref().map_or_else(date::now, |now| now())
    }

    pub(crate) fn windows(&self) -> bool {
        self.platform.unwrap_or(os::PLATFORM) == "win32"
    }

    fn boot(&self) -> Option<i64> {
        self.boot_id.as_ref().map_or_else(windows_boot_id, |boot| boot())
    }
}

/// Read the marker without checking it; `None` when the store has none.
pub async fn read_store_format(store_dir: &str) -> Result<Option<StoreFormatMarker>> {
    let file = node_path::join(&[store_dir, STORE_FORMAT_FILE]);
    let Some(text) = fs::read_text(&file).await.unless("ENOENT")? else {
        return Ok(None);
    };
    let marker = js::parse(&text)
        .ok()
        .and_then(|value| StoreFormatMarker::parse(&value).ok());
    marker.map(Some).ok_or_else(|| {
        let message =
            format!("{file} is damaged. Restore a complete backup of the store, or stop Orrery and repair the file.");
        store_format_error(StoreFormatReason::Damaged, message, store_dir)
    })
}

/// A marker written but not yet renamed into place: a start ended there changed nothing (#2491).
fn is_staged_marker(name: &str) -> bool {
    regexp!(r"^store-format\.json\.[0-9a-f-]{36}\.tmp$").test(name)
}

/// Whether the store holds anything an earlier Orrery wrote (marker-less stores only).
async fn holds_data(store_dir: &str) -> Result<bool> {
    let names = fs::readdir(store_dir).await.unless("ENOENT")?.unwrap_or_default();
    Ok(names.iter().any(|name| {
        name == ".workspace-identified"
            || !name.starts_with('.') && name != STORE_FORMAT_BACKUP_DIR && !is_staged_marker(name)
    }))
}

/// Refuse a store whose format this build does not read.
pub(crate) fn judge(store_dir: &str, marker: &StoreFormatMarker) -> Result<()> {
    let StoreFormatMarker { epoch, written_by, .. } = marker;
    if SUPPORTED_STORE_FORMATS.contains(&&**epoch) || epoch == SQLITE_STORE_FORMAT_EPOCH {
        return Ok(());
    }
    // A known format that is not read is before the current one, so there is one after it.
    let next = STORE_FORMAT_HISTORY.windows(2).find(|pair| pair[0].epoch == epoch);
    if let Some([_, bridge]) = next {
        return Err(store_format_error(
            StoreFormatReason::TooOld,
            format!(
                "This store was written by Orrery {written_by} (store format {epoch}), which this Orrery no longer opens directly. Open it once with Orrery {}.x to carry it forward, then try again.",
                bridge.release
            ),
            store_dir,
        ));
    }
    let restore = match &marker.backup {
        Some(backup) => {
            let how = if backup.ends_with(".zip") {
                format!(" {}", windows_restore(backup))
            } else {
                String::new()
            };
            format!(
                ", or restore the backup in {backup} to use this version (changes made after that backup are not in it).{how}"
            )
        }
        None => ".".to_owned(),
    };
    Err(store_format_error(
        StoreFormatReason::Newer,
        format!(
            "This store was written by Orrery {written_by} (store format {epoch}), which is newer than this Orrery can open. Nothing was changed. Install Orrery {written_by} or later{restore}"
        ),
        store_dir,
    ))
}

/// The one format whose unmarked stores startup may stamp without converting: every released Orrery
/// that wrote it (0.7.0-rc.2, 0.7.0) predates the marker. Once the epoch moves on, no unmarked store is
/// adopted again.
pub const ADOPTABLE_UNMARKED_FORMAT: &str = "operator-journals-v4";

/// A regular, non-linked file or directory, private to this user where modes apply.
async fn owned_entry(path: &str, directory: bool) -> Option<fs::Stat> {
    let info = fs::lstat(path).await.ok()?;
    let kind = if directory { info.is_directory() } else { info.is_file() };
    let private = cfg!(windows) || info.mode & 0o077 == 0 && Some(info.uid) == process::getuid();
    (kind && private).then_some(info)
}

/// Positive evidence that an unmarked store was written by a released 0.7 build, which is the only line
/// that writes either of these, and that both are intact (#566):
///
/// - workspace identity: `.workspace-identified` holding exactly "1\n", and `workspace-identity/id`
///   holding one v4 UUID (`workspace_identity` in orrery-store);
/// - the private execution key: `private-execution/.execution-key`, exactly 32 bytes (`protected_file`
///   in orrery-sys).
///
/// v0.6.0 and every earlier release wrote neither. The 0.7 desktop app's daemon (`serve`, including
/// `serve --read-only`) and `submit` write both on first open; a store only ever used through other 0.7
/// commands has no identity and goes through `orrery store carry-forward`. Anything partial, linked,
/// foreign-owned or malformed is not evidence.
async fn written_by_adoptable_line(store_dir: &str) -> Result<bool> {
    if STORE_FORMAT_EPOCH != ADOPTABLE_UNMARKED_FORMAT {
        return Ok(false);
    }
    let at = |parts: &[&str]| node_path::join(&[&[store_dir], parts].concat());
    let (flag, id) = (at(&[".workspace-identified"]), at(&["workspace-identity", "id"]));
    let key = owned_entry(&at(&["private-execution", ".execution-key"]), false).await;
    if owned_entry(&flag, false).await.is_none()
        || owned_entry(&at(&["workspace-identity"]), true).await.is_none()
        || owned_entry(&id, false).await.is_none()
        || owned_entry(&at(&["private-execution"]), true).await.is_none()
        || key.is_none_or(|key| key.size != 32)
    {
        return Ok(false);
    }
    let (flag, id) = (fs::read_text(flag).await?, fs::read_text(id).await?);
    Ok(flag == "1\n" && id.strip_suffix('\n').is_some_and(crypto::is_uuid_v4))
}

fn carryover_required(store_dir: &str, from: &str) -> OrreryError {
    let written = if from == "unmarked" {
        "by an Orrery release before 0.7".to_owned()
    } else {
        format!("in store format {from}")
    };
    store_format_error(
        StoreFormatReason::CarryoverRequired,
        format!(
            "This store was written {written}, and this Orrery (store format {STORE_FORMAT_EPOCH}) does not convert it during ordinary startup. Stop every Orrery app, daemon and command using it, then run `orrery store carry-forward` once. Nothing was changed."
        ),
        store_dir,
    )
}

/// What a new marker says.
#[derive(Default)]
pub(crate) struct Stamp<'a> {
    pub(crate) epoch: &'static str,
    pub(crate) written_by: &'a str,
    pub(crate) now: i64,
    pub(crate) backup: Option<String>,
    pub(crate) sqlite_id: Option<String>,
    pub(crate) converted_from: Option<StoreFormatMarkerConvertedFrom>,
}

/// Write the marker durably: flushed before the rename that makes it current, and the rename flushed
/// before this returns, so no writer is admitted on a marker a crash could still undo. `guard` runs
/// with no await between it and that rename; when it fails, nothing is changed.
pub(crate) async fn stamp(
    store_dir: &str,
    stamp: Stamp<'_>,
    guard: impl FnOnce() -> Result<()>,
    after_rename: Option<&Hook>,
) -> Result<()> {
    let filled = |text: Option<String>| text.filter(|text| !text.is_empty());
    let marker = StoreFormatMarker {
        epoch: stamp.epoch.to_owned(),
        written_by: stamp.written_by.to_owned(),
        updated_at: date::to_iso_string(stamp.now),
        backup: filled(stamp.backup),
        sqlite_id: filled(stamp.sqlite_id),
        converted_from: stamp.converted_from,
    };
    // Under the format lock, so a marker still staged was left by an ended process.
    for name in fs::readdir(store_dir).await? {
        if is_staged_marker(&name) {
            fs::rm(node_path::join(&[store_dir, &name]), RmOptions::force()).await?;
        }
    }
    let file = node_path::join(&[store_dir, STORE_FORMAT_FILE]);
    let tmp = format!("{file}.{}.tmp", crypto::random_uuid());
    create_durable(&tmp, js::stringify_indent(&marker, 2) + "\n").await?;
    if let Err(error) = guard() {
        fs::rm(&tmp, RmOptions::force()).await?;
        return Err(error);
    }
    replace_file(&tmp, &file).await?;
    if let Some(after_rename) = after_rename {
        after_rename().await?;
    }
    sync_marker(store_dir).await
}

/// Flush the marker and its directory entry.
pub(crate) async fn sync_marker(store_dir: &str) -> Result<()> {
    if cfg!(windows) {
        sync_file(node_path::join(&[store_dir, STORE_FORMAT_FILE])).await?;
    }
    Ok(sync_directory(store_dir).await?)
}

/// The format a current store stays in: files, or SQLite once switched (`store_backend`).
fn kept(marker: Option<&StoreFormatMarker>) -> &'static str {
    match marker {
        Some(marker) if marker.epoch == SQLITE_STORE_FORMAT_EPOCH => SQLITE_STORE_FORMAT_EPOCH,
        _ => STORE_FORMAT_EPOCH,
    }
}

async fn check(store_dir: &str, options: &StoreFormatOptions) -> Result<Option<StoreFormatMarker>> {
    let marker = read_store_format(store_dir).await?;
    if let Some(marker) = &marker {
        judge(store_dir, marker)?;
    }
    // Windows (#910): a backup archive recording a conversion this Orrery cannot open outlives a lost
    // marker, so the marker alone is not trusted to say the store is not newer.
    if options.injected.windows() {
        refuse_newer_record(store_dir, marker.as_ref()).await?;
    }
    Ok(marker)
}

async fn classify(store_dir: &str, marker: Option<&StoreFormatMarker>) -> Result<StoreFormatStatus> {
    match marker {
        Some(marker) if marker.epoch == kept(Some(marker)) => Ok(StoreFormatStatus::Current),
        Some(marker) => Err(carryover_required(store_dir, &marker.epoch)),
        None if !holds_data(store_dir).await? => Ok(StoreFormatStatus::Fresh),
        None if written_by_adoptable_line(store_dir).await? => Ok(StoreFormatStatus::Adopted),
        None => Err(carryover_required(store_dir, "unmarked")),
    }
}

/// Check the store's format before any other store access. Ordinary startup never converts a store: it
/// opens the current format, stamps a fresh store or an unmarked store this format's line already
/// wrote, and refuses everything else (`CARRYOVER_REQUIRED` for an older format). Fails with a
/// [`store_format_error`].
pub async fn enter_store_format(store_dir: &str, options: StoreFormatOptions) -> Result<StoreFormatOutcome> {
    if options.mode == StoreFormatMode::Read {
        let marker = check(store_dir, &options).await?;
        if read_sqlite_switch_journal(store_dir).await?.is_some() {
            return Err(switch_interrupted(store_dir));
        }
        let status = classify(store_dir, marker.as_ref()).await?;
        return Ok(StoreFormatOutcome::new(status, kept(marker.as_ref())));
    }
    let store_dir = store_dir.to_owned();
    finish(async move {
        fs::mkdir_all(&store_dir).await?;
        let lock = node_path::join(&[&store_dir, STORE_FORMAT_LOCK]);
        with_file_lock(&lock, &FileLockOptions::default(), async |_| {
            enter_locked(&store_dir, &options).await
        })
        .await
    })
    .await
}

async fn enter_locked(store_dir: &str, options: &StoreFormatOptions) -> Result<StoreFormatOutcome> {
    settle_sqlite_switch(store_dir, read_store_format(store_dir).await?.as_ref()).await?;
    let marker = check(store_dir, options).await?;
    let status = match classify(store_dir, marker.as_ref()).await {
        Ok(status) => status,
        Err(error) => return carry_at_startup(store_dir, marker, options, error).await,
    };
    let epoch = kept(marker.as_ref());
    let same = marker
        .as_ref()
        .is_some_and(|marker| marker.written_by == options.app_version);
    if status != StoreFormatStatus::Current || !same {
        let marker = marker.unwrap_or_else(|| StoreFormatMarker::new(String::new(), String::new(), String::new()));
        let renewed = Stamp {
            epoch,
            written_by: &options.app_version,
            now: options.injected.now(),
            backup: marker.backup,
            sqlite_id: marker.sqlite_id,
            converted_from: marker.converted_from,
        };
        stamp(store_dir, renewed, || Ok(()), None).await?;
    }
    if options.injected.windows()
        && let Some(privacy) = &options.privacy
    {
        // Best effort: without slots a later carryover only waits for a restart (UNDURABLE).
        _ = ensure_backup_slots(store_dir, &**privacy, options.injected.boot()).await;
    }
    Ok(StoreFormatOutcome::new(status, epoch))
}

/// The store needs carrying forward, or could not be judged: `error` says which. Carries it when the
/// caller has the authority to.
async fn carry_at_startup(
    store_dir: &str,
    marker: Option<StoreFormatMarker>,
    options: &StoreFormatOptions,
    error: OrreryError,
) -> Result<StoreFormatOutcome> {
    let ask = options.carryover.as_ref();
    let Some(ask) = ask.filter(|_| store_format_reason(&error) == Some(StoreFormatReason::CarryoverRequired)) else {
        return Err(error);
    };
    let Some(authority) = ask().await? else {
        return Err(error);
    };
    let forward = CarryForwardOptions {
        app_version: options.app_version.clone(),
        after_copy: authority.after_copy.clone(),
        fence: Some(authority.fence.clone()),
        privacy: authority.privacy.clone().or_else(|| options.privacy.clone()),
        injected: options.injected.clone(),
    };
    match carry_locked(store_dir, marker, &forward).await {
        Ok(outcome) => {
            (authority.settle)(CarryoverSettled::Carried).await?;
            Ok(outcome)
        }
        Err(refusal) => {
            // UNDURABLE waits for Windows to restart, with nothing copied: the handoff stays bound to
            // this writer's claim, as after an interruption, so the next start retries under it.
            let reason = store_format_reason(&refusal);
            if reason.is_some_and(|reason| reason != StoreFormatReason::Undurable) {
                (authority.settle)(CarryoverSettled::Refused).await?;
            }
            Err(refusal)
        }
    }
}

struct CarryForwardOptions {
    app_version: String,
    after_copy: Option<Hook>,
    /// The writer fence the caller holds (#897). Checked before the copy, after it, after the read
    /// check and just before the marker; once it no longer holds, nothing is carried (`FENCE_LOST`).
    fence: Option<Rc<dyn StoreWriteFence>>,
    privacy: Option<Rc<dyn PrivateCopyBackend>>,
    injected: Injected,
}

fn fence_lost(store_dir: &str) -> OrreryError {
    crate::store_format_carryover::carryover_refused(
        CarryoverFailure::FenceLost,
        format!(
            "This Orrery no longer provably holds the only write access to {store_dir}, so the store was not carried forward and its prior format stays in charge. Close every Orrery app, daemon and command using this workspace, then start Orrery again."
        ),
    )
}

const EXTRACTION: &str = "extraction does not restore the access rules that keep the store's private records to you.";

/// How to go back to a Windows slot archive (store-format-restore.ts of the command line, #1797). Never by
/// hand: a ZIP round trip keeps the bytes but not the access rules that keep the execution key and private
/// records to this user.
fn windows_restore(archive: &str) -> String {
    format!(
        "To go back to that backup, run `orrery store restore \"{archive}\" <new folder>`. Do not extract that backup by hand: {EXTRACTION}"
    )
}

async fn refuse_newer_record(store_dir: &str, marker: Option<&StoreFormatMarker>) -> Result<()> {
    let epoch = marker.map(|marker| &*marker.epoch);
    match find_recovery_record(store_dir, epoch, STORE_FORMAT_EPOCH, &history())
        .await
        .newer
    {
        Some(newer) => Err(newer_record(store_dir, &newer)),
        None => Ok(()),
    }
}

fn newer_record(store_dir: &str, newer: &crate::store_format_carryover::RecoveryRecord) -> OrreryError {
    store_format_error(
        StoreFormatReason::Newer,
        format!(
            "The backup in {} records that this store was converted to format {}, which is newer than this Orrery can open. Nothing was changed. Install the Orrery version that converted it. {}",
            newer.path,
            newer.manifest.to,
            windows_restore(&newer.path)
        ),
        store_dir,
    )
}

/// The carryover of an older-format store. It refuses when quiescence cannot be confirmed
/// ([`store_format_carryover`](crate::store_format_carryover)), and stamps the current format only after
/// a verified backup and a read check. Under the format lock, with the marker read under it.
async fn carry_locked(
    store_dir: &str,
    marker: Option<StoreFormatMarker>,
    options: &CarryForwardOptions,
) -> Result<StoreFormatOutcome> {
    if let Some(marker) = &marker {
        judge(store_dir, marker)?;
        if marker.epoch == kept(Some(marker)) {
            return Ok(StoreFormatOutcome::new(StoreFormatStatus::Current, kept(Some(marker))));
        }
    } else if !holds_data(store_dir).await? {
        return Err(store_format_error(
            StoreFormatReason::Unreadable,
            format!("{store_dir} holds no Orrery store to carry forward."),
            store_dir,
        ));
    }
    let privacy = options.privacy.clone().unwrap_or_else(|| Rc::new(PosixPrivateCopy));
    let fence = || match &options.fence {
        Some(fence) if !fence.check() => Err(fence_lost(store_dir)),
        _ => Ok(()),
    };
    let epoch = marker.as_ref().map(|marker| &*marker.epoch);
    let from = epoch.unwrap_or("unmarked").to_owned();
    let carried = |backup: String| {
        let status = StoreFormatStatus::Carried {
            from: from.clone(),
            backup,
        };
        StoreFormatOutcome::new(status, STORE_FORMAT_EPOCH)
    };
    let current = |now: i64, backup: &str| Stamp {
        epoch: STORE_FORMAT_EPOCH,
        written_by: &options.app_version,
        now,
        backup: Some(backup.to_owned()),
        ..Stamp::default()
    };
    // The marker may only become durable after the backup it names. POSIX orders the two with a
    // directory fsync after each rename. Windows documents no such barrier for a directory entry, so
    // there the backup goes into a slot file that already existed before Windows last started, rewritten
    // in place and flushed before the marker is created (#910). Until a slot is that old, carryover
    // fails closed: nothing is copied and the prior format stays in charge.
    let mut slot = None;
    if options.injected.windows() {
        if !options.injected.windows_carryover.unwrap_or(WINDOWS_STORE_CARRYOVER) {
            return Err(store_format_error(
                StoreFormatReason::Undurable,
                "This Orrery does not yet change a store's format on Windows, because it cannot yet prove that the backup it takes first survives a power cut. Nothing was changed. Keep using the Orrery version that last opened this store until an update that can carry it forward.",
                store_dir,
            ));
        }
        let boot = options.injected.boot();
        fence().map_err(|error| refused(error, store_dir))?;
        let slots = ensure_backup_slots(store_dir, &*privacy, boot).await;
        slots.map_err(|error| refused(error, store_dir))?;
        // The marker is created by a rename, whose directory entry Windows does not promise to keep
        // across a power cut, so the marker may be older than the slot archive written before it. That
        // archive is the durable record: finish its conversion if the store is still exactly what it
        // archived, and otherwise refuse without touching it.
        let records = find_recovery_record(store_dir, epoch, STORE_FORMAT_EPOCH, &history()).await;
        if let Some(newer) = &records.newer {
            return Err(newer_record(store_dir, newer));
        }
        if records.pending.len() > 1 {
            let backups = node_path::join(&[store_dir, STORE_FORMAT_BACKUP_DIR]);
            return Err(store_format_error(
                StoreFormatReason::Interrupted,
                format!(
                    "Both backups in {backups} record an unfinished change of this store's format, so which one applies cannot be decided. Neither was selected, nothing was changed, and both backups are kept. Open the store with the Orrery version that last wrote it. To look at either backup, choose one yourself and run `orrery store restore \"{}\" <new folder>`: it goes into a separate new folder, and this store stays as it is. Do not extract either backup by hand: {EXTRACTION}",
                    node_path::join(&[&backups, "<backup you choose>"])
                ),
                store_dir,
            ));
        }
        if let Some(record) = records.pending.into_iter().next() {
            fence()?;
            if record.manifest.to != STORE_FORMAT_EPOCH || !store_matches_archive(store_dir, &record.path).await {
                return Err(store_format_error(
                    StoreFormatReason::Interrupted,
                    format!(
                        "A change of this store's format to {} was interrupted, and the store has changed since the backup taken for it in {}. Nothing was changed, and that backup is kept. Open the store with the Orrery version that last wrote it. {}",
                        record.manifest.to,
                        record.path,
                        windows_restore(&record.path)
                    ),
                    store_dir,
                ));
            }
            let now = options.injected.now();
            stamp(store_dir, current(now, &record.path), fence, None).await?;
            return Ok(carried(record.path));
        }
        let choice = SlotChoice {
            keep: marker.as_ref().and_then(|marker| marker.backup.as_deref()),
            boot,
            marker_epoch: epoch,
            history: &history(),
        };
        slot = choose_backup_slot(store_dir, &*privacy, choice).await;
        if slot.is_none() {
            return Err(store_format_error(
                StoreFormatReason::Undurable,
                "This Orrery keeps the backup it takes before changing the store's format in a file that must already have been on disk when Windows last started, and none is yet, so the store was not carried forward. Nothing else was changed. Restart Windows, then start Orrery again.",
                store_dir,
            ));
        }
    }
    let now = options.injected.now();
    let hooks = CarryoverHooks {
        after_copy: options.after_copy.clone(),
        fence: &fence,
        privacy: &*privacy,
        slot,
        reads: None,
    };
    let backup = async {
        let staged = stage_carryover(store_dir, &from, STORE_FORMAT_EPOCH, now, hooks).await?;
        let backup = staged.commit().await?;
        // The backup is published and durable; the marker is what changes the format, and the fence is
        // checked once more with no await between that check and the marker's rename.
        stamp(store_dir, current(now, &backup), fence, None).await?;
        Ok(backup)
    };
    let backup = backup.await.map_err(|error| refused(error, store_dir))?;
    prune_format_backups(store_dir, &backup, &*privacy).await?;
    Ok(carried(backup))
}
