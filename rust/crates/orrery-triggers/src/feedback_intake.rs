//! Feedback triggers' intake in the daemon (#451; #1852, experimental flag `feedback-triggers`):
//! `orrery serve` starts the poller (`github::poller`) only with the flag on, only when it may write
//! its store and has an auth directory, and closes it on shutdown.
//!
//! - **Sources** are the workspace's GitHub bindings in the binding store (`auth/feedback-bindings.json`,
//!   written by `orrery triggers`). The poller reads them each cycle. It enables an enrolling binding
//!   once its baseline is complete and suspends one with a reason. Both writes name the revision it
//!   read, so a change a person made in between wins (`REVISION_STALE`).
//! - **The token** is the binding's source secret, read for the binding's own trigger principal with
//!   purpose `feedback-source` (`feedback_secret_token`): per request, with the transport's canonical
//!   endpoint as the destination, and the transport scoped to the binding's repository. A binding
//!   without a principal, or a principal without the grant, is blocked with
//!   `source-secret-unavailable` before any request.
//! - **Routing** before anything is journaled `accepted`: `route_feedback_event` on the binding as it
//!   is now, the pull request's facts from the same scan, and Orrery's own effects. Until the effect
//!   outbox is wired here (`own_effects`), no comment id is known to be Orrery's; that is safe in v1
//!   only because conversation comments, the one kind Orrery posts, are not read (`issue_comments`
//!   off) and the router never accepts them. A binding the store no longer has, or at another
//!   revision, suppresses (`binding-disabled`).
//! - **Storage:** the intake journal under `<store>/intake` and payloads under
//!   `<store>/intake-payloads`, the same on every store backend.
//!
//! From packages/cli/src/feedback-intake.ts, without `startFeedbackIntake`: the daemon starts the
//! poller beside the stages after it (`feedback_pipeline`).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::AuditSink;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::feedback_secret::{
    FeedbackSecretUse, FeedbackSecrets, FeedbackSecretsOptions, FeedbackTokenHandoff, feedback_secret_token,
    feedback_secrets,
};
use orrery_auth::principal::FeedbackSecretPurpose;
use orrery_base::{JsonObject, LocalBoxFuture, Logger, OrreryError, Result, iso_from_ms};
use orrery_fetch::Fetch;
use orrery_js::date;
use orrery_model::features::feature_enabled;
use orrery_model::{
    FeedbackBinding, FeedbackBindingBaseline, FeedbackBindingState, FeedbackEvent, FeedbackEventKind,
    FeedbackEventState, FeedbackProvider, FeedbackReasonCode, OrreryConfig,
};
use orrery_store::{
    FileFeedbackBindingStore, IntakeBaselineView, IntakeJournal, IntakePayloadStore, JsonlDurableInboxOptions,
    LeaseStore, ProtectedIntakePayloadStore, jsonl_intake_journal,
};
use orrery_sys::crypto;

use crate::github::{
    FeedbackIntakePoller, FeedbackIntakePollerOptions, GITHUB_API_URL, GitHubPullRequest, GitHubReadClient,
    GitHubReadClientOptions, GitHubRepository, GitHubRequestScope, GitHubToken, GitHubTransport,
    GitHubTransportOptions, INTAKE_POLL_DEFAULTS, IntakeRoute, IntakeRouteInput, IntakeRouter, IntakeSource,
    IntakeSources, NowMs, RECONCILE_DEFAULTS, SourceReader, SourceToken,
};
use crate::router::{
    FeedbackOwnEffects, FeedbackParentReview, FeedbackPullRequestFacts, FeedbackRouteInput, route_feedback_event,
};

#[cfg(test)]
mod tests;

/// Reads Orrery's own effects on a repository, by its id.
pub type ReadOwnEffects = Rc<dyn Fn(i64) -> LocalBoxFuture<'static, Result<FeedbackOwnEffects>>>;

