//! packages/cli/test/feedback-intake-wiring.test.ts: off without the flag; bindings as sources, enabled
//! and suspended by revision; the token read for the binding's own principal with purpose
//! `feedback-source` and the API URL as destination, and blocked without a principal. The poller's
//! cycles are driven with `tick`, which `start` runs.

use std::cell::RefCell;

use orrery_auth::feedback_secret::FeedbackSecretRequest;
use orrery_auth::principal::{FeedbackSecretGrantEntry, FeedbackSecretProvider};
use orrery_base::{ErrorCode, json, silent_logger};
use orrery_guards::secrets::{secret_host_binding, secret_source_binding};
use orrery_model::features::only_features;
use orrery_model::{
    FeedbackActor, FeedbackActorType, FeedbackBindingPrincipal, FeedbackBindingReviewers, FeedbackEventSource,
    FeedbackEventSubject, FeedbackReviewState, HostSpec, SecretSource, SecretSourceEnv,
};
use orrery_schema::Parse as _;
use orrery_store::{InMemoryLeaseStore, IntakeBaseline, IntakeObservation};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;
use crate::github::{
    GitHubAccount, GitHubAccountType, GitHubBase, GitHubHead, GitHubPullRequestState, IntakeHealthState,
};
use crate::testing::fake_github::{FakeGitHub, Pull, TokenOptions};
use crate::testing::intake::SHA_A;
use crate::testing::lanes::{binding, digest};
use crate::trigger_principal::testing::{grant_for, issue};

/// `lanes::binding()`: repository 7001, reviewer 5001, enabled, here at its first revision.
fn enabled() -> FeedbackBinding {
    FeedbackBinding {
        revision: 1,
        ..binding()
    }
}

/// Always answers `t-source`, and keeps what it was asked.
#[derive(Default)]
struct Tokens(RefCell<Vec<FeedbackSecretRequest>>);

#[async_trait(?Send)]
impl FeedbackSecrets for Tokens {
    async fn read(&self, request: FeedbackSecretRequest) -> Result<String> {
        self.0.borrow_mut().push(request);
        Ok("t-source".to_owned())
    }
}

/// A binding store in a directory of its own.
struct Bindings {
    dir: TempDir,
    store: Rc<FileFeedbackBindingStore>,
}

impl Bindings {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = FileFeedbackBindingStore::for_config_dir(dir.path().to_str().unwrap());
        Bindings {
            dir,
            store: Rc::new(store),
        }
    }

    async fn with(binding: FeedbackBinding) -> Self {
        let bindings = Self::new();
        bindings.store.create(binding).await.unwrap();
        bindings
    }

    async fn get(&self) -> FeedbackBinding {
        self.store.get("fb-1").await.unwrap().expect("no binding")
    }
}

/// A fake GitHub with one repository, and a workspace that watches it.
struct World {
    gh: Rc<FakeGitHub>,
    repository_id: i64,
    owner_id: i64,
    reviewer_id: i64,
    bindings: Bindings,
    credentials: Rc<CredentialStore>,
    tokens: Rc<Tokens>,
}

impl World {
    fn new() -> Self {
        let gh = FakeGitHub::start();
        let owner_id = gh.add_user("octo", "User").id;
        let world = World {
            reviewer_id: gh.add_user("cal", "User").id,
            repository_id: gh.add_repository("octo", "widgets").id,
            owner_id,
            bindings: Bindings::new(),
            credentials: Rc::new(CredentialStore::in_memory().unwrap()),
            tokens: Rc::default(),
            gh,
        };
        world.allow("t-source");
        world
    }

    /// A token GitHub lets read.
    fn allow(&self, token: &str) {
        let read_only = TokenOptions {
            write: false,
            ..TokenOptions::default()
        };
        self.gh.add_token(token, self.owner_id, read_only);
    }

    fn open_pull_request(&self) -> i64 {
        let pull = Pull {
            head: "feature",
            sha: SHA_A.to_owned(),
            ..Pull::default()
        };
        self.gh.open_pull_request(self.repository_id, pull).number
    }

