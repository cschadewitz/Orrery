//! Attention alerts (#475): packages/daemon/test/mobile-push.test.ts.
//!
//! Over a real token daemon: `mobile.pushRegister` and `mobile.pushUnregister` write the caller's own push
//! address and nothing else, the outbox the daemon runs alerts from what really waits, `devices.list`
//! reports push health, and no secret planted in a run, its asks or its failure reaches any alert. The
//! registration without a daemon is in orrery-dashboard's push/registration_test.rs.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use orrery_base::{Clock, Json, SystemClock, json, system_clock};
use orrery_core::features::only_features;
use orrery_dashboard::generated::mobile_outbox::{OutboxEntryState, OutboxEntryTier};
use orrery_dashboard::mobile_outbox::GATE_ALERT_DELAY_MS;
use orrery_dashboard::push::{FakePushProvider, FakePushSend, push_provider_of};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_protocol::mobile::{MobileErrorCode, MobileRenewal, mobile_renew_proof_message};
use orrery_protocol::{MOBILE_PUSH_FCM_DATA_SCHEMA, MOBILE_PUSH_PAYLOAD_SCHEMA, MobilePushProvider};
use orrery_run::orchestrator::StartRunOptions;
use orrery_server::DevicePush;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use super::files::{PNG, recorded};
use super::{Device, Enrolling, World, assert_fixed_error};
use crate::auth_device_fence::{WORKSPACE, assert_code, device_owner, unparseable};
use crate::phone::text;
use crate::support::run;

const REGISTER: &str = "mobile.pushRegister";
const UNREGISTER: &str = "mobile.pushUnregister";

fn token() -> String {
    format!("{}00", "c0ffee".repeat(11))
}

/// A synthetic FCM registration token (#1848): an instance id, a colon, a base64url body.
fn fcm_token() -> String {
    format!("cAnArYfCm01:APA91b{}", "Fx_9-".repeat(28))
}

fn apns() -> Json {
    json!({ "token": token(), "environment": "sandbox", "topic": "com.example.orrery" })
}

fn fcm() -> Json {
    json!({ "provider": "fcm", "token": fcm_token(), "topic": "com.example.orrery_android" })
}

/// `params` with the members of `over`.
fn with(mut params: Json, over: Json) -> Json {
    for (name, value) in over.as_object().unwrap() {
        params[name] = value.clone();
    }
    params
}

/// The daemon's clock for its alerts: the harness's, which exists only once the daemon runs.
struct AlertClock(RefCell<Rc<dyn Clock>>);

impl Clock for AlertClock {
    fn now(&self) -> i64 {
        let clock = self.0.borrow().clone();
        clock.now()
    }
}

/// The mobile daemon with a push provider that keeps what it is asked to send.
struct Alerting {
    world: World,
    provider: Rc<FakePushProvider>,
}

impl Alerting {
    async fn start() -> Alerting {
        let provider = Rc::new(FakePushProvider::new());
        let clock = Rc::new(AlertClock(RefCell::new(system_clock())));
        let push = DevicePush {
            provider: provider.clone(),
            tick_ms: Some(3_600_000),
            clock: clock.clone(),
            boundary: None,
        };
        let world = World::with(Some(push), |_| {}).await;
        clock.0.replace(Rc::new(world.h.clock.clone()));
        Alerting { world, provider }
    }

    async fn enroll(&self) -> Device {
        self.world.enroll(Enrolling::default()).await
    }

    async fn call(&self, device: &Device, method: &str, params: Json) -> Json {
        self.world.call(device, method, params).await
    }

    /// Registers `address`, which has to be accepted.
    async fn register(&self, device: &Device, address: Json) {
        let registered = self.call(device, REGISTER, address).await;
        assert_eq!(registered["ok"], json!(true), "{registered}");
        assert_eq!(registered["result"]["registered"], json!(true));
    }

    fn push_path(&self) -> PathBuf {
        self.world.dir.path().join("device-push.json")
    }

    fn push_file(&self) -> Json {
        parse(&std::fs::read_to_string(self.push_path()).unwrap()).unwrap()
    }

    /// `address` as the file keeps it.
    fn kept(&self, address: Json, generation: i64) -> Json {
        let kept = json!({ "registeredAt": self.world.h.clock_now(), "generation": generation });
        with(address, kept)
    }

    /// What nothing about an address may change: the enrollments and the credentials.
    fn authority(&self) -> (orrery_auth::devices::DeviceFile, Json) {
        let credentials = to_value(&self.world.h.credentials.list());
        (self.world.registry.read().unwrap(), credentials)
    }