#[derive(Clone)]
pub struct FeedbackIntakeWiring {
    pub config_dir: String,
    pub store_dir: String,
    pub workspace_id: String,
    /// The configuration in effect now (secrets and hosts).
    pub config: Rc<dyn Fn() -> Rc<OrreryConfig>>,
    pub credentials: Rc<CredentialStore>,
    pub audit: Option<Rc<dyn AuditSink>>,
    pub leases: Rc<dyn LeaseStore>,
    pub holder: String,
    pub logger: Rc<dyn Logger>,
    /// Defaults to the `feedback-triggers` flag.
    pub enabled: Option<Rc<dyn Fn() -> bool>>,
    /// The daemon's binding store and token service, when it has them; else made here.
    pub store: Option<Rc<FileFeedbackBindingStore>>,
    pub secrets: Option<Rc<dyn FeedbackSecrets>>,
    /// Tests: another API URL, and what sends the requests.
    pub base_url: Option<String>,
    pub fetch: Option<Rc<dyn Fetch>>,
    /// Orrery's own effects on a repository (the effect outbox). None known when absent; see above.
    pub own_effects: Option<ReadOwnEffects>,
    /// Tests: the poller's clock, for when a source is due.
    pub now: Option<NowMs>,
    /// The journal and payload store over `store_dir`, when the daemon has them; else made here.
    pub journal: Option<Rc<dyn IntakeJournal>>,
    pub payloads: Option<Rc<dyn IntakePayloadStore>>,
}

impl FeedbackIntakeWiring {
    /// The tokens of the configured catalog, for the principals of the credential store.
    pub fn configured_secrets(&self) -> Rc<dyn FeedbackSecrets> {
        let (catalog, hosts, credentials) = (self.config.clone(), self.config.clone(), self.credentials.clone());
        feedback_secrets(FeedbackSecretsOptions {
            secrets: Rc::new(move || catalog().secrets.clone()),
            host: Rc::new(move |id| hosts().hosts.iter().find(|host| host.id() == id).cloned()),
            principals: Rc::new(move |id| credentials.current_for_principal(id)),
            read: None,
            audit: self.audit.clone(),
            enabled: None,
        })
    }
}

/// The token reader of a GitHub transport over a feedback trigger's secret: `feedback_secret_token`,
/// told of each request the transport is about to send.
pub fn feedback_github_token(secrets: Rc<dyn FeedbackSecrets>, use_: FeedbackSecretUse) -> GitHubToken {
    let token = feedback_secret_token(secrets, use_);
    Rc::new(move |request| {
        token(FeedbackTokenHandoff {
            endpoint: request.endpoint,
            url: request.url,
        })
    })
}

/// The intake poller, built and not started; `None` when the flag is off.
pub fn create_feedback_intake(wiring: &FeedbackIntakeWiring) -> Option<FeedbackIntakePoller> {
    let enabled = match &wiring.enabled {
        Some(enabled) => enabled(),
        None => feature_enabled("feedback-triggers"),
    };
    if !enabled {
        return None;
    }
    let store = wiring.store.clone();
    let store = store.unwrap_or_else(|| Rc::new(FileFeedbackBindingStore::for_config_dir(&wiring.config_dir)));
    let secrets = wiring.secrets.clone().unwrap_or_else(|| wiring.configured_secrets());
    let journal = wiring.journal.clone().unwrap_or_else(|| {
        let options = JsonlDurableInboxOptions {
            logger: Some(wiring.logger.clone()),
            ..JsonlDurableInboxOptions::default()
        };
        Rc::new(jsonl_intake_journal(&wiring.store_dir, options))
    });
    let payloads = wiring.payloads.clone();
    let payloads = payloads.unwrap_or_else(|| Rc::new(ProtectedIntakePayloadStore::new(&wiring.store_dir)));
    let (routed, own_effects) = (store.clone(), wiring.own_effects.clone());
    let component = JsonObject::from_iter([("component".to_owned(), "feedback-intake".into())]);
    Some(FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        sources: binding_sources(store.clone(), &wiring.workspace_id),
        journal,
        payloads,
        token: source_token(store, secrets),
        reader: source_reader(wiring),
        route: Rc::new(move |source| binding_router(routed.clone(), source.clone(), own_effects.clone())),
        leases: wiring.leases.clone(),
        holder: wiring.holder.clone(),
        logger: Some(wiring.logger.child(component)),
        timings: INTAKE_POLL_DEFAULTS,
        limits: RECONCILE_DEFAULTS,
        issue_comments: false,
        now: wiring.now.clone().unwrap_or_else(|| Rc::new(date::now)),
        random: Rc::new(crypto::random),
    }))
}

