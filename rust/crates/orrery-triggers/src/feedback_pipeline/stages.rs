//! What each stage asks of the daemon around it: the provider's current answers for a binding's
//! repository, the profile and principal as they are now, admission and recovery in process.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::feedback_secret::FeedbackSecretUse;
use orrery_auth::principal::FeedbackSecretPurpose;
use orrery_base::{Clock, ErrorCode, JsonObject, Logger, OrreryError, Promise, Result, node_path, system_clock};
use orrery_core::workflow::workflow_revision;
use orrery_model::{
    FeedbackBatch, FeedbackBatchEvent, FeedbackBinding, FeedbackBindingState, FeedbackDispatchIntent, FeedbackEvent,
    FeedbackEventKind, FeedbackEventState, FeedbackLaneKey, FeedbackProvider, FeedbackReasonCode, FeedbackReviewState,
};
use orrery_store::{
    DurableInbox as _, EffectOutbox, FeedbackEffectOutbox, FeedbackEffectRecord, FeedbackLaneStore, FeedbackLaneWriter,
    InboxFence, InboxFenceOptions, IntakeEntry, IntakeJournal, IntakeQuery, JsonlDurableInbox, with_ownership,
};

use super::publishing::{FeedbackBatchRuns, Publisher};
use super::{FeedbackPipelineWiring, FeedbackStages, Tenure};
use crate::batcher::{
    FeedbackBatcher, FeedbackBatcherDeps, FeedbackBatcherHost, FeedbackIntakeSource, FeedbackRevalidation,
};
use crate::dispatcher::{
    FeedbackAdmissionAnswer, FeedbackDispatchBoundary, FeedbackDispatcher, FeedbackDispatcherDeps,
    FeedbackDispatcherHost, FeedbackPullRequestNow,
};
use crate::feedback_files::{feedback_lane_store, feedback_outbox_inbox};
use crate::feedback_intake::{feedback_github_token, pull_request_facts};
use crate::github::{GITHUB_API_URL, GitHubReadClient, GitHubRequestScope, GitHubToken, GitHubTransportOptions};
use crate::publish::publishing_sweep::{FeedbackPublishingDeps, FeedbackPublishingSweep};
use crate::recovery::{
    FEEDBACK_RECOVERY_LIMIT, FeedbackRecoveryDeps, FeedbackRecoveryHost, FeedbackRecoverySweep, FeedbackRunState,
};
use crate::router::{FeedbackPullRequestFacts, feedback_pull_request_ineligibility};
use crate::trigger_admission::{TriggerAdmission, TriggerAuthorities};
use crate::trigger_principal::resolve_trigger_principal;
use crate::trigger_publication::TriggerPublicationRuns;
use crate::trigger_recovery::TriggerRecovery;

/// The wiring, with everything it may leave out filled in.
pub(super) struct Wired {
    pub wiring: FeedbackPipelineWiring,
    pub logger: Rc<dyn Logger>,
    pub clock: Rc<dyn Clock>,
    pub base_url: String,
    pub lanes: Rc<FeedbackLaneStore>,
    inbox: Rc<JsonlDurableInbox<FeedbackEffectRecord>>,
    pub outbox: FeedbackEffectOutbox,
    pub runs: Rc<dyn FeedbackBatchRuns>,
    pub scratch_root: String,
    admission: TriggerAdmission,
    recovery: TriggerRecovery,
}

fn stale(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RevisionStale, message)
}

/// The latest observation of each event of a repository, by its id.
async fn events_by_id(journal: &dyn IntakeJournal, repository_id: i64) -> Result<HashMap<String, FeedbackEvent>> {
    let entries = journal.events(repository_id, IntakeQuery::default()).await?;
    let by_id = entries
        .into_iter()
        .map(|entry| (entry.event.event_id.clone(), entry.event));
    Ok(by_id.collect())
}

/// The events a batch sealed, in its order.
pub(super) async fn batch_events(journal: &dyn IntakeJournal, batch: &FeedbackBatch) -> Result<Vec<FeedbackEvent>> {
    let by_id = events_by_id(journal, batch.lane.repository_id).await?;
    let event = |sealed: &FeedbackBatchEvent| {
        by_id.get(&sealed.event_id).cloned().ok_or_else(|| {
            let message = format!("batch {} names an event the journal lacks", batch.batch_id);
            OrreryError::new(ErrorCode::InboxInvalid, message)
        })
    };
    batch.events.iter().map(event).collect()
}

