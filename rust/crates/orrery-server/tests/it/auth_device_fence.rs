//! The audience fence (#472): a device credential may call the methods in `MOBILE_OPERATIONS` and
//! nothing else. Walked over every entry of the operation inventory, on `/rpc`, on `/socket` and on the
//! tailnet ingress listener, with parameters that would fail validation, so each denial is seen to come
//! before the parameters are read. Then pairing end to end over `/rpc`, and revocation closing a
//! device's open socket.
//!
//! From packages/daemon/test/auth-device-fence.test.ts, whose two cases without a daemon are
//! orrery-auth's, and from the cases of auth-operations.test.ts that need the daemon's method table.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use http::Method as Verb;
use orrery_auth::credentials::{IssueOptions, Issued};
use orrery_auth::devices::DeviceRegistry;
use orrery_auth::operations::{OPERATIONS, WORKFLOWS_VALIDATE_INPUTS_OPERATION, mobile_operation, operation};
use orrery_auth::principal::{DeviceAudience, DeviceBinding, MobilePermission, Permission, PresetName, unrestricted};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, Method, MethodTable};
use orrery_base::{Json, OrreryError, Result, json, system_clock};
use orrery_config::secrets_model::SecretsReadModel;
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::maintenance::{Maintenance, MaintenanceOptions};
use orrery_coordinator::coordinator_model::StubCoordinatorModel;
use orrery_coordinator::relay::{CoordinatorRelays, CoordinatorRelaysOptions};
use orrery_coordinator::relay_credential::RelayCredentialSource;
use orrery_core::features::only_features;
use orrery_engine::session_slots::SessionSlots;
use orrery_js::json::{stringify, to_value};
use orrery_protocol::DaemonCapability;
use orrery_protocol::devices::{
    DEVICE_METHODS, DEVICE_PAIRING_METHODS, DEVICES_LIST_PARAMS_SCHEMA, DEVICES_PAIR_CLAIM_PARAMS_SCHEMA,
    DEVICES_PAIR_STATUS_PARAMS_SCHEMA, PairingDelivery, PairingProof, pairing_delivery_proof_message,
    pairing_proof_message,
};
use orrery_protocol::generated::mobile::MOBILE_METHODS;
use orrery_protocol::generated::mobile_push::MOBILE_PUSH_METHODS;
use orrery_protocol::handshake::HELLO_PARAMS_SCHEMA;
use orrery_reads::ReadModel;
use orrery_reads::agent_model::{AgentModel, AgentModelOptions};
use orrery_run::model::{AgentSession, OpenSessionOptions};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_server::methods::SecretsRead;
use orrery_server::{
    DaemonHandle, DaemonOptions, DevicesSource, MethodSources, TailnetIngressOptions, methods_for, start_daemon,
};
use orrery_store::InMemoryCoordinatorJournal;
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::EncodePublicKey as _;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::security_harness::{Harness, harness};
use crate::support::{Answered, Arrived, Client, fetch, hello, refused_upgrade, request, run};

const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
const ENDPOINT: &str = "https://daemon.example.test";

/// Parameters no method's schema accepts: a denial that mentions them was decided too late.
fn unparseable() -> Json {
    json!({ "__fence": ["not", "a", "valid", "param"], "runId": 7 })
}

/// A listener of the daemon that `/rpc` is called on.
#[derive(Clone, Copy)]
enum Listener {
    Main,
    #[cfg(target_os = "linux")]
    Ingress,
}

