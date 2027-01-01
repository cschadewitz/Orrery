//! Indexed admission journal. Only opaque pointers/counters are public; records reuse
//! [`ExecutionStore`].
//!
//! Reclaiming snapshots, compacting claims and measuring the journal (#399) are commands of the
//! command line, which stays in TypeScript. The daemon reads what a compaction left, and finishes one
//! that was interrupted.

use std::rc::Rc;

use async_trait::async_trait;
use hmac::{Hmac, KeyInit as _, Mac as _};
use orrery_base::{
    CompactedRetryClaim, ErrorCode, Json, JsonObject, OrreryError, Result, Work, finish, json, node_path,
};
use orrery_js::json as js;
use orrery_model::admission_retry::{
    FreshValidation, RetryClaim, RetryClaimFinder, RetryClaimStore, RetryFaults, RetryLimits, RetryOperationKind,
    RetryPhase, RetryRecord, RetryScope, RetryTombstone, RetryTombstones,
};
use orrery_schema::Schema;
use orrery_sys::durable_file::{create_durable, replace_file, sync_directory};
use orrery_sys::file_lock::{FileLockOptions, HeldLock, with_file_lock};
use orrery_sys::{SysResultExt as _, crypto, fs};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::sync::oneshot;

use crate::execution_store::ExecutionStore;
use crate::generated::admission_retry_store::{
    CATALOG_SCHEMA, Catalog, CatalogTombstones, POINTER_SCHEMA, Pending, Pointer, RECORD_SCHEMA, TOMB_POINTER_SCHEMA,
    TOMB_SCHEMA, TombPointer,
};
use crate::store_contracts::MAX_SAFE_INTEGER;

const CATALOG: &str = "catalog.json";
const CURSOR: &str = "cursor.json";
/// The generation that keeps the lookup salt.
const SALT: &str = "admission-retry-lookup";

/// How often a reader follows a moving pointer before it refuses (#399).
const MAX_POINTER_REFRESHES: usize = 4;

pub const DEFAULT_RETRY_LIMITS: RetryLimits = RetryLimits {
    max_claims_per_workspace: 100_000,
    max_claims_per_principal: 10_000,
};

pub struct RetryClaimStoreOptions {
    pub store_dir: String,
    pub execution: Rc<dyn ExecutionStore>,
    pub faults: Rc<dyn RetryFaults>,
    /// Default [`DEFAULT_RETRY_LIMITS`].
    pub limits: Option<RetryLimits>,
    /// Default 100 ms.
    pub lock_timeout_ms: Option<i64>,
}

/// What a closed journal says about the work it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryClosedWork {
    Empty,
    Parked,
    UnsupportedGeneration,
}

/// What a compacted claim left, sealed: a [`RetryTombstone`] and its digest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Tomb {
    /// HMAC (lookup salt) of the claim's canonical command: tells a replay from a conflict.
    digest: String,
    #[serde(flatten)]
    tombstone: RetryTombstone,
}

/// What [`FileRetryClaimStore`] looks a key up with when a command is replayed under it.
struct Replay<'a> {
    salt: &'a str,
    canonical: &'a str,
}

/// `/^retry_[a-f0-9-]{36}$/`
fn is_operation_id(id: &str) -> bool {
    id.strip_prefix("retry_").is_some_and(|rest| {
        rest.len() == 36
            && rest
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'f' | b'0'..=b'9' | b'-'))
    })
}

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Retry admission journal is unavailable")
}

fn tomb_id(operation_id: &str) -> String {
    format!("admission-retry-tomb-{operation_id}")
}

fn key_id(lookup: &str) -> String {
    format!("admission-retry-key-{lookup}")
}

fn snapshot_id(r#ref: &str) -> String {
    format!("admission-retry-{}", r#ref)
}

/// `{ operationId }`: what an entry and a key's mapping hold.
fn operation_of(value: Option<&Json>) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Operation {
        operation_id: String,
    }
    let value = POINTER_SCHEMA.omit(&["ref"]).safe_parse_optional(value)?;
    let operation: Operation = js::from_value(value).map_err(OrreryError::foreign)?;
    Ok(operation.operation_id)
}

