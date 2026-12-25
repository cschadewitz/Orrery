//! The files a turn must leave: where they go, whether they are there, and what is in them.

use std::rc::Rc;
use std::time::Duration;

use futures_util::future::try_join_all;
use orrery_base::{AbortController, ErrorCode, Json, OrreryError, Promise, Result, describe_error, node_path};
use orrery_contracts::agents::{AgentSession, HostFileSystem, ReadBytesOptions};
use orrery_core::expr::{JsObject, JsValue, coerce_workflow_string};
use orrery_core::template::{BlockItem, Deliverable};
use orrery_core::util::frontmatter::{extract_structured_data, parse_front_matter};
use orrery_js::{json as js, regexp, string};
use orrery_model::{AgentSelector, Artifact, ArtifactRejected, ArtifactSpec};
use orrery_run::binary_artifact::{
    BinaryHoldsSecret, MAX_BINARY_DELIVERABLE_BYTES, binary_deliverable_type, text_rules_on_binary, too_large_reason,
};
use orrery_run::step::{ArtifactProvenanceInput, ResolvedArtifact, StepContext};
use tokio::time::Instant;

use crate::executors::artifact_field::artifact_field_get;

#[derive(Clone, Debug)]
pub struct PlannedDeliverable {
    pub spec: ArtifactSpec,
    pub deliverable: Deliverable,
}

impl BlockItem for PlannedDeliverable {
    fn deliverable(&self) -> &Deliverable {
        &self.deliverable
    }

    fn view(&self) -> JsValue {
        let deliverable = js::to_value(&self.deliverable);
        // The deliverable has the spec's own lists of fields, not copies of them.
        let rules = ["requiredFields", "fieldValues"];
        let shared = rules.map(|name| (name, deliverable.get(name).map(JsValue::from)));
        let entries = |value: &Json| -> JsObject {
            let fields = value.as_object().into_iter().flatten();
            let view = |(name, value): (&String, &Json)| {
                let rule = shared.iter().find(|(rule, _)| rule == name);
                let value = rule.and_then(|(_, rule)| rule.clone()).unwrap_or_else(|| value.into());
                (Rc::from(name.as_str()), value)
            };
            fields.map(view).collect()
        };
        let written = js::to_value(&self.spec);
        let mut spec = entries(&written);
        if let Some(validate) = written.get("validate") {
            spec.insert("validate".into(), JsValue::Object(Rc::new(entries(validate))));
        }
        let mut view = JsObject::from_iter([("spec".into(), JsValue::Object(Rc::new(spec)))]);
        view.extend(entries(&deliverable));
        JsValue::Object(Rc::new(view))
    }
}

pub fn absolutize(cwd: &str, path: &str, join: impl Fn(&[&str]) -> String) -> String {
    if node_path::is_absolute(path) || regexp!(r"^[A-Za-z]:[\\/]").test(path) {
        path.to_owned()
    } else {
        join(&[cwd, path])
    }
}

/// Where each deliverable of this visit goes, joined as the turn's host joins paths. `cwd` is the
/// checkout the turn works in.
pub async fn plan_deliverables(
    ctx: &dyn StepContext,
    cwd: &str,
    agent: &AgentSelector,
    produces: &[ArtifactSpec],
    extra: &JsObject,
) -> Result<Vec<PlannedDeliverable>> {
    // Paths are joined with the conventions of the host that will run the turn, so resolve
    // through the turn's own selector (decision nodes carry it under `source.agent`, not
    // `node.agent`).
    let host = ctx.agents().resolve(agent)?.host;
    let mut planned = Vec::with_capacity(produces.len());
    for spec in produces {
        let rendered = ctx.render(&spec.path, Some(extra.clone())).await?;
        // The configured path chooses the directory and filename; every visit gets a private
        // output slot. Even an identical report must be written by this attempt to count.
        let path = string::trim(&rendered).replace('\\', "/");
        let (directory, filename) = path.rsplit_once('/').unwrap_or(("", &path));
        let slot = [directory, ".orrery-attempts", &ctx.run().id, ctx.step_id(), filename];
        let rules = spec.validate.as_ref();
        planned.push(PlannedDeliverable {
            deliverable: Deliverable {
                kind: spec.kind.clone(),
                name: spec.name.clone().filter(|name| !name.is_empty()),
                path: absolutize(cwd, &host.join_path(&slot), |parts| host.join_path(parts)),
                required: spec.required,
                media_type: spec.media_type.clone().filter(|media| !media.is_empty()),
                required_fields: rules.and_then(|rules| rules.required_fields.clone()),
                field_values: rules.and_then(|rules| rules.field_values.clone()),
            },
            spec: spec.clone(),
        });
    }
    Ok(planned)
}

