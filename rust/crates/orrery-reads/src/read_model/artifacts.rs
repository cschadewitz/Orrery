//! `artifacts.list` and `artifacts.get`, and the one protected read of an artifact's body.

use std::collections::HashMap;

use futures_util::future::try_join_all;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_js::string::{locale_compare, to_utf8};
use orrery_model::Artifact;
use orrery_protocol::{
    ArtifactOmitted, ArtifactOmittedReason, ArtifactView, ArtifactsGetParams, ArtifactsGetResult,
    ArtifactsGetResultRedacted, ArtifactsListParams, ArtifactsListResult, is_text_media_type,
};
use orrery_store::{ArtifactQuery, EventRange, Stores, redact_execution_value};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::facts::filled;
use super::views::artifact_view;
use super::{ListScope, ReadModel, page};
use crate::run_media::{RunMediaList, list_run_media};

impl ReadModel {
    /// The newest pictures and recordings `run_id`'s log names (#2547), for the dashboard's facade. It
    /// checks no caller: the facade asks after the caller's own `runs.get` answered for the run.
    pub async fn run_media(&self, run_id: &str, limit: usize) -> Result<RunMediaList> {
        list_run_media(self.orc.stores(), run_id, limit).await
    }

    /// The artifact index, filtered: a run's artifacts, one name's versions, one step's
    /// output. Metadata only - a version list must not cost the bodies it lists.
    pub async fn artifacts_list(
        &self,
        params: &ArtifactsListParams,
        scope: Option<&ListScope>,
    ) -> Result<ArtifactsListResult> {
        let as_of = self.clock.iso_now();
        let run_id = filled(params.run_id.as_ref());
        let mut rows = self
            .orc
            .stores()
            .artifacts
            .list(ArtifactQuery {
                run_id: run_id.clone(),
                kind: filled(params.kind.as_ref()),
                name: filled(params.name.as_ref()),
            })
            .await?;
        // One named run is the guard's to authorize whole; a store-wide listing is filtered here,
        // by producing run, before it is counted or paged. The index has the metadata already, so
        // no run's log is read for it but its first event, once, to tell an eval trial.
        // An eval trial's artifacts (#2465) are listed only by naming its run, for every caller.
        if run_id.is_none() {
            let mut shown: HashMap<String, bool> = HashMap::new();
            let mut scoped = Vec::new();
            for artifact in rows {
                let run_id = &artifact.produced_by.run_id;
                let visible = match shown.get(run_id) {
                    Some(visible) => *visible,
                    None => {
                        let visible = match scope {
                            Some(scope) => scope.artifacts_visible(run_id).await?,
                            None => true,
                        };
                        let visible = visible && !self.trials.has(&*self.orc.stores().events, run_id).await?;
                        shown.insert(run_id.clone(), visible);
                        visible
                    }
                };
                if visible {
                    scoped.push(artifact);
                }
            }
            rows = scoped;
            if let Some(scope) = scope {
                scope.set_applied();
            }
        }
        if let Some(step_run_id) = filled(params.produced_by_step_run_id.as_ref()) {
            rows.retain(|artifact| artifact.produced_by.step_run_id.as_ref() == Some(&step_run_id));
        }
        // Grouped by name, oldest version first: `version` is monotonic per (run, name), so
        // this is the version list the panel steps through with `[` and `]`.
        rows.sort_by(|a, b| {
            locale_compare(&a.name, &b.name)
                .then(a.version.cmp(&b.version))
                .then_with(|| locale_compare(&a.id, &b.id))
        });
        let shown = page(&rows, params.offset, params.limit);
        Ok(ArtifactsListResult {
            artifacts: try_join_all(shown.iter().map(|artifact| self.public_artifact_view(artifact))).await?,
            total: rows.len() as i64,
            as_of,
        })
    }

    /// One artifact, by id or by the (`runId`, `name`, `version?`) address a deep link carries,
    /// with its body when the body is text of a sane size. Declining is not an error: the panel
    /// still shows what the artifact *is*, and says why it is not showing what it says.
    ///
    /// It still declines a binary body, and that is now a choice rather than a limitation: the
    /// store round-trips bytes since #226, so what stops a 200 MB PNG here is the JSON-RPC wire
    /// it would have to travel on, not the store it came from. What did change is that the
    /// reason is true - `size` is bytes, so the number it quotes is the number of bytes a
    /// download would be.
    pub async fn artifacts_get(&self, params: &ArtifactsGetParams) -> Result<ArtifactsGetResult> {
        let as_of = self.clock.iso_now();
        let artifact = self.find_artifact(params).await?;
        let view = self.public_artifact_view(&artifact).await?;
        let mut answer = ArtifactsGetResult {
            artifact: view,
            text: None,
            redacted: None,
            omitted: None,
            as_of,
        };
        if !is_text_media_type(&artifact.media_type) {
            answer.omitted = Some(ArtifactOmitted {
                reason: ArtifactOmittedReason::Binary,
                detail: format!(
                    "{} is not text; {} bytes in the store, which this call does not carry",
                    artifact.media_type, artifact.size
                ),
            });
            return Ok(answer);
        }
        if artifact.size > params.max_bytes {
            answer.omitted = Some(ArtifactOmitted {
                reason: ArtifactOmittedReason::TooLarge,
                detail: format!(
                    "{} bytes, past the {} this call asked for",
                    artifact.size, params.max_bytes
                ),
            });
            return Ok(answer);
        }
        let text = self.protected_artifact_text(&artifact).await?;
        let bytes = to_utf8(&text);
        let size = bytes.len() as i64;
        // The limit holds for what is sent: redaction can make a body longer than the stored one.
        if size > params.max_bytes {
            answer.omitted = Some(ArtifactOmitted {
                reason: ArtifactOmittedReason::TooLarge,
                detail: format!(
                    "{size} bytes as sent with protected values redacted, past the {} this call asked for",
                    params.max_bytes
                ),
            });
            return Ok(answer);
        }
        // A body that held a protected value is sent redacted; say so, with this daemon's checksum
        // of the bytes it sent. That checksum lets a copy be checked against what was sent; it is
        // not evidence that the redaction was complete.
        let content_hash = hex::encode(Sha256::digest(bytes.as_bytes()));
        if content_hash != artifact.content_hash {
            answer.redacted = Some(ArtifactsGetResultRedacted { size, content_hash });
        }
        answer.text = Some(text);
        Ok(answer)
    }

