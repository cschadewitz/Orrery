//! A judge's own key through a pinned #336 secret: from
//! packages/agents/test/review-judge-secret-credentials-701.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::agents::{SecretPurpose, SecretUse};
use orrery_guards::secrets::{secret_host_binding, secret_source_binding};
use orrery_judge::connection::{
    ConsumeCredential, JUDGE_DISCLOSURE_PURPOSE, JudgeCredentialService, JudgeCredentialUse, OpaqueCredentialRef,
};
use orrery_judge::secret_credentials::{
    JudgeSecretRefusal, JudgeSecretRefused, ReadSecret, SecretJudgeCredentialOptions, SecretJudgeCredentials,
    judge_secret_ref,
};
use orrery_model::{HostSpec, SecretsConfig, SshHost, secrets::secret_source};
use orrery_testkit::{local, settle};
use serde_json::Value;

use crate::support::{aborted, boom, signal};

const DESTINATION: &str = "https://judge.invalid/v0";
const OTHER: &str = "https://other-judge.invalid/v0";

fn catalog(value: Value) -> SecretsConfig {
    serde_json::from_value(value).unwrap()
}

fn pinned() -> SecretsConfig {
    catalog(json!({ "judge-key": { "host": "local", "provider": "env", "name": "X", "destination": DESTINATION } }))
}

fn local_host() -> HostSpec {
    serde_json::from_value(json!({ "id": "local", "type": "local" })).unwrap()
}

fn remote_host() -> HostSpec {
    HostSpec::Ssh(SshHost::new("box".into(), "box.invalid".into()))
}

fn usage() -> JudgeCredentialUse {
    JudgeCredentialUse {
        purpose: JUDGE_DISCLOSURE_PURPOSE.into(),
        destination: DESTINATION.into(),
        grant_ref: "g".into(),
    }
}

/// The service, with what each step does and the order the steps ran in.
struct Run {
    secrets: RefCell<SecretsConfig>,
    granted: Cell<bool>,
    uses: RefCell<Vec<SecretUse>>,
    uses_now: RefCell<Vec<SecretUse>>,
    order: RefCell<Vec<&'static str>>,
}

impl Run {
    fn new(secrets: SecretsConfig) -> Rc<Self> {
        Rc::new(Self {
            secrets: RefCell::new(secrets),
            granted: Cell::new(true),
            uses: RefCell::default(),
            uses_now: RefCell::default(),
            order: RefCell::default(),
        })
    }

    fn did(&self, step: &'static str) {
        self.order.borrow_mut().push(step);
    }

    fn did_not(&self, step: &str) {
        assert!(
            !self.order.borrow().contains(&step),
            "{step} in {:?}",
            self.order.borrow()
        );
    }

    /// `while_reading` runs as the value is read.
    fn service(self: &Rc<Self>, while_reading: impl Fn() + 'static) -> SecretJudgeCredentials {
        let run = Rc::clone(self);
        self.with(
            local_host(),
            Some(Rc::new(move |_, _, _| {
                run.did("read");
                while_reading();
                Box::pin(async { Ok("value".to_owned()) })
            })),
            Ok(()),
        )
    }

    fn with(
        self: &Rc<Self>,
        host: HostSpec,
        read: Option<ReadSecret>,
        authorized: Result<()>,
    ) -> SecretJudgeCredentials {
        let (catalog, asked, decided) = (Rc::clone(self), Rc::clone(self), Rc::clone(self));
        SecretJudgeCredentials::new(SecretJudgeCredentialOptions {
            secrets: Rc::new(move || {
                catalog.did("catalog");
                Some(catalog.secrets.borrow().clone())
            }),
            host,
            authorize: Rc::new(move |uses| {
                asked.did("authorize");
                asked.uses.borrow_mut().extend(uses);
                let authorized = authorized.clone();
                Box::pin(async move { authorized })
            }),
            authorized_now: Rc::new(move |uses| {
                decided.did("authorized_now");
                decided.uses_now.borrow_mut().extend(uses.iter().cloned());
                decided.granted.get()
            }),
            agent_id: "agent-a".into(),
            read,
        })
    }

