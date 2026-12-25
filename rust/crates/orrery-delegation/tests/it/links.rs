//! A link to an enrolled member is checked before the credential is sent, and again on every connection.
//! From packages/daemon/test/enrollment-purposes-2011.test.ts.

use std::rc::Rc;

use orrery_auth::credentials::IssueOptions;
use orrery_auth::operations::OPERATIONS;
use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{Clock, Json, OrreryError, Result, SystemClock, json};
use orrery_core::features::only_features;
use orrery_delegation::enrollment::*;
use orrery_delegation::links::*;
use orrery_delegation::purposes::EnrollmentPurpose::{self, Dashboard, Delegation};
use orrery_delegation::remote::remote_profile;
use orrery_js::{date, regexp};
use orrery_model::RemoteDaemonSpec;
use orrery_testkit::local;

use crate::member::*;

const PROOF: &str = "/link/proof";

fn link_at(hub: &Hub, remote: &RemoteDaemonSpec, purpose: EnrollmentPurpose, now: i64) -> Result<EnrolledLink> {
    enrolled_link(&hub.dir(), remote, remote_profile(remote).unwrap(), purpose, now)
}

fn link(hub: &Hub, purpose: EnrollmentPurpose) -> Result<EnrolledLink> {
    link_at(hub, &spec(json!({})), purpose, SystemClock.now())
}

async fn through(link: &EnrolledLink, daemon: &Rc<Member>) -> Result<LinkedDaemon> {
    linked_daemon(link, daemon.connect(), LinkCheckOptions::default()).await
}

/// As a hub's reader would: the link, then one connection on which `reads` are asked once both checks
/// have passed. Gives the principal the member answered for.
async fn read(hub: &Hub, member: &Rc<Member>, purpose: EnrollmentPurpose, reads: &[&str]) -> Result<String> {
    let daemon = through(&link(hub, purpose)?, member).await?;
    for method in reads {
        let _ = daemon.call(method, json!({})).await;
    }
    Ok(daemon.discovery.principal_id.clone())
}

fn details(error: &OrreryError) -> Json {
    json!(error.details())
}

/// A hub with both enrollments, and a member that has been asked nothing since.
async fn enrolled() -> (Hub, Rc<Member>, Enrollment) {
    let (hub, member) = (Hub::new(), Member::start());
    hub.enroll(&member, Delegation).await.unwrap();
    let dashboard = hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
    member.forget();
    (hub, member, dashboard)
}

/// The refusal of a link, which reached nothing.
#[track_caller]
fn refused(link: Result<EnrolledLink>, reason: &str, says: &str) {
    let error = link.unwrap_err();
    let details = details(&error);
    assert_eq!(error.code().as_str(), "DELEGATION_REFUSED");
    assert_eq!(
        (&details["reason"], &details["purpose"]),
        (&json!(reason), &json!("dashboard"))
    );
    assert!(error.message().contains(says), "{error}");
}

#[test]
fn refuses_a_member_that_is_not_enrolled_for_the_dashboard_though_it_is_for_delegation() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        refused(link(&hub, Dashboard), "not-enrolled", "does not send it a credential");
        assert!(link(&hub, Delegation).is_ok());
    });
}

#[test]
fn refuses_a_record_that_is_unreadable_another_purposes_or_another_remotes() {
    local(async {
        let (hub, _member, _) = enrolled().await;
        let file = hub.file("member.dashboard.json");
        let good = std::fs::read(&file).unwrap();
        // The delegation record in its place: a client credential must never be read as the hub's.
        std::fs::copy(hub.file("member.json"), &file).unwrap();
        refused(link(&hub, Dashboard), "not-enrolled", "Nothing was sent");
        std::fs::write(&file, "{").unwrap();
        refused(link(&hub, Dashboard), "not-enrolled", "Nothing was sent");
        std::fs::write(&file, good).unwrap();
        // Another remote's record and credential, copied under this remote's name.
        std::fs::copy(&file, hub.file("other.dashboard.json")).unwrap();
        let other = spec(json!({ "id": "other" }));
        refused(
            link_at(&hub, &other, Dashboard, SystemClock.now()),
            "not-enrolled",
            "is not enrolled",
        );
    });
}

#[test]
fn refuses_a_route_other_than_the_enrolled_one() {
    local(async {
        let (hub, _member, _) = enrolled().await;
        for moved in [
            json!({ "destination": "ops@elsewhere.example" }),
            json!({ "remotePort": 7000 }),
        ] {
            let link = link_at(&hub, &spec(moved), Dashboard, SystemClock.now());
            refused(link, "not-enrolled", "Nothing was sent");
        }
    });
}