    /// Store the repository's binding, not baselined yet, with `principal` as its trigger principal.
    async fn enroll(&self, principal: Option<FeedbackBindingPrincipal>) {
        let enrolling = FeedbackBinding {
            state: FeedbackBindingState::Enrolling,
            repository_id: self.repository_id,
            repository_name: "octo/widgets".to_owned(),
            reviewers: vec![FeedbackBindingReviewers {
                id: self.reviewer_id,
                login: "cal".to_owned(),
            }],
            baseline: None,
            principal,
            ..enabled()
        };
        self.bindings.store.create(enrolling).await.unwrap();
    }

    fn wiring(&self) -> FeedbackIntakeWiring {
        let config_dir = self.bindings.dir.path().to_str().unwrap();
        let config = config(&self.gh.url());
        FeedbackIntakeWiring {
            config_dir: config_dir.to_owned(),
            store_dir: format!("{config_dir}/store"),
            workspace_id: "ws_1".to_owned(),
            config: Rc::new(move || config.clone()),
            credentials: self.credentials.clone(),
            audit: None,
            leases: Rc::new(InMemoryLeaseStore::default()),
            holder: "daemon-a".to_owned(),
            logger: silent_logger(),
            enabled: Some(Rc::new(|| true)),
            store: Some(self.bindings.store.clone()),
            secrets: Some(self.tokens.clone()),
            base_url: Some(self.gh.url()),
            fetch: Some(self.gh.clone()),
            own_effects: None,
            now: None,
            journal: None,
            payloads: None,
        }
    }

    /// A poller over `wiring`, after its first cycle.
    async fn polled(&self, wiring: &FeedbackIntakeWiring) -> FeedbackIntakePoller {
        let poller = create_feedback_intake(wiring).expect("the flag is on");
        poller.tick().await.unwrap();
        poller
    }
}

/// A variable cargo gives a test process, for a secret to be read from.
const VARIABLE: &str = "CARGO_PKG_NAME";

/// The configuration of a workspace whose one secret is pinned to `destination`.
fn config(destination: &str) -> Rc<OrreryConfig> {
    let secrets = json!({
        "gh-read": {
            "host": "local", "provider": "env", "name": VARIABLE,
            "destination": destination, "purpose": "feedback-source",
        },
    });
    let config = json!({ "secrets": secrets, "hosts": [{ "id": "local", "type": "local" }] });
    Rc::new(OrreryConfig::parse(&config).unwrap())
}

fn named_principal() -> Option<FeedbackBindingPrincipal> {
    Some(FeedbackBindingPrincipal {
        id: "feedback-trigger.fb1".to_owned(),
        credential_id: "c1".to_owned(),
    })
}

fn health(poller: &FeedbackIntakePoller) -> Vec<(IntakeHealthState, Option<FeedbackReasonCode>)> {
    poller.health().iter().map(|h| (h.state, h.reason)).collect()
}

const BLOCKED: (IntakeHealthState, Option<FeedbackReasonCode>) = (
    IntakeHealthState::Blocked,
    Some(FeedbackReasonCode::SourceSecretUnavailable),
);

#[test]
fn makes_no_poller_while_the_flag_is_off() {
    let w = World::new();
    let off = FeedbackIntakeWiring {
        enabled: Some(Rc::new(|| false)),
        ..w.wiring()
    };
    assert!(create_feedback_intake(&off).is_none());
    // The flag itself decides when nothing else is given.
    let _flags = only_features(&[]);
    let by_flag = FeedbackIntakeWiring { enabled: None, ..off };
    assert!(create_feedback_intake(&by_flag).is_none());
}

