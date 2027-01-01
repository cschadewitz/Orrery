//! The phone's feed, renewal and rate limits (#472): packages/daemon/test/mobile-watch.test.ts.
//!
//! These are its cases over a daemon. The feed alone and the buckets are tested in orrery-dashboard.

use std::collections::HashSet;
use std::time::Duration;

use futures_util::future::join_all;
use orrery_auth::devices::{DeviceFile, DeviceRecord};
use orrery_auth::principal::{ResourceScope, RunScope};
use orrery_base::{Clock as _, Json, SystemClock, iso_from_ms, json};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::devices::{PairingDelivery, pairing_delivery_proof_message};
use orrery_protocol::generated::devices::DEVICE_CREDENTIAL_TTL_DAYS;
use orrery_protocol::mobile::{
    MOBILE_CLOSE_CODES, MOBILE_INVALIDATED, MOBILE_READS_PER_MINUTE, MOBILE_RENEWALS_PER_MINUTE, MobileErrorCode,
    MobileRenewal, mobile_renew_proof_message, parse_mobile_invalidated,
};
use orrery_protocol::{MOBILE_RENEW_METHOD, PROTOCOL_VERSION};
use orrery_run::orchestrator::StartRunOptions;
use orrery_testkit::assert_includes;
use pretty_assertions::{assert_eq, assert_ne};
use tokio::time::{Instant, timeout_at};
use tokio_tungstenite::tungstenite::Message;

use super::{Device, Enrolling, World, assert_fixed_error, scope};
use crate::auth_device_fence::WORKSPACE;
use crate::phone::{Phone, text};
use crate::support::{Arrived, Client, run};

/// The least time between two invalidations of one collection and run.
const INTERVAL_MS: u64 = 80;
const DAY_MS: f64 = 86_400_000.0;

fn owned() -> ResourceScope {
    scope(None, RunScope::Owned)
}

async fn world() -> World {
    World::with(None, |options| options.mobile_interval_ms = Some(INTERVAL_MS)).await
}

/// alice's phone, for the runs she owns.
fn alices() -> Enrolling {
    Enrolling {
        principal: "alice",
        scope: owned(),
        ..Enrolling::default()
    }
}

/// A socket as a phone, or as a desktop, holds it.
struct Socket(Client);

impl Socket {
    async fn connect(world: &World, token: &str) -> Socket {
        let bearer = format!("Bearer {token}");
        let headers = [
            ("authorization", bearer.as_str()),
            ("sec-websocket-protocol", "orrery.v1"),
        ];
        Socket(Client::open_with(&world.h.daemon, &headers).await)
    }

    /// The next message, or `None` when none came by `deadline`.
    async fn next(&mut self, deadline: Instant) -> Option<Arrived> {
        timeout_at(deadline, self.0.next()).await.ok()
    }

    async fn call(&mut self, method: &str, params: Json) -> Json {
        let answered = tokio::time::timeout(Duration::from_secs(3), self.0.call(method, params));
        answered.await.expect("no answer on the socket")
    }

    /// A watch that the daemon admits.
    async fn watch(&mut self) -> Json {
        let answer = self.call("mobile.watch", json!({})).await;
        assert_eq!(answer["ok"], json!(true), "{answer}");
        answer["result"].clone()
    }

    /// Every message so far that is no response. A device must only ever see `mobile.invalidated`.
    fn pushed(&self) -> &[Json] {
        &self.0.notifications
    }

    /// Every invalidation so far. Each is one that the contract's own decoder accepts unchanged.
    fn invalidations(&self) -> Vec<Json> {
        let pushed = self.pushed().iter();
        let invalidations = pushed.filter(|message| message["method"] == json!(MOBILE_INVALIDATED));
        let invalidations: Vec<Json> = invalidations.map(|message| message["params"].clone()).collect();
        for params in &invalidations {
            assert_eq!(parse_mobile_invalidated(params).as_ref(), Ok(params));
        }
        invalidations
    }