#[test]
fn refuses_a_credential_on_file_that_is_not_the_enrolled_one() {
    local(async {
        let (hub, _member, dashboard) = enrolled().await;
        let delegation = read_enrollment(&hub.file("member.json"), Delegation).unwrap().unwrap();
        let token_file = hub.file(&dashboard.token_file.unwrap());
        // The delegation credential under the dashboard generation's name.
        std::fs::copy(hub.file(&delegation.token_file.unwrap()), &token_file).unwrap();
        refused(link(&hub, Dashboard), "not-enrolled", "Nothing was sent");
        std::fs::write(&token_file, "not a token").unwrap();
        refused(
            link(&hub, Dashboard),
            "credential-missing",
            "does not hold an Orrery token",
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o640)).unwrap();
            refused(link(&hub, Dashboard), "credential-missing", "readable by other users");
        }
        std::fs::remove_file(&token_file).unwrap();
        refused(link(&hub, Dashboard), "credential-missing", "the file cannot be read");
    });
}

#[test]
fn refuses_an_expired_credential_a_flag_that_is_off_and_an_enrollment_under_way() {
    local(async {
        let (hub, member, dashboard) = enrolled().await;
        let expires = date::parse(&dashboard.expires_at.unwrap()).unwrap();
        let remote = spec(json!({}));
        let error = link_at(&hub, &remote, Dashboard, expires).unwrap_err();
        assert!(
            regexp!("expired on .* Nothing was sent").test(error.message()),
            "{error}"
        );
        assert_eq!(
            details(&error),
            json!({ "reason": "credential-missing", "profile": "member", "purpose": "dashboard", "expired": true })
        );
        assert!(link_at(&hub, &remote, Dashboard, expires - 1).is_ok());
        // The remote's one lock, held by a process this host cannot judge.
        let lock = hub.file("member.json.lock");
        std::fs::write(&lock, json!({ "pid": 1, "host": "elsewhere" }).to_string()).unwrap();
        refused(link(&hub, Dashboard), "enrollment-in-progress", "Nothing was sent");
        std::fs::remove_file(lock).unwrap();
        let _off = only_features(&[]);
        refused(link(&hub, Dashboard), "not-enrolled", "daemon-dashboard");
        // Delegation's link needs no flag.
        read(&hub, &member, Delegation, &[]).await.unwrap();
    });
}

#[test]
fn asks_a_daemon_whose_first_credentialed_answer_names_a_different_workspace_nothing_else() {
    local(async {
        let (hub, member, _) = enrolled().await;
        // Past the proof, the daemon's own answers are still held to the enrolled workspace.
        *member.hello_names.borrow_mut() = Some(OTHER_WORKSPACE.to_owned());
        let error = read(&hub, &member, Dashboard, &["dashboard.overview"])
            .await
            .unwrap_err();
        assert!(
            error.message().contains("this is not the daemon that was enrolled"),
            "{error}"
        );
        assert_eq!(
            (&details(&error)["reason"], &details(&error)["changed"]),
            (&json!("scope-changed"), &json!("workspace"))
        );
        // Refused on its first answer: no read was asked of it.
        assert_eq!(member.asked(), ["hello"]);
    });
}

#[test]
fn refuses_a_daemon_that_answers_for_another_principal_than_the_enrolled_one() {
    local(async {
        let (hub, member, _) = enrolled().await;
        *member.answers_for.borrow_mut() = Some("someone-else".to_owned());
        let error = read(&hub, &member, Dashboard, &["dashboard.overview"])
            .await
            .unwrap_err();
        assert_eq!(
            (&details(&error)["reason"], &details(&error)["changed"]),
            (&json!("scope-changed"), &json!("principal"))
        );
        assert_eq!(member.asked(), ["hello", "operator.discover"]);
    });
}

#[test]
fn asks_for_the_proof_without_the_credential_then_sends_it_on_that_same_connection() {
    local(async {
        let (hub, member, dashboard) = enrolled().await;
        let principal = read(&hub, &member, Dashboard, &["dashboard.overview"]).await.unwrap();
        assert_eq!(principal, dashboard.principal_id);
        let rpc = ("/rpc".to_owned(), Some(dashboard.credential_id));
        assert_eq!(
            member.received(),
            [(PROOF.to_owned(), None), rpc.clone(), rpc.clone(), rpc]
        );
        assert_eq!(member.asked(), ["hello", "operator.discover", "dashboard.overview"]);
        // One connection: what the proof said is about the daemon the credential went to.
        let requests = member.requests.borrow();
        assert!(
            requests
                .iter()
                .all(|request| request.connection == requests[0].connection)
        );
    });
}

