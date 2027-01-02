//! Opening `type: orrery-daemon` agents on their remote. From packages/daemon/test/remote-pools-1237.test.ts
//! and the delegation half of packages/daemon/test/enrollment-purposes-2011.test.ts.

use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::rc::Rc;
use std::task::Poll;

use async_trait::async_trait;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_delegation::capacity::{LearnedCap, RemoteCapacity};
use orrery_delegation::daemon_session::DelegationRefusalReason;
use orrery_delegation::enrollment::IssueRequest;
use orrery_delegation::factory::*;
use orrery_delegation::links::{LinkCheckOptions, enrolled_link, linked_daemon};
use orrery_delegation::purposes::EnrollmentPurpose::{self, Dashboard, Delegation};
use orrery_delegation::receipts::{
    DelegationBinding, DelegationReceipt, DelegationReceiptState, DelegationReceipts, delegation_key,
};
use orrery_delegation::remote::remote_profile;
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, to_value};
use orrery_model::{AgentSpec, LocalHost as LocalSpec};
use orrery_protocol::remote_access::{
    Connection, RemoteResult, RemoteTunnel, TunnelRefusal, TunnelRefusalCode, TunnelState,
};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_schema::Parse;
use orrery_testkit::{TempWorkspace, local, until};

use crate::member::*;

/// Opens every agent that is not a remote daemon's.
#[derive(Default)]
struct Base {
    opened: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl SessionFactory for Base {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.opened.borrow_mut().push(options.agent.id.clone());
        Err(OrreryError::plain("not a delegated agent"))
    }
}

fn remote_agent(more: Json) -> AgentSpec {
    let mut agent = json!({ "id": "remote", "type": "orrery-daemon", "workflow": "build" });
    agent.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    AgentSpec::parse(&agent).unwrap()
}

fn to_member() -> AgentSpec {
    remote_agent(json!({ "profile": "member" }))
}

fn origin(run_id: &str) -> SessionOrigin {
    SessionOrigin {
        run_id: run_id.to_owned(),
        generation_id: None,
        remotes: None,
        pool: None,
        check_pick: None,
        review: None,
        incoming: None,
        signal: None,
    }
}

fn opening(agent: AgentSpec, cwd: String) -> OpenSessionOptions {
    OpenSessionOptions::new(Rc::new(LocalHost::new(LocalSpec::new("local".to_owned()))), agent, cwd)
}

/// What the hub's daemon delegates with, to `member`.
fn options(hub: &Hub, member: &Rc<Member>) -> DelegationOptions {
    let member = member.clone();
    DelegationOptions {
        tunnel: Some(Rc::new(move |_, files, _| {
            Rc::new(TunnelTo::new(&member, &files.known_hosts_file, true))
        })),
        ..DelegationOptions::new(Rc::new(|| vec![spec(json!({}))]), hub.dir(), receipts_dir(hub))
    }
}

fn receipts_dir(hub: &Hub) -> String {
    hub.work.join(".orrery/delegations").display().to_string()
}

fn delegating(options: DelegationOptions) -> Rc<dyn SessionFactory> {
    delegating_session_factory(Rc::new(Base::default()), options)
}

/// Opens a delegation session as a step would, and closes it: the enrolled record and credential, the
/// member's `hello` and discovery, and its authority to start runs there.
async fn delegates(hub: &Hub, member: &Rc<Member>) -> Result<()> {
    open_and_close(hub, &delegating(options(hub, member)), to_member(), None).await
}

async fn open_and_close(
    hub: &Hub,
    factory: &Rc<dyn SessionFactory>,
    agent: AgentSpec,
    origin: Option<SessionOrigin>,
) -> Result<()> {
    factory.open(opening(agent, hub.dir()), origin).await?.close().await
}

/// As a hub's reader does, for either purpose: the principal the member answered for.
async fn reads(hub: &Hub, member: &Rc<Member>, purpose: EnrollmentPurpose) -> Result<String> {
    let remote = spec(json!({}));
    let link = enrolled_link(&hub.dir(), &remote, remote_profile(&remote).unwrap(), purpose, 0)?;
    let daemon = linked_daemon(&link, member.connect(), LinkCheckOptions::default()).await?;
    Ok(daemon.discovery.principal_id.clone())
}

