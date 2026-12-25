//! From packages/daemon/test/feedback-trigger-principal.test.ts, without what tests issuing, revoking
//! and reconciling the credentials: that is the `orrery triggers` command's.

use std::path::Path;

use orrery_auth::credentials::{Expiry, IssueOptions};
use orrery_auth::principal::{
    FeedbackSecretGrantEntry, FeedbackSecretProvider, PresetName, ResourceScope, holds, unrestricted,
};
use orrery_base::{ErrorCode, FakeClock};
use orrery_model::FeedbackBindingPrincipal;
use pretty_assertions::assert_eq;

use super::testing::{Enrolled, grant_for, issue};
use super::*;
use crate::testing::lanes::binding;

fn naming(principal: FeedbackBindingPrincipal) -> FeedbackBinding {
    FeedbackBinding {
        principal: Some(principal),
        ..binding()
    }
}

fn use_of(secret: &str, purpose: FeedbackSecretPurpose) -> FeedbackSecretGrantEntry {
    FeedbackSecretGrantEntry {
        secret: secret.to_owned(),
        provider: FeedbackSecretProvider::Env,
        host: "local".to_owned(),
        binding: format!("h1:{}", "1".repeat(32)),
        purpose,
        destination: "https://api.github.com".to_owned(),
        source: format!("s1:{}", "2".repeat(32)),
    }
}

const SOURCE: FeedbackSecretPurpose = FeedbackSecretPurpose::Source;
const PUBLISHER: FeedbackSecretPurpose = FeedbackSecretPurpose::Publisher;

fn both_uses() -> FeedbackSecretGrant {
    vec![use_of("gh-read", SOURCE), use_of("gh-write", PUBLISHER)]
}

#[tokio::test(flavor = "local")]
async fn can_never_answer_an_input_grant_a_permission_write_config_or_touch_a_plan() {
    let t = Enrolled::new().await;
    let principal = resolve_trigger_principal(&t.credentials, &t.binding).unwrap();
    for permission in [
        Permission::InputsAnswer,
        Permission::PermissionsGrant,
        Permission::ConfigWrite,
        Permission::ConfigRead,
        Permission::PlanWrite,
    ] {
        assert!(!holds(&principal, permission), "{permission}");
    }
    assert!(holds(&principal, Permission::RunsStart));
}

#[test]
fn names_the_principal_without_a_colon_which_credential_names_refuse() {
    assert_eq!(trigger_principal_name("fb-1"), "feedback-trigger.fb-1");
    assert_eq!(binding_id_of("feedback-trigger.fb-1"), "fb-1");
    assert_eq!(binding_id_of("someone-else"), "");
}

#[tokio::test(flavor = "local")]
async fn resolves_a_credential_with_the_bindings_token_grant() {
    let store = CredentialStore::in_memory().unwrap();
    let principal = issue(&store, grant_for(&binding(), Some(both_uses()))).await;
    let resolved = resolve_trigger_principal(&store, &naming(principal)).unwrap();
    assert_eq!(resolved.feedback_secrets, Some(both_uses()));
}

#[tokio::test(flavor = "local")]
async fn a_token_grant_names_only_the_bindings_own_two_uses() {
    let store = CredentialStore::in_memory().unwrap();
    let with = |entry| [both_uses(), vec![entry]].concat();
    for tokens in [
        with(use_of("other", SOURCE)),
        vec![use_of("gh-read", PUBLISHER)],
        vec![use_of("gh-write", SOURCE)],
        with(use_of("gh-read", SOURCE)),
    ] {
        assert!(!trigger_token_grant_within(Some(&tokens), &binding()));
        // A credential written with it some way (a hand-edited file) is not this grant.
        let principal = issue(&store, grant_for(&binding(), Some(tokens))).await;
        assert_eq!(resolve_trigger_principal(&store, &naming(principal)), None);
    }
    // The grant against a binding that names other secrets is not within it either.
    let principal = issue(&store, grant_for(&binding(), Some(both_uses()))).await;
    let other = FeedbackBinding {
        publish_secret: "gh-other".to_owned(),
        ..naming(principal)
    };
    assert_eq!(resolve_trigger_principal(&store, &other), None);
}

