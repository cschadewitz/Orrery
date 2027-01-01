//! `remotes.list` and `remotes.enroll` (#1206) without a remote: what they answer and what they refuse
//! before anything is written or sent. From packages/daemon/test/remotes-model-1206.test.ts.

mod binding;
mod purposes;
mod records;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_core::features::only_features;
use orrery_delegation::purposes::EnrollmentPurpose;
use orrery_delegation::remotes_model::{RemotesModel, RemotesSource};
use orrery_js::json::{from_value, to_value};
use orrery_model::{AgentSpec, AgentType, OrreryConfig, RemoteDaemonSpec};
use orrery_protocol::RemotesEnrollParams;
use orrery_protocol::remote_access::{Connection, RemoteResult, RemoteTunnel, TunnelState};
use orrery_schema::Parse;
use orrery_testkit::{TempWorkspace, local};

use crate::member::{Hub, Member, TunnelTo, WORKSPACE, principal_for, refusal};

/// A connection attempt that must not get anywhere.
struct NoTunnel;

#[async_trait(?Send)]
impl RemoteTunnel for NoTunnel {
    fn state(&self) -> TunnelState {
        TunnelState::Closed
    }

    fn pinned_keys(&self) -> Option<String> {
        None
    }

    async fn open(&self) -> Result<()> {
        Err(OrreryError::plain("no tunnel may be opened"))
    }

    fn connect(&self) -> Result<Box<dyn Connection>> {
        unreachable!("it never opened")
    }

    async fn exec(&self, _command: &[String], _timeout_ms: u64) -> Result<RemoteResult> {
        unreachable!("it never opened")
    }

    async fn close(&self) {}
}

/// The active configuration, which a test may replace.
type Config = Rc<RefCell<Rc<OrreryConfig>>>;

/// A configuration of these remotes, agents that delegate, and pools, as far as the model reads them.
fn config(remotes: Vec<RemoteDaemonSpec>, agents: &[Json], pools: Json) -> Config {
    let mut config = OrreryConfig::parse(&json!({})).unwrap();
    let policy = from_value(json!({ "default": "ask", "rules": [], "allowedPaths": [] })).unwrap();
    let blank = AgentSpec::new(String::new(), policy);
    config.remotes = remotes;
    config.pools = from_value(pools).unwrap();
    config.agents = agents
        .iter()
        .map(|agent| {
            let text = |name: &str| agent.get(name).and_then(Json::as_str).map(str::to_owned);
            AgentSpec {
                id: text("id").unwrap(),
                r#type: AgentType::parse(&text("type").unwrap()).unwrap(),
                profile: text("profile"),
                pool: text("pool"),
                workflow: text("workflow"),
                ..blank.clone()
            }
        })
        .collect();
    Rc::new(RefCell::new(Rc::new(config)))
}

fn delegates(id: &str, remote: &str, workflow: &str) -> Json {
    json!({ "id": id, "type": "orrery-daemon", "profile": remote, "workflow": workflow })
}

/// Puts another entry in the place of the configuration's first remote.
fn configure(config: &Config, remote: RemoteDaemonSpec) {
    let mut changed = OrreryConfig::clone(&config.borrow());
    changed.remotes[0] = remote;
    config.replace(Rc::new(changed));
}

/// What a model asked of its source.
#[derive(Default)]
struct Asked {
    principals: RefCell<Vec<Option<EnrollmentPurpose>>>,
    tunnels: Cell<usize>,
}

impl Asked {
    fn nothing(&self) -> bool {
        self.principals.borrow().is_empty() && self.tunnels.get() == 0
    }
}