#[tokio::test(flavor = "local")]
async fn reads_the_source_token_for_the_bindings_own_principal_then_baselines_and_enables_it() {
    let w = World::new();
    let number = w.open_pull_request();
    w.enroll(named_principal()).await;
    let poller = w.polled(&w.wiring()).await;
    let stored = w.bindings.get().await;
    assert_eq!((stored.state, stored.revision), (FeedbackBindingState::Enabled, 2));
    assert_eq!(stored.baseline.unwrap().max_pr_number, number);
    assert_eq!(health(&poller), [(IntakeHealthState::Ok, None)]);
    let asked = w.tokens.0.borrow();
    let expected = FeedbackSecretRequest {
        principal_id: "feedback-trigger.fb1".to_owned(),
        secret: "gh-read".to_owned(),
        purpose: FeedbackSecretPurpose::Source,
        destination: w.gh.url(),
    };
    // Read again for each request.
    assert_eq!(*asked, vec![expected; w.gh.requests().len()]);
    assert!(!asked.is_empty());
}

#[tokio::test(flavor = "local")]
async fn reads_no_conversation_comments_while_orrerys_own_effects_are_not_routed() {
    let w = World::new();
    let number = w.open_pull_request();
    w.gh.add_issue_comment(w.repository_id, number, w.reviewer_id, "a conversation comment");
    w.enroll(named_principal()).await;
    w.polled(&w.wiring()).await;
    assert_eq!(w.bindings.get().await.state, FeedbackBindingState::Enabled);
    let paths: Vec<String> = w.gh.requests().into_iter().map(|request| request.path).collect();
    assert!(paths.iter().any(|path| path.contains("/pulls/")), "{paths:?}");
    let conversation = |path: &&String| path.contains("/issues/") && path.ends_with("/comments");
    assert_eq!(paths.iter().find(conversation), None);
}

#[tokio::test(flavor = "local")]
async fn blocks_a_binding_without_a_trigger_principal_before_any_request() {
    let w = World::new();
    w.enroll(None).await;
    let poller = w.polled(&w.wiring()).await;
    assert_eq!(health(&poller), [BLOCKED]);
    assert!(w.tokens.0.borrow().is_empty());
    assert!(w.gh.requests().is_empty());
}

/// With nothing injected but the API: the flag, the workspace's own binding store, and the tokens of
/// the configured catalog. (In the TypeScript, the pipeline's fixture covers this.)
#[tokio::test(flavor = "local")]
async fn reads_the_token_of_the_configured_catalog_while_the_principals_credential_grants_it() {
    let _flags = only_features(&["feedback-triggers"]);
    let w = World::new();
    w.allow(env!("CARGO_PKG_NAME"));
    let local = HostSpec::parse(&json!({ "id": "local", "type": "local" })).unwrap();
    let source = SecretSource::Env(SecretSourceEnv {
        name: VARIABLE.to_owned(),
    });
    let grant = FeedbackSecretGrantEntry {
        secret: "gh-read".to_owned(),
        provider: FeedbackSecretProvider::Env,
        host: "local".to_owned(),
        binding: secret_host_binding(&local),
        purpose: FeedbackSecretPurpose::Source,
        destination: w.gh.url(),
        source: secret_source_binding(&source),
    };
    let principal = issue(&w.credentials, grant_for(&enabled(), Some(vec![grant]))).await;
    let credential_id = principal.credential_id.clone();
    w.enroll(Some(principal)).await;
    let wiring = FeedbackIntakeWiring {
        enabled: None,
        store: None,
        secrets: None,
        ..w.wiring()
    };
    let poller = w.polled(&wiring).await;
    assert_eq!(health(&poller), [(IntakeHealthState::Ok, None)]);
    assert_eq!(w.bindings.get().await.state, FeedbackBindingState::Enabled);

    // Revoked, nothing more is sent.
    assert!(w.credentials.revoke(&credential_id).await.unwrap());
    w.gh.clear_requests();
    let poller = w.polled(&wiring).await;
    assert_eq!(health(&poller), [BLOCKED]);
    assert!(w.gh.requests().is_empty());
}

// ------------------------------------------------------------ binding_sources

