//! From packages/daemon/test/mobile-facade.test.ts: the cases that need no running daemon. Those over
//! `/rpc`, `/socket` and the ingress listener belong with the daemon that serves them; until then
//! the rules they hold are checked here on the facade itself, over an event store in memory.

use std::cell::Cell;
use std::collections::BTreeSet;

use orrery_auth::credentials::IssueOptions;
use orrery_auth::devices::DeviceRecord;
use orrery_auth::operations::{MOBILE_OPERATIONS, OPERATIONS, ResourceKind, mobile_operation, operation};
use orrery_auth::principal::{PresetName, PrincipalKind, ResourceScope};
use orrery_base::FakeClock;
use orrery_protocol::mobile_files::MOBILE_FILE_METHODS;
use orrery_reads::operator_read_model::{OperatorSnapshot, listed_rows, open_collection};
use orrery_reads::run_detail::RunStepIndexRow;
use orrery_store::InMemoryEventStore;
use orrery_testkit::{assert_includes, local, settle};
use pretty_assertions::assert_eq;

use super::*;

const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
const INSTANCE: &str = "22222222-2222-4222-8222-222222222222";

fn identity() -> HelloResultIdentity {
    HelloResultIdentity {
        workspace_id: WORKSPACE.to_owned(),
        instance_id: INSTANCE.to_owned(),
    }
}

fn scope(workflows: &[&str], runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows: match workflows {
            ["*"] => Grant::All,
            ids => Grant::Only(ids.iter().map(|id| (*id).to_owned()).collect()),
        },
        runs,
        plans: None,
    }
}

fn everything() -> ResourceScope {
    scope(&["*"], RunScope::All)
}

/// A refusal as it goes on the wire.
fn wire(error: &OrreryError) -> Json {
    to_value(&wire_error(error))
}

/// A listed code, its one message, and `{ retryable }`.
#[track_caller]
fn assert_fixed_error<T: std::fmt::Debug>(result: Result<T>, code: MobileErrorCode) {
    let error = result.expect_err("a refusal");
    let expected = match code {
        MobileErrorCode::AuthRequired | MobileErrorCode::AuthInvalid | MobileErrorCode::AuthForbidden => {
            json!({ "code": code, "message": code.message() })
        }
        _ => json!({ "code": code, "message": code.message(), "details": { "retryable": code.retryable() } }),
    };
    assert_eq!(wire(&error), expected);
    assert!(error.cause().is_none());
}

/// A device whose authority a test moves.
struct Held(RefCell<MobileViewer>);

#[async_trait(?Send)]
impl MobileReadAuthority for Held {
    fn current(&self) -> Result<MobileViewer> {
        Ok(self.0.borrow().clone())
    }
}

fn device_principal(id: &str, enrollment_id: &str, scope: ResourceScope) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some(format!("credential-of-{enrollment_id}")),
        permissions: IndexMap::<_, ()>::new().into_keys().collect(),
        scope,
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: Some(DeviceBinding {
            enrollment_id: enrollment_id.to_owned(),
            audience: DeviceAudience::Mobile,
        }),
        mobile_permissions: Some([MobilePermission::Read].into_iter().collect()),
    }
}

fn viewer(id: &str, enrollment_id: &str, scope: ResourceScope) -> MobileViewer {
    MobileViewer {
        principal: device_principal(id, enrollment_id, scope),
        enrollment_id: enrollment_id.to_owned(),
        policy_revision: "p1".to_owned(),
        artifact_bodies: None,
        credential_expires_at: "2030-01-01T00:00:00.000Z".to_owned(),
        last_seen_at: None,
        policy: None,
        confirm_key: None,
    }
}

fn held(viewer: MobileViewer) -> Rc<Held> {
    Rc::new(Held(RefCell::new(viewer)))
}

fn owner() -> Rc<Held> {
    held(viewer("owner", "enrollment-x", everything()))
}

/// `allowsRun: async () => true`.
struct Anyone;

#[async_trait(?Send)]
impl MobileRunAccess for Anyone {
    async fn allows_run(&self, _: &Principal, _: &str) -> Result<bool> {
        Ok(true)
    }
}

fn source_run(run_id: &str, workflow_id: &str, status: &str, created_at: &str) -> MobileSourceRun {
    MobileSourceRun {
        run_id: run_id.to_owned(),
        workflow_id: workflow_id.to_owned(),
        status: status.to_owned(),
        created_at: created_at.to_owned(),
        parent_run_id: None,
    }
}

fn waiting(source: &str, run_id: &str) -> MobileSourceAttention {
    MobileSourceAttention {
        source: source.to_owned(),
        run_id: run_id.to_owned(),
        step_run_id: None,
        request_id: None,
        lifetime: SourceLifetime::Durable,
        state: SourceState::Pending,
        owner: SourceOwner::Available,
        opened_at: "2026-01-01T00:00:00Z".to_owned(),
        artifact_ids: None,
        phone_gate: None,
    }
}

// ------------------------------------------------------------------ phone gates

/// A source of exactly these rows.
struct Rows(Vec<MobileSourceAttention>);

#[async_trait(?Send)]
impl MobileAttentionProjection for Rows {
    async fn read(&self, _: &Principal) -> Result<MobileAttention> {
        Ok(MobileAttention {
            items: self.0.clone(),
            waiting: 0,
        })
    }
}

fn phone_gate(step_name: &str, stop_option_id: &str) -> MobilePhoneGate {
    MobilePhoneGate {
        shape: "continue-or-stop".to_owned(),
        workflow_id: "release".to_owned(),
        step_name: step_name.to_owned(),
        continue_option_id: "ship".to_owned(),
        stop_option_id: stop_option_id.to_owned(),
    }
}

/// What `mobile.attention` sends of these rows.
async fn attention_of(rows: Vec<MobileSourceAttention>, phone_gates: Option<MobilePhoneGates>) -> Result<Json> {
    let source = MobileProjectionSource {
        attention: vec![Rc::new(Rows(rows))],
        ..leaky("w")
    };
    let mut options = MobileFacadeOptions::new(identity(), source, Rc::new(Anyone));
    options.phone_gates = phone_gates;
    let answer = MobileFacade::new(options).attention(&json!({}), &*owner()).await;
    answer.map(|answer| answer["data"]["items"].clone())
}

#[test]
fn sends_a_phone_gates_marker_only_where_the_device_may_answer_it() {
    local(async {
        let marked = |source: &str, run_id: &str| MobileSourceAttention {
            phone_gate: Some(phone_gate("deploy", "halt")),
            ..waiting(source, run_id)
        };
        let asked = Rc::new(RefCell::new(Vec::new()));
        let phone_gates: MobilePhoneGates = {
            let asked = asked.clone();
            Rc::new(move |viewer, run_id| {
                asked.borrow_mut().push(format!("{} {run_id}", viewer.enrollment_id));
                Box::pin(async move { Ok(run_id != "other") })
            })
        };
        let live = MobileSourceAttention {
            lifetime: SourceLifetime::Live,
            ..marked("gate", "live")
        };
        let rows = vec![
            marked("gate", "mine"),
            marked("gate", "other"),
            waiting("gate", "unmarked"),
            live,
            marked("permission", "ask"),
            marked("coordinator", "unknown"),
        ];
        let with_marker = |items: &Json| {
            let items = items.as_array().unwrap().iter();
            let marked = items.filter(|item| item.get("phoneGate").is_some());
            marked.cloned().collect::<Vec<_>>()
        };
        let items = attention_of(rows.clone(), Some(phone_gates)).await.unwrap();
        assert_eq!(items.as_array().map(Vec::len), Some(rows.len()));
        let gate = json!({
            "shape": "continue-or-stop",
            "workflowId": "release",
            "stepName": "deploy",
            "continueOptionId": "ship",
            "stopOptionId": "halt",
        });
        let [sent] = &with_marker(&items)[..] else {
            panic!("one marker: {items}")
        };
        assert_includes(sent, json!({ "source": "gate", "runId": "mine", "phoneGate": gate }));
        // Asked about each row that has a marker, and about no other.
        let device = owner().current().unwrap().enrollment_id;
        let expected = ["mine", "other", "live", "ask", "unknown"].map(|run_id| format!("{device} {run_id}"));
        assert_eq!(asked.take(), expected);
        // A daemon that serves no answers sends none.
        let items = attention_of(rows, None).await.unwrap();
        assert_eq!(with_marker(&items), Vec::<Json>::new());
    });
}

#[test]
fn leaves_off_a_marker_that_does_not_hold_to_the_contract_and_never_the_row() {
    local(async {
        let anyone: MobilePhoneGates = Rc::new(|_, _| Box::pin(async { Ok(true) }));
        // Eighty code points are a step's name, however many UTF-16 units they take.
        let (longest, longer) = ("\u{1F6F0}".repeat(80), "a".repeat(81));
        for (gate, sent) in [
            (phone_gate(&longest, "halt"), true),
            (phone_gate(&longer, "halt"), false),
            (phone_gate("", "halt"), false),
            (phone_gate("deploy", "ship"), false),
        ] {
            let row = MobileSourceAttention {
                phone_gate: Some(gate),
                ..waiting("gate", "r")
            };
            let items = attention_of(vec![row], Some(anyone.clone())).await.unwrap();
            assert_eq!(items.as_array().map(Vec::len), Some(1));
            assert_eq!(items[0].get("phoneGate").is_some(), sent, "{items}");
        }
        // What cannot be found out is not a no: the whole read fails, in the fixed words.
        let broken: MobilePhoneGates = Rc::new(|_, _| Box::pin(async { Err(OrreryError::plain(CANARY_OUTPUT)) }));
        let row = MobileSourceAttention {
            phone_gate: Some(phone_gate("deploy", "halt")),
            ..waiting("gate", "r")
        };
        assert_fixed_error(
            attention_of(vec![row], Some(broken)).await,
            MobileErrorCode::MobileUnavailable,
        );
    });
}