/// A source beside `dir`. Without a member, no tunnel opens.
fn source(dir: &Path, config: &Config, member: Option<&Rc<Member>>) -> (RemotesSource, Rc<Asked>) {
    let asked = Rc::new(Asked::default());
    let (config, member) = (config.clone(), member.cloned());
    let (principals, tunnels) = (asked.clone(), asked.clone());
    let source = RemotesSource {
        config_dir: dir.display().to_string(),
        config: Rc::new(move || config.borrow().clone()),
        receipts_dir: dir.join(".orrery/delegations").display().to_string(),
        parent_active: None,
        principal: Rc::new(move |purpose| {
            principals.principals.borrow_mut().push(purpose);
            Box::pin(async move { Ok(principal_for(purpose.unwrap_or(EnrollmentPurpose::Delegation))) })
        }),
        admitted: Rc::new(|| true),
        tunnel: Some(Rc::new(move |pin_file, pinned_only| {
            tunnels.tunnels.set(tunnels.tunnels.get() + 1);
            match &member {
                Some(member) => Rc::new(TunnelTo::new(member, pin_file, pinned_only)),
                None => Rc::new(NoTunnel),
            }
        })),
        on_credential_check: None,
    };
    (source, asked)
}

/// `remotes.enroll`'s params, as the method's schema leaves them.
fn asks(params: Json) -> RemotesEnrollParams {
    RemotesEnrollParams::parse(&params).unwrap()
}

fn fingerprint() -> String {
    format!("SHA256:{}", "A".repeat(43))
}

fn token(id: &str, secret: &str) -> String {
    format!("orca1.{id}.{}", secret.repeat(43))
}

/// Writes a file that `mode` keeps from others, where the platform has modes.
fn write_private(work: &TempWorkspace, name: &str, text: &str, mode: u32) {
    let file = work.write(name, text);
    #[cfg(unix)]
    std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    #[cfg(not(unix))]
    let _ = (file, mode);
}

fn builders() -> Config {
    let remotes = [
        json!({ "id": "build-box", "destination": "ci@build.example" }),
        json!({
            "id": "far-box",
            "name": "Far box",
            "destination": "ci@far.example",
            "jump": { "destination": "gate@bastion.example" },
        }),
    ];
    config(
        remotes.map(|remote| from_value(remote).unwrap()).into(),
        &[
            delegates("b", "build-box", "build"),
            delegates("c", "build-box", "build"),
            delegates("d", "build-box", "assemble"),
        ],
        json!([]),
    )
}

#[test]
fn lists_the_active_configurations_remotes_with_their_delegated_workflows_none_enrolled() {
    let _on = only_features(&[]);
    let work = TempWorkspace::new();
    let (source, _) = source(work.path(), &builders(), None);
    assert_eq!(
        to_value(&RemotesModel::new(source).list()),
        json!({
            "remotes": [
                {
                    "id": "build-box",
                    "name": "build-box",
                    "destination": "ci@build.example",
                    "workflows": ["assemble", "build"],
                    "pinned": [],
                    "jumpPinned": [],
                    "credentialSaved": false,
                    "enrollment": { "state": "none" },
                },
                {
                    "id": "far-box",
                    "name": "Far box",
                    "destination": "ci@far.example",
                    "jump": "gate@bastion.example",
                    "workflows": [],
                    "pinned": [],
                    "jumpPinned": [],
                    "credentialSaved": false,
                    "enrollment": { "state": "none" },
                },
            ],
            "canIssue": cfg!(not(windows)),
        })
    );
}

#[test]
fn refuses_to_enroll_while_the_daemon_does_not_hold_the_workspaces_writer_fence_and_writes_nothing() {
    local(async {
        let _on = only_features(&[]);
        let work = TempWorkspace::new();
        let (mut source, asked) = source(work.path(), &builders(), None);
        source.admitted = Rc::new(|| false);
        let model = RemotesModel::new(source);
        for params in [
            json!({ "id": "build-box", "hostKeys": [fingerprint()] }),
            json!({ "id": "build-box", "credential": token("abcdefghijkl", "a") }),
        ] {
            let (code, _, message) = refusal(model.enroll(asks(params), None).await);
            assert_eq!(code, "DELEGATION_REFUSED");
            assert!(message.contains("writer fence"), "{message}");
        }
        assert!(asked.nothing());
        assert!(work.list(".").is_empty());
    });
}

