//! What `orrery serve` starts with the flag on (#1852, #2152): the intake poller and, beside it on
//! the same token service, journal and binding store, the stages after intake.

use std::rc::Rc;

use orrery_auth::audit::AuditSink;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::guard::Authorizer;
use orrery_base::{Logger, Result, json, node_path};
use orrery_engine::orchestrator::Orchestrator;
use orrery_model::features::feature_enabled;
use orrery_model::{OrreryConfig, WorkspaceProviderConfig};
use orrery_store::{
    FileFeedbackBindingStore, IntakeJournal, IntakePayloadStore, JsonlDurableInboxOptions, LeaseStore,
    ProtectedIntakePayloadStore, jsonl_intake_journal,
};

use super::{
    FeedbackPipeline, FeedbackPipelineOptions, FeedbackPipelineWiring, FeedbackProfileDigest, create_feedback_pipeline,
};
use crate::feedback_control::FeedbackControl;
use crate::feedback_intake::{FeedbackIntakeWiring, create_feedback_intake};
use crate::feedback_reads::FeedbackReads;
use crate::feedback_sealed_verify::{
    FeedbackSealedVerify, FeedbackSealedVerifyHost, SystemSealedVerifyHost, feedback_sealed_verify,
};
use crate::github::FeedbackIntakePoller;
use crate::trigger_admission::TriggerAdmissions;
use crate::triggers_model::TriggerChangeListener;

#[derive(Clone)]
pub struct FeedbackTriggersWiring {
    pub config_dir: String,
    pub store_dir: String,
    pub workspace_id: String,
    /// The configuration in effect now.
    pub config: Rc<dyn Fn() -> Rc<OrreryConfig>>,
    pub credentials: Rc<CredentialStore>,
    pub audit: Option<Rc<dyn AuditSink>>,
    pub leases: Rc<dyn LeaseStore>,
    pub holder: String,
    pub logger: Rc<dyn Logger>,
    pub orchestrator: Rc<Orchestrator>,
    /// The daemon's admission model; without one only intake runs.
    pub admissions: Option<Rc<dyn TriggerAdmissions>>,
    pub authorizer: Rc<Authorizer>,
    pub profile_digest: FeedbackProfileDigest,
    /// Given the pipeline's settlement once it exists.
    pub control: Option<FeedbackControl>,
    /// The trigger reads `serve` answers: given the poller's health and the pipeline's changes.
    pub reads: Option<FeedbackReads>,
    /// Tests: the host asked for sealed verify ([`feedback_sealed_verify`]); this system's by default.
    pub sealed_verify_host: Option<Rc<dyn FeedbackSealedVerifyHost>>,
}

/// What [`start_feedback_triggers`] started.
pub struct FeedbackTriggers {
    intake: FeedbackIntakePoller,
    /// Whether this host binds verify inputs, decided once at the start; absent without the pipeline.
    pub sealed_verify: Option<FeedbackSealedVerify>,
    /// The stages after intake (tests read the source they give the run's nodes).
    pub pipeline: Option<FeedbackPipeline>,
}

impl FeedbackTriggers {
    /// Stop the stages and then the poller, whose lease their running cycle writes under.
    pub async fn close(&self) {
        if let Some(pipeline) = &self.pipeline {
            pipeline.close().await;
        }
        self.intake.close().await;
    }
}

