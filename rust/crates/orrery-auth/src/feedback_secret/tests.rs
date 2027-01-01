//! From packages/daemon/test/feedback-secret.test.ts, without its two cases for what only
//! `orrery triggers enroll` calls. A request is moved into `read`, so its case where the caller
//! changes the request during the read is the compiler's. Values are fakes; nothing reads the
//! environment or the network.

use std::cell::{Cell, RefCell};

use orrery_base::{AbortSignal, Json};
use orrery_contracts::agents::AuthorizeSecretUse;
use orrery_judge::connection::{JudgeCredentialService as _, JudgeCredentialUse};
use orrery_judge::secret_credentials::{
    JudgeSecretRefusal, JudgeSecretRefused, SecretJudgeCredentialOptions, SecretJudgeCredentials, judge_secret_ref,
};
use orrery_model::SecretSourceEnv;
use orrery_model::secrets::{SecretReferences, validate_secret_references};
use orrery_schema::Parse as _;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::audit::MemoryAuditSink;
use crate::credentials::{CredentialStore, Expiry, IssueOptions};
use crate::principal::{Permission, ResourceScope};

const API: &str = "https://api.github.com";
const PRINCIPAL: &str = "feedback-trigger.b1";

fn local() -> HostSpec {
    HostSpec::parse(&json!({ "id": "local", "type": "local" })).unwrap()
}

fn remote() -> HostSpec {
    HostSpec::parse(&json!({ "id": "box", "type": "ssh", "host": "box.invalid" })).unwrap()
}

fn host(id: &str) -> Option<HostSpec> {
    match id {
        "local" => Some(local()),
        "box" => Some(remote()),
        _ => None,
    }
}

fn catalog_json() -> Json {
    json!({
        "gh-read": { "host": "local", "provider": "env", "name": "GH_READ", "destination": API, "purpose": "feedback-source" },
        "gh-write": { "host": "local", "provider": "env", "name": "GH_WRITE", "destination": API, "purpose": "feedback-publisher" },
        "gh-issues": { "host": "local", "provider": "env", "name": "GH_ISSUES", "destination": API, "purpose": "tracker-source" },
        "judge-key": { "host": "local", "provider": "env", "name": "JUDGE", "destination": "https://judge.invalid/v0" },
        "plain": { "host": "local", "provider": "env", "name": "PLAIN" },
    })
}

fn config(value: Json) -> SecretsConfig {
    orrery_js::json::from_value(value).unwrap()
}

/// The catalog with one secret's field changed.
fn catalog_with(secret: &str, field: &str, value: &str) -> SecretsConfig {
    let mut catalog = catalog_json();
    catalog[secret][field] = json!(value);
    config(catalog)
}

fn variable(name: &str) -> String {
    secret_source_binding(&SecretSource::Env(SecretSourceEnv { name: name.to_owned() }))
}

fn entry(secret: &str) -> FeedbackSecretGrantEntry {
    let publishes = secret == "gh-write";
    FeedbackSecretGrantEntry {
        secret: secret.to_owned(),
        provider: FeedbackSecretProvider::Env,
        host: "local".to_owned(),
        binding: secret_host_binding(&local()),
        purpose: if publishes {
            FeedbackSecretPurpose::Publisher
        } else {
            FeedbackSecretPurpose::Source
        },
        destination: API.to_owned(),
        source: variable(if publishes { "GH_WRITE" } else { "GH_READ" }),
    }
}

fn permissions() -> [Permission; 4] {
    [
        Permission::RunsStart,
        Permission::RunsRead,
        Permission::ArtifactsRead,
        Permission::RunsControl,
    ]
}

fn scope() -> ResourceScope {
    orrery_js::json::from_value(json!({ "workflows": ["address-feedback"], "runs": "owned" })).unwrap()
}