impl Wired {
    pub fn new(wiring: FeedbackPipelineWiring) -> Self {
        let options = &wiring.options;
        let component = JsonObject::from_iter([("component".to_owned(), "feedback-pipeline".into())]);
        let inbox = feedback_outbox_inbox(&wiring.store_dir);
        let authorities = TriggerAuthorities {
            workspace_id: wiring.workspace_id.clone(),
            credentials: wiring.credentials.clone(),
            bindings: wiring.bindings.clone(),
            authorizer: wiring.authorizer.clone(),
        };
        Wired {
            logger: wiring.logger.child(component),
            clock: options.clock.clone().unwrap_or_else(system_clock),
            base_url: options.base_url.clone().unwrap_or_else(|| GITHUB_API_URL.to_owned()),
            lanes: match &options.lanes {
                Some(lanes) => lanes.clone(),
                None => Rc::new(feedback_lane_store(&wiring.store_dir)),
            },
            outbox: match &options.outbox {
                Some(outbox) => outbox.clone(),
                None => EffectOutbox::new(inbox.clone()),
            },
            inbox,
            runs: options.runs.clone().unwrap_or_else(|| {
                Rc::new(TriggerPublicationRuns {
                    orchestrator: wiring.orchestrator.clone(),
                })
            }),
            scratch_root: node_path::join(&[&wiring.store_dir, "private-execution", "feedback-scratch"]),
            admission: TriggerAdmission {
                authorities: authorities.clone(),
                admissions: wiring.admissions.clone(),
            },
            recovery: TriggerRecovery {
                authorities,
                admissions: wiring.admissions.clone(),
                orchestrator: wiring.orchestrator.clone(),
                new_admission: Rc::new(|| Ok(())),
                clock: system_clock(),
            },
            wiring,
        }
    }

    /// The binding of one repository in this workspace, as stored now.
    pub async fn binding_of(&self, repository_id: i64) -> Result<Option<FeedbackBinding>> {
        let ours = |binding: &FeedbackBinding| {
            binding.workspace_id == self.wiring.workspace_id
                && binding.provider == FeedbackProvider::Github
                && binding.repository_id == repository_id
        };
        Ok(self.wiring.bindings.list().await?.into_iter().find(ours))
    }

    /// The binding's token for `purpose`, read per request for its trigger principal.
    pub fn token(&self, binding: &FeedbackBinding, purpose: FeedbackSecretPurpose) -> Result<GitHubToken> {
        let Some(principal) = &binding.principal else {
            return Err(stale("the binding names no trigger principal"));
        };
        let secret = match purpose {
            FeedbackSecretPurpose::Source => &binding.source_secret,
            FeedbackSecretPurpose::Publisher => &binding.publish_secret,
        };
        let use_ = FeedbackSecretUse {
            principal_id: principal.id.clone(),
            secret: secret.clone(),
            purpose,
        };
        Ok(feedback_github_token(self.wiring.secrets.clone(), use_))
    }

    /// A transport that sends `token` to one repository only.
    pub fn transport(&self, repository_id: i64, token: GitHubToken) -> GitHubTransportOptions {
        GitHubTransportOptions {
            base_url: Some(self.base_url.clone()),
            fetch: self.wiring.options.fetch.clone(),
            scope: Some(GitHubRequestScope { repository_id }),
            ..GitHubTransportOptions::new(token)
        }
    }

    /// A reader for the binding's repository with its token for `purpose`.
    pub fn reader(&self, binding: &FeedbackBinding, purpose: FeedbackSecretPurpose) -> Result<GitHubReadClient> {
        GitHubReadClient::new(self.transport(binding.repository_id, self.token(binding, purpose)?))
    }

    pub async fn facts(&self, binding: &FeedbackBinding, pr_number: i64) -> Result<FeedbackPullRequestFacts> {
        let read = self.reader(binding, FeedbackSecretPurpose::Source)?;
        // Both to their end, whatever the other answers: each reads the token, which is audited.
        let (pr, repository) = tokio::join!(
            read.pull_request(binding.repository_id, pr_number, None),
            read.repository(binding.repository_id, None),
        );
        Ok(pull_request_facts(&pr?, &repository?))
    }

    async fn is_profile_current(&self, binding: &FeedbackBinding) -> Result<bool> {
        let digest = (self.wiring.profile_digest)(binding).await?;
        Ok(digest.as_ref() == Some(&binding.profile_digest))
    }

    async fn suspend_binding(&self, binding: &FeedbackBinding, reason: FeedbackReasonCode) -> Result<()> {
        let suspended = move |binding| FeedbackBinding {
            state: FeedbackBindingState::Suspended,
            reason: Some(reason),
            ..binding
        };
        let bindings = &self.wiring.bindings;
        bindings
            .update(&binding.binding_id, binding.revision, suspended)
            .await?;
        Ok(())
    }