/// The operation whose compacted claim `value` points at, if that is what it is.
fn tomb_pointer(value: &Json) -> Option<String> {
    let pointer = TOMB_POINTER_SCHEMA.read::<TombPointer>(value).ok()?;
    Some(pointer.operation_id)
}

fn read_catalog(raw: Option<Json>) -> Result<Catalog> {
    match raw {
        Some(raw) => Ok(CATALOG_SCHEMA.read(&raw)?),
        None => Ok(Catalog::new(0, Default::default(), Default::default())),
    }
}

/// The caller's `validateFresh`. A claim runs as its own task, so that it ends whole when its caller has
/// gone, and what the caller lends cannot go with it: the claim asks, and the caller validates.
struct Validation {
    ask: oneshot::Sender<()>,
    answer: oneshot::Receiver<Result<()>>,
}

impl Validation {
    async fn run(self) -> Result<()> {
        let _ = self.ask.send(());
        // The caller has gone, and nobody can say that the command is still valid.
        self.answer.await.unwrap_or_else(|_| Err(unavailable()))
    }
}

/// What a new claim is made of.
struct Claiming {
    scope: RetryScope,
    key: Option<String>,
    command: Json,
    canonical: String,
}

impl Claiming {
    /// What `key` is looked up by.
    fn lookup(&self, salt: &str) -> Option<String> {
        self.key.as_ref().map(|key| lookup_of(salt, &self.scope, key))
    }
}

fn lookup_of(salt: &str, scope: &RetryScope, key: &str) -> String {
    hmac(
        salt,
        &json!([scope.workspace_id, scope.principal_id, scope.kind.as_str(), key]),
    )
}

#[derive(Clone)]
pub struct FileRetryClaimStore {
    journal: Rc<Journal>,
}

struct Journal {
    /// `<storeDir>/admission-retries`
    dir: String,
    store_dir: String,
    execution: Rc<dyn ExecutionStore>,
    faults: Rc<dyn RetryFaults>,
    limits: RetryLimits,
    lock: FileLockOptions,
}

impl FileRetryClaimStore {
    pub fn new(options: RetryClaimStoreOptions) -> Result<Self> {
        let limits = options.limits.unwrap_or(DEFAULT_RETRY_LIMITS);
        let positive = 1..=MAX_SAFE_INTEGER;
        if !positive.contains(&limits.max_claims_per_workspace) || !positive.contains(&limits.max_claims_per_principal)
        {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                "Retry quotas must be positive integers",
            ));
        }
        Ok(FileRetryClaimStore {
            journal: Rc::new(Journal {
                dir: node_path::join(&[&options.store_dir, "admission-retries"]),
                store_dir: options.store_dir,
                execution: options.execution,
                faults: options.faults,
                limits,
                lock: FileLockOptions {
                    timeout_ms: Some(options.lock_timeout_ms.unwrap_or(100)),
                    ..FileLockOptions::default()
                },
            }),
        })
    }

    /// Closed bootstrap observation. Never calls `catalog()`/`batch()`: those can repair a pending
    /// publication or advance a cursor. Retained history is conservatively parked.
    pub async fn closed_work_state(&self) -> RetryClosedWork {
        self.journal
            .closed_work()
            .await
            .unwrap_or(RetryClosedWork::UnsupportedGeneration)
    }
}

impl Journal {
    async fn mutex<T>(&self, name: &str, action: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        fs::mkdir_all_mode(&self.dir, 0o700).await?;
        let path = node_path::join(&[&self.dir, &format!("{name}.lock")]);
        with_file_lock(path, &self.lock, async |_: &HeldLock| action().await).await
    }

    async fn lock<T>(&self, operation_id: &str, action: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        if !is_operation_id(operation_id) {
            return Err(unavailable());
        }
        self.mutex(operation_id, action).await
    }

