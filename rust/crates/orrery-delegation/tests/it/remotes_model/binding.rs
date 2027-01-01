//! `remotes.binding` and `remotes.enroll`'s `expect` (#1229): enrollment is held to the remote the person
//! reviewed. A remote whose entry, credential file, saved credential or pins changed since its binding was
//! read is refused inertly: no tunnel opened, no host contacted, no credential parsed, saved or issued,
//! nothing written. From packages/daemon/test/remotes-binding-1229.test.ts.

use std::collections::{BTreeMap, HashSet};

use orrery_core::features::OnlyFeatures;
use orrery_delegation::remotes_model::CredentialCheck::{self, Locked, Verified};
use orrery_protocol::{RemotesBindingParams, RemotesBindingResult, RemotesTailnetBindingResult};

use super::*;

const CREDENTIAL: &str = "auth/remotes/build-box.token";

/// One remote, `build-box`, that an agent delegates to.
struct Reviewed {
    work: Rc<TempWorkspace>,
    config: Config,
    model: RemotesModel,
    asked: Rc<Asked>,
    _on: OnlyFeatures,
}

impl Reviewed {
    fn new(remote: RemoteDaemonSpec) -> Self {
        Self::checking(remote, |_, _| {})
    }

    fn checking(remote: RemoteDaemonSpec, on_check: impl Fn(&TempWorkspace, CredentialCheck) + 'static) -> Self {
        let work = Rc::new(TempWorkspace::new());
        let config = config(vec![remote], &[delegates("b", "build-box", "build")], json!([]));
        let (mut source, asked) = source(work.path(), &config, None);
        let beside = work.clone();
        source.on_credential_check = Some(Rc::new(move |stage| on_check(&beside, stage)));
        Reviewed {
            work,
            config,
            model: RemotesModel::new(source),
            asked,
            _on: only_features(&["tailnet-hosts"]),
        }
    }

    fn binding(&self) -> String {
        self.model.binding(&build_box()).unwrap().binding
    }

    /// Enrolls with what was reviewed and a host key, and `more`.
    async fn refusal(&self, expect: Option<&str>, more: Json) -> OrreryError {
        let mut params = json!({ "id": "build-box", "hostKeys": [fingerprint()] });
        if let Some(expect) = expect {
            params["expect"] = json!(expect);
        }
        params
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        self.model.enroll(asks(params), None).await.unwrap_err()
    }
}

fn build_box() -> RemotesBindingParams {
    RemotesBindingParams {
        id: "build-box".to_owned(),
    }
}

fn spec(more: Json) -> RemoteDaemonSpec {
    let mut spec = json!({ "id": "build-box", "destination": "ci@build.example" });
    spec.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    from_value(spec).unwrap()
}

fn save_credential(work: &TempWorkspace, id: &str) {
    write_private(work, CREDENTIAL, &token(id, "s"), 0o600);
}

#[track_caller]
fn assert_changed(error: &OrreryError) {
    assert_eq!(error.code().as_str(), "DELEGATION_REFUSED");
    assert_eq!(
        json!(error.details()),
        json!({ "reason": "remote-changed", "id": "build-box" })
    );
}

#[test]
fn answers_the_remote_as_it_resolves_now_and_a_binding_that_is_stable_while_nothing_changes() {
    let at = Reviewed::new(spec(json!({})));
    let first = at.model.binding(&build_box()).unwrap();
    assert_eq!(RemotesBindingResult::parse(&to_value(&first)).unwrap(), first);
    assert_eq!(
        (first.remote.id.as_str(), first.remote.destination.as_str()),
        ("build-box", "ci@build.example")
    );
    assert_eq!(at.binding(), first.binding);
}

#[test]
fn changes_with_the_destination_the_server_command_the_credential_file_and_the_credential_in_it() {
    let at = Reviewed::new(spec(json!({})));
    let mut seen = HashSet::from([at.binding()]);
    for more in [
        json!({ "destination": "ci@other.example" }),
        json!({ "serverCommand": "/opt/orrery/bin/orrery" }),
        json!({ "credentialFile": "auth/elsewhere.token" }),
    ] {
        configure(&at.config, spec(more));
        seen.insert(at.binding());
    }
    configure(&at.config, spec(json!({})));
    for id in ["abcdefghijkl", "mnopqrstuvwx"] {
        save_credential(&at.work, id);
        seen.insert(at.binding());
    }
    assert_eq!(seen.len(), 6);
}

