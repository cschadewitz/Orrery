//! #701: the owner-authoritative source of plain-rule judge disclosure grants. A grant is an explicit
//! entry on one of the run's root owner's current credentials, naming exactly the query a prepared
//! judge asks for; revoking, expiring or reissuing without it stops the next send.
//!
//! `packages/daemon/test/judge-disclosure-701.test.ts`.

use std::cell::Cell;
use std::rc::Rc;

use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialInfo, CredentialStore, Expiry, IssueOptions};
use orrery_auth::generated::DISCLOSURE_GRANT_SCHEMA;
use orrery_auth::judge_disclosure::{NO_EXPIRY, bind_judge_disclosure, judge_disclosure};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{
    DisclosureGrant, DisclosureGrantEntry, Grant, Permission, PresetName, ResourceScope, ReviewJudge, RunScope,
};
use orrery_base::{AbortSignal, FakeClock, Json, Result, json};
use orrery_js::date;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_js::regexp::RegExp;
use orrery_judge::plain_rule::PlainRuleActionClass;
use orrery_judge::plain_rule_connection::{
    PlainRuleDisclosureGrant, PlainRuleDisclosureQuery, PlainRuleDisclosureService, PlainRuleGrantState,
    plain_rule_disclosure_query,
};
use pretty_assertions::{assert_eq, assert_ne};

use crate::support::{TokenMode, Told, records, refusal, run};

const JUDGE: &str = "https://judge.invalid/v1/messages";

/// `{ ...config, ...changes }`.
fn asked_by(changes: Json) -> Option<PlainRuleDisclosureQuery> {
    let mut config = json!({ "provider": { "kind": "anthropic" }, "destination": JUDGE, "credential": "judge-key" });
    for (name, value) in changes.as_object().unwrap() {
        config[name] = value.clone();
    }
    plain_rule_disclosure_query(Some(&config), PlainRuleActionClass::Read, &[])
}

fn query() -> PlainRuleDisclosureQuery {
    asked_by(json!({})).unwrap()
}

/// The entry of a grant that is exactly `query`.
fn entry() -> DisclosureGrantEntry {
    let query = query();
    DisclosureGrantEntry {
        purpose: ReviewJudge::ReviewJudge,
        destination: query.destination,
        provider_version: query.provider_version,
        request_schema: query.request_schema,
    }
}

#[track_caller]
fn assert_matches(text: &str, pattern: &str) {
    assert!(RegExp::new(pattern, "").unwrap().test(text), "{text}");
}

struct Setup {
    store: Rc<CredentialStore>,
    audit: Rc<MemoryAuditSink>,
    authority: Rc<Told>,
    clock: FakeClock,
}

impl Setup {
    fn new() -> Self {
        Self::of("casey", "w")
    }

    /// Every run is this owner's and of this workflow.
    fn of(owner: &'static str, workflow_id: &'static str) -> Self {
        let clock = FakeClock::at(date::parse("2026-11-23T10:00:00Z").unwrap());
        let store = Rc::new(CredentialStore::with(None, Rc::new(clock.clone())).unwrap());
        let credentials = store.clone();
        let authority = Told {
            workflow_id: Some(workflow_id),
            ..Told::owned_by(owner, move |id| credentials.current_for_principal(id))
        };
        Setup {
            store,
            audit: Rc::default(),
            authority: Rc::new(authority),
            clock,
        }
    }

    async fn bind(&self) -> Rc<dyn PlainRuleDisclosureService> {
        let bound = bind_judge_disclosure(self.authority.clone(), Some(self.audit.clone()), "run-1").await;
        bound.unwrap_or_else(|error| panic!("{error:?}"))
    }

    /// `casey`'s owner credential that grants `query`.
    async fn issue(&self) -> CredentialInfo {
        self.issue_with(|_| {}).await
    }