    /// Reads until the invalidations are as `ready` wants them.
    #[track_caller]
    fn until(&mut self, ready: impl Fn(&[Json]) -> bool) -> impl Future<Output = ()> {
        let caller = std::panic::Location::caller();
        async move {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !ready(&self.invalidations()) {
                match self.next(deadline).await {
                    Some(Arrived::Closed(frame)) => panic!("closed: {frame:?}, at {caller}"),
                    Some(_) => {}
                    None => panic!("timed out waiting on the socket, at {caller}"),
                }
            }
        }
    }

    /// Reads until a frame names `run_id`.
    #[track_caller]
    fn until_run(&mut self, run_id: &str) -> impl Future<Output = ()> {
        self.until(move |all| all.iter().any(|params| params["runId"] == json!(run_id)))
    }

    /// Reads for as long as three windows take to close.
    async fn quiet(&mut self) {
        let deadline = Instant::now() + Duration::from_millis(INTERVAL_MS * 3);
        while let Some(arrived) = self.next(deadline).await {
            if let Arrived::Closed(_) = arrived {
                tokio::time::sleep_until(deadline).await;
                return;
            }
        }
    }

    /// Reads to the end of the connection, and gives how it was closed.
    async fn closed(&mut self) -> Option<(u16, String)> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.next(deadline).await {
                Some(Arrived::Closed(frame)) => return frame,
                Some(_) => {}
                None => panic!("still open"),
            }
        }
    }
}

/// How the daemon closes a socket.
fn closing(code: i64, reason: &str) -> Option<(u16, String)> {
    Some((u16::try_from(code).unwrap(), reason.to_owned()))
}

/// A run of `token`'s, parked on its gate.
async fn start(world: &World, token: &str) -> String {
    let started = world.h.rpc(token, "runs.start", json!({ "workflowId": "gated" })).await;
    assert_eq!(started["ok"], json!(true), "{started}");
    text(&started["result"]["runId"]).to_owned()
}

/// The device's record as it is stored now.
fn record(world: &World, device: &Device) -> DeviceRecord {
    let mut devices = world.registry.read().unwrap().devices.into_iter();
    let found = devices.find(|record| record.enrollment_id == device.enrollment_id);
    found.expect("the enrollment")
}

/// Changes the device's record behind the daemon's back.
async fn edit(world: &World, device: &Device, change: impl FnOnce(&mut DeviceRecord)) {
    let changed = world.registry.transaction(async |draft: &mut DeviceFile| {
        let mut devices = draft.devices.iter_mut();
        let found = devices.find(|record| record.enrollment_id == device.enrollment_id);
        change(found.expect("the enrollment"));
        Ok(())
    });
    changed.await.unwrap();
}

async fn revoke_enrollment(world: &World, device: &Device) {
    let now = SystemClock.iso_now();
    edit(world, device, |record| record.revoked_at = Some(now)).await;
}

fn of_collection(invalidations: &[Json], collection: &str) -> usize {
    let mut named = Vec::from_iter(invalidations);
    named.retain(|params| params["collection"] == json!(collection));
    named.len()
}

