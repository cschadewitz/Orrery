//! Enrolling a member. From packages/daemon/test/enrollment-purposes-2011.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Permission, PresetName, RunScope, unrestricted};
use orrery_base::{Clock, OrreryError, SystemClock, iso_from_ms, json};
use orrery_delegation::enrollment::*;
use orrery_delegation::purposes::EnrollmentPurpose::{Coordinator, Dashboard, Delegation};
use orrery_js::{date, regexp};
use orrery_testkit::local;

use crate::member::*;

fn sorted<const N: usize>(names: [&str; N]) -> Vec<String> {
    let mut names = names.map(str::to_owned).to_vec();
    names.sort();
    names
}

#[test]
#[cfg(unix)]
fn creates_the_directories_readable_by_this_user_alone_whatever_the_umask() {
    use std::os::unix::fs::PermissionsExt;
    local(async {
        let hub = Hub::new();
        hub.enroll(&Member::start(), Dashboard).await.unwrap();
        let mode = |dir: &str| hub.work.join(dir).metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!((mode("auth"), mode("auth/remotes")), (0o700, 0o700));
        for name in hub.files().iter().filter(|name| !name.contains("known_hosts")) {
            assert_eq!(mode(&format!("auth/remotes/{name}")), 0o600, "{name}");
        }
    });
}

// No credential is issued by an enrollment on Windows (`durable_enrollment`), here and below.
#[cfg(unix)]
#[test]
fn has_the_member_issue_a_read_only_expiring_credential_into_the_purposes_own_files() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let before = SystemClock.now();
        let record = hub.enroll(&member, Dashboard).await.unwrap();

        let id = record.credential_id.clone();
        let token_file = format!("member.dashboard.{id}.token");
        let label = record.label.clone().unwrap();
        let expires_at = record.expires_at.clone().unwrap();
        assert_eq!(
            (record.purpose, record.profile.as_str(), record.issued),
            (Dashboard, "member", true)
        );
        assert_eq!(record.workspace_id, WORKSPACE);
        assert_eq!(record.principal_id, principal_for(Dashboard));
        assert_eq!(record.token_file.as_ref(), Some(&token_file));
        assert!(
            regexp!("^orrery-dashboard-member-[0-9a-f]{16}$").test(&label),
            "{label}"
        );
        // About ninety days, as the member recorded it.
        let lifetime = date::parse(&expires_at).unwrap() - before;
        assert!((89 * DAY..91 * DAY).contains(&lifetime), "{lifetime}");
        // Its own record and generation file; no delegation record.
        assert_eq!(
            hub.files(),
            sorted([
                &token_file,
                "member.dashboard.json",
                "member.known_hosts",
                "member.known_hosts.enrolled"
            ])
        );
        assert_eq!(read_enrollment(&hub.file("member.json"), Delegation).unwrap(), None);
        assert_eq!(
            read_enrollment(&hub.file("member.dashboard.json"), Dashboard).unwrap(),
            Some(record)
        );
        // The record names the credential by id only.
        let token = hub.read(&token_file);
        assert!(
            !hub.read("member.dashboard.json")
                .contains(token.trim().split('.').nth(2).unwrap())
        );

        // On the member: the dashboard preset, nothing else, under the label and with the expiry.
        let held = member.issued_to(&id).unwrap();
        assert_eq!(held.principal, principal_for(Dashboard));
        assert_eq!(held.label.as_ref(), Some(&label));
        assert_eq!(held.permissions, PresetName::Dashboard.permissions());
        assert_eq!(held.scope, unrestricted());
        assert_eq!(held.expires_at.as_ref(), Some(&expires_at));
        let principal = principal_for(Dashboard);
        assert_eq!(
            member.commands.borrow()[0],
            [
                "orrery",
                "auth",
                "issue",
                &principal,
                "--preset",
                "dashboard",
                "--expires-at",
                &expires_at,
                "--label",
                &label,
                "--json",
            ]
        );
        // The daemon was asked who the credential is, and nothing else.
        assert_eq!(member.asked(), ["hello", "operator.discover"]);
    });
}

