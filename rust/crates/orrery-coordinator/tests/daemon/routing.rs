//! coordinator-routing-1899.test.ts, what needs both daemons: a thread's calls routed to a linked daemon,
//! end to end, and a link that belongs to the person who enrolled it (ADR 0014). The linked daemon, `box`,
//! has `run-gate` in its store and is reached over a stand-in ssh hop ([`Hop`]) that a test can cut, and
//! whose answers it can change; this one has the coordinator service and a scripted agent. `linked_watches`
//! uses both too. Synthetic credentials only.
//!
//! What needs no daemon is in `tests/remote`: "LinkedDaemons.session" in its `linked_daemons`, "the
//! gateway's routed changes" in its `routing`.

use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::rc::Rc;
use std::time::Instant;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::future::LocalBoxFuture;
use http::{Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use orrery_base::{Clock, Json, OrreryError, Result, json, spawn};
use orrery_coordinator::gateway::{COORDINATOR_FIRST_USE_KEY, link_receipt};
use orrery_coordinator::linked_daemons::{LinkedDaemonsConfig, LinkedDaemonsOptions};
use orrery_js::json::{parse, parse_slice, stringify, to_value};
use orrery_js::{date, regexp};
use orrery_model::OrreryEvent;
use orrery_protocol::OperatorTarget;
use orrery_protocol::remote_access::{Connection, RemoteResult, RemoteTunnel, TunnelState};
use orrery_server::CoordinatorSection;
use orrery_sys::crypto::random_uuid;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tokio::io::duplex;

use crate::coordinated::{Coordinated, Service};
use crate::daemon::{Answer, Daemon, Parts, refused};
use crate::fixture::Fixture;
use crate::linked_daemons::workspace;
use crate::preset::{Here, IssueAs, Remote, WORKSPACE, here, remote_on};
use crate::scripted::{Step, call, say};
use crate::support::{agent_config, ask_everything, assert_includes};
use crate::workflow_drafts::Talk;

/// A connection to `box` that was asked for.
#[derive(Clone, Copy)]
pub struct Opened {
    pub at: Instant,
    /// What this daemon's clock said.
    pub clock_ms: i64,
}

/// A call that reached `box`.
pub struct Asked {
    remote: Rc<Remote>,
    token: String,
    pub method: String,
    pub params: Json,
}

impl Asked {
    /// What the daemon there answers it.
    pub async fn forward(&self) -> Answer {
        let daemon = &self.remote.daemon;
        daemon.call(&self.token, &self.method, self.params.clone()).await
    }
}

type Answers = Rc<dyn Fn(Asked) -> LocalBoxFuture<'static, Answer>>;

/// The way from this daemon to `box`, once `box` is enrolled: enrollment's own connections are not on it.
pub struct Hop {
    pub remote: Rc<Remote>,
    pub reachable: Cell<bool>,
    /// The connections asked for, in order; also those that were not made because `box` was unreachable.
    pub opened: RefCell<Vec<Opened>>,
    clock: Rc<dyn Clock>,
    /// What answers the calls on it instead of `box`.
    answers: RefCell<Option<Answers>>,
}

impl Hop {
    pub fn daemon(&self) -> &Daemon {
        &self.remote.daemon
    }

    /// The store there.
    pub fn target(&self) -> &OperatorTarget {
        &self.daemon().target
    }

    /// How many connections were asked for.
    pub fn count(&self) -> usize {
        self.opened.borrow().len()
    }

    /// Has `answers` answer every call from now on.
    pub fn answer(&self, answers: impl AsyncFn(Asked) -> Answer + 'static) {
        let answers = Rc::new(answers);
        *self.answers.borrow_mut() = Some(Rc::new(move |asked| {
            let answers = answers.clone();
            Box::pin(async move { answers(asked).await })
        }));
    }

    /// The `run.cancelled` events of the run there.
    async fn cancelled(&self) -> Vec<OrreryEvent> {
        let events = &self.daemon().fixture.stores.events;
        let mut log = events.read("run-gate").await.unwrap();
        log.retain(|event| event.payload.event_type().as_str() == "run.cancelled");
        log
    }

    /// One request of a stream over it.
    async fn respond(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let bearer = request.headers()["authorization"].to_str().unwrap();
        let token = bearer.strip_prefix("Bearer ").unwrap().to_owned();
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let mut envelope = parse_slice(&body).unwrap();
        let asked = Asked {
            remote: self.remote.clone(),
            token,
            method: envelope["method"].as_str().unwrap().to_owned(),
            params: envelope["params"].take(),
        };
        let answers = self.answers.borrow().clone();
        let answer = match answers {
            Some(answers) => answers(asked).await,
            None => asked.forward().await,
        };
        let mut told = json!({ "kind": "response", "id": envelope["id"], "ok": answer.is_ok() });
        match answer {
            Ok(result) => told["result"] = result,
            Err(error) => told["error"] = to_value(&error),
        }
        Response::builder()
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(stringify(&told))))
            .unwrap()
    }
}

