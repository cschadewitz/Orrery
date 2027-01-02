//! Bringing a succeeded remote run's artifacts back to the step's deliverables.

use std::collections::HashSet;

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::TurnDeliverable;
use orrery_js::string::locale_compare;
use orrery_model::features::feature_enabled;
use orrery_protocol::{ArtifactView, ArtifactsGetResult, ArtifactsListResult, DisplayStatus, RunsGetResult};
use orrery_sys::crypto::sha256_hex;

use super::Session;
use super::remote::Bound;

/// The parent directory of an absolute path on either kind of host.
fn parent_of(path: &str) -> &str {
    match path.rfind(['/', '\\']) {
        None | Some(0) => path.get(..1).unwrap_or(path),
        Some(at) => &path[..at],
    }
}

/// Why a remote artifact's copy does not match its record, or `None` when it does.
fn mismatch(listed: &ArtifactView, got: &ArtifactsGetResult, text: &str) -> Option<&'static str> {
    let artifact = &got.artifact;
    if (&artifact.id, &artifact.name, &artifact.kind) != (&listed.id, &listed.name, &listed.kind) {
        return Some("identity");
    }
    if artifact.produced_by_step_run_id != listed.produced_by_step_run_id {
        return Some("producing step");
    }
    let digest = artifact.content_hash.as_ref().filter(|digest| !digest.is_empty());
    let Some(digest) = digest.filter(|_| artifact.content_hash == listed.content_hash) else {
        return Some("no matching digest");
    };
    // A body the worker sent with its run's protected values replaced (#363) is checked against the worker's
    // own checksum of what it sent: that proves the copy arrived intact, not that the worker redacted it
    // completely. The record's own digest names the unredacted original, and the step collects the copy through
    // this run's own redaction like any other output.
    let (size, digest) = match &got.redacted {
        Some(redacted) => (redacted.size, &redacted.content_hash),
        None => (artifact.size, digest),
    };
    if i64::try_from(text.len()) != Ok(size) {
        return Some("size");
    }
    (sha256_hex(text) != *digest).then_some("digest")
}

impl Session {
    /// Only artifacts of the run's own succeeded steps are taken, and each copy is checked against the
    /// remote's record of it (identity, producing step, size and sha256) before it is written.
    pub(super) async fn deliver(&self, run_id: &str, deliverables: &[TurnDeliverable], bound: &Bound) -> Result<()> {
        if deliverables.is_empty() {
            return Ok(());
        }
        let remote = &self.remote;
        let run: RunsGetResult = remote.read("runs.get", json!({ "runId": run_id }), bound).await?;
        let status = run.run.status;
        if status != DisplayStatus::Succeeded {
            let message = format!("the remote run {run_id} is {status}, not succeeded");
            return Err(OrreryError::new(ErrorCode::DelegatedRunFailed, message)
                .with_details(json!({ "profile": remote.profile, "remoteRunId": run_id })));
        }
        let succeeded: HashSet<String> = run
            .steps
            .into_iter()
            .filter(|step| step.run_id == run_id && step.status == DisplayStatus::Succeeded)
            .map(|step| step.id)
            .collect();
        let params = json!({ "runId": run_id, "limit": 500 });
        let mut listed = remote
            .read::<ArtifactsListResult>("artifacts.list", params, bound)
            .await?
            .artifacts;
        listed.retain(|artifact| {
            let step = artifact.produced_by_step_run_id.as_ref();
            step.is_some_and(|step| succeeded.contains(step))
        });
        // Newest first: a later attempt's artifact wins over an earlier one of the same name.
        listed.sort_by(|a, b| locale_compare(&b.created_at, &a.created_at));
        for deliverable in deliverables {
            let name = deliverable.name.as_ref().filter(|name| !name.is_empty());
            let wanted = |artifact: &&ArtifactView| match name {
                Some(name) => artifact.name == *name,
                None => artifact.kind == deliverable.kind,
            };
            let Some(artifact) = listed.iter().find(wanted) else {
                continue;
            };
            let params = json!({ "artifactId": artifact.id });
            let got: ArtifactsGetResult = remote.read("artifacts.get", params, bound).await?;
            let Some(text) = &got.text else {
                let reason = got
                    .omitted
                    .as_ref()
                    .map_or("no text", |omitted| omitted.reason.as_str());
                let mut why = None;
                if reason == "binary" && feature_enabled("remote-files") {
                    why = self.bring(artifact, deliverable, bound).await?;
                    if why.is_none() {
                        continue;
                    }
                }
                self.note(format!(
                    "{}: artifact {} was not brought back ({reason}).",
                    remote.name, artifact.name
                ));
                if let Some(why) = why {
                    self.note(why);
                }
                continue;
            };
            if let Some(mismatch) = mismatch(artifact, &got, text) {
                let message = format!(
                    "the remote daemon's copy of artifact {} does not match its record ({mismatch})",
                    artifact.name
                );
                return Err(OrreryError::new(ErrorCode::AgentProtocol, message).with_details(json!({
                    "profile": remote.profile,
                    "remoteRunId": run_id,
                    "artifactId": artifact.id,
                    "mismatch": mismatch,
                })));
            }
            let files = self.host.fs();
            files.mkdirp(parent_of(&deliverable.path)).await?;
            files.write_file(&deliverable.path, text).await?;
        }
        Ok(())
    }
}