// ------------------------------------------------------------------ the names of files

/// The same file for every run and for every row that has any, and what happens while it is found.
struct Named {
    files: MobileFiles,
    during: Box<dyn Fn()>,
    asked: RefCell<Vec<String>>,
}

impl Named {
    fn of(items: Vec<Json>, during: impl Fn() + 'static) -> Rc<Self> {
        let files = json!({ "completeness": "complete", "items": items });
        Rc::new(Named {
            files: js_json::from_value(files).expect("files"),
            during: Box::new(during),
            asked: RefCell::default(),
        })
    }

    fn found(&self, asked: String) -> MobileFiles {
        self.asked.borrow_mut().push(asked);
        (self.during)();
        self.files.clone()
    }
}

#[async_trait(?Send)]
impl MobileFileLists for Named {
    async fn run(&self, run_id: &str, limit: usize) -> Result<MobileFiles> {
        Ok(self.found(format!("{run_id} {limit}")))
    }
    async fn attention(&self, item: &MobileSourceAttention) -> Result<Option<MobileFiles>> {
        let has = item.source != "failure";
        Ok(has.then(|| self.found(format!("{} {}", item.source, item.run_id))))
    }
}

fn file_row(id: &str) -> Json {
    json!({
        "ref": { "kind": "media", "runId": "run-1", "mediaId": id },
        "stepRunId": "s1",
        "name": "a.png",
        "mediaType": "image/png",
        "size": 4,
    })
}

#[test]
fn names_a_runs_files_last_and_only_the_latest_when_the_packet_would_be_too_large() {
    local(async {
        let world = World::new();
        world.run("run-1", "alice", "running").await;
        // Ids of the longest the contract allows, in characters of four bytes.
        let rows = (0..100).map(|index| {
            let id = format!("{index:03}{}", "\u{1F6F0}".repeat(500));
            let mut row = file_row(&id);
            row["stepRunId"] = json!(id);
            row
        });
        let rows: Vec<Json> = rows.collect();
        let asked = async |rows: &[Json]| {
            let named = Named::of(rows.to_vec(), || {});
            let mut options = world.options();
            options.files = Some(named.clone());
            let facade = MobileFacade::new(options);
            let sent = facade.one_run(&json!({ "runId": "run-1" }), &*alice()).await;
            assert_eq!(named.asked.take(), ["run-1 100"]);
            let sent = packet(MobilePacketKind::Runs, sent);
            // The page of runs names none.
            let page = packet(MobilePacketKind::Runs, facade.runs(&json!({}), &*alice()).await);
            assert_eq!(page["data"]["items"][0].get("files"), None);
            assert_eq!(named.asked.take(), [""; 0]);
            sent["data"]["items"][0].clone()
        };
        let run = asked(&rows[..1]).await;
        assert_eq!(run["files"], json!({ "completeness": "complete", "items": rows[..1] }));
        assert_eq!(
            run.as_object()
                .and_then(|run| run.keys().next_back())
                .map(String::as_str),
            Some("files")
        );
        // All 100 are too much for a packet. Half of them fit: the latest.
        let files = asked(&rows).await["files"].clone();
        assert_eq!(files["completeness"], json!("truncated"));
        assert!(files["items"].as_array().map(Vec::as_slice) == Some(&rows[50..]));
    });
}

#[test]
fn names_the_files_of_what_waits_after_the_phone_gate_and_none_where_there_are_none() {
    local(async {
        let named = Named::of(vec![file_row("m1")], || {});
        let marked = MobileSourceAttention {
            phone_gate: Some(phone_gate("deploy", "halt")),
            ..waiting("gate", "r")
        };
        let source = MobileProjectionSource {
            attention: vec![Rc::new(Rows(vec![marked, waiting("failure", "r")]))],
            ..leaky("w")
        };
        let mut options = MobileFacadeOptions::new(identity(), source, Rc::new(Anyone));
        options.phone_gates = Some(Rc::new(|_, _| Box::pin(async { Ok(true) })));
        options.files = Some(named.clone());
        let sent = MobileFacade::new(options).attention(&json!({}), &*owner()).await;
        let sent = packet(MobilePacketKind::Attention, sent);
        let items = &sent["data"]["items"];
        assert_eq!(
            items[0]["files"],
            json!({ "completeness": "complete", "items": [file_row("m1")] })
        );
        assert_eq!(items[1].get("files"), None);
        assert_eq!(named.asked.take(), ["gate r"]);
        // The revision is a digest of the data as it was put together: the files of a row come last.
        let mut data = sent["data"].clone();
        let row = data["items"][0].as_object_mut().expect("a row");
        let files = row.shift_remove("files").expect("files");
        row.insert("files".to_owned(), files);
        assert_eq!(sent["revision"], json!(digest(&stringify(&data))));
    });
}

#[test]
fn names_no_file_of_a_run_that_left_the_scope_while_the_names_were_read() {
    local(async {
        let world = World::new();
        world.run("run-1", "alice", "running").await;
        world.input("gate-1", "run-1", "decision", None);
        let hide = {
            let world = world.clone();
            move || world.hide_after.set(Some(0))
        };
        let mut options = world.options();
        options.files = Some(Named::of(vec![file_row("m1")], hide));
        let facade = MobileFacade::new(options);
        let refused = facade.one_run(&json!({ "runId": "run-1" }), &*alice()).await;
        assert_fixed_error(refused, MobileErrorCode::RunNotFound);
        world.hide_after.set(None);
        let sent = packet(
            MobilePacketKind::Attention,
            facade.attention(&json!({}), &*alice()).await,
        );
        assert_eq!(sent["data"]["items"], json!([]));
    });
}

// ------------------------------------------------------------------ mobile.artifact

#[test]
fn withholds_a_body_the_reader_redacted_whatever_is_left_of_it() {
    let read = |media_type: &str, text: &str, redacted: bool| {
        let mut result = json!({
            "artifact": {
                "id": "a",
                "kind": "spec",
                "name": "spec",
                "version": 1,
                "mediaType": media_type,
                "size": 9,
                "createdAt": "",
            },
            "text": text,
            "asOf": "",
        });
        if redacted {
            result["redacted"] = json!({ "size": 14, "contentHash": "h" });
        }
        let result: ArtifactsGetResult = js_json::from_value(result).expect("a read");
        body_of(&result)
    };
    assert_eq!(
        read("text/markdown", "key [REDACTED]", true),
        MobileArtifactBody::Withheld(MobileWithheld::Redacted)
    );
    assert_eq!(
        read("text/markdown", "plain", false),
        MobileArtifactBody::Available {
            text: "plain".to_owned(),
            truncated: false,
        }
    );
    assert_eq!(
        read("text/x-python", "plain", false),
        MobileArtifactBody::Withheld(MobileWithheld::Redacted)
    );
}

// ------------------------------------------------------------------ what never leaves

const CANARY_PATH: &str = "/home/CANARY-PATH-c4d2/project";
const CANARY_HOST: &str = "CANARY-HOST-88e1.internal.invalid";
const CANARY_ERROR: &str = "CANARY-ERROR-6b7c";
const CANARY_VARIABLE: &str = "CANARY-VAR-91bc";
const CANARY_OUTPUT: &str = "CANARY-OUTPUT-22de";

struct Boom;

impl Boom {
    fn now<T>(&self) -> Result<T> {
        let message = format!("ENOENT: {CANARY_PATH} on {CANARY_HOST}: {CANARY_ERROR}");
        Err(OrreryError::plain(message))
    }
}

#[async_trait(?Send)]
impl MobileRunsProjection for Boom {
    async fn list(&self, _: &Principal, _: Option<&str>) -> Result<Vec<MobileSourceRun>> {
        self.now()
    }
    async fn head(&self, _: &str) -> Result<Option<RunHead>> {
        self.now()
    }
    async fn detail(&self, _: &str, _: usize) -> Result<Option<RunDetailIndex>> {
        self.now()
    }
}

#[async_trait(?Send)]
impl MobileAttentionProjection for Boom {
    async fn read(&self, _: &Principal) -> Result<MobileAttention> {
        self.now()
    }
}

#[async_trait(?Send)]
impl MobileArtifactProjection for Boom {
    async fn run(&self, _: &str) -> Result<Option<String>> {
        self.now()
    }
    async fn read(&self, _: &str, _: &str, _: i64) -> Result<Option<ArtifactsGetResult>> {
        self.now()
    }
}

/// A source that reports more than the contract names, in every member a source row has.
struct Leaky {
    workflow_id: String,
}