#[test]
fn answers_a_watch_before_the_snapshot_so_a_change_after_it_is_always_announced() {
    run(async {
        let world = world().await;
        let alice = &world.h.tokens.alice;
        let device = world.enroll(alices()).await;
        let mut socket = Socket::connect(&world, &device.token).await;
        let session = socket.call("mobile.session", json!({})).await["result"].clone();
        let capabilities = session["data"]["capabilities"].as_array().unwrap();
        assert!(capabilities.contains(&json!("watch")), "{session}");
        assert_eq!(session["data"]["protocol"], to_value(&PROTOCOL_VERSION));

        // Watch first. The answer names this boot, the one every packet names.
        let watched = socket.watch().await;
        assert_eq!(watched, json!({ "instanceId": session["context"]["instanceId"] }));
        // Snapshot second. Nothing has been announced: watching replays nothing.
        let snapshot = socket.call("mobile.runs", json!({})).await["result"].clone();
        let listed = snapshot["data"]["items"].as_array().unwrap().iter();
        let listed: Vec<&str> = listed.map(|item| text(&item["runId"])).collect();
        assert_eq!(listed, [&world.h.runs.alice]);
        assert!(socket.invalidations().is_empty());

        // A change after the watch was answered, whenever the snapshot was taken.
        let run_id = start(&world, alice).await;
        for collection in ["runs", "attention"] {
            let named = |params: &Json| params["collection"] == json!(collection) && params["runId"] == json!(run_id);
            socket.until(|all| all.iter().any(named)).await;
        }
        socket.quiet().await;
        // The reread it asks for holds the run, at or past every position announced for it.
        let reread = socket.call("mobile.run", json!({ "runId": run_id })).await["result"].clone();
        let observed = reread["data"]["items"][0]["observedSeq"].as_i64().unwrap();
        let mut announced = socket.invalidations();
        announced.retain(|params| params["runId"] == json!(run_id));
        for params in &announced {
            let seq = params["seq"].as_i64().unwrap();
            assert!((0..=observed).contains(&seq), "{params} of {observed}");
            let mut names: Vec<&String> = params.as_object().unwrap().keys().collect();
            names.sort();
            assert_eq!(names, ["collection", "reason", "runId", "seq"]);
        }
        // Coalesced: a run's start is many events, and at most two frames per collection reached the
        // phone (the first, and one when its window closed).
        for collection in ["runs", "attention"] {
            assert!(of_collection(&announced, collection) <= 2, "{announced:?}");
        }
        // A device is pushed nothing but invalidations, and still may not subscribe.
        assert!(socket.0.methods().iter().all(|method| *method == MOBILE_INVALIDATED));
        for params in [json!({}), json!({ "runId": run_id })] {
            assert_fixed_error(&socket.call("subscribe", params).await, MobileErrorCode::AuthForbidden);
        }
        // A second watch on the connection answers the same and starts no second feed.
        assert_eq!(socket.watch().await, watched);
        let count = socket.invalidations().len();
        let again = start(&world, alice).await;
        socket.until_run(&again).await;
        socket.quiet().await;
        let after = &socket.invalidations()[count..];
        assert!(of_collection(after, "runs") <= 2, "{after:?}");
        world.close().await;
    });
}

#[test]
fn never_announces_a_run_outside_the_devices_scope() {
    run(async {
        let world = world().await;
        let h = &world.h;
        let device = world.enroll(alices()).await;
        let mut socket = Socket::connect(&world, &device.token).await;
        socket.watch().await;
        // Bob's run, and one nobody owns: both invisible to a device scoped to alice's own runs.
        let bobs = start(&world, &h.tokens.bob).await;
        let options = StartRunOptions {
            workflow_id: Some("other".to_owned()),
            ..StartRunOptions::default()
        };
        let legacy = h.orchestrator.start_run(options, None).await.unwrap();
        h.orchestrator.run(&legacy).await.unwrap();
        let cancelled = h.rpc(&h.tokens.bob, "runs.cancel", json!({ "runId": bobs })).await;
        assert_eq!(cancelled["ok"], json!(true), "{cancelled}");
        socket.quiet().await;
        assert!(socket.pushed().is_empty(), "{:?}", socket.pushed());
        // Alice's own is announced, and nothing in any frame names the others.
        let mine = start(&world, &h.tokens.alice).await;
        socket.until_run(&mine).await;
        socket.quiet().await;
        let named: HashSet<Json> = socket
            .invalidations()
            .iter()
            .map(|params| params["runId"].clone())
            .collect();
        assert_eq!(named, HashSet::from([json!(mine)]));
        let everything: String = socket.pushed().iter().map(stringify).collect();
        for hidden in [&bobs, &legacy, &h.runs.bob, &h.runs.legacy] {
            assert!(!everything.contains(hidden.as_str()), "{everything}");
        }
        // A device that sees every run hears about bob's.
        let seeing = world.enroll(Enrolling::default()).await;
        let mut seeing = Socket::connect(&world, &seeing.token).await;
        seeing.watch().await;
        let another = start(&world, &h.tokens.bob).await;
        seeing.until_run(&another).await;
        world.close().await;
    });
}