#[test]
fn never_carries_a_credentials_secret() {
    let at = Reviewed::new(spec(json!({})));
    save_credential(&at.work, "abcdefghijkl");
    let answer = orrery_js::json::stringify(&at.model.binding(&build_box()).unwrap());
    assert!(!answer.contains(&"s".repeat(43)), "{answer}");
}

#[test]
fn refuses_a_remote_the_configuration_does_not_name() {
    let at = Reviewed::new(spec(json!({})));
    let elsewhere = RemotesBindingParams {
        id: "elsewhere".to_owned(),
    };
    let (code, _, message) = refusal(at.model.binding(&elsewhere));
    assert_eq!(code, "CONFIG_INVALID");
    assert!(message.contains("elsewhere"), "{message}");
    assert_eq!(refusal(at.model.tailnet_binding(&elsewhere)).2, message);
}

#[test]
fn takes_only_a_sha256_binding_as_expect() {
    assert!(RemotesEnrollParams::parse(&json!({ "id": "build-box", "expect": "anything" })).is_err());
}

#[test]
fn a_stale_binding_is_inert_nothing_contacted_parsed_saved_or_issued() {
    type Change = (&'static str, fn(&Reviewed));
    let changes: [Change; 4] = [
        ("its destination changed", |at| {
            configure(&at.config, spec(json!({ "destination": "ci@other.example" })));
        }),
        ("its server command changed", |at| {
            configure(&at.config, spec(json!({ "serverCommand": "/tmp/x" })));
        }),
        ("its credential file moved", |at| {
            configure(&at.config, spec(json!({ "credentialFile": "auth/x.token" })));
        }),
        ("another credential was saved", |at| {
            save_credential(&at.work, "mnopqrstuvwx")
        }),
    ];
    local(async {
        for (what, change) in changes {
            let at = Reviewed::new(spec(json!({})));
            save_credential(&at.work, "abcdefghijkl");
            let reviewed = at.binding();
            change(&at);
            let before = at.work.list("auth/remotes");
            for more in [
                json!({}),
                json!({ "rotate": true }),
                json!({ "credential": token("zzzzzzzzzzzz", "s") }),
            ] {
                assert_changed(&at.refusal(Some(&reviewed), more).await);
            }
            assert!(at.asked.nothing(), "{what}");
            assert_eq!(at.work.list("auth/remotes"), before, "{what}");
        }
    });
}

// No credential is issued by an enrollment on Windows (`durable_enrollment`), here and below.
#[cfg(unix)]
#[test]
fn goes_on_to_enrollment_when_the_binding_still_holds() {
    local(async {
        let at = Reviewed::new(spec(json!({})));
        let reviewed = at.binding();
        // With the binding current, enrollment proceeds as before: here to the tunnel seam.
        let error = at.refusal(Some(&reviewed), json!({})).await;
        assert!(error.message().contains("no tunnel may be opened"), "{error}");
        assert_eq!(at.asked.tunnels.get(), 1);
    });
}

/// Every file under auth/remotes with its contents, but for the enrollment's own lock: taken while the
/// hook runs under it, it must be gone again afterwards, which the final snapshot shows.
fn snapshot(work: &TempWorkspace, lock: bool) -> BTreeMap<String, String> {
    let names = work.list("auth/remotes").into_iter();
    names
        .filter(|name| lock || !name.ends_with(".lock"))
        .map(|name| {
            let text = work.read(&format!("auth/remotes/{name}"));
            (name, text)
        })
        .collect()
}

#[test]
fn refuses_inertly_when_the_credential_source_changes_after_the_binding_is_verified() {
    type Change = (&'static str, bool, fn(&TempWorkspace));
    let changes: [Change; 3] = [
        ("the saved credential is swapped", true, |work| {
            save_credential(work, "mnopqrstuvwx")
        }),
        ("the saved credential is deleted", true, |work| {
            std::fs::remove_file(work.join(CREDENTIAL)).unwrap();
        }),
        ("a credential is saved where none was", false, |work| {
            save_credential(work, "mnopqrstuvwx")
        }),
    ];
    local(async {
        for stage in [Verified, Locked] {
            // Where none was saved the remote is to issue one, and its principal is asked before the lock:
            // that case is covered where it changes before the principal is asked.
            for (what, saved, change) in changes.into_iter().filter(|(_, saved, _)| stage == Verified || *saved) {
                let after = Rc::new(RefCell::new(None));
                let seen = after.clone();
                let at = Reviewed::checking(spec(json!({})), move |work, reached| {
                    if reached == stage {
                        change(work);
                        seen.replace(Some(snapshot(work, false)));
                    }
                });
                std::fs::create_dir_all(at.work.join("auth/remotes")).unwrap();
                if saved {
                    save_credential(&at.work, "abcdefghijkl");
                }
                let reviewed = at.binding();
                assert_changed(&at.refusal(Some(&reviewed), json!({})).await);
                assert!(at.asked.nothing(), "{stage:?}: {what}");
                // Nothing written, saved, rotated or left behind (no lock, no generation file, no record).
                assert_eq!(after.take(), Some(snapshot(&at.work, true)), "{stage:?}: {what}");
            }
        }
    });
}

#[test]
fn goes_on_when_the_source_is_unchanged_through_the_lock() {
    local(async {
        let stages = Rc::new(RefCell::new(vec![]));
        let seen = stages.clone();
        let at = Reviewed::checking(spec(json!({})), move |_, stage| seen.borrow_mut().push(stage));
        save_credential(&at.work, "abcdefghijkl");
        let reviewed = at.binding();
        let error = at.refusal(Some(&reviewed), json!({})).await;
        assert!(error.message().contains("no tunnel may be opened"), "{error}");
        assert_eq!(*stages.borrow(), [Verified, Locked]);
    });
}

fn bound() -> RemoteDaemonSpec {
    spec(json!({ "tailnet": { "node": "nBuild1", "name": "build.example" } }))
}

#[test]
fn a_remote_bound_to_a_tailnet_node_is_reviewed_only_through_tailnet_binding_which_names_its_node() {
    let at = Reviewed::new(bound());
    let error = at.model.binding(&build_box()).unwrap_err();
    assert_eq!(error.code().as_str(), "DELEGATION_REFUSED");
    assert_eq!(
        json!(error.details()),
        json!({ "reason": "tailnet-bound", "id": "build-box" })
    );
    let read = to_value(&at.model.tailnet_binding(&build_box()).unwrap());
    let read = RemotesTailnetBindingResult::parse(&read).unwrap();
    assert_eq!(
        to_value(&read.tailnet),
        json!({ "node": "nBuild1", "name": "build.example" })
    );
}

#[test]
fn answers_an_unbound_remote_through_either_read_with_the_same_binding_and_no_node() {
    let at = Reviewed::new(spec(json!({})));
    let read = at.model.tailnet_binding(&build_box()).unwrap();
    assert_eq!(to_value(&read).get("tailnet"), None);
    assert_eq!(read.binding, at.binding());
}

#[cfg(unix)]
#[test]
fn a_bound_remote_is_refused_inertly_without_a_reviewed_binding_and_enrolls_with_one() {
    local(async {
        let at = Reviewed::new(bound());
        let error = at.refusal(None, json!({})).await;
        assert_eq!(error.code().as_str(), "DELEGATION_REFUSED");
        assert_eq!(json!(error.details())["reason"], "tailnet-bound");
        assert!(at.asked.nothing());
        let reviewed = at.model.tailnet_binding(&build_box()).unwrap().binding;
        let error = at.refusal(Some(&reviewed), json!({})).await;
        assert!(error.message().contains("no tunnel may be opened"), "{error}");
        assert_eq!(at.asked.tunnels.get(), 1);
    });
}