/// Start the intake poller and the stages after it; `None` with the flag off.
///
/// With `feedbackTriggers.verifyIsolation` set, the host is asked once, here, for sealed verify
/// ([`feedback_sealed_verify`]): available, the stages give it to verify as `verify_isolation`;
/// unavailable, they run without it, as with the setting absent, and the reason is logged.
pub async fn start_feedback_triggers(wiring: FeedbackTriggersWiring) -> Result<Option<FeedbackTriggers>> {
    if !feature_enabled("feedback-triggers") {
        return Ok(None);
    }
    let store = Rc::new(FileFeedbackBindingStore::for_config_dir(&wiring.config_dir));
    let options = JsonlDurableInboxOptions {
        logger: Some(wiring.logger.clone()),
        ..JsonlDurableInboxOptions::default()
    };
    let journal: Rc<dyn IntakeJournal> = Rc::new(jsonl_intake_journal(&wiring.store_dir, options));
    let payloads: Rc<dyn IntakePayloadStore> = Rc::new(ProtectedIntakePayloadStore::new(&wiring.store_dir));
    let mut polled = FeedbackIntakeWiring {
        config_dir: wiring.config_dir.clone(),
        store_dir: wiring.store_dir.clone(),
        workspace_id: wiring.workspace_id.clone(),
        config: wiring.config.clone(),
        credentials: wiring.credentials.clone(),
        audit: wiring.audit.clone(),
        leases: wiring.leases.clone(),
        holder: wiring.holder.clone(),
        logger: wiring.logger.clone(),
        enabled: None,
        store: Some(store.clone()),
        secrets: None,
        base_url: None,
        fetch: None,
        own_effects: None,
        now: None,
        journal: Some(journal.clone()),
        payloads: Some(payloads.clone()),
    };
    let secrets = polled.configured_secrets();
    polled.secrets = Some(secrets.clone());
    let Some(intake) = create_feedback_intake(&polled) else {
        return Ok(None);
    };
    let (mut sealed_verify, mut pipeline) = (None, None);
    if let Some(admissions) = &wiring.admissions {
        let asked = match &wiring.sealed_verify_host {
            Some(host) => host.clone(),
            None => Rc::new(SystemSealedVerifyHost),
        };
        let config = (wiring.config)();
        let (sealed, isolation) = feedback_sealed_verify(config.feedback_triggers.as_ref(), &*asked).await;
        log_sealed_verify(&*wiring.logger, &sealed);
        let changed = wiring
            .reads
            .clone()
            .map(|reads| -> TriggerChangeListener { Rc::new(move |change| reads.changed(change)) });
        pipeline = create_feedback_pipeline(FeedbackPipelineWiring {
            store_dir: wiring.store_dir.clone(),
            workspace_id: wiring.workspace_id.clone(),
            orchestrator: wiring.orchestrator.clone(),
            admissions: admissions.clone(),
            authorizer: wiring.authorizer.clone(),
            credentials: wiring.credentials.clone(),
            bindings: store,
            intake: intake.clone(),
            journal,
            payloads,
            secrets,
            catalog: wiring.config.clone(),
            profile_digest: wiring.profile_digest.clone(),
            auth_dir: node_path::join(&[&wiring.config_dir, "auth"]),
            workspace_repo: workspace_repo(&wiring),
            leases: wiring.leases.clone(),
            holder: wiring.holder.clone(),
            logger: wiring.logger.clone(),
            options: FeedbackPipelineOptions {
                changed,
                verify_isolation: isolation.map(Rc::new),
                ..FeedbackPipelineOptions::default()
            },
        });
        sealed_verify = Some(sealed);
    }
    if let Some(reads) = &wiring.reads {
        let polling = intake.clone();
        reads.attach_health(Rc::new(move || polling.health()));
    }
    if let (Some(control), Some(pipeline)) = (&wiring.control, &pipeline) {
        control.attach_settle(pipeline);
    }
    intake.start();
    if let Some(pipeline) = &pipeline {
        pipeline.start();
    }
    Ok(Some(FeedbackTriggers {
        intake,
        sealed_verify,
        pipeline,
    }))
}

/// The repository of a git worktree workspace, as the configuration has it now.
fn workspace_repo(wiring: &FeedbackTriggersWiring) -> Rc<dyn Fn() -> Option<String>> {
    let (config, config_dir) = (wiring.config.clone(), wiring.config_dir.clone());
    Rc::new(move || match &config().workspace {
        WorkspaceProviderConfig::GitWorktree(git) => Some(node_path::resolve(&[&config_dir, &git.repo])),
        WorkspaceProviderConfig::Local(_) | WorkspaceProviderConfig::Kepler(_) => None,
    })
}

fn log_sealed_verify(logger: &dyn Logger, sealed: &FeedbackSealedVerify) {
    match sealed {
        FeedbackSealedVerify::Absent => {}
        FeedbackSealedVerify::Available {
            toolchain,
            scratch,
            bubblewrap,
            version,
        } => {
            let mut fields = json!({ "bubblewrap": bubblewrap, "version": version, "toolchain": toolchain });
            if !scratch.is_empty() {
                fields["scratch"] = json!(scratch);
            }
            logger.info(
                "feedback triggers: sealed verify is available; verify inputs are bound on this host",
                fields,
            );
        }
        FeedbackSealedVerify::Unavailable { toolchain, reason, .. } => logger.warn(
            "feedback triggers: sealed verify is set but this host does not offer it; verify evidence stays \
             provisional and every push is held (verify-provisional)",
            json!({ "reason": reason, "toolchain": toolchain }),
        ),
    }
}
