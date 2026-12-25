//! `packages/daemon/test/dashboard-browser-restricted-2009.test.ts`: the reads opened to a browser session
//! and its event stream, for restricted principals, through the cookie path a page uses.
//!
//! The visible runs' waiting steps name hidden runs as their children, each with an open gate of its own,
//! and an agent is at work on one of them. Each test reads as an unrestricted principal too, so the
//! fixture is shown to hold what the restricted reply must not.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use bytes::Bytes;
use http::Request;
use http_body_util::{BodyExt, Empty};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::{Json, json};
use orrery_dashboard::dashboard::events::EVENT_STREAM_OPEN;
use orrery_dashboard::dashboard::invalidations::DASHBOARD_WATCH_LIMITS;
use orrery_js::json::{parse, stringify};
use orrery_model::HumanInputRequest;
use orrery_protocol::{DASHBOARD_EVENTS_PATH, DASHBOARD_INVALIDATED, DASHBOARD_INVALIDATED_PARAMS_SCHEMA};
use orrery_testkit::{assert_includes, until};
use pretty_assertions::assert_eq;
use tokio::net::TcpStream;
use tokio::time::sleep;

use super::reads_fixture::{Boot, HOST, Live, canary, column, fits, forbidden, ok, rows, spawn_failed, text};
use super::{Browser, flag_on};
use crate::harness::scope;
use crate::support::run;

/// The open gate of a run, which names the run.
type Gate = HumanInputRequest;

struct Site {
    live: Live,
    owner: String,
    viewer: String,
    /// Restricted by ownership: alice's runs only, and nothing but `runs.read` (no `agents.read`).
    reader: String,
    /// Restricted by workflow: its own runs of `gated`, and none of `secret`, even one it owns.
    narrow: String,
    alices: Gate,
    bobs: Gate,
    narrows: Gate,
    /// The narrowed client's by ownership, but of a workflow its scope leaves out.
    secret: Gate,
    /// Nobody's: the run a command line left.
    legacy: Gate,
}

impl std::ops::Deref for Site {
    type Target = Live;
    fn deref(&self) -> &Live {
        &self.live
    }
}

async fn site() -> Site {
    let live = Live::start(Boot {
        browser: true,
        ..Boot::default()
    })
    .await;
    let owner = live.issue("owner", PresetName::Owner).await;
    let viewer = live.issue("viewer", PresetName::Viewer).await;
    let alice = live.issue("alice", PresetName::Client).await;
    let bob = live.issue("bob", PresetName::Client).await;
    let reader = live.grant("alice", &[Permission::RunsRead], RunScope::Owned).await;
    let gated_only = IssueOptions {
        preset: Some(PresetName::Client),
        scope: Some(scope(Some(&["gated"]))),
        ..IssueOptions::default()
    };
    let narrow = live.issue_with("narrow", gated_only).await;

    let alices = live.gate(&live.launch(&alice, "gated").await).await;
    let bobs = live.gate(&live.launch(&bob, "gated").await).await;
    let narrows = live.gate(&live.launch(&narrow, "gated").await).await;
    let secret = live.gate(&live.left("secret").await).await;
    live.kept.ownership.record(&secret.run_id, "narrow").unwrap();
    live.kept.ownership.flush(&secret.run_id).await.unwrap();
    let legacy = live.gate(&live.left("other").await).await;

    // A run's attention walks its children's open asks, so each hidden child's gate is one the read must
    // leave out.
    for (parent, child) in [(&alices, &bobs), (&alices, &legacy), (&narrows, &secret)] {
        let spawned = json!({ "stepRunId": parent.step_run_id, "childRunId": child.run_id });
        live.append("child.spawned", &parent.run_id, spawned).await;
    }
    // The hidden agent at work on bob's run, as an agent step records it.
    let session = json!({
        "stepRunId": bobs.step_run_id,
        "sessionId": canary::OUTPUT,
        "agentId": "builder",
        "hostId": HOST,
        "cwd": "/tmp",
    });
    live.append("agent.session.opened", &bobs.run_id, session).await;
    live.health().record_handshake("builder", 12);
    Site {
        live,
        owner,
        viewer,
        reader,
        narrow,
        alices,
        bobs,
        narrows,
        secret,
        legacy,
    }
}

impl Site {
    async fn sign_in(&self, token: &str) -> Browser {
        Browser::signed_in(&self.daemon, token).await
    }

    /// Each restricted token, and the one run it sees.
    fn restricted(&self) -> [(&str, &Gate); 2] {
        [(&self.reader, &self.alices), (&self.narrow, &self.narrows)]
    }

    /// `text` has none of what a caller that sees only `own` may not be told: the other runs, their
    /// gates, and any prompt.
    #[track_caller]
    fn hides(&self, text: &str, own: &Gate) {
        let all = [&self.alices, &self.bobs, &self.narrows, &self.secret, &self.legacy];
        let others = all.into_iter().filter(|run| run.run_id != own.run_id);
        let named = others.flat_map(|run| [run.run_id.as_str(), run.id.as_str()]);
        for hidden in named.chain([canary::QUESTION, canary::OPTION]) {
            assert!(!text.contains(hidden), "{hidden} is in {text}");
        }
    }
}