    /// Uses the key, and returns what the sender saw of it or why it was refused.
    async fn try_use(
        self: &Rc<Self>,
        service: &SecretJudgeCredentials,
        usage: &JudgeCredentialUse,
        signal: &AbortSignal,
        before_handoff: Option<LocalBoxFuture<'static, Result<()>>>,
    ) -> std::result::Result<String, &'static str> {
        let run = Rc::clone(self);
        let consume: ConsumeCredential = Box::new(move |credential| {
            run.did("consume");
            let seen = credential.reveal().unwrap();
            Box::pin(async move { Ok(seen) })
        });
        let used = service
            .with_credential(&judge_secret_ref("judge-key"), usage, signal, consume, before_handoff)
            .await;
        used.map_err(|error| refusal(&error))
    }
}

fn refusal(error: &OrreryError) -> &'static str {
    let refused = error.downcast_ref::<JudgeSecretRefused>().unwrap();
    assert_eq!(
        error.message(),
        format!("judge credential refused: {}", refused.0.as_str())
    );
    refused.0.as_str()
}

async fn available(service: &SecretJudgeCredentials) -> Option<(String, bool)> {
    let binding = service
        .describe(&judge_secret_ref("judge-key"), &signal())
        .await
        .unwrap()?;
    assert_eq!(binding.ref_id, "secret:judge-key");
    Some((binding.destination, binding.available))
}

#[test]
fn reads_at_use_after_the_use_check_and_hands_off_in_the_turn_of_the_last_checks() {
    local(async {
        let run = Run::new(pinned());
        let service = run.service(|| ());
        let last = Rc::clone(&run);
        let before_handoff = Box::pin(async move {
            last.did("before_handoff");
            Ok(())
        });
        let used = run.try_use(&service, &usage(), &signal(), Some(before_handoff)).await;
        assert_eq!(used.as_deref(), Ok("value"));
        assert_eq!(
            *run.order.borrow(),
            [
                "catalog",
                "authorize",
                "read",
                "before_handoff",
                "catalog",
                "authorized_now",
                "consume"
            ]
        );
        // The awaited check before the read, and the synchronous one at the hand-off, both for this
        // purpose and destination.
        let expected = SecretUse {
            secret: "judge-key".into(),
            provider: "env".into(),
            host_id: "local".into(),
            host_binding: secret_host_binding(&local_host()),
            agent_id: "agent-a".into(),
            purpose: Some(SecretPurpose::ReviewJudge),
            destination: Some(DESTINATION.into()),
            source_binding: Some(secret_source_binding(&secret_source(&pinned()["judge-key"]))),
        };
        assert_eq!(*run.uses.borrow(), std::slice::from_ref(&expected));
        assert_eq!(*run.uses_now.borrow(), [expected]);
        // Again at every use.
        run.granted.set(false);
        assert_eq!(
            run.try_use(&service, &usage(), &signal(), None).await,
            Err("unauthorized")
        );
        assert_eq!(run.uses.borrow().len(), 2);
    });
}

#[test]
fn reads_this_machines_environment_unless_told_otherwise() {
    local(async {
        // A variable cargo sets for this test.
        let run = Run::new(catalog(json!({
            "judge-key": { "host": "local", "provider": "env", "name": "CARGO_PKG_NAME", "destination": DESTINATION },
        })));
        let service = run.with(local_host(), None, Ok(()));
        let used = run.try_use(&service, &usage(), &signal(), None).await;
        assert_eq!(used.as_deref(), Ok("orrery-judge"));

        let run = Run::new(catalog(json!({
            "judge-key": { "host": "local", "provider": "env", "name": "ORRERY_TEST_UNSET_701", "destination": DESTINATION },
        })));
        let service = run.with(local_host(), None, Ok(()));
        assert_eq!(run.try_use(&service, &usage(), &signal(), None).await, Err("missing"));
    });
}

#[test]
fn the_handle_never_prints_the_value_and_ends_with_its_use() {
    local(async {
        let run = Run::new(pinned());
        let service = run.service(|| ());
        let kept = Rc::new(RefCell::new(None));
        let handle = Rc::clone(&kept);
        let consume: ConsumeCredential = Box::new(move |credential| {
            assert_eq!(credential.destination(), DESTINATION);
            assert_eq!(credential.reveal().unwrap(), "value");
            assert_eq!(format!("{credential:?}"), format!("[judge-secret/v1 {DESTINATION}]"));
            *handle.borrow_mut() = Some(credential);
            Box::pin(async { Ok(String::new()) })
        });
        let reference = judge_secret_ref("judge-key");
        service
            .with_credential(&reference, &usage(), &signal(), consume, None)
            .await
            .unwrap();
        let credential = kept.borrow_mut().take().unwrap();
        assert_eq!(
            credential.reveal(),
            Err(JudgeSecretRefused(JudgeSecretRefusal::Cancelled))
        );
    });
}

