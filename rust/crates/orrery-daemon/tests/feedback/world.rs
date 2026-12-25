//! A repository on a fake GitHub with one open pull request, and a daemon's configuration enrolled for
//! it.

use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use orrery_auth::bootstrap::open_auth_directory;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::{
    FeedbackSecretGrantEntry, FeedbackSecretProvider, FeedbackSecretPurpose, Grant, ResourceScope, RunScope,
};
use orrery_base::json;
use orrery_guards::secrets::{secret_host_binding, secret_source_binding};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::secrets::secret_source;
use orrery_model::{FeedbackBinding, FeedbackBindingPrincipal, FeedbackLaneKey, HostSpec, SecretsConfig};
use orrery_schema::Parse as _;
use orrery_store::FileFeedbackBindingStore;
use orrery_testkit::TempWorkspace;
use orrery_testkit::bare_remote::{BareRemote, open_pull_request_on_remote, sync_head};
use orrery_testkit::fake_github::{FakeGitHub, FakeIssueComment, FakeReview, Pull, Review, TokenOptions};
use orrery_triggers::trigger_principal::{TRIGGER_PRINCIPAL_PERMISSIONS, trigger_principal_name};
use serde::{Deserialize, Serialize};

pub const WORKSPACE_ID: &str = "ws_feedback";
pub const BINDING_ID: &str = "fb-acceptance-0001";
pub const BRANCH: &str = "feature/login";
pub const WORKFLOW_ID: &str = "address-feedback";
const SOURCE_TOKEN: &str = "t-source";
const PUBLISH_TOKEN: &str = "t-publish";

/// The verify vector: passes once the agent has addressed something in `src.txt`. The shell and its
/// `grep` are in the system directories that bound verify inputs always hold, so it needs no toolchain.
/// Windows, where nothing is bound, has a program of its own for it.
pub fn verify() -> Vec<String> {
    let argv = if cfg!(windows) {
        ["findstr", "addressed", "src.txt"]
    } else {
        ["/bin/sh", "-c", "grep -q addressed src.txt || exit 3"]
    };
    argv.map(str::to_owned).to_vec()
}

/// The daemon's secret catalog: the binding's two tokens, pinned to the fake GitHub for their purposes.
pub fn feedback_catalog(github_url: &str) -> SecretsConfig {
    let token = |name: &str, purpose: &str| json!({ "host": "local", "provider": "env", "name": name, "destination": github_url, "purpose": purpose });
    let catalog = json!({
        "gh-read": token("ORRERY_TEST_FEEDBACK_READ", "feedback-source"),
        "gh-write": token("ORRERY_TEST_FEEDBACK_WRITE", "feedback-publisher"),
    });
    from_value(catalog).unwrap()
}

/// What each secret of the catalog holds.
pub fn token(id: &str) -> &'static str {
    match id {
        "gh-read" => SOURCE_TOKEN,
        "gh-write" => PUBLISH_TOKEN,
        _ => "",
    }
}

/// What the tests' world is, as plain data a child process can read back.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackWorldFacts {
    pub root: PathBuf,
    pub config_dir: String,
    pub repo: String,
    pub github_url: String,
    pub remote_url: String,
    pub repository_id: i64,
    pub pr_number: i64,
    /// The enrolled reviewer, the publisher's (and source token's) account, and a stranger.
    pub reviewer_id: i64,
    pub publisher_id: i64,
    pub stranger_id: i64,
    pub profile_digest: String,
}

impl FeedbackWorldFacts {
    /// The world's facts, as a child process reads them.
    pub fn read(root: &Path) -> Self {
        let text = fs::read_to_string(root.join("world.json")).unwrap();
        from_value(parse(&text).unwrap()).unwrap()
    }

    fn write(&self) {
        let text = stringify(self);
        fs::write(self.root.join("world.json"), text).unwrap();
    }

    pub fn store_dir(&self) -> String {
        format!("{}/store", self.config_dir)
    }

    pub fn auth_dir(&self) -> String {
        format!("{}/auth", self.config_dir)
    }

    /// The lane of a pull request of the repository.
    pub fn lane(&self, pr_number: i64) -> FeedbackLaneKey {
        FeedbackLaneKey {
            workspace_id: WORKSPACE_ID.to_owned(),
            repository_id: self.repository_id,
            pr_number,
        }
    }
}