#[test]
fn never_sends_the_credential_to_a_daemon_that_now_serves_a_different_workspace() {
    local(async {
        let (hub, member, _) = enrolled().await;
        // The same machine, port and credentials file; another workspace behind them.
        OTHER_WORKSPACE.clone_into(&mut member.workspace_id.borrow_mut());
        let error = read(&hub, &member, Dashboard, &["dashboard.overview"])
            .await
            .unwrap_err();
        let says = regexp!("did not prove it is the workspace enrolled .* The credential was not sent");
        assert!(says.test(error.message()), "{error}");
        assert_eq!(
            details(&error),
            json!({ "reason": "scope-changed", "profile": "member", "purpose": "dashboard", "changed": "workspace" })
        );
        assert_eq!(member.received(), [(PROOF.to_owned(), None)]);
        assert!(member.never_sent_a_credential());
    });
}

#[test]
fn refuses_another_store_behind_the_enrolled_host_and_port_whatever_workspace_it_claims() {
    local(async {
        let (hub, _member, dashboard) = enrolled().await;
        // A daemon that names the enrolled workspace but does not hold the credential's record.
        let other = Member::start();
        let link = link(&hub, Dashboard).unwrap();
        let error = through(&link, &other).await.err().unwrap();
        assert_eq!(details(&error)["reason"], json!("scope-changed"));
        // Nor one that holds a credential of the same principal under another id.
        let options = IssueOptions {
            principal: dashboard.principal_id,
            preset: Some(PresetName::Dashboard),
            ..Default::default()
        };
        other.credentials.issue(options).await.unwrap();
        assert!(through(&link, &other).await.is_err());
        assert_eq!(other.received().len(), 2);
        assert!(other.never_sent_a_credential());
    });
}

#[test]
fn a_daemon_that_cannot_answer_the_proof_is_sent_nothing() {
    local(async {
        let (hub, member, _) = enrolled().await;
        for (proof, status, says) in [
            (
                Proof::None,
                404,
                r"did not answer the workspace proof \(HTTP 404\).* The credential was not sent",
            ),
            (
                Proof::TooMany,
                429,
                r"no more workspace proofs for now .*The credential was not sent.*Try again shortly",
            ),
        ] {
            member.proof.set(proof);
            let error = read(&hub, &member, Dashboard, &["dashboard.overview"])
                .await
                .unwrap_err();
            let says = orrery_js::regexp::RegExp::new(says, "").unwrap();
            assert!(says.test(error.message()), "{error}");
            assert_eq!(
                details(&error),
                json!({ "reason": "workspace-unconfirmed", "profile": "member", "purpose": "dashboard", "status": status })
            );
        }
        assert!(member.never_sent_a_credential());
    });
}

#[test]
fn refuses_a_proof_that_was_given_for_another_request_and_one_that_means_nothing() {
    local(async {
        let (hub, member, _) = enrolled().await;
        // It proves once, honestly; the nonce is this request's, so the same answer never serves again.
        member.proof.set(Proof::Replays);
        read(&hub, &member, Dashboard, &[]).await.unwrap();
        member.forget();
        for proof in [Proof::Replays, Proof::Garbage] {
            member.proof.set(proof);
            let error = read(&hub, &member, Dashboard, &[]).await.unwrap_err();
            assert_eq!(details(&error)["reason"], json!("scope-changed"));
        }
        assert!(member.never_sent_a_credential());
    });
}

#[test]
fn when_the_connection_that_proved_closes_nothing_is_sent() {
    local(async {
        let (hub, member, _) = enrolled().await;
        member.proof.set(Proof::Closes);
        let error = read(&hub, &member, Dashboard, &["dashboard.overview"])
            .await
            .unwrap_err();
        assert!(error.message().contains("no answer from the remote daemon"), "{error}");
        assert_eq!(member.received(), [(PROOF.to_owned(), None)]);
        assert!(member.never_sent_a_credential());
    });
}

#[test]
fn revoking_one_credential_on_the_member_leaves_the_other_working() {
    local(async {
        let (hub, member, dashboard) = enrolled().await;
        member.credentials.revoke(&dashboard.credential_id).await.unwrap();
        // It still proves for the revoked credential, which is then refused as revoked.
        let error = read(&hub, &member, Dashboard, &[]).await.unwrap_err();
        assert_eq!(
            details(&error),
            json!({ "reason": "auth", "profile": "member", "purpose": "dashboard" })
        );
        assert_eq!(member.asked(), ["hello"]);
        assert_eq!(
            read(&hub, &member, Delegation, &[]).await.unwrap(),
            principal_for(Delegation)
        );

        let (hub, member, _) = enrolled().await;
        let delegation = read_enrollment(&hub.file("member.json"), Delegation).unwrap().unwrap();
        member.credentials.revoke(&delegation.credential_id).await.unwrap();
        assert_eq!(
            read(&hub, &member, Dashboard, &[]).await.unwrap(),
            principal_for(Dashboard)
        );
        assert!(read(&hub, &member, Delegation, &[]).await.is_err());
    });
}