/// The data of `dashboard.<kind>` as the page reads it, and the whole reply as text.
async fn read(browser: &Browser, kind: &str, params: Json) -> (Json, String) {
    let reply = browser.rpc(&format!("dashboard.{kind}"), params).await;
    assert_eq!(reply["ok"], true, "{reply}");
    fits(kind, &reply["result"]);
    (reply["result"]["data"].clone(), stringify(&reply))
}

#[test]
fn a_run_read_leaves_out_the_hidden_children_their_gates_and_every_prompt() {
    run(async {
        let _flag = flag_on();
        let h = site().await;
        let of = |waiting: &Gate| json!({ "runId": waiting.run_id });
        // An unrestricted session does reach the hidden children's gates.
        let (seen, _) = read(&h.sign_in(&h.owner).await, "run", of(&h.alices)).await;
        let mut asks = column(rows(ok(&seen["attention"])), "requestId");
        asks.sort_by(|a, b| text(a).cmp(text(b)));
        let mut gates = [&h.alices, &h.bobs, &h.legacy].map(|run| run.id.as_str());
        gates.sort_unstable();
        assert_eq!(asks, gates);

        for (token, own) in h.restricted() {
            let (data, reply) = read(&h.sign_in(token).await, "run", of(own)).await;
            assert_eq!(ok(&data["run"])["runId"], own.run_id.as_str());
            let ask = json!({ "runId": own.run_id, "requestId": own.id });
            assert_includes(
                ok(&data["attention"]),
                json!({ "completeness": "complete", "items": [ask] }),
            );
            h.hides(&reply, own);
        }
        // Asked for by its id, a hidden child is a run that does not exist.
        for (token, hidden) in [(&h.reader, &h.bobs), (&h.reader, &h.legacy), (&h.narrow, &h.secret)] {
            let browser = h.sign_in(token).await;
            let refusal = async |run_id: &str| {
                let reply = browser.rpc("dashboard.run", json!({ "runId": run_id })).await;
                assert_eq!(reply["error"]["code"], "RUN_NOT_FOUND");
                stringify(&reply).replace(run_id, "<id>")
            };
            assert_eq!(refusal(&hidden.run_id).await, refusal("run_synthetic_missing").await);
        }
        h.close().await;
    });
}

#[test]
fn the_attention_list_is_the_sessions_own_gate_and_the_waiting_count_of_its_own() {
    run(async {
        let _flag = flag_on();
        let h = site().await;
        for (token, own) in h.restricted() {
            let (data, reply) = read(&h.sign_in(token).await, "attention", json!({ "limit": 50 })).await;
            let ask = json!({ "runId": own.run_id, "requestId": own.id });
            assert_includes(ok(&data["attention"]), json!({ "waiting": 1, "items": [ask] }));
            h.hides(&reply, own);
        }
        // The same page for a session that sees everything has all five.
        let (data, _) = read(&h.sign_in(&h.owner).await, "attention", json!({ "limit": 50 })).await;
        assert_eq!(ok(&data["attention"])["waiting"], 5);
        h.close().await;
    });
}

#[test]
fn without_agents_read_no_agent_or_host_is_named_and_no_live_session_on_a_hidden_run() {
    run(async {
        let _flag = flag_on();
        let h = site().await;
        let (seen, reply) = read(&h.sign_in(&h.viewer).await, "agents", json!({})).await;
        ok(&seen["agents"]);
        assert!(reply.contains("Builder") && reply.contains(HOST));
        assert_eq!(
            column(rows(ok(&seen["liveSessions"])), "runId"),
            [h.bobs.run_id.as_str()]
        );

        let alice = h.sign_in(&h.reader).await;
        let (data, reply) = read(&alice, "agents", json!({})).await;
        assert_eq!(data["agents"], forbidden());
        // Its own runs have no agent at work: nothing to show, and nothing of bob's.
        let none = json!({ "items": [], "completeness": "complete" });
        assert_eq!(*ok(&data["liveSessions"]), none);
        for hidden in [
            "Builder",
            "builder",
            "reviewer",
            "spare",
            HOST,
            canary::OUTPUT,
            &h.bobs.run_id,
        ] {
            assert!(!reply.contains(hidden), "{hidden} is in {reply}");
        }
        // Nor does its run read name a host, which only `agents.read` would tell it.
        let (_, reply) = read(&alice, "run", json!({ "runId": h.alices.run_id })).await;
        assert!(!reply.contains(HOST));
        h.close().await;
    });
}

// ---------------------------------------------------------------- the event stream

/// An open event stream, read as it arrives.
struct Stream {
    text: RefCell<String>,
    ended: Cell<bool>,
}