    async fn find_artifact(&self, params: &ArtifactsGetParams) -> Result<Artifact> {
        let store = &self.orc.stores().artifacts;
        if let Some(artifact_id) = &params.artifact_id {
            return store.get(artifact_id).await?.ok_or_else(|| {
                OrreryError::new(ErrorCode::ArtifactMissing, format!("artifact {artifact_id} not found"))
                    .with_details(json!({ "artifactId": artifact_id }))
            });
        }
        let versions = store
            .list(ArtifactQuery {
                run_id: params.run_id.clone(),
                kind: None,
                name: params.name.clone(),
            })
            .await?;
        let found = match params.version {
            Some(version) => versions.into_iter().find(|artifact| artifact.version == version),
            // The first of the newest.
            None => versions.into_iter().reduce(|best, artifact| {
                if artifact.version > best.version {
                    artifact
                } else {
                    best
                }
            }),
        };
        found.ok_or_else(|| {
            let run_id = params.run_id.as_deref().unwrap_or("undefined");
            let name = params.name.as_deref().unwrap_or("undefined");
            let at = params.version.map(|version| format!("@v{version}")).unwrap_or_default();
            let mut details = json!({ "runId": params.run_id, "name": params.name });
            if let Some(version) = params.version {
                details["version"] = version.into();
            }
            OrreryError::new(
                ErrorCode::ArtifactMissing,
                format!("artifact {name}{at} in run {run_id} not found"),
            )
            .with_details(details)
        })
    }

    /// Legacy-sensitive withholding for an artifact's run: a protected store refuses this read
    /// with RUN_STATE when the run's sensitive history still needs migration. Every artifact
    /// read goes through it first, even one addressed by artifact ID.
    async fn require_artifact_readable(&self, artifact: &Artifact) -> Result<()> {
        require_artifact_readable(self.orc.stores(), artifact).await
    }

    /// The one protected read of an artifact body, shared by `artifacts.get` and `search`: the
    /// withholding check before the blob is opened, then the run's secrets redacted. `content`
    /// raises ARTIFACT_MISSING itself when the index knows an artifact whose body is gone.
    pub(crate) async fn protected_artifact_text(&self, artifact: &Artifact) -> Result<String> {
        self.require_artifact_readable(artifact).await?;
        let stores = self.orc.stores();
        let private_inputs = stores.execution.get_inputs(&artifact.produced_by.run_id).await?;
        let text = stores.artifacts.content(&artifact.id).await?;
        Ok(match private_inputs {
            Some(inputs) => redact_text(text, &inputs.secrets),
            None => text,
        })
    }

    /// Artifact originals stay authoritative in their store; the wire gets a safe projection.
    pub(crate) async fn public_artifact_view(&self, artifact: &Artifact) -> Result<ArtifactView> {
        self.require_artifact_readable(artifact).await?;
        let mut view = artifact_view(artifact);
        let inputs = self
            .orc
            .stores()
            .execution
            .get_inputs(&artifact.produced_by.run_id)
            .await?;
        if let Some(inputs) = inputs {
            view.name = redact_text(view.name, &inputs.secrets);
            view.path = view.path.map(|path| redact_text(path, &inputs.secrets));
        }
        Ok(view)
    }
}

/// The withholding of [`ReadModel::require_artifact_readable`], for a read that is not the read model's.
pub(crate) async fn require_artifact_readable(stores: &Stores, artifact: &Artifact) -> Result<()> {
    let first = EventRange {
        limit: Some(1),
        ..EventRange::default()
    };
    stores.events.read_range(&artifact.produced_by.run_id, first).await?;
    Ok(())
}

/// `redactExecutionValue` of a string, which is a string.
fn redact_text(text: String, secrets: &[Value]) -> String {
    match redact_execution_value(&Value::String(text), secrets, false) {
        Value::String(text) => text,
        _ => unreachable!("the redaction of a string is a string"),
    }
}
