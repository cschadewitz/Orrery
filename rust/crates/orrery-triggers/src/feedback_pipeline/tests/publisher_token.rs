//! packages/cli/test/feedback-publisher-token-1852.test.ts: the publish token `orrery serve` gives
//! git is the binding's pinned `feedback-publisher` secret, read for its trigger principal through
//! `feedback_secrets` (grant and catalog checked at the read, the pin compared with the endpoint),
//! and only for exactly the git remote that endpoint serves for the binding's repository. Values are
//! fakes; nothing reads the environment or the network.

use std::cell::RefCell;

use async_trait::async_trait;
use orrery_auth::feedback_secret::{FeedbackSecretRequest, FeedbackSecretsOptions, feedback_secrets};
use orrery_auth::principal::{
    FeedbackSecretGrantEntry, FeedbackSecretProvider, FeedbackSecretPurpose, Grant, Permission, Principal,
    PrincipalKind, ResourceScope, RunScope,
};
use orrery_guards::secrets::{secret_host_binding, secret_source_binding};
use orrery_js::json::from_value;
use orrery_model::{FeedbackBindingPrincipal, HostSpec, SecretSource, SecretSourceEnv, SecretsConfig};
use orrery_schema::Parse as _;
use pretty_assertions::assert_eq;

use super::*;
use crate::github::GITHUB_API_URL;
use crate::testing::lanes;

const PRINCIPAL: &str = "feedback-trigger.b1";
const REMOTE: &str = "https://github.com/octo/widgets.git";
const ENTERPRISE: &str = "https://ghe.example/api/v3";

fn local() -> HostSpec {
    HostSpec::parse(&json!({ "id": "local", "type": "local" })).unwrap()
}

/// The two secrets, the publish token's pinned to `destination`.
fn catalog(destination: &str) -> SecretsConfig {
    let secrets = json!({
        "gh-read": {
            "host": "local", "provider": "env", "name": "GH_READ",
            "destination": GITHUB_API_URL, "purpose": "feedback-source",
        },
        "gh-write": {
            "host": "local", "provider": "env", "name": "GH_WRITE",
            "destination": destination, "purpose": "feedback-publisher",
        },
    });
    from_value(secrets).unwrap()
}

fn entry(secret: &str) -> FeedbackSecretGrantEntry {
    let (purpose, name) = match secret {
        "gh-write" => (FeedbackSecretPurpose::Publisher, "GH_WRITE"),
        _ => (FeedbackSecretPurpose::Source, "GH_READ"),
    };
    FeedbackSecretGrantEntry {
        secret: secret.to_owned(),
        provider: FeedbackSecretProvider::Env,
        host: "local".to_owned(),
        binding: secret_host_binding(&local()),
        purpose,
        destination: GITHUB_API_URL.to_owned(),
        source: secret_source_binding(&SecretSource::Env(SecretSourceEnv { name: name.to_owned() })),
    }
}