/// A daemon over the runs and credentials of the security harness.
struct Fence {
    daemon: DaemonHandle,
    world: Harness,
    /// The token of an owner as `orrery serve` issues it with the flag on: the preset plus device
    /// administration.
    admin: String,
    /// The token of an owner without device administration, whatever the flags: the preset as it stood
    /// before #472. Not the harness's owner: with `mobile-companion` on, the owner preset itself carries
    /// `devices.manage`.
    plain_owner: String,
    /// Every method whose handler ran, of the daemon that answers every method.
    ran: Rc<RefCell<Vec<String>>>,
    _dir: TempDir,
}

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// Every source a daemon can answer from, but `workflow_inputs`.
fn equipped(world: &Harness, config_dir: &str) -> MethodSources {
    let orchestrator = &world.orchestrator;
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let config = ConfigModel::new(ConfigModelOptions {
        config_dir: config_dir.to_owned(),
        generations: None,
        config_file: None,
        permissions_file: None,
        clock: None,
    });
    let control = ControlModel::new(ControlModelOptions {
        orchestrator: orchestrator.clone(),
        reads: reads.clone(),
        generations: None,
        permissions_file: None,
        config: Some(config.clone()),
        clock: None,
    });
    let agents = AgentModel::new(AgentModelOptions {
        orchestrator: orchestrator.clone(),
        session_factory: Rc::new(|| Rc::new(NoAgents)),
        session_slots: SessionSlots::default(),
        logger: None,
        reads: Some(reads.clone()),
        clock: None,
        pools: None,
        remote_cap: None,
    });
    let journal = Rc::new(InMemoryCoordinatorJournal::in_memory(Default::default()));
    let workspace = Rc::new(|| Box::pin(async { Ok(WORKSPACE.to_owned()) }) as orrery_base::LocalBoxFuture<_>);
    let relays = CoordinatorRelaysOptions::new(workspace, Rc::new(Vec::new));
    let mut sources = MethodSources::new("0.0.0-fence", vec![DaemonCapability::RunsRead]);
    sources.secrets = Some(SecretsRead {
        model: Rc::new(SecretsReadModel::new(|| panic!("no test here reads a secret"))),
        current: Rc::new(|_, _| Err(OrreryError::plain("no test here reads a secret"))),
    });
    sources.reads = Some(reads);
    sources.control = Some(Rc::new(control));
    sources.config = Some(config);
    sources.agents = Some(Rc::new(agents));
    sources.coordinator = Some(Rc::new(StubCoordinatorModel::new(journal, None, None)));
    sources.coordinator_relays = Some(CoordinatorRelays::new(relays));
    sources.coordinator_relay_credentials = Some(RelayCredentialSource {
        credentials: world.credentials.clone(),
        workspace_id: WORKSPACE.to_owned(),
        clock: system_clock(),
    });
    sources.source = Some(EngineSource::new(orchestrator.clone()));
    sources
}

/// `sources`' own table, a stand-in for every method of the inventory that it does not answer, and a
/// note in `ran` of each handler that runs. The stand-in for `hello` lists the whole table, as the
/// daemon's own lists its own.
fn every_method(sources: MethodSources, ran: &Rc<RefCell<Vec<String>>>) -> MethodTable {
    let mut table = methods_for(&Rc::new(sources));
    for (name, _) in OPERATIONS {
        let schema = match *name {
            "devices.pairClaim" => &DEVICES_PAIR_CLAIM_PARAMS_SCHEMA,
            "devices.pairStatus" => &DEVICES_PAIR_STATUS_PARAMS_SCHEMA,
            // No params at all.
            _ => &DEVICES_LIST_PARAMS_SCHEMA,
        };
        let stand_in = || Method::json(schema, |_, _| async { Ok(json!({})) });
        table.entry((*name).to_owned()).or_insert_with(stand_in);
    }
    let names: Vec<String> = table.keys().cloned().collect();
    let listed = json!({ "methods": to_value(&names) });
    let hello = Method::json(&HELLO_PARAMS_SCHEMA, move |_, _| {
        let listed = listed.clone();
        async move { Ok(listed) }
    });
    table.insert("hello".to_owned(), hello);
    let noted = |(name, method): (String, Method)| {
        let (ran, called, inner) = (ran.clone(), name.clone(), method.handle);
        let handle = Rc::new(move |params, ctx| {
            ran.borrow_mut().push(called.clone());
            inner(params, ctx)
        });
        let params = method.params;
        (name, Method { params, handle })
    };
    table.into_iter().map(noted).collect()
}

impl Fence {
    /// A daemon that answers every method in the inventory, so a walk over it that reaches no handler
    /// was refused by the fence and by nothing else.
    async fn start() -> Fence {
        Fence::serving(true).await
    }

    /// A daemon with what its sources answer, as `orrery serve` has. The pairing cases call the real
    /// device methods.
    async fn as_served() -> Fence {
        Fence::serving(false).await
    }