// ------------------------------------------------------------------------------------- pools

#[test]
fn refuses_a_spec_that_still_names_its_pool_before_reading_remotes_or_opening_anything() {
    local(async {
        let work = TempWorkspace::new();
        let dir = work.path().display().to_string();
        let base = Rc::new(Base::default());
        let read = Rc::new(Cell::new(false));
        let remotes = {
            let read = read.clone();
            Rc::new(move || {
                read.set(true);
                Vec::new()
            })
        };
        let factory =
            delegating_session_factory(base.clone(), DelegationOptions::new(remotes, dir.clone(), dir.clone()));
        let agent = remote_agent(json!({ "pool": "builders" }));
        let error = factory.open(opening(agent, dir), None).await.err().unwrap();
        assert_eq!(error.code().as_str(), "DELEGATION_REFUSED");
        assert_eq!(
            json!(error.details()),
            json!({ "reason": "profile-invalid", "profile": "builders" })
        );
        assert!(
            error.message().contains("no chosen member. Nothing was sent"),
            "{error}"
        );
        assert!(!read.get());
        assert!(base.opened.borrow().is_empty());
    });
}

#[test]
fn finds_the_member_a_delegations_receipt_names_and_none_without_a_receipt() {
    let work = TempWorkspace::new();
    let dir = work.path().display().to_string();
    let member_of = receipt_member(&dir);
    assert_eq!(member_of("run_1", "srun_1").unwrap(), None);
    let receipt = DelegationReceipt {
        revision: 0,
        instance: None,
        profile: "box-b".to_owned(),
        binding: DelegationBinding {
            workspace_id: "ws".to_owned(),
            principal_id: "prn".to_owned(),
            credential_id: "cred".to_owned(),
            workflow_id: "build".to_owned(),
            config_generation: "gen".to_owned(),
            enrollment: "enr".to_owned(),
            target: "tgt".to_owned(),
        },
        parent_run_id: "run_1".to_owned(),
        delegation_id: "srun_1".to_owned(),
        generation: 0,
        key: delegation_key("run_1", "srun_1", 0),
        state: DelegationReceiptState::Reserved,
        remote_run_id: None,
        origin: None,
        collaboration: None,
        outcome: None,
        previous: None,
        updated_at: String::new(),
    };
    DelegationReceipts::new(&dir).create(receipt).unwrap();
    assert_eq!(member_of("run_1", "srun_1").unwrap().as_deref(), Some("box-b"));
    assert_eq!(member_of("run_1", "srun_2").unwrap(), None);
    // One that cannot be read says so: where the delegation went is never guessed.
    for file in std::fs::read_dir(&dir).unwrap() {
        std::fs::write(file.unwrap().path(), "{").unwrap();
    }
    assert!(member_of("run_1", "srun_1").is_err());
}

// ----------------------------------------------------------------------- which agents go where

#[test]
fn sends_every_other_agent_to_the_base_factory() {
    local(async {
        let hub = Hub::new();
        let base = Rc::new(Base::default());
        let factory = delegating_session_factory(base.clone(), options(&hub, &Member::start()));
        let agent = AgentSpec::parse(&json!({ "id": "claude", "command": "claude-agent-acp" })).unwrap();
        let error = factory.open(opening(agent, hub.dir()), None).await.err().unwrap();
        assert_eq!(error.message(), "not a delegated agent");
        assert_eq!(*base.opened.borrow(), ["claude"]);
    });
}

#[test]
fn refuses_a_guard_or_driver_of_this_daemons_before_reading_remotes() {
    local(async {
        let hub = Hub::new();
        let member = Member::start();
        for (setting, value) in [
            ("nativeToolHook", "experimental"),
            ("codexExecGate", "experimental"),
            ("driver", "codex-app-server"),
        ] {
            let mut delegation = options(&hub, &member);
            delegation.remotes = Rc::new(|| unreachable!("the remotes were read"));
            // The configuration refuses it, so the agent is one made another way.
            let mut agent = to_value(&to_member());
            agent[setting] = json!(value);
            let agent = from_value(agent).unwrap();
            let error = delegating(delegation)
                .open(opening(agent, hub.dir()), None)
                .await
                .err()
                .unwrap();
            assert_eq!(error.code().as_str(), "NOT_SUPPORTED", "{setting}: {error}");
        }
        assert!(member.reached_by_nothing());
    });
}

