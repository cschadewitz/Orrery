//! packages/daemon/test/mobile-outbox.test.ts: which enrollments are alerted, when, how often, and
//! with what (#475). Driven with fake attention projections, a fake push provider and a clock the
//! test moves, over real files: the device registry, the push address file and the outbox journal.
//!
//! Held here: the tiers (a permission ask at once, a gate after sixty seconds, a failure once);
//! dedupe across passes and across restarts; a restart at each boundary of a pass; withdrawal of
//! what was answered or revoked before it left; the recheck between the durable enqueue and the
//! provider handoff (an item resolved, moved out of view or expired, the enrollment's authority or
//! address changed, during the journal write or another device's send, or while the final
//! projection read or run authorization is in flight); the count-free failure
//! template; expiry; retry with backoff on 429, 5xx and network failures; `Unregistered` deleting
//! only the address that was sent to; saturation; and that no secret planted in what waits ever
//! appears in a payload. The FCM block runs the same through an FCM address (#1848): one outbox, one
//! journal, one backoff for both services.
//!
//! A test over a table prints the row it is at, which the output of a failure shows.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use futures_util::future::{join_all, join3};
use orrery_auth::credentials::IssueOptions;
use orrery_auth::devices::{DeviceMode, remove_push_address};
use orrery_auth::principal::{DeviceAudience, DeviceBinding, Grant, unrestricted};
use orrery_base::{FakeClock, Json, OrreryError};
use orrery_model::OrreryEvent;
use orrery_protocol::{
    MOBILE_PUSH_FCM_DATA_SCHEMA, MOBILE_PUSH_PAYLOAD_SCHEMA, MobilePushEnvironment, MobilePushErrorReason,
};
use orrery_testkit::{TempWorkspace, assert_includes, local, local_paused, settle};
use pretty_assertions::assert_eq;

use super::*;
use crate::mobile_facade::{MobileAttention, SourceLifetime, SourceOwner};
use crate::push::{FakePushProvider, FakePushSend, PUSH_BACKOFF_BASE_MS, render_push_payload};

/// 2026-12-10T12:00:00.000Z
const T0: i64 = 1_796_904_000_000;
const MONTH: i64 = 30 * 24 * 3_600_000;
const TOPIC: &str = "com.example.orrery";

fn token_a() -> String {
    "a".repeat(64)
}
fn token_b() -> String {
    "b".repeat(64)
}
/// Synthetic FCM registration tokens (#1848).
fn fcm_a() -> String {
    format!("fcmA0000001:APA91b{}", "a_B-9".repeat(28))
}
fn fcm_b() -> String {
    format!("fcmB0000002:APA91b{}", "c-D_8".repeat(28))
}

fn apns(token: impl Into<String>) -> PushAddress {
    PushAddress::Apns {
        token: token.into(),
        environment: MobilePushEnvironment::Sandbox,
        topic: TOPIC.to_owned(),
    }
}
fn apns_production(token: impl Into<String>) -> PushAddress {
    PushAddress::Apns {
        token: token.into(),
        environment: MobilePushEnvironment::Production,
        topic: TOPIC.to_owned(),
    }
}
fn fcm(token: impl Into<String>) -> PushAddress {
    PushAddress::Fcm {
        token: token.into(),
        topic: TOPIC.to_owned(),
    }
}
/// `address` for another app.
fn elsewhere(mut address: PushAddress) -> PushAddress {
    let (PushAddress::Apns { topic, .. } | PushAddress::Fcm { topic, .. }) = &mut address;
    *topic = "com.example.other".to_owned();
    address
}

fn token_of(address: &PushAddress) -> &str {
    let (PushAddress::Apns { token, .. } | PushAddress::Fcm { token, .. }) = address;
    token
}

/// A read that can be delayed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    Projection,
    Authorization,
}

/// When armed, the next projection read or run authorization signals `entered` and then waits on
/// `release` before it answers, so a test can change the world mid-await.
struct Stall {
    at: Reading,
    entered: orrery_base::Resolver<()>,
    release: Promise<()>,
}

struct Device {
    enrollment_id: String,
    credential_id: String,
}

struct World {
    dir: TempWorkspace,
    clock: FakeClock,
    registry: Rc<DeviceRegistry>,
    credentials: Rc<CredentialStore>,
    addresses: Rc<PushAddressBook>,
    provider: Rc<FakePushProvider>,
    /// What waits, per enrollment id: what the projection answers for that device's principal.
    waiting: RefCell<HashMap<String, MobileAttention>>,
    /// Runs no device may read.
    hidden: RefCell<HashSet<String>>,
    fail_source: Cell<bool>,
    stall: RefCell<Option<Stall>>,
    enrolled: Cell<usize>,
}

struct Projection(Rc<World>);

#[async_trait(?Send)]
impl MobileAttentionProjection for Projection {
    async fn read(&self, principal: &Principal) -> Result<MobileAttention> {
        let world = &self.0;
        if world.fail_source.get() {
            return Err(OrreryError::plain("source down"));
        }
        let device = principal.device.as_ref().unwrap();
        let answer = world.waiting.borrow().get(&device.enrollment_id).cloned();
        world.maybe_stall(Reading::Projection).await;
        Ok(answer.unwrap_or_default())
    }
}

impl World {
    fn new() -> Rc<Self> {
        let dir = TempWorkspace::new();
        let clock = FakeClock::at(T0);
        Rc::new(World {
            registry: Rc::new(DeviceRegistry::open(dir.join("devices.json")).unwrap()),
            credentials: Rc::new(CredentialStore::with(None, Rc::new(clock.clone())).unwrap()),
            addresses: Rc::new(PushAddressBook::new(dir.join("device-push.json"))),
            provider: Rc::new(FakePushProvider::new()),
            waiting: RefCell::default(),
            hidden: RefCell::default(),
            fail_source: Cell::default(),
            stall: RefCell::default(),
            enrolled: Cell::default(),
            clock,
            dir,
        })
    }

    fn now(&self) -> i64 {
        self.clock.now()
    }
    fn iso(&self) -> String {
        to_iso_string(self.now())
    }
    fn push_file(&self) -> PathBuf {
        self.dir.join("device-push.json")
    }
    fn journal_file(&self) -> PathBuf {
        self.dir.join(MOBILE_OUTBOX_FILE)
    }

    async fn maybe_stall(&self, at: Reading) {
        let armed = self.stall.borrow_mut().take_if(|stall| stall.at == at);
        if let Some(armed) = armed {
            armed.entered.resolve(());
            armed.release.await;
        }
    }

    fn options(self: &Rc<Self>) -> MobileOutboxOptions {
        let world = self.clone();
        let allows_run: AllowsRun = Rc::new(move |_, run_id| {
            let allowed = !world.hidden.borrow().contains(run_id);
            let world = world.clone();
            Box::pin(async move {
                world.maybe_stall(Reading::Authorization).await;
                Ok(allowed)
            })
        });
        MobileOutboxOptions {
            file: self.journal_file(),
            registry: self.registry.clone(),
            credentials: self.credentials.clone(),
            addresses: self.addresses.clone(),
            provider: self.provider.clone(),
            attention: vec![Rc::new(Projection(self.clone()))],
            allows_run,
            changes: None,
            clock: Rc::new(self.clock.clone()),
            tick_ms: None,
            boundary: None,
            log: None,
        }
    }
    fn outbox(self: &Rc<Self>) -> Rc<MobileOutbox> {
        MobileOutbox::new(self.options())
    }
    fn outbox_at(self: &Rc<Self>, boundary: AtBoundary) -> Rc<MobileOutbox> {
        MobileOutbox::new(MobileOutboxOptions {
            boundary: Some(boundary),
            ..self.options()
        })
    }
    /// One pass of an outbox of its own, as after a restart.
    async fn pass(self: &Rc<Self>) {
        self.outbox().reconcile().await.unwrap();
    }
    fn journal(&self) -> OutboxJournal {
        read_outbox_journal(&self.journal_file())
    }
    fn states(&self) -> BTreeMap<String, OutboxEntryState> {
        let entries = self.journal().entries;
        entries.into_iter().map(|entry| (entry.subject, entry.state)).collect()
    }

    async fn enroll(&self) -> Device {
        self.enroll_at(apns(token_a())).await
    }
    async fn enroll_at(&self, address: PushAddress) -> Device {
        self.enrolled.set(self.enrolled.get() + 1);
        let enrollment_id = format!("enrollment-{:04}", self.enrolled.get());
        let issued = self
            .credentials
            .issue(IssueOptions {
                principal: "owner".to_owned(),
                scope: Some(unrestricted()),
                device: Some(DeviceBinding {
                    enrollment_id: enrollment_id.clone(),
                    audience: DeviceAudience::Mobile,
                }),
                mobile_permissions: Some(vec![MobilePermission::Read]),
                ttl_ms: Some(MONTH),
                ..IssueOptions::default()
            })
            .await
            .unwrap();
        let device = Device {
            enrollment_id,
            credential_id: issued.credential.id,
        };
        let record = DeviceRecord {
            enrollment_id: device.enrollment_id.clone(),
            principal: "owner".to_owned(),
            credential_id: device.credential_id.clone(),
            device_key: "synthetic-key".to_owned(),
            confirm_key: None,
            label: "phone".to_owned(),
            platform: "ios".to_owned(),
            app_version: "1.0.0".to_owned(),
            scope: unrestricted(),
            policy: DevicePolicyRecord {
                mode: DeviceMode::ReadOnly,
                artifact_bodies: None,
                launch: None,
            },
            policy_revision: "policy-0001".to_owned(),
            created_at: self.iso(),
            last_seen_at: None,
            expires_at: to_iso_string(self.now() + MONTH),
            revoked_at: None,
            renewal: None,
            commands: None,
        };
        let enrolling = async |draft: &mut orrery_auth::devices::DeviceFile| {
            draft.devices.push(record);
            Ok(())
        };
        self.registry.transaction(enrolling).await.unwrap();
        self.register(&device.enrollment_id, &address).await;
        self.set(&device, []);
        device
    }
    async fn register(&self, enrollment_id: &str, address: &PushAddress) {
        let registered = self.addresses.register(enrollment_id, address, self.now(), || Ok(()));
        registered.await.unwrap();
    }
    /// The enrollment's record, changed.
    async fn change(&self, enrollment_id: &str, change: impl FnOnce(&mut DeviceRecord)) {
        let changing = async |draft: &mut orrery_auth::devices::DeviceFile| {
            let device = draft.devices.iter_mut().find(|d| d.enrollment_id == enrollment_id);
            change(device.unwrap());
            Ok(())
        };
        self.registry.transaction(changing).await.unwrap();
    }
    async fn revoke_enrollment(&self, enrollment_id: &str) {
        let now = self.iso();
        self.change(enrollment_id, |device| device.revoked_at = Some(now)).await;
    }