#[test]
fn serves_a_watch_only_on_a_socket_only_to_a_device_and_holds_its_parameters_to_the_contract() {
    run(async {
        let world = world().await;
        let tokens = &world.h.tokens;
        let device = world.enroll(Enrolling::default()).await;
        let elsewhere = world.call(&device, "mobile.watch", json!({})).await;
        assert_fixed_error(&elsewhere, MobileErrorCode::ProtocolMessage);
        for token in [&tokens.owner, &tokens.alice, &tokens.viewer] {
            for method in ["mobile.watch", MOBILE_RENEW_METHOD] {
                let refused = world.h.rpc(token, method, json!({})).await;
                assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);
            }
            let mut desktop = Socket::connect(&world, token).await;
            let refused = desktop.call("mobile.watch", json!({})).await;
            assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);
        }
        let mut socket = Socket::connect(&world, &device.token).await;
        let refused = socket.call("mobile.watch", json!({ "since": 4 })).await;
        assert_fixed_error(&refused, MobileErrorCode::ProtocolMessage);
        // A refused watch started nothing.
        start(&world, &tokens.alice).await;
        socket.quiet().await;
        assert!(socket.pushed().is_empty(), "{:?}", socket.pushed());
        world.close().await;
    });
}

#[test]
fn closes_the_feeds_socket_when_the_credential_is_revoked_with_4401() {
    run(async {
        let world = world().await;
        let device = world.enroll(Enrolling::default()).await;
        let mut socket = Socket::connect(&world, &device.token).await;
        socket.watch().await;
        assert!(world.h.credentials.revoke(&device.credential_id).await.unwrap());
        let ended = closing(MOBILE_CLOSE_CODES.auth_invalid, "AUTH_INVALID");
        assert_eq!(socket.closed().await, ended);
        let count = socket.pushed().len();
        start(&world, &world.h.tokens.alice).await;
        socket.quiet().await;
        assert_eq!(socket.pushed().len(), count);
        world.close().await;
    });
}

#[test]
fn closes_the_feeds_socket_when_the_enrollment_is_revoked_under_a_live_credential_with_4403() {
    run(async {
        let world = world().await;
        let device = world.enroll(Enrolling::default()).await;
        let mut socket = Socket::connect(&world, &device.token).await;
        socket.watch().await;
        // The record alone: the credential still authenticates, and the device may read nothing.
        revoke_enrollment(&world, &device).await;
        let ended = closing(MOBILE_CLOSE_CODES.forbidden, "AUTH_FORBIDDEN");
        assert_eq!(socket.closed().await, ended);
        assert!(socket.pushed().is_empty(), "{:?}", socket.pushed());
        world.close().await;
    });
}

#[test]
fn announces_a_changed_policy_as_a_session_invalidation_on_an_otherwise_idle_feed() {
    run(async {
        let world = world().await;
        let device = world.enroll(Enrolling::default()).await;
        let mut socket = Socket::connect(&world, &device.token).await;
        socket.watch().await;
        let revised = |record: &mut DeviceRecord| record.policy_revision = "policy-0002".to_owned();
        edit(&world, &device, revised).await;
        socket.until(|all| !all.is_empty()).await;
        let changed = json!({ "collection": "session", "reason": "policy" });
        assert_eq!(socket.invalidations(), [changed]);
        let session = socket.call("mobile.session", json!({})).await;
        assert_eq!(session["result"]["context"]["policyRevision"], json!("policy-0002"));
        world.close().await;
    });
}

