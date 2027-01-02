//! Feedback triggers in `serve` (#1852, #2152; experimental flag `feedback-triggers`): the reads that
//! `triggers.list`, `triggers.get` and `intake.*` answer from, pause, resume, cancel and settle over the same
//! stores (#454), and the poller with the stages after it. Off unless the flag is on, the daemon may
//! write its store and callers sign in with a token.

use std::rc::Rc;

use orrery_auth::EngineSource;
use orrery_auth::bootstrap::AuthDirectory;
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_base::Result;
use orrery_control::admission_retry::AdmissionRetryModel;
use orrery_core::features::feature_enabled;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_server::TriggerSources;
use orrery_store::{
    FileFeedbackBindingStore, JsonlDurableInboxOptions, ProtectedIntakePayloadStore, jsonl_intake_journal,
};
use orrery_triggers::feedback_control::{EngineRuns, FeedbackControl, FeedbackControlWiring, feedback_control};
use orrery_triggers::feedback_pipeline::{FeedbackTriggers, FeedbackTriggersWiring, start_feedback_triggers};
use orrery_triggers::feedback_profile::{FeedbackProfileConfigReader, FeedbackProfileRequest, WorkspaceProfileCheck};
use orrery_triggers::feedback_reads::{FeedbackReads, FeedbackReadsWiring};

use crate::bootstrap::App;
use crate::config_file::LoadedConfig;

/// The trigger reads (#2152), over the stores the pipeline writes, only where it runs. Reads only; the
/// poller and the pipeline fill in health and changes once they start.
pub fn reads(app: &App, loaded: &LoadedConfig, workspace_id: &str) -> Option<FeedbackReads> {
    if !feature_enabled("feedback-triggers") {
        return None;
    }
    let store_dir = loaded.store_dir();
    let options = JsonlDurableInboxOptions {
        logger: Some(app.logger.clone()),
        ..JsonlDurableInboxOptions::default()
    };
    Some(FeedbackReads::new(FeedbackReadsWiring {
        bindings: Rc::new(FileFeedbackBindingStore::for_config_dir(&loaded.config_dir)),
        journal: Rc::new(jsonl_intake_journal(&store_dir, options)),
        payloads: Rc::new(ProtectedIntakePayloadStore::new(&store_dir)),
        store_dir,
        workspace_id: workspace_id.to_owned(),
    }))
}

/// Pause, resume, cancel and settle over the same stores as `reads`. Settling works once the pipeline runs.
pub fn control(app: &App, loaded: &LoadedConfig, auth_dir: &AuthDirectory, reads: &FeedbackReads) -> FeedbackControl {
    feedback_control(FeedbackControlWiring {
        workspace_id: reads.workspace_id().to_owned(),
        bindings: Rc::new(FileFeedbackBindingStore::for_config_dir(&loaded.config_dir)),
        credentials: auth_dir.credentials.clone(),
        runs: Rc::new(EngineRuns(app.orchestrator.clone())),
        reads: reads.clone(),
        clock: None,
        confirm_ms: None,
    })
}

/// What the triggers' methods answer from.
pub fn sources(reads: &FeedbackReads, control: &FeedbackControl) -> TriggerSources {
    TriggerSources {
        reads: Some(reads.source()),
        intake: Some(reads.intake()),
        control: Some(control.source.clone()),
    }
}

/// What the triggers use of the daemon that `serve` has composed.
pub struct TriggerParts<'a> {
    pub loaded: &'a LoadedConfig,
    pub auth_dir: &'a AuthDirectory,
    pub engine: Rc<EngineSource>,
    pub workspace_id: &'a str,
    /// What admits a trigger's run; without it only the intake runs.
    pub admissions: Option<Rc<AdmissionRetryModel>>,
    pub reads: Option<FeedbackReads>,
    pub control: Option<FeedbackControl>,
    /// The configuration as it reads now, for the profile a binding was enrolled with.
    pub configuration: FeedbackProfileConfigReader,
}

/// Start the intake poller and the stages after it (batching, dispatch, recovery, publication), which
/// hold no lease and do nothing while no repository is enrolled. A push needs
/// `feedbackTriggers.verifyIsolation` set: the host is asked once here for sealed verify.
pub async fn start(app: &App, parts: TriggerParts<'_>) -> Result<Option<FeedbackTriggers>> {
    let TriggerParts { loaded, auth_dir, .. } = parts;
    let generations = app.generations.clone();
    let profile = WorkspaceProfileCheck::new(parts.configuration);
    start_feedback_triggers(FeedbackTriggersWiring {
        config_dir: loaded.config_dir.clone(),
        store_dir: loaded.store_dir(),
        workspace_id: parts.workspace_id.to_owned(),
        config: Rc::new(move || Rc::new(generations.current().snapshot.config.clone())),
        credentials: auth_dir.credentials.clone(),
        audit: Some(auth_dir.audit.clone()),
        leases: app.orchestrator.stores().leases.clone(),
        holder: app.holder.clone(),
        logger: app.logger.clone(),
        orchestrator: app.orchestrator.clone(),
        admissions: parts.admissions.map(|admissions| admissions as _),
        authorizer: Authorizer::new(AuthorizerOptions {
            audit: Some(auth_dir.audit.clone()),
            ..AuthorizerOptions::new(parts.engine, auth_dir.ownership.clone())
        }),
        // Recomputed from the configuration as it reads now; a profile it refuses is not current.
        profile_digest: Rc::new(move |binding| {
            let (profile, request) = (profile.clone(), FeedbackProfileRequest::from(binding));
            Box::pin(async move { Ok(profile.profile_digest(&request).await.ok()) })
        }),
        control: parts.control,
        reads: parts.reads,
        sealed_verify_host: None,
    })
    .await
}