    fn ask(&self) -> MobileSourceAttention {
        MobileSourceAttention {
            source: "permission".to_owned(),
            run_id: "run-0001".to_owned(),
            step_run_id: Some("step-0001".to_owned()),
            request_id: Some("ask-0001".to_owned()),
            lifetime: SourceLifetime::Live,
            state: SourceState::Pending,
            owner: SourceOwner::Available,
            opened_at: self.iso(),
            artifact_ids: None,
            phone_gate: None,
        }
    }
    fn ask_as(&self, request_id: impl Into<String>) -> MobileSourceAttention {
        MobileSourceAttention {
            request_id: Some(request_id.into()),
            ..self.ask()
        }
    }
    fn gate(&self) -> MobileSourceAttention {
        MobileSourceAttention {
            source: "gate".to_owned(),
            lifetime: SourceLifetime::Durable,
            ..self.ask_as("gate-0001")
        }
    }
    fn failure(&self) -> MobileSourceAttention {
        MobileSourceAttention {
            source: "failure".to_owned(),
            lifetime: SourceLifetime::Durable,
            owner: SourceOwner::Unknown,
            request_id: None,
            step_run_id: None,
            ..self.ask()
        }
    }
    /// 1,500 asks, each opened a millisecond before the last.
    fn many(&self) -> Vec<MobileSourceAttention> {
        let one = |i: i64| MobileSourceAttention {
            opened_at: to_iso_string(T0 - i),
            ..self.ask_as(format!("ask-{i:05}"))
        };
        (0..1_500).map(one).collect()
    }

    fn set(&self, device: &Device, items: impl IntoIterator<Item = MobileSourceAttention>) {
        let items: Vec<_> = items.into_iter().collect();
        let waiting = items.len() as i64;
        self.set_counting(device, items, waiting);
    }
    fn set_counting(&self, device: &Device, items: impl IntoIterator<Item = MobileSourceAttention>, waiting: i64) {
        self.set_for(&device.enrollment_id, items, waiting);
    }
    fn set_for(&self, enrollment_id: &str, items: impl IntoIterator<Item = MobileSourceAttention>, waiting: i64) {
        let items = items.into_iter().collect();
        let mut held = self.waiting.borrow_mut();
        held.insert(enrollment_id.to_owned(), MobileAttention { items, waiting });
    }

    fn sent(&self) -> Vec<FakePushSend> {
        self.provider.sent()
    }
    fn sends(&self) -> usize {
        self.sent().len()
    }
    fn sent_to(&self) -> Vec<String> {
        tokens(&self.provider)
    }
    fn health(&self, device: &Device) -> Option<DevicePushHealth> {
        let mut health = read_push_health(&self.push_file(), &self.journal_file()).unwrap();
        health.shift_remove(&device.enrollment_id)
    }
    fn address(&self, device: &Device) -> Option<PushAddressRecord> {
        self.addresses.read().unwrap().shift_remove(&device.enrollment_id)
    }
    fn token(&self, device: &Device) -> Option<String> {
        let address = self.address(device)?;
        Some(token_of(&address_of(&address)).to_owned())
    }
}

fn tokens(provider: &FakePushProvider) -> Vec<String> {
    let sent = provider.sent();
    sent.iter().map(|s| token_of(&s.request.address).to_owned()).collect()
}
fn badges(provider: &FakePushProvider) -> Vec<(String, i64)> {
    let badges = provider.sent().into_iter().map(|s| s.request.badge);
    tokens(provider).into_iter().zip(badges).collect()
}

fn hint_of(sent: &FakePushSend) -> &str {
    let (AttentionTemplate::AttentionWaiting { hint, .. } | AttentionTemplate::AttentionFailed { hint }) =
        &sent.request.template;
    hint
}

/// Run `act` whenever a pass is at `point`.
fn at<F: AsyncFn() + 'static>(point: OutboxBoundary, act: F) -> AtBoundary {
    let act = Rc::new(act);
    Rc::new(move |reached| {
        let act = act.clone();
        Box::pin(async move {
            if reached == point {
                act().await;
            }
            Ok(())
        })
    })
}
/// Run `act` the first time a pass is at `point`.
fn once<F: AsyncFnOnce() + 'static>(point: OutboxBoundary, act: F) -> AtBoundary {
    let act = Cell::new(Some(act));
    let act = Rc::new(act);
    at(point, move || {
        let act = act.take();
        async move {
            if let Some(act) = act {
                act().await;
            }
        }
    })
}

/// A daemon that dies there.
fn crash_at(point: OutboxBoundary) -> AtBoundary {
    Rc::new(move |reached| {
        let crash = reached == point;
        Box::pin(async move {
            if crash {
                return Err(OrreryError::plain(format!("crash at {reached:?}")));
            }
            Ok(())
        })
    })
}
/// One pass that dies at `point`.
async fn crashes(world: &Rc<World>, point: OutboxBoundary) {
    let error = world.outbox_at(crash_at(point)).reconcile().await.unwrap_err();
    assert_eq!(error.message(), format!("crash at {point:?}"));
}

fn retry(error_class: MobilePushErrorClass) -> Result<PushSendResult> {
    Ok(PushSendResult::retry(error_class, None))
}
fn server_error() -> Result<PushSendResult> {
    retry(MobilePushErrorClass::Server)
}
const UNREGISTERED: Result<PushSendResult> = Ok(PushSendResult::Unregistered);

/// The same failure, `times` over.
fn failing(times: usize, answer: &Result<PushSendResult>) -> Vec<Result<PushSendResult>> {
    vec![answer.clone(); times]
}

fn wire(value: &impl serde::Serialize) -> Json {
    json::to_value(value)
}

const WAITING: &str = "ATTENTION_WAITING";

// ------------------------------------------------------------------ tiers

#[test]
fn alerts_a_permission_ask_at_once_once_with_the_fixed_payload() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        outbox.reconcile().await.unwrap();
        let sent = w.sent();
        assert_eq!(sent.len(), 1);
        let request = &sent[0].request;
        assert_eq!(request.address, apns(token_a()));
        assert_eq!(request.badge, 1);
        assert_eq!(request.collapse_key, MOBILE_PUSH_COLLAPSE_KEY);
        assert_eq!(request.expires_at, to_iso_string(T0 + OUTBOX_ENTRY_TTL_MS));
        let payload = wire(&sent[0].payload);
        assert_eq!(
            payload,
            json!({
                "aps": {
                    "alert": { "loc-key": WAITING, "loc-args": ["1"] },
                    "badge": 1,
                    "thread-id": "attention",
                    "category": "ORRERY_ATTENTION",
                },
                "h": hint_of(&sent[0]),
            })
        );
        assert_eq!(MOBILE_PUSH_PAYLOAD_SCHEMA.parse(&payload).unwrap(), payload);
        assert_includes(
            &outbox.journal().entries,
            json!([{ "state": "sent", "tier": "permission", "subject": "ask-0001" }]),
        );
    });
}

#[test]
fn alerts_a_gate_only_after_sixty_seconds_still_pending() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.gate()]);
        let outbox = w.outbox();
        w.clock.advance(GATE_ALERT_DELAY_MS - 1);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 0);
        w.clock.advance(1);
        outbox.reconcile().await.unwrap();
        w.clock.advance(60_000);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 1);
    });
}

#[test]
fn never_alerts_a_gate_answered_within_its_sixty_seconds() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.gate()]);
        let outbox = w.outbox();
        w.clock.advance(30_000);
        outbox.reconcile().await.unwrap();
        w.set(&device, []);
        w.clock.advance(60_000);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 0);
    });
}

#[test]
fn alerts_a_gate_that_reopens_as_a_new_revision() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        let opened = |at: i64| MobileSourceAttention {
            opened_at: to_iso_string(at),
            ..w.gate()
        };
        w.set(&device, [opened(T0 - GATE_ALERT_DELAY_MS)]);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        w.set(&device, [opened(T0 + 1_000)]);
        w.clock.advance(GATE_ALERT_DELAY_MS + 1_000);
        outbox.reconcile().await.unwrap();
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 2);
    });
}

#[test]
fn alerts_a_failure_once_and_never_one_from_before_the_address_or_outside_the_window() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.clock.advance(1_000);
        let failed = |run_id: &str, at: i64| MobileSourceAttention {
            run_id: run_id.to_owned(),
            opened_at: to_iso_string(at),
            ..w.failure()
        };
        w.set_counting(&device, [failed("run-before", T0 - 1), failed("run-after", w.now())], 0);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 1);
        assert_eq!(w.states().keys().collect::<Vec<_>>(), ["run-after"]);
        // The waiting count is what waits on an answer; a failure does not add to it.
        assert_eq!(w.sent()[0].request.badge, 0);
        w.clock.advance(FAILURE_ALERT_WINDOW_MS + 1);
        w.set_counting(&device, [failed("run-late", w.now() - FAILURE_ALERT_WINDOW_MS - 1)], 0);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 1);
    });
}

#[test]
fn ignores_what_is_not_pending_sources_it_does_not_tier_and_runs_the_device_may_not_read() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.hidden.borrow_mut().insert("run-hidden".to_owned());
        w.set(
            &device,
            [
                MobileSourceAttention {
                    state: SourceState::Expired,
                    ..w.ask()
                },
                MobileSourceAttention {
                    state: SourceState::Answered,
                    ..w.ask_as("ask-answered")
                },
                MobileSourceAttention {
                    source: "question".to_owned(),
                    ..w.ask_as("q-1")
                },
                MobileSourceAttention {
                    run_id: "run-hidden".to_owned(),
                    ..w.ask_as("ask-hidden")
                },
            ],
        );
        w.pass().await;
        assert_eq!(w.sends(), 0);
    });
}

#[test]
fn sends_one_alert_per_device_per_pass_carrying_the_devices_own_count() {
    local(async {
        let w = World::new();
        let one = w.enroll().await;
        let two = w.enroll_at(apns(token_b())).await;
        w.set(&one, ["a-1", "a-2", "a-3"].map(|id| w.ask_as(id)));
        w.set_counting(&two, [w.ask_as("b-1")], 4);
        w.pass().await;
        assert_eq!(badges(&w.provider), [(token_a(), 3), (token_b(), 4)]);
        let sent = w.sent();
        assert_ne!(hint_of(&sent[0]), hint_of(&sent[1]));
    });
}

// ------------------------------------------------------------------ who is alerted

#[test]
fn never_alerts_a_revoked_enrollment_a_revoked_credential_or_a_device_with_no_address() {
    local(async {
        let w = World::new();
        let revoked = w.enroll().await;
        let credential_gone = w.enroll().await;
        let no_address = w.enroll().await;
        for device in [&revoked, &credential_gone, &no_address] {
            w.set(device, [w.ask()]);
        }
        w.revoke_enrollment(&revoked.enrollment_id).await;
        w.credentials.revoke(&credential_gone.credential_id).await.unwrap();
        w.addresses
            .unregister(&no_address.enrollment_id, || Ok(()))
            .await
            .unwrap();
        w.pass().await;
        assert_eq!(w.sent(), []);
    });
}