    async fn issue_with(&self, change: impl FnOnce(&mut IssueOptions)) -> CredentialInfo {
        let mut options = IssueOptions {
            principal: "casey".to_owned(),
            preset: Some(PresetName::Owner),
            disclosures: Some(vec![entry()]),
            ..IssueOptions::default()
        };
        change(&mut options);
        self.store.issue(options).await.unwrap().credential
    }

    fn last_record(&self) -> Json {
        records(&self.audit).pop().unwrap()
    }
}

fn recorded(outcome: &str, reason: Option<&str>) -> Json {
    let mut record = json!({
        "event": "judge.disclosure",
        "transport": "engine",
        "actor": { "principal": "casey", "kind": "credential" },
        "target": { "runId": "run-1", "destination": JUDGE },
        "outcome": outcome,
    });
    if let Some(reason) = reason {
        record["code"] = json!("CONFIG_INVALID");
        record["reason"] = json!(reason);
    }
    record
}

const NONE_HELD: &str = "no current disclosure grant for this destination and provider";

/// `service.find(query, signal)`.
async fn find(service: &Rc<dyn PlainRuleDisclosureService>) -> Option<PlainRuleDisclosureGrant> {
    service.find(&query(), &AbortSignal::never()).await.unwrap()
}

fn now(service: &Rc<dyn PlainRuleDisclosureService>, grant_ref: &str) -> Option<PlainRuleGrantState> {
    service.current_now(grant_ref).unwrap()
}

async fn current(service: &Rc<dyn PlainRuleDisclosureService>, grant_ref: &str) -> Option<PlainRuleGrantState> {
    service.current(grant_ref, &AbortSignal::never()).await.unwrap()
}

#[test]
fn derives_the_query_from_the_judge_config_as_preparation_asks_it() {
    let query = query();
    assert_eq!(query.purpose, "review-judge");
    assert_eq!(query.destination, JUDGE);
    // The judge's wire format keeps its pre-rename name.
    assert_eq!(query.request_schema, "orca-plain-rule-request/v1");
    assert_matches(&query.provider_version, "^plain-rule-provider/v1:sha256:[0-9a-f]{64}$");
    // A different provider or model is a different disclosure.
    let other = asked_by(json!({ "provider": { "kind": "openai-compatible", "model": "m" } })).unwrap();
    assert_ne!(other.provider_version, query.provider_version);
    assert_eq!(asked_by(json!({ "provider": { "kind": "nope" } })), None);
    let class = PlainRuleActionClass::Read;
    assert_eq!(plain_rule_disclosure_query(Some(&json!({})), class, &[]), None);
}

#[test]
fn only_an_explicit_exact_entry_is_a_grant_with_no_wildcard_and_no_preset_that_includes_one() {
    run(async {
        // Whether a credential can be issued with this grant, which has to be what the schema says.
        let issues = async |grant: Json| {
            let issued = match from_value::<DisclosureGrant>(grant.clone()) {
                Ok(disclosures) => {
                    let options = IssueOptions {
                        principal: "casey".to_owned(),
                        preset: Some(PresetName::Owner),
                        disclosures: Some(disclosures),
                        ..IssueOptions::default()
                    };
                    Setup::new().store.issue(options).await.is_ok()
                }
                Err(_) => false,
            };
            assert_eq!(issued, DISCLOSURE_GRANT_SCHEMA.accepts(&grant), "{grant}");
            issued
        };
        assert!(issues(json!([entry()])).await);
        assert!(!issues(json!("*")).await);
        let changed = |name: &str, value: &str| {
            let mut entry = to_value(&entry());
            entry[name] = json!(value);
            json!([entry])
        };
        assert!(!issues(changed("extra", "1")).await);
        assert!(!issues(changed("providerVersion", "v1")).await);
        for preset in PresetName::ALL {
            let s = Setup::new();
            let issued = s
                .issue_with(|options| {
                    options.preset = Some(*preset);
                    options.disclosures = None;
                })
                .await;
            assert_eq!(issued.disclosures, None, "{preset:?}");
        }
    });
}