impl Stream {
    async fn open(h: &Site, token: &str) -> Rc<Stream> {
        let cookie = h.sign_in(token).await.cookie.unwrap();
        let connection = TcpStream::connect((h.daemon.host.as_str(), h.daemon.port))
            .await
            .unwrap();
        let (mut sender, connection) = http1::handshake(TokioIo::new(connection)).await.unwrap();
        tokio::task::spawn_local(connection);
        let request = Request::get(DASHBOARD_EVENTS_PATH)
            .header("host", format!("{}:{}", h.daemon.host, h.daemon.port))
            .header("sec-fetch-site", "same-origin")
            .header("x-orrery-dashboard", "1")
            .header("cookie", cookie)
            .body(Empty::<Bytes>::new())
            .unwrap();
        let answer = sender.send_request(request).await.unwrap();
        assert_eq!(answer.status(), 200);
        let stream = Rc::new(Stream {
            text: RefCell::default(),
            ended: Cell::new(false),
        });
        let (mut body, reading) = (answer.into_body(), stream.clone());
        tokio::task::spawn_local(async move {
            // The connection stays open for as long as somebody reads.
            let _sender = sender;
            while let Some(Ok(frame)) = body.frame().await {
                let data = frame.into_data().unwrap();
                reading.text.borrow_mut().push_str(std::str::from_utf8(&data).unwrap());
            }
            reading.ended.set(true);
        });
        until(|| stream.text.borrow().starts_with(EVENT_STREAM_OPEN)).await;
        stream
    }

    /// Every event so far. A comment is none.
    fn events(&self) -> Vec<Json> {
        let text = self.text.borrow();
        let (whole, _) = text.rsplit_once("\n\n").unwrap();
        let frames = whole.split("\n\n").filter(|frame| !frame.starts_with(':'));
        let params = frames.map(|frame| {
            let data = frame.strip_prefix(&format!("event: {DASHBOARD_INVALIDATED}\ndata: "));
            parse(data.expect("an invalidation")).unwrap()
        });
        params
            .inspect(|params| assert!(DASHBOARD_INVALIDATED_PARAMS_SCHEMA.accepts(params), "{params}"))
            .collect()
    }

    fn told_of(&self, run_id: &str) -> bool {
        let named = |params: &Json| params["collection"] == "runs" && params["runId"] == run_id;
        self.events().iter().any(named)
    }
}

#[test]
fn a_restricted_stream_hears_nothing_while_hidden_runs_change_and_then_its_own_run() {
    run(async {
        let _flag = flag_on();
        let h = site().await;
        let owner = Stream::open(&h, &h.owner).await;
        let alice = Stream::open(&h, &h.reader).await;
        let narrow = Stream::open(&h, &h.narrow).await;
        let pause = async |run: &Gate| h.append("run.paused", &run.run_id, json!({ "reason": "manual" })).await;

        // Hidden from both: more new runs than one watch holds, changes to the hidden runs, and an agent's
        // health, which neither may read.
        let count = DASHBOARD_WATCH_LIMITS.max_pending_runs + 64;
        let burst: Vec<String> = (0..count)
            .map(|index| format!("run_synthetic_hidden_{index}"))
            .collect();
        for (index, run_id) in burst.iter().enumerate() {
            let created = json!({
                "workflowId": if index % 2 == 0 { "other" } else { "secret" },
                "workflowVersion": "1",
                "workspace": { "hostId": "local", "cwd": "/tmp" },
                "vars": {},
            });
            h.append("run.created", run_id, created).await;
        }
        for hidden in [&h.bobs, &h.legacy, &h.secret] {
            pause(hidden).await;
        }
        h.health().record_failure("builder", &spawn_failed());

        // The burst was there to be heard: the unrestricted stream hears a hidden run, or is ended by the
        // burst with `overflow`, which is the most a stream that sees everything can be told.
        until(|| {
            let overflowed = owner.events().iter().any(|params| params["collection"] == "session");
            overflowed || owner.told_of(&h.bobs.run_id)
        })
        .await;
        // Past a coalescing interval and many revalidations: the restricted streams are still open and
        // have been told nothing.
        sleep(Duration::from_millis(1_500)).await;
        for one in [&alice, &narrow] {
            assert!(!one.ended.get());
            assert_eq!(one.events(), [Json::Null; 0]);
        }

        // Each one's own run still reaches it, by id, and nothing else came with it.
        let seq = pause(&h.alices).await;
        pause(&h.narrows).await;
        until(|| alice.told_of(&h.alices.run_id) && narrow.told_of(&h.narrows.run_id)).await;
        sleep(Duration::from_millis(1_200)).await;
        let named = json!({ "collection": "runs", "runId": h.alices.run_id, "seq": seq, "reason": "changed" });
        assert!(alice.events().contains(&named), "{:?}", alice.events());
        for (one, own) in [(&alice, &h.alices), (&narrow, &h.narrows)] {
            assert!(!one.ended.get());
            for params in one.events() {
                assert!(params["collection"] != "session" && params["collection"] != "agents");
                assert!(params["runId"].is_null() || params["runId"] == own.run_id.as_str());
            }
            let told = one.text.borrow();
            h.hides(&told, own);
            for hidden in ["run_synthetic_hidden_", "builder"] {
                assert!(!told.contains(hidden), "{hidden} is in {told}");
            }
        }
        h.close().await;
    });
}