#[tokio::test(flavor = "local")]
async fn refuses_once_the_credential_is_revoked_or_rotated() {
    let revoked = Enrolled::new().await;
    revoked.revoke().await;
    assert_eq!(resolve_trigger_principal(&revoked.credentials, &revoked.binding), None);

    let rotated = Enrolled::new().await;
    let id = rotated.credential_id();
    rotated.credentials.rotate(id, Expiry::default()).await.unwrap();
    assert_eq!(resolve_trigger_principal(&rotated.credentials, &rotated.binding), None);
}

#[tokio::test(flavor = "local")]
async fn refuses_an_expired_unknown_or_unreadable_credential() {
    let clock = FakeClock::new();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("credentials.json");
    let store = CredentialStore::with(Some(file.clone()), std::rc::Rc::new(clock.clone())).unwrap();
    let options = IssueOptions {
        ttl_ms: Some(1000),
        ..grant_for(&binding(), None)
    };
    let bound = naming(issue(&store, options).await);
    assert!(resolve_trigger_principal(&store, &bound).is_some());
    let unknown = FeedbackBindingPrincipal {
        credential_id: "unknown00000".to_owned(),
        ..bound.principal.clone().unwrap()
    };
    assert_eq!(resolve_trigger_principal(&store, &naming(unknown)), None);
    clock.advance(2000);
    assert_eq!(resolve_trigger_principal(&store, &bound), None);

    let lasting = naming(issue(&store, grant_for(&binding(), None)).await);
    assert!(resolve_trigger_principal(&store, &lasting).is_some());
    write(&file, "broken");
    assert_eq!(resolve_trigger_principal(&store, &lasting), None);
}

/// A file another process wrote, some time later.
fn write(file: &Path, text: &str) {
    std::fs::write(file, text).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    std::fs::File::options()
        .write(true)
        .open(file)
        .unwrap()
        .set_modified(later)
        .unwrap();
}

#[tokio::test(flavor = "local")]
async fn refuses_a_binding_with_no_principal_or_one_named_for_another_binding() {
    let t = Enrolled::new().await;
    let unnamed = FeedbackBinding {
        principal: None,
        ..t.binding.clone()
    };
    assert_eq!(resolve_trigger_principal(&t.credentials, &unnamed), None);
    let other = FeedbackBinding {
        binding_id: "fb-other".to_owned(),
        ..t.binding.clone()
    };
    assert_eq!(resolve_trigger_principal(&t.credentials, &other), None);
}

#[tokio::test(flavor = "local")]
async fn refuses_any_credential_that_is_wider_or_other_than_the_issued_grant() {
    let store = CredentialStore::in_memory().unwrap();
    let issued = || grant_for(&binding(), None);
    let scoped = |workflows, runs| IssueOptions {
        scope: Some(ResourceScope {
            workflows,
            runs,
            plans: None,
        }),
        ..issued()
    };
    let only = |id: &str| Grant::Only(vec![id.to_owned()]);
    let others = [
        IssueOptions {
            principal: issued().principal,
            preset: Some(PresetName::Client),
            ..IssueOptions::default()
        },
        IssueOptions {
            permissions: Some([&TRIGGER_PRINCIPAL_PERMISSIONS[..], &[Permission::InputsAnswer]].concat()),
            ..issued()
        },
        IssueOptions {
            permissions: Some(TRIGGER_PRINCIPAL_PERMISSIONS[1..].to_vec()),
            ..issued()
        },
        scoped(only("address-feedback"), RunScope::All),
        scoped(unrestricted().workflows, RunScope::Owned),
        scoped(only("other-workflow"), RunScope::Owned),
        IssueOptions {
            secrets: Some(Grant::All),
            ..issued()
        },
    ];
    for options in others {
        let principal = issue(&store, options.clone()).await;
        assert_eq!(
            resolve_trigger_principal(&store, &naming(principal)),
            None,
            "{options:?}"
        );
    }
    // Another principal's credential, under this principal's name.
    let theirs = IssueOptions {
        principal: "someone-else".to_owned(),
        ..issued()
    };
    let named = FeedbackBindingPrincipal {
        id: issued().principal,
        ..issue(&store, theirs).await
    };
    assert_eq!(resolve_trigger_principal(&store, &naming(named)), None);
    let principal = issue(&store, issued()).await;
    assert!(resolve_trigger_principal(&store, &naming(principal)).is_some());
}