    fn audit_log(&self) -> String {
        stringify(&to_value(&self.world.h.audited()))
    }

    /// `devices.revoke`, called by an owner who administers devices.
    async fn revoke(&self, admin: &str, device: &Device) {
        let params = json!({ "enrollmentId": device.enrollment_id });
        let revoked = self.world.h.rpc(admin, "devices.revoke", params).await;
        assert_eq!(revoked["ok"], json!(true), "{revoked}");
    }

    /// A run of `workflow_id`, driven until it waits.
    async fn start_run(&self, workflow_id: &str, vars: Json) -> String {
        let orchestrator = &self.world.h.orchestrator;
        let options = StartRunOptions {
            workflow_id: Some(workflow_id.to_owned()),
            vars: Some(from_value(vars).unwrap()),
            ..StartRunOptions::default()
        };
        let run_id = orchestrator.start_run(options, None).await.unwrap();
        orchestrator.run(&run_id).await.unwrap();
        run_id
    }

    /// A run that fails with `message`.
    async fn fail_run(&self, vars: Json, message: &str) -> String {
        let run_id = self.start_run("other", vars).await;
        let failed = json!({ "error": { "code": "INTERNAL", "message": message } });
        self.world.h.append("run.failed", &run_id, failed).await;
        run_id
    }
}

/// An empty address file that has given out `generation`.
fn emptied(generation: i64) -> Json {
    json!({ "version": 1, "generation": generation, "addresses": {} })
}

// ------------------------------------------------------------------ mobile.pushRegister and mobile.pushUnregister

#[test]
fn store_and_remove_the_callers_own_address_write_nothing_else_and_repeat_no_token() {
    run(async {
        let alerting = Alerting::start().await;
        let device = alerting.enroll().await;
        let before = alerting.authority();
        let registered = alerting.call(&device, REGISTER, apns()).await;
        assert_includes(&registered, json!({ "ok": true, "result": { "registered": true } }));
        assert!(!stringify(&registered).contains(&token()));
        let kept = alerting.kept(with(apns(), json!({ "provider": "apns" })), 1);
        assert_eq!(
            alerting.push_file(),
            json!({ "version": 1, "generation": 1, "addresses": { (&*device.enrollment_id): kept } })
        );
        assert_eq!(alerting.authority(), before);
        // Audited as a mutation of that enrollment's caller, with no token anywhere in the log.
        let mut audited = alerting.world.h.audited();
        audited.retain(|record| record["operation"] == REGISTER);
        let actor = json!({ "credential": device.credential_id });
        assert_includes(&audited, json!([{ "outcome": "succeeded", "actor": actor }]));
        assert!(!alerting.audit_log().contains(&token()));

        for unregistered in [true, false] {
            let reply = alerting.call(&device, UNREGISTER, json!({})).await;
            assert_includes(
                &reply,
                json!({ "ok": true, "result": { "unregistered": unregistered } }),
            );
        }
        // The generation high-water mark outlives the address, so a later registration is newer.
        assert_eq!(alerting.push_file(), emptied(1));
        alerting.world.close().await;
    });
}

#[test]
fn refuse_bad_parameters_with_the_fixed_error_and_never_echo_them() {
    run(async {
        let alerting = Alerting::start().await;
        let device = alerting.enroll().await;
        for params in [
            unparseable(),
            json!({}),
            with(apns(), json!({ "token": "not-hex" })),
            with(apns(), json!({ "environment": "staging" })),
            with(apns(), json!({ "topic": "no dots" })),
            with(apns(), json!({ "enrollmentId": "enrollment-9999" })),
        ] {
            let reply = alerting.call(&device, REGISTER, params).await;
            assert_fixed_error(&reply, MobileErrorCode::ProtocolMessage);
            assert!(!stringify(&reply).contains("not-hex"));
        }
        let reply = alerting.call(&device, UNREGISTER, unparseable()).await;
        assert_fixed_error(&reply, MobileErrorCode::ProtocolMessage);
        alerting.world.close().await;
    });
}