#[test]
fn withdraws_a_queued_alert_when_the_device_is_revoked_before_it_is_sent() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let (credentials, id) = (w.credentials.clone(), device.credential_id.clone());
        let outbox = w.outbox_at(once(OutboxBoundary::Persisted, async move || {
            credentials.revoke(&id).await.unwrap();
        }));
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sent(), []);
        assert_includes(&outbox.journal().entries, json!([{ "state": "withdrawn" }]));
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sent(), []);
        assert_eq!(outbox.journal().entries, []);
    });
}

#[test]
fn leaves_a_devices_entries_alone_while_its_source_cannot_be_read() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        w.provider.answer([server_error()]);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        w.fail_source.set(true);
        outbox.reconcile().await.unwrap();
        assert_includes(&outbox.journal().entries, json!([{ "state": "queued", "attempts": 1 }]));
        w.fail_source.set(false);
        w.clock.advance(PUSH_BACKOFF_BASE_MS);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 2);
        assert_includes(&outbox.journal().entries, json!([{ "state": "sent" }]));
    });
}

// ------------------------------------------------------------------ recheck before the provider

/// A fake provider that runs `during` while a send is with it, as a slow provider would.
struct SlowProvider<F> {
    fake: FakePushProvider,
    during: F,
}

impl<F: Fn(&PushSend)> SlowProvider<F> {
    fn new(during: F) -> Rc<Self> {
        Rc::new(SlowProvider {
            fake: FakePushProvider::new(),
            during,
        })
    }
}

#[async_trait(?Send)]
impl<F: Fn(&PushSend)> PushProvider for SlowProvider<F> {
    fn name(&self) -> &'static str {
        "slow"
    }
    async fn send(&self, request: &PushSend) -> Result<PushSendResult> {
        let result = self.fake.send(request).await;
        (self.during)(request);
        result
    }
}

#[test]
fn never_sends_an_item_resolved_between_the_durable_enqueue_and_the_provider_handoff() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let on_disk = Rc::new(RefCell::new(Json::Null));
        let outbox = w.outbox_at(once(OutboxBoundary::Persisted, {
            let (w, on_disk, id) = (w.clone(), on_disk.clone(), device.enrollment_id.clone());
            async move || {
                on_disk.replace(json::parse(&w.dir.read(MOBILE_OUTBOX_FILE)).unwrap());
                w.set_for(&id, [], 0);
            }
        }));
        outbox.reconcile().await.unwrap();
        // It was durably enqueued as sending, then answered before the provider saw it.
        assert_includes(
            &*on_disk.borrow(),
            json!({ "entries": [{ "state": "sending", "attempts": 1 }] }),
        );
        assert_eq!(w.sent(), []);
        assert_includes(&outbox.journal().entries, json!([{ "state": "withdrawn" }]));
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sent(), []);
    });
}

#[test]
fn sends_only_what_is_still_due_with_the_count_and_badge_read_at_handoff() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, ["ask-1", "ask-2", "ask-3"].map(|id| w.ask_as(id)));
        let (world, id) = (w.clone(), device.enrollment_id.clone());
        let outbox = w.outbox_at(once(OutboxBoundary::Persisted, async move || {
            world.set_for(&id, [world.ask_as("ask-2")], 1);
        }));
        outbox.reconcile().await.unwrap();
        let sent = w.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].request.badge, 1);
        let expected = json!({ "aps": { "alert": { "loc-args": ["1"] }, "badge": 1 } });
        assert_includes(&sent[0].payload, expected);
        assert_eq!(
            wire(&w.states()),
            json!({ "ask-1": "withdrawn", "ask-2": "sent", "ask-3": "withdrawn" })
        );
    });
}

#[test]
fn drops_an_item_resolved_while_an_earlier_devices_send_is_with_the_provider() {
    local(async {
        let w = World::new();
        let one = w.enroll().await;
        let two = w.enroll_at(apns(token_b())).await;
        w.set(&one, [w.ask_as("a-1")]);
        w.set(&two, [w.ask_as("b-1"), w.ask_as("b-2")]);
        let slow = SlowProvider::new({
            let (w, id) = (w.clone(), two.enrollment_id.clone());
            move |request: &PushSend| {
                if token_of(&request.address) == token_a() {
                    w.set_for(&id, [w.ask_as("b-2")], 1);
                }
            }
        });
        let through = |provider: Rc<dyn PushProvider>| {
            MobileOutbox::new(MobileOutboxOptions {
                provider,
                ..w.options()
            })
        };
        through(slow.clone()).reconcile().await.unwrap();
        assert_eq!(badges(&slow.fake), [(token_a(), 1), (token_b(), 1)]);
        // And when everything of the second device resolves during the first send, nothing goes to it.
        let three = w.enroll_at(apns("c".repeat(64))).await;
        let four = w.enroll_at(apns("d".repeat(64))).await;
        w.set(&one, []);
        w.set(&two, []);
        w.set(&three, [w.ask_as("c-1")]);
        w.set(&four, [w.ask_as("d-1")]);
        let slower = SlowProvider::new({
            let (w, id) = (w.clone(), four.enrollment_id.clone());
            move |_: &PushSend| w.set_for(&id, [], 0)
        });
        through(slower.clone()).reconcile().await.unwrap();
        assert_eq!(tokens(&slower.fake), ["c".repeat(64)]);
    });
}

#[test]
fn withdraws_an_item_that_moved_out_of_the_devices_view_before_handoff() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let world = w.clone();
        let outbox = w.outbox_at(once(OutboxBoundary::Persisted, async move || {
            world.hidden.borrow_mut().insert("run-0001".to_owned());
        }));
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sent(), []);
        assert_includes(&outbox.journal().entries, json!([{ "state": "withdrawn" }]));
    });
}

#[test]
fn expires_an_item_whose_time_ran_out_before_handoff_and_never_sends_it_late() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let clock = w.clock.clone();
        let outbox = w.outbox_at(once(OutboxBoundary::Persisted, async move || {
            clock.advance(OUTBOX_ENTRY_TTL_MS);
        }));
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sent(), []);
        assert_includes(&outbox.journal().entries, json!([{ "state": "expired" }]));
    });
}

/// The alert is withdrawn when `change` befalls its enrollment before the handoff.
async fn withdrawn_when<F: AsyncFnOnce(Rc<World>, String) + 'static>(change: F) {
    let w = World::new();
    let device = w.enroll().await;
    w.set(&device, [w.ask()]);
    let (world, id) = (w.clone(), device.enrollment_id.clone());
    let outbox = w.outbox_at(once(OutboxBoundary::Persisted, async move || change(world, id).await));
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sent(), []);
    assert_includes(&outbox.journal().entries, json!([{ "state": "withdrawn" }]));
}

#[test]
fn withdraws_when_the_enrollments_policy_revision_changed_before_handoff() {
    local(withdrawn_when(async |w: Rc<World>, id: String| {
        w.change(&id, |device| device.policy_revision = "policy-0002".to_owned())
            .await;
    }));
}

#[test]
fn withdraws_when_the_enrollments_scope_changed_before_handoff() {
    local(withdrawn_when(async |w: Rc<World>, id: String| {
        w.change(&id, |device| {
            device.scope.workflows = Grant::Only(vec!["one".to_owned()])
        })
        .await;
    }));
}

#[test]
fn withdraws_when_the_address_was_replaced_even_with_the_same_token() {
    local(withdrawn_when(async |w: Rc<World>, id: String| {
        w.register(&id, &apns_production(token_a())).await;
    }));
}

/// The final recheck's own reads await the projections and the run authorization. A device
/// revoked, expired or re-addressed (`change`) while those reads are in flight is caught after them.
async fn sends_nothing_when<F: AsyncFnOnce(&World, &str)>(phase: Reading, change: F) {
    let w = World::new();
    let device = w.enroll().await;
    w.set(&device, [w.ask()]);
    let (outbox, entered, release) = stalled_at(&w, phase);
    let pass = outbox.reconcile();
    entered.await;
    // The read has captured the old enrollment and address and is now waiting.
    assert_includes(
        &outbox.journal().entries,
        json!([{ "state": "sending", "attempts": 1 }]),
    );
    change(&w, &device.enrollment_id).await;
    release.resolve(());
    pass.await.unwrap();
    assert_eq!(w.sent(), []);
    assert_includes(
        &outbox.journal().entries,
        json!([{ "state": "withdrawn", "attempts": 1 }]),
    );
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sent(), []);
}

/// An outbox whose final recheck stalls at `phase`: armed once the entry is durably `sending`.
fn stalled_at(w: &Rc<World>, phase: Reading) -> (Rc<MobileOutbox>, Promise<()>, orrery_base::Resolver<()>) {
    let (entered, enter) = Promise::with_resolver();
    let (released, release) = Promise::with_resolver();
    let world = w.clone();
    let outbox = w.outbox_at(once(OutboxBoundary::Persisted, async move || {
        world.stall.replace(Some(Stall {
            at: phase,
            entered: enter,
            release: released,
        }));
    }));
    (outbox, entered, release)
}

async fn is_revoked(w: &World, id: &str) {
    w.revoke_enrollment(id).await;
}
async fn expires(w: &World, id: &str) {
    let now = w.iso();
    w.change(id, |device| device.expires_at = now).await;
}
async fn is_readdressed(w: &World, id: &str) {
    let later = w.now() + 1;
    let other = apns(token_b());
    w.addresses.register(id, &other, later, || Ok(())).await.unwrap();
}

#[test]
fn sends_nothing_when_the_enrollment_is_revoked_while_the_final_projection_read_is_in_flight() {
    local(sends_nothing_when(Reading::Projection, is_revoked));
}
#[test]
fn sends_nothing_when_the_enrollment_expires_while_the_final_projection_read_is_in_flight() {
    local(sends_nothing_when(Reading::Projection, expires));
}
#[test]
fn sends_nothing_when_the_address_is_replaced_while_the_final_projection_read_is_in_flight() {
    local(sends_nothing_when(Reading::Projection, is_readdressed));
}
#[test]
fn sends_nothing_when_the_enrollment_is_revoked_while_the_final_authorization_read_is_in_flight() {
    local(sends_nothing_when(Reading::Authorization, is_revoked));
}
#[test]
fn sends_nothing_when_the_enrollment_expires_while_the_final_authorization_read_is_in_flight() {
    local(sends_nothing_when(Reading::Authorization, expires));
}
#[test]
fn sends_nothing_when_the_address_is_replaced_while_the_final_authorization_read_is_in_flight() {
    local(sends_nothing_when(Reading::Authorization, is_readdressed));
}