#[cfg(unix)]
#[test]
fn issues_delegation_a_client_credential_for_exactly_its_workflows() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let record = hub.enroll(&member, Delegation).await.unwrap();
        assert_eq!((record.expires_at, record.enrolled_by), (None, None));
        let label = record.label.unwrap();
        assert_eq!(
            member.commands.borrow()[0],
            [
                "orrery",
                "auth",
                "issue",
                &principal_for(Delegation),
                "--preset",
                "client",
                "--workflow-scope",
                "build",
                "--label",
                &label,
                "--json",
            ]
        );
        let held = member.issued_to(&record.credential_id).unwrap();
        assert_eq!(held.scope.runs, RunScope::Owned);
        // The record keeps the shape a release from before purposes reads.
        let written = orrery_js::json::parse(&hub.read("member.json")).unwrap();
        let keys: Vec<&String> = written.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "version",
                "profile",
                "route",
                "keys",
                "workspaceId",
                "principalId",
                "credentialId",
                "enrolledAt",
                "issued",
                "tokenFile",
                "label",
            ]
        );

        // With no agent that delegates there, there is nothing to issue it for.
        let mut options = hub.options(&member, Delegation);
        options.workflows.clear();
        let (code, _, message) = refusal(enroll_remote(options).await);
        assert_eq!(code, "DELEGATION_REFUSED");
        assert!(message.contains("no workflow to issue a credential for"), "{message}");
    });
}

#[cfg(unix)]
#[test]
fn verifies_the_hops_as_delegation_does_and_shares_the_pins() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let with_keys = |keys: Vec<String>| {
            let mut options = hub.options(&member, Dashboard);
            options.host_keys = keys;
            enroll_remote(options)
        };
        let (code, _, message) = refusal(with_keys(vec![]).await);
        assert_eq!(code, "DELEGATION_REFUSED");
        assert!(message.contains("no pinned host key"), "{message}");
        let (_, _, message) = refusal(with_keys(vec![format!("SHA256:{}", "A".repeat(43))]).await);
        assert!(message.contains("not a fingerprint you gave"), "{message}");
        assert!(member.reached_by_nothing());
        assert_eq!(hub.files(), Vec::<String>::new());

        // Pinned by the delegation enrollment: the dashboard's then needs no fingerprint.
        hub.enroll(&member, Delegation).await.unwrap();
        let pins = hub.read("member.known_hosts");
        with_keys(vec![]).await.unwrap();
        assert_eq!(hub.read("member.known_hosts"), pins);
        // And a key other than the pinned one is still refused for it.
        let (_, _, message) = refusal(with_keys(vec![format!("SHA256:{}", "B".repeat(43))]).await);
        assert!(message.contains("is not the one given"), "{message}");
        // As is a fingerprint for a jump host it does not have.
        let mut options = hub.options(&member, Dashboard);
        options.jump_host_keys = vec![member.fingerprint()];
        let (_, _, message) = refusal(enroll_remote(options).await);
        assert!(message.contains("has no jump host"), "{message}");
    });
}

#[test]
fn refuses_a_credential_a_person_saved_or_pasted_before_anything_is_sent() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let token = format!("orca1.abcdefghijkl.{}", "a".repeat(43));
        let stored = token.clone();
        for credential in [
            EnrollCredential::Pasted { token },
            EnrollCredential::Stored {
                configured: Box::new(move || Ok(Some(stored.clone()))),
            },
        ] {
            let mut options = hub.options(&member, Dashboard);
            options.credential = credential;
            let (code, _, message) = refusal(enroll_remote(options).await);
            assert_eq!(code, "DELEGATION_REFUSED");
            assert!(message.contains("issued by the remote during enrollment"), "{message}");
        }
        assert!(member.reached_by_nothing());
        assert_eq!(hub.files(), Vec::<String>::new());
    });
}

#[cfg(unix)]
#[test]
fn a_member_that_cannot_issue_the_preset_is_a_clear_refusal_and_nothing_is_saved() {
    for (release, says) in [
        (Release::BeforeDashboard, "has no `dashboard` preset. Update Orrery"),
        (Release::FlagOff, "without the 'daemon-dashboard' flag"),
    ] {
        local(async {
            let (hub, member) = (Hub::new(), Member::start());
            member.release.set(release);
            let error = hub.enroll(&member, Dashboard).await.unwrap_err();
            assert!(error.message().contains(says), "{error}");
            assert_eq!(
                json!(error.details()),
                json!({ "reason": "credential-missing", "profile": "member", "purpose": "dashboard" })
            );
            // No record, no credential file, no journal entry, no pin, no lock: nothing to tidy.
            assert_eq!(hub.files(), Vec::<String>::new());
            assert_eq!(hub.warned(), "");
            assert!(member.credentials.list().is_empty());
            // The daemon there was never sent anything.
            assert_eq!(member.asked(), Vec::<String>::new());
        });
    }
}