#[test]
fn holds_an_enrollment_to_one_socket_the_newer_replaces_the_older_with_4409() {
    run(async {
        let world = world().await;
        let device = world.enroll(Enrolling::default()).await;
        let other = world.enroll(Enrolling::default()).await;
        let mut first = Socket::connect(&world, &device.token).await;
        let mut bystander = Socket::connect(&world, &other.token).await;
        first.watch().await;
        bystander.watch().await;
        let mut second = Socket::connect(&world, &device.token).await;
        let ended = closing(MOBILE_CLOSE_CODES.superseded, "MOBILE_SUPERSEDED");
        assert_eq!(first.closed().await, ended);
        // The replaced socket's feed is gone with it; the newer one watches for itself.
        second.watch().await;
        let run_id = start(&world, &world.h.tokens.alice).await;
        second.until_run(&run_id).await;
        bystander.until_run(&run_id).await;
        assert!(first.pushed().is_empty(), "{:?}", first.pushed());
        // Another enrollment, and a desktop credential opening many sockets, are untouched.
        let answered = bystander.call("mobile.session", json!({})).await;
        assert_eq!(answered["ok"], json!(true), "{answered}");
        let owner = &world.h.tokens.owner;
        let desktops = [
            Socket::connect(&world, owner).await,
            Socket::connect(&world, owner).await,
        ];
        for mut desktop in desktops {
            let hello = json!({ "client": "t", "protocol": PROTOCOL_VERSION });
            let answered = desktop.call("hello", hello).await;
            assert_eq!(answered["ok"], json!(true), "{answered}");
        }
        // Closing the newer one frees the enrollment: a third connects and nothing is closed for it.
        second.0.send(Message::Close(None)).await;
        second.closed().await;
        let mut third = Socket::connect(&world, &device.token).await;
        let answered = third.call("mobile.session", json!({})).await;
        assert_eq!(answered["ok"], json!(true), "{answered}");
        world.close().await;
    });
}

#[test]
fn refuses_past_the_read_allowance_over_the_wire_and_leaves_another_enrollment_alone() {
    run(async {
        let world = world().await;
        let device = world.enroll(Enrolling::default()).await;
        let other = world.enroll(Enrolling::default()).await;
        let asked = (0..MOBILE_READS_PER_MINUTE + 30).map(|_| world.call(&device, "mobile.session", json!({})));
        let mut refused = join_all(asked).await;
        refused.retain(|reply| reply["ok"] != json!(true));
        // The burst is the bucket's size, give or take what refilled while it ran.
        assert!((20..=30).contains(&refused.len()), "{} refused", refused.len());
        for reply in &refused {
            assert_fixed_error(reply, MobileErrorCode::MobileRateLimited);
        }
        let answered = world.call(&other, "mobile.session", json!({})).await;
        assert_eq!(answered["ok"], json!(true), "{answered}");
        // A refusal for asking too often is not a denial, and is not audited as one.
        let mut audited = world.h.audited();
        audited.retain(|record| record["actor"]["credential"] == json!(device.credential_id));
        assert!(audited.is_empty(), "{audited:?}");
        world.close().await;
    });
}

// ------------------------------------------------------------------ renewal

/// What a renewal of `device` is signed over.
fn renewal<'a>(device: &'a Device, nonce: &'a str) -> MobileRenewal<'a> {
    MobileRenewal {
        enrollment_id: &device.enrollment_id,
        workspace_id: WORKSPACE,
        credential_id: &device.credential_id,
        nonce,
    }
}

/// The proof that `device` answers `nonce` with.
fn renew_proof(device: &Device, nonce: &str) -> String {
    device.phone.sign(&mobile_renew_proof_message(&renewal(device, nonce)))
}

async fn ask(world: &World, device: &Device) -> Json {
    world.call(device, MOBILE_RENEW_METHOD, json!({})).await
}

async fn answer(world: &World, device: &Device, proof: &str) -> Json {
    world.call(device, MOBILE_RENEW_METHOD, json!({ "proof": proof })).await
}