/// The hop as the links take it. Commands go to the remote's own stand-in.
struct Tunnel {
    hop: Rc<Hop>,
    commands: Rc<dyn RemoteTunnel>,
}

#[async_trait(?Send)]
impl RemoteTunnel for Tunnel {
    fn state(&self) -> TunnelState {
        self.commands.state()
    }

    fn pinned_keys(&self) -> Option<String> {
        self.commands.pinned_keys()
    }

    async fn open(&self) -> Result<()> {
        let hop = &self.hop;
        hop.opened.borrow_mut().push(Opened {
            at: Instant::now(),
            clock_ms: hop.clock.now(),
        });
        if !hop.reachable.get() {
            return Err(OrreryError::plain("connection refused"));
        }
        Ok(())
    }

    fn connect(&self) -> Result<Box<dyn Connection>> {
        let (near, far) = duplex(64 * 1024);
        let hop = self.hop.clone();
        let service = hyper::service::service_fn(move |request| {
            let hop = hop.clone();
            async move { Ok::<_, Infallible>(hop.respond(request).await) }
        });
        spawn(hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(far), service));
        Ok(Box::new(near))
    }

    async fn exec(&self, command: &[String], timeout_ms: u64) -> Result<RemoteResult> {
        self.commands.exec(command, timeout_ms).await
    }

    async fn close(&self) {}
}

/// Who opens the thread. Both have an owner's credential on this daemon.
#[derive(Clone, Copy, PartialEq)]
pub enum Person {
    /// Who enrolled `box`.
    Laptop,
    Desk,
}

/// This daemon with a thread on it, and `box` linked, as `laptop` enrolled it.
pub struct Linked {
    pub talk: Talk,
    pub hop: Rc<Hop>,
    /// `coordinator.linkedDaemons`.
    pub links: Rc<RefCell<Vec<String>>>,
    here: Here,
}

impl Linked {
    async fn playing(turns: Vec<Vec<Step>>) -> Self {
        Self::over(asking(Service::playing(turns)), Person::Laptop).await
    }

    /// With `service`, over a thread of `person`.
    pub async fn over(service: Service, person: Person) -> Self {
        let remote = Rc::new(Remote {
            daemon: Daemon::start(Parts::over(Fixture::runs().await)).await,
            issue_as: RefCell::new(IssueAs::Coordinator),
            opened: Cell::new(0),
            commands: RefCell::default(),
        });
        let mut here = here();
        here.spec.name = Some("Build box".to_owned());
        here.enroll(&remote).await.unwrap();
        name_owner(&here.file, Some("laptop"));

        let hop = Rc::new(Hop {
            remote,
            reachable: Cell::new(true),
            opened: RefCell::default(),
            clock: service.clock.clone(),
            answers: RefCell::default(),
        });
        let links = Rc::new(RefCell::new(vec!["box".to_owned()]));
        let (spec, linked) = (Rc::new(here.spec.clone()), links.clone());
        let config = Rc::new(move || LinkedDaemonsConfig {
            linked: linked.borrow().clone(),
            remotes: vec![spec.clone()],
        });
        let mut options = LinkedDaemonsOptions::new(here.config_dir(), config, workspace());
        options.fresh_ms = 60_000;
        options.timeout_ms = 2000;
        options.tunnel = Some({
            let hop = hop.clone();
            Rc::new(move |_, _| {
                Rc::new(Tunnel {
                    hop: hop.clone(),
                    commands: hop.remote.tunnel(),
                })
            })
        });

        let (script, journal) = (service.script.clone(), service.journal.clone());
        let section = Rc::new(RefCell::new(service.section.clone()));
        let with = service.with;
        let service = Service {
            with: Some(Box::new(move |source| {
                source.linked_daemons = Some(options);
                if let Some(with) = with {
                    with(source);
                }
            })),
            ..service
        };
        let parts = Parts {
            with: Some(Box::new(|options| {
                options.workspace_id = Some(WORKSPACE.to_owned());
                let identity = options.sources.identity.as_mut().unwrap();
                identity.workspace_id = WORKSPACE.to_owned();
            })),
            ..Parts::over(Fixture::runs().await)
        };
        let mut on = Coordinated::over(parts, service).await;
        if person == Person::Desk {
            std::mem::swap(&mut on.owner, &mut on.other);
        }
        Linked {
            talk: Talk {
                thread: on.open().await,
                on,
                script,
                journal,
                section,
            },
            hop,
            links,
            here,
        }
    }