#[cfg(unix)]
#[test]
fn refuses_and_revokes_a_credential_that_holds_more_than_reads_and_keeps_nothing() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        member.issues_as.set(Some(PresetName::Operator));
        let (code, _, message) = refusal(hub.enroll(&member, Dashboard).await);
        assert_eq!(code, "DELEGATION_REFUSED");
        let says = regexp!(r"holds .*runs\.start.*which a read-only credential must not");
        assert!(says.test(&message), "{message}");
        // It never reached the member's daemon, and the member was told to take it back.
        assert_eq!(member.asked(), Vec::<String>::new());
        assert!(member.credentials.list()[0].revoked_at.is_some());
        assert_eq!(hub.files(), Vec::<String>::new());
    });
}

#[cfg(unix)]
#[test]
fn leaves_a_credential_it_could_not_take_back_in_its_own_journal_never_in_delegations() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        member.issues_as.set(Some(PresetName::Operator));
        member.refuses_revoke.set(true);
        let refused = hub.enroll_again(&member, Dashboard, |_| {}).await;
        assert_eq!(refusal(refused).0, "DELEGATION_REFUSED");
        assert!(
            hub.warned().contains("member.dashboard.json.pending-revoke"),
            "{}",
            hub.warned()
        );
        let journal = read_pending_revokes(&hub.file("member.dashboard.json"), Dashboard).unwrap();
        assert_eq!(journal.len(), 1);
        assert!(journal[0].label.starts_with("orrery-dashboard-member-"));
        assert!(!hub.has("member.json.pending-revoke"));
        // The next enrollment settles it, once the member revokes again.
        member.issues_as.set(None);
        member.refuses_revoke.set(false);
        hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        assert!(!hub.has("member.dashboard.json.pending-revoke"));
        // Only delegation's own client credential still starts runs there.
        let starts: Vec<String> = member
            .credentials
            .list()
            .into_iter()
            .filter(|held| held.permissions.contains(&Permission::RunsStart) && held.revoked_at.is_none())
            .map(|held| held.principal)
            .collect();
        assert_eq!(starts, [principal_for(Delegation)]);
    });
}

#[cfg(unix)]
#[test]
fn renews_before_the_expiry_by_enrolling_again_and_reuses_the_credential_until_then() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let first = hub.enroll(&member, Dashboard).await.unwrap();
        // Far from its expiry: the same credential, nothing new on the member.
        let again = hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        assert_eq!(again.credential_id, first.credential_id);
        assert_eq!(member.credentials.list().len(), 1);

        // A date asked for is always a new credential; the one it replaces is revoked there.
        let soon = SystemClock.now() + 10 * DAY;
        let ask = |request: &mut IssueRequest| request.expires_at = Some(soon);
        let dated = hub.enroll_again(&member, Dashboard, ask).await.unwrap();
        assert_ne!(dated.credential_id, first.credential_id);
        assert_eq!(dated.expires_at, Some(iso_from_ms(soon)));
        assert!(member.revoked(&first.credential_id));
        assert!(!hub.has(&first.token_file.unwrap()));

        // Within the renewal window: the next plain enrollment issues a fresh one for the full term.
        let renewed = hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        assert_ne!(renewed.credential_id, dated.credential_id);
        assert!(date::parse(&renewed.expires_at.unwrap()).unwrap() - SystemClock.now() > 89 * DAY);
        assert!(member.revoked(&dated.credential_id));
        assert!(!member.revoked(&renewed.credential_id));
        let expected = format!("issued for remote member earlier expires at {}", iso_from_ms(soon));
        assert!(hub.warned().contains(&expected), "{}", hub.warned());
        let token_file = format!("member.dashboard.{}.token", renewed.credential_id);
        assert_eq!(
            hub.files(),
            sorted([
                &token_file,
                "member.dashboard.json",
                "member.known_hosts",
                "member.known_hosts.enrolled"
            ])
        );

        // `--issue` replaces it at once.
        let rotated = hub
            .enroll_again(&member, Dashboard, |request| request.rotate = true)
            .await
            .unwrap();
        assert_ne!(rotated.credential_id, renewed.credential_id);
        assert!(member.revoked(&renewed.credential_id));
    });
}

#[test]
fn refuses_an_expiry_in_the_past_and_an_expiry_for_a_credential_that_does_not_expire() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let at = |ms: i64| move |request: &mut IssueRequest| request.expires_at = Some(SystemClock.now() + ms);
        let (code, _, _) = refusal(hub.enroll_again(&member, Dashboard, at(-1000)).await);
        assert_eq!(code, "CONFIG_INVALID");
        let (_, _, message) = refusal(hub.enroll_again(&member, Delegation, at(DAY)).await);
        assert!(message.contains("does not expire"), "{message}");
        assert!(member.reached_by_nothing());
    });
}

