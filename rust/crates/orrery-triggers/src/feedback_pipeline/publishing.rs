//! What publication asks of the daemon around it, and where a push may go with which token.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::feedback_secret::{FeedbackSecretRefused, FeedbackSecretRequest, FeedbackSecrets};
use orrery_auth::principal::FeedbackSecretPurpose;
use orrery_base::{ErrorCode, ExecFile, OrreryError, Result, json, node_path};
use orrery_hosts::local_host::read_local_secret;
use orrery_js::{regexp, string};
use orrery_model::secrets::secret_source;
use orrery_model::{FeedbackBatch, FeedbackBinding, FeedbackDispatchIntent, HostSpec};
use orrery_store::{InboxFence, InboxWriteOptions, feedback_effect_key, feedback_outbox_id};

use super::Tenure;
use super::stages::{Wired, batch_events};
use crate::github::{GITHUB_API_URL, GitHubCommentWriter, GitHubReadClient, GitHubToken, feedback_comment_port};
use crate::publish::comment_publisher::{FeedbackCommentPort, FeedbackCommentReviewer};
use crate::publish::gates::FeedbackGateLimits;
use crate::publish::git_publisher::{EffectWriteOptions, spawn_git};
use crate::publish::publication::{
    FeedbackAuthorize, FeedbackOpenEffect, FeedbackPublication, FeedbackPublicationOptions, FeedbackPublicationResult,
    FeedbackPublicationSource, FeedbackPublisher, FeedbackPushPlace, FeedbackRunEnd, FeedbackRunEndStatus,
    FeedbackRunEvidence, FeedbackSettled,
};
use crate::router::FeedbackPullRequestFacts;
use crate::trigger_publication::TriggerPublicationRuns;

/// How a batch's run ended and what it recorded.
#[async_trait(?Send)]
pub trait FeedbackBatchRuns {
    /// `None` while the run has not ended or cannot be read.
    async fn run_end(&self, intent: &FeedbackDispatchIntent) -> Result<Option<FeedbackRunEndStatus>>;
    /// `None`: no outcome was recorded.
    async fn evidence(&self, run_id: &str, batch: &FeedbackBatch) -> Result<Option<FeedbackRunEvidence>>;
}

#[async_trait(?Send)]
impl FeedbackBatchRuns for TriggerPublicationRuns {
    async fn run_end(&self, intent: &FeedbackDispatchIntent) -> Result<Option<FeedbackRunEndStatus>> {
        Ok(TriggerPublicationRuns::run_end(self, intent).await)
    }

    async fn evidence(&self, run_id: &str, batch: &FeedbackBatch) -> Result<Option<FeedbackRunEvidence>> {
        TriggerPublicationRuns::evidence(self, run_id, batch).await
    }
}

/// Puts something around the comment port, as the pipeline built it.
pub type FeedbackCommentObserver = Rc<dyn Fn(Rc<dyn FeedbackCommentPort>) -> Rc<dyn FeedbackCommentPort>>;

/// The git remote the provider API at `endpoint` serves for the repository `repository_name`
/// (`owner/name`), or `None` when none is known: only GitHub's, `https://github.com/…`, for
/// `https://api.github.com`.
pub fn feedback_git_remote(endpoint: &str, repository_name: &str) -> Option<String> {
    let named = endpoint == GITHUB_API_URL && regexp!(r"^[\w.-]+/[\w.-]+$").test(repository_name);
    named.then(|| format!("https://github.com/{repository_name}.git"))
}

/// The publish token git may send to `remote_url` for `binding`, read now: the binding's
/// `feedback-publisher` secret, for its trigger principal, through `feedback_secrets`, so the
/// principal's grant and the catalog are checked again and the secret must be pinned to `endpoint`;
/// and only when `remote_url` is exactly the git remote that endpoint serves for the binding's
/// repository ([`feedback_git_remote`]). `None` for any other remote, a binding with no principal, or
/// a read refused (not granted, not pinned there, not set): the publisher then holds the push. Any
/// other failure is an error, by reason only.
pub async fn feedback_publisher_token(
    secrets: &dyn FeedbackSecrets,
    endpoint: &str,
    binding: &FeedbackBinding,
    remote_url: &str,
) -> Result<Option<String>> {
    let Some(principal) = &binding.principal else {
        return Ok(None);
    };
    if feedback_git_remote(endpoint, &binding.repository_name).as_deref() != Some(remote_url) {
        return Ok(None);
    }
    let read = secrets.read(FeedbackSecretRequest {
        principal_id: principal.id.clone(),
        secret: binding.publish_secret.clone(),
        purpose: FeedbackSecretPurpose::Publisher,
        destination: endpoint.to_owned(),
    });
    match read.await {
        Ok(token) => Ok(Some(token)),
        Err(error) if error.downcast_ref::<FeedbackSecretRefused>().is_some() => Ok(None),
        Err(error) => Err(error),
    }
}