#[async_trait(?Send)]
impl MobileRunsProjection for Leaky {
    async fn list(&self, _: &Principal, _: Option<&str>) -> Result<Vec<MobileSourceRun>> {
        let mut run = source_run("r", &self.workflow_id, "running", "2026-01-01T00:00:00Z");
        run.parent_run_id = Some(CANARY_VARIABLE.to_owned());
        Ok(vec![run])
    }
    async fn head(&self, _: &str) -> Result<Option<RunHead>> {
        Ok(Some(RunHead {
            observed_seq: 1,
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
        }))
    }
    async fn detail(&self, _: &str, _: usize) -> Result<Option<RunDetailIndex>> {
        Ok(None)
    }
}

#[async_trait(?Send)]
impl MobileAttentionProjection for Leaky {
    async fn read(&self, _: &Principal) -> Result<MobileAttention> {
        let coordinator = MobileSourceAttention {
            lifetime: SourceLifetime::Live,
            state: SourceState::Expired,
            step_run_id: Some(CANARY_OUTPUT.to_owned()),
            request_id: Some(CANARY_OUTPUT.to_owned()),
            artifact_ids: Some(vec![CANARY_OUTPUT.to_owned()]),
            ..waiting("coordinator", "r")
        };
        Ok(MobileAttention {
            items: vec![waiting("gate", "r"), coordinator],
            waiting: 1,
        })
    }
}

fn leaky(workflow_id: &str) -> MobileProjectionSource {
    let source = Rc::new(Leaky {
        workflow_id: workflow_id.to_owned(),
    });
    MobileProjectionSource {
        runs: source.clone(),
        attention: vec![source],
        artifact: None,
    }
}

fn facade_over(source: MobileProjectionSource) -> MobileFacade {
    MobileFacade::new(MobileFacadeOptions::new(identity(), source, Rc::new(Anyone)))
}

#[test]
fn replaces_whatever_a_source_throws_by_the_fixed_unavailable_error() {
    local(async {
        let authority = &*owner();
        let boom = Rc::new(Boom);
        let facade = facade_over(MobileProjectionSource {
            runs: boom.clone(),
            attention: vec![boom.clone()],
            artifact: Some(boom),
        });
        for attempt in [
            facade.runs(&json!({}), authority).await,
            facade.one_run(&json!({ "runId": "r" }), authority).await,
            facade.attention(&json!({}), authority).await,
            facade
                .artifact(&json!({ "runId": "r", "artifactId": "a" }), authority)
                .await,
        ] {
            assert!(!format!("{attempt:?}").contains("CANARY"));
            assert_fixed_error(attempt, MobileErrorCode::MobileUnavailable);
        }
        // A source that reports members the contract does not name: they do not leave either.
        let strict = facade_over(leaky("w"));
        let runs = strict.runs(&Json::Null, authority).await.expect("runs");
        let attention = strict.attention(&json!({}), authority).await.expect("attention");
        assert_eq!(runs["data"]["items"].as_array().map(Vec::len), Some(1));
        // Limits count code points: a long title is cut between characters, never inside one.
        let long = facade_over(leaky(&format!("a{}", "\u{1F6F0}".repeat(505))));
        let long = long.runs(&json!({}), authority).await.expect("runs");
        let title = long["data"]["items"][0]["title"].as_str().expect("a title");
        assert_eq!(title, format!("a{}", "\u{1F6F0}".repeat(499)));
        assert!(!stringify(&json!([runs, attention])).contains("CANARY"));
        assert_eq!(attention["kind"], "attention");
        assert_eq!(attention["data"]["items"][0]["source"], "gate");
        assert_eq!(
            attention["data"]["items"][1],
            json!({
                "source": "coordinator",
                "runId": "r",
                "lifetime": "live",
                "state": "expired",
                "openedAt": "2026-01-01T00:00:00.000Z",
            })
        );
        let session = strict.session(&json!({}), authority).await.expect("a session");
        assert_eq!(session["data"]["capabilities"], json!(["runs", "attention"]));
        // A daemon on another protocol major does not claim the contract's.
        let mut options = MobileFacadeOptions::new(identity(), leaky("w"), Rc::new(Anyone));
        options.protocol = ProtocolVersion {
            major: PROTOCOL_VERSION.major + 1,
            minor: 0,
        };
        let other = MobileFacade::new(options);
        assert_fixed_error(
            other.session(&json!({}), authority).await,
            MobileErrorCode::MobileUnavailable,
        );
        assert_fixed_error(
            strict
                .artifact(&json!({ "runId": "r", "artifactId": "a" }), authority)
                .await,
            MobileErrorCode::ArtifactMissing,
        );
    });
}

// ------------------------------------------------------------------ authority

/// A device as pairing leaves it: a `mobile.read` credential and the enrollment that names it.
struct Enrolled {
    credentials: Rc<CredentialStore>,
    registry: Rc<DeviceRegistry>,
    credential_id: String,
    /// The principal the transport verified.
    principal: Principal,
}

const READ_ONLY: DevicePolicyRecord = DevicePolicyRecord {
    mode: DeviceMode::ReadOnly,
    artifact_bodies: None,
    launch: None,
};

/// An enrollment whose owner granted it the text of allowlisted artifact types.
const GRANTED: DevicePolicyRecord = DevicePolicyRecord {
    artifact_bodies: Some(ArtifactBodies::Allowlisted),
    ..READ_ONLY
};

async fn enroll(scope: ResourceScope, policy: DevicePolicyRecord) -> Enrolled {
    let credentials = Rc::new(CredentialStore::in_memory().expect("a store"));
    let registry = Rc::new(DeviceRegistry::in_memory());
    let enrollment_id = "enrollment-0001".to_owned();
    let options = IssueOptions {
        principal: "owner".to_owned(),
        scope: Some(scope.clone()),
        device: Some(DeviceBinding {
            enrollment_id: enrollment_id.clone(),
            audience: DeviceAudience::Mobile,
        }),
        mobile_permissions: Some(vec![MobilePermission::Read]),
        ttl_ms: Some(600_000),
        ..IssueOptions::default()
    };
    let credential_id = credentials.issue(options).await.expect("a credential").credential.id;
    let at = date::now();
    let device = DeviceRecord {
        enrollment_id,
        principal: "owner".to_owned(),
        credential_id: credential_id.clone(),
        device_key: "synthetic-key".to_owned(),
        confirm_key: None,
        label: "phone".to_owned(),
        platform: "ios".to_owned(),
        app_version: "1.0.0".to_owned(),
        scope,
        policy,
        policy_revision: "policy-0001".to_owned(),
        created_at: date::to_iso_string(at),
        last_seen_at: Some(date::to_iso_string(at)),
        expires_at: date::to_iso_string(at + 600_000),
        revoked_at: None,
        renewal: None,
        commands: None,
    };
    let added = registry.transaction(async |draft| {
        draft.devices.push(device);
        Ok(())
    });
    added.await.expect("enrolled");
    let principal = credentials.current(&credential_id).expect("a current credential");
    Enrolled {
        credentials,
        registry,
        credential_id,
        principal,
    }
}

impl Enrolled {
    fn authority(&self) -> Rc<dyn MobileReadAuthority> {
        let options = MobileDeviceAuthorityOptions::new(self.credentials.clone(), self.registry.clone());
        mobile_device_authority(options).bound(Some(self.principal.clone()))
    }

    async fn change(&self, change: impl FnOnce(&mut DeviceRecord)) {
        let changed = self.registry.transaction(async |draft| {
            change(&mut draft.devices[0]);
            Ok(())
        });
        changed.await.expect("written");
    }

    fn last_seen(&self) -> Option<String> {
        self.registry.read().expect("a registry").devices[0]
            .last_seen_at
            .clone()
    }
}

/// What happens to a device in the middle of a read.
#[derive(Clone, Copy, Debug)]
enum Move {
    Nothing,
    CredentialRevoked,
    EnrollmentRevoked,
    PolicyRevised,
    BodiesWithdrawn,
}

/// A source whose reads are interrupted by a [`Move`].
struct Interrupted {
    device: Rc<Enrolled>,
    during: Move,
}

impl Interrupted {
    async fn interrupt(&self) {
        let device = &self.device;
        match self.during {
            Move::Nothing => {}
            Move::CredentialRevoked => {
                let revoked = device.credentials.revoke(&device.credential_id).await;
                assert!(revoked.expect("revoked"));
            }
            Move::EnrollmentRevoked => {
                device.change(|record| record.revoked_at = Some(date::now_iso())).await;
            }
            Move::PolicyRevised => {
                device
                    .change(|record| record.policy_revision = "policy-0002".to_owned())
                    .await;
            }
            Move::BodiesWithdrawn => {
                device
                    .change(|record| record.policy.artifact_bodies = Some(ArtifactBodies::None))
                    .await;
            }
        }
    }
}

fn head_of(run: &str) -> RunHead {
    assert_eq!(run, "r");
    RunHead {
        observed_seq: 1,
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
    }
}

#[async_trait(?Send)]
impl MobileRunsProjection for Interrupted {
    async fn list(&self, _: &Principal, _: Option<&str>) -> Result<Vec<MobileSourceRun>> {
        self.interrupt().await;
        Ok(vec![source_run("r", "gated", "running", "2026-01-01T00:00:00Z")])
    }
    async fn head(&self, run_id: &str) -> Result<Option<RunHead>> {
        Ok(Some(head_of(run_id)))
    }
    async fn detail(&self, run_id: &str, _: usize) -> Result<Option<RunDetailIndex>> {
        Ok(Some(RunDetailIndex {
            head: head_of(run_id),
            steps: vec![],
            steps_truncated: false,
            artifacts: vec![],
            artifacts_truncated: false,
        }))
    }
}