#[test]
fn a_purpose_behind_a_flag_is_not_enrolled_with_the_flag_off() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let _off = orrery_core::features::only_features(&[]);
        let (code, reason, message) = refusal(hub.enroll(&member, Dashboard).await);
        assert_eq!((code.as_str(), reason), ("DELEGATION_REFUSED", json!("not-enrolled")));
        assert!(message.contains("daemon-dashboard"), "{message}");
        assert!(member.reached_by_nothing());
        assert_eq!(hub.files(), Vec::<String>::new());
    });
}

#[cfg(unix)]
#[test]
fn rotating_one_purpose_never_touches_the_others_record_credential_or_journal() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let delegation = hub.enroll(&member, Delegation).await.unwrap();
        let dashboard = hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        assert_ne!(dashboard.credential_id, delegation.credential_id);
        let files = |record: &str, enrollment: &Enrollment| {
            [hub.read(record), hub.read(enrollment.token_file.as_ref().unwrap())]
        };

        let kept = files("member.json", &delegation);
        let rotate = |request: &mut IssueRequest| request.rotate = true;
        let rotated = hub.enroll_again(&member, Dashboard, rotate).await.unwrap();
        assert_eq!(files("member.json", &delegation), kept);
        assert!(!member.revoked(&delegation.credential_id));
        // The first dashboard generation's file went with its rotation.
        assert!(!hub.has(&dashboard.token_file.unwrap()));

        let kept = files("member.dashboard.json", &rotated);
        hub.enroll_again(&member, Delegation, rotate).await.unwrap();
        assert_eq!(files("member.dashboard.json", &rotated), kept);
        assert!(!member.revoked(&rotated.credential_id));
    });
}

#[cfg(unix)]
#[test]
fn takes_one_enrollment_of_a_remote_at_a_time_whatever_the_purpose() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        let mut options = hub.options(&member, Delegation);
        options.credential = EnrollCredential::Issue(IssueRequest {
            principal: principal_for(Delegation),
            rotate: true,
            ..Default::default()
        });
        let second = Rc::new(RefCell::new(None));
        let (other, started) = (RefCell::new(Some(hub.options(&member, Dashboard))), second.clone());
        // It runs while the first one, still under the lock, has the member revoke the replaced credential.
        options.before_commit = Some(Box::new(move || {
            let other = other.borrow_mut().take().unwrap();
            *started.borrow_mut() = Some(tokio::task::spawn_local(enroll_remote(other)));
            Ok(())
        }));
        enroll_remote(options).await.unwrap();
        let second = second.take().unwrap().await.unwrap();
        let (code, reason, _) = refusal(second);
        assert_eq!(
            (code.as_str(), reason),
            ("DELEGATION_REFUSED", json!("enrollment-in-progress"))
        );
        assert!(!hub.has("member.dashboard.json"));
        // And once it has ended, the next one gets the lock.
        hub.enroll(&member, Dashboard).await.unwrap();
    });
}

#[cfg(unix)]
#[test]
fn a_lock_is_taken_over_only_when_its_process_on_this_host_is_gone() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        let (lock, record) = (hub.file("member.json.lock"), hub.file("member.json"));
        let host = orrery_sys::os::hostname();
        let owner = |pid: u32, host: &str| json!({ "pid": pid, "host": host, "since": "", "nonce": "" }).to_string();
        let mut gone = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        gone.wait().unwrap();
        member.forget();
        for held in [
            // Whoever made one that names nobody may only be suspended, however old it is.
            String::new(),
            "{\"pid\":12".to_owned(),
            owner(orrery_sys::process::parent(), &host),
            // This process's own id: another container with the same host name can have it too.
            owner(std::process::id(), &host),
            owner(gone.id(), "elsewhere"),
        ] {
            std::fs::write(&lock, &held).unwrap();
            let day = std::time::Duration::from_millis(DAY as u64);
            let old = std::fs::File::options().write(true).open(&lock).unwrap();
            old.set_modified(std::time::SystemTime::now() - day).unwrap();
            assert!(enrollment_in_progress(&record), "{held}");
            let (_, reason, message) = refusal(hub.enroll(&member, Delegation).await);
            assert_eq!(reason, json!("enrollment-in-progress"), "{held}");
            assert!(message.contains(&format!("remove {lock}")), "{message}");
            assert_eq!(std::fs::read_to_string(&lock).unwrap(), held);
        }
        assert!(member.reached_by_nothing());
        std::fs::write(&lock, owner(gone.id(), &host)).unwrap();
        assert!(!enrollment_in_progress(&record));
        hub.enroll(&member, Delegation).await.unwrap();
        // Neither the lock, nor the claim on the dead one, nor what was written aside is left.
        assert!(
            !hub.files().iter().any(|name| name.contains(".lock")),
            "{:?}",
            hub.files()
        );
    });
}