    async fn serving(every: bool) -> Fence {
        let world = harness().await;
        let dir = tempfile::Builder::new()
            .prefix("orrery-device-fence-")
            .tempdir()
            .unwrap();
        let config = dir.path().to_str().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let ran = Rc::default();
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(world.audit.clone()),
            revalidate_ms: Some(25),
            ..TokenAuthOptions::new(
                world.credentials.clone(),
                world.ownership.clone(),
                EngineSource::new(world.orchestrator.clone()),
            )
        });
        let daemon = start_daemon(DaemonOptions {
            workspace_id: Some(WORKSPACE.to_owned()),
            tailnet_ingress: cfg!(target_os = "linux").then(|| TailnetIngressOptions {
                socket_path: format!("{config}/ingress.sock"),
                app_capability: None,
            }),
            devices: Some(DevicesSource {
                registry: Rc::new(DeviceRegistry::open(dir.path().join("devices.json")).unwrap()),
                push_file: Some(dir.path().join("device-push.json")),
                outbox_file: None,
                push: None,
            }),
            methods: every.then(|| every_method(equipped(&world, config), &ran)),
            ..DaemonOptions::new(equipped(&world, config), auth)
        });
        let daemon = daemon.await.unwrap();
        Fence {
            daemon,
            admin: device_owner(&world).await.token,
            plain_owner: owner_with(&world, &[]).await.token,
            world,
            ran,
            _dir: dir,
        }
    }

    async fn close(self) {
        self.daemon.close().await.unwrap();
        self.world.close().await;
    }

    async fn device(&self, grants: &[MobilePermission]) -> Issued {
        device(&self.world, "sweep-enrollment", grants).await
    }

    async fn post(&self, on: Listener, token: &str, method: &str, params: Json) -> Answered {
        let bearer = format!("Bearer {token}");
        let body = stringify(&request(1, method, params));
        let headers = [("authorization", bearer.as_str())];
        match on {
            Listener::Main => fetch(&self.daemon, Verb::POST, "/rpc", &headers, &body).await,
            #[cfg(target_os = "linux")]
            Listener::Ingress => {
                let socket = self.daemon.ingress_socket.as_ref().unwrap();
                let stream = tokio::net::UnixStream::connect(socket).await.unwrap();
                let headers = [headers[0], ("host", "localhost"), ("x-forwarded-proto", "https")];
                crate::support::fetch_over(stream, Verb::POST, "/rpc", &headers, &body).await
            }
        }
    }

    async fn call(&self, on: Listener, token: &str, method: &str, params: Json) -> Json {
        self.post(on, token, method, params).await.json()
    }

    async fn rpc(&self, token: &str, method: &str, params: Json) -> Json {
        self.call(Listener::Main, token, method, params).await
    }

    /// The status of an answer, for a token that is no longer accepted.
    async fn status(&self, token: &str, method: &str, params: Json) -> u16 {
        self.post(Listener::Main, token, method, params).await.status.as_u16()
    }

    /// Everything a denied call could have moved: runs, their events, credentials. That none reached the
    /// device registry is in `ran`.
    async fn journals(&self) -> Json {
        let runs = self.rpc(&self.world.tokens.owner, "runs.list", json!({})).await;
        assert_eq!(runs["ok"], json!(true), "{runs}");
        let ids = &self.world.runs;
        let mut events = Vec::new();
        for id in [&ids.alice, &ids.bob, &ids.legacy] {
            events.push(self.world.stores.events.read(id).await.unwrap().len());
        }
        json!({
            "runs": runs["result"]["runs"],
            "events": events,
            "credentials": to_value(&self.world.credentials.list()),
        })
    }

    /// The audit records with this `event`, from the `from`th on.
    fn audited(&self, event: &str, from: usize) -> Vec<Json> {
        let mut records = self.world.audited();
        records.retain(|record| record["event"] == event);
        records.split_off(from)
    }
}

/// An owner issued from the bare preset list and `more`.
async fn owner_with(world: &Harness, more: &[Permission]) -> Issued {
    let options = IssueOptions {
        principal: "owner".to_owned(),
        permissions: Some([&PresetName::Owner.permissions(), more].concat()),
        scope: Some(PresetName::Owner.scope()),
        ..IssueOptions::default()
    };
    world.credentials.issue(options).await.unwrap()
}

async fn device_owner(world: &Harness) -> Issued {
    owner_with(world, &[Permission::DevicesManage]).await
}