    /// The stages that write under `tenure`, with its lane fence.
    pub fn stages(self: &Rc<Self>, tenure: &Rc<Tenure>, fence: i64) -> FeedbackStages {
        let writer = self.lane_writer(tenure, fence);
        let batcher = FeedbackBatcher::new(FeedbackBatcherDeps {
            lanes: self.lanes.clone(),
            intake: self.clone(),
            bindings: self.wiring.bindings.clone(),
            clock: self.clock.clone(),
            writer: writer.clone(),
            host: self.clone(),
        });
        let dispatcher = FeedbackDispatcher::new(FeedbackDispatcherDeps {
            lanes: self.lanes.clone(),
            clock: self.clock.clone(),
            writer: writer.clone(),
            bindings: self.wiring.bindings.clone(),
            host: self.clone(),
        });
        let recovery = FeedbackRecoverySweep::new(FeedbackRecoveryDeps {
            lanes: self.lanes.clone(),
            clock: self.clock.clone(),
            writer: writer.clone(),
            limit: FEEDBACK_RECOVERY_LIMIT,
            host: self.clone(),
        });
        let runs = self.runs.clone();
        let publishing = FeedbackPublishingSweep::new(FeedbackPublishingDeps {
            lanes: self.lanes.clone(),
            clock: self.clock.clone(),
            writer: writer.clone(),
            publication: Rc::new(Publisher {
                wired: self.clone(),
                tenure: tenure.clone(),
            }),
            run_end: Rc::new(move |intent| {
                let runs = runs.clone();
                Box::pin(async move { runs.run_end(&intent).await })
            }),
            limit: FEEDBACK_RECOVERY_LIMIT as usize,
        });
        FeedbackStages {
            batcher,
            dispatcher,
            recovery,
            publishing,
            writer,
        }
    }

    /// Every lane write of a tenure, inside the lease store's exclusion.
    fn lane_writer(&self, tenure: &Rc<Tenure>, fence: i64) -> FeedbackLaneWriter {
        let (leases, tenure) = (self.wiring.leases.clone(), tenure.clone());
        FeedbackLaneWriter {
            fence,
            guard: Some(Rc::new(move |write| {
                let (leases, tenure) = (leases.clone(), tenure.clone());
                Box::pin(async move {
                    tenure.check()?;
                    leases.with_ownership(&tenure.held.lease(), write).await
                })
            })),
        }
    }

    /// The tenure's fence of the outbox `outbox_id`: taken once, by the first that asks for it, and
    /// forgotten when taking it failed.
    pub async fn outbox_fence(self: &Rc<Self>, tenure: &Rc<Tenure>, outbox_id: &str) -> Result<InboxFence> {
        tenure.check()?;
        let known = tenure.outbox_fences.borrow().get(outbox_id).cloned();
        let taken = known.unwrap_or_else(|| {
            let (wired, taking, id) = (self.clone(), tenure.clone(), outbox_id.to_owned());
            let taken = Promise::spawn(async move {
                let fence = wired.take_outbox_fence(&taking, &id).await;
                if fence.is_err() {
                    taking.outbox_fences.borrow_mut().remove(&id);
                }
                fence
            });
            tenure
                .outbox_fences
                .borrow_mut()
                .insert(outbox_id.to_owned(), taken.clone());
            taken
        });
        taken.await
    }

    async fn take_outbox_fence(&self, tenure: &Rc<Tenure>, outbox_id: &str) -> Result<InboxFence> {
        let guarded = tenure.clone();
        let options = InboxFenceOptions {
            guard: Some(Rc::new(move || {
                let checked = guarded.check();
                Box::pin(async move { checked })
            })),
            ..InboxFenceOptions::default()
        };
        let FeedbackPipelineWiring { leases, holder, .. } = &self.wiring;
        with_ownership(&**leases, &tenure.held.lease(), async || {
            self.inbox.acquire_fence(outbox_id, holder, options).await
        })
        .await
    }
}

#[async_trait(?Send)]
impl FeedbackIntakeSource for Wired {
    async fn pending(&self, repository_id: i64, consumer: &str) -> Result<Vec<IntakeEntry>> {
        self.wiring.journal.pending(repository_id, consumer, None).await
    }

    async fn advance(&self, repository_id: i64, consumer: &str, seq: i64) -> Result<()> {
        self.wiring.intake.advance_cursor(repository_id, consumer, seq).await
    }
}