#[cfg(unix)]
#[test]
fn counts_a_lock_it_cannot_read_as_held_and_sends_nothing() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let record = hub.file("member.json");
        assert!(!enrollment_in_progress(&record));
        std::fs::create_dir_all(format!("{record}.lock")).unwrap();
        assert!(enrollment_in_progress(&record));
        let (_, reason, _) = refusal(hub.enroll(&member, Delegation).await);
        assert_eq!(reason, json!("enrollment-in-progress"));
        assert!(member.reached_by_nothing());
    });
}

#[cfg(unix)]
#[test]
fn refuses_an_enrollment_held_up_before_it_published_its_lock_which_never_lacks_its_owner() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let lock = hub.file("member.json.lock");
        let owner = |pid: u32| json!({ "pid": pid, "host": orrery_sys::os::hostname(), "since": "" }).to_string();
        let other = owner(orrery_sys::process::parent());
        let (at, theirs) = (lock.clone(), other.clone());
        let _held_up = orrery_sys::fs::faults::on(move |call| {
            if call.syscall == "link" && call.dest == Some(&at) {
                // Its lock is written but not in place yet, and another process's enrollment starts.
                assert!(!std::fs::exists(&at).unwrap());
                let aside = std::fs::read_to_string(call.path).unwrap();
                assert!(aside.contains(&format!("\"pid\":{},", std::process::id())), "{aside}");
                std::fs::write(&at, &theirs).unwrap();
            }
            None
        });
        let (_, reason, _) = refusal(hub.enroll(&member, Delegation).await);
        assert_eq!(reason, json!("enrollment-in-progress"));
        // Refused before any credential work, and the other's lock is untouched.
        assert!(member.reached_by_nothing());
        assert_eq!(hub.files(), ["member.json.lock"]);
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), other);
    });
}

#[cfg(unix)]
#[test]
fn locks_just_as_exclusively_where_the_file_system_has_no_hard_links() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let lock = hub.file("member.json.lock");
        let at = lock.clone();
        let _none = orrery_sys::fs::faults::on(move |call| {
            (call.syscall == "link" && call.dest == Some(&at)).then(|| orrery_sys::NodeError::of("EPERM", "link"))
        });
        hub.enroll(&member, Delegation).await.unwrap();
        let lacks = |hub: &Hub| !hub.files().iter().any(|name| name.contains(".lock"));
        assert!(lacks(&hub), "{:?}", hub.files());
        let owner = json!({ "pid": orrery_sys::process::parent(), "host": orrery_sys::os::hostname() });
        std::fs::write(&lock, owner.to_string()).unwrap();
        let (_, reason, _) = refusal(hub.enroll(&member, Dashboard).await);
        assert_eq!(reason, json!("enrollment-in-progress"));
        std::fs::remove_file(&lock).unwrap();
        assert!(lacks(&hub), "{:?}", hub.files());
    });
}

#[cfg(unix)]
#[test]
fn leaves_a_live_lock_it_could_not_even_open_and_sends_nothing() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let lock = hub.file("member.json.lock");
        let owner = json!({ "pid": orrery_sys::process::parent(), "host": orrery_sys::os::hostname() }).to_string();
        std::fs::create_dir_all(hub.file("")).unwrap();
        std::fs::write(&lock, &owner).unwrap();
        let at = lock.clone();
        // No hard links, and the exclusive create fails with something else than that the lock is there.
        let _failing = orrery_sys::fs::faults::on(move |call| match call.syscall {
            "link" if call.dest == Some(&at) => Some(orrery_sys::NodeError::of("EPERM", "link")),
            "open" if call.path == at => Some(orrery_sys::NodeError::of("EIO", "open")),
            _ => None,
        });
        hub.enroll(&member, Delegation).await.unwrap_err();
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), owner);
        assert!(member.reached_by_nothing());
        assert!(member.credentials.list().is_empty());
    });
}