/// The fence is asked for again just before anything is prepared, and just before the commit.
// No credential is issued by an enrollment on Windows: durable_enrollment().
#[cfg(unix)]
#[test]
fn enrolls_nothing_once_the_writer_fence_is_lost_on_the_way() {
    local(async {
        for held in [1, 2] {
            let (hub, member) = (Hub::new(), Member::start());
            let config = config(
                vec![crate::member::spec(json!({}))],
                &[delegates("b", "member", "build")],
                json!([]),
            );
            let (mut source, asked) = source(hub.work.path(), &config, Some(&member));
            let left = Cell::new(held);
            source.admitted = Rc::new(move || left.replace(left.get() - 1) > 0);
            let params = asks(json!({ "id": "member", "hostKeys": [member.fingerprint()] }));
            let (code, reason, message) = refusal(RemotesModel::new(source).enroll(params, None).await);
            assert_eq!((code.as_str(), reason), ("DELEGATION_REFUSED", json!("not-enrolled")));
            assert!(message.contains("writer fence"), "{message}");
            assert!(!hub.has("member.json"));
            if held == 1 {
                assert!(asked.nothing() && hub.files().is_empty());
            } else {
                // What the remote had issued by then is taken back.
                let issued = member.credentials.list();
                assert_eq!(issued.len(), 1);
                assert!(member.revoked(&issued[0].id));
            }
        }
    });
}

#[test]
fn refuses_a_remote_the_active_configuration_does_not_name() {
    local(async {
        let _on = only_features(&[]);
        let work = TempWorkspace::new();
        let (source, _) = source(work.path(), &builders(), None);
        let params = asks(json!({ "id": "elsewhere" }));
        let (code, _, message) = refusal(RemotesModel::new(source).enroll(params, None).await);
        assert_eq!(code, "CONFIG_INVALID");
        assert!(message.contains("elsewhere"), "{message}");
    });
}

#[test]
fn refuses_a_pasted_text_that_holds_no_orrery_credential_and_saves_nothing() {
    local(async {
        let _on = only_features(&[]);
        let work = TempWorkspace::new();
        let (source, _) = source(work.path(), &builders(), None);
        let params = asks(json!({ "id": "build-box", "credential": "password123", "hostKeys": [] }));
        let (code, _, message) = refusal(RemotesModel::new(source).enroll(params, None).await);
        assert_eq!(code, "CONFIG_INVALID");
        assert!(!message.contains("password123"), "{message}");
        assert!(!work.join("auth").exists());
    });
}

#[test]
fn refuses_without_a_host_key_while_nothing_is_pinned_before_opening_a_tunnel() {
    local(async {
        let _on = only_features(&[]);
        let work = TempWorkspace::new();
        let (source, asked) = source(work.path(), &builders(), None);
        let credential = token("abcdefghijkl", "a");
        let params = asks(json!({ "id": "build-box", "hostKeys": [], "credential": credential }));
        let (code, _, message) = refusal(RemotesModel::new(source).enroll(params, None).await);
        assert_eq!(code, "DELEGATION_REFUSED");
        assert!(message.contains("no pinned host key"), "{message}");
        assert!(asked.nothing());
        assert!(!work.join("auth/remotes/build-box.json").exists());
    });
}

#[test]
fn does_not_combine_a_pasted_credential_with_issuing_a_new_one() {
    let both = json!({ "id": "build-box", "credential": "x", "rotate": true });
    assert!(RemotesEnrollParams::parse(&both).is_err());
    assert_eq!(
        to_value(&asks(json!({ "id": "build-box" }))),
        json!({ "id": "build-box", "hostKeys": [], "jumpHostKeys": [] })
    );
}