fn holding(feedback_secrets: Option<Vec<FeedbackSecretGrantEntry>>) -> Principal {
    Principal {
        id: PRINCIPAL.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: None,
        permissions: permissions().into_iter().collect(),
        scope: scope(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn principal() -> Principal {
    holding(Some(vec![entry("gh-read"), entry("gh-write")]))
}

/// What happens while a value is read.
type During = Box<dyn FnOnce(&Harness) -> Result<()>>;

struct Harness {
    service: RefCell<Option<Rc<dyn FeedbackSecrets>>>,
    secrets: RefCell<SecretsConfig>,
    held: RefCell<Vec<Principal>>,
    audit: Rc<MemoryAuditSink>,
    reads: Cell<usize>,
    during: RefCell<Option<During>>,
}

impl Harness {
    fn new() -> Rc<Self> {
        Self::with_flag(true)
    }

    fn with_flag(enabled: bool) -> Rc<Self> {
        let harness = Rc::new(Harness {
            service: RefCell::default(),
            secrets: RefCell::new(config(catalog_json())),
            held: RefCell::new(vec![principal()]),
            audit: Rc::default(),
            reads: Cell::new(0),
            during: RefCell::default(),
        });
        let (secrets, principals, read) = (harness.clone(), harness.clone(), harness.clone());
        let service = feedback_secrets(FeedbackSecretsOptions {
            secrets: Rc::new(move || Some(secrets.secrets.borrow().clone())),
            host: Rc::new(host),
            principals: Rc::new(move |_| principals.held.borrow().clone()),
            read: Some(Rc::new(move |id, _, _| {
                let harness = read.clone();
                Box::pin(async move {
                    harness.reads.set(harness.reads.get() + 1);
                    let during = harness.during.borrow_mut().take();
                    if let Some(during) = during {
                        during(&harness)?;
                    }
                    Ok(format!("value-of-{id}"))
                })
            })),
            audit: Some(harness.audit.clone()),
            enabled: Some(Rc::new(move || enabled)),
        });
        *harness.service.borrow_mut() = Some(service);
        harness
    }

    fn service(&self) -> Rc<dyn FeedbackSecrets> {
        self.service.borrow().clone().unwrap()
    }

    fn while_reading(&self, during: impl FnOnce(&Harness) -> Result<()> + 'static) {
        *self.during.borrow_mut() = Some(Box::new(during));
    }

    async fn attempt(&self, secret: &str, purpose: FeedbackSecretPurpose, destination: &str) -> String {
        let request = FeedbackSecretRequest {
            principal_id: PRINCIPAL.to_owned(),
            secret: secret.to_owned(),
            purpose,
            destination: destination.to_owned(),
        };
        said(self.service().read(request).await)
    }

    async fn read_source(&self) -> String {
        self.attempt("gh-read", FeedbackSecretPurpose::Source, API).await
    }

    /// Each audited decision: its event, outcome, secret and purpose.
    fn audited(&self) -> Vec<[String; 4]> {
        let records = self.audit.records.borrow();
        let text = |record: &Json, at: &str| record.pointer(at).and_then(Json::as_str).unwrap_or("").to_owned();
        records
            .iter()
            .map(|record| {
                let record = orrery_js::json::to_value(record);
                ["/event", "/outcome", "/target/secrets", "/target/purpose"].map(|at| text(&record, at))
            })
            .collect()
    }
}

fn said(read: Result<String>) -> String {
    match read {
        Ok(value) => value,
        Err(error) => {
            let refused = error.downcast_ref::<FeedbackSecretRefused>().expect("a refusal");
            format!("refused:{}", refused.code.as_str())
        }
    }
}

const SOURCE: FeedbackSecretPurpose = FeedbackSecretPurpose::Source;
const PUBLISHER: FeedbackSecretPurpose = FeedbackSecretPurpose::Publisher;

#[tokio::test(flavor = "local")]
async fn reads_a_token_for_its_principal_purpose_and_pinned_destination_and_audits_ids_only() {
    let h = Harness::new();
    assert_eq!(h.read_source().await, "value-of-gh-read");
    assert_eq!(h.attempt("gh-write", PUBLISHER, API).await, "value-of-gh-write");
    assert_eq!(
        h.audited(),
        [
            ["secret.use", "succeeded", "gh-read", "feedback-source"],
            ["secret.use", "succeeded", "gh-write", "feedback-publisher"],
        ]
    );
    let written = orrery_js::json::stringify(&*h.audit.records.borrow());
    assert!(!written.contains("value-of"), "{written}");
}

#[tokio::test(flavor = "local")]
async fn refuses_while_the_flag_is_off_before_anything_is_read() {
    let h = Harness::with_flag(false);
    assert_eq!(h.read_source().await, "refused:disabled");
    assert_eq!(h.reads.get(), 0);
}

#[tokio::test(flavor = "local")]
async fn refuses_another_purpose_or_destination_a_judges_key_an_unpinned_secret_and_an_unknown_one() {
    let h = Harness::new();
    let cases = [
        ("gh-read", PUBLISHER, API, "refused:wrong-purpose"),
        ("gh-read", SOURCE, "https://evil.example", "refused:wrong-destination"),
        ("judge-key", SOURCE, API, "refused:wrong-purpose"),
        ("gh-issues", SOURCE, API, "refused:wrong-purpose"),
        ("plain", SOURCE, API, "refused:not-pinned"),
        ("absent", SOURCE, API, "refused:undefined"),
    ];
    for (secret, purpose, destination, refusal) in cases {
        assert_eq!(h.attempt(secret, purpose, destination).await, refusal);
    }
    assert_eq!(h.reads.get(), 0);
    let records = h.audit.records.borrow();
    assert_eq!(records.len(), cases.len());
    for (record, (.., refusal)) in records.iter().zip(cases) {
        assert_eq!(record.outcome, AuditOutcome::Denied);
        assert_eq!(record.code.as_deref(), Some("CONFIG_INVALID"));
        assert_eq!(record.reason.as_deref(), refusal.strip_prefix("refused:"));
    }
}

#[tokio::test(flavor = "local")]
async fn refuses_a_file_source_a_remote_host_and_a_source_pinned_for_something_else() {
    let h = Harness::new();
    let cases = [
        (
            json!({
                "gh-read": { "host": "local", "provider": "file", "path": "/etc/gh", "destination": API, "purpose": "feedback-source" },
            }),
            "refused:file-unsupported",
        ),
        (
            json!({
                "gh-read": { "host": "box", "provider": "env", "name": "GH_READ", "destination": API, "purpose": "feedback-source" },
            }),
            "refused:unsupported-host",
        ),
        (
            json!({
                "gh-read": { "host": "local", "provider": "env", "name": "GH", "destination": API, "purpose": "feedback-source" },
                "gh-write": { "host": "local", "provider": "env", "name": "GH", "destination": API, "purpose": "feedback-publisher" },
            }),
            "refused:aliased-source",
        ),
    ];
    for (secrets, refusal) in cases {
        *h.secrets.borrow_mut() = config(secrets);
        assert_eq!(h.read_source().await, refusal);
    }
    assert_eq!(h.reads.get(), 0);
}

#[tokio::test(flavor = "local")]
async fn needs_a_current_credential_of_that_principal_naming_exactly_this_use() {
    let h = Harness::new();
    let changed = |change: fn(&mut FeedbackSecretGrantEntry)| {
        let mut entry = entry("gh-read");
        change(&mut entry);
        holding(Some(vec![entry]))
    };
    let wildcard = Principal {
        secrets: Some(orrery_js::json::from_value(json!("*")).unwrap()),
        ..holding(None)
    };
    let someone_else = Principal {
        id: "someone-else".to_owned(),
        ..principal()
    };
    let attempts = [
        vec![],
        vec![wildcard],
        vec![changed(|e| e.purpose = PUBLISHER)],
        vec![changed(|e| e.destination = "https://ghe.invalid/api/v3".to_owned())],
        vec![changed(|e| e.source = variable("X"))],
        vec![changed(|e| e.binding = secret_host_binding(&remote()))],
        vec![someone_else],
    ];
    for held in attempts {
        *h.held.borrow_mut() = held;
        assert_eq!(h.read_source().await, "refused:unauthorized");
    }
    assert_eq!(h.reads.get(), 0);
}

#[tokio::test(flavor = "local")]
async fn refuses_a_missing_value_without_naming_it() {
    let h = Harness::new();
    h.while_reading(|_| Err(OrreryError::plain("GH_READ is not set")));
    assert_eq!(h.read_source().await, "refused:missing");
    let written = orrery_js::json::stringify(&*h.audit.records.borrow());
    assert!(!written.contains("GH_READ"), "{written}");
}

#[tokio::test(flavor = "local")]
async fn refuses_when_the_catalog_or_the_grant_changes_while_the_value_is_read() {
    let h = Harness::new();
    h.while_reading(|h| {
        *h.secrets.borrow_mut() = catalog_with("gh-read", "name", "OTHER");
        Ok(())
    });
    assert_eq!(h.read_source().await, "refused:reconfigured");
    *h.secrets.borrow_mut() = config(catalog_json());
    h.while_reading(|h| {
        h.held.borrow_mut().clear();
        Ok(())
    });
    assert_eq!(h.read_source().await, "refused:unauthorized");
    *h.held.borrow_mut() = vec![principal()];
    h.while_reading(|h| {
        *h.secrets.borrow_mut() = catalog_with("gh-read", "destination", "https://x.invalid");
        Ok(())
    });
    assert_eq!(h.read_source().await, "refused:wrong-destination");
}

#[tokio::test(flavor = "local")]
async fn compares_destinations_as_canonical_endpoints_never_as_spellings() {
    let h = Harness::new();
    for destination in ["https://API.github.com/", "https://api.github.com:443"] {
        assert_eq!(h.attempt("gh-read", SOURCE, destination).await, "value-of-gh-read");
    }
    for destination in [
        "https://api.github.com/x",
        "https://api.github.com?x=1",
        "https://u:p@api.github.com",
        "http://api.github.com",
        "api.github.com",
        "https://api.github.com.evil.example",
    ] {
        let read = h.attempt("gh-read", SOURCE, destination).await;
        assert_eq!(read, "refused:wrong-destination", "{destination}");
    }
    // A pin not written canonically is refused at read too (config validation also rejects it).
    *h.secrets.borrow_mut() = catalog_with("gh-read", "destination", &format!("{API}/"));
    assert_eq!(h.read_source().await, "refused:wrong-destination");
    assert_eq!(h.reads.get(), 2);
}

#[tokio::test(flavor = "local")]
async fn reads_a_token_at_the_hand_off_for_the_transports_endpoint_refusing_a_url_off_it() {
    let h = Harness::new();
    let token = feedback_secret_token(
        h.service(),
        FeedbackSecretUse {
            principal_id: PRINCIPAL.to_owned(),
            secret: "gh-read".to_owned(),
            purpose: SOURCE,
        },
    );
    let send = async |endpoint: &str, url: &str| {
        said(
            token(FeedbackTokenHandoff {
                endpoint: endpoint.to_owned(),
                url: url.to_owned(),
            })
            .await,
        )
    };
    let page = format!("{API}/repositories/1/pulls?page=2");
    assert_eq!(send(API, &page).await, "value-of-gh-read");
    // The transport's endpoint is the destination: another endpoint is refused by the pin.
    assert_eq!(
        send("https://ghe.example/api/v3", "https://ghe.example/api/v3/user").await,
        "refused:wrong-destination"
    );
    // A URL that is not on the endpoint it names is refused before anything is read.
    let reads = h.reads.get();
    for url in [
        "https://evil.example/user",
        "https://api.github.com.evil.example/user",
        "https://x:y@api.github.com/user",
        "not a url",
    ] {
        assert_eq!(send(API, url).await, "refused:wrong-destination", "{url}");
    }
    assert_eq!(h.reads.get(), reads);
}

#[test]
fn takes_a_url_under_the_endpoints_path_and_not_beside_it() {
    let endpoint = "https://ghe.example/api/v3";
    for (url, on) in [
        ("https://ghe.example/api/v3", true),
        ("https://ghe.example/api/v3?page=2", true),
        ("https://ghe.example/api/v3/user", true),
        ("https://ghe.example/api/v33/user", false),
        ("https://ghe.example/user", false),
        ("http://ghe.example/api/v3/user", false),
        ("https://ghe.example:8443/api/v3/user", false),
    ] {
        assert_eq!(on_endpoint(endpoint, url), on, "{url}");
    }
}

#[test]
fn is_a_config_error_to_name_a_purpose_without_a_destination_or_to_pin_one_source_for_two_purposes() {
    let check = |secrets: Json| {
        let issues = validate_secret_references(&SecretReferences {
            secrets: Some(&config(secrets)),
            hosts: &[local()],
            agents: &[],
            capability_servers: &[],
        });
        issues.into_iter().map(|issue| issue.path).collect::<Vec<_>>()
    };
    let pin = |name: &str, destination: &str, purpose: &str| json!({ "host": "local", "provider": "env", "name": name, "destination": destination, "purpose": purpose });
    assert_eq!(check(catalog_json()), [""; 0]);
    let unpinned = json!({ "a": { "host": "local", "provider": "env", "name": "A", "purpose": "feedback-source" } });
    assert_eq!(check(unpinned), ["secrets.a.purpose"]);
    let twice = json!({ "a": pin("K", API, "feedback-source"), "b": pin("K", API, "feedback-publisher") });
    assert_eq!(check(twice.clone()), ["secrets.a", "secrets.b"]);
    // A feedback pin is written as a canonical endpoint, so it compares by identity.
    let slashed = format!("{API}/");
    for destination in [
        &slashed,
        "https://API.github.com",
        "https://api.github.com/x/../y",
        "ftp://x",
    ] {
        let issues = check(json!({ "a": pin("A", destination, "feedback-source") }));
        assert_eq!(issues, ["secrets.a.destination"], "{destination}");
    }
    assert_eq!(
        check(json!({ "a": pin("A", "https://ghe.example/api/v3", "feedback-publisher") })),
        [""; 0]
    );
    assert!(shares_pinned_source(Some(&config(twice)), "a", SecretRealm::One));
    // A judge key's implicit purpose and an explicit `review-judge` are the same pin.
    let mut implicit = pin("K", API, "review-judge");
    implicit.as_object_mut().unwrap().remove("purpose");
    assert_eq!(
        check(json!({ "a": implicit, "b": pin("K", API, "review-judge") })),
        [""; 0]
    );
}

#[tokio::test(flavor = "local")]
async fn is_never_a_judges_key() {
    let authorize: AuthorizeSecretUse = Rc::new(|_| Box::pin(async { Ok(()) }));
    let judge = SecretJudgeCredentials::new(SecretJudgeCredentialOptions {
        secrets: Rc::new(|| Some(config(catalog_json()))),
        host: local(),
        authorize,
        authorized_now: Rc::new(|_| true),
        agent_id: "a".to_owned(),
        read: Some(Rc::new(|_, _, _| Box::pin(async { Ok("value".to_owned()) }))),
    });
    let signal = AbortSignal::never();
    let binding = judge.describe(&judge_secret_ref("gh-read"), &signal).await.unwrap();
    assert!(!binding.unwrap().available);
    let use_ = JudgeCredentialUse {
        purpose: "review-judge".to_owned(),
        destination: API.to_owned(),
        grant_ref: "g".to_owned(),
    };
    let sent = judge
        .with_credential(
            &judge_secret_ref("gh-read"),
            &use_,
            &signal,
            Box::new(|_| Box::pin(async { panic!("the value was handed over") })),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(
        sent.downcast_ref::<JudgeSecretRefused>(),
        Some(&JudgeSecretRefused(JudgeSecretRefusal::WrongPurpose))
    );
}

#[tokio::test(flavor = "local")]
async fn stores_the_grant_apart_from_secrets_and_keeps_it_on_rotation() {
    let store = CredentialStore::in_memory().unwrap();
    let issued = store
        .issue(IssueOptions {
            principal: PRINCIPAL.to_owned(),
            permissions: Some(permissions().to_vec()),
            scope: Some(scope()),
            feedback_secrets: Some(vec![entry("gh-read")]),
            ..IssueOptions::default()
        })
        .await
        .unwrap();
    assert_eq!(issued.credential.secrets, None);
    let grants = |store: &CredentialStore| {
        let current = store.current_for_principal(PRINCIPAL);
        current.into_iter().map(|p| p.feedback_secrets).collect::<Vec<_>>()
    };
    assert_eq!(grants(&store), [Some(vec![entry("gh-read")])]);
    store.rotate(&issued.credential.id, Expiry::default()).await.unwrap();
    assert_eq!(grants(&store), [Some(vec![entry("gh-read")])]);
}