    /// The link's record names `owner` from now on, or nobody: `box` was enrolled again by someone else, or
    /// before owners were recorded.
    pub fn enrolled_by(&self, owner: Option<&str>) {
        name_owner(&self.here.file, owner);
    }

    /// Approves the thread's first action, by which it first uses `box`.
    async fn approve_use(&self) {
        let actions = self.talk.actions().await;
        self.talk.approve(&actions[0].id).await;
    }
}

/// `service` as these suites configure it: every read is allowed, and every change is asked for.
pub fn asking(service: Service) -> Service {
    Service {
        section: CoordinatorSection {
            service: agent_config(),
            approvals: Some(ask_everything()),
        },
        ..service
    }
}

fn name_owner(file: &str, owner: Option<&str>) {
    let mut record = parse(&std::fs::read_to_string(file).unwrap()).unwrap();
    let fields = record.as_object_mut().unwrap();
    match owner {
        Some(owner) => _ = fields.insert("enrolledBy".to_owned(), json!(owner)),
        None => _ = fields.remove("enrolledBy"),
    }
    std::fs::write(file, stringify(&record)).unwrap();
}

fn list_runs(daemon: &str) -> Step {
    call("list_runs", json!({ "daemon": daemon }))
}

fn cancel_there() -> Step {
    let args = json!({ "daemon": "box", "runId": "run-gate", "reason": "stale" });
    call("cancel_run", args)
}

fn done() -> Vec<Step> {
    vec![say("ok")]
}

/// The code and the message a call was refused with.
#[track_caller]
fn error_of(answer: &Json) -> (&str, &str) {
    let error = &answer["error"];
    let (code, message) = (error["code"].as_str(), error["message"].as_str());
    (
        code.unwrap_or_else(|| panic!("not refused: {answer}")),
        message.unwrap(),
    )
}

/// Each group of a fan-out: its daemon, its status and its code.
fn groups(answer: &Json) -> Vec<(&str, &str, Option<&str>)> {
    let groups = answer["daemons"].as_array().unwrap().iter();
    groups
        .map(|group| {
            let (daemon, status) = (group["daemon"].as_str(), group["status"].as_str());
            (daemon.unwrap(), status.unwrap(), group["code"].as_str())
        })
        .collect()
}

#[track_caller]
fn assert_lacks(row: &Json, field: &str) {
    assert!(row.get(field).is_none(), "{row}");
}

