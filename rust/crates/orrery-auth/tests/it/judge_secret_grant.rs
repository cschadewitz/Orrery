//! #701: a secret grant for review-judge use is separate from a grant for delivery to an agent.
//! Neither covers the other; only `*` covers both.
//!
//! `packages/daemon/test/judge-secret-grant-701.test.ts`.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::generated::SECRET_GRANT_SCHEMA;
use orrery_auth::principal::{
    Grant, PresetName, Principal, PrincipalKind, ReviewJudge, SecretGrant, SecretUseQuery, grant_covers,
    local_principal,
};
use orrery_auth::secret_use::bind_secret_use;
use orrery_base::{Json, json};
use orrery_contracts::agents::{SecretPurpose, SecretUse};
use orrery_js::json::from_value;
use pretty_assertions::assert_eq;

use crate::support::{Told, refusal, run};

const BINDING: &str = "h1:00000000000000000000000000000000";
const SOURCE: &str = "s1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DESTINATION: &str = "https://judge.invalid/v0";

const AGENT_USE: SecretUseQuery<'static> = SecretUseQuery {
    secret: "judge-key",
    provider: "env",
    host_id: "local",
    host_binding: BINDING,
    purpose: None,
    destination: None,
    source_binding: None,
};
const JUDGE_USE: SecretUseQuery<'static> = SecretUseQuery {
    purpose: Some(ReviewJudge::ReviewJudge),
    destination: Some(DESTINATION),
    source_binding: Some(SOURCE),
    ..AGENT_USE
};

/// A grant of one entry for `judge-key`, with these fields besides what an agent's has.
fn entry(more: Json) -> Json {
    let mut entry = json!({ "secret": "judge-key", "provider": "env", "host": "local", "binding": BINDING });
    for (name, value) in more.as_object().unwrap() {
        entry[name] = value.clone();
    }
    json!([entry])
}

fn agent_grant() -> SecretGrant {
    from_value(entry(json!({}))).unwrap()
}

fn judge_grant() -> SecretGrant {
    let judged = json!({ "purpose": "review-judge", "destination": DESTINATION, "source": SOURCE });
    from_value(entry(judged)).unwrap()
}

/// Whether a credential can be issued with this grant: what the store makes of
/// `SecretGrantSchema.safeParse(grant).success`, which has to be what the schema itself says.
async fn issues(grant: Json) -> bool {
    let store = CredentialStore::in_memory().unwrap();
    let issued = match from_value::<SecretGrant>(grant.clone()) {
        Ok(secrets) => {
            let options = IssueOptions {
                principal: "ci-bot".to_owned(),
                preset: Some(PresetName::Client),
                secrets: Some(secrets),
                ..IssueOptions::default()
            };
            store.issue(options).await.is_ok()
        }
        Err(_) => false,
    };
    assert_eq!(issued, SECRET_GRANT_SCHEMA.accepts(&grant), "{grant}");
    issued
}

#[test]
fn covers_a_judge_use_only_with_the_same_purpose_and_destination() {
    let judge = judge_grant();
    let covered = |query| grant_covers(Some(&judge), query);
    assert!(covered(JUDGE_USE));
    // Rotating the value at the granted source needs nothing; pointing the id at another source is not covered.
    assert!(!covered(SecretUseQuery {
        source_binding: Some("s1:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        ..JUDGE_USE
    }));
    assert!(!covered(SecretUseQuery {
        destination: Some("https://other.invalid/v0"),
        ..JUDGE_USE
    }));
    assert!(!covered(AGENT_USE));
}

#[test]
fn never_lets_an_agent_grant_cover_a_judge_use() {
    let agent = agent_grant();
    assert!(grant_covers(Some(&agent), AGENT_USE));
    assert!(!grant_covers(Some(&agent), JUDGE_USE));
}

#[test]
fn covers_both_with_a_wildcard() {
    assert!(grant_covers(Some(&Grant::All), JUDGE_USE));
    assert!(grant_covers(Some(&Grant::All), AGENT_USE));
}

#[test]
fn refuses_a_purpose_without_a_destination_and_a_destination_without_a_purpose() {
    run(async {
        for more in [
            json!({ "purpose": "review-judge" }),
            json!({ "purpose": "review-judge", "destination": DESTINATION }),
            json!({ "source": SOURCE }),
            json!({ "destination": DESTINATION }),
            json!({ "purpose": "agent", "destination": "x" }),
        ] {
            assert!(!issues(entry(more)).await);
        }
        // The two that the other tests use.
        assert!(issues(entry(json!({}))).await);
        let judged = json!({ "purpose": "review-judge", "destination": DESTINATION, "source": SOURCE });
        assert!(issues(entry(judged)).await);
    });
}

// ------------------------- bind_secret_use: a synchronous decision for the judge's dispatch boundary

fn owner(secrets: SecretGrant) -> Principal {
    Principal {
        id: "ci-bot".to_owned(),
        kind: PrincipalKind::Credential,
        secrets: Some(secrets),
        ..local_principal()
    }
}

fn judge_use() -> SecretUse {
    SecretUse {
        secret: "judge-key".to_owned(),
        provider: "env".to_owned(),
        host_id: "local".to_owned(),
        host_binding: BINDING.to_owned(),
        agent_id: "a".to_owned(),
        purpose: Some(SecretPurpose::ReviewJudge),
        destination: Some(DESTINATION.to_owned()),
        source_binding: Some(SOURCE.to_owned()),
    }
}

#[test]
fn a_bound_check_answers_from_the_owners_credentials_as_they_are_at_each_call() {
    run(async {
        let current = Rc::new(RefCell::new(vec![owner(judge_grant())]));
        let held = current.clone();
        let authority = Told::owned_by("ci-bot", move |_| held.borrow().clone());
        let Ok(check) = bind_secret_use(Rc::new(authority), "run-1").await else {
            panic!("not bound")
        };
        assert!(check(&[judge_use()]));
        current.replace(Vec::new());
        assert!(!check(&[judge_use()]));
        current.replace(vec![owner(agent_grant())]);
        assert!(!check(&[judge_use()]));
        // Another principal's credential never counts.
        let id = "mallory".to_owned();
        current.replace(vec![Principal {
            id,
            ..owner(Grant::All)
        }]);
        assert!(!check(&[judge_use()]));
    });
}

#[test]
fn refuses_to_bind_a_run_with_no_durable_owner() {
    run(async {
        let everything = || Told::owned_by("ci-bot", |_| vec![owner(Grant::All)]);
        let refused = json!({
            "code": "CONFIG_INVALID",
            "message": "use of secret references is not granted to this run",
            "details": { "reason": "unauthorized" },
        });
        for authority in [
            Told {
                verified: false,
                ..everything()
            },
            Told {
                workflow_id: None,
                ..everything()
            },
            Told {
                owner: None,
                ..everything()
            },
        ] {
            assert_eq!(refusal(bind_secret_use(Rc::new(authority), "run-1").await), refused);
        }
    });
}