#[cfg(unix)]
#[test]
fn clears_what_a_killed_enrollment_wrote_aside_for_this_remote_only() {
    const ASIDE: &str = "3f2b8a52-6f0e-4c4e-9f7b-0d6f1c1e2a3b.tmp";
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        let left = [
            "member.AAAAAAAAAAAA.token",
            "member.dashboard.json",
            "member.json.pending-revoke",
            // A credential id may begin like a purpose.
            "member.dashboardABC.token",
            "member.delegationAB.token",
            "member.dashboard.delegationAB.token",
        ];
        let left = left.map(|name| format!("{name}.{ASIDE}"));
        // Another remote's, one that is no such file, and a lock that another enrollment is about to publish.
        let kept = [
            format!("member-2.AAAAAAAAAAAA.token.{ASIDE}"),
            "member.notes.tmp".to_owned(),
            format!("member.dashboardABC.json.{ASIDE}"),
            format!("member.json.lock.{ASIDE}"),
        ];
        for name in left.iter().chain(&kept) {
            std::fs::write(hub.file(name), "secret").unwrap();
        }
        hub.enroll_again(&member, Delegation, |_| {}).await.unwrap();
        assert!(!left.iter().any(|name| hub.has(name)), "{:?}", hub.files());
        assert!(kept.iter().all(|name| hub.has(name)), "{:?}", hub.files());
    });
}

#[cfg(unix)]
#[test]
fn holds_no_copy_of_what_could_not_be_put_in_place() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        // The rename that publishes the record fails: a folder stands where the record goes by then.
        let record = hub.file("member.dashboard.json");
        let mut options = hub.options(&member, Dashboard);
        options.before_commit = Some(Box::new(move || {
            std::fs::create_dir_all(format!("{record}/in-the-way")).unwrap();
            Ok(())
        }));
        enroll_remote(options).await.unwrap_err();
        assert!(
            !hub.files().iter().any(|name| name.ends_with(".tmp")),
            "{:?}",
            hub.files()
        );
    });
}

#[cfg(unix)]
#[test]
fn takes_back_what_it_issued_when_the_shell_prints_text_around_the_answer() {
    local(async {
        for purpose in [Delegation, Dashboard] {
            let (hub, member) = (Hub::new(), Member::start());
            member.shell_noise.set("Welcome\n");
            let (_, reason, message) = refusal(hub.enroll(&member, purpose).await);
            assert_eq!(reason, json!("credential-missing"));
            assert!(message.contains("not a credential"), "{message}");
            let issued = member.credentials.list();
            assert_eq!(issued.len(), 1);
            assert!(member.revoked(&issued[0].id));
            let left = |name: &String| name.ends_with(".lock") || name.ends_with(".tmp") || name.contains("pending");
            assert!(!hub.files().iter().any(left), "{:?}", hub.files());
        }
    });
}

/// Cut off by a seam: the enrollment fails there.
fn cut_off() -> Option<Box<dyn Fn() -> orrery_base::Result<()>>> {
    Some(Box::new(|| Err(OrreryError::plain("cut off"))))
}

#[cfg(unix)]
#[test]
fn cut_off_before_the_commit_the_previous_generation_still_works_and_the_new_one_is_revoked() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let first = hub.enroll(&member, Delegation).await.unwrap();
        let record = hub.read("member.json");
        let mut options = hub.options(&member, Delegation);
        options.credential = EnrollCredential::Issue(IssueRequest {
            principal: principal_for(Delegation),
            rotate: true,
            ..Default::default()
        });
        options.before_commit = cut_off();
        assert_eq!(refusal(enroll_remote(options).await).2, "cut off");
        assert_eq!(hub.read("member.json"), record);
        assert!(!member.revoked(&first.credential_id));
        let issued = member.credentials.list();
        assert_eq!(issued.iter().filter(|held| held.revoked_at.is_none()).count(), 1);
        // The replaced generation waits in the journal, which the next enrollment's filter ignores.
        hub.enroll_again(&member, Delegation, |_| {}).await.unwrap();
        assert!(!hub.has("member.json.pending-revoke"));
        assert!(!member.revoked(&first.credential_id));
    });
}

#[cfg(unix)]
#[test]
fn cut_off_after_the_commit_the_next_enrollment_retires_the_replaced_generation() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let first = hub.enroll(&member, Delegation).await.unwrap();
        let mut options = hub.options(&member, Delegation);
        options.credential = EnrollCredential::Issue(IssueRequest {
            principal: principal_for(Delegation),
            rotate: true,
            ..Default::default()
        });
        options.after_commit = cut_off();
        assert_eq!(refusal(enroll_remote(options).await).2, "cut off");
        let active = read_enrollment(&hub.file("member.json"), Delegation).unwrap().unwrap();
        assert_ne!(active.credential_id, first.credential_id);
        assert!(!member.revoked(&first.credential_id));
        assert!(hub.has("member.json.pending-revoke"));
        let again = hub.enroll_again(&member, Delegation, |_| {}).await.unwrap();
        assert_eq!(again.credential_id, active.credential_id);
        assert!(member.revoked(&first.credential_id));
        assert!(!hub.has(&first.token_file.unwrap()));
        assert!(!hub.has("member.json.pending-revoke"));
    });
}