// ------------------------------------------------------------------- before anything is sent

/// What `more` in the remote's configuration refuses, with nothing sent to the member since enrollment.
async fn refused_with(more: Json, change: impl FnOnce(&Hub)) -> (Json, String) {
    let (hub, member) = (Hub::new(), Member::start());
    hub.enroll(&member, Delegation).await.unwrap();
    member.forget();
    change(&hub);
    let mut delegation = options(&hub, &member);
    delegation.remotes = Rc::new(move || vec![spec(more.clone())]);
    delegation.enrollment_wait_ms = Some(300);
    let error = open_and_close(&hub, &delegating(delegation), to_member(), None).await;
    let (code, reason, message) = refusal(error);
    assert_eq!(code, "DELEGATION_REFUSED");
    assert!(member.reached_by_nothing());
    (reason, message)
}

// No credential is issued by an enrollment on Windows (`durable_enrollment`), here and below.
#[cfg(unix)]
#[test]
fn sends_the_credential_only_over_the_enrolled_route() {
    local(async {
        for more in [
            json!({ "destination": "ops@elsewhere.example" }),
            json!({ "sshPort": 2200 }),
            json!({ "jump": { "destination": "ops@jump.example" } }),
        ] {
            let (reason, message) = refused_with(more, |_| {}).await;
            assert_eq!(reason, "not-enrolled");
            assert!(
                message.contains("a different address, port or jump host than it was enrolled over"),
                "{message}"
            );
        }
    });
}

#[cfg(unix)]
#[test]
fn refuses_a_credential_file_that_does_not_hold_the_enrolled_credential() {
    local(async {
        let replaced = |hub: &Hub| {
            let file = hub.files().into_iter().find(|name| name.ends_with(".token")).unwrap();
            let other = format!("orca1.{}.{}", "A".repeat(12), "B".repeat(43));
            std::fs::write(hub.file(&file), other).unwrap();
        };
        let (reason, message) = refused_with(json!({}), replaced).await;
        assert_eq!(reason, "not-enrolled");
        assert!(message.contains("is not the one it was enrolled with"), "{message}");
    });
}

#[cfg(unix)]
#[test]
fn waits_out_an_enrollment_under_way_and_gives_up_in_the_end() {
    local(async {
        let enrolling = |hub: &Hub| {
            let lock = hub.file("member.json.lock");
            std::fs::write(lock, std::process::id().to_string()).unwrap();
        };
        let (reason, message) = refused_with(json!({}), enrolling).await;
        assert_eq!(reason, "enrollment-in-progress");
        assert!(
            message.contains("has not finished") && message.contains("member.json.lock."),
            "{message}"
        );

        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        member.forget();
        enrolling(&hub);
        let opened = Cell::new(false);
        let (done, ()) = tokio::join!(
            async {
                let done = delegates(&hub, &member).await;
                opened.set(true);
                done
            },
            async {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                assert!(!opened.get() && member.reached_by_nothing());
                std::fs::remove_file(hub.file("member.json.lock")).unwrap();
            }
        );
        done.unwrap();
    });
}

#[cfg(unix)]
#[test]
fn takes_the_remotes_of_the_runs_own_generation_over_the_current_ones() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        let mut delegation = options(&hub, &member);
        delegation.remotes = Rc::new(Vec::new);
        let factory = delegating(delegation);
        let bound = SessionOrigin {
            remotes: Some(vec![spec(json!({}))]),
            ..origin("run_parent")
        };
        open_and_close(&hub, &factory, to_member(), Some(bound)).await.unwrap();
        let (_, reason, message) = refusal(open_and_close(&hub, &factory, to_member(), None).await);
        assert_eq!(reason, "profile-invalid");
        assert_eq!(message, "no remotes[] entry has id member");
    });
}

// ------------------------------------------------------------------- what it tells the daemon

#[cfg(unix)]
#[test]
fn learns_the_remotes_session_cap_at_every_open() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        let capacity = Rc::new(RemoteCapacity::new());
        let mut delegation = options(&hub, &member);
        delegation.capacity = Some(capacity.clone());
        open_and_close(&hub, &delegating(delegation), to_member(), None)
            .await
            .unwrap();
        // The member's `hello` names no limit.
        assert_eq!(capacity.learned("member"), Some(LearnedCap { cap: None }));
    });
}