async fn device(world: &Harness, enrollment_id: &str, grants: &[MobilePermission]) -> Issued {
    let options = IssueOptions {
        principal: "owner".to_owned(),
        scope: Some(unrestricted()),
        device: Some(DeviceBinding {
            enrollment_id: enrollment_id.to_owned(),
            audience: DeviceAudience::Mobile,
        }),
        mobile_permissions: Some(grants.to_vec()),
        ttl_ms: Some(600_000),
        ..IssueOptions::default()
    };
    world.credentials.issue(options).await.unwrap()
}

#[track_caller]
fn assert_code(reply: &Json, code: &str, what: &str) {
    assert_eq!(reply["ok"], json!(false), "{what}: {reply}");
    assert_eq!(reply["error"]["code"], json!(code), "{what}: {reply}");
}

#[track_caller]
fn assert_forbidden(reply: &Json, what: &str) {
    assert_code(reply, "AUTH_FORBIDDEN", what);
    assert_eq!(reply["error"]["message"], json!("not permitted"), "{what}");
}

fn inventory() -> Vec<&'static str> {
    let mut names: Vec<_> = OPERATIONS.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();
    names
}

// ------------------------------------------------------------ the operation inventory

/// The table of a daemon with every source there is. The names it must have in the end are
/// `auth_operations`'s in orrery-auth.
#[test]
fn covers_every_method_the_daemon_answers_and_reserves_the_preflight_without_registering_it() {
    run(async {
        let _flags = only_features(&["tailnet-hosts", "agent-ui", "coordinator", "coordinator-remote"]);
        let world = harness().await;
        let config = tempfile::tempdir().unwrap();
        let mut sources = equipped(&world, config.path().to_str().unwrap());
        sources.maintenance = Some(Maintenance::new(MaintenanceOptions::default()));
        let table = methods_for(&Rc::new(sources));
        for model in [
            "hello",
            "subscribe",
            "runs.list",
            "runs.start",
            "config.set",
            "agents.list",
            "secrets.list",
            "maintenance",
            "coordinator.send",
            "coordinator.relay.offer",
            "coordinator.relay.credential",
        ] {
            assert!(table.contains_key(model), "{model}");
        }
        for name in table.keys() {
            assert!(operation(name).is_some(), "{name} is not in the inventory");
        }
        assert!(!table.contains_key(WORKFLOWS_VALIDATE_INPUTS_OPERATION));
        world.close().await;
    });
}

// ------------------------------------------------------------ a device credential over every operation

async fn is_refused_every_method_but_the_mobile_ones(on: Listener) {
    let fence = Fence::start().await;
    // `mobile.command`, which no method needs yet.
    let enrolled = fence.device(&[MobilePermission::Command]).await.token;
    let before = fence.journals().await;
    let denials = fence.audited("authz.denied", 0).len();
    fence.ran.take();
    for method in inventory() {
        for params in [unparseable(), json!({})] {
            assert_forbidden(&fence.call(on, &enrolled, method, params).await, method);
        }
    }
    // A method nothing answers is refused the same way: no difference to learn from.
    assert_forbidden(
        &fence.call(on, &enrolled, "no.such.method", json!({})).await,
        "no.such.method",
    );
    assert_eq!(fence.ran.take(), [""; 0]);
    assert_eq!(fence.journals().await, before);

    let denials = fence.audited("authz.denied", denials);
    assert_eq!(denials.len(), inventory().len() * 2 + 1);
    for record in &denials {
        assert_eq!(record["outcome"], json!("denied"));
        assert_eq!(record["code"], json!("AUTH_FORBIDDEN"));
        assert_eq!(record["actor"]["principal"], json!("owner"));
        assert_eq!(record.get("target"), None);
    }
    let named: BTreeSet<&str> = denials
        .iter()
        .filter_map(|record| record["operation"].as_str())
        .collect();
    let mut expected = BTreeSet::from_iter(inventory());
    expected.insert("no.such.method");
    assert_eq!(named, expected);
    fence.close().await;
}

async fn lets_a_pairing_credential_reach_only_the_pairing_methods(on: Listener) {
    let fence = Fence::start().await;
    let pairing = fence.device(&[MobilePermission::Pair]).await.token;
    for method in inventory() {
        let reply = fence.call(on, &pairing, method, unparseable()).await;
        if mobile_operation(method) == Some(MobilePermission::Pair) {
            // Past the fence: the refusal is now about the parameters.
            assert_code(&reply, "PROTOCOL_MESSAGE", method);
        } else {
            assert_forbidden(&reply, method);
        }
    }
    assert_eq!(fence.ran.take(), [""; 0]);
    fence.close().await;
}