#[async_trait(?Send)]
impl MobileAttentionProjection for Interrupted {
    async fn read(&self, _: &Principal) -> Result<MobileAttention> {
        self.interrupt().await;
        Ok(MobileAttention::default())
    }
}

#[async_trait(?Send)]
impl MobileArtifactProjection for Interrupted {
    async fn run(&self, _: &str) -> Result<Option<String>> {
        Ok(Some("r".to_owned()))
    }
    async fn read(&self, _: &str, _: &str, _: i64) -> Result<Option<ArtifactsGetResult>> {
        self.interrupt().await;
        Ok(Some(artifact_read("a", "text/plain", "x")))
    }
}

/// An artifact read by the shared reader: a step's output, whole and unredacted.
fn artifact_read(id: &str, media_type: &str, text: &str) -> ArtifactsGetResult {
    let result = json!({
        "artifact": {
            "id": id,
            "kind": "k",
            "name": "n",
            "version": 1,
            "mediaType": media_type,
            "size": 1,
            "createdAt": "",
            "producedByStepRunId": "s",
        },
        "text": text,
        "asOf": "",
    });
    js_json::from_value(result).expect("an artifact read")
}

/// One of the four reads over real authority files, whose source does `during` in its middle.
async fn mid_read(during: Move, read: usize) -> Result<Json> {
    let device = Rc::new(enroll(scope(&["gated"], RunScope::All), GRANTED).await);
    let authority = &*device.authority();
    let source = Rc::new(Interrupted { device, during });
    let facade = facade_over(MobileProjectionSource {
        runs: source.clone(),
        attention: vec![source.clone()],
        artifact: Some(source),
    });
    match read {
        0 => facade.runs(&json!({}), authority).await,
        1 => facade.one_run(&json!({ "runId": "r" }), authority).await,
        2 => facade.attention(&json!({}), authority).await,
        _ => {
            let params = json!({ "runId": "r", "artifactId": "a" });
            facade.artifact(&params, authority).await
        }
    }
}

#[test]
fn rechecks_after_each_await_a_read_in_progress_when_authority_moves_is_refused_whole() {
    local(async {
        let moves = [
            (MobileErrorCode::AuthInvalid, Move::CredentialRevoked),
            (MobileErrorCode::AuthForbidden, Move::EnrollmentRevoked),
            (MobileErrorCode::AuthForbidden, Move::PolicyRevised),
            // The body grant withdrawn mid-read, even without a new revision, refuses the reply.
            (MobileErrorCode::AuthForbidden, Move::BodiesWithdrawn),
        ];
        for (code, during) in moves {
            for read in 0..4 {
                // A fresh device per read: each move is made once, while that one read waits.
                println!("{during:?} during read {read}");
                assert_fixed_error(mid_read(during, read).await, code);
            }
        }
        // Unmoved, the same reads answer.
        for read in 0..4 {
            let packet = mid_read(Move::Nothing, read).await.expect("an answer");
            assert!(packet["data"].is_object());
        }
    });
}

#[test]
fn records_the_device_as_seen_at_most_once_an_interval_and_never_for_a_revoked_enrollment() {
    local(async {
        let device = enroll(everything(), READ_ONLY).await;
        let clock = FakeClock::at(date::now());
        let mut options = MobileDeviceAuthorityOptions::new(device.credentials.clone(), device.registry.clone());
        options.clock = Rc::new(clock.clone());
        let authority = mobile_device_authority(options).bound(Some(device.principal.clone()));
        let current = || authority.current().expect("a live device");
        let enrolled_at = device.last_seen();
        authority.seen(&current()).await;
        assert_eq!(device.last_seen(), enrolled_at);
        clock.advance(MOBILE_SEEN_INTERVAL_MS + 1);
        authority.seen(&current()).await;
        let moved = device.last_seen();
        assert_eq!(moved, Some(clock.iso_now()));
        clock.advance(MOBILE_SEEN_INTERVAL_MS - 1);
        authority.seen(&current()).await;
        assert_eq!(device.last_seen(), moved);
        // A viewer captured before a revocation writes nothing after it.
        let before = current();
        clock.advance(MOBILE_SEEN_INTERVAL_MS * 2);
        device.change(|record| record.revoked_at = Some(clock.iso_now())).await;
        authority.seen(&before).await;
        assert_eq!(device.last_seen(), moved);
        assert_fixed_error(authority.current(), MobileErrorCode::AuthForbidden);
    });
}