/// Validate an artifact's structured data against the node's rules. Returns a reason when invalid.
///
/// A field name reads an exact top-level key first, then a dotted path into the data (#309),
/// the same way a decision's `field` does.
pub fn validate_artifact(spec: &ArtifactSpec, data: &Json, body: &str) -> Option<String> {
    let rules = spec.validate.as_ref()?;
    for field in rules.required_fields.iter().flatten() {
        let value = artifact_field_get(data, field);
        if value.is_none_or(|value| value.is_null() || value.as_str() == Some("")) {
            return Some(format!("front matter field '{field}' is missing"));
        }
    }
    for (field, allowed) in rules.field_values.iter().flatten() {
        let Some(value) = artifact_field_get(data, field) else {
            continue;
        };
        let value = coerce_workflow_string(&JsValue::from(value));
        if !allowed.iter().any(|allowed| **allowed == *value) {
            let allowed = allowed.join(", ");
            return Some(format!(
                "front matter field '{field}' must be one of {allowed} (got '{value}')"
            ));
        }
    }
    let length = i64::try_from(string::len(string::trim(body))).unwrap_or(i64::MAX);
    let least = rules.min_body_length.filter(|least| length < *least)?;
    Some(format!("body shorter than {least} characters"))
}

#[derive(Default)]
pub(super) struct Collected {
    pub artifacts: Vec<Artifact>,
    pub problems: Vec<String>,
}

/// Read deliverables from the host; returns recorded artifacts and problems.
pub(super) async fn collect(
    ctx: &dyn StepContext,
    planned: &[PlannedDeliverable],
    inputs: &[ResolvedArtifact],
    session: &dyn AgentSession,
) -> Result<Collected> {
    let agent = AgentSelector::String(session.agent_id().to_owned());
    let fs = ctx.agents().resolve(&agent)?.host.fs();
    let mut collected = Collected::default();
    // One existence round trip for the whole set, then every read in flight at once: on a remote
    // host each of these is an ssh process, and doing them serially per deliverable showed up as
    // dead time at the end of every turn.
    let paths: Vec<String> = planned.iter().map(|item| item.deliverable.path.clone()).collect();
    let present = fs.exists_many(&paths).await?;
    let binary: Vec<_> = planned
        .iter()
        .map(|item| binary_deliverable_type(&item.spec, &item.deliverable.path))
        .collect();
    let there = |index: usize| present.get(index).copied().unwrap_or(false);
    let reads = paths.into_iter().enumerate().map(|(index, path)| {
        let fs = fs.clone();
        let text = there(index) && binary[index].is_none();
        let read = text.then(|| Promise::spawn(async move { fs.read_file(&path).await }));
        async move {
            match read {
                Some(read) => read.await.map(Some),
                None => Ok(None),
            }
        }
    });
    let contents = try_join_all(reads).await?;
    for (index, (item, content)) in planned.iter().zip(contents).enumerate() {
        let PlannedDeliverable { spec, deliverable } = item;
        let Deliverable {
            kind, path, required, ..
        } = deliverable;
        let origin = ArtifactProvenanceInput {
            path: Some(path.clone()),
            parents: Some(inputs.iter().map(|input| input.artifact.id.clone()).collect()),
            agent_session_id: Some(session.id().to_owned()),
            agent_id: Some(session.agent_id().to_owned()),
        };
        if let Some(media_type) = binary[index].filter(|_| there(index)) {
            match collect_binary(ctx, &*fs, spec, media_type, path, origin).await? {
                Ok(artifact) => collected.artifacts.push(artifact),
                Err(reason) => reject(ctx, deliverable, reason, &mut collected).await?,
            }
            continue;
        }
        let Some(content) = content else {
            if *required {
                collected.problems.push(format!("missing {kind} at {path}"));
            }
            continue;
        };
        // Only malformed content is repairable here. Reads, validation, event recording and
        // artifact storage stay outside, so operational and ownership failures go on up.
        let parsed = extract_structured_data(&content, deliverable.media_type.as_deref())
            .and_then(|data| Ok((data, parse_front_matter(&content)?.body)));
        let reason = match parsed {
            Ok((data, body)) => validate_artifact(spec, &Json::Object(data), &body),
            Err(error) => {
                let message = describe_error(&error).message;
                Some(format!("could not parse artifact structured data: {message}"))
            }
        };
        if let Some(reason) = reason {
            reject(ctx, deliverable, reason, &mut collected).await?;
            continue;
        }
        collected
            .artifacts
            .push(ctx.record_artifact(spec, &content, origin.into()).await?);
    }
    Ok(collected)
}