#[test]
fn the_lease_ends_the_moment_the_use_is_cancelled() {
    local(async {
        let run = Run::new(pinned());
        let service = run.service(|| ());
        let controller = AbortController::new();
        let stop = controller.clone();
        let consume: ConsumeCredential = Box::new(move |credential| {
            assert!(credential.reveal().is_ok());
            stop.abort_default();
            Box::pin(async move { credential.reveal().map_err(OrreryError::foreign) })
        });
        let reference = judge_secret_ref("judge-key");
        let used = service
            .with_credential(&reference, &usage(), &controller.signal(), consume, None)
            .await;
        assert_eq!(refusal(&used.unwrap_err()), "cancelled");
    });
}

#[test]
fn offers_only_a_secret_pinned_to_judging_on_this_machine() {
    local(async {
        let key = |more: Value| {
            let mut key = json!({ "host": "local", "provider": "env", "name": "X", "destination": DESTINATION });
            key.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            catalog(json!({ "judge-key": key }))
        };
        let unpinned = catalog(json!({ "judge-key": { "host": "local", "provider": "env", "name": "X" } }));
        let file = catalog(json!({
            "judge-key": { "host": "local", "provider": "file", "path": "/etc/orrery/judge-key", "destination": DESTINATION },
        }));
        let alias = |second: Value| {
            catalog(json!({
                "judge-key": { "host": "local", "provider": "env", "name": "JUDGE_KEY", "destination": DESTINATION },
                "second": second,
            }))
        };
        for (secrets, offered, refused) in [
            (pinned(), Some((DESTINATION, true)), None),
            (SecretsConfig::default(), None, Some("undefined")),
            (unpinned, Some(("", false)), Some("not-pinned")),
            (
                key(json!({ "destination": OTHER })),
                Some((OTHER, true)),
                Some("wrong-destination"),
            ),
            (
                key(json!({ "host": "box" })),
                Some((DESTINATION, false)),
                Some("wrong-host"),
            ),
            (
                key(json!({ "purpose": "feedback-source" })),
                Some((DESTINATION, false)),
                Some("wrong-purpose"),
            ),
            (file, Some((DESTINATION, false)), Some("file-unsupported")),
            (
                alias(json!({ "host": "local", "provider": "env", "name": "judge_key" })),
                Some((DESTINATION, false)),
                Some("aliased-source"),
            ),
            (
                alias(json!({ "host": "local", "provider": "env", "name": "Judge_Key", "destination": OTHER })),
                Some((DESTINATION, false)),
                Some("aliased-source"),
            ),
        ] {
            let run = Run::new(secrets);
            let service = run.service(|| ());
            let offered = offered.map(|(destination, available)| (destination.to_owned(), available));
            assert_eq!(available(&service).await, offered);
            let used = run.try_use(&service, &usage(), &signal(), None).await;
            assert_eq!(used.err(), refused);
            if refused.is_some() {
                run.did_not("authorize");
                run.did_not("read");
            }
        }
    });
}

#[test]
fn refuses_a_reference_that_names_no_secret_and_another_machine() {
    local(async {
        let run = Run::new(pinned());
        let service = run.service(|| ());
        for id in ["judge-key", "secret:"] {
            let reference = OpaqueCredentialRef { id: id.into() };
            assert_eq!(service.describe(&reference, &signal()).await.unwrap(), None);
            let consume: ConsumeCredential = Box::new(|_| unreachable!("nothing is handed over"));
            let used = service
                .with_credential(&reference, &usage(), &signal(), consume, None)
                .await;
            assert_eq!(refusal(&used.unwrap_err()), "not-a-secret-ref");
        }
        let run = Run::new(catalog(json!({
            "judge-key": { "host": "box", "provider": "env", "name": "X", "destination": DESTINATION },
        })));
        let service = run.with(remote_host(), None, Ok(()));
        assert_eq!(available(&service).await, Some((DESTINATION.into(), false)));
        assert_eq!(
            run.try_use(&service, &usage(), &signal(), None).await,
            Err("unsupported-host")
        );
        run.did_not("authorize");
    });
}