#[test]
fn a_link_shows_no_credential() {
    local(async {
        let (hub, _member, dashboard) = enrolled().await;
        let token = hub.read(&dashboard.token_file.unwrap());
        let secret = token.trim().split('.').nth(2).unwrap();
        assert!(!format!("{:?}", link(&hub, Dashboard).unwrap()).contains(secret));
    });
}

#[test]
fn refuses_a_credential_the_member_widened_after_enrollment_and_reads_again_once_it_is_narrowed() {
    local(async {
        let (hub, member, _) = enrolled().await;
        let overview = &["dashboard.overview"];
        read(&hub, &member, Dashboard, overview).await.unwrap();
        // The same credential id and secret; the member now grants it a control permission. Checked again on
        // each connection, not remembered from the last one.
        member.also_holds.borrow_mut().push(Permission::RunsControl);
        for _ in 0..2 {
            member.forget();
            let error = read(&hub, &member, Dashboard, overview).await.unwrap_err();
            let says = "no longer what the dashboard may hold: the credential holds runs.control there. Nothing was read with it";
            assert!(error.message().contains(says), "{error}");
            assert_eq!(details(&error)["changed"], json!("authority"));
            // The first exchange and nothing after it: no read was asked with the credential.
            assert_eq!(member.asked(), ["hello", "operator.discover"]);
        }
        member.also_holds.borrow_mut().clear();
        read(&hub, &member, Dashboard, overview).await.unwrap();
    });
}

#[test]
fn refuses_every_permission_outside_the_dashboard_presets_reads_one_at_a_time() {
    local(async {
        let (hub, member, _) = enrolled().await;
        let reads = PresetName::Dashboard.permissions();
        let beyond: Vec<_> = Permission::ALL.iter().filter(|p| !reads.contains(p)).collect();
        assert!(beyond.len() > 5);
        for permission in beyond {
            *member.also_holds.borrow_mut() = vec![*permission];
            let error = read(&hub, &member, Dashboard, &[]).await.unwrap_err();
            assert_eq!(details(&error)["reason"], json!("scope-changed"), "{permission}");
        }
    });
}

#[test]
fn refuses_a_credential_the_members_daemon_lists_a_mutation_for() {
    local(async {
        let (hub, member, _) = enrolled().await;
        let (mutation, _) = OPERATIONS.iter().find(|(_, spec)| spec.audit.is_some()).unwrap();
        member.also_answers.borrow_mut().push((*mutation).to_owned());
        let error = read(&hub, &member, Dashboard, &["dashboard.overview"])
            .await
            .unwrap_err();
        let says = regexp!("the credential may call ");
        assert!(
            says.test(error.message()) && error.message().contains(mutation),
            "{error}"
        );
        assert_eq!(member.asked(), ["hello", "operator.discover"]);
    });
}

#[test]
fn refuses_a_dashboard_record_whose_credential_was_not_issued_by_enrollment() {
    local(async {
        let (hub, member, mut dashboard) = enrolled().await;
        dashboard.issued = false;
        dashboard.label = None;
        let record = orrery_js::json::stringify(&dashboard);
        std::fs::write(hub.file("member.dashboard.json"), record).unwrap();
        let error = read(&hub, &member, Dashboard, &[]).await.unwrap_err();
        assert!(
            error.message().contains("it was not issued by this enrollment"),
            "{error}"
        );
        assert_eq!(details(&error)["reason"], json!("scope-changed"));
    });
}

#[test]
fn holds_a_delegation_link_to_what_delegation_needs_and_to_its_workflows_when_they_are_named() {
    local(async {
        let (hub, member, _) = enrolled().await;
        let link = link(&hub, Delegation).unwrap();
        let named = |workflows: Option<&str>| LinkCheckOptions {
            workflows: workflows.map(|workflow| vec![workflow.to_owned()]),
            ..Default::default()
        };
        for workflows in [None, Some("build")] {
            linked_daemon(&link, member.connect(), named(workflows)).await.unwrap();
        }
        let refused = linked_daemon(&link, member.connect(), named(Some("deploy"))).await;
        let error = refused.err().unwrap();
        assert!(error.message().contains("scoped to build, not deploy"), "{error}");
        assert_eq!(
            details(&error),
            json!({ "reason": "scope-changed", "profile": "member", "changed": "authority" })
        );
    });
}