    /// A public file of the journal, or `None` when there is none.
    async fn json(&self, name: &str) -> Result<Option<Json>> {
        let read = fs::read_text(node_path::join(&[&self.dir, name])).await;
        let Some(text) = read.unless("ENOENT").map_err(|_| unavailable())? else {
            return Ok(None);
        };
        js::parse(&text).map(Some).map_err(|_| unavailable())
    }

    /// What `operation_id`'s pointer file holds.
    async fn pointer(&self, operation_id: &str) -> Result<Option<Json>> {
        self.json(&format!("{operation_id}.json")).await
    }

    async fn publish(&self, name: &str, value: &impl Serialize) -> Result<()> {
        let tmp = node_path::join(&[&self.dir, &format!("{}.tmp", crypto::random_uuid())]);
        let published = async {
            create_durable(&tmp, js::stringify(value)).await?;
            replace_file(&tmp, node_path::join(&[&self.dir, name])).await?;
            sync_directory(&self.dir).await?;
            sync_directory(&self.store_dir).await
        }
        .await;
        if published.is_err() {
            let _ = fs::unlink(&tmp).await;
        }
        Ok(published?)
    }

    async fn publish_pointer(&self, operation_id: &str, value: &impl Serialize) -> Result<()> {
        self.publish(&format!("{operation_id}.json"), value).await
    }