/// #1848.
#[test]
fn store_an_fcm_address_the_same_way_and_rotate_it_without_touching_any_authority() {
    run(async {
        let alerting = Alerting::start().await;
        let device = alerting.enroll().await;
        let before = alerting.authority();
        let registered = alerting.call(&device, REGISTER, fcm()).await;
        assert_includes(&registered, json!({ "ok": true, "result": { "registered": true } }));
        assert!(!stringify(&registered).contains(&fcm_token()));
        let holding = |address: Json, generation: i64| {
            let kept = alerting.kept(address, generation);
            json!({ "version": 1, "generation": generation, "addresses": { (&*device.enrollment_id): kept } })
        };
        assert_eq!(alerting.push_file(), holding(fcm(), 1));
        // Rotation: a new token replaces the old one, for this enrollment only, and nothing else moves.
        // Switching to APNs replaces it as well: one address per enrollment, of either kind.
        let all = fcm_token();
        let new_token = format!("{}ZZZZ", &all[..all.len() - 4]);
        let rotated = with(fcm(), json!({ "token": new_token }));
        for address in [rotated.clone(), apns(), rotated.clone()] {
            alerting.register(&device, address).await;
        }
        assert_eq!(alerting.push_file(), holding(rotated.clone(), 4));
        assert_eq!(alerting.authority(), before);
        let log = alerting.audit_log();
        assert!(!log.contains(&fcm_token()) && !log.contains(&new_token));

        // Revoked: the address goes, and no token, old or new, registers it again.
        let admin = device_owner(&alerting.world.h).await.token;
        alerting.revoke(&admin, &device).await;
        assert_eq!(alerting.push_file(), emptied(4));
        for address in [fcm(), rotated] {
            let refused = alerting.call(&device, REGISTER, address).await;
            assert_eq!(refused["ok"], json!(false), "{refused}");
        }
        assert_eq!(alerting.push_file(), emptied(4));
        let devices = alerting.world.registry.read().unwrap().devices;
        let record = devices
            .iter()
            .find(|record| record.enrollment_id == device.enrollment_id)
            .unwrap();
        assert!(record.revoked_at.is_some());
        alerting.world.close().await;
    });
}

/// #1848.
#[test]
fn refuse_an_fcm_address_that_is_not_exactly_one() {
    run(async {
        let alerting = Alerting::start().await;
        let device = alerting.enroll().await;
        for params in [
            with(fcm(), json!({ "token": "short:APA91b" })),
            with(fcm(), json!({ "token": format!("{}/../x", fcm_token()) })),
            with(fcm(), json!({ "token": format!("{} ", fcm_token()) })),
            with(fcm(), json!({ "token": format!("{}\"", fcm_token()) })),
            with(fcm(), json!({ "token": "a".repeat(1025) })),
            with(fcm(), json!({ "environment": "production" })),
            with(fcm(), json!({ "topic": "com.example-orrery.app" })),
            with(fcm(), json!({ "topic": "single" })),
            with(fcm(), json!({ "provider": "unifiedpush" })),
            json!({ "provider": "fcm", "token": fcm_token() }),
            with(apns(), json!({ "provider": "fcm" })),
            with(fcm(), json!({ "provider": "apns" })),
        ] {
            let reply = alerting.call(&device, REGISTER, params).await;
            assert_fixed_error(&reply, MobileErrorCode::ProtocolMessage);
            assert!(!stringify(&reply).contains(&fcm_token()));
        }
        assert!(!alerting.push_path().exists());
        alerting.world.close().await;
    });
}

#[test]
fn refuse_a_revoked_device_and_a_credential_that_is_not_a_devices() {
    run(async {
        let alerting = Alerting::start().await;
        let h = &alerting.world.h;
        let device = alerting.enroll().await;
        assert!(h.credentials.revoke(&device.credential_id).await.unwrap());
        let refused = alerting.call(&device, REGISTER, apns()).await;
        assert_code(&refused, "AUTH_INVALID", "a revoked credential");
        let unenrolled = alerting.enroll().await;
        let revoked = alerting.world.registry.transaction(async |draft| {
            let mut devices = draft.devices.iter_mut();
            let named = devices.find(|record| record.enrollment_id == unenrolled.enrollment_id);
            named.unwrap().revoked_at = Some(SystemClock.iso_now());
            Ok(())
        });
        revoked.await.unwrap();
        let refused = alerting.call(&unenrolled, REGISTER, apns()).await;
        assert_code(&refused, "AUTH_FORBIDDEN", "a revoked enrollment");
        let refused = h.rpc(&h.tokens.owner, REGISTER, apns()).await;
        assert_code(&refused, "AUTH_FORBIDDEN", "the owner");
        assert!(!alerting.push_path().exists());
        alerting.world.close().await;
    });
}