fn principal(grants: &[&str]) -> Principal {
    Principal {
        id: PRINCIPAL.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: None,
        permissions: [Permission::RunsStart].into_iter().collect(),
        scope: ResourceScope {
            workflows: Grant::Only(vec!["address-feedback".to_owned()]),
            runs: RunScope::Owned,
            plans: None,
        },
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: Some(grants.iter().map(|secret| entry(secret)).collect()),
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn binding() -> FeedbackBinding {
    FeedbackBinding {
        repository_name: "octo/widgets".to_owned(),
        principal: Some(FeedbackBindingPrincipal {
            id: PRINCIPAL.to_owned(),
            credential_id: "cred-1".to_owned(),
        }),
        ..lanes::binding()
    }
}

const BOTH: &[&str] = &["gh-read", "gh-write"];

/// The token service over `secrets` for a principal granted `grants`, and the secrets it read.
struct Harness {
    service: Rc<dyn FeedbackSecrets>,
    read: Rc<RefCell<Vec<String>>>,
}

impl Harness {
    fn new(secrets: SecretsConfig, grants: &'static [&str]) -> Self {
        Self::reading(secrets, grants, |id| Ok(format!("value-of-{id}")))
    }

    fn reading(
        secrets: SecretsConfig,
        grants: &'static [&str],
        value: impl Fn(&str) -> Result<String> + 'static,
    ) -> Self {
        let read = Rc::<RefCell<Vec<String>>>::default();
        let reads = read.clone();
        let service = feedback_secrets(FeedbackSecretsOptions {
            secrets: Rc::new(move || Some(secrets.clone())),
            host: Rc::new(|id| (id == "local").then(local)),
            principals: Rc::new(|_| vec![principal(grants)]),
            read: Some(Rc::new(move |id, _, _| {
                let value = value(&id);
                reads.borrow_mut().push(id);
                Box::pin(async move { value })
            })),
            audit: None,
            enabled: Some(Rc::new(|| true)),
        });
        Harness { service, read }
    }

    async fn token(&self, endpoint: &str, binding: &FeedbackBinding, remote: &str) -> Option<String> {
        let token = feedback_publisher_token(&*self.service, endpoint, binding, remote);
        token.await.unwrap()
    }
}

#[test]
fn the_git_remote_is_githubs_for_its_own_api_only_for_an_owner_and_a_name() {
    let remote = |endpoint, name| feedback_git_remote(endpoint, name);
    assert_eq!(remote(GITHUB_API_URL, "octo/widgets").as_deref(), Some(REMOTE));
    assert_eq!(remote(ENTERPRISE, "octo/widgets"), None);
    assert_eq!(remote("http://127.0.0.1:9", "octo/widgets"), None);
    for name in [
        "octo",
        "octo/widgets/x",
        "octo/wid gets",
        "octo/w?x",
        "octo/w#x",
        "@x/y",
    ] {
        assert_eq!(remote(GITHUB_API_URL, name), None, "{name}");
    }
}

#[tokio::test(flavor = "local")]
async fn is_the_bindings_publish_secret_for_its_principal_pinned_to_the_endpoint_for_its_own_remote() {
    let h = Harness::new(catalog(GITHUB_API_URL), BOTH);
    let token = h.token(GITHUB_API_URL, &binding(), REMOTE).await;
    assert_eq!(token.as_deref(), Some("value-of-gh-write"));
    assert_eq!(*h.read.borrow(), ["gh-write"]);
}

#[tokio::test(flavor = "local")]
async fn is_none_for_any_other_remote_reading_nothing() {
    let h = Harness::new(catalog(GITHUB_API_URL), BOTH);
    for remote in [
        "https://github.com/octo/other.git",
        "https://github.com/octo/widgets",
        "https://evil.test/octo/widgets.git",
        "http://github.com/octo/widgets.git",
        "file:///tmp/widgets.git",
    ] {
        assert_eq!(h.token(GITHUB_API_URL, &binding(), remote).await, None, "{remote}");
    }
    // An endpoint that serves no known git remote, and a binding with no principal.
    assert_eq!(h.token(ENTERPRISE, &binding(), REMOTE).await, None);
    let unowned = FeedbackBinding {
        principal: None,
        ..binding()
    };
    assert_eq!(h.token(GITHUB_API_URL, &unowned, REMOTE).await, None);
    assert!(h.read.borrow().is_empty());
}

#[tokio::test(flavor = "local")]
async fn is_none_when_the_grant_the_catalog_or_the_value_refuses_it() {
    // No grant for the publish secret on the principal's credential.
    let ungranted = Harness::new(catalog(GITHUB_API_URL), &["gh-read"]);
    assert_eq!(ungranted.token(GITHUB_API_URL, &binding(), REMOTE).await, None);
    assert!(ungranted.read.borrow().is_empty());
    // Pinned elsewhere: the pin must be the endpoint.
    let elsewhere = Harness::new(catalog(ENTERPRISE), BOTH);
    assert_eq!(elsewhere.token(GITHUB_API_URL, &binding(), REMOTE).await, None);
    // Not configured at all.
    let mut source_only = catalog(GITHUB_API_URL);
    source_only.shift_remove("gh-write");
    let missing = Harness::new(source_only, BOTH);
    assert_eq!(missing.token(GITHUB_API_URL, &binding(), REMOTE).await, None);
    // Not readable.
    let unreadable = Harness::reading(catalog(GITHUB_API_URL), BOTH, |_| {
        Err(OrreryError::plain("GH_WRITE is not set"))
    });
    assert_eq!(unreadable.token(GITHUB_API_URL, &binding(), REMOTE).await, None);
    assert_eq!(*unreadable.read.borrow(), ["gh-write"]);
}

struct Broken;

#[async_trait(?Send)]
impl FeedbackSecrets for Broken {
    async fn read(&self, _request: FeedbackSecretRequest) -> Result<String> {
        Err(OrreryError::plain("broken"))
    }
}

#[tokio::test(flavor = "local")]
async fn fails_with_anything_but_a_refusal_by_its_own_error() {
    let token = feedback_publisher_token(&Broken, GITHUB_API_URL, &binding(), REMOTE).await;
    assert_eq!(token.unwrap_err().message(), "broken");
}
