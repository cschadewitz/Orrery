//! Private authoritative execution inputs, sensitivity overlays and payloads, separate from the
//! public event log.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use aho_corasick::{AhoCorasick, MatchKind};
use async_trait::async_trait;
use futures_util::future::try_join_all;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{
    AsyncLocal, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, Work, finish, node_path,
};
use orrery_js::{json as js, number, string, uri};
use orrery_model::OrreryEventInput;
use orrery_sys::fs::{self, OpenFlags};
use orrery_sys::protected_file::{
    observe_private_reads, observing_private_reads, private_json_names, read_private_json, read_private_json_batch,
    validate_private_json, write_private_json,
};
use orrery_sys::{SysResultExt as _, crypto};
use serde::Serialize;
use sha2::{Digest as _, Sha256};

use crate::generated::execution_store::{Overlay, Payload};
use crate::generated::{ExecutionInputs, ExecutionInputsTurnLimit, ExecutionSensitivity};
use crate::schemas::parse;
use crate::store_contracts::MAX_SAFE_INTEGER;

#[async_trait(?Send)]
pub trait ExecutionStore {
    /// `observe?`
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        None
    }
    /// `removeRetrySnapshot?`
    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        None
    }

    /// The snapshot, or `None` when there is none.
    async fn get_generation(&self, id: &str) -> Result<Option<Json>>;
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()>;
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>>;
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()>;
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()>;
    /// The authoritative payload of one event: a JSON object.
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json>;
    /// Authenticate one replay batch with fresh inputs/sensitivity per run, never caller-supplied
    /// state. A store without a batch of its own reads the payloads one by one.
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>>;
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()>;

    /// `checkPayload?`: refuse what `get_payload` would refuse of the payload, the run's inputs and every
    /// overlay the payload was sealed with, and give nothing back. An overlay that came later is not looked
    /// for: no payload names it yet, and to find it takes a list of every record in the store (#408). So
    /// this is for readers of the public log only. Who needs the run's secrets asks `get_inputs`.
    async fn check_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<()> {
        self.get_payload(run_id, r#ref, r#type).await.map(drop)
    }
    /// `hasInputs?`: whether the run has readable inputs, without looking for overlays, for the same readers.
    async fn has_inputs(&self, run_id: &str) -> Result<bool> {
        Ok(self.get_inputs(run_id).await?.is_some())
    }
}

#[async_trait(?Send)]
pub trait ExecutionObserver {
    /// Observe the authenticated reads `work` makes, so the same inputs can later be verified
    /// without rehydrating plaintext. Use [`observe`] to get a value out of the work.
    async fn observe(&self, work: Work<'_>, limits: ExecutionObserveLimits) -> Result<ExecutionObservation>;
}

#[async_trait(?Send)]
pub trait RetrySnapshots {
    /// Remove one admission retry record snapshot, `admission-retry-<ref>` (#399). The only removal
    /// this store offers: key mappings, the lookup salt and every other generation stay write-once.
    /// The caller proves under the journal's locks that no pointer names it. True when it was
    /// removed, false when it was already gone.
    async fn remove_retry_snapshot(&self, r#ref: &str) -> Result<bool>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionObserveLimits {
    pub max_records: i64,
}

/// What [`ExecutionObserver::observe`] saw.
#[derive(Clone)]
pub struct ExecutionObservation {
    verify: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>,
    /// `assertUnchanged?`
    assert: Option<Rc<dyn Fn() -> Result<()>>>,
}

impl ExecutionObservation {
    pub fn new(
        verify: impl Fn() -> LocalBoxFuture<'static, Result<()>> + 'static,
        assert: Option<Rc<dyn Fn() -> Result<()>>>,
    ) -> Self {
        ExecutionObservation {
            verify: Rc::new(verify),
            assert,
        }
    }

    pub async fn verify_unchanged(&self) -> Result<()> {
        (self.verify)().await
    }