#[async_trait(?Send)]
impl FeedbackBatcherHost for Wired {
    async fn revalidate(
        &self,
        binding: &FeedbackBinding,
        key: &FeedbackLaneKey,
        pending: &[String],
    ) -> Result<FeedbackRevalidation> {
        let pr = self.facts(binding, key.pr_number).await?;
        if let Some(reason) = feedback_pull_request_ineligibility(binding, &pr) {
            return Ok(FeedbackRevalidation::Ineligible(reason));
        }
        let read = self.reader(binding, FeedbackSecretPurpose::Source)?;
        let reviews = read
            .reviews(binding.repository_id, key.pr_number, Default::default())
            .await?;
        // Not read in full: nothing can be said about what is gone, so nothing seals.
        if !reviews.complete {
            return Err(stale("the reviews were not read in full"));
        }
        let standing = reviews
            .items
            .iter()
            .filter(|r| r.state != FeedbackReviewState::Dismissed);
        let live: HashSet<i64> = standing.map(|review| review.id).collect();
        let all = events_by_id(&*self.wiring.journal, binding.repository_id).await?;
        // The latest pending event of each item, where its first one was.
        let mut current = IndexMap::new();
        for id in pending {
            let Some(event) = all.get(id).filter(|event| event.state == FeedbackEventState::Accepted) else {
                continue;
            };
            if event.kind == FeedbackEventKind::Review && !live.contains(&event.native_id) {
                continue;
            }
            current.insert((event.kind, event.native_id), event);
        }
        let head = read.pull_request(binding.repository_id, key.pr_number, None).await?;
        let events = current.into_values().map(|event| FeedbackBatchEvent {
            event_id: event.event_id.clone(),
            kind: event.kind,
            native_id: event.native_id,
            content_digest: event.content_digest.clone(),
        });
        Ok(FeedbackRevalidation::Eligible {
            head_sha: head.head.sha,
            events: events.collect(),
        })
    }

    async fn profile_current(&self, binding: &FeedbackBinding) -> Result<bool> {
        self.is_profile_current(binding).await
    }

    async fn suspend(&self, binding: &FeedbackBinding, reason: FeedbackReasonCode) -> Result<()> {
        self.suspend_binding(binding, reason).await
    }
}

#[async_trait(?Send)]
impl FeedbackDispatcherHost for Wired {
    async fn pull_request(&self, binding: &FeedbackBinding, key: &FeedbackLaneKey) -> Result<FeedbackPullRequestNow> {
        let pr = self.facts(binding, key.pr_number).await?;
        if let Some(reason) = feedback_pull_request_ineligibility(binding, &pr) {
            return Ok(FeedbackPullRequestNow::Ineligible(reason));
        }
        let read = self.reader(binding, FeedbackSecretPurpose::Source)?;
        let head = read.pull_request(binding.repository_id, key.pr_number, None).await?;
        Ok(FeedbackPullRequestNow::Eligible {
            head_sha: head.head.sha,
            head_branch: pr.head_branch,
        })
    }

    async fn principal_current(&self, binding: &FeedbackBinding) -> Result<bool> {
        Ok(resolve_trigger_principal(&self.wiring.credentials, binding).is_some())
    }

    async fn profile_current(&self, binding: &FeedbackBinding) -> Result<bool> {
        self.is_profile_current(binding).await
    }

    async fn workflow_revision(&self, binding: &FeedbackBinding) -> Result<Option<String>> {
        let mut workflows = self.wiring.orchestrator.workflows.list();
        let definition = workflows.find(|workflow| workflow.id == binding.workflow_id);
        Ok(definition.map(|definition| workflow_revision(definition)))
    }

    async fn suspend(&self, binding: &FeedbackBinding, reason: FeedbackReasonCode) -> Result<()> {
        self.suspend_binding(binding, reason).await
    }

    async fn lookup(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        self.admission.lookup(binding, intent).await
    }

    async fn admit(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
        boundary: FeedbackDispatchBoundary,
    ) -> Result<FeedbackAdmissionAnswer> {
        self.admission.admit(binding, intent, &boundary).await
    }
}

#[async_trait(?Send)]
impl FeedbackRecoveryHost for Wired {
    async fn binding(&self, key: &FeedbackLaneKey) -> Result<Option<FeedbackBinding>> {
        if key.workspace_id != self.wiring.workspace_id {
            return Ok(None);
        }
        self.binding_of(key.repository_id).await
    }

    async fn inspect(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        self.recovery.inspect(binding, intent).await
    }

    async fn fence(
        &self,
        binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        self.recovery.fence(binding, intent).await
    }

    async fn run_state(&self, binding: &FeedbackBinding, intent: &FeedbackDispatchIntent) -> Result<FeedbackRunState> {
        Ok(self.recovery.run_state(binding, intent).await)
    }
}