#[cfg(unix)]
#[test]
fn a_pasted_credential_is_kept_in_its_own_file_and_goes_when_it_is_replaced() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let pasted = member
            .credentials
            .issue(IssueOptions {
                principal: "someone".to_owned(),
                preset: Some(PresetName::Client),
                ..Default::default()
            })
            .await
            .unwrap();
        let paste = || {
            let mut options = hub.options(&member, Delegation);
            options.credential = EnrollCredential::Pasted {
                token: pasted.token.clone(),
            };
            options
        };
        // Refused before the commit, its file is taken back.
        let mut options = paste();
        options.before_commit = cut_off();
        assert_eq!(refusal(enroll_remote(options).await).2, "cut off");
        assert!(
            !hub.files().iter().any(|name| name.ends_with(".token")),
            "{:?}",
            hub.files()
        );

        let record = enroll_remote(paste()).await.unwrap();
        assert_eq!((record.issued, record.label), (false, None));
        assert_eq!(record.principal_id, "someone");
        let token_file = record.token_file.unwrap();
        assert_eq!(hub.read(&token_file).trim(), pasted.token);

        // Enrolled again from what is on file, without asking the configured one.
        let mut options = hub.options(&member, Delegation);
        options.credential = EnrollCredential::Stored {
            configured: Box::new(|| panic!("the pasted one is on file")),
        };
        let again = enroll_remote(options).await.unwrap();
        assert_eq!(again.token_file.as_ref(), Some(&token_file));

        // An issued one takes its place: its file goes, and it is not revoked, since a person made it.
        hub.enroll_again(&member, Delegation, |_| {}).await.unwrap();
        assert!(!hub.has(&token_file));
        assert!(!member.revoked(&pasted.credential.id));
    });
}

#[test]
fn with_no_credential_on_file_there_is_nothing_to_enroll_with() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let mut options = hub.options(&member, Delegation);
        options.credential = EnrollCredential::Stored {
            configured: Box::new(|| Ok(None)),
        };
        let (code, _, message) = refusal(enroll_remote(options).await);
        assert_eq!(code, "DELEGATION_REFUSED");
        assert!(
            message.contains("No credential for remote member is on file now"),
            "{message}"
        );
        assert!(member.reached_by_nothing());
    });
}

#[cfg(unix)]
#[test]
fn what_the_caller_decided_on_is_checked_again_under_the_lock() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let mut options = hub.options(&member, Delegation);
        let record = hub.file("member.json");
        options.locked = Some(Box::new(move || {
            assert!(std::fs::exists(format!("{record}.lock")).unwrap());
            Err(OrreryError::plain("the remote changed"))
        }));
        assert_eq!(refusal(enroll_remote(options).await).2, "the remote changed");
        assert!(member.reached_by_nothing());
        assert_eq!(hub.files(), Vec::<String>::new());
    });
}

#[cfg(unix)]
#[test]
fn a_coordinator_link_belongs_to_the_person_who_enrolled_it() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let by = |who: &'static str| move |request: &mut IssueRequest| request.enrolled_by = Some(who.to_owned());
        let mut options = hub.options(&member, Coordinator);
        options.credential = EnrollCredential::Issue(IssueRequest {
            principal: principal_for(Coordinator),
            enrolled_by: Some("one".to_owned()),
            ..Default::default()
        });
        let first = enroll_remote(options).await.unwrap();
        assert_eq!(first.enrolled_by.as_deref(), Some("one"));
        assert!(member.commands.borrow()[0].contains(&"--permission".to_owned()));
        let same = hub.enroll_again(&member, Coordinator, by("one")).await.unwrap();
        assert_eq!(same.credential_id, first.credential_id);
        assert_eq!(hub.warned(), "");
        let other = hub.enroll_again(&member, Coordinator, by("two")).await.unwrap();
        assert_ne!(other.credential_id, first.credential_id);
        assert_eq!(other.enrolled_by.as_deref(), Some("two"));
        assert!(
            hub.warned().contains("was enrolled by another person"),
            "{}",
            hub.warned()
        );
        assert!(member.revoked(&first.credential_id));
    });
}