#[tokio::test(flavor = "local")]
async fn lists_this_workspaces_bindings_and_enables_and_suspends_only_at_the_revision_read() {
    let enrolling = FeedbackBinding {
        state: FeedbackBindingState::Enrolling,
        baseline: None,
        ..enabled()
    };
    let bindings = Bindings::with(enrolling.clone()).await;
    let elsewhere = FeedbackBinding {
        binding_id: "fb-2".to_owned(),
        workspace_id: "ws_2".to_owned(),
        ..enrolling
    };
    bindings.store.create(elsewhere).await.unwrap();
    let sources = binding_sources(bindings.store.clone(), "ws_1");
    let listed = sources.list().await.unwrap();
    let source = IntakeSource {
        binding_id: "fb-1".to_owned(),
        revision: 1,
        repository_id: 7001,
        repository_name: "acme/widgets".to_owned(),
        state: FeedbackBindingState::Enrolling,
        reviewer_ids: vec![5001],
    };
    assert_eq!(listed, std::slice::from_ref(&source));

    let completed_at = "2026-01-01T00:00:00.000Z".to_owned();
    let baseline = IntakeBaselineView {
        baseline: IntakeBaseline {
            repository_id: 7001,
            binding_id: "fb-1".to_owned(),
            max_pr_number: 4,
            pr_numbers: vec![],
            completed_at: completed_at.clone(),
        },
        adopted: vec![],
    };
    sources.enable(&source, &baseline).await.unwrap();
    let stored = bindings.get().await;
    assert_eq!((stored.state, stored.revision), (FeedbackBindingState::Enabled, 2));
    let recorded = FeedbackBindingBaseline {
        max_pr_number: 4,
        completed_at,
    };
    assert_eq!(stored.baseline, Some(recorded));

    let reason = FeedbackReasonCode::RepositoryMismatch;
    let stale = sources.suspend(&source, reason).await.unwrap_err();
    assert!(stale.is(ErrorCode::RevisionStale), "{stale:?}");
    let [current] = &sources.list().await.unwrap()[..] else {
        panic!("one binding")
    };
    let twice = sources.enable(current, &baseline).await.unwrap_err();
    assert_eq!(twice.message(), "binding fb-1 is no longer enrolling");
    sources.suspend(current, reason).await.unwrap();
    let stored = bindings.get().await;
    let suspended = (FeedbackBindingState::Suspended, Some(reason));
    assert_eq!((stored.state, stored.reason), suspended);
}

// ------------------------------------------------------------ binding_router

/// What a scan of the binding's repository hands the router.
struct Scan {
    observation: IntakeObservation,
    parent_review_state: Option<FeedbackReviewState>,
}

impl Scan {
    /// The enrolled reviewer asked for changes.
    fn review() -> Self {
        let source = FeedbackEventSource {
            provider: FeedbackProvider::Github,
            binding_id: "fb-1".to_owned(),
            repository_id: 7001,
        };
        let subject = FeedbackEventSubject {
            pr_number: 7,
            pr_node_id: "PR_7".to_owned(),
        };
        let actor = FeedbackActor {
            id: 5001,
            login: "cal".to_owned(),
            r#type: FeedbackActorType::User,
        };
        Scan {
            observation: IntakeObservation {
                review_state: Some(FeedbackReviewState::ChangesRequested),
                ..IntakeObservation::new(
                    source,
                    subject,
                    FeedbackEventKind::Review,
                    900,
                    actor,
                    SHA_A.to_owned(),
                    digest("0"),
                    FeedbackEventState::Accepted,
                )
            },
            parent_review_state: None,
        }
    }

    /// An inline comment on review 900, which the scan read in `state`.
    fn inline(state: Option<FeedbackReviewState>) -> Self {
        let mut scan = Self::review();
        scan.observation.kind = FeedbackEventKind::ReviewComment;
        scan.observation.review_state = None;
        scan.observation.native_id = 950;
        scan.observation.review_id = Some(900);
        scan.parent_review_state = state;
        scan
    }