/// The address belongs to the enrollment, not the credential (#475 with #472's renewal).
#[test]
fn keeps_the_address_across_a_renewal_which_only_the_renewed_credential_can_then_change() {
    run(async {
        let alerting = Alerting::start().await;
        let device = alerting.enroll().await;
        alerting.register(&device, apns()).await;
        let stored = alerting.push_file();

        let challenged = alerting.call(&device, "mobile.renew", json!({})).await;
        let message = mobile_renew_proof_message(&MobileRenewal {
            enrollment_id: &device.enrollment_id,
            workspace_id: WORKSPACE,
            credential_id: &device.credential_id,
            nonce: text(&challenged["result"]["challenge"]["nonce"]),
        });
        let proof = json!({ "proof": device.phone.sign(&message) });
        let renewed = alerting.call(&device, "mobile.renew", proof).await;
        assert_includes(&renewed, json!({ "ok": true, "result": { "state": "renewed" } }));
        let credential = text(&renewed["result"]["credential"]["token"]);

        assert_eq!(alerting.push_file(), stored);
        let refused = alerting.call(&device, UNREGISTER, json!({})).await;
        assert_code(&refused, "AUTH_INVALID", "the credential that was replaced");
        assert_eq!(alerting.push_file(), stored);
        let unregistered = alerting.world.h.rpc(credential, UNREGISTER, json!({})).await;
        assert_includes(&unregistered, json!({ "ok": true, "result": { "unregistered": true } }));
        alerting.world.close().await;
    });
}

// ------------------------------------------------------------------ the outbox in the daemon

const VARIABLE: &str = "CANARY-VAR-91bc";
const PROMPT: &str = "CANARY-PROMPT-7f3a";
const OPTION: &str = "CANARY-OPTION-d9e0";
const PATH: &str = "/home/CANARY-PATH-c4d2/project";
const HOST: &str = "CANARY-HOST-88e1.internal.invalid";
const ERROR: &str = "CANARY-ERROR-6b7c";

/// Everything a provider was handed for one alert, and the payload it would put on the wire.
fn wire(sent: &FakePushSend) -> String {
    let rendered = stringify(&json!([to_value(&sent.payload), to_value(&sent.fcm_data)]));
    format!("{:?} {rendered}", sent.request)
}

/// The push health that `devices.list` tells `admin` about `device`.
async fn health(alerting: &Alerting, admin: &str, device: &Device) -> Json {
    let listed = alerting.world.h.rpc(admin, "devices.list", json!({})).await;
    let whole = stringify(&listed);
    assert!(!whole.contains(&token()) && !whole.contains(&fcm_token()), "{whole}");
    let devices = listed["result"]["devices"].as_array().unwrap();
    let named = devices
        .iter()
        .find(|listed| listed["enrollmentId"] == json!(device.enrollment_id));
    named.unwrap()["push"].clone()
}

