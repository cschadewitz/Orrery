//! A repository on the fake GitHub, enrolled in a workspace, and daemons over the workspace's one
//! store. Each daemon has a poller and a pipeline of its own; an engine without agents is its
//! orchestrator, and its admissions are scripted.

use std::cell::{Cell, RefCell};

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::feedback_secret::FeedbackSecretRequest;
use orrery_auth::principal::FeedbackSecretPurpose;
use orrery_base::{FakeClock, Json, LogLevel, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_js::date;
use orrery_model::{
    FeedbackBindingReviewers, FeedbackLane, FeedbackLaneKey, FeedbackLaneState, RunCompleted, RunCreated, RunOutcome,
    RunStarted, Workspace,
};
use orrery_run::model::{EventDraft, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_schema::Parse as _;
use orrery_store::{
    InMemoryLeaseStore, JsonlDurableInboxOptions, Lease, ProtectedIntakePayloadStore, jsonl_intake_journal,
    memory_stores,
};
use orrery_testkit::Lines;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;
use crate::feedback_intake::{FeedbackIntakeWiring, create_feedback_intake};
use crate::github::IntakeTick;
use crate::testing::fake_github::{FakeGitHub, Pull, Review, TokenOptions};
use crate::testing::intake::SHA_A;
use crate::testing::lanes;
use crate::trigger_admission::testing::{FakeAdmissions, authorities};
use crate::trigger_principal::testing::{Enrolled, grant_for, issue};

/// Longer than a debounce, and than the poller's wait for the next scan of a source.
pub const LATER: i64 = 120_000;

const WORKFLOW: &str = "
id: address-feedback
name: Address feedback
version: '1'
start: s
nodes:
  s: {type: start}
  done: {type: end}
edges:
  - {from: s, to: done}
";

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// An engine that knows the workflow and has no agents.
pub fn engine() -> Rc<Orchestrator> {
    let mut workflows = WorkflowRegistry::default();
    workflows.register(parse_workflow(WORKFLOW, "<inline>").unwrap());
    Orchestrator::new(OrchestratorOptions::new(
        memory_stores(None),
        Rc::new(AgentRegistry::new(system_clock())),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    ))
}

/// Allows a trigger principal what its grant says.
pub async fn authorizer() -> Rc<Authorizer> {
    authorities(&Enrolled::new().await).authorizer
}

/// Answers each secret's token, unless told to refuse them all, and keeps what it was asked.
#[derive(Default)]
pub struct Tokens(pub RefCell<Vec<FeedbackSecretRequest>>, pub Cell<bool>);

#[async_trait(?Send)]
impl FeedbackSecrets for Tokens {
    async fn read(&self, request: FeedbackSecretRequest) -> Result<String> {
        let token = match request.purpose {
            FeedbackSecretPurpose::Source => "t-source",
            FeedbackSecretPurpose::Publisher => "t-publish",
        };
        self.0.borrow_mut().push(request);
        if self.1.get() {
            return Err(OrreryError::plain("no token"));
        }
        Ok(token.to_owned())
    }
}

pub type Digest = Rc<RefCell<Result<Option<String>>>>;

pub struct World {
    pub dir: TempDir,
    pub gh: Rc<FakeGitHub>,
    pub repository_id: i64,
    pub reviewer_id: i64,
    pub publisher_id: i64,
    pub pr_number: i64,
    /// The time to the pollers and pipelines. The leases are on the system's.
    pub clock: FakeClock,
    pub leases: Rc<InMemoryLeaseStore>,
    pub credentials: Rc<CredentialStore>,
    pub bindings: Rc<FileFeedbackBindingStore>,
    pub tokens: Rc<Tokens>,
    /// The answer of every profile check.
    pub profile_digest: Digest,
}

impl World {
    /// The repository's binding is stored, not baselined yet.
    pub async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let gh = FakeGitHub::start();
        let owner = gh.add_user("octo", "User").id;
        let reviewer_id = gh.add_user("cal", "User").id;
        let publisher_id = gh.add_user("orrery-bot", "Bot").id;
        let repository_id = gh.add_repository("octo", "widgets").id;
        let read_only = TokenOptions {
            write: false,
            ..TokenOptions::default()
        };
        gh.add_token("t-source", owner, read_only);
        gh.add_token("t-publish", publisher_id, TokenOptions::default());
        let pull = Pull {
            head: "feature",
            sha: SHA_A.to_owned(),
            ..Pull::default()
        };
        let pr_number = gh.open_pull_request(repository_id, pull).number;
        let world = World {
            bindings: Rc::new(FileFeedbackBindingStore::for_config_dir(dir.path().to_str().unwrap())),
            dir,
            gh,
            repository_id,
            reviewer_id,
            publisher_id,
            pr_number,
            clock: FakeClock::at(date::now()),
            leases: Rc::default(),
            credentials: Rc::new(CredentialStore::in_memory().unwrap()),
            tokens: Rc::default(),
            profile_digest: Rc::new(RefCell::new(Ok(Some(lanes::binding().profile_digest)))),
        };
        world.enroll("fb-1", repository_id, "octo/widgets").await;
        world
    }

    pub async fn enroll(&self, binding_id: &str, repository_id: i64, name: &str) {
        let binding = FeedbackBinding {
            binding_id: binding_id.to_owned(),
            revision: 1,
            state: FeedbackBindingState::Enrolling,
            repository_id,
            repository_name: name.to_owned(),
            reviewers: vec![FeedbackBindingReviewers {
                id: self.reviewer_id,
                login: "cal".to_owned(),
            }],
            baseline: None,
            ..lanes::binding()
        };
        let principal = issue(&self.credentials, grant_for(&binding, None)).await;
        let binding = FeedbackBinding {
            principal: Some(principal),
            ..binding
        };
        self.bindings.create(binding).await.unwrap();
    }

    pub async fn disable(&self, binding: &FeedbackBinding) {
        let disable = |binding| FeedbackBinding {
            state: FeedbackBindingState::Disabled,
            ..binding
        };
        let update = self.bindings.update(&binding.binding_id, binding.revision, disable);
        update.await.unwrap();
    }

    pub fn path(&self, name: &str) -> String {
        self.dir.path().join(name).to_str().unwrap().to_owned()
    }

    pub async fn binding(&self) -> FeedbackBinding {
        self.bindings.get("fb-1").await.unwrap().unwrap()
    }

    pub fn key(&self) -> FeedbackLaneKey {
        FeedbackLaneKey {
            workspace_id: "ws_1".to_owned(),
            repository_id: self.repository_id,
            pr_number: self.pr_number,
        }
    }

    /// The reviewer asks for changes on the pull request.
    pub fn submit_review(&self) -> i64 {
        self.submit_review_on(self.repository_id, self.pr_number)
    }

    pub fn submit_review_on(&self, repository_id: i64, pr_number: i64) -> i64 {
        let review = Review {
            user_id: self.reviewer_id,
            state: "CHANGES_REQUESTED",
            body: "Please fix the typo.",
            ..Review::default()
        };
        self.gh.submit_review(repository_id, pr_number, review).id
    }

    /// Another process takes `resource`.
    pub async fn other_takes(&self, resource: &str) -> Lease {
        let request = LeaseRequest {
            resource: resource.to_owned(),
            holder: "other".to_owned(),
            ttl_ms: Some(60_000),
            note: None,
        };
        let lease = self.leases.acquire(request).await.unwrap();
        assert_eq!(lease.holder, "other");
        lease
    }

    /// Who holds the dispatch lease.
    pub async fn dispatcher(&self) -> Option<String> {
        let lease = self.leases.get(FEEDBACK_DISPATCH_LEASE).await.unwrap();
        lease.map(|lease| lease.holder)
    }

    pub async fn daemon(&self, holder: &str) -> Daemon {
        self.daemon_with(holder, FeedbackPipelineOptions::default()).await
    }

    /// A daemon whose lane of the pull request has accepted a review, which is due to be sealed.
    pub async fn reviewed(&self, options: FeedbackPipelineOptions) -> Daemon {
        let daemon = self.daemon_with("daemon-1", options).await;
        daemon.poll().await;
        self.submit_review();
        daemon.poll().await;
        daemon.cycle().await;
        let lane = daemon.pipeline.lanes().get(&self.key()).await.unwrap().unwrap();
        assert_eq!(lane.state, FeedbackLaneState::Accumulating);
        self.clock.advance(LATER);
        daemon
    }

    /// A daemon whose pipeline has `options`, on this world's clock and GitHub.
    pub async fn daemon_with(&self, holder: &str, options: FeedbackPipelineOptions) -> Daemon {
        let changes = Rc::<RefCell<Vec<TriggerChange>>>::default();
        let told = changes.clone();
        let options = FeedbackPipelineOptions {
            enabled: Some(Rc::new(|| true)),
            changed: Some(Rc::new(move |change| told.borrow_mut().push(change.clone()))),
            base_url: Some(self.gh.url()),
            fetch: Some(self.gh.clone()),
            clock: Some(Rc::new(self.clock.clone())),
            ..options
        };
        let (admissions, lines) = (Rc::new(FakeAdmissions::default()), Lines::new());
        let wiring = self.wiring(holder, admissions.clone(), lines.clone(), options).await;
        Daemon {
            intake: wiring.intake.clone(),
            orchestrator: wiring.orchestrator.clone(),
            pipeline: create_feedback_pipeline(wiring).unwrap(),
            clock: self.clock.clone(),
            admissions,
            lines,
            changes,
        }
    }

    pub async fn wiring(
        &self,
        holder: &str,
        admissions: Rc<FakeAdmissions>,
        logger: Rc<dyn Logger>,
        options: FeedbackPipelineOptions,
    ) -> FeedbackPipelineWiring {
        let store_dir = self.path("store");
        let journal: Rc<dyn IntakeJournal> =
            Rc::new(jsonl_intake_journal(&store_dir, JsonlDurableInboxOptions::default()));
        let payloads: Rc<dyn IntakePayloadStore> = Rc::new(ProtectedIntakePayloadStore::new(&store_dir));
        let config = Rc::new(OrreryConfig::parse(&json!({})).unwrap());
        let (configured, clock) = (config.clone(), self.clock.clone());
        let intake = create_feedback_intake(&FeedbackIntakeWiring {
            config_dir: self.path(""),
            store_dir: store_dir.clone(),
            workspace_id: "ws_1".to_owned(),
            config: Rc::new(move || configured.clone()),
            credentials: self.credentials.clone(),
            audit: None,
            leases: self.leases.clone(),
            holder: holder.to_owned(),
            logger: logger.clone(),
            enabled: Some(Rc::new(|| true)),
            store: Some(self.bindings.clone()),
            secrets: Some(self.tokens.clone()),
            base_url: Some(self.gh.url()),
            fetch: Some(self.gh.clone()),
            own_effects: None,
            now: Some(Rc::new(move || clock.now())),
            journal: Some(journal.clone()),
            payloads: Some(payloads.clone()),
        });
        let profile_digest = self.profile_digest.clone();
        FeedbackPipelineWiring {
            store_dir,
            workspace_id: "ws_1".to_owned(),
            orchestrator: engine(),
            admissions,
            authorizer: authorizer().await,
            credentials: self.credentials.clone(),
            bindings: self.bindings.clone(),
            intake: intake.unwrap(),
            journal,
            payloads,
            secrets: self.tokens.clone(),
            catalog: Rc::new(move || config.clone()),
            profile_digest: Rc::new(move |_| {
                let digest = profile_digest.borrow().clone();
                Box::pin(async move { digest })
            }),
            auth_dir: self.path("auth"),
            workspace_repo: Rc::new(|| None),
            leases: self.leases.clone(),
            holder: holder.to_owned(),
            logger,
            options,
        }
    }
}

pub struct Daemon {
    pub intake: FeedbackIntakePoller,
    pub pipeline: FeedbackPipeline,
    pub orchestrator: Rc<Orchestrator>,
    pub admissions: Rc<FakeAdmissions>,
    pub lines: Rc<Lines>,
    pub changes: Rc<RefCell<Vec<TriggerChange>>>,
    clock: FakeClock,
}

/// What a cycle did, stage by stage.
pub struct Did {
    pub sealed: Vec<FeedbackSealOutcome>,
    pub dispatched: Vec<FeedbackDispatchOutcome>,
    pub recovered: Vec<FeedbackRecoveryOutcome>,
    pub published: Vec<FeedbackPublishingOutcome>,
}

impl Daemon {
    /// Poll the repository once more.
    pub async fn poll(&self) {
        self.clock.advance(LATER);
        let tick = self.intake.tick().await.unwrap();
        assert!(
            matches!(&tick, IntakeTick::Ran { scanned } if scanned.contains(&"fb-1".to_owned())),
            "{tick:?}"
        );
    }

    /// A cycle some time after the last.
    pub async fn cycle(&self) -> Did {
        self.clock.advance(LATER);
        match self.pipeline.cycle().await.unwrap() {
            FeedbackPipelineCycle::Ran {
                sealed,
                dispatched,
                recovered,
                published,
            } => Did {
                sealed,
                dispatched,
                recovered,
                published,
            },
            other => panic!("the cycle did not run: {other:?}"),
        }
    }

    pub async fn close(&self) {
        self.pipeline.close().await;
        self.intake.close().await;
    }

    /// The changes since the last call: the binding, and the pull request where one is named.
    pub fn told(&self) -> Vec<(String, Option<i64>)> {
        let changes = self.changes.take();
        changes
            .into_iter()
            .map(|change| (change.binding_id, change.pr_number))
            .collect()
    }

    /// What was logged, with its fields.
    pub fn logged(&self) -> Vec<(LogLevel, String, Json)> {
        let lines = self.lines.take().into_iter();
        lines
            .map(|line| (line.level, line.message, line.fields.into()))
            .collect()
    }

    pub async fn lane(&self, key: &FeedbackLaneKey) -> FeedbackLane {
        self.pipeline.lanes().get(key).await.unwrap().unwrap()
    }

    /// The run `run_1` is recorded as started and completed.
    pub async fn complete_run(&self) {
        let workspace = Workspace::new("local".to_owned(), "/work".to_owned());
        let (id, version) = ("address-feedback".to_owned(), "1".to_owned());
        let events: [EventDraft; 3] = [
            RunCreated::new(id, version, workspace, IndexMap::new()).into(),
            RunStarted {}.into(),
            RunCompleted::new(RunOutcome::Success).into(),
        ];
        for event in events {
            let event = event.for_run("run_1");
            self.orchestrator.stores().events.append(event).await.unwrap();
        }
    }
}
