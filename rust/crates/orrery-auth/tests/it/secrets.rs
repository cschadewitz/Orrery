//! What a credential says of secrets: `packages/daemon/test/secret-use-authority-336.test.ts`, as far as it is
//! about grants and the credential store. The decision itself (`secret-use.ts`) is tested in
//! secret_use_authority.rs.

use std::rc::Rc;

use orrery_auth::credentials::{CredentialStore, Expiry, IssueOptions};
use orrery_auth::principal::{
    FeedbackSecretGrant, FeedbackSecretGrantEntry, Grant, PresetName, PrincipalKind, ReviewJudge, SecretGrant,
    SecretUseQuery, feedback_grant_covers, grant_covers, workflow_allowed,
};
use orrery_auth::{Permission, Principal, holds};
use orrery_base::FakeClock;
use orrery_js::json::{self, Value};
use orrery_vectors::load;
use pretty_assertions::assert_eq;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::support::run;

fn read<T: DeserializeOwned>(value: &Value) -> T {
    json::from_value(value.clone()).unwrap()
}

#[test]
fn a_grant_covers_what_it_covers_in_typescript() {
    load("auth/secrets.covers").check(|case| {
        let input = json::parse(&case.input).unwrap();
        let (its, use_) = (&input["principal"], &input["use"]);
        let principal = Principal {
            id: "ci-bot".to_owned(),
            kind: PrincipalKind::Credential,
            credential_id: None,
            permissions: read(&its["permissions"]),
            scope: read(&its["scope"]),
            secrets: its.get("secrets").map(read),
            capabilities: None,
            disclosures: None,
            feedback_secrets: None,
            expires_at: None,
            device: its.get("device").map(read),
            mobile_permissions: None,
        };
        let text = |name: &str| use_.get(name).and_then(Value::as_str);
        let query = SecretUseQuery {
            secret: text("secret").unwrap(),
            provider: text("provider").unwrap(),
            host_id: text("hostId").unwrap(),
            host_binding: text("hostBinding").unwrap(),
            purpose: use_.get("purpose").map(read::<ReviewJudge>),
            destination: text("destination"),
            source_binding: text("sourceBinding"),
        };
        orrery_vectors::Answer::json(&[
            holds(&principal, Permission::SecretsUse),
            workflow_allowed(&principal.scope, input["workflowId"].as_str().unwrap()),
            grant_covers(principal.secrets.as_ref(), query),
        ])
    });
}

#[test]
fn a_feedback_grant_covers_exactly_one_use() {
    load("auth/secrets.feedback").check(|case| {
        let input = json::parse(&case.input).unwrap();
        let grant: Option<FeedbackSecretGrant> = input.get("grant").map(read);
        let use_: FeedbackSecretGrantEntry = read(&input["use"]);
        orrery_vectors::Answer::json(&feedback_grant_covers(grant.as_ref(), &use_))
    });
}

fn token() -> SecretGrant {
    let binding = format!("h1:{}", "a".repeat(32));
    read(&json!([{ "secret": "token", "provider": "env", "host": "local", "binding": binding }]))
}

/// The client preset's permissions, and `secrets.use`.
fn client(principal: &str, secrets: Option<SecretGrant>) -> IssueOptions {
    let mut permissions = PresetName::Client.permissions();
    permissions.push(Permission::SecretsUse);
    IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions),
        scope: Some(PresetName::Client.scope()),
        secrets,
        ..IssueOptions::default()
    }
}

fn preset(principal: &str, preset: PresetName) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    }
}

/// Of each current credential of `principal`: whether it may use secrets at all, and which.
fn held(store: &CredentialStore, principal: &str) -> Vec<(bool, Option<SecretGrant>)> {
    let principals = store.current_for_principal(principal).into_iter();
    principals
        .map(|its| (holds(&its, Permission::SecretsUse), its.secrets))
        .collect()
}

#[test]
fn a_grant_is_kept_across_rotation() {
    run(async {
        let store = CredentialStore::in_memory().unwrap();
        let issued = store.issue(client("ci-bot", Some(token()))).await.unwrap();
        let rotated = store.rotate(&issued.credential.id, Expiry::default()).await.unwrap();
        assert_ne!(rotated.credential.id, issued.credential.id);
        assert_eq!(json::to_value(&rotated.credential)["secrets"], json::to_value(&token()));
        // The old one is gone, and the new one grants the same.
        assert_eq!(held(&store, "ci-bot"), [(true, Some(token()))]);
    });
}

#[test]
fn the_owner_preset_grants_every_reference_and_no_other_does() {
    run(async {
        let store = CredentialStore::in_memory().unwrap();
        let owner = store.issue(preset("someone", PresetName::Owner)).await.unwrap();
        let shown = json::to_value(&owner.credential);
        assert_eq!(shown["secrets"], "*");
        let permissions = shown["permissions"].as_array().unwrap();
        assert!(permissions.contains(&json!("secrets.use")) && permissions.contains(&json!("secrets.read")));
        assert_eq!(held(&store, "someone"), [(true, Some(Grant::All))]);
        for name in [PresetName::Client, PresetName::Operator] {
            let principal = format!("{name:?}");
            store.issue(preset(&principal, name)).await.unwrap();
            assert_eq!(held(&store, &principal), [(false, None)], "{principal}");
        }
        // A grant of every reference to one that may use none is a grant of none.
        let viewer = IssueOptions {
            secrets: Some(Grant::All),
            ..preset("viewer", PresetName::Client)
        };
        store.issue(viewer).await.unwrap();
        assert_eq!(held(&store, "viewer"), [(false, Some(Grant::All))]);
    });
}

#[test]
fn credentials_are_read_as_they_are_now_and_only_their_own_principals() {
    run(async {
        let clock = Rc::new(FakeClock::at(1_795_348_800_000));
        let store = CredentialStore::with(None, clock.clone()).unwrap();
        store.issue(preset("mallory", PresetName::Owner)).await.unwrap();
        assert_eq!(held(&store, "alice"), []);
        let issued = store.issue(preset("alice", PresetName::Owner)).await.unwrap();
        assert_eq!(held(&store, "alice"), [(true, Some(Grant::All))]);
        assert!(store.revoke(&issued.credential.id).await.unwrap());
        assert_eq!(held(&store, "alice"), []);
        let short = IssueOptions {
            ttl_ms: Some(60_000),
            ..preset("alice", PresetName::Owner)
        };
        store.issue(short).await.unwrap();
        store.issue(client("alice", Some(token()))).await.unwrap();
        // Each credential on its own: nothing joins what two of them grant.
        assert_eq!(held(&store, "alice"), [(true, Some(Grant::All)), (true, Some(token()))]);
        clock.advance(61_000);
        assert_eq!(held(&store, "alice"), [(true, Some(token()))]);
    });
}