/// The nonce of the challenge that `device` is given.
async fn challenge_of(world: &World, device: &Device) -> String {
    let reply = ask(world, device).await;
    assert_includes(
        &reply,
        json!({
            "ok": true,
            "result": {
                "state": "challenge",
                "enrollmentId": device.enrollment_id,
                "credentialId": device.credential_id,
            },
        }),
    );
    let result = &reply["result"];
    assert!(!stringify(result).contains("orrery_"), "{result}");
    let challenge = &result["challenge"];
    assert!(
        text(&challenge["expiresAt"]) > SystemClock.iso_now().as_str(),
        "{result}"
    );
    text(&challenge["nonce"]).to_owned()
}

/// Puts the device's live challenge past its minute.
async fn lapse(world: &World, device: &Device) {
    let past = iso_from_ms(SystemClock.now() - 1000);
    let lapsed = |record: &mut DeviceRecord| record.renewal.as_mut().expect("a challenge").expires_at = past;
    edit(world, device, lapsed).await;
}

/// The credential of a renewal that went through.
#[track_caller]
fn renewed(reply: &Json) -> &Json {
    assert_includes(reply, json!({ "ok": true, "result": { "state": "renewed" } }));
    &reply["result"]["credential"]
}

/// `device` with the credential that it renewed to.
fn holding(device: Device, credential: &Json) -> Device {
    Device {
        token: text(&credential["token"]).to_owned(),
        credential_id: text(&credential["credentialId"]).to_owned(),
        ..device
    }
}

/// The audit log's records of `mobile.renew`.
fn renewals(world: &World) -> Vec<Json> {
    let mut audited = world.h.audited();
    audited.retain(|record| record["operation"] == json!(MOBILE_RENEW_METHOD));
    audited
}

#[test]
fn renews_against_the_enrolled_key_a_new_credential_for_30_days_and_the_old_one_ends() {
    run(async {
        let world = world().await;
        let h = &world.h;
        let device = world.enroll(alices()).await;
        let mut socket = Socket::connect(&world, &device.token).await;
        socket.watch().await;
        let nonce = challenge_of(&world, &device).await;
        // A challenge alone changed no authority.
        assert_eq!(record(&world, &device).credential_id, device.credential_id);

        let before = SystemClock.now();
        let reply = answer(&world, &device, &renew_proof(&device, &nonce)).await;
        let credential = renewed(&reply);
        assert_includes(
            credential,
            json!({
                "enrollmentId": device.enrollment_id,
                "workspaceId": WORKSPACE,
                "principalId": "alice",
                "policyRevision": "policy-0001",
            }),
        );
        let (token, credential_id) = (text(&credential["token"]), text(&credential["credentialId"]));
        let expires_at = text(&credential["expiresAt"]);
        assert_ne!(credential_id, device.credential_id);
        assert_ne!(token, device.token);
        // Sliding: 30 days from the renewal, not from the enrollment.
        let days = (orrery_js::date::parse(expires_at).unwrap() - before) as f64 / DAY_MS;
        assert!((days - DEVICE_CREDENTIAL_TTL_DAYS as f64).abs() < 0.01, "{days} days");
        let stored = record(&world, &device);
        assert_eq!(
            (stored.credential_id.as_str(), stored.expires_at.as_str()),
            (credential_id, expires_at)
        );
        assert_eq!((stored.renewal, stored.revoked_at), (None, None));

        // The old bearer is dead everywhere, and its socket closes.
        let dead = world.call(&device, "mobile.session", json!({})).await;
        assert_fixed_error(&dead, MobileErrorCode::AuthInvalid);
        let ended = closing(MOBILE_CLOSE_CODES.auth_invalid, "AUTH_INVALID");
        assert_eq!(socket.closed().await, ended);
        // The new one reads as the same device, with the same scope and grants and nothing more.
        let session = h.rpc(token, "mobile.session", json!({})).await["result"].clone();
        assert_includes(
            &session["context"],
            json!({ "enrollmentId": device.enrollment_id, "principalId": "alice" }),
        );
        assert_eq!(session["data"]["credentialExpiresAt"], json!(expires_at));
        assert_eq!(
            session["data"]["visibility"],
            json!({ "runs": "owned", "workflows": "*" })
        );
        let mut credentials = h.credentials.list().into_iter();
        let issued = credentials.find(|issued| issued.id == credential_id).unwrap();
        assert_includes(
            &issued,
            json!({ "principal": "alice", "permissions": [], "mobilePermissions": ["mobile.read"] }),
        );
        let hello = h.rpc(token, "hello", json!({})).await;
        assert_fixed_error(&hello, MobileErrorCode::AuthForbidden);
        // It is audited as a mutation, and the audit log holds no token.
        let succeeded =
            |record: &Json| record["outcome"] == json!("succeeded") && record["reason"] == json!("credential-renewed");
        assert!(renewals(&world).iter().any(succeeded));
        assert!(!stringify(&json!(h.audited())).contains(token));
        // And it can renew again, with a proof over its own credential id.
        let next = holding(device, credential);
        let nonce = challenge_of(&world, &next).await;
        renewed(&answer(&world, &next, &renew_proof(&next, &nonce)).await);
        world.close().await;
    });
}