#[test]
fn asks_the_person_once_for_a_linked_daemon_then_reads_its_rows_there_labelled() {
    local(async {
        let _on = remote_on();
        let s = Linked::playing(vec![vec![list_runs("box")], vec![list_runs("box")], done()]).await;
        let listed = s
            .talk
            .call("coordinator.tools.list", json!({ "threadId": s.talk.thread }));
        let listed = listed.await.unwrap();
        let properties = |name: &str| {
            let mut tools = listed["tools"].as_array().unwrap().iter();
            let tool = tools.find(|tool| tool["name"] == name).expect("the tool");
            tool["inputSchema"]["properties"].clone()
        };
        let described = |name: &str| {
            let properties = properties(name);
            let described = properties["daemon"]["description"].as_str();
            described.expect("a described daemon").to_owned()
        };
        assert!(described("list_runs").contains("\"all\""));
        assert!(!described("list_steps").contains("\"all\""));
        // `list_daemons` lists them all; it is never routed.
        assert_lacks(&properties("list_daemons"), "daemon");

        s.talk.turn("what runs on the build box?").await;
        assert_eq!(s.talk.answer(0)["waiting"], json!(true));
        let actions = s.talk.actions().await;
        let mut args = json!({ "daemon": "box" });
        args[COORDINATOR_FIRST_USE_KEY] = json!({ "target": s.hop.target() });
        assert_includes(
            &actions[0],
            json!({
                "tool": "list_runs",
                "effect": "mutate",
                "daemon": "box",
                "status": "proposed",
                // The card shows the call it was asked for, and the store that daemon's own discovery named.
                "args": args,
            }),
        );
        let opened = s.hop.count();
        s.approve_use().await;
        let receipt = link_receipt("box", s.hop.target());
        assert_includes(
            &s.talk.actions().await[0],
            json!({ "status": "executed", "outcome": "ok", "receipt": receipt }),
        );
        // The approval's call checked the daemon on a connection of its own.
        assert_eq!(s.hop.count(), opened + 1);

        s.talk.turn("and now?").await;
        // The agent hears that it may use the daemon now.
        let told = s.talk.script.record(0).prompts.borrow()[1].clone();
        assert!(told.contains("may now use linked daemon box"), "{told}");
        let read = s.talk.answer(1);
        assert_includes(
            &read,
            json!({ "daemon": "box", "name": "Build box", "result": { "target": s.hop.target() } }),
        );
        let items = read["result"]["items"].as_array().unwrap();
        assert!(items.iter().any(|item| item["runId"] == "run-gate"), "{read}");
        // A routed read never answers from the list's probe cache: one connection per call.
        assert_eq!(s.hop.count(), opened + 2);
    });
}

#[test]
fn fans_out_one_group_per_daemon_each_with_its_freshness_unreachable_is_not_empty() {
    local(async {
        let _on = remote_on();
        let s = Linked::playing(vec![
            vec![list_runs("all")],
            vec![list_runs("box")],
            vec![list_runs("all")],
            vec![list_runs("all")],
            done(),
        ])
        .await;
        let says_not_empty = |group: &Json| {
            let message = group["message"].as_str().unwrap();
            assert!(message.contains("not empty"), "{message}");
        };
        // No approval in the thread yet: nothing at all is sent to box, and its group says why.
        s.talk.turn("everything running?").await;
        assert_eq!(s.hop.count(), 0);
        let before = s.talk.answer(0);
        let statuses = |answer: &Json| -> Vec<(String, String)> {
            let groups = groups(answer).into_iter();
            groups
                .map(|(daemon, status, _)| (daemon.to_owned(), status.to_owned()))
                .collect()
        };
        let both = |here: &str, there: &str| {
            [("here", here), ("box", there)].map(|(daemon, status)| (daemon.to_owned(), status.to_owned()))
        };
        assert_eq!(statuses(&before), both("ok", "not-approved"));
        assert_lacks(&before["daemons"][1], "result");
        says_not_empty(&before["daemons"][1]);

        s.talk.turn("look at box").await;
        s.approve_use().await;

        s.talk.turn("everything running now?").await;
        let all = s.talk.answer(2);
        assert_eq!(statuses(&all), both("ok", "ok"));
        let result = &all["daemons"][1]["result"];
        assert_eq!(result["target"], to_value(s.hop.target()));
        assert!(!result["items"].as_array().unwrap().is_empty());
        for group in all["daemons"].as_array().unwrap() {
            let checked = group["checkedAt"].as_str().unwrap();
            assert!(date::parse(checked).is_some(), "{checked}");
        }

        // Unreachable: when it was last heard, no rows, and never counted as empty.
        s.hop.reachable.set(false);
        s.talk.turn("and now?").await;
        let lost = s.talk.answer(3);
        assert_eq!(
            groups(&lost),
            [
                ("here", "ok", None),
                ("box", "unreachable", Some("LINKED_DAEMON_UNREACHABLE")),
            ]
        );
        let there = &lost["daemons"][1];
        assert_lacks(there, "result");
        let message = there["message"].as_str().unwrap();
        assert!(regexp!(r"last heard at \d{4}-").test(message), "{message}");
        says_not_empty(there);
    });
}