    /// `assertUnchanged`, for a store that can answer without waiting.
    pub fn assert_unchanged(&self) -> Option<Result<()>> {
        self.assert.as_ref().map(|assert| assert())
    }
}

/// `store.observe(work, limits)`: what `work` returned, and the observation of its reads.
pub async fn observe<T>(
    store: &dyn ExecutionObserver,
    work: impl AsyncFnOnce() -> Result<T>,
    limits: ExecutionObserveLimits,
) -> Result<(T, ExecutionObservation)> {
    let mut seen = None;
    let value = orrery_base::carry(work, async |work| {
        seen = Some(store.observe(work, limits).await?);
        Ok(())
    })
    .await?;
    let seen = seen.ok_or_else(|| OrreryError::plain("the work was reported as done but was never observed"))?;
    Ok((value, seen))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionPayloadReference {
    pub run_id: String,
    pub r#ref: String,
    pub r#type: String,
}

/// `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/`: a retry record snapshot's ref is
/// a lowercase UUID, never a path or another generation's id.
fn is_retry_snapshot_ref(text: &str) -> bool {
    let groups: Vec<_> = text.split('-').collect();
    let hex = |group: &&str| group.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12]) && groups.iter().all(hex)
}

pub use orrery_sys::protected_file::protected_record_invalid as unavailable;

fn observation_limit() -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        "protected execution observation exceeds record limit",
    )
}