/// The binding's source token, for the binding as it is now: its principal and source secret, at the
/// revision listed.
fn source_token(store: Rc<FileFeedbackBindingStore>, secrets: Rc<dyn FeedbackSecrets>) -> SourceToken {
    Rc::new(move |source| {
        let (store, secrets) = (store.clone(), secrets.clone());
        Box::pin(async move {
            let binding = store.get(&source.binding_id).await?;
            let binding = binding.filter(|binding| binding.revision == source.revision);
            let bound = binding.and_then(|binding| Some((binding.principal?.id, binding.source_secret)));
            let Some((principal_id, secret)) = bound else {
                return Err(OrreryError::plain("no trigger principal for this binding revision"));
            };
            let purpose = FeedbackSecretPurpose::Source;
            let use_ = FeedbackSecretUse {
                principal_id,
                secret,
                purpose,
            };
            Ok(feedback_github_token(secrets, use_))
        })
    })
}

fn source_reader(wiring: &FeedbackIntakeWiring) -> SourceReader {
    let base_url = wiring.base_url.clone().unwrap_or_else(|| GITHUB_API_URL.to_owned());
    let fetch = wiring.fetch.clone();
    Rc::new(move |source, token, etags| {
        let transport = GitHubTransport::new(GitHubTransportOptions {
            base_url: Some(base_url.clone()),
            fetch: fetch.clone(),
            scope: Some(GitHubRequestScope {
                repository_id: source.repository_id,
            }),
            ..GitHubTransportOptions::new(token)
        })?;
        let options = GitHubReadClientOptions {
            etags: Some(etags),
            ..GitHubReadClientOptions::default()
        };
        Ok(Rc::new(GitHubReadClient::on(Rc::new(transport), options)?))
    })
}

/// The engine's router for one source, on the binding as the store has it now and the pull request's
/// facts from the scan. Fails closed: a binding gone or at another revision suppresses.
pub fn binding_router(
    store: Rc<FileFeedbackBindingStore>,
    source: IntakeSource,
    own_effects: Option<ReadOwnEffects>,
) -> IntakeRouter {
    let router = Rc::new(BindingRouter {
        store,
        source,
        own_effects,
    });
    Rc::new(move |input| {
        let router = router.clone();
        Box::pin(async move { router.route(input).await })
    })
}

struct BindingRouter {
    store: Rc<FileFeedbackBindingStore>,
    source: IntakeSource,
    own_effects: Option<ReadOwnEffects>,
}

impl BindingRouter {
    async fn route(&self, input: IntakeRouteInput<'_>) -> Result<IntakeRoute> {
        let IntakeRouteInput {
            observation,
            repository,
            pr,
            parent_review_state,
            ..
        } = input;
        let binding = self.store.get(&self.source.binding_id).await?;
        let Some(binding) = binding.filter(|binding| binding.revision == self.source.revision) else {
            return Ok(IntakeRoute::Suppress(FeedbackReasonCode::BindingDisabled));
        };
        let own_effects = match &self.own_effects {
            Some(read) => read(self.source.repository_id).await?,
            None => FeedbackOwnEffects::default(),
        };
        // What the record will say until routed: it is about to be accepted, or not written. Its id,
        // its place in the journal and when it was seen are not decision inputs.
        let event = FeedbackEvent {
            event_id: String::new(),
            source: observation.source.clone(),
            subject: observation.subject.clone(),
            kind: observation.kind,
            native_id: observation.native_id,
            review_id: observation.review_id,
            review_state: observation.review_state,
            actor: observation.actor.clone(),
            observed_at: iso_from_ms(0),
            observation_seq: 0,
            head_sha: observation.head_sha.clone(),
            content_digest: observation.content_digest.clone(),
            payload_ref: Some("pending".to_owned()),
            state: FeedbackEventState::Accepted,
            reason: observation.reason,
        };
        // An inline comment's review, as this scan read it: the reconciler found it by the comment's
        // own `review_id` among this pull request's reviews, so it is that review on this pull
        // request. Without it the router refuses the comment.
        let comment = observation.kind == FeedbackEventKind::ReviewComment;
        let parent = observation.review_id.zip(parent_review_state).filter(|_| comment);
        let parent_review = parent.map(|(review_id, state)| FeedbackParentReview {
            repository_id: pr.base.repository_id,
            pr_number: pr.number,
            pr_node_id: pr.node_id.clone(),
            review_id,
            state,
        });
        Ok(route_feedback_event(FeedbackRouteInput {
            event: &event,
            binding: &binding,
            pr: &pull_request_facts(pr, repository),
            parent_review: parent_review.as_ref(),
            own_effects: &own_effects,
        }))
    }
}