#[test]
fn finds_a_current_grant_of_the_runs_root_owner_and_nothing_for_another_query() {
    run(async {
        let s = Setup::new();
        s.issue_with(|options| options.disclosures = None).await;
        assert_eq!(find(&s.bind().await).await, None);
        assert_eq!(s.last_record(), recorded("denied", Some(NONE_HELD)));

        s.issue().await;
        let service = s.bind().await;
        let grant = find(&service).await.unwrap();
        assert_eq!(grant.query, query());
        assert_eq!(grant.expires_at, NO_EXPIRY);
        assert_matches(&grant.grant_ref, "^disclosure:[0-9a-f]{32}$");
        assert_matches(&grant.revision, "^r1:[0-9a-f]{32}$");
        assert_eq!(s.last_record(), recorded("succeeded", None));

        let asked = s.audit.records.borrow().len();
        let zeros = format!("plain-rule-provider/v1:sha256:{}", "0".repeat(64));
        // Another disclosure is looked for and recorded; what is no query of this service is not.
        for (change, recorded) in [
            (
                &(|q: &mut PlainRuleDisclosureQuery| q.destination = "https://other.invalid/v1/messages".to_owned())
                    as &dyn Fn(&mut PlainRuleDisclosureQuery),
                1,
            ),
            (&|q| q.provider_version = zeros.clone(), 2),
            (&|q| q.request_schema = "other".to_owned(), 2),
            (&|q| q.purpose = "agent".to_owned(), 2),
        ] {
            let mut changed = query();
            change(&mut changed);
            assert_eq!(service.find(&changed, &AbortSignal::never()).await.unwrap(), None);
            assert_eq!(s.audit.records.borrow().len(), asked + recorded);
        }
        let state = PlainRuleGrantState {
            revision: grant.revision,
            expires_at: NO_EXPIRY.to_owned(),
        };
        assert_eq!(now(&service, &grant.grant_ref), Some(state.clone()));
        assert_eq!(current(&service, &grant.grant_ref).await, Some(state));
        // The rechecks are not recorded: the decision they repeat is.
        assert_eq!(s.audit.records.borrow().len(), asked + 2);
        assert_eq!(now(&service, "disclosure:unknown"), None);
    });
}

#[test]
fn stops_at_once_when_the_credential_is_revoked_expires_or_is_reissued_without_the_entry() {
    run(async {
        let s = Setup::new();
        let credential = s.issue().await;
        let service = s.bind().await;
        let grant = find(&service).await.unwrap();
        s.store.revoke(&credential.id).await.unwrap();
        assert_eq!(now(&service, &grant.grant_ref), None);
        assert_eq!(current(&service, &grant.grant_ref).await, None);

        let timed = s.issue_with(|options| options.ttl_ms = Some(60_000)).await;
        let grant = find(&service).await.unwrap();
        assert_eq!(Some(&grant.expires_at), timed.expires_at.as_ref());
        s.clock.advance(60_000);
        assert_eq!(now(&service, &grant.grant_ref), None);

        s.issue_with(|options| options.disclosures = None).await;
        assert_eq!(find(&service).await, None);
    });
}

#[test]
fn stops_at_once_when_the_runs_durable_ownership_is_lost_and_stays_stopped() {
    run(async {
        let s = Setup::new();
        s.issue().await;
        let service = s.bind().await;
        let grant = find(&service).await.unwrap();
        s.authority.durable_now.set(false);
        assert_eq!(now(&service, &grant.grant_ref), None);
        assert_eq!(current(&service, &grant.grant_ref).await, None);
        assert_eq!(find(&service).await, None);
        assert_eq!(
            s.last_record(),
            recorded("denied", Some("run ownership is not durable"))
        );
    });
}

#[test]
fn refuses_a_destination_the_judge_sender_would_refuse_and_ignores_the_judges_own_limits() {
    for destination in [
        "http://judge.invalid/v1",
        "https://user:pw@judge.invalid/v1",
        "https://judge.invalid/v1?x=1",
    ] {
        assert_eq!(asked_by(json!({ "destination": destination })), None);
    }
    let limited = asked_by(json!({ "limits": { "timeoutMs": 1000, "maxCallsPerDay": 5 } }));
    assert_eq!(limited, Some(query()));
}