pub struct FeedbackWorld {
    facts: FeedbackWorldFacts,
    pub github: Rc<FakeGitHub>,
    pub remote: BareRemote,
    _root: TempWorkspace,
}

impl Deref for FeedbackWorld {
    type Target = FeedbackWorldFacts;

    fn deref(&self) -> &FeedbackWorldFacts {
        &self.facts
    }
}

impl Drop for FeedbackWorld {
    fn drop(&mut self) {
        self.github.close();
    }
}

impl FeedbackWorld {
    /// A repository on the fake GitHub with one open pull request whose branch is on the bare remote, a
    /// workspace clone of the remote, the daemon's config, and a binding in `enrolling` state with its
    /// trigger principal issued (what `orrery triggers enroll` leaves). The poller baselines and enables
    /// it on its first cycle.
    pub async fn new() -> Self {
        Self::enrolled(|binding| binding).await
    }

    /// The same, with the binding changed before it is stored.
    pub async fn enrolled(change: impl FnOnce(FeedbackBinding) -> FeedbackBinding) -> Self {
        let root = TempWorkspace::new();
        let github = FakeGitHub::start();
        // Served on a port for this process too, so that a daemon in it and one in a child process reach
        // it the same way, by the production client.
        let github_url = github.serve().await;
        let remote = BareRemote::with_files(&[("src.txt", "helper()\n")]);
        // Every update of the remote's refs is logged, so a test can count pushes, never infer them.
        remote.git(&["config", "core.logAllRefUpdates", "always"]);
        let [owner, reviewer, stranger] = ["octo", "cal", "mallory"].map(|login| github.add_user(login, "User").id);
        let repository_id = github.add_repository("octo", "widgets").id;
        let read_only = TokenOptions {
            write: false,
            ..TokenOptions::default()
        };
        github.add_token(SOURCE_TOKEN, owner, read_only);
        github.add_token(PUBLISH_TOKEN, owner, TokenOptions::default());
        let files = [("README.md", "login\n")];
        let pull = open_pull_request_on_remote(&github, &remote, repository_id, BRANCH, &files, Pull::default());

        let repo = root.join("repo");
        remote.git_in(root.path(), &["clone", "-q", &remote.url, repo.to_str().unwrap()]);
        let config_dir = root.join("daemon");
        copy_shipped("workflows/address-feedback.yaml", &config_dir);
        copy_shipped("templates/feedback", &config_dir);

        let facts = FeedbackWorldFacts {
            config_dir: config_dir.to_str().unwrap().to_owned(),
            repo: repo.to_str().unwrap().to_owned(),
            github_url,
            remote_url: remote.url.clone(),
            repository_id,
            pr_number: pull.number,
            reviewer_id: reviewer,
            publisher_id: owner,
            stranger_id: stranger,
            profile_digest: format!("sha256:{}", "d".repeat(64)),
            root: root.path().to_owned(),
        };
        facts.write();
        let binding = change(facts.binding(facts.issue_principal().await));
        let bindings = FileFeedbackBindingStore::for_config_dir(&facts.config_dir);
        bindings.create(binding).await.unwrap();
        FeedbackWorld {
            facts,
            github,
            remote,
            _root: root,
        }
    }

    /// The enrolled reviewer's review of the pull request, with inline comments on `src.txt`.
    pub fn review(&self, state: &str, body: &str, comments: &[&str]) -> FakeReview {
        self.review_by(self.reviewer_id, state, body, comments)
    }

    pub fn review_by(&self, user_id: i64, state: &str, body: &str, comments: &[&str]) -> FakeReview {
        let comments = comments.iter().map(|body| ("src.txt", 1, *body)).collect();
        let review = Review {
            user_id,
            state,
            body,
            comments,
            ..Review::default()
        };
        self.github.submit_review(self.repository_id, self.pr_number, review)
    }

    /// The commit of the pull request's branch on the remote.
    #[track_caller]
    pub fn head(&self) -> String {
        self.remote.head(BRANCH).expect("the pull request's branch")
    }

    /// Every update the remote's branch ever had, oldest first: pushes are counted, never inferred.
    pub fn branch_log(&self) -> Vec<String> {
        let log = self
            .remote
            .git(&["reflog", "show", "--format=%H", &format!("refs/heads/{BRANCH}")]);
        log.trim().lines().rev().map(str::to_owned).collect()
    }