fn merge_sensitivity(mut inputs: ExecutionInputs, entries: Vec<Overlay>) -> ExecutionInputs {
    if entries.is_empty() {
        return inputs;
    }
    let mut names = IndexSet::<String>::from_iter(inputs.sensitive_names);
    let mut refs = Vec::with_capacity(entries.len());
    for entry in entries {
        names.extend(entry.sensitive_names);
        inputs.secrets.extend(entry.secrets);
        refs.push(entry.r#ref);
    }
    refs.sort_by(|a, b| string::compare(a, b));
    inputs.sensitive_names = names.into_iter().collect();
    inputs.sensitivity_refs = Some(refs);
    inputs
}

/// What an observed read saw, and how to read it again.
struct ObservedRead {
    digest: [u8; 32],
    read: Rc<dyn Fn() -> Json>,
}

/// One `observe` in progress.
struct MemoryObservation {
    reads: RefCell<IndexMap<String, ObservedRead>>,
    count: Cell<i64>,
    max_records: i64,
    active: Cell<bool>,
    failure: RefCell<Option<OrreryError>>,
}

impl MemoryObservation {
    /// The observation is void from here on, whatever its work makes of this error.
    fn fail(&self, error: OrreryError) -> OrreryError {
        self.failure.replace(Some(error.clone()));
        error
    }
}

fn digest(value: &Json) -> [u8; 32] {
    Sha256::digest(js::stringify(value)).into()
}

struct MemoryPayload {
    input: OrreryEventInput,
    sensitivity_refs: Vec<String>,
}

#[derive(Default)]
struct MemoryExecutions {
    generations: RefCell<IndexMap<String, Json>>,
    inputs: RefCell<IndexMap<String, ExecutionInputs>>,
    sensitivity: RefCell<IndexMap<String, Overlay>>,
    payloads: RefCell<IndexMap<String, MemoryPayload>>,
}

impl MemoryExecutions {
    fn overlays(&self, run_id: &str) -> Vec<Overlay> {
        let all = self.sensitivity.borrow();
        all.values().filter(|own| own.run_id == run_id).cloned().collect()
    }

    /// What `getInputs` observes of the public side: `undefined` is no element.
    fn inputs_seen(&self, run_id: &str) -> Json {
        self.inputs.borrow().get(run_id).into_iter().map(js::to_value).collect()
    }

    fn payload_seen(&self, r#ref: &str) -> Json {
        let payloads = self.payloads.borrow();
        let seen = |own: &MemoryPayload| [js::to_value(&own.input), js::to_value(&own.sensitivity_refs)];
        payloads.get(r#ref).into_iter().flat_map(seen).collect()
    }
}

#[derive(Clone)]
pub struct InMemoryExecutionStore {
    kept: Rc<MemoryExecutions>,
    observation: Rc<AsyncLocal<MemoryObservation>>,
}

impl Default for InMemoryExecutionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryExecutionStore {
    pub fn new() -> Self {
        InMemoryExecutionStore {
            kept: Rc::default(),
            observation: Rc::new(AsyncLocal::new()),
        }
    }

    fn observe_read(&self, id: String, count: i64, read: impl Fn(&MemoryExecutions) -> Json + 'static) -> Result<()> {
        let Some(scope) = self.observation.get() else {
            return Ok(());
        };
        if let Some(failure) = scope.failure.borrow().clone() {
            return Err(failure);
        }
        if !scope.active.get() {
            return Err(unavailable());
        }
        let mut reads = scope.reads.borrow_mut();
        let previous = reads.get(&id).map(|previous| previous.digest);
        if previous.is_none() && count > scope.max_records - scope.count.get() {
            return Err(scope.fail(observation_limit()));
        }
        let kept = self.kept.clone();
        let read: Rc<dyn Fn() -> Json> = Rc::new(move || read(&kept));
        let digest = digest(&read());
        match previous {
            Some(previous) if previous != digest => return Err(scope.fail(unavailable())),
            Some(_) => {}
            None => {
                scope.count.set(scope.count.get() + count);
                reads.insert(id, ObservedRead { digest, read });
            }
        }
        Ok(())
    }

    fn assert_writable(&self) -> Result<()> {
        match self.observation.get() {
            Some(scope) => Err(scope.fail(unavailable())),
            None => Ok(()),
        }
    }

    fn inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        let base = self.kept.inputs.borrow().get(run_id).cloned();
        let overlays = self.kept.overlays(run_id);
        let run = run_id.to_owned();
        self.observe_read(format!("inputs:{run_id}"), 1, move |kept| kept.inputs_seen(&run))?;
        let run = run_id.to_owned();
        self.observe_read(
            format!("sensitivity:{run_id}"),
            1 + overlays.len() as i64,
            move |kept| js::to_value(&kept.overlays(&run)),
        )?;
        match base {
            Some(base) => Ok(Some(merge_sensitivity(base, overlays))),
            None if overlays.is_empty() => Ok(None),
            None => Err(unavailable()),
        }
    }

    fn payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        let own = r#ref.to_owned();
        self.observe_read(format!("payload:{}", r#ref), 1, move |kept| kept.payload_seen(&own))?;
        if self.observation.get().is_some() {
            self.inputs(run_id)?;
        }
        let payloads = self.kept.payloads.borrow();
        let found = payloads
            .get(r#ref)
            .filter(|own| own.input.run_id == run_id && own.input.event_type().as_str() == r#type)
            .filter(|_| self.kept.inputs.borrow().contains_key(run_id))
            .ok_or_else(unavailable)?;
        let sensitivity = self.kept.sensitivity.borrow();
        let belongs = |expected: &String| sensitivity.get(expected).is_some_and(|own| own.run_id == run_id);
        if !found.sensitivity_refs.iter().all(belongs) {
            return Err(unavailable());
        }
        Ok(js::to_value(&found.input.payload))
    }
}

#[async_trait(?Send)]
impl ExecutionStore for InMemoryExecutionStore {
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        Some(self)
    }

    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        Some(self)
    }

    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        let own = id.to_owned();
        self.observe_read(format!("generation:{id}"), 1, move |kept| {
            kept.generations.borrow().get(&own).into_iter().cloned().collect()
        })?;
        Ok(self.kept.generations.borrow().get(id).cloned())
    }

    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.assert_writable()?;
        put_once(&self.kept.generations, id, snapshot)
    }

    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.inputs(run_id)
    }

    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        self.assert_writable()?;
        put_once(&self.kept.inputs, &inputs.run_id.clone(), inputs)
    }

    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.assert_writable()?;
        if !self.kept.inputs.borrow().contains_key(run_id) {
            return Err(unavailable());
        }
        let r#ref = crypto::random_uuid();
        let overlay = Overlay {
            sensitive_names: sensitivity.sensitive_names,
            secrets: sensitivity.secrets,
            run_id: run_id.to_owned(),
            r#ref: r#ref.clone(),
        };
        self.kept.sensitivity.borrow_mut().insert(r#ref, overlay);
        Ok(())
    }

    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.payload(run_id, r#ref, r#type)
    }

    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        let read = |own: &ExecutionPayloadReference| self.payload(&own.run_id, &own.r#ref, &own.r#type);
        references.iter().map(read).collect()
    }

    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.assert_writable()?;
        if self.kept.payloads.borrow().contains_key(r#ref) {
            return Err(unavailable());
        }
        let inputs = self.inputs(&input.run_id)?.ok_or_else(unavailable)?;
        let payload = MemoryPayload {
            input,
            sensitivity_refs: inputs.sensitivity_refs.unwrap_or_default(),
        };
        put_once(&self.kept.payloads, r#ref, payload)
    }
}