#[test]
fn sends_after_a_stalled_final_read_when_nothing_changed_meanwhile() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let (outbox, entered, release) = stalled_at(&w, Reading::Authorization);
        let pass = outbox.reconcile();
        entered.await;
        release.resolve(());
        pass.await.unwrap();
        assert_eq!(w.sent_to(), [token_a()]);
        assert_includes(&outbox.journal().entries, json!([{ "state": "sent" }]));
    });
}

#[test]
fn holds_the_alert_unsent_when_the_sources_cannot_be_read_at_handoff() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let world = w.clone();
        let outbox = w.outbox_at(once(OutboxBoundary::Persisted, async move || {
            world.fail_source.set(true);
        }));
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sent(), []);
        assert_includes(&outbox.journal().entries, json!([{ "state": "queued", "attempts": 0 }]));
        w.fail_source.set(false);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 1);
    });
}

// ------------------------------------------------------------------ failure-only alerts

fn failed_payload(hint: &str) -> Json {
    json!({
        "aps": {
            "alert": { "loc-key": "ATTENTION_FAILED" },
            "badge": 0,
            "thread-id": "attention",
            "category": "ORRERY_ATTENTION",
        },
        "h": hint,
    })
}

#[test]
fn announce_a_failed_run_with_the_count_free_template_and_a_cleared_badge() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.clock.advance(1_000);
        w.set_counting(&device, [w.failure()], 0);
        w.pass().await;
        let sent = w.sent();
        assert_eq!(sent.len(), 1);
        let hint = hint_of(&sent[0]).to_owned();
        let template = AttentionTemplate::AttentionFailed { hint: hint.clone() };
        assert_eq!(sent[0].request.template, template);
        assert_eq!(sent[0].request.badge, 0);
        let payload = wire(&sent[0].payload);
        assert_eq!(payload, failed_payload(&hint));
        assert!(!json::stringify(&payload).contains("loc-args"));
    });
}

#[test]
fn use_the_count_template_when_something_also_waits_on_an_answer() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.clock.advance(1_000);
        w.set_counting(&device, [w.ask(), w.failure()], 1);
        w.pass().await;
        assert_includes(
            &w.sent()[0].payload,
            json!({ "aps": { "alert": { "loc-key": WAITING, "loc-args": ["1"] }, "badge": 1 } }),
        );
    });
}

#[test]
fn fall_back_to_the_failure_template_when_the_waiting_item_resolved_before_handoff() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.clock.advance(1_000);
        let failure = w.failure();
        w.set_counting(&device, [w.ask(), failure.clone()], 1);
        let (world, id) = (w.clone(), device.enrollment_id.clone());
        let outbox = w.outbox_at(at(OutboxBoundary::Persisted, async move || {
            world.set_for(&id, [failure.clone()], 0);
        }));
        outbox.reconcile().await.unwrap();
        let sent = w.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(wire(&sent[0].payload), failed_payload(hint_of(&sent[0])));
    });
}

#[test]
fn never_announce_zero_waiting_with_nothing_waiting_and_no_failure_nothing_is_sent() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        // A source that lists an ask but counts nothing waiting: there is nothing true to announce.
        w.set_counting(&device, [w.ask()], 0);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sent(), []);
        assert_includes(&outbox.journal().entries, json!([{ "state": "withdrawn" }]));
    });
}

#[test]
fn refuse_a_badge_that_does_not_match_the_template() {
    let hint = || "A".repeat(22);
    let waiting = |waiting| AttentionTemplate::AttentionWaiting { waiting, hint: hint() };
    for (template, badge) in [
        (AttentionTemplate::AttentionFailed { hint: hint() }, 2),
        (waiting(2), 0),
        (waiting(0), 0),
    ] {
        let request = PushSend {
            address: apns(token_a()),
            template,
            badge,
            collapse_key: MOBILE_PUSH_COLLAPSE_KEY.to_owned(),
            expires_at: to_iso_string(T0),
        };
        assert!(render_push_payload(&request).is_err(), "{request:?}");
    }
}

// ------------------------------------------------------------------ restart

#[test]
fn before_anything_is_written_decides_again_and_sends_once() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        crashes(&w, OutboxBoundary::Planned).await;
        assert_eq!(w.sends(), 0);
        w.pass().await;
        w.pass().await;
        assert_eq!(w.sends(), 1);
    });
}

#[test]
fn after_the_alert_is_recorded_as_sending_before_the_provider_sends_once() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        crashes(&w, OutboxBoundary::Persisted).await;
        assert_eq!(w.sends(), 0);
        assert_includes(
            &json::parse(&w.dir.read(MOBILE_OUTBOX_FILE)).unwrap(),
            json!({ "entries": [{ "state": "sending", "attempts": 1 }] }),
        );
        w.pass().await;
        w.pass().await;
        assert_eq!(w.sends(), 1);
    });
}

fn collapse_keys(sent: &[FakePushSend]) -> HashSet<&str> {
    sent.iter().map(|s| s.request.collapse_key.as_str()).collect()
}

#[test]
fn after_the_provider_accepted_before_the_answer_is_recorded_sends_again_under_the_same_collapse_key() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        crashes(&w, OutboxBoundary::Sent).await;
        assert_eq!(w.sends(), 1);
        w.pass().await;
        w.pass().await;
        // At least once: the repeat replaces the first on the phone.
        assert_eq!(w.sends(), 2);
        assert_eq!(collapse_keys(&w.sent()), HashSet::from([MOBILE_PUSH_COLLAPSE_KEY]));
    });
}

#[test]
fn after_the_answer_is_recorded_sends_nothing_more() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        for _ in 0..3 {
            w.pass().await;
        }
        assert_eq!(w.sends(), 1);
    });
}

#[test]
fn does_not_repeat_an_alert_when_the_item_is_answered_while_the_daemon_was_down() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        crashes(&w, OutboxBoundary::Persisted).await;
        w.set(&device, []);
        w.pass().await;
        assert_eq!(w.sends(), 0);
    });
}

#[test]
fn reads_an_unreadable_journal_as_empty() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        w.dir.write(MOBILE_OUTBOX_FILE, "{ not json");
        w.pass().await;
        assert_eq!(w.sends(), 1);
    });
}

// ------------------------------------------------------------------ duplicates and saturation

/// Three calls at once, all of which must succeed.
async fn reconcile_thrice(outbox: &Rc<MobileOutbox>) {
    let (a, b, c) = join3(outbox.reconcile(), outbox.reconcile(), outbox.reconcile()).await;
    a.and(b).and(c).unwrap();
}

#[test]
fn runs_one_pass_at_a_time_and_dedupes_concurrent_reconciles() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let outbox = w.outbox();
        reconcile_thrice(&outbox).await;
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 1);
    });
}

#[test]
fn stays_bounded_with_more_waiting_than_it_tracks_and_alerts_once_with_the_whole_count() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        let many = w.many();
        w.set(&device, many.clone());
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 1);
        assert_eq!(w.sent()[0].request.badge, 1_500);
        assert_eq!(outbox.journal().entries.len(), OUTBOX_MAX_TRACKED_PER_ENROLLMENT);
        // Answering the tracked ones brings newer ones in, which are new to the device.
        let left = many.len() - OUTBOX_MAX_TRACKED_PER_ENROLLMENT;
        w.set(&device, many.into_iter().take(left));
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 2);
        assert!(outbox.journal().entries.len() <= OUTBOX_MAX_TRACKED_PER_ENROLLMENT);
    });
}

#[test]
fn forgets_an_entry_once_its_item_is_no_longer_due() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        w.set(&device, []);
        outbox.reconcile().await.unwrap();
        assert_eq!(outbox.journal().entries, []);
    });
}

// ------------------------------------------------------------------ provider answers

async fn backs_off_after(error_class: MobilePushErrorClass) {
    let w = World::new();
    let device = w.enroll().await;
    w.set(&device, [w.ask()]);
    w.provider.answer([retry(error_class), retry(error_class)]);
    let outbox = w.outbox();
    outbox.reconcile().await.unwrap();
    let health = w.health(&device).unwrap();
    assert!(health.registered);
    assert_eq!(health.last_error_class, Some(error_class));
    assert_eq!(health.last_accepted_at, None);
    // Inside the first backoff nothing is sent, however often it reconciles.
    w.clock.advance(PUSH_BACKOFF_BASE_MS - 1);
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sends(), 1);
    w.clock.advance(1);
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sends(), 2);
    // The second failure doubles the wait.
    w.clock.advance(push_backoff_ms(2, None) as i64 - 1);
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sends(), 2);
    w.clock.advance(1);
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sends(), 3);
    assert_includes(&outbox.journal().entries, json!([{ "state": "sent", "attempts": 3 }]));
    let health = w.health(&device).unwrap();
    assert_eq!(health.last_accepted_at, Some(w.iso()));
    assert_eq!(health.last_error_class, Some(error_class));
    assert_eq!(health.environment, Some(MobilePushEnvironment::Sandbox));
}

#[test]
fn backs_off_after_429_then_sends_and_keeps_the_error_in_health() {
    local(backs_off_after(MobilePushErrorClass::RateLimited));
}

#[test]
fn backs_off_after_5xx_then_sends_and_keeps_the_error_in_health() {
    local(backs_off_after(MobilePushErrorClass::Server));
}

#[test]
fn honours_a_providers_longer_retry_after_and_reads_a_throw_as_a_network_failure() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let limited = PushSendResult::retry(MobilePushErrorClass::RateLimited, Some(120_000.0));
        w.provider.answer([Ok(limited), Err(OrreryError::plain("ECONNRESET"))]);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        w.clock.advance(119_999);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 1);
        w.clock.advance(1);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 2);
        let health = w.health(&device).unwrap();
        assert_eq!(health.last_error_class, Some(MobilePushErrorClass::Network));
    });
}

/// Reconcile every thirty seconds until every alert of `T0` is past its time.
async fn past_the_expiry(w: &World, outbox: &Rc<MobileOutbox>) {
    while w.now() < T0 + OUTBOX_ENTRY_TTL_MS + 60_000 {
        outbox.reconcile().await.unwrap();
        w.clock.advance(30_000);
    }
}

#[track_caller]
fn all_expire_with_the_first(w: &World) {
    for sent in w.sent() {
        assert_eq!(date::parse(&sent.request.expires_at), Some(T0 + OUTBOX_ENTRY_TTL_MS));
    }
}

#[test]
fn expires_an_alert_that_cannot_be_sent_in_time_and_never_sends_it_late() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        w.provider.answer(failing(50, &server_error()));
        let outbox = w.outbox();
        past_the_expiry(&w, &outbox).await;
        let sends = w.sends();
        assert!(sends > 1 && sends < 20, "{sends}");
        all_expire_with_the_first(&w);
        // Still pending, still due: the expired entry is what keeps it from being queued again.
        assert_includes(&outbox.journal().entries, json!([{ "state": "expired" }]));
        w.clock.advance(3_600_000);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), sends);
    });
}

