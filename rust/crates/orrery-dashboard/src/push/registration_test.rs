//! The registration itself: what packages/daemon/test/mobile-push.test.ts checks through a daemon
//! that needs no daemon to check. The address file's own rules are in mobile_outbox_test.rs.

use std::cell::{Cell, RefCell};
use std::fmt::Debug;

use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::{DeviceAudience, DeviceBinding, MobilePermission, unrestricted};
use orrery_base::{FakeClock, iso_from_ms};
use orrery_js::json as js;
use orrery_protocol::wire_error;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use super::*;

const T0: i64 = 1_796_904_000_000;
const ENROLLMENT: &str = "enrollment-0001";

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
/// `params` with `over`'s fields.
fn with(mut params: Json, over: Json) -> Json {
    let fields = params.as_object_mut().unwrap();
    fields.extend(over.as_object().unwrap().clone());
    params
}

/// The device behind a call, which the test may change between two reads of it.
struct Asking {
    viewer: RefCell<Result<MobileViewer>>,
    /// What every read after the first answers, if not the same.
    then: RefCell<Option<Result<MobileViewer>>>,
    reads: Cell<usize>,
}

impl Asking {
    fn answer(&self, viewer: Result<MobileViewer>) {
        *self.viewer.borrow_mut() = viewer;
    }
}

impl MobileReadAuthority for Asking {
    fn current(&self) -> Result<MobileViewer> {
        self.reads.set(self.reads.get() + 1);
        let now = self.viewer.borrow().clone();
        if let Some(then) = self.then.take() {
            self.answer(then);
        }
        now
    }
}

struct Fixture {
    dir: TempWorkspace,
    clock: FakeClock,
    registration: MobilePushRegistration,
    asking: Asking,
    viewer: MobileViewer,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempWorkspace::new();
        let clock = FakeClock::at(T0);
        let credentials = CredentialStore::with(None, Rc::new(clock.clone())).unwrap();
        let issued = credentials
            .issue(IssueOptions {
                principal: "owner".to_owned(),
                scope: Some(unrestricted()),
                device: Some(DeviceBinding {
                    enrollment_id: ENROLLMENT.to_owned(),
                    audience: DeviceAudience::Mobile,
                }),
                mobile_permissions: Some(vec![MobilePermission::Read]),
                ttl_ms: Some(86_400_000),
                ..IssueOptions::default()
            })
            .await
            .unwrap();
        let viewer = MobileViewer {
            principal: credentials.current(&issued.credential.id).unwrap(),
            enrollment_id: ENROLLMENT.to_owned(),
            policy_revision: "policy-0001".to_owned(),
            artifact_bodies: None,
            credential_expires_at: iso_from_ms(T0 + 86_400_000),
            last_seen_at: None,
            policy: None,
            confirm_key: None,
        };
        let book = Rc::new(PushAddressBook::new(dir.join("auth/device-push.json")));
        Fixture {
            registration: MobilePushRegistration::new(book, Rc::new(clock.clone())),
            asking: Asking {
                viewer: RefCell::new(Ok(viewer.clone())),
                then: RefCell::default(),
                reads: Cell::default(),
            },
            viewer,
            clock,
            dir,
        }
    }

    async fn register(&self, params: Json) -> Result<MobilePushRegisterResult> {
        self.registration.register(&params, &self.asking).await
    }
    async fn unregister(&self, params: Json) -> Result<MobilePushUnregisterResult> {
        self.registration.unregister(&params, &self.asking).await
    }
    fn file(&self) -> Json {
        js::parse(&self.dir.read("auth/device-push.json")).unwrap()
    }
    fn written(&self) -> bool {
        self.dir.join("auth/device-push.json").exists()
    }
}

/// The refusal is the read facade's fixed error for `code`, word for word.
#[track_caller]
fn fixed<T: Debug>(answered: Result<T>, code: MobileErrorCode) {
    let error = answered.expect_err("a refusal");
    assert_eq!(wire_error(&error), wire_error(&mobile_error(code)));
}

#[test]
fn stores_and_removes_the_callers_own_address_and_nothing_else() {
    local(async {
        let f = Fixture::new().await;
        assert_eq!(
            js::to_value(&f.register(apns()).await.unwrap()),
            json!({ "registered": true })
        );
        let record = json!({ "provider": "apns", "registeredAt": iso_from_ms(T0), "generation": 1 });
        assert_eq!(
            f.file(),
            json!({ "version": 1, "generation": 1, "addresses": { (ENROLLMENT): with(apns(), record) } })
        );
        assert!(f.unregister(json!({})).await.unwrap().unregistered);
        // No parameters at all is the same call.
        assert!(!f.unregister(Json::Null).await.unwrap().unregistered);
        // The generation high-water mark outlives the address, so a later registration is newer.
        assert_eq!(f.file(), json!({ "version": 1, "generation": 1, "addresses": {} }));
    });
}