    /// Orrery's own comments on the pull request.
    pub fn tagged(&self) -> Vec<FakeIssueComment> {
        let mut comments = self.github.issue_comments(self.repository_id, self.pr_number);
        comments.retain(|comment| comment.body.contains("orrery-effect"));
        comments
    }

    /// GitHub moves the pull request's head to what its branch names now.
    pub fn sync_head(&self) {
        sync_head(&self.github, &self.remote, self.repository_id, self.pr_number);
    }
}

impl FeedbackWorldFacts {
    /// As `orrery triggers enroll` issues it: with the token grant for the binding's two secrets.
    async fn issue_principal(&self) -> FeedbackBindingPrincipal {
        let auth = open_auth_directory(Path::new(&self.auth_dir())).unwrap();
        let catalog = feedback_catalog(&self.github_url);
        let grant = [
            ("gh-read", FeedbackSecretPurpose::Source),
            ("gh-write", FeedbackSecretPurpose::Publisher),
        ];
        let grant = grant.map(|(id, purpose)| grant_entry(&catalog, id, purpose));
        issue_trigger_principal(&auth.credentials, grant.to_vec()).await
    }

    fn binding(&self, principal: FeedbackBindingPrincipal) -> FeedbackBinding {
        let binding = json!({
            "v": 1,
            "bindingId": BINDING_ID,
            "revision": 1,
            "provider": "github",
            "repositoryId": self.repository_id,
            "repositoryName": "octo/widgets",
            "workspaceId": WORKSPACE_ID,
            "state": "enrolling",
            "reviewers": [{ "id": self.reviewer_id, "login": "cal" }],
            "tokenAccountId": self.publisher_id,
            "sourceSecret": "gh-read",
            "publishSecret": "gh-write",
            "workflowId": WORKFLOW_ID,
            "agentId": "codex",
            "verify": [verify()],
            "profileDigest": self.profile_digest,
            "principal": to_value(&principal),
        });
        FeedbackBinding::parse(&binding).unwrap()
    }
}

fn grant_entry(catalog: &SecretsConfig, id: &str, purpose: FeedbackSecretPurpose) -> FeedbackSecretGrantEntry {
    let def = &catalog[id];
    let local: HostSpec = from_value(json!({ "id": "local", "type": "local" })).unwrap();
    FeedbackSecretGrantEntry {
        secret: id.to_owned(),
        provider: FeedbackSecretProvider::Env,
        host: "local".to_owned(),
        binding: secret_host_binding(&local),
        purpose,
        destination: def.destination().unwrap().to_owned(),
        source: secret_source_binding(&secret_source(def)),
    }
}

/// `issueTriggerPrincipal`, which only `orrery triggers enroll` calls.
async fn issue_trigger_principal(
    credentials: &CredentialStore,
    tokens: Vec<FeedbackSecretGrantEntry>,
) -> FeedbackBindingPrincipal {
    let id = trigger_principal_name(BINDING_ID);
    let issued = credentials.issue(IssueOptions {
        principal: id.clone(),
        label: Some("feedback trigger for octo/widgets".to_owned()),
        permissions: Some(TRIGGER_PRINCIPAL_PERMISSIONS.to_vec()),
        scope: Some(ResourceScope {
            workflows: Grant::Only(vec![WORKFLOW_ID.to_owned()]),
            runs: RunScope::Owned,
            plans: None,
        }),
        feedback_secrets: Some(tokens),
        ..IssueOptions::default()
    });
    FeedbackBindingPrincipal {
        id,
        credential_id: issued.await.unwrap().credential.id,
    }
}

/// Copy a file or a directory of the repository to the same place under `config_dir`.
fn copy_shipped(relative: &str, config_dir: &Path) {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").join(relative);
    let target = config_dir.join(relative);
    if shipped.is_dir() {
        fs::create_dir_all(&target).unwrap();
        for entry in fs::read_dir(&shipped).unwrap() {
            let name = entry.unwrap().file_name();
            copy_shipped(&format!("{relative}/{}", name.to_str().unwrap()), config_dir);
        }
    } else {
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(&shipped, &target).unwrap();
    }
}