#[test]
fn a_rotated_credential_is_a_new_grant_so_the_old_reference_stops_and_a_new_find_covers_it() {
    run(async {
        let s = Setup::new();
        let credential = s.issue().await;
        let service = s.bind().await;
        let before = find(&service).await.unwrap();
        s.store.rotate(&credential.id, Expiry::default()).await.unwrap();
        assert_eq!(now(&service, &before.grant_ref), None);
        let after = find(&service).await.unwrap();
        assert_ne!(after.grant_ref, before.grant_ref);
    });
}

#[test]
fn counts_only_the_owners_credentials_whose_workflow_scope_includes_the_runs_root_workflow() {
    run(async {
        let s = Setup::of("casey", "release::step");
        for (workflow, covered) in [("other", false), ("release", true)] {
            s.issue_with(|options| {
                options.preset = None;
                options.permissions = Some(vec![Permission::RunsRead]);
                options.scope = Some(ResourceScope {
                    workflows: Grant::Only(vec![workflow.to_owned()]),
                    runs: RunScope::Owned,
                    plans: None,
                });
            })
            .await;
            assert_eq!(find(&s.bind().await).await.is_some(), covered);
        }
        // Another principal's grant never counts.
        let s = Setup::of("someone-else", "w");
        s.issue().await;
        assert_eq!(find(&s.bind().await).await, None);
    });
}

#[test]
fn refuses_to_bind_without_a_run_root_or_a_durable_owner() {
    run(async {
        let base = || Told::owned_by("casey", |_| Vec::new());
        for authority in [
            Told {
                durable_now: Cell::new(false),
                ..base()
            },
            Told {
                workflow_id: None,
                ..base()
            },
            Told { owner: None, ..base() },
            Told {
                verified: false,
                ..base()
            },
        ] {
            assert_eq!(
                refusal(bind_judge_disclosure(Rc::new(authority), None, "r").await),
                json!({
                    "code": "CONFIG_INVALID",
                    "message": "judge disclosure is not granted to this run",
                    "details": { "reason": "unauthorized" },
                })
            );
        }
    });
}

#[test]
fn carries_the_grant_through_rotation_and_keeps_it_in_the_credentials_file() {
    run(async {
        let s = Setup::new();
        let credential = s.issue().await;
        assert_eq!(credential.disclosures, Some(vec![entry()]));
        let rotated = s.store.rotate(&credential.id, Expiry::default()).await.unwrap();
        assert_eq!(rotated.credential.disclosures, Some(vec![entry()]));
    });
}

#[test]
fn the_ownership_stores_synchronous_check_reads_the_durable_record_and_an_unreadable_one_is_false() {
    run(async {
        let dir = tempfile::Builder::new().prefix("orrery-701-owner-").tempdir().unwrap();
        let file = dir.path().join("ownership.json");
        let store = OwnershipStore::open(&file).unwrap();
        store.record("root-1", "casey").unwrap();
        store.settle().await;
        assert!(store.is_durable_owner_now("root-1", "casey"));
        assert!(!store.is_durable_owner_now("root-1", "someone"));
        std::fs::write(&file, "not json").unwrap();
        assert!(!store.is_durable_owner_now("root-1", "casey"));
        std::fs::remove_file(&file).unwrap();
        assert!(!store.is_durable_owner_now("root-1", "casey"));
    });
}