/// Say that a deliverable is refused, and why.
async fn reject(
    ctx: &dyn StepContext,
    deliverable: &Deliverable,
    reason: String,
    collected: &mut Collected,
) -> Result<()> {
    let Deliverable {
        kind, path, required, ..
    } = deliverable;
    let rejected = ArtifactRejected {
        step_run_id: ctx.step_id().to_owned(),
        kind: kind.clone(),
        path: path.clone(),
        reason: reason.clone(),
    };
    ctx.emit(rejected.into()).await?;
    if *required {
        collected.problems.push(format!("{kind} at {path}: {reason}"));
    }
    Ok(())
}

/// Read and record one binary deliverable (#2535); the inner error is the reason it is refused. Called
/// for one deliverable at a time, so a step holds one binary body in memory, not all of them. As
/// for text, only what the agent can put right is a reason: a failed read or store still fails.
async fn collect_binary(
    ctx: &dyn StepContext,
    fs: &dyn HostFileSystem,
    spec: &ArtifactSpec,
    media_type: &str,
    path: &str,
    origin: ArtifactProvenanceInput,
) -> Result<Result<Artifact, String>> {
    if let Some(unmeetable) = text_rules_on_binary(spec, media_type) {
        return Ok(Err(unmeetable));
    }
    let signal = ctx.signal();
    let recorded = async {
        let options = ReadBytesOptions {
            max_bytes: MAX_BINARY_DELIVERABLE_BYTES,
            signal: Some(signal.clone()),
        };
        let bytes = fs.read_file_bytes(path, options).await?;
        signal.check()?;
        ctx.record_binary_artifact(spec, media_type, bytes, origin).await
    };
    match recorded.await {
        Ok(artifact) => Ok(Ok(artifact)),
        // The turn is over, so its deadline no longer runs: a cancelled step must not wait for the host.
        Err(_) if signal.aborted() => Err(OrreryError::new(ErrorCode::Cancelled, "cancelled")),
        Err(error) => match error.downcast_ref() {
            Some(too_large) => Ok(Err(too_large_reason(too_large))),
            None if error.attached::<BinaryHoldsSecret>().is_some() => Ok(Err(error.message().to_owned())),
            None => Err(error),
        },
    }
}

/// Base delay between two artifact-presence checks.
const WATCH_POLL: Duration = Duration::from_millis(1500);
/// Upper bound for the adaptive delay, so a sick host is still checked occasionally.
const WATCH_MAX_POLL: Duration = Duration::from_secs(30);

/// Watches until it is dropped or [`stop`](ArtifactWatcher::stop) is called. A check that is
/// running then finishes, and its answer is not used.
#[must_use]
pub struct ArtifactWatcher(AbortController);

impl ArtifactWatcher {
    pub fn stop(&self) {
        self.0.abort_default();
    }
}

impl Drop for ArtifactWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Poll `paths` until all of them exist on the host, then call `on_present` once.
///
/// Checks never overlap: the next one is scheduled only after the previous has
/// settled, and it waits at least as long as that check took. A host answering in
/// 4 s is therefore polled every 4 s rather than accumulating a backlog of
/// in-flight checks (on an SSH host each check is a process). Errors are transient
/// by assumption - the turn ends on its own anyway - so they back off exponentially
/// instead of aborting the watch.
///
/// `poll_ms` replaces the 1.5 s base delay, for a caller that knows its host answers at once.
pub fn watch_for_artifacts(
    fs: Rc<dyn HostFileSystem>,
    paths: Vec<String>,
    on_present: impl FnOnce() + 'static,
    poll_ms: Option<i64>,
) -> ArtifactWatcher {
    let stop = AbortController::new();
    let stopped = stop.signal();
    let poll = poll_ms.map_or(WATCH_POLL, |ms| Duration::from_millis(ms.try_into().unwrap_or(0)));
    orrery_base::spawn(async move {
        let (mut delay, mut error_delay) = (poll, poll);
        loop {
            let timer = tokio::time::sleep(delay.min(WATCH_MAX_POLL));
            if stopped.race(timer).await.is_err() {
                return;
            }
            let started = Instant::now();
            match fs.exists_many(&paths).await {
                Err(_) => {
                    error_delay = (error_delay * 2).min(WATCH_MAX_POLL);
                    delay = error_delay;
                }
                Ok(_) if stopped.aborted() => return,
                Ok(present) if present.iter().all(|present| *present) => return on_present(),
                Ok(_) => {
                    error_delay = poll;
                    delay = poll.max(started.elapsed());
                }
            }
        }
    });
    ArtifactWatcher(stop)
}