#[test]
fn asks_again_in_the_same_thread_when_the_linked_daemon_serves_another_store_than_the_approved_one() {
    local(async {
        let _on = remote_on();
        let s = Linked::playing(vec![
            vec![list_runs("box")],
            vec![list_runs("box"), list_runs("all")],
            vec![list_runs("box")],
            done(),
        ])
        .await;
        s.talk.turn("box?").await;
        let first = s.talk.actions().await.remove(0);
        s.talk.approve(&first.id).await;
        // Same workspace, same enrollment and credential, another instance: a changed store.
        let approved = s.hop.target().clone();
        let other = OperatorTarget {
            instance_id: random_uuid(),
            ..approved.clone()
        };
        let (instance, own) = (other.instance_id.clone(), approved.instance_id.clone());
        s.hop.answer(async move |mut asked| {
            // The daemon behind this still knows itself by the old one, so requests name that again.
            if asked.params["target"]["instanceId"] == json!(instance) {
                asked.params["target"]["instanceId"] = json!(own);
            }
            let mut result = asked.forward().await?;
            if ["operator.discover", "operator.page"].contains(&&*asked.method) {
                result["target"]["instanceId"] = json!(instance);
            }
            Ok(result)
        });
        s.talk.turn("box again?").await;
        // The old approval reads nothing there: a new card names the store it serves now and the old one.
        assert_eq!(s.talk.answer(1)["waiting"], json!(true));
        let actions = s.talk.actions().await;
        let again = actions
            .iter()
            .find(|action| action.id != first.id)
            .expect("a second card");
        let mut args = json!({ "daemon": "box" });
        args[COORDINATOR_FIRST_USE_KEY] = json!({ "target": other, "replaces": approved });
        assert_includes(
            again,
            json!({ "tool": "list_runs", "daemon": "box", "status": "proposed", "args": args }),
        );
        // Until it is approved, a fan-out shows none of its rows either.
        let all = s.talk.answer(2);
        assert_eq!(groups(&all)[1], ("box", "not-approved", None));
        s.talk.approve(&again.id).await;
        s.talk.turn("and now?").await;
        assert_eq!(s.talk.answer(3)["result"]["target"], json!(other));
        assert_eq!(s.talk.actions().await.len(), 2);
    });
}

#[test]
fn does_not_propose_a_change_on_a_linked_daemon_whose_coordinator_credential_is_read_only() {
    local(async {
        let _on = remote_on();
        let s = Linked::playing(vec![vec![list_runs("box")], vec![cancel_there()], done()]).await;
        s.talk.turn("box?").await;
        s.approve_use().await;
        s.talk.turn("cancel run-gate on box").await;
        let answer = s.talk.answer(1);
        let (code, message) = error_of(&answer);
        assert_eq!(code, "AUTH_FORBIDDEN");
        assert!(message.contains("read-only there"), "{message}");
        assert_eq!(s.talk.actions().await.len(), 1);
        assert_eq!(s.hop.cancelled().await, []);
    });
}

#[test]
fn never_routes_an_answer_nor_to_a_daemon_it_does_not_link() {
    local(async {
        let _on = remote_on();
        let response = json!({ "daemon": "box", "runId": "run-gate", "inputId": "in_1", "answer": "yes" });
        let tries = vec![
            call("respond_to_approval", response),
            list_runs("elsewhere"),
            call("list_runs", json!({ "daemon": 7 })),
            call("list_steps", json!({ "daemon": "all" })),
            call("list_runs", json!({ "daemon": "all", "cursor": "c1" })),
        ];
        let s = Linked::playing(vec![tries, done()]).await;
        s.talk.turn("try things").await;
        let codes = [0, 1, 2, 3, 4].map(|n| error_of(&s.talk.answer(n)).0.to_owned());
        assert_eq!(
            codes,
            [
                "NOT_SUPPORTED",
                "NOT_SUPPORTED",
                "PROTOCOL_MESSAGE",
                "PROTOCOL_MESSAGE",
                "PROTOCOL_MESSAGE",
            ]
        );
        assert_eq!(s.talk.actions().await, []);
        assert_eq!(s.hop.count(), 0);
    });
}

#[test]
fn treats_daemon_here_as_this_daemon() {
    local(async {
        let _on = remote_on();
        let s = Linked::playing(vec![vec![list_runs("here")], done()]).await;
        s.talk.turn("here?").await;
        assert_eq!(s.talk.answer(0)["target"]["workspaceId"], json!(WORKSPACE));
        assert_eq!(s.hop.count(), 0);
    });
}