#[cfg(unix)]
#[test]
fn delegates_though_this_workspaces_id_cannot_be_read() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        let mut delegation = options(&hub, &member);
        let asked = Rc::new(Cell::new(false));
        let seen = asked.clone();
        delegation.workspace_id = Some(Rc::new(move || {
            seen.set(true);
            Box::pin(async { Err(OrreryError::plain("no identity")) })
        }));
        open_and_close(&hub, &delegating(delegation), to_member(), None)
            .await
            .unwrap();
        assert!(asked.get());
    });
}

// ------------------------------------------------------ the two purposes are independent (#2011)

#[cfg(unix)]
#[test]
fn revoking_the_dashboard_credential_on_the_member_leaves_delegation_working() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let delegation = hub.enroll(&member, Delegation).await.unwrap();
        let dashboard = hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        assert_ne!(dashboard.credential_id, delegation.credential_id);
        reads(&hub, &member, Dashboard).await.unwrap();
        delegates(&hub, &member).await.unwrap();

        assert!(member.credentials.revoke(&dashboard.credential_id).await.unwrap());
        let error = reads(&hub, &member, Dashboard).await.unwrap_err();
        assert_eq!(error.code().as_str(), "DELEGATION_REFUSED");
        assert_eq!(
            (error.detail("reason"), error.detail("purpose")),
            (Some(&json!("auth")), Some(&json!("dashboard")))
        );
        delegates(&hub, &member).await.unwrap();
        reads(&hub, &member, Delegation).await.unwrap();
        assert!(!member.revoked(&delegation.credential_id));
    });
}

#[cfg(unix)]
#[test]
fn revoking_the_delegation_credential_on_the_member_leaves_the_dashboard_reading() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let delegation = hub.enroll(&member, Delegation).await.unwrap();
        let dashboard = hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();

        assert!(member.credentials.revoke(&delegation.credential_id).await.unwrap());
        let (code, ..) = refusal(delegates(&hub, &member).await);
        assert_eq!(code, "DELEGATION_REFUSED");
        assert_eq!(reads(&hub, &member, Dashboard).await.unwrap(), principal_for(Dashboard));
        assert!(!member.revoked(&dashboard.credential_id));
    });
}

#[cfg(unix)]
#[test]
fn still_delegates_beside_a_dashboard_enrollment_with_revocations_left_undone() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        hub.enroll_again(&member, Dashboard, |_| {}).await.unwrap();
        member.refuses_revoke.set(true);
        let rotate = |request: &mut IssueRequest| request.rotate = true;
        let rotated = hub.enroll_again(&member, Delegation, rotate).await.unwrap();
        hub.enroll_again(&member, Dashboard, rotate).await.unwrap();
        member.forget();
        delegates(&hub, &member).await.unwrap();
        let sent = member.received().pop().unwrap().1;
        assert_eq!(sent, Some(rotated.credential_id));
    });
}

// ------------------------------------------------- a remote's changes, as `remote.changed` (#1947)

type Changes = Rc<RefCell<Vec<RemoteChange>>>;

fn told(options: &mut DelegationOptions) -> Changes {
    let changes = Changes::default();
    let heard = changes.clone();
    options.on_remote_changed = Some(Rc::new(move |change| {
        heard.borrow_mut().push(change);
        Ok(())
    }));
    changes
}