/// The device's address was rejected and removed, and nothing more is sent.
async fn is_unregistered(w: &Rc<World>, device: &Device) {
    w.set(device, [w.ask()]);
    w.provider.answer([UNREGISTERED]);
    let outbox = w.outbox();
    outbox.reconcile().await.unwrap();
    assert_eq!(w.address(device), None);
    assert_eq!(
        w.health(device),
        Some(DevicePushHealth {
            last_error_class: Some(MobilePushErrorClass::Unregistered),
            last_error_at: Some(w.iso()),
            ..DevicePushHealth::new(false)
        })
    );
    w.set(device, [w.ask(), w.ask_as("ask-0002")]);
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sends(), 1);
}

#[test]
fn deletes_the_address_on_unregistered_and_sends_nothing_more() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        is_unregistered(&w, &device).await;
    });
}

/// Register `address` for `device` whenever a pass is at `point`.
fn registering(w: &Rc<World>, point: OutboxBoundary, device: &Device, address: PushAddress) -> AtBoundary {
    let (w, id) = (w.clone(), device.enrollment_id.clone());
    at(point, async move || w.register(&id, &address).await)
}

#[test]
fn keeps_an_address_registered_while_the_unregistered_answer_was_in_flight() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        w.provider.answer([UNREGISTERED]);
        let before = registering(&w, OutboxBoundary::Persisted, &device, apns_production(token_b()));
        w.outbox_at(before).reconcile().await.unwrap();
        // The address changed before the send: that alert was withdrawn, and the new one stays.
        assert_eq!(w.sends(), 0);
        assert_eq!(w.token(&device), Some(token_b()));
        // The first `Unregistered` answer was never used: that alert did not leave.
        let during = registering(&w, OutboxBoundary::Sent, &device, apns_production(token_a()));
        w.set(&device, [w.ask_as("ask-0002")]);
        w.outbox_at(during).reconcile().await.unwrap();
        assert_eq!(w.sent_to(), [token_b()]);
        assert_eq!(w.token(&device), Some(token_a()));
    });
}

// ------------------------------------------------------------------ what never leaves

/// None of the `planted` texts is in anything that was handed to the provider.
#[track_caller]
fn carries_none_of(sent: &FakePushSend, planted: &[&str]) {
    let everything = format!("{sent:?} {} {}", wire(&sent.payload), wire(&sent.fcm_data));
    for text in planted {
        assert!(!everything.contains(text), "{text} in {everything}");
    }
}

#[test]
fn puts_none_of_the_secrets_planted_in_what_waits_into_any_payload_or_request() {
    local(async {
        const RUN: &str = "CANARY-RUN-7f3a";
        const REQUEST: &str = "CANARY-REQUEST-91bc";
        const STEP: &str = "CANARY-STEP-22de";
        const SOURCE: &str = "CANARY-SOURCE-5a10";
        const ARTIFACT: &str = "CANARY-ARTIFACT-c4d2";
        let w = World::new();
        let device = w.enroll().await;
        w.clock.advance(1_000);
        w.set(
            &device,
            [
                MobileSourceAttention {
                    run_id: RUN.to_owned(),
                    step_run_id: Some(STEP.to_owned()),
                    artifact_ids: Some(vec![ARTIFACT.to_owned()]),
                    ..w.ask_as(REQUEST)
                },
                MobileSourceAttention {
                    run_id: RUN.to_owned(),
                    request_id: Some(format!("{REQUEST}-gate")),
                    opened_at: to_iso_string(T0 - GATE_ALERT_DELAY_MS),
                    ..w.gate()
                },
                MobileSourceAttention {
                    run_id: format!("{RUN}-failed"),
                    ..w.failure()
                },
                MobileSourceAttention {
                    source: SOURCE.to_owned(),
                    run_id: RUN.to_owned(),
                    ..w.ask_as("x")
                },
            ],
        );
        w.provider.answer([server_error()]);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        w.clock.advance(PUSH_BACKOFF_BASE_MS);
        outbox.reconcile().await.unwrap();
        let sent = w.sent();
        assert!(!sent.is_empty());
        for sent in &sent {
            carries_none_of(sent, &[RUN, REQUEST, STEP, SOURCE, ARTIFACT]);
            let payload = wire(&sent.payload);
            assert_eq!(MOBILE_PUSH_PAYLOAD_SCHEMA.parse(&payload).unwrap(), payload);
            // These are every field there is: one more would not compile here.
            let PushSend {
                address: _,
                template,
                badge: _,
                collapse_key: _,
                expires_at: _,
            } = &sent.request;
            let AttentionTemplate::AttentionWaiting { waiting: _, hint: _ } = template else {
                panic!("expected a count, got {template:?}");
            };
        }
    });
}

#[test]
fn refuses_a_payload_that_is_not_the_fixed_template() {
    let good = json!({
        "aps": {
            "alert": { "loc-key": WAITING, "loc-args": ["1"] },
            "badge": 1,
            "thread-id": "attention",
            "category": "ORRERY_ATTENTION",
        },
        "h": "A".repeat(22),
    });
    let failed_good = failed_payload(&"A".repeat(22));
    assert!(MOBILE_PUSH_PAYLOAD_SCHEMA.accepts(&good));
    assert!(MOBILE_PUSH_PAYLOAD_SCHEMA.accepts(&failed_good));
    /// `payload` with `value` at the path.
    fn with(payload: &Json, path: &[&str], value: Json) -> Json {
        let mut payload = payload.clone();
        let mut at = &mut payload;
        for key in path {
            at = &mut at[*key];
        }
        *at = value;
        payload
    }
    let alert = |key: &str, args: Json| json!({ "loc-key": key, "loc-args": args });
    for bad in [
        with(&good, &["run"], json!("x")),
        with(&good, &["aps", "alert", "body"], json!("Ship it?")),
        with(&good, &["aps", "alert", "loc-args"], json!(["Ship it?"])),
        with(&good, &["aps", "category"], json!("OTHER")),
        with(&good, &["h"], json!("not a hint")),
        // A count of zero is never announced; a failure alert carries no count and no badge.
        with(
            &with(&good, &["aps", "alert"], alert(WAITING, json!(["0"]))),
            &["aps", "badge"],
            json!(0),
        ),
        with(&failed_good, &["aps", "alert"], alert("ATTENTION_FAILED", json!(["1"]))),
        with(&failed_good, &["aps", "badge"], json!(1)),
        with(&failed_good, &["aps", "alert"], json!({ "loc-key": WAITING })),
    ] {
        assert!(!MOBILE_PUSH_PAYLOAD_SCHEMA.accepts(&bad), "{bad}");
    }
}

// ------------------------------------------------------------------ FCM addresses (#1848), through the same outbox

/// What an FCM message carries is what its strict schema allows, and nothing it would drop.
#[track_caller]
fn fcm_data(sent: &FakePushSend) -> Json {
    let data = wire(sent.fcm_data.as_ref().expect("an FCM send"));
    assert_eq!(MOBILE_PUSH_FCM_DATA_SCHEMA.parse(&data).unwrap(), data);
    data
}

#[test]
fn fcm_alerts_with_the_same_fixed_payload_as_fcm_data_and_labels_acceptance_as_fcms() {
    local(async {
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        w.set(&device, [w.ask(), w.ask_as("ask-0002")]);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        outbox.reconcile().await.unwrap();
        let sent = w.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].request.address, fcm(fcm_a()));
        assert_eq!(
            fcm_data(&sent[0]),
            json!({
                "locKey": WAITING,
                "count": "2",
                "badge": "2",
                "threadId": "attention",
                "category": "ORRERY_ATTENTION",
                "h": hint_of(&sent[0]),
            })
        );
        // Accepted by FCM, and said so: not APNs, and not delivered, displayed or answered.
        assert_eq!(
            w.health(&device),
            Some(DevicePushHealth {
                provider: Some(MobilePushProvider::Fcm),
                last_accepted_at: Some(w.iso()),
                accepted_by: Some(MobilePushProvider::Fcm),
                ..DevicePushHealth::new(true)
            })
        );
    });
}

#[test]
fn fcm_sends_the_count_free_failure_template_as_fcm_data_with_a_cleared_badge() {
    local(async {
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        w.clock.advance(1_000);
        w.set_counting(&device, [w.failure()], 0);
        w.pass().await;
        let sent = w.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(
            fcm_data(&sent[0]),
            json!({
                "locKey": "ATTENTION_FAILED",
                "badge": "0",
                "threadId": "attention",
                "category": "ORRERY_ATTENTION",
                "h": hint_of(&sent[0]),
            })
        );
    });
}

#[test]
fn serves_apns_and_fcm_devices_in_one_pass_from_one_journal() {
    local(async {
        let w = World::new();
        let phone = w.enroll().await;
        let android = w.enroll_at(fcm(fcm_a())).await;
        w.set(&phone, [w.ask()]);
        w.set(&android, [w.ask_as("ask-0002")]);
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        outbox.reconcile().await.unwrap();
        let sent: Vec<_> = w.sent().into_iter().map(|s| s.request.address).collect();
        assert_eq!(sent, [apns(token_a()), fcm(fcm_a())]);
        let entries = outbox.journal().entries;
        let entries: Vec<_> = entries.into_iter().map(|e| (e.enrollment_id, e.state)).collect();
        assert_eq!(
            entries,
            [
                (phone.enrollment_id.clone(), OutboxEntryState::Sent),
                (android.enrollment_id.clone(), OutboxEntryState::Sent),
            ]
        );
        for (device, service) in [(&phone, MobilePushProvider::Apns), (&android, MobilePushProvider::Fcm)] {
            let health = w.health(device).unwrap();
            assert_eq!((health.provider, health.accepted_by), (Some(service), Some(service)));
        }
    });
}

async fn fcm_restarts_at(point: OutboxBoundary, sends: usize) {
    let w = World::new();
    let device = w.enroll_at(fcm(fcm_a())).await;
    w.set(&device, [w.ask()]);
    crashes(&w, point).await;
    w.pass().await;
    w.pass().await;
    let sent = w.sent();
    assert_eq!(sent.len(), sends);
    assert_eq!(collapse_keys(&sent), HashSet::from([MOBILE_PUSH_COLLAPSE_KEY]));
    for sent in &sent {
        assert_eq!(push_provider_of(&sent.request.address), MobilePushProvider::Fcm);
    }
}

#[test]
fn fcm_restarts_at_the_planned_boundary_and_sends_once() {
    local(fcm_restarts_at(OutboxBoundary::Planned, 1));
}
#[test]
fn fcm_restarts_at_the_persisted_boundary_and_sends_once() {
    local(fcm_restarts_at(OutboxBoundary::Persisted, 1));
}
#[test]
fn fcm_restarts_at_the_sent_boundary_and_sends_again_under_the_same_collapse_key() {
    local(fcm_restarts_at(OutboxBoundary::Sent, 2));
}