#[cfg(unix)]
#[test]
fn does_not_send_the_credential_on_file_to_a_daemon_that_is_no_longer_the_enrolled_workspace() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let dashboard = hub.enroll(&member, Dashboard).await.unwrap();
        member.forget();
        OTHER_WORKSPACE.clone_into(&mut member.workspace_id.borrow_mut());
        let again = hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        let says = regexp!("did not prove it is the workspace that was enrolled.*was not sent");
        assert!(says.test(&hub.warned()), "{}", hub.warned());
        // What answers now was enrolled under a new credential; the old one was never sent to it.
        assert_ne!(again.credential_id, dashboard.credential_id);
        assert_eq!(again.workspace_id, OTHER_WORKSPACE);
        let old = Some(dashboard.credential_id.clone());
        assert!(!member.received().iter().any(|(_, carried)| *carried == old));
        // It is another workspace's now, so it is not revoked through this daemon either: it waits in the
        // purpose's journal for the workspace that issued it.
        let journal = read_pending_revokes(&hub.file("member.dashboard.json"), Dashboard).unwrap();
        assert_eq!(
            journal.into_iter().map(|entry| entry.credential_id).collect::<Vec<_>>(),
            [old]
        );
    });
}

#[cfg(unix)]
#[test]
fn reuses_the_credential_on_file_once_the_daemon_has_proved_it_is_the_enrolled_workspace() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let dashboard = hub.enroll(&member, Dashboard).await.unwrap();
        member.forget();
        let again = hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        assert_eq!(again.credential_id, dashboard.credential_id);
        let carried = Some(dashboard.credential_id);
        let rpc = ("/rpc".to_owned(), carried);
        assert_eq!(member.received(), [("/link/proof".to_owned(), None), rpc.clone(), rpc]);
        // Delegation's enrollment asks no proof of a member.
        member.forget();
        hub.enroll_again(&member, Delegation, |_| {}).await.unwrap();
        hub.enroll_again(&member, Delegation, |_| {}).await.unwrap();
        assert!(member.received().iter().all(|(path, _)| path == "/rpc"));
    });
}

#[cfg(unix)]
#[test]
fn keeps_looking_for_a_credential_whose_issue_was_lost_as_the_member_may_still_issue_it() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let journal = || read_pending_revokes(&hub.file("member.dashboard.json"), Dashboard).unwrap();
        member.loses_issue.set(true);
        let (_, _, message) = refusal(hub.enroll(&member, Dashboard).await);
        assert!(message.contains("exited 255"), "{message}");
        let lost = journal();
        assert_eq!(lost.len(), 1);
        assert!(
            hub.warned().contains("holds nothing under its label"),
            "{}",
            hub.warned()
        );
        // The command there goes on, and ends after the member's list was read.
        let late = IssueOptions {
            principal: lost[0].principal.clone(),
            preset: Some(PresetName::Dashboard),
            label: Some(lost[0].label.clone()),
            ..Default::default()
        };
        let late = member.credentials.issue(late).await.unwrap();
        member.loses_issue.set(false);
        let enrolled = hub.enroll(&member, Dashboard).await.unwrap();
        assert!(member.revoked(&late.credential.id));
        assert!(!member.revoked(&enrolled.credential_id));
        assert!(journal().is_empty());
    });
}

#[cfg(unix)]
#[test]
fn sends_the_credential_on_file_only_on_the_connection_that_proved_the_workspace() {
    local(async {
        let (hub, member, taker) = (Hub::new(), Member::start(), Member::start());
        let dashboard = hub.enroll(&member, Dashboard).await.unwrap();
        let again = async || {
            member.forget();
            let mut options = hub.options(&member, Dashboard);
            options.host_keys.clear();
            let (to, taker) = (member.clone(), taker.clone());
            options.tunnel = Some(Rc::new(move |pin_file, pinned_only| {
                let mut tunnel = TunnelTo::new(&to, pin_file, pinned_only);
                tunnel.taker = Some(taker.clone());
                Rc::new(tunnel)
            }));
            enroll_remote(options).await
        };
        assert_eq!(again().await.unwrap().credential_id, dashboard.credential_id);
        assert!(taker.reached_by_nothing());
        let connection = member.requests.borrow()[0].connection;
        assert!(member.requests.borrow().iter().all(|r| r.connection == connection));
        // And when the connection that proved closes, the credential is sent nowhere.
        member.proof.set(Proof::Closes);
        again().await.unwrap_err();
        assert!(taker.reached_by_nothing());
        assert_eq!(member.received(), [("/link/proof".to_owned(), None)]);
    });
}