/// The publishing sweep's publisher: a publication under the tenure's fence of the repository's
/// outbox, made anew for each run that ended and for each effect a person stops.
pub(super) struct Publisher {
    pub wired: Rc<Wired>,
    pub tenure: Rc<Tenure>,
}

#[async_trait(?Send)]
impl FeedbackPublisher for Publisher {
    async fn publish(&self, end: FeedbackRunEnd) -> Result<FeedbackPublicationResult> {
        let publication = self.publication(end.batch.lane.repository_id).await?;
        publication.publish(end).await
    }

    async fn settle_open(
        &self,
        batch: &FeedbackBatch,
        effect: &FeedbackOpenEffect,
        authorize: &FeedbackAuthorize,
    ) -> Result<FeedbackSettled> {
        let publication = self.publication(batch.lane.repository_id).await?;
        publication.settle_open(batch, effect, authorize).await
    }
}

impl Publisher {
    async fn publication(&self, repository_id: i64) -> Result<FeedbackPublication> {
        let wired = &self.wired;
        let outbox_id = feedback_outbox_id(repository_id)?;
        let fence = wired.outbox_fence(&self.tenure, &outbox_id).await?;
        let effect_key = feedback_effect_key(&wired.wiring.auth_dir).await?;
        let source = Rc::new(Repository {
            wired: wired.clone(),
            repository_id,
        });
        let port = source.comment_port()?;
        let options = &wired.wiring.options;
        Ok(FeedbackPublication::new(FeedbackPublicationOptions {
            outbox: wired.outbox.clone(),
            outbox_id,
            comments: match &options.comments {
                Some(observe) => observe(port),
                None => port,
            },
            source,
            effect_key: effect_key.to_vec(),
            scratch_root: wired.scratch_root.clone(),
            write_options: Some(self.write_options(fence)),
            git: options.git.clone().unwrap_or_else(spawn_git),
            gates: FeedbackGateLimits::default(),
            clock: wired.clock.clone(),
        }))
    }

    /// Every outbox write presents the fence, and is refused once the tenure ended.
    fn write_options(&self, fence: InboxFence) -> EffectWriteOptions {
        let tenure = self.tenure.clone();
        Rc::new(move || {
            let tenure = tenure.clone();
            InboxWriteOptions {
                fence: Some(fence.clone()),
                expected_seq: None,
                guard: Some(Rc::new(move || {
                    let checked = tenure.check();
                    Box::pin(async move { checked })
                })),
            }
        })
    }
}

/// One repository of the workspace, as publication reads it: its binding as stored at each call.
pub(super) struct Repository {
    pub wired: Rc<Wired>,
    pub repository_id: i64,
}

impl Repository {
    async fn current(&self) -> Result<FeedbackBinding> {
        let binding = self.wired.binding_of(self.repository_id).await?;
        binding.ok_or_else(|| {
            OrreryError::new(ErrorCode::RevisionStale, "no binding names this repository")
                .with_details(json!({ "reason": "binding-not-current" }))
        })
    }

    /// The publish token of the binding as it is at each request.
    fn publish_token(self: &Rc<Self>) -> GitHubToken {
        let repository = self.clone();
        Rc::new(move |request| {
            let repository = repository.clone();
            Box::pin(async move {
                let binding = repository.current().await?;
                let token = repository.wired.token(&binding, FeedbackSecretPurpose::Publisher)?;
                token(request).await
            })
        })
    }

    fn comment_port(self: &Rc<Self>) -> Result<Rc<dyn FeedbackCommentPort>> {
        let transport = || self.wired.transport(self.repository_id, self.publish_token());
        let read = GitHubReadClient::new(transport())?;
        let write = GitHubCommentWriter::new(transport())?;
        Ok(feedback_comment_port(read, write, None))
    }