fn put_once<T>(records: &RefCell<IndexMap<String, T>>, id: &str, record: T) -> Result<()> {
    let mut records = records.borrow_mut();
    if records.contains_key(id) {
        return Err(unavailable());
    }
    records.insert(id.to_owned(), record);
    Ok(())
}

#[async_trait(?Send)]
impl RetrySnapshots for InMemoryExecutionStore {
    async fn remove_retry_snapshot(&self, r#ref: &str) -> Result<bool> {
        self.assert_writable()?;
        if !is_retry_snapshot_ref(r#ref) {
            return Err(unavailable());
        }
        let mut generations = self.kept.generations.borrow_mut();
        Ok(generations
            .shift_remove(&format!("admission-retry-{}", r#ref))
            .is_some())
    }
}

#[async_trait(?Send)]
impl ExecutionObserver for InMemoryExecutionStore {
    async fn observe(&self, work: Work<'_>, limits: ExecutionObserveLimits) -> Result<ExecutionObservation> {
        if self.observation.get().is_some() {
            return Err(unavailable());
        }
        if !(0..=MAX_SAFE_INTEGER).contains(&limits.max_records) {
            return Err(observation_limit());
        }
        let scope = Rc::new(MemoryObservation {
            reads: RefCell::default(),
            count: Cell::new(0),
            max_records: limits.max_records,
            active: Cell::new(true),
            failure: RefCell::default(),
        });
        let result = self.observation.run(scope.clone(), async { work().await }).await;
        scope.active.set(false);
        result?;
        if let Some(failure) = scope.failure.borrow().clone() {
            return Err(failure);
        }
        let reads = Rc::new(scope.reads.take());
        let assert: Rc<dyn Fn() -> Result<()>> = Rc::new(move || {
            let same = |own: &ObservedRead| digest(&(own.read)()) == own.digest;
            if reads.values().all(same) {
                Ok(())
            } else {
                Err(unavailable())
            }
        });
        let verify = assert.clone();
        Ok(ExecutionObservation::new(
            move || {
                let result = verify();
                Box::pin(async move { result })
            },
            Some(assert),
        ))
    }
}

// -------------------------------------------------------------------- on files

/// The inputs in the order in which every writer hands them over. A reader gets the order of the
/// schema instead.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WrittenInputs<'a> {
    run_id: &'a str,
    workflow_id: &'a str,
    workflow_version: &'a str,
    vars: &'a IndexMap<String, Json>,
    sensitive_names: &'a [String],
    secrets: &'a [Json],
    #[serde(skip_serializing_if = "Option::is_none")]
    sensitivity_refs: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_limit: Option<&'a ExecutionInputsTurnLimit>,
}

fn overlay_prefix(run_id: &str) -> String {
    format!("{}.sensitivity.", uri::encode_component(run_id))
}

fn overlay_name(run_id: &str, r#ref: &str) -> String {
    format!("{}{}.json", overlay_prefix(run_id), uri::encode_component(r#ref))
}

/// One encrypted file for each record, under `private-execution/`.
#[derive(Clone)]
pub struct FileExecutionStore {
    dir: Rc<str>,
}

impl FileExecutionStore {
    pub fn new(store_dir: &str) -> Self {
        FileExecutionStore {
            dir: node_path::join(&[store_dir, "private-execution"]).into(),
        }
    }

    async fn write(&self, name: &str, record: &impl Serialize) -> Result<()> {
        match write_private_json(&self.dir, name, record).await? {
            true => Ok(()),
            false => Err(unavailable()),
        }
    }

    async fn overlay(&self, run_id: &str, name: &str) -> Result<Overlay> {
        let raw = read_private_json(&self.dir, name).await?.ok_or_else(unavailable)?;
        let own: Overlay = parse(raw).map_err(|_| unavailable())?;
        if own.run_id == run_id && name == overlay_name(run_id, &own.r#ref) {
            Ok(own)
        } else {
            Err(unavailable())
        }
    }

    async fn overlays(&self, run_id: &str) -> Result<Vec<Overlay>> {
        let names = private_json_names(&self.dir, &overlay_prefix(run_id)).await?;
        try_join_all(names.iter().map(|name| self.overlay(run_id, name))).await
    }

    /// The inputs as they were first put, without what overlays add.
    async fn first_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        let name = format!("{}.inputs.json", uri::encode_component(run_id));
        let Some(raw) = read_private_json(&self.dir, &name).await? else {
            return Ok(None);
        };
        let inputs: ExecutionInputs = parse(raw).map_err(|_| unavailable())?;
        if inputs.run_id != run_id {
            return Err(unavailable());
        }
        Ok(Some(inputs))
    }

    async fn inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        let inputs = self.first_inputs(run_id).await?;
        let overlays = self.overlays(run_id).await?;
        match inputs {
            Some(inputs) => Ok(Some(merge_sensitivity(inputs, overlays))),
            None if overlays.is_empty() => Ok(None),
            None => Err(unavailable()),
        }
    }

    async fn replay(&self, requested: &[ExecutionPayloadReference], records: Vec<Json>) -> Result<Vec<Json>> {
        let records = records.into_iter().zip(requested).map(|(raw, own)| {
            let record: Payload = parse(raw).map_err(|_| unavailable())?;
            if record.run_id == own.run_id && record.r#type == own.r#type {
                Ok(record)
            } else {
                Err(unavailable())
            }
        });
        let records = records.collect::<Result<Vec<_>>>()?;
        // Read after the payloads, so an overlay removed while replay is being loaded cannot be
        // vouched for by an earlier input snapshot. This state lives only for this call.
        let runs = IndexSet::<&str>::from_iter(records.iter().map(|record| record.run_id.as_str()));
        let read = async |run_id: &str| {
            let inputs = self.inputs(run_id).await?.ok_or_else(unavailable)?;
            Ok::<_, OrreryError>(inputs.sensitivity_refs.unwrap_or_default())
        };
        let refs = try_join_all(runs.iter().map(|run_id| read(run_id))).await?;
        let vouched = |record: &Payload| {
            let current = runs.get_index_of(record.run_id.as_str()).and_then(|at| refs.get(at));
            current.is_some_and(|current| {
                record
                    .sensitivity_refs
                    .iter()
                    .all(|expected| current.contains(expected))
            })
        };
        if !records.iter().all(vouched) {
            return Err(unavailable());
        }
        Ok(records
            .into_iter()
            .map(|record| Json::Object(record.payload.into_iter().collect()))
            .collect())
    }
}