/// What the router and the batcher ask of a pull request, from the provider's answers about it and
/// its repository.
pub(crate) fn pull_request_facts(pr: &GitHubPullRequest, repository: &GitHubRepository) -> FeedbackPullRequestFacts {
    FeedbackPullRequestFacts {
        repository_id: pr.base.repository_id,
        pr_number: pr.number,
        pr_node_id: pr.node_id.clone(),
        state: pr.state,
        draft: pr.draft,
        head_repository_id: pr.head.repository_id,
        head_branch: pr.head.r#ref.clone(),
        default_branch: repository.default_branch.clone(),
        label_ids: pr.labels.iter().map(|label| label.id).collect(),
    }
}

/// The workspace's GitHub bindings as intake sources.
pub fn binding_sources(store: Rc<FileFeedbackBindingStore>, workspace_id: &str) -> Rc<dyn IntakeSources> {
    Rc::new(BindingSources {
        store,
        workspace_id: workspace_id.to_owned(),
    })
}

struct BindingSources {
    store: Rc<FileFeedbackBindingStore>,
    workspace_id: String,
}

#[async_trait(?Send)]
impl IntakeSources for BindingSources {
    async fn list(&self) -> Result<Vec<IntakeSource>> {
        let mut bindings = self.store.list().await?;
        bindings.retain(|b| b.workspace_id == self.workspace_id && b.provider == FeedbackProvider::Github);
        let source = |b: FeedbackBinding| IntakeSource {
            reviewer_ids: b.reviewers.iter().map(|reviewer| reviewer.id).collect(),
            binding_id: b.binding_id,
            revision: b.revision,
            repository_id: b.repository_id,
            repository_name: b.repository_name,
            state: b.state,
        };
        Ok(bindings.into_iter().map(source).collect())
    }

    async fn enable(&self, source: &IntakeSource, baseline: &IntakeBaselineView) -> Result<()> {
        let baseline = FeedbackBindingBaseline {
            max_pr_number: baseline.baseline.max_pr_number,
            completed_at: baseline.baseline.completed_at.clone(),
        };
        let enabled = |binding: FeedbackBinding| {
            if binding.state != FeedbackBindingState::Enrolling {
                let message = format!("binding {} is no longer enrolling", binding.binding_id);
                return Err(OrreryError::plain(message));
            }
            Ok(FeedbackBinding {
                state: FeedbackBindingState::Enabled,
                baseline: Some(baseline),
                ..binding
            })
        };
        self.store
            .try_update(&source.binding_id, source.revision, enabled)
            .await?;
        Ok(())
    }

    async fn suspend(&self, source: &IntakeSource, reason: FeedbackReasonCode) -> Result<()> {
        let suspended = move |binding| FeedbackBinding {
            state: FeedbackBindingState::Suspended,
            reason: Some(reason),
            ..binding
        };
        self.store
            .update(&source.binding_id, source.revision, suspended)
            .await?;
        Ok(())
    }
}