#[test]
fn refuses_a_use_outside_the_binding_before_the_use_check() {
    local(async {
        let run = Run::new(pinned());
        let service = run.service(|| ());
        for (purpose, destination, grant_ref, refused) in [
            ("other", DESTINATION, "g", "wrong-purpose"),
            (JUDGE_DISCLOSURE_PURPOSE, OTHER, "g", "wrong-destination"),
            (JUDGE_DISCLOSURE_PURPOSE, DESTINATION, "", "wrong-purpose"),
        ] {
            let usage = JudgeCredentialUse {
                purpose: purpose.into(),
                destination: destination.into(),
                grant_ref: grant_ref.into(),
            };
            assert_eq!(run.try_use(&service, &usage, &signal(), None).await, Err(refused));
        }
        run.did_not("authorize");
        run.did_not("consume");
    });
}

#[test]
fn an_unauthorized_use_reads_nothing() {
    local(async {
        let run = Run::new(pinned());
        let read: ReadSecret = Rc::new(|_, _, _| unreachable!("nothing is read"));
        let service = run.with(local_host(), Some(read), Err(boom()));
        assert_eq!(
            run.try_use(&service, &usage(), &signal(), None).await,
            Err("unauthorized")
        );
        run.did_not("consume");
    });
}

#[test]
fn refuses_a_cancelled_use_before_reading_and_drops_a_value_read_after() {
    local(async {
        let run = Run::new(pinned());
        assert_eq!(
            run.try_use(&run.service(|| ()), &usage(), &aborted(), None).await,
            Err("cancelled")
        );
        assert!(run.order.borrow().is_empty());
        let controller = AbortController::new();
        let stop = controller.clone();
        let service = run.service(move || stop.abort_default());
        assert_eq!(
            run.try_use(&service, &usage(), &controller.signal(), None).await,
            Err("cancelled")
        );
        run.did_not("consume");
    });
}

/// What can change while something is awaited, and what the use is then refused with.
fn changes() -> Vec<(&'static str, SecretsConfig)> {
    vec![
        (
            "wrong-destination",
            catalog(json!({ "judge-key": { "host": "local", "provider": "env", "name": "X", "destination": OTHER } })),
        ),
        (
            "reconfigured",
            catalog(
                json!({ "judge-key": { "host": "local", "provider": "env", "name": "Y", "destination": DESTINATION } }),
            ),
        ),
        (
            "file-unsupported",
            catalog(
                json!({ "judge-key": { "host": "local", "provider": "file", "path": "/k", "destination": DESTINATION } }),
            ),
        ),
        ("undefined", SecretsConfig::default()),
    ]
}

#[test]
fn refuses_when_the_catalog_or_the_grant_changes_while_the_value_is_read() {
    local(async {
        for (refused, next) in changes() {
            let run = Run::new(pinned());
            let reading = Rc::clone(&run);
            let service = run.service(move || *reading.secrets.borrow_mut() = next.clone());
            assert_eq!(run.try_use(&service, &usage(), &signal(), None).await, Err(refused));
            run.did_not("consume");
            assert_eq!(run.uses.borrow().len(), 1);
        }
        let run = Run::new(pinned());
        let reading = Rc::clone(&run);
        let service = run.service(move || reading.granted.set(false));
        assert_eq!(
            run.try_use(&service, &usage(), &signal(), None).await,
            Err("unauthorized")
        );
        run.did_not("consume");
    });
}

#[test]
fn refuses_when_anything_changes_during_the_callers_last_check() {
    local(async {
        let last_check = async |refused: &str, change: Box<dyn FnOnce(&Run, &AbortController)>| {
            let run = Run::new(pinned());
            let service = run.service(|| ());
            let controller = AbortController::new();
            let (changing, stop) = (Rc::clone(&run), controller.clone());
            let before_handoff = Box::pin(async move {
                settle().await;
                change(&changing, &stop);
                Ok(())
            });
            let used = run
                .try_use(&service, &usage(), &controller.signal(), Some(before_handoff))
                .await;
            assert_eq!(used, Err(refused));
            run.did_not("consume");
        };
        for (refused, next) in changes() {
            last_check(refused, Box::new(move |run, _| *run.secrets.borrow_mut() = next)).await;
        }
        last_check("unauthorized", Box::new(|run, _| run.granted.set(false))).await;
        last_check("cancelled", Box::new(|_, controller| controller.abort_default())).await;
    });
}
