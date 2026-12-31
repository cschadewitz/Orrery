//! What a step reads and writes.

use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_core::ids::IdPrefix;
use orrery_core::util::frontmatter::extract_structured_json;
use orrery_core::util::hash::sha256_bytes;
use orrery_js::json::{stringify, stringify_indent};
use orrery_js::string;
use orrery_model::media_types::is_binary_media_type;
use orrery_model::{
    Artifact, ArtifactProvenance, ArtifactRecorded, ArtifactRef, ArtifactSpec, PlanSignalsRejected, StepRun, StepStatus,
};
use orrery_run::binary_artifact::{BinaryHoldsSecret, describe_binary_artifact};
use orrery_run::run_context::RunContext;
use orrery_run::step::{ArtifactProvenanceInput, RecordArtifact, ResolvedArtifact};

use super::{Orchestrator, given};

/// A produced body, and what its media type says of it.
struct Body {
    bytes: Vec<u8>,
    media_type: String,
    data: IndexMap<String, Json>,
}

impl Orchestrator {
    /// One entry per ref (`None` for unresolved optional refs) so callers can pair results with refs by
    /// position.
    pub(super) async fn resolved_inputs(
        &self,
        rc: &RunContext,
        refs: &[ArtifactRef],
    ) -> Result<Vec<Option<ResolvedArtifact>>> {
        let visible = rc.visible_artifacts().await?;
        let mut out = Vec::new();
        for wanted in refs {
            let (kind, name) = (given(&wanted.kind), given(&wanted.name));
            let found = if let Some(node_id) = given(&wanted.from_node) {
                let state = rc.state.borrow();
                let steps = state.steps.values();
                let of_node = |step: &&StepRun| step.node_id == node_id && step.status == StepStatus::Completed;
                let step = steps.filter(of_node).max_by_key(|step| step.completed_at.clone());
                let made = step.and_then(|step| step.result.as_ref());
                let ids = made.iter().flat_map(|result| &result.artifact_ids);
                let fits = |artifact: &&Artifact| {
                    kind.is_none_or(|kind| artifact.kind == kind) && name.is_none_or(|name| artifact.name == name)
                };
                ids.filter_map(|id| state.artifacts.get(id)).find(fits).cloned()
            } else if let Some(name) = name {
                visible.get(name).cloned()
            } else if let Some(kind) = kind {
                let of_kind = visible.values().filter(|artifact| artifact.kind == kind);
                of_kind.max_by_key(|artifact| artifact.created_at.clone()).cloned()
            } else {
                None
            };
            out.push(match found {
                Some(artifact) => {
                    let content = if is_binary_media_type(&artifact.media_type) {
                        describe_binary_artifact(&artifact)
                    } else {
                        self.stores.artifacts.content(&artifact.id).await?
                    };
                    Some(ResolvedArtifact { artifact, content })
                }
                None if wanted.required => {
                    let message = format!("required input artifact not found: {}", stringify(wanted));
                    return Err(OrreryError::new(ErrorCode::ArtifactMissing, message));
                }
                None => None,
            });
        }
        Ok(out)
    }

    pub(super) async fn recorded_artifact(
        &self,
        rc: &RunContext,
        (step_run_id, node_id): (&str, &str),
        spec: &ArtifactSpec,
        content: &str,
        extra: RecordArtifact,
    ) -> Result<Artifact> {
        // Structured data is redacted as data, keys included, before it becomes text (#1137): its JSON
        // form can spell a secret differently from the value the run knows.
        let content = match extra.json {
            Some(data) => stringify_indent(&rc.redact_runtime_secrets(data, true), 2),
            None => content.to_owned(),
        };
        // A secret value a session of this run read (#336) is replaced before anything is derived or
        // written: the stored body, its digest and byte count, its structured data, and what planning
        // takes from it all describe the redacted text. The agent's own file in the workspace is the
        // agent's, and is left as it wrote it.
        let content = rc.redact_runtime_text(content);
        // A caller's check sees exactly these bytes, which are what is stored and what data comes from.
        if let Some(refused) = extra.check.and_then(|check| check(&content)) {
            let details = json!({ "stepRunId": step_run_id, "kind": spec.kind });
            return Err(OrreryError::new(ErrorCode::ArtifactInvalid, refused).with_details(details));
        }
        let media_type = spec.media_type.clone().unwrap_or_else(|| {
            let json = extra.path.as_ref().is_some_and(|path| path.ends_with(".json"));
            (if json { "application/json" } else { "text/markdown" }).to_owned()
        });
        let data = extract_structured_json(&content, Some(&media_type))?
            .into_iter()
            .collect();
        let origin = ArtifactProvenanceInput {
            path: extra.path,
            parents: extra.parents,
            agent_session_id: extra.agent_session_id,
            agent_id: extra.agent_id,
        };
        let bytes = string::to_utf8(&content).into_owned().into_bytes();
        let body = Body {
            bytes,
            media_type,
            data,
        };
        self.store_artifact(rc, (step_run_id, node_id), spec, origin, body)
            .await
    }