/// `credentialJudgeDisclosure`: the service over the daemon's own stores, whose files are read again
/// each time.
#[test]
fn a_run_loses_its_grant_with_its_record_in_the_ownership_file_or_with_the_credentials_file() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let ownership_file = dir.path().join("ownership.json");
        let ownership = OwnershipStore::open(&ownership_file).unwrap();
        ownership.record("root", "casey").unwrap();
        ownership.settle().await;
        let mode = TokenMode::owned_in(ownership, "w", Rc::new(FakeClock::new()));
        let options = IssueOptions {
            principal: "casey".to_owned(),
            preset: Some(PresetName::Owner),
            disclosures: Some(vec![entry()]),
            ..IssueOptions::default()
        };
        mode.credentials.issue(options).await.unwrap();
        let bind = judge_disclosure(mode.authority.clone(), Some(mode.audit.clone()));
        let bound: Result<_> = bind("child".to_owned()).await;
        let service = bound.unwrap_or_else(|error| panic!("{error:?}"));
        let grant = find(&service).await.unwrap();
        // The run that asks is named, and not its root.
        assert_eq!(records(&mode.audit)[0]["target"]["runId"], "child");
        let durable = std::fs::read_to_string(&ownership_file).unwrap();
        for lost in [
            "not json",
            r#"{"version":1,"runs":{}}"#,
            r#"{"version":1,"runs":{"root":"mallory"}}"#,
        ] {
            std::fs::write(&ownership_file, lost).unwrap();
            assert_eq!(now(&service, &grant.grant_ref), None);
            std::fs::write(&ownership_file, &durable).unwrap();
            assert!(now(&service, &grant.grant_ref).is_some());
        }
        // A run that nobody is recorded as owning.
        assert!(bind("orphan".to_owned()).await.is_err());
    });
}

/// The reference and the revision that the TypeScript gives these two credentials: a judge's record of
/// a grant means the same to both daemons.
#[test]
fn names_a_grant_as_the_typescript_does() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let destination = "https://judge.invalid/v1/\u{e9}\u{2028}\u{7f}\"";
        let held = |id: &str, expires_at: Option<&str>| {
            // The fields of the entry are in another order than the schema has them.
            let mut record = json!({
                "id": id,
                "principal": "casey",
                "secretSha256": "0".repeat(64),
                "permissions": [],
                "scope": { "workflows": "*", "runs": "all" },
                "createdAt": "2026-11-23T10:00:00.000Z",
                "disclosures": [{
                    "requestSchema": query().request_schema,
                    "providerVersion": query().provider_version,
                    "destination": destination,
                    "purpose": "review-judge",
                }],
            });
            if let Some(at) = expires_at {
                record["expiresAt"] = json!(at);
            }
            record
        };
        let (first, second) = (
            held("AAAAAAAAAAAA", None),
            held("BBBBBBBBBBBB", Some("2099-01-01T00:00:00.000Z")),
        );
        let written = |credentials: &[&Json]| {
            std::fs::write(&file, stringify(&json!({ "version": 1, "credentials": credentials }))).unwrap();
            Rc::new(CredentialStore::open(&file).unwrap())
        };
        let asked = PlainRuleDisclosureQuery {
            destination: destination.to_owned(),
            ..query()
        };
        let lasting = (
            "disclosure:6686b8723ff1e53fc286cd470c4b1493",
            "r1:abb25381a37a582319e649a95ee923b0",
            NO_EXPIRY,
        );
        let timed = (
            "disclosure:32a45df2db8456086247e95d21ccf2ed",
            "r1:795f5de516ce20173563f35533c37cd2",
            "2099-01-01T00:00:00.000Z",
        );
        for (credentials, expected) in [
            (&[&first] as &[&Json], lasting),
            (&[&second], timed),
            // Of two that cover it, the one whose reference is first.
            (&[&first, &second], timed),
        ] {
            let store = written(credentials);
            let authority = Told::owned_by("casey", move |id| store.current_for_principal(id));
            let bound = bind_judge_disclosure(Rc::new(authority), None, "r").await;
            let service = bound.unwrap_or_else(|error| panic!("{error:?}"));
            let grant = service.find(&asked, &AbortSignal::never()).await.unwrap().unwrap();
            assert_eq!(
                (
                    grant.grant_ref.as_str(),
                    grant.revision.as_str(),
                    grant.expires_at.as_str()
                ),
                expected
            );
        }
    });
}