#[test]
fn fcm_dedupes_duplicate_and_reordered_hints_and_catches_up_on_one_missed_while_down() {
    local(async {
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        let first = w.ask();
        let second = w.ask_as("ask-0002");
        w.set(&device, [first.clone(), second.clone()]);
        let outbox = w.outbox();
        reconcile_thrice(&outbox).await;
        // The same items, reordered and repeated: nothing new is due.
        w.set_counting(&device, [second.clone(), first.clone(), second.clone()], 2);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), 1);
        // A third arrived while the daemon was down (no change event): the next pass finds it.
        w.clock.advance(1_000);
        w.set(&device, [first, second, w.ask_as("ask-0003")]);
        w.pass().await;
        let sent = w.sent();
        assert_eq!(sent.len(), 2);
        assert_includes(&fcm_data(&sent[1]), json!({ "count": "3", "badge": "3" }));
    });
}

#[test]
fn fcm_stays_bounded_under_saturation_and_alerts_once_with_the_whole_count() {
    local(async {
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        w.set(&device, w.many());
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        outbox.reconcile().await.unwrap();
        let sent = w.sent();
        assert_eq!(sent.len(), 1);
        assert_includes(&fcm_data(&sent[0]), json!({ "count": "1500", "badge": "1500" }));
        assert_eq!(outbox.journal().entries.len(), OUTBOX_MAX_TRACKED_PER_ENROLLMENT);
    });
}

async fn fcm_backs_off_after(
    answer: Result<PushSendResult>,
    error_class: MobilePushErrorClass,
    retry_after: Option<f64>,
) {
    let w = World::new();
    let device = w.enroll_at(fcm(fcm_a())).await;
    w.set(&device, [w.ask()]);
    w.provider.answer([answer]);
    let outbox = w.outbox();
    outbox.reconcile().await.unwrap();
    let health = w.health(&device).unwrap();
    assert_eq!(health.provider, Some(MobilePushProvider::Fcm));
    assert_eq!(health.last_error_class, Some(error_class));
    assert_eq!(health.last_accepted_at, None);
    let wait = push_backoff_ms(1, retry_after) as i64;
    w.clock.advance(wait - 1);
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sends(), 1);
    w.clock.advance(1);
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sends(), 2);
    let health = w.health(&device).unwrap();
    assert_eq!(health.accepted_by, Some(MobilePushProvider::Fcm));
    assert_eq!(health.last_error_class, Some(error_class));
}

#[test]
fn fcm_backs_off_after_429_on_the_shared_policy_then_sends() {
    let class = MobilePushErrorClass::RateLimited;
    let asked = Some(30_000.0);
    local(fcm_backs_off_after(
        Ok(PushSendResult::retry(class, asked)),
        class,
        asked,
    ));
}
#[test]
fn fcm_backs_off_after_5xx_on_the_shared_policy_then_sends() {
    let class = MobilePushErrorClass::Server;
    local(fcm_backs_off_after(retry(class), class, None));
}
#[test]
fn fcm_backs_off_after_a_timeout_on_the_shared_policy_then_sends() {
    let timeout = OrreryError::plain("The operation was aborted due to timeout");
    local(fcm_backs_off_after(Err(timeout), MobilePushErrorClass::Network, None));
}

#[test]
fn reports_a_relay_with_no_fcm_key_as_provider_not_configured_and_keeps_it_bounded() {
    local(async {
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        w.set(&device, [w.ask()]);
        w.provider
            .answer(failing(50, &Ok(PushSendResult::not_configured(None))));
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        assert_eq!(
            w.health(&device),
            Some(DevicePushHealth {
                provider: Some(MobilePushProvider::Fcm),
                last_error_class: Some(MobilePushErrorClass::Server),
                last_error_reason: Some(MobilePushErrorReason::ProviderNotConfigured),
                last_error_at: Some(w.iso()),
                ..DevicePushHealth::new(true)
            })
        );
        while w.now() < T0 + OUTBOX_ENTRY_TTL_MS + 60_000 {
            w.clock.advance(30_000);
            outbox.reconcile().await.unwrap();
        }
        // Retried on the backoff, never past the alert's expiry, then dropped.
        let sends = w.sends();
        assert!(sends > 1 && sends < 20, "{sends}");
        assert_includes(&outbox.journal().entries, json!([{ "state": "expired" }]));
        // A later error without a reason clears the reason.
        w.clock.advance(1_000);
        w.set(&device, [w.ask_as("ask-0002")]);
        w.clock.advance(3_600_000);
        let after = Rc::new(FakePushProvider::new());
        after.answer([retry(MobilePushErrorClass::Network)]);
        let options = MobileOutboxOptions {
            provider: after.clone(),
            ..w.options()
        };
        MobileOutbox::new(options).reconcile().await.unwrap();
        assert_eq!(after.sent().len(), 1);
        let health = w.health(&device).unwrap();
        assert_eq!(health.last_error_class, Some(MobilePushErrorClass::Network));
        assert_eq!(health.last_error_reason, None);
    });
}

#[test]
fn keeps_the_address_when_fcm_refuses_the_relays_setup_reports_it_and_recovers_once_fixed() {
    local(async {
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        w.set(&device, [w.ask()]);
        // A sender id mismatch or an unknown project: the relay's fault, not the token's.
        w.provider
            .answer(failing(3, &Ok(PushSendResult::rejected_config(None))));
        let outbox = w.outbox();
        outbox.reconcile().await.unwrap();
        assert_eq!(
            w.health(&device),
            Some(DevicePushHealth {
                provider: Some(MobilePushProvider::Fcm),
                last_error_class: Some(MobilePushErrorClass::Server),
                last_error_reason: Some(MobilePushErrorReason::ProviderRejectedConfig),
                last_error_at: Some(w.iso()),
                ..DevicePushHealth::new(true)
            })
        );
        assert_eq!(w.token(&device), Some(fcm_a()));
        // Retried on the backoff, bounded, and the address is never deleted.
        for failures in 1..=3 {
            w.clock.advance(push_backoff_ms(failures, None) as i64);
            outbox.reconcile().await.unwrap();
            assert!(w.address(&device).is_some());
        }
        assert_eq!(w.sends(), 4);
        // The operator fixed the relay: the same address is sent to and accepted.
        assert_eq!(w.sent_to().last(), Some(&fcm_a()));
        let health = w.health(&device).unwrap();
        assert!(health.registered);
        assert_eq!(health.accepted_by, Some(MobilePushProvider::Fcm));
        assert_includes(&outbox.journal().entries, json!([{ "state": "sent" }]));
    });
}

#[test]
fn fcm_expires_an_alert_it_cannot_send_in_time_and_never_sends_it_late() {
    local(async {
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        w.set(&device, [w.ask()]);
        w.provider.answer(failing(50, &server_error()));
        let outbox = w.outbox();
        past_the_expiry(&w, &outbox).await;
        let sends = w.sends();
        all_expire_with_the_first(&w);
        w.clock.advance(3_600_000);
        outbox.reconcile().await.unwrap();
        assert_eq!(w.sends(), sends);
    });
}

#[test]
fn deletes_an_unregistered_tokens_address_and_only_that_tokens() {
    local(async {
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        is_unregistered(&w, &device).await;

        // A token rotated while the answer was in flight survives the old token's `Unregistered`.
        let other = w.enroll_at(fcm(fcm_a())).await;
        w.set(&other, [w.ask_as("ask-0010")]);
        w.provider.answer([UNREGISTERED]);
        let rotated = registering(&w, OutboxBoundary::Sent, &other, fcm(fcm_b()));
        w.outbox_at(rotated).reconcile().await.unwrap();
        assert_eq!(w.token(&other), Some(fcm_b()));
    });
}

#[test]
fn never_sends_to_a_token_rotated_in_before_handoff_nor_to_a_revoked_enrollment() {
    local(async {
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        w.set(&device, [w.ask()]);
        // Rotated between the durable enqueue and the send: that alert is withdrawn, not misdirected.
        let rotated = registering(&w, OutboxBoundary::Persisted, &device, fcm(fcm_b()));
        w.outbox_at(rotated).reconcile().await.unwrap();
        assert_eq!(w.sends(), 0);
        // The next item goes to the new token only.
        w.set(&device, [w.ask_as("ask-0002")]);
        w.pass().await;
        assert_eq!(w.sent_to(), [fcm_b()]);
        // Revoked: nothing more, whatever token is on file.
        w.credentials.revoke(&device.credential_id).await.unwrap();
        w.set(&device, [w.ask_as("ask-0003")]);
        w.pass().await;
        assert_eq!(w.sends(), 1);
    });
}

#[test]
fn gives_a_token_no_reach_of_its_own_one_shared_by_two_enrollments_follows_each_ones_authority() {
    local(async {
        // Two enrollments registering the same token (a reinstall, or a copied token) are still two
        // addresses, each sent only what its own enrollment may read, and revoking one stops only it.
        let w = World::new();
        let mine = w.enroll_at(fcm(fcm_a())).await;
        let copied = w.enroll_at(fcm(fcm_a())).await;
        w.set(&mine, [w.ask()]);
        w.hidden.borrow_mut().insert("run-hidden".to_owned());
        let hidden = MobileSourceAttention {
            run_id: "run-hidden".to_owned(),
            ..w.ask_as("ask-hidden")
        };
        w.set(&copied, [hidden]);
        w.pass().await;
        assert_eq!(w.sends(), 1);
        w.revoke_enrollment(&mine.enrollment_id).await;
        w.set(&mine, [w.ask(), w.ask_as("ask-0002")]);
        w.pass().await;
        assert_eq!(w.sends(), 1);
    });
}