    async fn catalog(&self) -> Result<Catalog> {
        let mut catalog = read_catalog(self.json(CATALOG).await?)?;
        // Complete one write-ahead publication before accepting any other allocation.
        if let Some(Pending {
            operation_id,
            r#ref,
            ordinal,
            lookup,
        }) = catalog.pending.clone()
        {
            let pointer = Pointer { operation_id, r#ref };
            let operation = json!({ "operationId": pointer.operation_id });
            // Reclaiming never removes the pending snapshot (it checks under this same mutex), so a
            // missing one here is damage, not a race.
            self.read_material(&pointer).await?.ok_or_else(unavailable)?;
            self.publish_pointer(&pointer.operation_id, &pointer).await?;
            self.publish(&format!("entry-{ordinal}.json"), &operation).await?;
            if let Some(lookup) = lookup {
                let id = key_id(&lookup);
                match self.execution.get_generation(&id).await? {
                    None => self.execution.put_generation(&id, operation).await?,
                    Some(existing) if operation_of(Some(&existing))? != pointer.operation_id => {
                        return Err(unavailable());
                    }
                    Some(_) => {}
                }
            }
            catalog.pending = None;
            self.publish(CATALOG, &catalog).await?;
        }
        if let Some(target) = catalog.compacting.clone() {
            self.finish_compaction(&mut catalog, &target).await?;
        }
        Ok(catalog)
    }

    /// Finish the compaction `catalog.compacting` names (#399 part 3): `target`. Caller holds the
    /// catalog mutex. Every step is repeatable: the tombstone is write-once and compared when it
    /// exists, the pointer swap is a replacement, and the quota move happens only in the publication
    /// that also clears the write-ahead entry. A claim whose pointer moved off the named snapshot is
    /// left as it is, and only the entry is cleared.
    async fn finish_compaction(&self, catalog: &mut Catalog, target: &Pointer) -> Result<()> {
        let salt = self.salt(false).await?;
        let tomb = self
            .lock(&target.operation_id, async || self.bury(target, &salt).await)
            .await?;
        if let Some(tomb) = &tomb {
            let scope = &tomb.tombstone.scope;
            let workspace = workspace_digest(&salt, scope);
            let principal = principal_digest(&salt, scope);
            let mut tombstones = catalog.tombstones.take().unwrap_or_else(|| CatalogTombstones {
                total: 0,
                workspaces: Default::default(),
                principals: Default::default(),
            });
            for (live, dead, id) in [
                (&mut catalog.workspaces, &mut tombstones.workspaces, workspace),
                (&mut catalog.principals, &mut tombstones.principals, principal),
            ] {
                match live.get(&id).copied().unwrap_or(0) {
                    ..=0 => return Err(unavailable()),
                    1 => drop(live.shift_remove(&id)),
                    count => drop(live.insert(id.clone(), count - 1)),
                }
                *dead.entry(id).or_insert(0) += 1;
            }
            tombstones.total += 1;
            catalog.tombstones = Some(tombstones);
        }
        catalog.compacting = None;
        self.publish(CATALOG, catalog).await?;
        // The compacted snapshot is now superseded. Remove it where a replaced pointer is proven
        // durable; anything left (a crash here, earlier phases) is for a later reclaim.
        if tomb.is_some()
            && cfg!(not(windows))
            && let Some(snapshots) = self.execution.retry_snapshots()
        {
            let _ = snapshots.remove_retry_snapshot(&target.r#ref).await;
        }
        Ok(())
    }

    /// Put a tombstone in place of the claim that `target` points at, and point at it. `None` when that
    /// claim has moved on or is not one to compact. Caller holds the claim's mutex too.
    async fn bury(&self, target: &Pointer, salt: &str) -> Result<Option<Tomb>> {
        let value = self.pointer(&target.operation_id).await?.ok_or_else(unavailable)?;
        if let Some(operation_id) = tomb_pointer(&value) {
            if operation_id != target.operation_id {
                return Err(unavailable());
            }
            return self.read_tomb(&target.operation_id).await.map(Some);
        }
        let pointer: Pointer = POINTER_SCHEMA.read(&value).map_err(|_| unavailable())?;
        if pointer.operation_id != target.operation_id {
            return Err(unavailable());
        }
        if pointer.r#ref != target.r#ref {
            return Ok(None);
        }
        let record = self.read_material(&pointer).await?.ok_or_else(unavailable)?;
        let Some(tomb) = tomb_of(&record, salt)? else {
            return Ok(None);
        };
        let id = tomb_id(&record.operation_id);
        match self.execution.get_generation(&id).await? {
            // In the schema's order.
            None => {
                let sealed = TOMB_SCHEMA.parse(&js::to_value(&tomb))?;
                self.execution.put_generation(&id, sealed).await?;
            }
            Some(existing) if TOMB_SCHEMA.read::<Tomb>(&existing).ok().as_ref() != Some(&tomb) => {
                return Err(unavailable());
            }
            Some(_) => {}
        }
        let operation_id = record.operation_id;
        self.publish_pointer(&target.operation_id, &TombPointer { operation_id })
            .await?;
        Ok(Some(tomb))
    }

    async fn read_tomb(&self, operation_id: &str) -> Result<Tomb> {
        let value = self.execution.get_generation(&tomb_id(operation_id)).await;
        let value = value.ok().flatten().ok_or_else(unavailable)?;
        let tomb: Tomb = TOMB_SCHEMA.read(&value).map_err(|_| unavailable())?;
        if tomb.tombstone.operation_id != operation_id {
            return Err(unavailable());
        }
        Ok(tomb)
    }

    async fn salt(&self, allow_create: bool) -> Result<String> {
        // Lookup salt is sealed by the existing execution key. No additional key file/lifecycle.
        let mut value = self.execution.get_generation(SALT).await?;
        if value.is_none() {
            if !allow_create {
                return Err(unavailable());
            }
            let salt = json!({ "salt": crypto::random_uuid() });
            self.execution.put_generation(SALT, salt).await?;
            value = self.execution.get_generation(SALT).await?;
        }
        #[derive(Deserialize)]
        struct Salt {
            salt: String,
        }
        // `z.strictObject({ salt: z.string().uuid() })`, which is what a pointer's `ref` is.
        let uuid = POINTER_SCHEMA.field("ref").cloned().ok_or_else(unavailable)?;
        let schema: Schema = POINTER_SCHEMA.omit(&["operationId", "ref"]).extend("salt", uuid);
        let sealed: Salt = js::from_value(schema.safe_parse_optional(value.as_ref())?).map_err(OrreryError::foreign)?;
        Ok(sealed.salt)
    }

    /// Under the catalog mutex.
    async fn claim(&self, claiming: &Claiming, validate_fresh: Option<Validation>) -> Result<RetryClaim> {
        let Claiming {
            scope,
            command,
            canonical,
            ..
        } = claiming;
        let mut catalog = self.catalog().await?;
        let salt = self.salt(catalog.total == 0).await?;
        let lookup = claiming.lookup(&salt);
        if let Some(lookup) = &lookup {
            let replay = Replay { salt: &salt, canonical };
            if let Some(record) = self.lookup(scope, lookup, Some(replay)).await? {
                return Ok(RetryClaim { record, fresh: false });
            }
        }
        let workspace = workspace_digest(&salt, scope);
        let principal = principal_digest(&salt, scope);
        let used = |counts: &indexmap::IndexMap<String, i64>, id: &str| counts.get(id).copied().unwrap_or(0);
        if used(&catalog.workspaces, &workspace) >= self.limits.max_claims_per_workspace
            || used(&catalog.principals, &principal) >= self.limits.max_claims_per_principal
        {
            return Err(self.faults.limit());
        }
        // Existing records returned above never revalidate moving state. A fresh
        // refusal leaves no sealed claim, lookup entry, quota charge or publication.
        // The trusted validator must not acquire a fence or mutate this journal.
        if let Some(validate_fresh) = validate_fresh {
            validate_fresh.run().await?;
        }
        let record = RetryRecord {
            operation_id: format!("retry_{}", crypto::random_uuid()),
            scope: scope.clone(),
            command: command.clone(),
            canonical: canonical.clone(),
            binding: None,
            result: None,
            phase: RetryPhase::Claimed,
        };
        let r#ref = self.seal(&record).await?;
        catalog.total += 1;
        *catalog.workspaces.entry(workspace).or_insert(0) += 1;
        *catalog.principals.entry(principal).or_insert(0) += 1;
        catalog.pending = Some(Pending {
            operation_id: record.operation_id.clone(),
            r#ref,
            ordinal: catalog.total,
            lookup,
        });
        self.publish(CATALOG, &catalog).await?;
        self.catalog().await?;
        Ok(RetryClaim { record, fresh: true })
    }

    /// Only immutable, already-published lookup material is safe without the catalog mutex. Never
    /// recover pending catalog work or create a salt/key/claim here. The engine still reauthorizes,
    /// compares intent, and reloads under the original operation mutex before validating an accepted
    /// receipt or returning it.
    async fn accepted_without_the_catalog(&self, claiming: &Claiming) -> Result<Option<RetryRecord>> {
        let salt = self.salt(false).await?;
        let Some(lookup) = claiming.lookup(&salt) else {
            return Ok(None);
        };
        let replay = Replay {
            salt: &salt,
            canonical: &claiming.canonical,
        };
        let record = self.lookup(&claiming.scope, &lookup, Some(replay)).await?;
        Ok(record.filter(|record| record.phase == RetryPhase::Accepted))
    }

    /// The record a key's lookup names. A compacted claim (#399 part 3) fails with
    /// [`CompactedRetryClaim`] (with whether `replay` matches), and is never `None`, so a used key can
    /// never be claimed again. The engine authorizes the caller for the tombstone before it answers
    /// expired or conflict.
    async fn lookup(
        &self,
        scope: &RetryScope,
        lookup: &str,
        replay: Option<Replay<'_>>,
    ) -> Result<Option<RetryRecord>> {
        let Some(pointer) = self.execution.get_generation(&key_id(lookup)).await? else {
            return Ok(None);
        };
        let operation_id = operation_of(Some(&pointer))?;
        if let Some(record) = self.read(&operation_id).await? {
            if record.scope != *scope {
                return Err(unavailable());
            }
            return Ok(Some(record));
        }
        let pointer = self.pointer(&operation_id).await?;
        if pointer.as_ref().and_then(tomb_pointer).is_none() {
            return Err(unavailable());
        }
        let tomb = self.read_tomb(&operation_id).await?;
        if tomb.tombstone.scope != *scope {
            return Err(unavailable());
        }
        // Never an answer by itself: the engine authorizes the caller for the tombstone first.
        Err(OrreryError::foreign(CompactedRetryClaim {
            operation_id,
            matches: replay.map(|replay| command_digest(replay.salt, scope.kind, replay.canonical) == tomb.digest),
        }))
    }

    async fn seal(&self, record: &RetryRecord) -> Result<String> {
        let r#ref = crypto::random_uuid();
        let sealed = RECORD_SCHEMA.parse(&js::to_value(record))?;
        self.execution.put_generation(&snapshot_id(&r#ref), sealed).await?;
        Ok(r#ref)
    }

    /// The record `pointer` names. `None` when its snapshot is no longer there, reclaimed after the
    /// pointer was read (#399): the caller may read a newer pointer.
    async fn read_material(&self, pointer: &Pointer) -> Result<Option<RetryRecord>> {
        let value = self.execution.get_generation(&snapshot_id(&pointer.r#ref)).await;
        let Some(value) = value.map_err(|_| unavailable())? else {
            return Ok(None);
        };
        let record: RetryRecord = RECORD_SCHEMA.read(&value).map_err(|_| unavailable())?;
        if record.operation_id != pointer.operation_id
            || (record.phase == RetryPhase::Accepted && record.result.is_none())
            || (record.phase != RetryPhase::Claimed && record.binding.is_none())
        {
            return Err(unavailable());
        }
        Ok(Some(record))
    }

    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        if !is_operation_id(operation_id) {
            return Err(unavailable());
        }
        // A reader without the operation mutex can lose the snapshot its pointer named to a reclaim,
        // which removes a snapshot only after a newer pointer is durable (#399). Read the pointer
        // again and follow it while it keeps moving; each move is a completed write, and a claim has
        // only a few. A pointer that stays on a missing snapshot is unavailable, never absent, so a
        // refresh never turns into new work.
        let mut previous: Option<String> = None;
        for _ in 0..=MAX_POINTER_REFRESHES {
            let Some(value) = self.pointer(operation_id).await? else {
                return if previous.is_some() {
                    Err(unavailable())
                } else {
                    Ok(None)
                };
            };
            // A compacted claim (#399 part 3) has no record: `tombstone` says what it left.
            if let Some(swapped) = tomb_pointer(&value) {
                return if swapped == operation_id {
                    Ok(None)
                } else {
                    Err(unavailable())
                };
            }
            let pointer: Pointer = POINTER_SCHEMA.read(&value).map_err(|_| unavailable())?;
            if pointer.operation_id != operation_id || previous.as_ref() == Some(&pointer.r#ref) {
                return Err(unavailable());
            }
            if let Some(record) = self.read_material(&pointer).await? {
                return Ok(Some(record));
            }
            previous = Some(pointer.r#ref);
        }
        Err(unavailable())
    }

    async fn batch(&self) -> Result<Vec<String>> {
        let catalog = self.catalog().await?;
        let cursor = match self.json(CURSOR).await? {
            // `z.number().int().nonnegative()`, which is what the catalog's total is.
            Some(stored) => {
                let whole = CATALOG_SCHEMA.field("total").ok_or_else(unavailable)?;
                whole.read(&stored)?
            }
            None => 0,
        };
        let begin = if cursor >= catalog.total { 0 } else { cursor };
        let end = catalog.total.min(begin + 100);
        let mut ids = Vec::new();
        for ordinal in begin + 1..=end {
            let id = operation_of(self.json(&format!("entry-{ordinal}.json")).await?.as_ref())?;
            // A compacted claim (#399 part 3) has nothing left to recover; its reader would refuse.
            if self.pointer(&id).await?.as_ref().and_then(tomb_pointer).is_none() {
                ids.push(id);
            }
        }
        // Recovery revisits an empty catalog or one complete page every tick. A
        // redundant fsync here can hold the shared catalog mutex past a foreground
        // claim's acquisition deadline. Changed pages still publish durably.
        if end != cursor {
            self.publish(CURSOR, &end).await?;
        }
        Ok(ids)
    }

    async fn closed_work(&self) -> Result<RetryClosedWork> {
        let raw = self.json(CATALOG).await?;
        let Some(names) = fs::readdir(&self.dir).await.unless("ENOENT")? else {
            return Ok(match raw {
                None => RetryClosedWork::Empty,
                Some(_) => RetryClosedWork::UnsupportedGeneration,
            });
        };
        let catalog = read_catalog(raw)?;
        if catalog.pending.is_some() || catalog.total > 0 {
            return Ok(RetryClosedWork::Parked);
        }
        let mut counts = catalog.workspaces.values().chain(catalog.principals.values());
        if counts.any(|count| *count != 0) {
            return Ok(RetryClosedWork::UnsupportedGeneration);
        }
        let cursor = self.json(CURSOR).await?;
        let settled = cursor.is_none_or(|cursor| cursor.as_f64() == Some(0.0));
        if settled && names.iter().all(|name| name == CATALOG || name == CURSOR) {
            Ok(RetryClosedWork::Empty)
        } else {
            Ok(RetryClosedWork::UnsupportedGeneration)
        }
    }
}

#[async_trait(?Send)]
impl RetryClaimStore for FileRetryClaimStore {
    async fn claim(
        &self,
        scope: &RetryScope,
        key: Option<&str>,
        command: Json,
        canonical: &str,
        validate_fresh: Option<FreshValidation<'_>>,
    ) -> Result<RetryClaim> {
        let journal = self.journal.clone();
        let claiming = Claiming {
            scope: scope.clone(),
            key: key.map(str::to_owned),
            command,
            canonical: canonical.to_owned(),
        };
        let (ask, asked) = oneshot::channel();
        let (reply, answer) = oneshot::channel();
        let validation = validate_fresh.is_some().then_some(Validation { ask, answer });
        let claimed = finish(async move {
            let mut entered = false;
            let claimed = journal
                .mutex("catalog", async || {
                    entered = true;
                    journal.claim(&claiming, validation).await
                })
                .await;
            match claimed {
                Err(error) if !entered && error.is(ErrorCode::StoreLockTimeout) => {
                    // A missing, corrupt or mismatched lookup must retain the original refusal.
                    match journal.accepted_without_the_catalog(&claiming).await {
                        Ok(Some(record)) => Ok(RetryClaim { record, fresh: false }),
                        _ => Err(error),
                    }
                }
                claimed => claimed,
            }
        });
        let Some(validate_fresh) = validate_fresh else {
            return claimed.await;
        };
        let validated = async {
            if asked.await.is_ok() {
                let _ = reply.send(validate_fresh().await);
            }
        };
        tokio::join!(claimed, validated).0
    }

    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        self.journal.read(operation_id).await
    }

    /// The action ends with its caller, and so does the lock. A caller whose writes belong together runs
    /// all of this under [`finish`].
    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()> {
        self.journal.lock(operation_id, async || action().await).await
    }

    /// Caller holds the operation mutex. Immutable payload precedes the durable pointer swap.
    async fn write(&self, record: &RetryRecord) -> Result<()> {
        let journal = &self.journal;
        let previous = journal.read(&record.operation_id).await?.ok_or_else(unavailable)?;
        if previous.canonical != record.canonical
            || previous.scope != record.scope
            || previous.command != record.command
        {
            return Err(unavailable());
        }
        if previous.binding.is_some() && previous.binding != record.binding {
            return Err(journal.faults.conflict());
        }
        if previous == *record {
            return Ok(());
        }
        let r#ref = journal.seal(record).await?;
        let pointer = Pointer {
            operation_id: record.operation_id.clone(),
            r#ref,
        };
        journal.publish_pointer(&record.operation_id, &pointer).await
    }

    async fn batch(&self) -> Result<Vec<String>> {
        let journal = self.journal.clone();
        finish(async move { journal.mutex("catalog", async || journal.batch().await).await }).await
    }

    fn finder(&self) -> Option<&dyn RetryClaimFinder> {
        Some(self)
    }

    fn tombstones(&self) -> Option<&dyn RetryTombstones> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RetryClaimFinder for FileRetryClaimStore {
    async fn find(&self, scope: &RetryScope, key: &str) -> Result<Option<RetryRecord>> {
        // No salt yet means no key was ever claimed; never create one here.
        let Ok(salt) = self.journal.salt(false).await else {
            return Ok(None);
        };
        self.journal.lookup(scope, &lookup_of(&salt, scope, key), None).await
    }
}

#[async_trait(?Send)]
impl RetryTombstones for FileRetryClaimStore {
    /// Says nothing about scope: the caller checks it.
    async fn tombstone(&self, operation_id: &str) -> Result<Option<RetryTombstone>> {
        if !is_operation_id(operation_id) {
            return Err(unavailable());
        }
        let pointer = self.journal.pointer(operation_id).await?;
        let Some(swapped) = pointer.as_ref().and_then(tomb_pointer) else {
            return Ok(None);
        };
        if swapped != operation_id {
            return Err(unavailable());
        }
        Ok(Some(self.journal.read_tomb(operation_id).await?.tombstone))
    }
}

fn hmac(salt: &str, value: &Json) -> String {
    let mac = Hmac::<Sha256>::new_from_slice(salt.as_bytes()).map(|mut mac| {
        mac.update(js::stringify(value).as_bytes());
        hex::encode(mac.finalize().into_bytes())
    });
    // HMAC takes a key of any length.
    mac.unwrap_or_default()
}

fn workspace_digest(salt: &str, scope: &RetryScope) -> String {
    hmac(salt, &json!([scope.workspace_id]))
}

fn principal_digest(salt: &str, scope: &RetryScope) -> String {
    hmac(salt, &json!([scope.workspace_id, scope.principal_id]))
}

fn command_digest(salt: &str, kind: RetryOperationKind, canonical: &str) -> String {
    hmac(salt, &json!(["command", kind.as_str(), canonical]))
}

/// The fields of `value` that `keys` names and that are strings.
fn strings(value: Option<&Json>, keys: &[&str]) -> JsonObject {
    let fields = value.and_then(Json::as_object);
    let kept = keys.iter().filter_map(|key| {
        let field = fields?.get(*key)?;
        field.is_string().then(|| ((*key).to_owned(), field.clone()))
    });
    kept.collect()
}

/// A finished admission whose receipt names its run: the only claims compaction touches.
fn compactable(record: &RetryRecord) -> bool {
    let field = |name: &str| record.result.as_ref()?.get(name)?.as_str();
    matches!(
        record.scope.kind,
        RetryOperationKind::RunAdmit | RetryOperationKind::RequestSubmit
    ) && record.phase == RetryPhase::Accepted
        && field("state") == Some("accepted")
        && field("runId").is_some_and(|run_id| !run_id.is_empty())
}

fn tomb_of(record: &RetryRecord, salt: &str) -> Result<Option<Tomb>> {
    if !compactable(record) {
        return Ok(None);
    }
    let binding = record.binding.iter().flatten().filter(|(_, field)| field.is_string());
    let binding: JsonObject = binding.map(|(key, field)| (key.clone(), field.clone())).collect();
    let tomb = json!({
        "operationId": record.operation_id,
        "workspaceId": record.scope.workspace_id,
        "principalId": record.scope.principal_id,
        "kind": record.scope.kind.as_str(),
        "digest": command_digest(salt, record.scope.kind, &record.canonical),
        "receipt": strings(record.result.as_ref(), &["admissionId", "runId", "requestId"]),
        "grants": strings(Some(&record.command), &["workflowId", "requestId", "workItemId"]),
        "binding": binding,
    });
    Ok(Some(TOMB_SCHEMA.read(&tomb)?))
}