    async fn through(self, router: &IntakeRouter) -> IntakeRoute {
        let repository = GitHubRepository {
            id: 7001,
            node_id: "R_1".to_owned(),
            full_name: "acme/widgets".to_owned(),
            owner: GitHubAccount {
                id: 1,
                login: "acme".to_owned(),
                r#type: GitHubAccountType::Other,
            },
            private: false,
            fork: false,
            default_branch: "main".to_owned(),
        };
        let pr = GitHubPullRequest {
            id: 70,
            node_id: "PR_7".to_owned(),
            number: 7,
            state: GitHubPullRequestState::Open,
            draft: false,
            author: None,
            labels: vec![],
            head: GitHubHead {
                r#ref: "feature".to_owned(),
                sha: SHA_A.to_owned(),
                repository_id: Some(7001),
            },
            base: GitHubBase {
                r#ref: "main".to_owned(),
                repository_id: 7001,
            },
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        let input = IntakeRouteInput {
            observation: &self.observation,
            repository: &repository,
            pr: &pr,
            parent_review_state: self.parent_review_state,
            body: "please fix",
        };
        router(input).await.unwrap()
    }
}

/// The router of the binding as listed at `revision`.
fn router_at(bindings: &Bindings, revision: i64, own_effects: Option<ReadOwnEffects>) -> IntakeRouter {
    let source = IntakeSource {
        binding_id: "fb-1".to_owned(),
        revision,
        repository_id: 7001,
        repository_name: "acme/widgets".to_owned(),
        state: FeedbackBindingState::Enabled,
        reviewer_ids: vec![5001],
    };
    binding_router(bindings.store.clone(), source, own_effects)
}

#[tokio::test(flavor = "local")]
async fn accepts_an_enrolled_reviewers_review_on_the_binding_as_the_store_has_it_now() {
    let bindings = Bindings::with(enabled()).await;
    let router = router_at(&bindings, 1, None);
    assert_eq!(Scan::review().through(&router).await, IntakeRoute::Accept);
    let mut stranger = Scan::review();
    stranger.observation.actor.id += 1000;
    let not_enrolled = IntakeRoute::Drop(FeedbackReasonCode::ActorNotEnrolled);
    assert_eq!(stranger.through(&router).await, not_enrolled);
}

#[tokio::test(flavor = "local")]
async fn fails_closed_when_the_binding_is_gone_or_at_another_revision_than_the_scan_read() {
    let bindings = Bindings::new();
    let disabled = IntakeRoute::Suppress(FeedbackReasonCode::BindingDisabled);
    let gone = router_at(&bindings, 1, None);
    assert_eq!(Scan::review().through(&gone).await, disabled);
    bindings.store.create(enabled()).await.unwrap();
    let stale = router_at(&bindings, 2, None);
    assert_eq!(Scan::review().through(&stale).await, disabled);
}

#[tokio::test(flavor = "local")]
async fn routes_an_inline_comment_on_its_parent_reviews_state_and_refuses_one_whose_review_was_not_read() {
    let bindings = Bindings::with(enabled()).await;
    let router = router_at(&bindings, 1, None);
    let unsupported = IntakeRoute::Suppress(FeedbackReasonCode::ReviewStateUnsupported);
    for (parent, expected) in [
        (Some(FeedbackReviewState::ChangesRequested), IntakeRoute::Accept),
        (Some(FeedbackReviewState::Approved), unsupported),
        (None, unsupported),
    ] {
        assert_eq!(Scan::inline(parent).through(&router).await, expected, "{parent:?}");
    }
}

#[tokio::test(flavor = "local")]
async fn suppresses_orrerys_own_comments_when_the_effect_outbox_is_wired() {
    let bindings = Bindings::with(enabled()).await;
    let asked: Rc<RefCell<Vec<i64>>> = Rc::default();
    let log = asked.clone();
    let own: ReadOwnEffects = Rc::new(move |repository_id| {
        log.borrow_mut().push(repository_id);
        Box::pin(async {
            Ok(FeedbackOwnEffects {
                comment_ids: [901].into(),
            })
        })
    });
    let mut comment = Scan::review();
    comment.observation.kind = FeedbackEventKind::IssueComment;
    comment.observation.review_state = None;
    comment.observation.native_id = 901;
    let router = router_at(&bindings, 1, Some(own));
    let own_effect = IntakeRoute::Suppress(FeedbackReasonCode::OwnEffect);
    assert_eq!(comment.through(&router).await, own_effect);
    assert_eq!(*asked.borrow(), [7001]);
}