#[async_trait(?Send)]
impl ExecutionStore for FileExecutionStore {
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        Some(self)
    }

    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        Some(self)
    }

    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        read_private_json(&self.dir, &generation_name(id)).await
    }

    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.write(&generation_name(id), &snapshot).await
    }

    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.inputs(run_id).await
    }

    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        // Every field by its name, so that a new one is not left out of the file.
        let ExecutionInputs {
            sensitive_names,
            secrets,
            run_id,
            workflow_id,
            workflow_version,
            vars,
            sensitivity_refs,
            turn_limit,
        } = &inputs;
        let name = format!("{}.inputs.json", uri::encode_component(run_id));
        let written = WrittenInputs {
            run_id,
            workflow_id,
            workflow_version,
            vars,
            sensitive_names,
            secrets,
            sensitivity_refs: sensitivity_refs.as_deref(),
            turn_limit: turn_limit.as_ref(),
        };
        self.write(&name, &written).await
    }

    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        let (store, run_id) = (self.clone(), run_id.to_owned());
        finish(async move {
            store.inputs(&run_id).await?.ok_or_else(unavailable)?;
            let r#ref = crypto::random_uuid();
            let name = overlay_name(&run_id, &r#ref);
            let overlay = Overlay {
                sensitive_names: sensitivity.sensitive_names,
                secrets: sensitivity.secrets,
                run_id,
                r#ref,
            };
            store.write(&name, &overlay).await
        })
        .await
    }

    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        let reference = ExecutionPayloadReference {
            run_id: run_id.to_owned(),
            r#ref: r#ref.to_owned(),
            r#type: r#type.to_owned(),
        };
        self.get_payloads(vec![reference]).await?.pop().ok_or_else(unavailable)
    }

    /// Only multi-record replay shares an entry key; empty and single-record reads keep their
    /// fresh-read path.
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        let names: Vec<_> = references.iter().map(|own| payload_name(&own.r#ref)).collect();
        let validate = async |records| self.replay(&references, records).await;
        if names.len() > 1 {
            return read_private_json_batch(&self.dir, &names, validate).await;
        }
        let read = async || try_join_all(names.iter().map(|name| read_private_json(&self.dir, name))).await;
        validate_private_json(read, validate).await
    }

    async fn check_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<()> {
        if observing_private_reads() {
            return self.get_payload(run_id, r#ref, r#type).await.map(drop);
        }
        let read = async || Ok(vec![read_private_json(&self.dir, &payload_name(r#ref)).await?]);
        let validate = async |records: Vec<Json>| {
            let raw = records.into_iter().next().ok_or_else(unavailable)?;
            let payload: Payload = parse(raw).map_err(|_| unavailable())?;
            if payload.run_id != run_id || payload.r#type != r#type {
                return Err(unavailable());
            }
            // After the payload, as in `replay`.
            self.first_inputs(run_id).await?.ok_or_else(unavailable)?;
            let sealed = payload.sensitivity_refs.iter();
            try_join_all(sealed.map(async |sealed| self.overlay(run_id, &overlay_name(run_id, sealed)).await)).await?;
            Ok(())
        };
        validate_private_json(read, validate).await
    }

    async fn has_inputs(&self, run_id: &str) -> Result<bool> {
        // An observation also vouches for which overlays there are.
        let inputs = match observing_private_reads() {
            true => self.inputs(run_id).await?,
            false => self.first_inputs(run_id).await?,
        };
        Ok(inputs.is_some())
    }

    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        let (store, name) = (self.clone(), payload_name(r#ref));
        finish(async move {
            let inputs = store.inputs(&input.run_id).await?.ok_or_else(unavailable)?;
            let mut record = js::to_value(&input);
            if let Json::Object(record) = &mut record {
                let refs = inputs.sensitivity_refs.unwrap_or_default();
                record.insert("sensitivityRefs".into(), refs.into());
            }
            store.write(&name, &record).await
        })
        .await
    }
}

fn generation_name(id: &str) -> String {
    format!("{}.generation.json", uri::encode_component(id))
}

fn payload_name(r#ref: &str) -> String {
    format!("{}.payload.json", uri::encode_component(r#ref))
}

#[async_trait(?Send)]
impl RetrySnapshots for FileExecutionStore {
    async fn remove_retry_snapshot(&self, r#ref: &str) -> Result<bool> {
        if !is_retry_snapshot_ref(r#ref) {
            return Err(unavailable());
        }
        let dir = self.dir.clone().to_string();
        let file = node_path::join(&[&dir, &format!("admission-retry-{}.generation.json", r#ref)]);
        fs::blocking(move || {
            if fs::sync::unlink(&file)
                .unless("ENOENT")
                .map_err(|_| unavailable())?
                .is_none()
            {
                return Ok(false);
            }
            // The removal is durable before the caller reports it (directory entry synced).
            if cfg!(not(windows)) {
                fs::sync::open(&dir, OpenFlags::R)?.sync()?;
            }
            Ok(true)
        })
        .await
    }
}

#[async_trait(?Send)]
impl ExecutionObserver for FileExecutionStore {
    async fn observe(&self, work: Work<'_>, limits: ExecutionObserveLimits) -> Result<ExecutionObservation> {
        let max_records = usize::try_from(limits.max_records).map_err(|_| observation_limit())?;
        let ((), reads) = observe_private_reads(max_records, async || work().await).await?;
        let reads = Rc::new(reads);
        let assert = reads.clone();
        Ok(ExecutionObservation::new(
            move || {
                let reads = reads.clone();
                Box::pin(async move { reads.verify_unchanged().await })
            },
            Some(Rc::new(move || assert.assert_unchanged())),
        ))
    }
}

// ----------------------------------------------------------------- redaction

const REDACTED: &str = "[REDACTED]";

/// The run's variables as anyone may see them. Whole fields are hidden when any nested declaration
/// is sensitive; siblings are not a secret-value oracle.
pub fn public_input_vars(inputs: &ExecutionInputs) -> JsonObject {
    let redactor = Redactor::new(&inputs.secrets);
    let shown = inputs.vars.iter().map(|(name, value)| {
        if inputs.sensitive_names.contains(name) {
            (name.clone(), REDACTED.into())
        } else {
            (redactor.text(name), redactor.value(value, true))
        }
    });
    shown.collect()
}

/// Every text redaction would replace for these protected values (#363): string leaves, the string
/// form of numbers and booleans, and object keys, longest first.
pub fn protected_needles(secrets: &[Json]) -> Vec<String> {
    fn gather(item: &Json, found: &mut IndexSet<String>) {
        match item {
            Json::Null => {}
            Json::Bool(own) => _ = found.insert(own.to_string()),
            Json::Number(own) => _ = found.insert(number::to_string(own.as_f64().unwrap_or(f64::NAN))),
            Json::String(own) if own.is_empty() => {}
            Json::String(own) => _ = found.insert(own.clone()),
            Json::Array(own) => own.iter().for_each(|nested| gather(nested, found)),
            Json::Object(own) => {
                for (key, nested) in own {
                    found.insert(key.clone());
                    gather(nested, found);
                }
            }
        }
    }
    let mut found = IndexSet::new();
    secrets.iter().for_each(|secret| gather(secret, &mut found));
    let mut needles: Vec<_> = found.into_iter().collect();
    needles.sort_by_key(|needle| std::cmp::Reverse(string::len(needle)));
    needles
}

/// Defense in depth for known literals copied into messages, agent updates and nested diagnostics.
/// This is not general taint tracking: encoding, transformations and fragments are not detected.
/// `redact_keys` also redacts the names of an object's fields.
pub fn redact_execution_value(value: &Json, secrets: &[Json], redact_keys: bool) -> Json {
    Redactor::new(secrets).value(value, redact_keys)
}

/// What redaction replaces, as one pattern.
pub enum ProtectedPattern {
    None,
    /// At each place, the first needle that matches: the longest, since they are sorted.
    Some(AhoCorasick),
    /// More than can be looked for, so nothing may be shown at all.
    TooMany,
}

/// `needles` longest first, as [`protected_needles`] gives them, and none of them empty.
pub fn protected_pattern<T: AsRef<[u8]>>(needles: &[T]) -> ProtectedPattern {
    if needles.is_empty() {
        return ProtectedPattern::None;
    }
    let automaton = AhoCorasick::builder()
        .match_kind(MatchKind::LeftmostFirst)
        .build(needles);
    automaton.map_or(ProtectedPattern::TooMany, ProtectedPattern::Some)
}

/// [`redact_execution_value`] for several values with the same secrets.
pub struct Redactor {
    needles: ProtectedPattern,
    /// An object among the secrets has a field without a name. Every place matches that.
    everywhere: bool,
    numbers: HashSet<u64>,
    booleans: [bool; 2],
}

impl Redactor {
    pub fn new(secrets: &[Json]) -> Self {
        let mut needles = protected_needles(secrets);
        let everywhere = needles.last().is_some_and(String::is_empty);
        needles.retain(|needle| !needle.is_empty());
        let mut redactor = Redactor {
            needles: protected_pattern(&needles),
            everywhere,
            numbers: HashSet::new(),
            booleans: [false; 2],
        };
        secrets.iter().for_each(|secret| redactor.gather(secret));
        redactor
    }

    fn gather(&mut self, item: &Json) {
        match item {
            Json::Bool(own) => self.booleans[usize::from(*own)] = true,
            Json::Number(own) => _ = self.numbers.insert(bits(own)),
            Json::Array(own) => own.iter().for_each(|nested| self.gather(nested)),
            Json::Object(own) => own.values().for_each(|nested| self.gather(nested)),
            Json::Null | Json::String(_) => {}
        }
    }

    pub fn text(&self, input: &str) -> String {
        let needles = match &self.needles {
            ProtectedPattern::None => None,
            ProtectedPattern::Some(needles) => Some(needles),
            ProtectedPattern::TooMany => return REDACTED.to_owned(),
        };
        let mut out = String::with_capacity(input.len());
        let mut end = 0;
        for found in needles.into_iter().flat_map(|needles| needles.find_iter(input)) {
            self.pass(&input[end..found.start()], &mut out);
            out.push_str(REDACTED);
            end = found.end();
        }
        self.pass(&input[end..], &mut out);
        if self.everywhere {
            out.push_str(REDACTED);
        }
        out
    }

    /// Text without a needle in it.
    fn pass(&self, text: &str, out: &mut String) {
        if !self.everywhere {
            return out.push_str(text);
        }
        for unit in string::units(text) {
            out.push_str(REDACTED);
            out.push_str(&string::from_units(&[unit]));
        }
    }

    pub fn value(&self, input: &Json, redact_keys: bool) -> Json {
        match input {
            Json::String(own) => self.text(own).into(),
            Json::Number(own) if self.numbers.contains(&bits(own)) => REDACTED.into(),
            Json::Bool(own) if self.booleans[usize::from(*own)] => REDACTED.into(),
            Json::Array(own) => own.iter().map(|nested| self.value(nested, redact_keys)).collect(),
            Json::Object(own) => {
                let shown = own.iter().map(|(key, nested)| {
                    let key = if redact_keys { self.text(key) } else { key.clone() };
                    (key, self.value(nested, redact_keys))
                });
                Json::Object(shown.collect())
            }
            _ => input.clone(),
        }
    }
}

/// A number as a set compares it: `0` and `-0` are the same.
fn bits(number: &serde_json::Number) -> u64 {
    (number.as_f64().unwrap_or(f64::NAN) + 0.0).to_bits()
}