#[test]
fn renews_nothing_for_a_copied_bearer_that_does_not_hold_the_key() {
    run(async {
        let world = world().await;
        let device = world.enroll(Enrolling::default()).await;
        let mut others = Vec::new();
        for _ in 0..3 {
            others.push(world.enroll(Enrolling::default()).await);
        }
        let thief = Phone::new(200);
        let credentials = || stringify(&to_value(&world.h.credentials.list()));
        let untouched = credentials();
        // The bearer alone: a challenge, and never a credential, however often it asks.
        let nonce = challenge_of(&world, &device).await;
        // A signature by another key.
        let forged = thief.sign(&mobile_renew_proof_message(&renewal(&device, &nonce)));
        assert_fixed_error(&answer(&world, &device, &forged).await, MobileErrorCode::AuthForbidden);
        // That attempt spent the challenge: the real key's proof over the same nonce is now too late.
        let late = answer(&world, &device, &renew_proof(&device, &nonce)).await;
        assert_fixed_error(&late, MobileErrorCode::AuthForbidden);
        // The right key over the wrong text: another enrollment, workspace or credential.
        type Wrong = for<'a> fn(MobileRenewal<'a>, &'a Device) -> MobileRenewal<'a>;
        let wrong: [Wrong; 3] = [
            |renewal, device| MobileRenewal {
                enrollment_id: &device.enrollment_id,
                ..renewal
            },
            |renewal, _| MobileRenewal {
                workspace_id: "22222222-2222-4222-8222-222222222222",
                ..renewal
            },
            |renewal, device| MobileRenewal {
                credential_id: &device.credential_id,
                ..renewal
            },
        ];
        for (wrong, other) in wrong.into_iter().zip(&others) {
            let nonce = challenge_of(&world, other).await;
            let message = mobile_renew_proof_message(&wrong(renewal(other, &nonce), &device));
            let refused = answer(&world, other, &other.phone.sign(&message)).await;
            assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);
            assert_eq!(record(&world, other).credential_id, other.credential_id);
        }
        // Nothing was issued, revoked or re-keyed, and the device still reads.
        assert_eq!(credentials(), untouched);
        let stored = record(&world, &device);
        assert_eq!(
            (stored.credential_id, stored.revoked_at),
            (device.credential_id.clone(), None)
        );
        let session = world.call(&device, "mobile.session", json!({})).await;
        assert_eq!(session["ok"], json!(true), "{session}");
        // Each refusal is in the audit log with its reason, which the caller was never told.
        let audited = renewals(&world);
        for reason in ["renew-proof", "renew-no-challenge"] {
            assert!(
                audited.iter().any(|record| record["reason"] == json!(reason)),
                "{audited:?}"
            );
        }
        // Renewal attempts are limited on their own, without touching the read allowance.
        let burst = join_all((0..MOBILE_RENEWALS_PER_MINUTE + 2).map(|_| ask(&world, &device))).await;
        let limited = json!(MobileErrorCode::MobileRateLimited);
        assert!(burst.iter().any(|reply| reply["error"]["code"] == limited), "{burst:?}");
        let session = world.call(&device, "mobile.session", json!({})).await;
        assert_eq!(session["ok"], json!(true), "{session}");
        world.close().await;
    });
}