#[test]
fn gives_another_persons_thread_no_read_fan_out_card_or_list_of_the_link_and_sends_nothing() {
    local(async {
        let _on = remote_on();
        // `laptop` enrolled box; `desk`, who holds an owner credential here too, opens the thread.
        let turns = vec![vec![list_runs("box"), list_runs("all"), cancel_there()], done()];
        let s = Linked::over(asking(Service::playing(turns)), Person::Desk).await;
        s.talk.turn("what runs on the build box?").await;
        assert_eq!(error_of(&s.talk.answer(0)).0, "LINK_NOT_OWNED");
        let all = s.talk.answer(1);
        assert_eq!(
            groups(&all),
            [("here", "ok", None), ("box", "refused", Some("LINK_NOT_OWNED"))]
        );
        assert_lacks(&all["daemons"][1], "result");
        assert_eq!(error_of(&s.talk.answer(2)).0, "LINK_NOT_OWNED");
        // No card was proposed, so there is nothing to approve.
        assert_eq!(s.talk.actions().await, []);
        // The app's list of linked daemons shows them the link as not theirs, with nothing it said.
        let listed = s.talk.call("coordinator.daemons.list", json!({})).await.unwrap();
        let there = &listed["daemons"][1];
        assert_includes(
            there,
            json!({ "id": "box", "reachable": false, "problem": { "reason": "not-enrolled" } }),
        );
        assert_lacks(there, "target");
        assert_eq!(s.hop.count(), 0);
        assert_eq!(s.hop.cancelled().await, []);
    });
}

#[test]
fn fails_closed_for_a_link_enrolled_before_owners_were_recorded_even_for_the_person_who_enrolled_it() {
    local(async {
        let _on = remote_on();
        let s = Linked::playing(vec![vec![list_runs("box"), list_runs("all")], done()]).await;
        s.enrolled_by(None);
        s.talk.turn("box?").await;
        let answer = s.talk.answer(0);
        let (code, message) = error_of(&answer);
        assert_eq!(code, "LINK_OWNER_UNVERIFIED");
        assert!(message.contains("remote enroll box --coordinator"), "{message}");
        let all = s.talk.answer(1);
        assert_eq!(groups(&all)[1], ("box", "refused", Some("LINK_OWNER_UNVERIFIED")));
        assert_eq!(s.talk.actions().await, []);
        assert_eq!(s.hop.count(), 0);
    });
}

#[test]
fn stops_a_threads_approved_link_once_someone_else_enrolls_it() {
    local(async {
        let _on = remote_on();
        let s = Linked::playing(vec![
            vec![list_runs("box")],
            vec![list_runs("box")],
            vec![list_runs("box"), list_runs("all")],
            done(),
        ])
        .await;
        // The positive case: the owner asks, approves, and reads.
        s.talk.turn("box?").await;
        s.approve_use().await;
        s.talk.turn("box again?").await;
        assert_eq!(s.talk.answer(1)["daemon"], json!("box"));
        let opened = s.hop.count();
        // Then the link is enrolled again by another person (here: its record names them now).
        s.enrolled_by(Some("desk"));
        s.talk.turn("and now?").await;
        assert_eq!(error_of(&s.talk.answer(2)).0, "LINK_NOT_OWNED");
        let all = s.talk.answer(3);
        assert_eq!(groups(&all)[1], ("box", "refused", Some("LINK_NOT_OWNED")));
        assert_lacks(&all["daemons"][1], "result");
        assert_eq!(s.hop.count(), opened);
    });
}

#[test]
fn refuses_to_approve_a_first_use_card_once_the_link_is_no_longer_the_owners() {
    local(async {
        let _on = remote_on();
        let s = Linked::playing(vec![vec![list_runs("box")], done()]).await;
        s.talk.turn("box?").await;
        let actions = s.talk.actions().await;
        assert_includes(&actions[0], json!({ "status": "proposed", "daemon": "box" }));
        let approval = json!({
            "threadId": s.talk.thread,
            "actionId": actions[0].id,
            "decision": "approve",
            "argsDigest": actions[0].args_digest,
        });
        s.enrolled_by(Some("desk"));
        let opened = s.hop.count();
        let decided = s.talk.call("coordinator.actions.decide", approval.clone()).await;
        assert_eq!(refused(&decided).0, "AUTH_FORBIDDEN");
        assert_includes(&s.talk.actions().await[0], json!({ "status": "proposed" }));
        // Nor once the record names nobody.
        s.enrolled_by(None);
        let decided = s.talk.call("coordinator.actions.decide", approval).await;
        assert!(decided.is_err(), "{decided:?}");
        assert_eq!(s.hop.count(), opened);
    });
}