/// Why the binding as `revision` has no principal; `None` when it has one.
async fn refusal(t: &Enrolled, revision: i64) -> Option<TriggerPrincipalRefusal> {
    resolve_current_trigger_principal(&t.credentials, &t.bindings, &t.binding.binding_id, revision)
        .await
        .unwrap()
        .err()
}

const NOT_CURRENT: Option<TriggerPrincipalRefusal> = Some(TriggerPrincipalRefusal::BindingNotCurrent);
const REVOKED: Option<TriggerPrincipalRefusal> = Some(TriggerPrincipalRefusal::PrincipalRevoked);

#[tokio::test(flavor = "local")]
async fn admits_only_while_the_binding_still_exists_is_enabled_and_is_at_the_sealed_revision() {
    let t = Enrolled::new().await;
    let current = resolve_current_trigger_principal(&t.credentials, &t.bindings, "fb-1", 4).await;
    assert_eq!(current.unwrap().unwrap().binding, t.binding);
    // A batch sealed under an earlier revision is not admitted under a later one.
    assert_eq!(refusal(&t, 3).await, NOT_CURRENT);
    // Disabled since: not current, though the credential is live.
    let disabled = t.disable().await;
    assert_eq!(refusal(&t, 5).await, NOT_CURRENT);
    // Unenrolled: the binding a caller loaded earlier carries no authority.
    t.bindings.remove("fb-1", disabled.revision).await.unwrap();
    assert!(resolve_trigger_principal(&t.credentials, &t.binding).is_some());
    assert_eq!(refusal(&t, 4).await, NOT_CURRENT);
}

#[tokio::test(flavor = "local")]
async fn refuses_a_current_binding_whose_credential_was_revoked() {
    let t = Enrolled::new().await;
    t.revoke().await;
    assert_eq!(refusal(&t, 4).await, REVOKED);
}

#[tokio::test(flavor = "local")]
async fn refuses_when_the_bindings_store_cannot_be_read() {
    let t = Enrolled::new().await;
    std::fs::write(t.bindings_file(), "broken").unwrap();
    let error = resolve_current_trigger_principal(&t.credentials, &t.bindings, "fb-1", 4)
        .await
        .unwrap_err();
    assert!(error.is(ErrorCode::ConfigInvalid), "{error}");
}

/// The partial states an enrollment or an unenrollment leaves when it stops between the two files.
#[tokio::test(flavor = "local")]
async fn admits_nothing_in_a_partial_state_across_the_two_stores() {
    // A credential issued for a binding that was never stored.
    let t = Enrolled::new().await;
    let other = resolve_current_trigger_principal(&t.credentials, &t.bindings, "fb-2", 1).await;
    assert_eq!(other.unwrap().err(), NOT_CURRENT);
    // Stopped after issuing, before recording: the binding names no principal.
    let unnamed = |binding| FeedbackBinding {
        principal: None,
        ..binding
    };
    t.bindings.update("fb-1", 4, unnamed).await.unwrap();
    assert_eq!(refusal(&t, 5).await, REVOKED);
    // Removed before its credential was revoked.
    let removed = Enrolled::new().await;
    removed.remove().await;
    assert_eq!(refusal(&removed, 4).await, NOT_CURRENT);
    assert!(removed.credentials.current(removed.credential_id()).is_ok());
}