#[test]
fn answers_a_nonce_once_a_replayed_proof_a_proof_with_no_challenge_and_an_expired_one_all_fail() {
    run(async {
        let world = world().await;
        let forbidden = MobileErrorCode::AuthForbidden;
        let device = world.enroll(Enrolling::default()).await;
        // No challenge was ever asked for.
        let unasked = answer(&world, &device, &renew_proof(&device, "made-up-nonce")).await;
        assert_fixed_error(&unasked, forbidden);
        // While a challenge is live, every challenge-only call gets that same one, with its first expiry,
        // as a pairing's delivery challenge does: an overlapping call ends no nonce.
        let asked = async || ask(&world, &device).await["result"]["challenge"].clone();
        let live = asked().await;
        // (Six renewal calls a minute per enrollment: this test spends all six on `device`.)
        assert_eq!(asked().await, live);
        lapse(&world, &device).await;
        let fresh = asked().await;
        assert_ne!(fresh["nonce"], live["nonce"]);
        // The expired nonce answers nothing, and that attempt spends the live one too.
        let expired = answer(&world, &device, &renew_proof(&device, text(&live["nonce"]))).await;
        assert_fixed_error(&expired, forbidden);
        assert_ne!(text(&asked().await["nonce"]), text(&fresh["nonce"]));

        let second = world.enroll(Enrolling::default()).await;
        let used = challenge_of(&world, &second).await;
        let proof = renew_proof(&second, &used);
        let reply = answer(&world, &second, &proof).await;
        let credential = renewed(&reply);
        // Replayed with the old bearer: that credential no longer exists.
        assert_fixed_error(&answer(&world, &second, &proof).await, MobileErrorCode::AuthInvalid);
        // Replayed with the new bearer: the nonce is spent, and it named the old credential.
        let second = holding(second, credential);
        assert_fixed_error(&answer(&world, &second, &proof).await, forbidden);
        assert_eq!(record(&world, &second).credential_id, second.credential_id);
        let session = world.call(&second, "mobile.session", json!({})).await;
        assert_eq!(session["ok"], json!(true), "{session}");

        // A challenge past its minute is refused, even with the right key.
        let third = world.enroll(Enrolling::default()).await;
        let late = challenge_of(&world, &third).await;
        lapse(&world, &third).await;
        let refused = answer(&world, &third, &renew_proof(&third, &late)).await;
        assert_fixed_error(&refused, forbidden);
        // The pairing delivery signature is not a renewal proof, and malformed parameters are refused.
        let fourth = world.enroll(Enrolling::default()).await;
        let nonce = challenge_of(&world, &fourth).await;
        let delivery = fourth.phone.sign(&pairing_delivery_proof_message(&PairingDelivery {
            pairing_id: &fourth.enrollment_id,
            enrollment_id: &fourth.enrollment_id,
            workspace_id: WORKSPACE,
            nonce: &nonce,
        }));
        assert_fixed_error(&answer(&world, &fourth, &delivery).await, forbidden);
        for malformed in [json!({ "proof": 7 }), json!({ "nonce": nonce })] {
            let refused = world.call(&fourth, MOBILE_RENEW_METHOD, malformed).await;
            assert_fixed_error(&refused, MobileErrorCode::ProtocolMessage);
        }
        world.close().await;
    });
}

#[test]
fn does_not_renew_a_revoked_enrollment_whatever_its_key_signs() {
    run(async {
        let world = world().await;
        let device = world.enroll(Enrolling::default()).await;
        let nonce = challenge_of(&world, &device).await;
        revoke_enrollment(&world, &device).await;
        let refused = answer(&world, &device, &renew_proof(&device, &nonce)).await;
        assert_fixed_error(&refused, MobileErrorCode::AuthForbidden);
        assert_fixed_error(&ask(&world, &device).await, MobileErrorCode::AuthForbidden);
        world.close().await;
    });
}