#[test]
fn a_device_is_refused_every_method_but_the_mobile_ones_on_rpc_before_parameters_with_nothing_changed() {
    run(is_refused_every_method_but_the_mobile_ones(Listener::Main));
}

#[test]
fn a_pairing_credential_reaches_only_the_pairing_methods_on_rpc() {
    run(lets_a_pairing_credential_reach_only_the_pairing_methods(Listener::Main));
}

#[cfg(target_os = "linux")]
#[test]
fn a_device_is_refused_every_method_but_the_mobile_ones_on_the_ingress_listener() {
    run(is_refused_every_method_but_the_mobile_ones(Listener::Ingress));
}

#[cfg(target_os = "linux")]
#[test]
fn a_pairing_credential_reaches_only_the_pairing_methods_on_the_ingress_listener() {
    run(lets_a_pairing_credential_reach_only_the_pairing_methods(
        Listener::Ingress,
    ));
}

#[test]
fn a_device_is_refused_every_method_on_the_socket_too_including_subscribe_and_is_sent_nothing() {
    run(async {
        let fence = Fence::start().await;
        let enrolled = fence.device(&[MobilePermission::Command]).await.token;
        let before = fence.journals().await;
        fence.ran.take();
        let mut socket = Client::open_as(&fence.daemon, &enrolled).await;
        for method in inventory().into_iter().chain(["no.such.method"]) {
            for params in [unparseable(), json!({})] {
                assert_forbidden(&socket.call(method, params).await, method);
            }
        }
        assert_eq!(fence.ran.take(), [""; 0]);
        // Something every subscriber with `runs.read` would be told about.
        let step = json!({ "stepRunId": "sr-fence", "nodeId": "n", "nodeType": "agent", "attempt": 1 });
        fence
            .world
            .append("step.scheduled", &fence.world.runs.alice, step)
            .await;
        let sent = tokio::time::timeout(Duration::from_millis(100), socket.next()).await;
        assert!(sent.is_err(), "the device was sent something, or its socket was closed");
        assert_eq!(socket.notifications, [json!(null); 0]);
        assert_eq!(fence.journals().await["credentials"], before["credentials"]);
        fence.close().await;
    });
}

#[test]
fn refuses_the_mobile_methods_to_a_credential_that_is_not_a_devices_whatever_it_holds() {
    run(async {
        let fence = Fence::start().await;
        let tokens = &fence.world.tokens;
        for token in [&fence.admin, &fence.plain_owner, &tokens.viewer, &tokens.alice] {
            for method in [DEVICE_PAIRING_METHODS, MOBILE_METHODS, MOBILE_PUSH_METHODS].concat() {
                for params in [json!({}), unparseable()] {
                    assert_forbidden(&fence.rpc(token, method, params).await, method);
                }
            }
        }
        // And device administration to everyone but its holder.
        for token in [&fence.plain_owner, &tokens.viewer, &tokens.alice] {
            for method in ["devices.list", "devices.pairBegin", "devices.revoke"] {
                assert_forbidden(&fence.rpc(token, method, json!({})).await, method);
            }
        }
        assert_eq!(fence.ran.take(), [""; 0]);
        fence.close().await;
    });
}

fn listed(hello: &Json) -> BTreeSet<&str> {
    let methods = hello["result"]["methods"].as_array();
    let methods = methods.unwrap_or_else(|| panic!("{hello}"));
    methods.iter().filter_map(Json::as_str).collect()
}

fn hello_params() -> Json {
    hello(1)["params"].clone()
}

#[test]
fn tells_hello_callers_about_the_device_methods_only_when_they_may_call_them() {
    run(async {
        let fence = Fence::start().await;
        let greeted = fence.rpc(&fence.admin, "hello", hello_params()).await;
        for method in DEVICE_METHODS {
            let callable = mobile_operation(method).is_none();
            assert_eq!(listed(&greeted).contains(method), callable, "{method}");
        }
        for token in [&fence.plain_owner, &fence.world.tokens.viewer] {
            let greeted = fence.rpc(token, "hello", hello_params()).await;
            assert!(listed(&greeted).contains("runs.list"));
            assert!(!listed(&greeted).iter().any(|method| method.starts_with("devices.")));
        }
        fence.close().await;
    });
}