#[test]
fn puts_no_planted_secret_into_fcm_data_a_request_or_an_ordinary_log() {
    local(async {
        const RUN: &str = "CANARY-RUN-7f3a";
        const REQUEST: &str = "CANARY-REQUEST-91bc";
        const STEP: &str = "CANARY-STEP-22de";
        const HOST: &str = "CANARY-HOST-88e1.internal.invalid";
        const REPO: &str = "CANARY-REPO-acme-secret-project";
        const ARTIFACT: &str = "CANARY-ARTIFACT-c4d2";
        const CANARY: [&str; 6] = [RUN, REQUEST, STEP, HOST, REPO, ARTIFACT];
        let w = World::new();
        let device = w.enroll_at(fcm(fcm_a())).await;
        w.clock.advance(1_000);
        w.set(
            &device,
            [
                MobileSourceAttention {
                    run_id: RUN.to_owned(),
                    step_run_id: Some(STEP.to_owned()),
                    artifact_ids: Some(vec![ARTIFACT.to_owned()]),
                    ..w.ask_as(REQUEST)
                },
                MobileSourceAttention {
                    run_id: REPO.to_owned(),
                    request_id: Some(format!("{HOST}-gate")),
                    opened_at: to_iso_string(T0 - GATE_ALERT_DELAY_MS),
                    ..w.gate()
                },
                MobileSourceAttention {
                    run_id: format!("{RUN}-failed"),
                    ..w.failure()
                },
            ],
        );
        w.provider.answer([
            server_error(),
            Err(OrreryError::plain(format!("relay unreachable at {HOST}"))),
            retry(MobilePushErrorClass::RateLimited),
        ]);
        let logs: Rc<RefCell<Vec<String>>> = Rc::default();
        let log = logs.clone();
        let outbox = MobileOutbox::new(MobileOutboxOptions {
            allows_run: Rc::new(|_, _| Box::pin(async { Ok(true) })),
            log: Some(Rc::new(move |message| log.borrow_mut().push(message.to_owned()))),
            ..w.options()
        });
        for _ in 0..6 {
            outbox.reconcile().await.unwrap();
            w.clock.advance(10 * 60_000);
        }
        let sent = w.sent();
        assert!(sent.len() > 1);
        for sent in &sent {
            carries_none_of(sent, &CANARY);
            let data = fcm_data(sent);
            let mut fields: Vec<_> = data.as_object().unwrap().keys().collect();
            fields.sort();
            assert_eq!(fields, ["badge", "category", "count", "h", "locKey", "threadId"]);
        }
        // The journal is the daemon's private state, not a log; what is logged names nothing.
        let logged = logs.borrow().join("\n");
        for secret in CANARY.into_iter().chain([fcm_a().as_str()]) {
            assert!(!logged.contains(secret), "{logged}");
        }
    });
}

// ------------------------------------------------------------------ a delayed unregistered answer removes only the registration it was about

/// A token both APNs and FCM accept as text: 128 hex characters.
fn shared() -> String {
    "c".repeat(128)
}

/// Enroll with `first`, answer the send `Unregistered`, and register `second` while it is in flight.
async fn raced(first: &PushAddress, second: Option<&PushAddress>) -> (Rc<World>, Device) {
    let w = World::new();
    let device = w.enroll_at(first.clone()).await;
    w.set(&device, [w.ask()]);
    w.provider.answer([UNREGISTERED]);
    // The alert is with the provider; the clock has not moved, so `registered_at` is the same.
    let outbox = match second {
        Some(second) => w.outbox_at(registering(&w, OutboxBoundary::Sent, &device, second.clone())),
        None => w.outbox(),
    };
    outbox.reconcile().await.unwrap();
    assert_eq!(w.sends(), 1);
    (w, device)
}

#[test]
fn keeps_the_newer_registration() {
    for (name, first, second) in [
        ("APNs, a new token", apns(token_a()), apns(token_b())),
        (
            "APNs, the same token registered again",
            apns(token_a()),
            apns(token_a()),
        ),
        (
            "APNs, the same token for another topic",
            apns(token_a()),
            elsewhere(apns(token_a())),
        ),
        (
            "APNs, the same token in another environment",
            apns(token_a()),
            apns_production(token_a()),
        ),
        ("APNs to FCM, the same token text", apns(shared()), fcm(shared())),
        ("FCM to APNs, the same token text", fcm(shared()), apns(shared())),
        ("FCM, a new token", fcm(fcm_a()), fcm(fcm_b())),
        ("FCM, the same token registered again", fcm(fcm_a()), fcm(fcm_a())),
        (
            "FCM, the same token for another topic",
            fcm(fcm_a()),
            elsewhere(fcm(fcm_a())),
        ),
    ] {
        println!("{name}");
        local(async {
            let (w, device) = raced(&first, Some(&second)).await;
            let stored = w.address(&device).unwrap();
            assert_eq!(address_of(&stored), second);
            assert_eq!(stored.generation(), 2);
        });
    }
}

#[test]
fn removes_the_registration_the_answer_was_about() {
    for (name, address) in [("APNs", apns(token_a())), ("FCM", fcm(fcm_a()))] {
        println!("{name}");
        local(async {
            let (w, device) = raced(&address, None).await;
            assert_eq!(w.address(&device), None);
        });
    }
}

#[test]
fn queues_the_alert_again_for_the_newer_registration_and_sends_it_there_next_pass() {
    for (name, first, second) in [
        ("APNs", apns(token_a()), apns(token_b())),
        (
            "APNs, the same token registered again",
            apns(token_a()),
            apns(token_a()),
        ),
        ("FCM", fcm(fcm_a()), fcm(fcm_b())),
        ("APNs to FCM", apns(token_a()), fcm(fcm_b())),
    ] {
        println!("{name}");
        local(async {
            let (w, device) = raced(&first, Some(&second)).await;
            // Not lost, not marked: the rejection was about the older registration only.
            assert_includes(
                &w.journal().entries,
                json!([{ "subject": "ask-0001", "state": "queued", "attempts": 1 }]),
            );
            let provider = push_provider_of(&second);
            let sandbox = (provider == MobilePushProvider::Apns).then_some(MobilePushEnvironment::Sandbox);
            assert_eq!(
                w.health(&device),
                Some(DevicePushHealth {
                    provider: Some(provider),
                    environment: sandbox,
                    ..DevicePushHealth::new(true)
                })
            );
            w.provider.answer([Ok(PushSendResult::Accepted)]);
            w.pass().await;
            let sent = w.sent();
            assert_eq!(sent.len(), 2);
            assert_eq!(sent[1].request.address, second);
            assert_ne!(hint_of(&sent[1]), hint_of(&sent[0]));
            assert_includes(
                &w.journal().entries,
                json!([{ "subject": "ask-0001", "state": "sent", "attempts": 2 }]),
            );
            let health = w.health(&device).unwrap();
            assert!(health.registered);
            assert_eq!(health.last_accepted_at, Some(w.iso()));
            assert_eq!(health.last_error_class, None);
        });
    }
}

#[test]
fn queues_only_what_is_unexpired_what_expired_in_flight_ends_expired_and_is_never_sent() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        let older = w.ask();
        // The older ask was queued an hour before, under a backoff, so it expires while in flight.
        w.provider
            .answer([server_error(), UNREGISTERED, Ok(PushSendResult::Accepted)]);
        w.set(&device, [older.clone()]);
        w.pass().await;
        w.clock.advance(OUTBOX_ENTRY_TTL_MS - 1_000);
        let newer = w.ask_as("ask-0002");
        w.set(&device, [older, newer.clone()]);
        let (world, id) = (w.clone(), device.enrollment_id.clone());
        let in_flight = at(OutboxBoundary::Sent, async move || {
            // In flight: the older entry's expiry passes, and a newer registration replaces the address.
            world.clock.advance(1_000);
            world.register(&id, &apns(token_b())).await;
        });
        w.outbox_at(in_flight).reconcile().await.unwrap();
        assert_eq!(w.sends(), 2);
        assert_eq!(
            wire(&w.states()),
            json!({ "ask-0001": "expired", "ask-0002": "queued" })
        );
        w.pass().await;
        let sent = w.sent();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2].request.address, apns(token_b()));
        let opened = date::parse(&newer.opened_at).unwrap();
        assert_eq!(sent[2].request.expires_at, to_iso_string(opened + OUTBOX_ENTRY_TTL_MS));
        assert_eq!(wire(&w.states()), json!({ "ask-0001": "expired", "ask-0002": "sent" }));
    });
}

#[test]
fn ends_the_alert_as_unregistered_when_the_enrollment_was_revoked_while_it_was_in_flight() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        w.provider.answer([UNREGISTERED]);
        let (world, id) = (w.clone(), device.enrollment_id.clone());
        let in_flight = at(OutboxBoundary::Sent, async move || {
            world.register(&id, &apns(token_b())).await;
            world.revoke_enrollment(&id).await;
        });
        w.outbox_at(in_flight).reconcile().await.unwrap();
        let journal = w.journal();
        assert_includes(
            &journal.entries,
            json!([{ "subject": "ask-0001", "state": "unregistered" }]),
        );
        let health = &journal.health[&device.enrollment_id];
        assert_eq!(health.last_error_class, Some(MobilePushErrorClass::Unregistered));
        w.pass().await;
        assert_eq!(w.sends(), 1);
    });
}

#[test]
fn withdraws_never_resends_after_a_restart_between_the_removal_and_the_journal_write() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        w.provider.answer([UNREGISTERED]);
        // TypeScript replaces `removeIfCurrent` with one that throws once it has removed the address.
        // Here the journal cannot be written after it: a directory is in its place until the restart.
        let world = w.clone();
        let outbox = w.outbox_at(at(OutboxBoundary::Sent, async move || {
            let journal = world.journal_file();
            std::fs::rename(&journal, world.dir.join("kept.json")).unwrap();
            std::fs::create_dir(&journal).unwrap();
        }));
        outbox.reconcile().await.unwrap_err();
        assert_eq!(w.address(&device), None);
        std::fs::remove_dir(w.journal_file()).unwrap();
        std::fs::rename(w.dir.join("kept.json"), w.journal_file()).unwrap();
        assert_includes(&w.journal().entries, json!([{ "state": "sending" }]));
        w.pass().await;
        // With no address the entry is withdrawn, and with nothing left to dedupe it is dropped.
        assert_eq!(w.sends(), 1);
        assert_eq!(w.journal().entries, []);
    });
}

#[test]
fn keeps_a_token_removed_and_registered_again_while_the_answer_was_in_flight() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        w.provider.answer([UNREGISTERED]);
        let (world, id) = (w.clone(), device.enrollment_id.clone());
        let in_flight = at(OutboxBoundary::Sent, async move || {
            remove_push_address(&world.push_file(), &id).await.unwrap();
            world.register(&id, &apns(token_a())).await;
        });
        w.outbox_at(in_flight).reconcile().await.unwrap();
        // The removal kept the file's high-water mark, so the same token is a newer generation.
        let stored = w.address(&device).unwrap();
        assert_eq!(address_of(&stored), apns(token_a()));
        assert_eq!(stored.generation(), 2);
    });
}

#[test]
fn reads_a_record_written_before_generations_as_generation_0_and_still_removes_it() {
    local(async {
        const ID: &str = "enrollment-legacy";
        let w = World::new();
        let legacy = json!({
            "token": token_a(),
            "environment": "sandbox",
            "topic": TOPIC,
            "registeredAt": to_iso_string(T0),
        });
        let file = json!({ "version": 1, "addresses": { (ID): legacy } });
        w.dir.write("device-push.json", &json::stringify(&file));
        let addresses = w.addresses.read().unwrap();
        let record = &addresses[0];
        let mut expected = legacy;
        expected["provider"] = json!("apns");
        expected["generation"] = json!(0);
        assert_eq!(wire(record), expected);
        // A stale view of it (another generation) removes nothing; the exact one removes it.
        let PushAddressRecord::ApnsRecord(mut stale) = record.clone() else {
            panic!("expected an APNs address, got {record:?}");
        };
        stale.generation = 1;
        assert!(!w.addresses.remove_if_current(ID, &stale.into()).await.unwrap());
        assert!(w.addresses.remove_if_current(ID, record).await.unwrap());
        // The next registration is newer than anything the file held.
        w.register(ID, &apns(token_a())).await;
        assert_eq!(w.addresses.read().unwrap()[ID].generation(), 1);
    });
}