#[cfg(unix)]
#[test]
fn tells_reachability_when_it_changes_and_every_refused_step_by_fixed_code_and_ids_only() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let delegation = hub.enroll(&member, Delegation).await.unwrap();
        let down = Rc::new(Cell::new(false));
        let mut delegating_to = options(&hub, &member);
        delegating_to.tunnel = Some({
            let (member, down) = (member.clone(), down.clone());
            Rc::new(move |_, files, _| {
                let mut tunnel = TunnelTo::new(&member, &files.known_hosts_file, true);
                tunnel.down = down.get();
                Rc::new(tunnel)
            })
        });
        let changes = told(&mut delegating_to);
        let factory = delegating(delegating_to);
        let open = async |profile: &str| {
            let agent = remote_agent(json!({ "profile": profile }));
            let opened = open_and_close(&hub, &factory, agent, Some(origin("run_parent"))).await;
            opened.map_err(|error| error.code().as_str().to_owned())
        };

        open("member").await.unwrap();
        open("member").await.unwrap(); // still reachable: not told again
        down.set(true);
        assert_eq!(open("member").await.unwrap_err(), "AGENT_TRANSPORT");
        assert_eq!(open("member").await.unwrap_err(), "AGENT_TRANSPORT");
        down.set(false);
        open("member").await.unwrap();
        assert!(member.credentials.revoke(&delegation.credential_id).await.unwrap());
        assert_eq!(open("member").await.unwrap_err(), "DELEGATION_REFUSED");
        assert_eq!(open("nowhere").await.unwrap_err(), "DELEGATION_REFUSED");

        let change = |remote_id: &str, state, reason_code: Option<&str>, run_id: Option<&str>| RemoteChange {
            remote_id: remote_id.to_owned(),
            state,
            reason_code: reason_code.map(str::to_owned),
            run_id: run_id.map(str::to_owned),
        };
        // Nothing of an address, a message or what the remote said.
        assert_eq!(
            *changes.borrow(),
            [
                change("member", RemoteState::Reachable, None, None),
                change("member", RemoteState::Unreachable, Some("ssh-failed"), None),
                change("member", RemoteState::Reachable, None, None),
                change("member", RemoteState::Refused, Some("auth"), Some("run_parent")),
                change(
                    "nowhere",
                    RemoteState::Refused,
                    Some("profile-invalid"),
                    Some("run_parent")
                ),
            ]
        );
    });
}

#[cfg(unix)]
#[test]
fn tells_what_an_open_found_also_when_nobody_waits_for_it_any_more() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        let mut delegation = options(&hub, &member);
        let changes = told(&mut delegation);
        let factory = delegating(delegation);
        let mut open = factory.open(opening(to_member(), hub.dir()), None);
        let begun = poll_fn(|context| Poll::Ready(open.as_mut().poll(context).is_pending())).await;
        assert!(begun);
        drop(open);
        assert!(changes.borrow().is_empty());
        until(|| !changes.borrow().is_empty()).await;
        assert_eq!(changes.borrow()[0].state, RemoteState::Reachable);
    });
}

#[cfg(unix)]
#[test]
fn a_listener_that_fails_changes_nothing_about_the_open() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        let mut delegation = options(&hub, &member);
        delegation.on_remote_changed = Some(Rc::new(|_| Err(OrreryError::plain("listener failed"))));
        open_and_close(&hub, &delegating(delegation), to_member(), None)
            .await
            .unwrap();
    });
}

#[test]
fn says_only_a_fixed_code_of_a_failure_and_nothing_of_any_other() {
    use orrery_base::ErrorCode::*;
    let of = |code, details: Json| {
        let error = OrreryError::new(code, "ops@member.example said no").with_details(details);
        remote_change_of("member", &error, Some("run_1"))
            .map(|change| (change.state, change.reason_code.unwrap(), change.run_id.is_some()))
    };
    let refused = |code: &str| Some((RemoteState::Refused, code.to_owned(), true));
    assert_eq!(
        of(DelegationRefused, json!({ "reason": "git-ref" })),
        refused("git-ref")
    );
    for told in [
        json!("Host member.example"),
        json!("a".repeat(65)),
        json!(7),
        Json::Null,
    ] {
        assert_eq!(of(DelegationRefused, json!({ "reason": told })), refused("refused"));
    }
    let unreachable = |code: &str| Some((RemoteState::Unreachable, code.to_owned(), false));
    assert_eq!(
        of(AgentTransport, json!({ "tunnel": "timeout" })),
        unreachable("timeout")
    );
    assert_eq!(of(AgentTransport, json!({})), unreachable("transport"));
    assert_eq!(of(Cancelled, json!({ "reason": "auth" })), None);
    assert_eq!(
        remote_change_of("member", &OrreryError::plain("a fault here"), None),
        None
    );
}

// ----------------------------------------------------------------------- the tunnel's refusals

/// A tunnel in whatever state a test puts it in.
struct Scripted {
    state: Cell<TunnelState>,
    refusal: Cell<Option<TunnelRefusalCode>>,
    closed: Cell<u32>,
}