// ------------------------------------------------------------ pairing over /rpc

/// A phone: a P-256 key, its SPKI encoding and pairing proofs signed with it. From
/// packages/daemon/test/device-fixture.ts.
struct Phone {
    key: SigningKey,
    /// SubjectPublicKeyInfo, DER, base64: what `devices.pairClaim` takes.
    device_key: String,
}

impl Phone {
    /// Each `seed` is another phone.
    fn new(seed: u8) -> Phone {
        let key = SigningKey::from_slice(&[seed; 32]).unwrap();
        let der = key.verifying_key().to_public_key_der().unwrap();
        Phone {
            device_key: orrery_js::buffer::to_base64(der.as_bytes()),
            key,
        }
    }

    fn sign(&self, message: &str) -> String {
        let signature: Signature = self.key.sign(message.as_bytes());
        orrery_js::buffer::to_base64(signature.to_der().as_bytes())
    }

    /// A well-formed claim for `payload`.
    fn claim(&self, payload: &Json) -> Json {
        let proof = pairing_proof_message(&PairingProof {
            pairing_id: text(&payload["pairingId"]),
            workspace_id: text(&payload["workspaceId"]),
            endpoint: text(&payload["endpoint"]),
            confirm_key: None,
        });
        json!({
            "pairingId": payload["pairingId"],
            "workspaceId": payload["workspaceId"],
            "deviceKey": self.device_key,
            "deviceName": "Casey's iPhone",
            "platform": "ios",
            "appVersion": "1.0.0",
            "proof": self.sign(&proof),
        })
    }

    /// The delivery proof that answers a `confirmed` status: this key's signature over the confirmed
    /// pairing's challenge.
    fn answer(&self, status: &Json) -> String {
        let status = &status["result"];
        assert_eq!(status["state"], json!("confirmed"), "{status}");
        self.sign(&pairing_delivery_proof_message(&PairingDelivery {
            pairing_id: text(&status["pairingId"]),
            enrollment_id: text(&status["enrollmentId"]),
            workspace_id: WORKSPACE,
            nonce: text(&status["challenge"]["nonce"]),
        }))
    }
}

#[track_caller]
fn text(value: &Json) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}"))
}

#[track_caller]
fn assert_ok(reply: &Json) {
    assert_eq!(reply["ok"], json!(true), "{reply}");
}

/// The daemon refuses the pairing call without saying why.
#[track_caller]
fn assert_pairing_refused(reply: &Json) {
    assert_code(reply, "DEVICE_PAIRING", "pairing");
    assert_eq!(reply["error"]["details"]["reason"], json!("refused"));
}

impl Fence {
    /// `devices.pairBegin`: what the QR code says.
    async fn begin(&self, label: &str) -> Json {
        let params = json!({ "label": label, "endpoint": ENDPOINT });
        let begun = self.rpc(&self.admin, "devices.pairBegin", params).await;
        assert_ok(&begun);
        begun["result"]["payload"].clone()
    }

    /// `devices.list`, as the admin reads it.
    async fn devices(&self) -> Json {
        let listed = self.rpc(&self.admin, "devices.list", json!({})).await;
        assert_ok(&listed);
        listed["result"].clone()
    }

    /// Confirms the pairing with the code its owner sees.
    async fn confirm(&self, payload: &Json) {
        let code = self.devices().await["pairings"][0]["device"]["code"].clone();
        let params = json!({ "pairingId": payload["pairingId"], "code": code });
        assert_ok(&self.rpc(&self.admin, "devices.pairConfirm", params).await);
    }

    /// `devices.pairStatus` with the pairing token.
    async fn pairing(&self, payload: &Json, proof: Option<String>) -> Json {
        let mut params = json!({ "pairingId": payload["pairingId"] });
        if let Some(proof) = proof {
            params["proof"] = json!(proof);
        }
        self.rpc(text(&payload["pairingToken"]), "devices.pairStatus", params)
            .await
    }