// ------------------------------------------------------------------ an alert that expired before the provider could send it

#[test]
fn ends_the_entries_it_covered_as_expired_and_keeps_the_address_with_no_backoff() {
    for (name, address) in [("APNs", apns(token_a())), ("FCM", fcm(fcm_a()))] {
        println!("{name}");
        local(async {
            let w = World::new();
            let device = w.enroll_at(address).await;
            let first = w.ask();
            w.set(&device, [first.clone()]);
            // A first answer that backs off, so a second item queues before the next send.
            w.provider.answer([server_error(), Ok(PushSendResult::Expired)]);
            let outbox = w.outbox();
            outbox.reconcile().await.unwrap();
            w.clock.advance(1_000);
            w.set(&device, [first, w.ask_as("ask-0002")]);
            outbox.reconcile().await.unwrap();
            assert_eq!(w.sends(), 1);
            w.clock.advance(PUSH_BACKOFF_BASE_MS);
            outbox.reconcile().await.unwrap();
            assert_eq!(w.sends(), 2);
            // The second send carried the earlier entry's expiry and came back expired: that entry ends,
            // the later one is sent again on the next pass, under a new hint, with no backoff.
            outbox.reconcile().await.unwrap();
            let sent = w.sent();
            assert_eq!(sent.len(), 3);
            assert_eq!(sent[1].request.expires_at, to_iso_string(T0 + OUTBOX_ENTRY_TTL_MS));
            assert_eq!(
                sent[2].request.expires_at,
                to_iso_string(T0 + 1_000 + OUTBOX_ENTRY_TTL_MS)
            );
            assert_ne!(sent[2].request.template, sent[1].request.template);
            assert_eq!(wire(&w.states()), json!({ "ask-0001": "expired", "ask-0002": "sent" }));
            assert!(w.address(&device).is_some());
            let health = w.health(&device).unwrap();
            assert!(health.registered);
            assert_eq!(health.last_accepted_at, Some(w.iso()));
        });
    }
}

// ------------------------------------------------------------------ beyond the suite: when a pass runs, and what the file is kept to

/// Every run's changes, announced by hand.
#[derive(Default)]
struct Changes(RefCell<Vec<Rc<dyn Fn(&OrreryEvent)>>>, Rc<Cell<bool>>);

#[async_trait(?Send)]
impl SubscriptionSource for Changes {
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>, run_id: Option<&str>) -> Subscription {
        assert_eq!(run_id, None);
        self.0.borrow_mut().push(listener);
        let ended = self.1.clone();
        Subscription::new(move || ended.set(true))
    }
    async fn events_range(&self, _: &str, _: Option<i64>, _: Option<i64>) -> Result<Vec<OrreryEvent>> {
        Ok(Vec::new())
    }
}

impl Changes {
    fn announce(&self) {
        let event: OrreryEvent = json::from_value(json!({
            "id": "event-1",
            "type": "run.started",
            "runId": "run-0001",
            "seq": 1,
            "at": to_iso_string(T0),
            "payload": {},
        }))
        .unwrap();
        for listener in self.0.borrow().iter() {
            listener(&event);
        }
    }
}

async fn sleep(ms: i64) {
    tokio::time::sleep(std::time::Duration::from_millis(ms as u64)).await;
    settle().await;
}

#[test]
fn reconciles_on_every_tick_and_soon_after_a_change_until_it_is_closed() {
    local_paused(async {
        let w = World::new();
        let device = w.enroll().await;
        let changes = Rc::new(Changes::default());
        let passes = Rc::new(Cell::new(0));
        let counted = passes.clone();
        let outbox = MobileOutbox::new(MobileOutboxOptions {
            changes: Some(changes.clone()),
            boundary: Some(at(OutboxBoundary::Planned, async move || {
                counted.set(counted.get() + 1)
            })),
            ..w.options()
        });
        outbox.start();
        // Starting twice is starting once.
        outbox.start();
        assert_eq!(changes.0.borrow().len(), 1);
        sleep(OUTBOX_TICK_MS - 1).await;
        assert_eq!(passes.get(), 0);
        sleep(1).await;
        assert_eq!(passes.get(), 1);
        sleep(OUTBOX_TICK_MS).await;
        assert_eq!(passes.get(), 2);

        // Many changes at once are one pass, a little later.
        w.set(&device, [w.ask()]);
        for _ in 0..5 {
            changes.announce();
        }
        sleep(SETTLE_MS - 1).await;
        assert_eq!((passes.get(), w.sends()), (2, 0));
        sleep(1).await;
        assert_eq!((passes.get(), w.sends()), (3, 1));
        // And the next change is another.
        changes.announce();
        sleep(SETTLE_MS).await;
        assert_eq!(passes.get(), 4);

        changes.announce();
        outbox.close().await;
        assert!(changes.1.get());
        changes.announce();
        outbox.start();
        sleep(3 * OUTBOX_TICK_MS).await;
        assert_eq!(passes.get(), 4);
    });
}

#[test]
fn a_call_while_a_pass_runs_asks_for_one_more_and_closing_waits_for_the_pass_it_finds() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let (outbox, entered, release) = stalled_at(&w, Reading::Projection);
        let first = outbox.reconcile();
        entered.await;
        // The final read has its answer; this item comes too late for it.
        w.set(&device, [w.ask(), w.ask_as("ask-0002")]);
        let second = outbox.reconcile();
        release.resolve(());
        first.await.unwrap();
        assert!(second.is_settled());
        assert_eq!(w.sends(), 2);

        // Closed during a pass: that one ends, and the one asked for after it never begins.
        let (outbox, entered, release) = stalled_at(&w, Reading::Projection);
        w.set(&device, [w.ask_as("ask-0003")]);
        let last = outbox.reconcile();
        entered.await;
        w.set(&device, [w.ask_as("ask-0003"), w.ask_as("ask-0004")]);
        drop(outbox.reconcile());
        let closing = Promise::spawn({
            let outbox = outbox.clone();
            async move { outbox.close().await }
        });
        settle().await;
        assert!(!closing.is_settled());
        release.resolve(());
        closing.await;
        assert!(last.is_settled());
        assert_eq!(w.sends(), 3);
    });
}

#[test]
fn a_failed_pass_is_logged_and_the_next_tick_tries_again() {
    local_paused(async {
        let w = World::new();
        let device = w.enroll().await;
        w.set(&device, [w.ask()]);
        let logs: Rc<RefCell<Vec<String>>> = Rc::default();
        let log = logs.clone();
        let outbox = MobileOutbox::new(MobileOutboxOptions {
            tick_ms: Some(10),
            log: Some(Rc::new(move |message| log.borrow_mut().push(message.to_owned()))),
            ..w.options()
        });
        let registry = w.dir.read("devices.json");
        w.dir.write("devices.json", "{ not json");
        outbox.start();
        sleep(10).await;
        let logged = logs.take();
        assert_eq!(logged.len(), 1);
        assert!(
            logged[0].starts_with("mobile outbox: a pass failed: the device registry is not valid"),
            "{logged:?}"
        );
        w.dir.write("devices.json", &registry);
        sleep(10).await;
        assert_eq!((w.sends(), logs.borrow().len()), (1, 0));
        outbox.close().await;
    });
}

#[test]
fn the_file_holds_no_more_than_its_cap_and_no_health_of_a_device_that_is_gone() {
    local(async {
        let w = World::new();
        // Twenty-one devices with a hundred due items each, whose sources cannot be read.
        let devices: Vec<Device> = join_all((0..21).map(|_| w.enroll())).await;
        let mut journal = w.journal();
        for (i, device) in devices.iter().enumerate() {
            for j in 0..100 {
                // The first hundred and one of them ended, the later ones before the earlier ones.
                let ended = i * 100 + j <= 100;
                let created = T0 - (i * 100 + j) as i64;
                journal.entries.push(OutboxEntry::new(
                    format!("key-{i}-{j}"),
                    device.enrollment_id.clone(),
                    format!("{i}-{j}"),
                    to_iso_string(T0),
                    OutboxEntryTier::Permission,
                    if ended {
                        OutboxEntryState::Sent
                    } else {
                        OutboxEntryState::Queued
                    },
                    to_iso_string(created),
                    to_iso_string(T0),
                    to_iso_string(T0 + OUTBOX_ENTRY_TTL_MS),
                    0,
                ));
            }
        }
        let held = OutboxHealth {
            backoff_until: Some(to_iso_string(T0 + 1)),
            ..OutboxHealth::new(1)
        };
        for id in [&devices[0].enrollment_id, "enrollment-gone"] {
            journal.health.insert(id.to_owned(), held.clone());
        }
        w.dir.write(MOBILE_OUTBOX_FILE, &json::stringify(&wire(&journal)));
        w.fail_source.set(true);
        w.pass().await;
        let kept = w.journal();
        assert_eq!(kept.entries.len(), OUTBOX_MAX_ENTRIES);
        // Terminal entries go first, the oldest of them before the newer: one is left, the newest.
        let ended: Vec<_> = kept
            .entries
            .iter()
            .filter(|e| !is_open(e))
            .map(|e| e.subject.as_str())
            .collect();
        assert_eq!(ended, ["0-0"]);
        assert_eq!(kept.health.keys().collect::<Vec<_>>(), [&devices[0].enrollment_id]);
    });
}

#[test]
fn health_reads_a_journal_from_before_fcm_and_leaves_out_what_is_empty() {
    local(async {
        let w = World::new();
        let device = w.enroll().await;
        let journal = json!({
            "version": 1,
            "entries": [],
            "health": {
                "enrollment-9999": { "failures": 0, "lastAcceptedAt": "", "lastErrorAt": "", "lastErrorReason": "provider-not-configured" },
                (device.enrollment_id.clone()): { "failures": 0, "lastAcceptedAt": to_iso_string(T0) },
            },
        });
        w.dir.write(MOBILE_OUTBOX_FILE, &json::stringify(&journal));
        let health = read_push_health(&w.push_file(), &w.journal_file()).unwrap();
        assert_eq!(
            wire(&health),
            json!({
                // Addresses first, then whoever only the journal knows.
                (device.enrollment_id): {
                    "registered": true,
                    "provider": "apns",
                    "environment": "sandbox",
                    "lastAcceptedAt": to_iso_string(T0),
                    // Only APNs could have accepted then.
                    "acceptedBy": "apns",
                },
                "enrollment-9999": { "registered": false },
            })
        );
        assert_eq!(health.keys().last().unwrap(), "enrollment-9999");
    });
}