async fn alerts_from_what_really_waits(register: Json, provider: MobilePushProvider, healthy: Json) {
    let alerting = Alerting::start().await;
    let h = &alerting.world.h;
    let device = alerting.enroll().await;
    alerting.register(&device, register).await;
    h.clock.advance(1_000);
    let vars = json!({ "apiKey": VARIABLE, "prompt": PROMPT });
    let started = alerting.start_run("secret", vars).await;
    let alice = &*h.runs.alice;
    let gate = h.orchestrator.pending_inputs(Some(alice), None).await.unwrap();
    let asked = json!({
        "stepRunId": gate[0].step_run_id,
        "requestId": "ask-canary-open",
        "kind": "decision",
        "question": PROMPT,
        "options": [{ "id": OPTION, "label": OPTION }],
        "context": { "path": PATH, "host": HOST },
    });
    h.append("human.requested", alice, asked).await;
    let failed = alerting.fail_run(json!({ "secret": VARIABLE }), ERROR).await;
    for run_id in [&*started, alice] {
        let log = to_value(&h.stores.events.read(run_id).await.unwrap());
        assert!(stringify(&log).contains(PROMPT));
    }

    let outbox = h.daemon.mobile_outbox.as_ref().unwrap();
    // The failure is alerted at once; the gates only after a minute.
    outbox.reconcile().await.unwrap();
    assert_eq!(alerting.provider.sent().len(), 1);
    let entries = outbox.journal().entries;
    let states: Vec<_> = entries.iter().map(|entry| (entry.tier, entry.state)).collect();
    assert_eq!(states, [(OutboxEntryTier::Failure, OutboxEntryState::Sent)]);
    h.clock.advance(GATE_ALERT_DELAY_MS);
    outbox.reconcile().await.unwrap();
    outbox.reconcile().await.unwrap();
    let sent = alerting.provider.sent();
    assert_eq!(sent.len(), 2);
    let attention = alerting.call(&device, "mobile.attention", json!({})).await;
    let waiting = attention["result"]["data"]["waiting"].as_i64().unwrap();
    assert!(waiting > 0);
    assert_eq!(sent[1].request.badge, waiting);
    for (push, sent) in sent.iter().enumerate() {
        let payload = to_value(&sent.payload);
        assert_eq!(MOBILE_PUSH_PAYLOAD_SCHEMA.safe_parse(&payload).unwrap(), payload);
        assert_eq!(push_provider_of(&sent.request.address), provider);
        assert_eq!(sent.fcm_data.is_some(), provider == MobilePushProvider::Fcm);
        if let Some(data) = &sent.fcm_data {
            let data = to_value(data);
            assert_eq!(MOBILE_PUSH_FCM_DATA_SCHEMA.safe_parse(&data).unwrap(), data);
        }
        let wire = wire(sent);
        for (at, canary) in [VARIABLE, PROMPT, OPTION, PATH, HOST, ERROR].into_iter().enumerate() {
            assert!(!wire.contains(canary), "push {push} holds canary {at}");
        }
        for id in [&started, &failed, alice, "ask-canary-open", "secret", "gated", "other"] {
            assert!(!wire.contains(id), "{id}: {wire}");
        }
    }

    let admin = device_owner(h).await.token;
    let accepted = json!({ "registered": true, "lastAcceptedAt": h.clock_now() });
    assert_eq!(health(&alerting, &admin, &device).await, with(healthy, accepted));

    // Revoked: the address goes with it, and nothing more is sent.
    alerting.revoke(&admin, &device).await;
    assert_eq!(alerting.push_file(), emptied(1));
    alerting.fail_run(json!({}), "x").await;
    outbox.reconcile().await.unwrap();
    assert_eq!(alerting.provider.sent().len(), 2);
    let after = health(&alerting, &admin, &device).await;
    assert_eq!(after["registered"], json!(false));
    alerting.world.close().await;
}

#[test]
fn alerts_an_apns_address_from_what_really_waits_reports_health_and_sends_no_planted_secret() {
    let healthy = json!({ "provider": "apns", "environment": "sandbox", "acceptedBy": "apns" });
    run(alerts_from_what_really_waits(apns(), MobilePushProvider::Apns, healthy));
}

#[test]
fn alerts_an_fcm_address_from_what_really_waits_reports_health_and_sends_no_planted_secret() {
    let healthy = json!({ "provider": "fcm", "acceptedBy": "fcm" });
    run(alerts_from_what_really_waits(fcm(), MobilePushProvider::Fcm, healthy));
}

/// From packages/daemon/test/mobile-files.test.ts (#2548).
#[test]
fn the_names_of_files_stay_out_of_an_alert() {
    run(async {
        let _flags = only_features(&["mobile-companion", "remote-files"]);
        let alerting = Alerting::start().await;
        let (world, h) = (&alerting.world, &alerting.world.h);
        let device = alerting.enroll().await;
        alerting.register(&device, apns()).await;
        let alice = &*h.runs.alice;
        let gate = h.orchestrator.pending_inputs(Some(alice), None).await.unwrap();
        let shot = recorded(world, alice, PNG, json!({ "name": "CANARY-NAME" })).await;
        let inputs = json!({ "stepRunId": gate[0].step_run_id, "artifactIds": [shot.id] });
        h.append("step.inputs", alice, inputs).await;
        let attention = alerting.call(&device, "mobile.attention", json!({})).await;
        assert!(stringify(&attention).contains("CANARY-NAME"));
        let outbox = h.daemon.mobile_outbox.as_ref().unwrap();
        for _ in 0..2 {
            h.clock.advance(3_600_000);
            outbox.reconcile().await.unwrap();
        }
        let sent = alerting.provider.sent();
        assert!(!sent.is_empty());
        for wire in sent.iter().map(wire) {
            for text in ["CANARY-NAME", &shot.id, &shot.hash, "image/png"] {
                assert!(!wire.contains(text), "{text}: {wire}");
            }
        }
        world.close().await;
    });
}