#[test]
fn stores_an_fcm_address_the_same_way_and_rotates_it() {
    local(async {
        let f = Fixture::new().await;
        f.register(fcm()).await.unwrap();
        let first = with(fcm(), json!({ "registeredAt": iso_from_ms(T0), "generation": 1 }));
        assert_eq!(f.file()["addresses"], json!({ (ENROLLMENT): first }));
        // Rotation: a new token replaces the old one. Switching to APNs replaces it as well: one
        // address per enrollment, of either kind.
        let rotated = with(
            fcm(),
            json!({ "token": fcm_token().replace("Fx_9-Fx_9-", "ZZZZZZZZZZ") }),
        );
        f.clock.advance(1);
        for params in [rotated.clone(), apns(), rotated.clone()] {
            f.register(params).await.unwrap();
        }
        let last = with(rotated, json!({ "registeredAt": iso_from_ms(T0 + 1), "generation": 4 }));
        assert_eq!(
            f.file(),
            json!({ "version": 1, "generation": 4, "addresses": { (ENROLLMENT): last } })
        );
    });
}

#[test]
fn refuses_bad_parameters_with_the_fixed_error_and_never_echoes_them() {
    local(async {
        let f = Fixture::new().await;
        let unparseable = json!({ "__fence": ["not", "a", "valid", "param"], "runId": 7 });
        for params in [
            unparseable.clone(),
            json!({}),
            Json::Null,
            with(apns(), json!({ "token": "not-hex" })),
            with(apns(), json!({ "environment": "staging" })),
            with(apns(), json!({ "topic": "no dots" })),
            with(apns(), json!({ "enrollmentId": "enrollment-9999" })),
            // An FCM address that is not exactly one (#1848).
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
            fixed(f.register(params).await, MobileErrorCode::ProtocolMessage);
        }
        fixed(f.unregister(unparseable).await, MobileErrorCode::ProtocolMessage);
        assert!(!f.written());
    });
}

#[test]
fn asks_who_is_calling_before_it_reads_the_parameters() {
    local(async {
        let f = Fixture::new().await;
        f.asking.answer(Err(mobile_error(MobileErrorCode::AuthInvalid)));
        fixed(f.register(json!({ "bad": 1 })).await, MobileErrorCode::AuthInvalid);
        fixed(f.unregister(json!({ "bad": 1 })).await, MobileErrorCode::AuthInvalid);
        assert_eq!(f.asking.reads.get(), 2);
        assert!(!f.written());
    });
}

#[test]
fn refuses_a_caller_that_changed_while_it_waited_for_the_file() {
    local(async {
        let f = Fixture::new().await;
        f.register(apns()).await.unwrap();
        let stored = f.file();
        let (mut enrollment, mut credential, mut principal) = (f.viewer.clone(), f.viewer.clone(), f.viewer.clone());
        enrollment.enrollment_id = "enrollment-0002".to_owned();
        credential.principal.credential_id = Some("another".to_owned());
        principal.principal.id = "someone".to_owned();
        let revoked = || Err(mobile_error(MobileErrorCode::AuthInvalid));
        for (then, code) in [
            (Ok(enrollment), MobileErrorCode::AuthForbidden),
            (Ok(credential), MobileErrorCode::AuthForbidden),
            (Ok(principal), MobileErrorCode::AuthForbidden),
            (revoked(), MobileErrorCode::AuthInvalid),
        ] {
            let change = || {
                f.asking.answer(Ok(f.viewer.clone()));
                f.asking.then.replace(Some(then.clone()));
            };
            change();
            fixed(f.register(fcm()).await, code);
            change();
            fixed(f.unregister(json!({})).await, code);
        }
        assert_eq!(f.file(), stored);
    });
}

#[test]
fn answers_a_file_it_cannot_write_without_saying_why() {
    local(async {
        let f = Fixture::new().await;
        // A file where the directory should be.
        f.dir.write("auth", "");
        fixed(f.register(apns()).await, MobileErrorCode::MobileUnavailable);
    });
}

#[test]
fn reads_past_an_entry_that_is_no_address_and_replaces_a_file_that_is_no_file() {
    local(async {
        let f = Fixture::new().await;
        let book = PushAddressBook::new(f.dir.join("auth/device-push.json"));
        assert!(book.read().unwrap().is_empty());
        let held = with(apns(), json!({ "registeredAt": iso_from_ms(T0), "generation": 7 }));
        let file = json!({ "version": 1, "addresses": { "good": held, "bad": { "token": "zz" } } });
        f.dir.write("auth/device-push.json", &js::stringify(&file));
        assert_eq!(book.read().unwrap().keys().collect::<Vec<_>>(), ["good"]);
        // No high-water mark in the file: the highest generation among its records stands in.
        f.register(apns()).await.unwrap();
        assert_eq!(f.file()["generation"], json!(8));
        // What it could not read it left as it was.
        assert_eq!(f.file()["addresses"]["bad"], json!({ "token": "zz" }));

        for bad in ["{ not json", r#"{"version":2,"addresses":{}}"#] {
            f.dir.write("auth/device-push.json", bad);
            assert!(book.read().unwrap().is_empty(), "{bad}");
            f.register(apns()).await.unwrap();
            assert_eq!(f.file()["generation"], json!(1), "{bad}");
        }
    });
}
