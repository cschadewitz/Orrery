//! `peers.steer` (#1854, protocol 2.103): an operator's guidance into a step's running turn, through
//! the engine's live delivery the daemon is handed. Listed only with the flag on, a peer source and
//! control; `runs.control` on the run, audited as a mutation; a run the caller cannot see is
//! `RUN_NOT_FOUND`. From packages/daemon/test/peers-steer-1854.test.ts. Synthetic credentials and
//! ids only.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{Json, json};
use orrery_js::json::{stringify, to_value};
use orrery_model::features::only_features;
use orrery_protocol::generated::peers::PEERS_STEER_METHOD;
use orrery_protocol::{PeersSteerResult, PeersSteerResultOutcome};
use orrery_schema::Parse;
use orrery_testkit::assert_includes;
use orrery_ui::peers_methods::PeerSteer;
use pretty_assertions::assert_eq;

use crate::peer_support::{peer_service, with_the_flag};
use crate::support::{Daemon, Models, World};

struct Setup {
    daemon: Daemon,
    bot: String,
    reader: String,
    /// The params and the principal of each guidance the engine was handed.
    seen: Rc<RefCell<Vec<(Json, String)>>>,
    audit: Rc<MemoryAuditSink>,
}

async fn setup(control: bool, steer: bool) -> Setup {
    let world = World::new();
    world.created("run-mine", None).await;
    world.created("run-other", None).await;
    world.ownership.record("run-mine", "bot").unwrap();
    world.ownership.record("run-other", "eve").unwrap();
    let bot = world.issue("bot", PresetName::Client).await.token;
    let reader = world.granted("reader", &[Permission::RunsRead]).await.token;
    let seen = Rc::new(RefCell::new(Vec::new()));
    let told = seen.clone();
    let deliver: PeerSteer = Rc::new(move |params, principal_id| {
        told.borrow_mut().push((to_value(&params), principal_id));
        Box::pin(async { Ok(PeersSteerResult::new(PeersSteerResultOutcome::Steered)) })
    });
    let daemon = world.serve(Models {
        control,
        peers: Some(Rc::new(peer_service())),
        steer: steer.then_some(deliver),
        ..Models::default()
    });
    Setup {
        daemon: daemon.await,
        bot,
        reader,
        seen,
        audit: world.audit.clone(),
    }
}

impl Setup {
    async fn steer(&self, token: &str, run_id: &str, step_run_id: &str, text: &str) -> Json {
        let params = json!({ "runId": run_id, "stepRunId": step_run_id, "text": text });
        self.daemon.call(token, PEERS_STEER_METHOD, params).await
    }

    async fn is_listed(&self) -> bool {
        let methods = self.daemon.methods(&self.bot).await;
        methods.iter().any(|method| method == PEERS_STEER_METHOD)
    }
}

// describe("peers.steer (2.103)")

#[test]
fn is_listed_with_control_and_the_engines_live_delivery_and_goes_to_it_as_the_caller() {
    with_the_flag(async {
        let t = setup(true, true).await;
        assert!(t.is_listed().await);
        let answer = t.steer(&t.bot, "run-mine", "step-1", "check the tests").await;
        assert_eq!(answer["ok"], true, "{answer}");
        let result = PeersSteerResult::parse(&answer["result"]).unwrap();
        assert_eq!(result, PeersSteerResult::new(PeersSteerResultOutcome::Steered));
        let params = json!({ "runId": "run-mine", "stepRunId": "step-1", "text": "check the tests" });
        assert_eq!(*t.seen.borrow(), [(params, "bot".to_owned())]);
        // Audited as a mutation, without the text.
        let records = to_value(&*t.audit.records.borrow());
        let mut steered =
            (records.as_array().unwrap().iter()).filter(|record| record["operation"] == PEERS_STEER_METHOD);
        assert_includes(
            steered.next().unwrap(),
            json!({ "outcome": "succeeded", "target": { "runId": "run-mine" } }),
        );
        assert!(!stringify(&records).contains("check the tests"));
    });
}

#[test]
fn hides_a_run_the_caller_cannot_see_and_refuses_one_it_may_only_read() {
    with_the_flag(async {
        let t = setup(true, true).await;
        let hidden = t.steer(&t.bot, "run-other", "s", "x").await;
        assert_eq!(hidden["error"]["code"], "RUN_NOT_FOUND");
        let reader = t.steer(&t.reader, "run-mine", "s", "x").await;
        assert_eq!(reader["ok"], false);
        assert_eq!(*t.seen.borrow(), []);
    });
}

#[test]
fn refuses_empty_or_oversized_guidance_before_it_reaches_the_engine() {
    with_the_flag(async {
        let t = setup(true, true).await;
        for text in ["", &"x".repeat(16_385)] {
            let refused = t.steer(&t.bot, "run-mine", "s", text).await;
            assert_eq!(refused["ok"], false);
        }
        assert_eq!(*t.seen.borrow(), []);
    });
}

#[test]
fn is_not_served_read_only_without_the_engines_delivery_or_with_the_flag_off() {
    with_the_flag(async {
        for (control, steer) in [(false, true), (true, false)] {
            assert!(!setup(control, steer).await.is_listed().await);
        }
        let _off = only_features(&[]);
        assert!(!setup(true, true).await.is_listed().await);
    });
}