    /// A phone paired from the first call to the last: what the QR code said, and the credential.
    async fn pair(&self, phone: &Phone) -> (Json, Json) {
        let payload = self.begin("Casey's iPhone").await;
        assert_eq!(payload["workspaceId"], json!(WORKSPACE));
        let token = text(&payload["pairingToken"]);
        assert_ok(&self.rpc(token, "devices.pairClaim", phone.claim(&payload)).await);
        self.confirm(&payload).await;
        // The pairing token and id alone get a challenge, never a credential.
        let challenged = self.pairing(&payload, None).await;
        assert_eq!(challenged["result"]["state"], json!("confirmed"), "{challenged}");
        assert!(!stringify(&challenged["result"]).contains("orca1."));
        let status = self.pairing(&payload, Some(phone.answer(&challenged))).await;
        let credential = status["result"]["credential"].clone();
        assert!(credential.is_object(), "{status}");
        (payload, credential)
    }
}

#[test]
fn pairs_a_phone_refuses_the_spent_pairing_token_and_audits_without_a_token() {
    run(async {
        let fence = Fence::as_served().await;
        let (payload, credential) = fence.pair(&Phone::new(1)).await;
        let (token, spent) = (text(&credential["token"]), text(&payload["pairingToken"]));
        assert!(token.starts_with("orca1."));
        // The pairing token is spent: the transport refuses it outright.
        let status = json!({ "pairingId": payload["pairingId"] });
        assert_eq!(fence.status(spent, "devices.pairStatus", status.clone()).await, 401);
        assert_code(&fence.pairing(&payload, None).await, "AUTH_INVALID", "the spent token");
        // The new device credential authenticates, and is still fenced from everything that is not a
        // mobile read.
        for (method, params) in [
            ("hello", json!({})),
            ("devices.pairStatus", status),
            ("devices.list", json!({})),
        ] {
            assert_forbidden(&fence.rpc(token, method, params).await, method);
        }
        let audited = fence.world.audited();
        let log = stringify(&to_value(&audited));
        assert!(!log.contains(spent));
        assert!(!log.contains(token));
        let of = |method: &str| -> Vec<&Json> {
            let records = audited.iter();
            records.filter(|record| record["operation"] == method).collect()
        };
        let confirmed = of("devices.pairConfirm");
        assert_eq!(confirmed.len(), 1);
        assert_eq!(confirmed[0]["outcome"], json!("succeeded"));
        assert_eq!(confirmed[0]["target"]["pairingId"], payload["pairingId"]);
        assert!(
            of("devices.pairBegin")
                .iter()
                .any(|record| record["outcome"] == "succeeded")
        );
        fence.close().await;
    });
}

#[test]
fn delivers_no_credential_over_the_wire_to_a_caller_without_the_confirmed_key() {
    run(async {
        let fence = Fence::as_served().await;
        let (phone, thief) = (Phone::new(1), Phone::new(2));
        let payload = fence.begin("phone").await;
        let claimed = fence.rpc(
            text(&payload["pairingToken"]),
            "devices.pairClaim",
            phone.claim(&payload),
        );
        assert_ok(&claimed.await);
        fence.confirm(&payload).await;
        for _ in 0..2 {
            let challenged = fence.pairing(&payload, None).await;
            assert_pairing_refused(&fence.pairing(&payload, Some(thief.answer(&challenged))).await);
        }
        assert_eq!(fence.devices().await["devices"], json!([]));
        for credential in fence.world.credentials.list() {
            let grants = credential.mobile_permissions.unwrap_or_default();
            assert!(!grants.contains(&MobilePermission::Read), "{}", credential.id);
        }
        let log = stringify(&to_value(&fence.world.audited()));
        assert!(!log.contains("credential-delivered"));
        fence.close().await;
    });
}

#[test]
fn refuses_a_reused_claim_over_the_wire_and_voids_the_pairing() {
    run(async {
        let fence = Fence::as_served().await;
        let payload = fence.begin("phone").await;
        let token = text(&payload["pairingToken"]);
        let claim = |seed| fence.rpc(token, "devices.pairClaim", Phone::new(seed).claim(&payload));
        assert_ok(&claim(1).await);
        assert_pairing_refused(&claim(2).await);
        let status = json!({ "pairingId": payload["pairingId"] });
        assert_eq!(fence.status(token, "devices.pairStatus", status).await, 401);
        assert_eq!(fence.devices().await["pairings"], json!([]));
        fence.close().await;
    });
}

#[test]
fn stops_serving_an_owner_whose_credential_was_revoked() {
    run(async {
        let fence = Fence::start().await;
        let issued = device_owner(&fence.world).await;
        assert_ok(&fence.rpc(&issued.token, "devices.list", json!({})).await);
        assert!(fence.world.credentials.revoke(&issued.credential.id).await.unwrap());
        assert_eq!(fence.status(&issued.token, "devices.list", json!({})).await, 401);
        fence.close().await;
    });
}