impl Scripted {
    fn new(state: TunnelState, refusal: Option<TunnelRefusalCode>) -> Rc<Self> {
        Rc::new(Scripted {
            state: Cell::new(state),
            refusal: Cell::new(refusal),
            closed: Cell::default(),
        })
    }

    fn refused(&self) -> Result<()> {
        match self.refusal.get() {
            Some(code) => Err(OrreryError::foreign(TunnelRefusal(code))),
            None => Err(OrreryError::plain("spawn failed")),
        }
    }
}

#[async_trait(?Send)]
impl RemoteTunnel for Scripted {
    fn state(&self) -> TunnelState {
        self.state.get()
    }

    fn pinned_keys(&self) -> Option<String> {
        None
    }

    async fn open(&self) -> Result<()> {
        self.refused()
    }

    fn connect(&self) -> Result<Box<dyn Connection>> {
        Err(self.refused().unwrap_err())
    }

    async fn exec(&self, _: &[String], _: u64) -> Result<RemoteResult> {
        unreachable!("nothing is run there")
    }

    async fn close(&self) {
        self.state.set(TunnelState::Closed);
        self.closed.set(self.closed.get() + 1);
    }
}

#[test]
fn keeps_that_a_tunnel_was_refused_for_good_whatever_its_state_says_later() {
    use TunnelRefusalCode::*;
    local(async {
        let gone = Some(DelegationRefusalReason::Tunnel);
        for (code, permanent) in [
            (SshMissing, true),
            (HostKeyChanged, true),
            (HostKeyMissing, true),
            (PinWriteFailed, true),
            (AuthFailed, true),
            (Unreachable, false),
            (Timeout, false),
            (TailnetOffline, false),
        ] {
            let expected = gone.filter(|_| permanent);
            // As a stream is refused.
            let tunnel = Scripted::new(TunnelState::Open, Some(code));
            let transport = tunnel_transport(tunnel.clone());
            assert_eq!(transport.failed(), None);
            assert!(transport.connect().is_err());
            assert_eq!(transport.failed(), expected, "{code:?}");
            // As the tunnel ended.
            let tunnel = Scripted::new(TunnelState::Failed { refusal: code }, None);
            let transport = tunnel_transport(tunnel.clone());
            assert_eq!(transport.failed(), expected, "{code:?}");
            transport.close().await.unwrap();
            assert_eq!((transport.failed(), tunnel.closed.get()), (expected, 1), "{code:?}");
        }
    });
}

#[cfg(unix)]
#[test]
fn a_tunnel_that_does_not_open_is_closed_and_says_whether_to_try_again() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        hub.enroll(&member, Delegation).await.unwrap();
        member.forget();
        let open = async |refusal| {
            let tunnel = Scripted::new(TunnelState::Starting, refusal);
            let mut delegation = options(&hub, &member);
            let made = tunnel.clone();
            delegation.tunnel = Some(Rc::new(move |_, _, _| made.clone()));
            let error = open_and_close(&hub, &delegating(delegation), to_member(), None)
                .await
                .unwrap_err();
            assert_eq!(tunnel.closed.get(), 1);
            (
                error.code().as_str().to_owned(),
                json!(error.details()),
                error.message().to_owned(),
            )
        };
        let (code, details, message) = open(Some(TunnelRefusalCode::HostKeyChanged)).await;
        assert_eq!(code, "DELEGATION_REFUSED");
        assert_eq!(
            details,
            json!({ "reason": "tunnel", "profile": "member", "tunnel": "host-key-changed" })
        );
        assert!(message.starts_with("SSH to remote member was refused: "), "{message}");
        let (code, details, message) = open(Some(TunnelRefusalCode::Timeout)).await;
        assert_eq!(code, "AGENT_TRANSPORT");
        assert_eq!(details, json!({ "profile": "member", "tunnel": "timeout" }));
        assert!(message.starts_with("SSH to remote member failed: "), "{message}");
        let (code, details, message) = open(None).await;
        assert_eq!(code, "AGENT_TRANSPORT");
        assert_eq!(details, json!({ "profile": "member", "tunnel": "ssh-failed" }));
        assert_eq!(message, "SSH to remote member failed: spawn failed");
        assert!(member.reached_by_nothing());
    });
}