/// The refusals of `current`, in the order they are decided. The TypeScript checks them through a
/// daemon.
#[test]
fn is_a_device_only_while_its_credential_and_its_enrollment_agree() {
    local(async {
        let device = enroll(everything(), READ_ONLY).await;
        let live = device.authority().current().expect("a live device");
        assert_eq!(live.enrollment_id, "enrollment-0001");
        assert_eq!(live.artifact_bodies, Some(ArtifactBodies::None));
        assert_eq!(live.policy, Some(READ_ONLY));
        assert_eq!(live.principal, device.principal);
        assert_eq!(Some(&live.credential_expires_at), device.principal.expires_at.as_ref());

        let options = MobileDeviceAuthorityOptions::new(device.credentials.clone(), device.registry.clone());
        let authority = mobile_device_authority(options);
        let refused = |bound: Option<Principal>, code| assert_fixed_error(authority.bound(bound).current(), code);
        refused(None, MobileErrorCode::AuthRequired);
        let mut unnamed = device.principal.clone();
        unnamed.credential_id = Some(String::new());
        refused(Some(unnamed), MobileErrorCode::AuthRequired);
        let mut unknown = device.principal.clone();
        unknown.credential_id = Some("no-such-credential".to_owned());
        refused(Some(unknown), MobileErrorCode::AuthInvalid);
        let mut someone_else = device.principal.clone();
        someone_else.id = "alice".to_owned();
        refused(Some(someone_else), MobileErrorCode::AuthForbidden);
        let mut elsewhere = device.principal.clone();
        elsewhere.device = None;
        refused(Some(elsewhere), MobileErrorCode::AuthForbidden);

        // An enrollment that names another credential, or another person, vouches for nobody.
        let bound = || Some(device.principal.clone());
        device
            .change(|record| record.credential_id = "re-keyed".to_owned())
            .await;
        refused(bound(), MobileErrorCode::AuthForbidden);
        let credential_id = device.credential_id.clone();
        device
            .change(|record| {
                record.credential_id = credential_id;
                record.principal = "alice".to_owned();
            })
            .await;
        refused(bound(), MobileErrorCode::AuthForbidden);
        device.change(|record| record.principal = "owner".to_owned()).await;
        assert!(authority.bound(bound()).current().is_ok());

        // A person's own credential is no device's.
        let person = IssueOptions {
            principal: "owner".to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        let person = device.credentials.issue(person).await.expect("a credential");
        let person = device.credentials.current(&person.credential.id).expect("current");
        refused(Some(person), MobileErrorCode::AuthForbidden);
        device.credentials.revoke(&device.credential_id).await.expect("revoked");
        refused(bound(), MobileErrorCode::AuthInvalid);
    });
}

// ------------------------------------------------------------------ the operator source

/// A daemon's runs, gates and artifacts, as `operator_mobile_source` reads them. Each run belongs to
/// one person, and a device reads the runs of its own person or, unscoped, every run.
struct World {
    clock: FakeClock,
    events: Rc<InMemoryEventStore>,
    runs: RefCell<Vec<(MobileSourceRun, &'static str)>>,
    inputs: RefCell<Vec<OpenInputView>>,
    artifacts: RefCell<Vec<(&'static str, ArtifactsGetResult)>>,
    /// What each `inputs.list` was asked to show, and how it was filtered.
    asked: RefCell<Vec<String>>,
    /// Flips a run out of everyone's reach once this many checks were made.
    hide_after: Cell<Option<usize>>,
}

impl World {
    fn new() -> Rc<Self> {
        let clock = FakeClock::at(date::parse("2026-06-01T00:00:00Z").expect("a date"));
        Rc::new(World {
            events: Rc::new(InMemoryEventStore::new(Rc::new(clock.clone()))),
            clock,
            runs: RefCell::default(),
            inputs: RefCell::default(),
            artifacts: RefCell::default(),
            asked: RefCell::default(),
            hide_after: Cell::default(),
        })
    }

    async fn append(&self, run_id: &str, kind: &str, payload: Json) {
        self.clock.advance(1000);
        let input = json!({ "type": kind, "runId": run_id, "payload": payload });
        let input = js_json::from_value(input).expect("an event");
        self.events.append(input).await.expect("appended");
    }

    async fn run(&self, run_id: &str, owner: &'static str, status: &str) {
        self.append(run_id, "run.started", json!({})).await;
        let run = source_run(run_id, "gated", status, &self.clock.iso_now());
        self.runs.borrow_mut().push((run, owner));
    }

    fn input(&self, id: &str, run_id: &str, kind: &str, live: Option<&str>) {
        let mut input = json!({
            "id": id,
            "kind": kind,
            "question": "CANARY Ship it?",
            "options": [{ "id": "CANARY", "label": "CANARY" }],
            "context": { "tool": "CANARY" },
            "runId": run_id,
            "runName": "CANARY",
            "stepRunId": format!("step-of-{id}"),
            "requestedAt": "2026-05-01T00:00:00Z",
            "waitingMs": 5,
            "artifacts": [to_value(&artifact_read("art-evidence", "text/plain", "").artifact)],
        });
        if let Some(state) = live {
            input["live"] = json!({
                "target": {
                    "instanceId": "i",
                    "sessionId": "s",
                    "turnId": "t",
                    "invocationId": "v",
                    "runId": run_id,
                    "stepRunId": format!("step-of-{id}"),
                    "requestId": id,
                },
                "state": state,
            });
        }
        let input = js_json::from_value(input).expect("an open input");
        self.inputs.borrow_mut().push(input);
    }

    fn artifact(&self, run_id: &'static str, artifact: ArtifactsGetResult) {
        self.artifacts.borrow_mut().push((run_id, artifact));
    }

    fn allows(&self, principal: &Principal, run_id: &str) -> bool {
        if let Some(left) = self.hide_after.get() {
            self.hide_after.set(Some(left.saturating_sub(1)));
            if left == 0 {
                return false;
            }
        }
        // As `RunAccess` answers: an unscoped principal is not told apart for a run that is not there.
        principal.scope.runs == RunScope::All
            || self
                .runs
                .borrow()
                .iter()
                .any(|(run, owner)| run.run_id == run_id && *owner == principal.id)
    }

    /// The rows of the operator's `runs` collection that `principal` may see.
    fn run_rows(&self, params: &OperatorPageParams, principal: &Principal) -> Vec<OperatorRow> {
        assert_eq!(params.collection, OperatorCollection::Runs);
        let runs = self.runs.borrow().clone();
        let visible = runs.into_iter().map(|(run, _)| run).filter(|run| {
            let named = params.run_id.as_ref().is_none_or(|run_id| *run_id == run.run_id);
            named && self.allows(principal, &run.run_id)
        });
        visible.map(|run| operator_row(&run)).collect()
    }

    fn options(self: &Rc<Self>) -> MobileFacadeOptions {
        let world = self.clone();
        let source = operator_mobile_source(OperatorMobileSourceOptions {
            target: OperatorTarget {
                workspace_id: identity().workspace_id,
                instance_id: identity().instance_id,
            },
            runs: open_collection(move |params, principal| {
                let rows = world.run_rows(&params, &principal);
                async move {
                    Ok(OperatorSnapshot::new("runs", listed_rows(rows), async || {
                        Ok("runs".to_owned())
                    }))
                }
            }),
            events: self.events.clone(),
            access: self.clone(),
            inputs: self.clone(),
            artifacts: Some(self.clone()),
        });
        let mut options = MobileFacadeOptions::new(identity(), source, self.clone());
        options.clock = Rc::new(self.clock.clone());
        options.limits = HashMap::from([(MobileBucket::Reads, 10_000), (MobileBucket::Artifacts, 10_000)]);
        options
    }

    fn facade(self: &Rc<Self>) -> MobileFacade {
        MobileFacade::new(self.options())
    }
}

#[async_trait(?Send)]
impl MobileRunAccess for World {
    async fn allows_run(&self, principal: &Principal, run_id: &str) -> Result<bool> {
        Ok(self.allows(principal, run_id))
    }
}

#[async_trait(?Send)]
impl MobileInputs for World {
    async fn inputs(&self, scope: ListScope) -> Result<InputsListResult> {
        let mut shown = Vec::new();
        let inputs = self.inputs.borrow().clone();
        for input in inputs {
            let visible = scope.visible(&input.run_id).await?;
            assert_eq!(scope.artifacts_visible(&input.run_id).await?, visible);
            self.asked.borrow_mut().push(format!("{}:{visible}", input.run_id));
            if visible {
                shown.push(input);
            }
        }
        scope.set_applied();
        let waiting = shown.len() as i64;
        Ok(InputsListResult::new(shown, waiting, self.clock.iso_now()))
    }
}

#[async_trait(?Send)]
impl ArtifactReads for World {
    async fn run(&self, artifact_id: &str) -> Result<Option<String>> {
        let artifacts = self.artifacts.borrow();
        let found = artifacts.iter().find(|(_, read)| read.artifact.id == artifact_id);
        Ok(found.map(|(run_id, _)| (*run_id).to_owned()))
    }
    async fn get(&self, _: &str, artifact_id: &str, max_bytes: i64) -> Result<ArtifactsGetResult> {
        assert_eq!(max_bytes, 1_000_000);
        let artifacts = self.artifacts.borrow();
        let found = artifacts.iter().find(|(_, read)| read.artifact.id == artifact_id);
        // An artifact whose body is gone, though its record is there.
        let found = found.filter(|(_, read)| read.artifact.kind != "gone");
        found
            .map(|(_, read)| read.clone())
            .ok_or_else(|| OrreryError::new(ErrorCode::ArtifactMissing, format!("no artifact at {CANARY_PATH}")))
    }
}

/// A run as the operator's `runs` collection lists it, with more than a phone is told.
fn operator_row(run: &MobileSourceRun) -> OperatorRow {
    let mut row = json!({
        "id": run.run_id,
        "kind": "run",
        "runId": run.run_id,
        "workflowId": run.workflow_id,
        "status": run.status,
        "at": run.created_at,
        "text": "CANARY",
        "requestId": "CANARY",
        "workItemId": "CANARY",
    });
    if let Some(parent) = &run.parent_run_id {
        row["parentRunId"] = json!(parent);
    }
    js_json::from_value(row).expect("an operator row")
}

fn alice() -> Rc<Held> {
    held(viewer("alice", "enrollment-alice", scope(&["*"], RunScope::Owned)))
}

fn ids(packet: &Json, field: &str) -> Vec<String> {
    let items = packet["data"]["items"].as_array().expect("items");
    let text = |item: &Json| item[field].as_str().unwrap_or("-").to_owned();
    items.iter().map(text).collect()
}

/// A packet, held to the contract: its own decoder returns exactly what was sent.
#[track_caller]
fn packet(kind: MobilePacketKind, sent: Result<Json>) -> Json {
    let sent = sent.expect("a packet");
    let again = parse_mobile_packet(&sent, Some(kind)).expect("a packet of the contract");
    assert_eq!(again, sent);
    assert!(!stringify(&sent).contains("CANARY"));
    sent
}

#[test]
fn lists_the_runs_in_scope_newest_first_with_their_detail_omitted() {
    local(async {
        let world = World::new();
        world.run("run-1", "alice", "waiting").await;
        world.run("run-2", "bob", "failed").await;
        world.run("run-3", "alice", "running").await;
        // Rows the contract cannot hold are left out, and the page goes on past them.
        world.run("run-odd", "alice", "exploded").await;
        let ghost = source_run("run-ghost", "gated", "running", "2026-07-01T00:00:00Z");
        world.runs.borrow_mut().push((ghost, "alice"));
        let facade = world.facade();
        let all = packet(MobilePacketKind::Runs, facade.runs(&json!({}), &*owner()).await);
        assert_eq!(ids(&all, "runId"), ["run-3", "run-2", "run-1"]);
        assert_eq!(
            all["data"]["items"][0],
            json!({
                "runId": "run-3",
                "workflowId": "gated",
                "status": "running",
                "title": "gated",
                "updatedAt": "2026-06-01T00:00:03.000Z",
                "observedSeq": 0,
                "steps": [],
                "artifacts": [],
                "detailCompleteness": { "steps": "omitted", "artifacts": "omitted" },
            })
        );
        assert_includes(
            &all["data"],
            json!({ "nextCursor": null, "truncated": false, "restartRequired": false }),
        );
        assert_includes(
            &all,
            json!({
                "schema": { "major": 1, "minor": MOBILE_SCHEMA_MINOR },
                "kind": "runs",
                "context": {
                    "workspaceId": WORKSPACE,
                    "instanceId": INSTANCE,
                    "principalId": "owner",
                    "enrollmentId": "enrollment-x",
                    "policyRevision": "p1",
                },
                "asOf": "2026-06-01T00:00:04.000Z",
            }),
        );
        let owned = packet(MobilePacketKind::Runs, facade.runs(&json!({}), &*alice()).await);
        assert_eq!(ids(&owned, "runId"), ["run-3", "run-1"]);
        let failed = facade.runs(&json!({ "status": "failed" }), &*owner()).await;
        assert_eq!(ids(&packet(MobilePacketKind::Runs, failed), "runId"), ["run-2"]);
    });
}

#[test]
fn pages_runs_with_a_cursor_bound_to_the_device_and_the_filter() {
    local(async {
        let world = World::new();
        for run in ["run-1", "run-2", "run-3"] {
            world.run(run, "alice", "waiting").await;
        }
        // Two runs created at one time: the ids give them one order.
        let at = world.clock.iso_now();
        world.append("run-3b", "run.started", json!({})).await;
        world
            .runs
            .borrow_mut()
            .push((source_run("run-3b", "gated", "waiting", &at), "alice"));
        let facade = world.facade();
        let device = owner();
        let read = async |params: Json| packet(MobilePacketKind::Runs, facade.runs(&params, &*device).await);
        let mut seen = Vec::new();
        let mut params = json!({ "limit": 1 });
        loop {
            let page = read(params.clone()).await;
            seen.extend(ids(&page, "runId"));
            let next = page["data"]["nextCursor"].clone();
            assert_eq!(page["data"]["truncated"], json!(!next.is_null()));
            if next.is_null() {
                break;
            }
            params["cursor"] = next;
        }
        assert_eq!(seen, ["run-3b", "run-3", "run-2", "run-1"]);

        let cursor = read(json!({ "limit": 1 })).await["data"]["nextCursor"].clone();
        let restart = json!({ "items": [], "nextCursor": null, "truncated": false, "restartRequired": true });
        // A cursor under another filter, a forged one and one that is no cursor continue nothing.
        let text = cursor.as_str().expect("a cursor").to_owned();
        let (body, signature) = text.split_once('.').expect("a signed cursor");
        let forged = buffer::to_base64url(br#"["2027-01-01T00:00:00.000Z","z"]"#);
        for params in [
            json!({ "cursor": cursor, "status": "waiting" }),
            json!({ "cursor": "bm90LWEtY3Vyc29y.c2ln" }),
            json!({ "cursor": format!("{forged}.{signature}") }),
            json!({ "cursor": format!("{body}.{signature}.") }),
            json!({ "cursor": body }),
        ] {
            assert_eq!(read(params.clone()).await["data"], restart, "{params}");
        }
        // Another device's, the same device under another policy or scope, and another boot.
        let other = held(viewer("owner", "enrollment-y", everything()));
        let mut revised = viewer("owner", "enrollment-x", everything());
        revised.policy_revision = "p2".to_owned();
        let narrowed = viewer("owner", "enrollment-x", scope(&["gated"], RunScope::All));
        for device in [other, held(revised), held(narrowed)] {
            let page = facade.runs(&json!({ "cursor": cursor }), &*device).await;
            assert_eq!(packet(MobilePacketKind::Runs, page)["data"], restart);
        }
        let rebooted = world.facade().runs(&json!({ "cursor": cursor }), &*device).await;
        assert_eq!(packet(MobilePacketKind::Runs, rebooted)["data"], restart);
        // The attention list's own cursor is not one of the runs'.
        assert_fixed_error(
            facade.attention(&json!({ "cursor": cursor }), &*device).await,
            MobileErrorCode::ProtocolMessage,
        );
    });
}

#[test]
fn answers_one_run_with_its_steps_and_artifact_references() {
    local(async {
        let world = World::new();
        world.run("run-1", "alice", "stale").await;
        world.run("run-2", "bob", "running").await;
        let step =
            |step: &str, node: &str| json!({ "stepRunId": step, "nodeId": node, "nodeType": "agent", "attempt": 1 });
        world.append("run-1", "step.scheduled", step("sr-build", "build")).await;
        world
            .append(
                "run-1",
                "step.started",
                json!({ "stepRunId": "sr-build", "inputArtifactIds": [] }),
            )
            .await;
        world.append("run-1", "step.scheduled", step("sr-next", "next")).await;
        let artifact = json!({
            "id": "art-report",
            "kind": "spec",
            "name": "CANARY",
            "path": "/tmp/CANARY.md",
            "mediaType": "",
            "contentHash": "CANARY-HASH",
            "size": 9,
            "version": 1,
            "producedBy": { "runId": "run-1", "stepRunId": "sr-build", "agentId": "claude" },
            "parents": [],
            "data": {},
            "createdAt": "1970-01-01T00:00:00.000Z",
        });
        let recorded = json!({ "stepRunId": "sr-build", "artifact": artifact });
        world.append("run-1", "artifact.recorded", recorded).await;
        let facade = world.facade();
        let one = async |device: Rc<Held>, run: &str| facade.one_run(&json!({ "runId": run }), &*device).await;
        let packet = packet(MobilePacketKind::Runs, one(alice(), "run-1").await);
        let items = &packet["data"]["items"];
        assert_eq!(ids(&packet, "runId"), ["run-1"]);
        // A run nothing drives has no step that is running, whatever its log last said.
        assert_eq!(
            items[0]["steps"],
            json!([
                { "stepRunId": "sr-build", "nodeId": "build", "status": "stale", "updatedAt": "2026-06-01T00:00:04.000Z" },
                { "stepRunId": "sr-next", "nodeId": "next", "status": "blocked", "updatedAt": "2026-06-01T00:00:05.000Z" },
            ])
        );
        assert_eq!(
            items[0]["artifacts"],
            json!([{
                "artifactId": "art-report",
                "stepRunId": "sr-build",
                "mediaType": "application/octet-stream",
                "revision": artifact_revision("art-report", 1, Some("CANARY-HASH")),
            }])
        );
        assert_includes(
            &items[0],
            json!({ "observedSeq": 4, "detailCompleteness": { "steps": "complete", "artifacts": "complete" } }),
        );
        // A run outside the scope is answered exactly as a run that does not exist.
        assert_fixed_error(one(alice(), "run-2").await, MobileErrorCode::RunNotFound);
        assert_fixed_error(one(alice(), "run-none").await, MobileErrorCode::RunNotFound);
        assert_fixed_error(one(owner(), "run-none").await, MobileErrorCode::RunNotFound);
        // Ownership that moves while the run is read: the check after the reads refuses it.
        world.hide_after.set(Some(2));
        assert_fixed_error(one(alice(), "run-1").await, MobileErrorCode::RunNotFound);
    });
}

#[test]
fn cuts_a_runs_detail_until_its_packet_fits() {
    local(async {
        let world = World::new();
        world.run("run-1", "alice", "running").await;
        // Ids of the longest the contract allows, in characters of four bytes.
        for index in 0..100 {
            let id = format!("{index:03}{}", "\u{1F6F0}".repeat(500));
            let scheduled = json!({ "stepRunId": id, "nodeId": id, "nodeType": "agent", "attempt": 1 });
            world.append("run-1", "step.scheduled", scheduled).await;
        }
        let facade = world.facade();
        let sent = facade.one_run(&json!({ "runId": "run-1" }), &*alice()).await;
        let sent = packet(MobilePacketKind::Runs, sent);
        let run = &sent["data"]["items"][0];
        let steps = run["steps"].as_array().expect("steps");
        // All 100 are too much for a packet. Half of them fit: the latest.
        let first = steps[0]["stepRunId"].as_str().expect("a step");
        assert_eq!((steps.len(), &first[..3]), (50, "050"));
        assert_eq!(
            run["detailCompleteness"],
            json!({ "steps": "truncated", "artifacts": "complete" })
        );
        assert!(stringify(&sent).len() <= PACKET_BYTES - ENVELOPE_BYTES);
        assert!(!fits(&json!([steps, steps])));
    });
}

#[test]
fn lists_what_waits_in_scope_with_the_one_count_and_says_nothing_a_gate_asked() {
    local(async {
        let world = World::new();
        world.run("run-1", "alice", "waiting").await;
        world.run("run-2", "bob", "waiting").await;
        world.run("run-3", "alice", "failed").await;
        world.run("run-4", "alice", "failed").await;
        world.run("run-child", "alice", "failed").await;
        if let Some((child, _)) = world.runs.borrow_mut().last_mut() {
            child.parent_run_id = Some("run-4".to_owned());
        }
        world.input("gate-1", "run-1", "decision", None);
        world.input("gate-2", "run-2", "decision", None);
        world.input("ask-1", "run-1", "permission", Some("accepting"));
        world.input("ask-2", "run-1", "permission", Some("expired"));
        world.input("ask-3", "run-1", "question", Some("owner-unavailable"));
        world.input("ask-4", "run-1", "decision", Some("pending"));
        let facade = world.facade();
        let sent = packet(
            MobilePacketKind::Attention,
            facade.attention(&json!({}), &*alice()).await,
        );
        assert_eq!(sent["data"]["waiting"], 5);
        let omitted = json!({ "completeness": "omitted", "artifactIds": [] });
        let ask = |id: &str, state: &str, owner: &str| {
            json!({
                "source": "permission",
                "runId": "run-1",
                "stepRunId": format!("step-of-{id}"),
                "requestId": id,
                "lifetime": "live",
                "state": state,
                "summary": "An agent is asking for permission. Review it on desktop.",
                "openedAt": "2026-05-01T00:00:00.000Z",
                "owner": owner,
                "evidence": omitted,
            })
        };
        let gate = |id: &str, lifetime: &str, evidence: Json| {
            json!({
                "source": "gate",
                "runId": "run-1",
                "stepRunId": format!("step-of-{id}"),
                "requestId": id,
                "lifetime": lifetime,
                "state": "pending",
                "summary": "A decision is waiting. Review it on desktop.",
                "openedAt": "2026-05-01T00:00:00.000Z",
                "owner": "available",
                "evidence": evidence,
            })
        };
        let failure = |run: &str, at: &str| {
            json!({
                "source": "failure",
                "runId": run,
                "lifetime": "durable",
                "state": "pending",
                "summary": "The run failed. Inspect it on desktop.",
                "openedAt": at,
                "owner": "unknown",
                "evidence": omitted,
            })
        };
        assert_eq!(
            sent["data"]["items"],
            json!([
                gate("gate-1", "durable", json!({ "completeness": "complete", "artifactIds": ["art-evidence"] })),
                ask("ask-1", "pending", "available"),
                ask("ask-2", "expired", "unavailable"),
                // A generic row says where it is and whether it still waits, and nothing else.
                {
                    "source": "question",
                    "runId": "run-1",
                    "lifetime": "live",
                    "state": "pending",
                    "openedAt": "2026-05-01T00:00:00.000Z",
                },
                gate("ask-4", "live", omitted.clone()),
                // The newest failed root run first. A child's failure is its parent's to report.
                failure("run-4", "2026-06-01T00:00:04.000Z"),
                failure("run-3", "2026-06-01T00:00:03.000Z"),
            ])
        );
        // The inputs were filtered by the device's scope before they were counted.
        assert!(world.asked.borrow().contains(&"run-2:false".to_owned()));
        let all = packet(
            MobilePacketKind::Attention,
            facade.attention(&json!({}), &*owner()).await,
        );
        assert_eq!(all["data"]["waiting"], 6);
    });
}

#[test]
fn pages_what_waits_and_refuses_a_cursor_it_did_not_issue_to_this_device() {
    local(async {
        let world = World::new();
        world.run("run-1", "alice", "waiting").await;
        for gate in ["gate-1", "gate-2", "gate-3"] {
            world.input(gate, "run-1", "decision", None);
        }
        let facade = world.facade();
        let device = alice();
        let read = async |params: Json| packet(MobilePacketKind::Attention, facade.attention(&params, &*device).await);
        let first = read(json!({ "limit": 2 })).await;
        assert_eq!(ids(&first, "requestId"), ["gate-1", "gate-2"]);
        assert_includes(&first["data"], json!({ "truncated": true, "waiting": 3 }));
        let cursor = &first["data"]["nextCursor"];
        let second = read(json!({ "limit": 2, "cursor": cursor })).await;
        assert_eq!(ids(&second, "requestId"), ["gate-3"]);
        assert_includes(
            &second["data"],
            json!({ "truncated": false, "nextCursor": null, "waiting": 3 }),
        );
        for device in [
            owner(),
            held(viewer("alice", "enrollment-2", scope(&["*"], RunScope::Owned))),
        ] {
            assert_fixed_error(
                facade.attention(&json!({ "cursor": cursor }), &*device).await,
                MobileErrorCode::ProtocolMessage,
            );
        }
    });
}

#[test]
fn serves_allowlisted_text_to_a_granted_device_and_a_state_without_text_for_everything_else() {
    local(async {
        let world = World::new();
        world.run("run-1", "alice", "waiting").await;
        world.run("run-2", "bob", "waiting").await;
        world.artifact("run-1", artifact_read("art-md", "text/markdown", "# Review\n"));
        world.artifact("run-1", artifact_read("art-json", "application/json", "{}"));
        world.artifact("run-1", artifact_read("art-big", "text/plain", &"é".repeat(16_384)));
        let mut huge = artifact_read("art-huge", "text/plain", "");
        huge.text = None;
        huge.omitted = js_json::from_value(json!({ "reason": "tooLarge", "detail": "CANARY" })).ok();
        world.artifact("run-1", huge);
        let mut unmade = artifact_read("art-unmade", "text/plain", "x");
        unmade.artifact.produced_by_step_run_id = None;
        world.artifact("run-1", unmade);
        let mut gone = artifact_read("art-gone", "text/plain", "x");
        gone.artifact.kind = "gone".to_owned();
        world.artifact("run-1", gone);
        world.artifact("run-2", artifact_read("art-bob", "text/plain", "CANARY"));
        let facade = world.facade();
        let read = async |device: &Rc<Held>, run: &str, artifact: &str| {
            let params = json!({ "runId": run, "artifactId": artifact });
            facade.artifact(&params, &**device).await
        };
        let granted = alice();
        granted.0.borrow_mut().artifact_bodies = Some(ArtifactBodies::Allowlisted);
        let sent = async |artifact: &str| {
            let sent = read(&granted, "run-1", artifact).await;
            packet(MobilePacketKind::Artifact, sent)["data"].clone()
        };
        let mut markdown = json!({
            "runId": "run-1",
            "stepRunId": "s",
            "artifactId": "art-md",
            "revision": artifact_revision("art-md", 1, None),
            "mediaType": "text/markdown",
            "state": "available",
            "text": "# Review\n",
            "truncated": false,
        });
        assert_eq!(sent("art-md").await, markdown);
        assert_includes(
            &sent("art-json").await,
            json!({ "state": "redacted", "truncated": false }),
        );
        assert_includes(
            &sent("art-huge").await,
            json!({ "state": "tooLarge", "truncated": false }),
        );
        assert!(sent("art-json").await.get("text").is_none());
        assert_includes(
            &sent("art-big").await,
            json!({ "state": "available", "truncated": true, "text": "é".repeat(8192) }),
        );

        // Without the owner's grant, and with an explicit `none`: the metadata and no body.
        markdown["state"] = json!("redacted");
        markdown.as_object_mut().expect("an object").shift_remove("text");
        let declined = alice();
        declined.0.borrow_mut().artifact_bodies = Some(ArtifactBodies::None);
        for device in [alice(), declined] {
            let sent = read(&device, "run-1", "art-md").await;
            assert_eq!(packet(MobilePacketKind::Artifact, sent)["data"], markdown);
        }

        for (device, run, artifact) in [
            (&granted, "run-1", "art-none"),
            // Another run's artifact asked for under a run the device may see.
            (&granted, "run-1", "art-bob"),
            (&owner(), "run-1", "art-bob"),
            // The right run, outside the device's scope.
            (&granted, "run-2", "art-bob"),
            // A run that does not exist, naming a real artifact.
            (&owner(), "run-none", "art-bob"),
            // An artifact no step produced, and one whose body is gone.
            (&granted, "run-1", "art-unmade"),
            (&granted, "run-1", "art-gone"),
        ] {
            println!("{run} {artifact}");
            assert_fixed_error(read(device, run, artifact).await, MobileErrorCode::ArtifactMissing);
        }
        // A run that leaves the scope while the body is read.
        world.hide_after.set(Some(1));
        assert_fixed_error(
            read(&granted, "run-1", "art-md").await,
            MobileErrorCode::ArtifactMissing,
        );
    });
}

#[test]
fn says_who_the_session_is_for_what_it_may_see_and_what_this_daemon_serves() {
    local(async {
        let world = World::new();
        let mut options = world.options();
        options.watch = true;
        options.commands = true;
        let facade = MobileFacade::new(options);
        let session = async |viewer: MobileViewer| {
            let sent = facade.session(&Json::Null, &*held(viewer)).await;
            packet(MobilePacketKind::Session, sent)["data"].clone()
        };
        let narrow = viewer("alice", "enrollment-1", scope(&["gated"], RunScope::Owned));
        assert_eq!(
            session(narrow.clone()).await,
            json!({
                "protocol": { "major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor },
                "mode": "read-only",
                "policy": { "mode": "read-only" },
                "visibility": { "runs": "owned", "workflows": ["gated"] },
                // No artifact body grant: artifact metadata comes with `mobile.run`, body reads are
                // not offered.
                "capabilities": ["runs", "attention", "watch"],
                "credentialExpiresAt": "2030-01-01T00:00:00.000Z",
                "limits": { "pageSize": 50, "maxPageSize": 100, "textBytes": 16384, "packetBytes": 262_144 },
            })
        );
        let mut granted = viewer("owner", "enrollment-1", everything());
        granted.artifact_bodies = Some(ArtifactBodies::Allowlisted);
        granted.policy = Some(DevicePolicyRecord {
            mode: DeviceMode::Commands,
            ..GRANTED
        });
        let granted = session(granted).await;
        assert_includes(
            &granted,
            json!({
                "mode": "read-only",
                "policy": { "mode": "commands" },
                "visibility": { "runs": "all", "workflows": "*" },
                "capabilities": ["runs", "attention", "artifact", "watch", "commands"],
            }),
        );
        // A long workflow list is cut to what the contract holds.
        let many: Vec<String> = (0..150).map(|index| format!("workflow-{index}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let wide = session(viewer("owner", "enrollment-1", scope(&many, RunScope::All))).await;
        let workflows = wide["visibility"]["workflows"].as_array().map(Vec::len);
        assert_eq!(workflows, Some(100));
        // A daemon that names files says so after all else, and that it sends them where the owner
        // granted bodies.
        let mut options = world.options();
        options.commands = true;
        options.files = Some(Named::of(Vec::new(), || {}));
        let facade = MobileFacade::new(options);
        let mut commands = viewer("owner", "enrollment-1", everything());
        commands.policy = Some(DevicePolicyRecord {
            mode: DeviceMode::Commands,
            ..GRANTED
        });
        let mut granted = commands.clone();
        granted.artifact_bodies = Some(ArtifactBodies::Allowlisted);
        for (viewer, listed) in [
            (commands, json!(["runs", "attention", "commands", "files"])),
            (
                granted,
                json!(["runs", "attention", "artifact", "commands", "files", "fileBodies"]),
            ),
        ] {
            let sent = packet(
                MobilePacketKind::Session,
                facade.session(&Json::Null, &*held(viewer)).await,
            );
            assert_eq!(sent["data"]["capabilities"], listed);
        }
        // Only capabilities the contract names, each enabling methods of the mobile reads. `watch`
        // enables a notification, not a method: `mobile.watch` starts it.
        for capability in MobileCapability::ALL {
            for method in capability.methods() {
                assert!(MOBILE_READ_METHODS.contains(method) || *method == MOBILE_INVALIDATED);
            }
        }
    });
}

#[test]
fn answers_bad_parameters_with_one_fixed_error_after_it_knows_who_is_asking() {
    local(async {
        let world = World::new();
        let device = enroll(everything(), READ_ONLY).await;
        let live = device.authority();
        device.change(|record| record.revoked_at = Some(date::now_iso())).await;
        let gone = device.authority();
        assert!(live.current().is_err());
        let mut options = world.options();
        options.watch = true;
        let facade = MobileFacade::new(options);
        let owner: Rc<dyn MobileReadAuthority> = owner();
        let unparseable = json!({ "__fence": ["not", "a", "valid", "param"], "runId": 7 });
        for (authority, code) in [
            (&owner, MobileErrorCode::ProtocolMessage),
            (&gone, MobileErrorCode::AuthForbidden),
        ] {
            let by = &**authority;
            assert_fixed_error(facade.session(&json!({ "extra": true }), by).await, code);
            assert_fixed_error(facade.runs(&json!({ "status": "exploded" }), by).await, code);
            assert_fixed_error(facade.runs(&json!({ "limit": 101 }), by).await, code);
            assert_fixed_error(facade.one_run(&json!({}), by).await, code);
            assert_fixed_error(facade.attention(&json!({ "limit": 0 }), by).await, code);
            assert_fixed_error(facade.artifact(&json!({ "runId": "run-1" }), by).await, code);
            assert_fixed_error(facade.artifact(&unparseable, by).await, code);
            assert_fixed_error(facade.watch(&unparseable, authority), code);
            assert_fixed_error(facade.renew(&unparseable, authority).await, code);
        }
    });
}

/// An authority that counts how often its device was recorded as seen.
struct Counted(MobileViewer, Rc<Cell<usize>>);

#[async_trait(?Send)]
impl MobileReadAuthority for Counted {
    fn current(&self) -> Result<MobileViewer> {
        Ok(self.0.clone())
    }
    async fn seen(&self, viewer: &MobileViewer) {
        assert_eq!(*viewer, self.0);
        self.1.set(self.1.get() + 1);
    }
}

#[test]
fn admits_a_watch_in_the_same_turn_and_records_the_device_as_seen_after_it() {
    local(async {
        let world = World::new();
        let seen = Rc::new(Cell::new(0));
        let device: Rc<dyn MobileReadAuthority> =
            Rc::new(Counted(viewer("owner", "enrollment-x", everything()), seen.clone()));
        // A daemon without a feed refuses it before it asks who is there.
        assert_fixed_error(
            world.facade().watch(&json!({}), &device),
            MobileErrorCode::MobileUnavailable,
        );
        let mut options = world.options();
        options.watch = true;
        let facade = MobileFacade::new(options);
        let admitted = facade.watch(&Json::Null, &device).expect("admitted");
        assert_eq!(to_value(&admitted.result), json!({ "instanceId": INSTANCE }));
        assert_eq!(admitted.viewer.enrollment_id, "enrollment-x");
        settle().await;
        assert_eq!(seen.get(), 1);
        facade.session(&json!({}), &*device).await.expect("a session");
        assert_eq!(seen.get(), 2);
    });
}

#[test]
fn renews_through_the_gate_and_answers_only_what_the_contract_names() {
    local(async {
        let world = World::new();
        let device = owner();
        let authority: Rc<dyn MobileReadAuthority> = device.clone();
        // A daemon that renews nothing.
        assert_fixed_error(
            world.facade().renew(&json!({}), &authority).await,
            MobileErrorCode::MobileUnavailable,
        );
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut options = world.options();
        let (log, moving) = (calls.clone(), device.clone());
        options.renew = Some(Rc::new(move |params, device| {
            let (log, moving) = (log.clone(), moving.clone());
            Box::pin(async move {
                log.borrow_mut()
                    .push((device.enrollment_id.clone(), device.credential_id.clone()));
                device.recheck.as_ref()()?;
                if params.proof.is_some() {
                    // The credential moves while the proof is checked.
                    moving.0.borrow_mut().principal.credential_id = Some("another".to_owned());
                    device.recheck.as_ref()()?;
                }
                let state = json!({
                    "state": "challenge",
                    "enrollmentId": device.enrollment_id,
                    "credentialId": device.credential_id,
                    "challenge": { "nonce": "n".repeat(43), "expiresAt": "2026-06-01T00:01:00.000Z" },
                });
                js_json::from_value(state).map_err(OrreryError::foreign)
            })
        }));
        options.limits.insert(MobileBucket::Renewals, 3);
        let facade = MobileFacade::new(options);
        let challenge = facade.renew(&Json::Null, &authority).await.expect("a challenge");
        assert_includes(
            &challenge,
            json!({ "state": "challenge", "enrollmentId": "enrollment-x" }),
        );
        let credential = "credential-of-enrollment-x".to_owned();
        assert_eq!(*calls.borrow(), [("enrollment-x".to_owned(), credential)]);
        assert_fixed_error(
            facade.renew(&json!({ "extra": 1 }), &authority).await,
            MobileErrorCode::ProtocolMessage,
        );
        assert_fixed_error(
            facade.renew(&json!({ "proof": "p".repeat(96) }), &authority).await,
            MobileErrorCode::AuthForbidden,
        );
        assert_fixed_error(
            facade.renew(&json!({}), &authority).await,
            MobileErrorCode::MobileRateLimited,
        );
    });
}

#[test]
fn takes_named_fields_of_an_operator_row_and_no_others() {
    let row = json!({
        "id": "row-1",
        "kind": "run",
        "runId": "run-1",
        "workflowId": "gated",
        "status": "running",
        "at": "2026-01-01T00:00:00Z",
        "parentRunId": "run-0",
        "requestId": "CANARY",
        "workItemId": "CANARY",
        "configGeneration": "CANARY",
    });
    let of = |row: &Json| {
        let row: OperatorRow = js_json::from_value(row.clone()).expect("a row");
        MobileSourceRun::of_operator_row(&row)
    };
    let mut expected = source_run("run-1", "gated", "running", "2026-01-01T00:00:00Z");
    expected.parent_run_id = Some("run-0".to_owned());
    assert_eq!(of(&row), Some(expected.clone()));
    let mut root = row.clone();
    root["parentRunId"] = json!("");
    expected.parent_run_id = None;
    assert_eq!(of(&root), Some(expected));
    for field in ["runId", "workflowId", "status", "at"] {
        let mut without = row.clone();
        without[field] = json!("");
        assert_eq!(of(&without), None, "{field}");
    }
    let mut step = row;
    step["kind"] = json!("step");
    assert_eq!(of(&step), None);
}

#[test]
fn shows_a_step_as_stale_only_in_a_run_that_is() {
    let detail = RunDetailIndex {
        head: head_of("r"),
        steps: ["running", "waiting", "failed", "blocked"]
            .iter()
            .enumerate()
            .map(|(index, status)| RunStepIndexRow {
                step_run_id: format!("s{index}"),
                node_id: "n".to_owned(),
                status: DisplayStatus::parse(status).expect("a status"),
                // A step whose time is not one is left out.
                updated_at: if index == 3 { "whenever" } else { "2026-01-01" }.to_owned(),
            })
            .collect(),
        steps_truncated: false,
        artifacts: vec![],
        artifacts_truncated: true,
    };
    let of = |status: &str, keep: usize| {
        let row = source_run("r", "w", status, "2026-01-01");
        let run = run_row(&row, &detail.head, Some(&detail), keep).expect("a run");
        let steps: Vec<_> = run.steps.iter().map(|step| step.status.as_str()).collect();
        (steps, run.detail_completeness.steps, run.detail_completeness.artifacts)
    };
    use MobileCompleteness::{Complete, Truncated};
    assert_eq!(
        of("running", 4),
        (vec!["running", "waiting", "failed"], Complete, Truncated)
    );
    assert_eq!(of("stale", 4), (vec!["stale", "stale", "failed"], Complete, Truncated));
    assert_eq!(of("stale", 3), (vec!["stale", "failed"], Truncated, Truncated));
    assert_eq!(of("stale", 0), (vec![], Truncated, Truncated));
}

// ------------------------------------------------------------------ the mobile table

#[test]
fn has_the_five_reads_in_the_mobile_table_and_the_inventory_under_mobile_read() {
    for method in MOBILE_READ_METHODS {
        assert_eq!(mobile_operation(method), Some(MobilePermission::Read), "{method}");
        let spec = operation(method).expect("an operation");
        assert_eq!(spec.permission, None);
        assert_eq!(spec.additional_permissions, []);
        assert_eq!(spec.resource, ResourceKind::Nothing);
        assert_eq!(spec.param, None);
        assert_eq!(spec.audit, None);
        assert!(!spec.reserved);
        assert_eq!(spec.mobile, Some(MobilePermission::Read));
    }
    // The two push address methods write the device's own address and are the push work's to check.
    let push = ["mobile.pushRegister", "mobile.pushUnregister"];
    let inventory: BTreeSet<&str> = OPERATIONS
        .iter()
        .map(|(method, _)| *method)
        .filter(|method| method.starts_with("mobile.") && !push.contains(method))
        .collect();
    let reads = [MOBILE_METHODS, MOBILE_FILE_METHODS].concat();
    assert_eq!(inventory, reads.iter().copied().collect());
    for method in &reads {
        let held = MOBILE_OPERATIONS.iter().find(|(named, _)| named == method);
        assert_eq!(held.map(|(_, permission)| *permission), Some(MobilePermission::Read));
    }
}