/// `closed` was closed because its credential was revoked, and its token is refused from then on.
/// `kept` still answers.
async fn assert_only_the_revoked_is_closed(fence: &Fence, token: &str, mut closed: Client, mut kept: Client) {
    let ended = tokio::time::timeout(Duration::from_secs(5), closed.next())
        .await
        .unwrap();
    let Arrived::Closed(Some((code, _))) = ended else {
        panic!("the socket of a revoked device was not closed");
    };
    assert_eq!(code, 4401);
    assert_eq!(fence.audited("connection.closed", 0)[0]["reason"], json!("revoked"));
    assert_eq!(fence.status(token, "hello", json!({})).await, 401);
    let bearer = format!("Bearer {token}");
    let (status, _) = refused_upgrade(&fence.daemon, &[("authorization", &bearer)]).await;
    assert_eq!(status, 401);
    // The other device is untouched.
    assert_forbidden(&kept.call("hello", json!({})).await, "the other device");
}

#[test]
fn closes_a_revoked_devices_open_socket_and_refuses_its_token_afterwards() {
    run(async {
        let fence = Fence::as_served().await;
        let (_, credential) = fence.pair(&Phone::new(1)).await;
        let token = text(&credential["token"]);
        let socket = Client::open_as(&fence.daemon, token).await;
        let (_, other) = fence.pair(&Phone::new(2)).await;
        let kept = Client::open_as(&fence.daemon, text(&other["token"])).await;
        let params = json!({ "enrollmentId": credential["enrollmentId"] });
        let revoked = fence.rpc(&fence.admin, "devices.revoke", params).await;
        assert_ok(&revoked);
        assert_eq!(revoked["result"]["kind"], json!("device"));
        assert_eq!(revoked["result"]["revoked"], json!(true));
        assert_only_the_revoked_is_closed(&fence, token, socket, kept).await;
        let listed = fence.devices().await;
        let devices = listed["devices"].as_array().unwrap().iter();
        let mut states: Vec<&str> = devices.map(|device| text(&device["state"])).collect();
        states.sort_unstable();
        assert_eq!(states, ["active", "revoked"]);
        fence.close().await;
    });
}

/// The transport's half of the case above, for credentials that no pairing issued.
#[test]
fn closes_the_open_socket_of_a_device_whose_credential_was_revoked() {
    run(async {
        let fence = Fence::start().await;
        let lost = device(&fence.world, "enrollment-lost", &[MobilePermission::Read]).await;
        let other = device(&fence.world, "enrollment-kept", &[MobilePermission::Read]).await;
        let socket = Client::open_as(&fence.daemon, &lost.token).await;
        let kept = Client::open_as(&fence.daemon, &other.token).await;
        assert!(fence.world.credentials.revoke(&lost.credential.id).await.unwrap());
        assert_only_the_revoked_is_closed(&fence, &lost.token, socket, kept).await;
        fence.close().await;
    });
}

// ------------------------------------------------------------ a daemon without a devices source

#[test]
fn answers_the_device_methods_as_it_answers_any_method_it_does_not_have() {
    run(async {
        let plain = harness().await;
        let owner = device_owner(&plain).await.token;
        let greeted = plain.rpc(&owner, "hello", hello_params()).await;
        assert!(listed(&greeted).contains("runs.list"));
        assert!(!listed(&greeted).iter().any(|method| method.starts_with("devices.")));
        let absent = plain.rpc(&owner, "devices.list", json!({})).await;
        assert_code(&absent, "PROTOCOL_METHOD", "devices.list");
        // The fence does not depend on the methods being there.
        let stray = device(&plain, "stray-enrollment", &[MobilePermission::Read])
            .await
            .token;
        for method in ["hello", "runs.list", "devices.pairClaim", "devices.list"] {
            assert_forbidden(&plain.rpc(&stray, method, json!({})).await, method);
        }
        // A mobile read it holds the grant for is past the fence, and nothing answers it here.
        let session = plain.rpc(&stray, "mobile.session", json!({})).await;
        assert_code(&session, "PROTOCOL_METHOD", "mobile.session");
        plain.close().await;
    });
}