    /// Record a body that is not text (#2535), byte for byte. A secret value in it cannot be
    /// replaced as in a text body, so it is refused before anything is derived or written.
    pub(super) async fn recorded_binary_artifact(
        &self,
        rc: &RunContext,
        (step_run_id, node_id): (&str, &str),
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        if rc.holds_runtime_secret(&bytes) {
            let details = json!({ "stepRunId": step_run_id, "kind": spec.kind });
            return Err(BinaryHoldsSecret::error(details));
        }
        let body = Body {
            bytes,
            media_type: media_type.to_owned(),
            data: IndexMap::new(),
        };
        self.store_artifact(rc, (step_run_id, node_id), spec, extra, body).await
    }

    /// Store a body as it is and record it as the step's artifact, then let planning read its data.
    async fn store_artifact(
        &self,
        rc: &RunContext,
        (step_run_id, node_id): (&str, &str),
        spec: &ArtifactSpec,
        extra: ArtifactProvenanceInput,
        body: Body,
    ) -> Result<Artifact> {
        let name = spec.name.clone().unwrap_or_else(|| spec.kind.clone());
        let id = self.new_id(IdPrefix::Artifact);
        let content_hash = sha256_bytes(&body.bytes);
        let version = rc.next_artifact_version(&name).await?;
        let produced_by = ArtifactProvenance {
            run_id: rc.id.clone(),
            step_run_id: Some(step_run_id.to_owned()),
            node_id: Some(node_id.to_owned()),
            agent_session_id: extra.agent_session_id.filter(|id| !id.is_empty()),
            agent_id: extra.agent_id.filter(|id| !id.is_empty()),
            host_id: Some(rc.workspace().host_id),
        };
        let artifact = Artifact {
            id,
            kind: spec.kind.clone(),
            name,
            path: extra.path.filter(|path| !path.is_empty()),
            content_hash,
            // Bytes, not characters (#226): `size` is what `artifacts.get` quotes when it declines a
            // body, and what a store's blob actually occupies. The two differ on any artifact that is
            // not pure ASCII, which is most prose with a dash in it.
            size: i64::try_from(body.bytes.len()).unwrap_or(i64::MAX),
            version,
            produced_by,
            parents: extra.parents.unwrap_or_default(),
            data: body.data,
            media_type: body.media_type,
            created_at: self.clock.iso_now(),
        };
        let recorded = ArtifactRecorded {
            step_run_id: step_run_id.to_owned(),
            artifact: artifact.clone(),
        };
        let put = self.stores.artifacts.put(artifact.clone(), body.bytes);
        rc.emit_prepared(recorded, Box::new(move || put)).await?;
        // Planning intake happens inline so the next node sees the risks, decisions and dependencies
        // this artifact carried.
        let run = rc.state.borrow().run.clone();
        let issues = rc
            .with_ownership(async || Ok(self.plan.on_artifact_recorded(&run, &artifact).await))
            .await?;
        if !issues.is_empty() {
            let rejected = PlanSignalsRejected {
                step_run_id: step_run_id.to_owned(),
                artifact_id: artifact.id.clone(),
                issues,
            };
            rc.emit(rejected).await?;
        }
        Ok(artifact)
    }
}