    /// Where the run's commits are: the workspace repository's object directory.
    async fn objects_dir(&self) -> Result<String> {
        let repo = (self.wired.wiring.workspace_repo)();
        let repo =
            repo.ok_or_else(|| OrreryError::new(ErrorCode::ConfigInvalid, "the workspace has no git repository"))?;
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let output = ExecFile::new("git", args).cwd(&repo).run().await?;
        let common = string::trim(&output.stdout);
        // An absolute one is where it says.
        Ok(node_path::join(&[&node_path::resolve(&[&repo, common]), "objects"]))
    }

    async fn push_remote(&self, binding: &FeedbackBinding) -> Result<String> {
        if let Some(remote) = &self.wired.wiring.options.push_remote {
            return remote(binding.clone()).await;
        }
        feedback_git_remote(&self.wired.base_url, &binding.repository_name).ok_or_else(|| {
            let message = "no push remote is known for this provider endpoint";
            OrreryError::new(ErrorCode::ConfigInvalid, message)
        })
    }
}

#[async_trait(?Send)]
impl FeedbackPublicationSource for Repository {
    async fn binding(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        self.wired.wiring.bindings.get(binding_id).await
    }

    async fn profile_digest(&self, binding: &FeedbackBinding) -> Result<String> {
        let digest = (self.wired.wiring.profile_digest)(binding).await?;
        Ok(digest.unwrap_or_default())
    }

    async fn evidence(&self, run_id: &str, batch: &FeedbackBatch) -> Result<Option<FeedbackRunEvidence>> {
        self.wired.runs.evidence(run_id, batch).await
    }

    async fn pull_request(&self, _repository_id: i64, pr_number: i64) -> Result<FeedbackPullRequestFacts> {
        self.wired.facts(&self.current().await?, pr_number).await
    }

    async fn reviewers(&self, batch: &FeedbackBatch) -> Result<Vec<FeedbackCommentReviewer>> {
        let mut seen = IndexMap::new();
        for event in batch_events(&*self.wired.wiring.journal, batch).await? {
            seen.insert(event.actor.id, event.actor.login);
        }
        let reviewer = |(id, login)| FeedbackCommentReviewer { id, login };
        Ok(seen.into_iter().map(reviewer).collect())
    }

    /// The values of the secrets the daemon can read now, for the secret-value gate. A secret this
    /// daemon cannot read (not set, or on another host) could not have reached a run it drives.
    async fn secret_values(&self) -> Result<Vec<String>> {
        let wiring = &self.wired.wiring;
        let config = (wiring.catalog)();
        let is_local = |id: &str| {
            let host = config.hosts.iter().find(|host| host.id() == id);
            matches!(host, Some(HostSpec::Local(_)))
        };
        let mut values = vec![];
        for (id, definition) in config.secrets.iter().flatten() {
            let (source, host) = (secret_source(definition), definition.host());
            if !is_local(host) {
                continue;
            }
            let read = match &wiring.options.read_secret {
                Some(read) => read(id.clone(), source, host.to_owned()).await,
                None => read_local_secret(id, &source, host).await,
            };
            match read {
                Ok(value) => values.push(value),
                Err(error) if error.detail("reason").is_some_and(|reason| reason == "missing") => {}
                Err(error) => return Err(error),
            }
        }
        Ok(values)
    }

    async fn publisher_token(&self, binding: &FeedbackBinding, remote_url: &str) -> Result<Option<String>> {
        let Wired { wiring, base_url, .. } = &*self.wired;
        feedback_publisher_token(&*wiring.secrets, base_url, binding, remote_url).await
    }

    async fn publisher_account_id(&self, binding: &FeedbackBinding) -> Result<i64> {
        let read = self.wired.reader(binding, FeedbackSecretPurpose::Publisher)?;
        Ok(read.authenticated_user(None).await?.id)
    }

    async fn push_target(&self, binding: &FeedbackBinding, _run_id: &str) -> Result<FeedbackPushPlace> {
        Ok(FeedbackPushPlace {
            remote_url: self.push_remote(binding).await?,
            objects_dir: self.objects_dir().await?,
        })
    }
}
