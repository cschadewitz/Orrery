//! ACP agents share counters without losing entries or changing their commit boundary.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::Result;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, PromptOptions, TurnResult};
use orrery_js::json::parse;
use orrery_testkit::scripted_agent::ScriptedAgent;
use orrery_testkit::{TempWorkspace, local, until};
use serde_json::{Value, json};

use super::{asking_for, policy};
use crate::common::{Here, Turn, Waits, asks_wait, json_of, open, options, sleep, turn};

struct Fixture {
    root: TempWorkspace,
}

impl Fixture {
    fn new() -> Self {
        Fixture {
            root: TempWorkspace::new(),
        }
    }

    fn state_file(&self) -> PathBuf {
        self.root.join("absent-parent/state.json")
    }

    fn lock(&self) -> PathBuf {
        self.root.join("absent-parent/state.json.lock")
    }

    async fn open(&self, playbook: Value) -> Rc<dyn AgentSession> {
        self.open_asking(playbook).await.0
    }

    /// A session whose permission asks wait for the test.
    async fn open_asking(&self, playbook: Value) -> (Rc<dyn AgentSession>, Waits) {
        let state_file = Some(self.state_file());
        self.open_as(ScriptedAgent {
            state_file,
            ..ScriptedAgent::new(playbook)
        })
        .await
    }

    async fn open_as(&self, agent: ScriptedAgent) -> (Rc<dyn AgentSession>, Waits) {
        let agent = ScriptedAgent {
            permissions: policy("ask"),
            ..agent
        };
        let mut options = options(&Here::new(), agent.spec());
        options.cwd = self.root.path().to_str().unwrap().to_owned();
        let waits = asks_wait(&mut options);
        (open(options).await, waits)
    }

    fn output(&self, name: &str) -> String {
        self.root.join(&format!("{name}.md")).to_str().unwrap().to_owned()
    }

    fn contents(&self, name: &str) -> String {
        self.root.read(&format!("{name}.md"))
    }

    fn written(&self, name: &str) -> bool {
        self.root.join(&format!("{name}.md")).exists()
    }

    fn counts(&self) -> Value {
        parse(&self.root.read("absent-parent/state.json")).unwrap()["counts"].take()
    }

    /// Asks for each `(kind, file)`.
    fn prompt(&self, items: &[(&str, &str)]) -> String {
        let items: Vec<_> = items.iter().map(|(kind, name)| (*kind, self.output(name))).collect();
        asking_for(items.iter().map(|(kind, path)| (*kind, &**path)))
    }

    async fn ask(&self, session: &Rc<dyn AgentSession>, items: &[(&str, &str)]) -> Result<TurnResult> {
        session
            .prompt(self.prompt(items).into(), PromptOptions::default())
            .await
    }

    fn turn(&self, session: &Rc<dyn AgentSession>, items: &[(&str, &str)]) -> Turn {
        turn(session, &self.prompt(items), PromptOptions::default())
    }
}

/// True once `session` sends an update of this kind whose text has `text`.
fn hears(session: &Rc<dyn AgentSession>, kind: &'static str, text: &'static str) -> Rc<Cell<bool>> {
    let heard = Rc::new(Cell::new(false));
    let hears = heard.clone();
    let listening = session.on_update(Box::new(move |event| {
        let said = event.summary.text.as_deref().unwrap_or_default();
        if event.summary.kind == kind && said.contains(text) {
            hears.set(true);
        }
    }));
    // Until the session goes.
    std::mem::forget(listening);
    heard
}

fn sequence() -> Value {
    json!({ "kinds": { "test-report": [{ "content": "false:{n}" }, { "content": "true:{n}" }] } })
}

fn allow(waits: &Waits) {
    waits.borrow()[0].answer.resolve(Ok(Some("allow".to_owned())));
}

/// Permission requests are an actual awaited transport boundary after load/derive, so the first agent
/// holds an old snapshot while a separate one tries to commit.
fn serializes_an_awaited_turn_against_another_process(kind: &str) {
    local(async {
        let t = Fixture::new();
        let holding = json!({ "default": { "askPermission": true, "content": "holder:{n}" } });
        let (holder, gate) = t.open_asking(holding).await;
        let tester = t.open(sequence()).await;
        let first = t.turn(&holder, &[(kind, "holder")]);
        until(|| gate.borrow().len() == 1).await;
        let greeted = hears(&tester, "agent_message_chunk", "");
        let second = t.turn(&tester, &[("test-report", "test-1")]);
        until(|| greeted.get()).await;
        sleep(100).await;
        let settled_while_held = second.is_finished();
        allow(&gate);
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
        assert_eq!(t.contents("holder"), "holder:1");
        let other = kind == "review";
        assert_eq!(t.contents("test-1"), if other { "false:1" } else { "true:2" });
        t.ask(&tester, &[("test-report", "test-2")]).await.unwrap();
        assert_eq!(t.contents("test-2"), if other { "true:2" } else { "true:3" });
        let counts = if other {
            json!({ "review": 1, "test-report": 2 })
        } else {
            json!({ "test-report": 3 })
        };
        assert_eq!(t.counts(), counts);
        assert!(!settled_while_held);
        assert!(!t.lock().exists());
        holder.close().await.unwrap();
        tester.close().await.unwrap();
    });
}

#[test]
fn serializes_an_awaited_turn_of_another_kind_against_another_process() {
    serializes_an_awaited_turn_against_another_process("review");
}

#[test]
fn serializes_an_awaited_turn_of_the_same_kind_against_another_process() {
    serializes_an_awaited_turn_against_another_process("test-report");
}

#[test]
fn initializes_an_absent_state_directory_and_keeps_every_increment_across_eight_processes() {
    local(async {
        let t = Fixture::new();
        let mut turns = Vec::new();
        for i in 0..8 {
            let session = t.open(json!({ "default": { "content": "{n}", "delayMs": 30 } })).await;
            let kind = if i % 2 == 1 { "review" } else { "test-report" };
            turns.push((t.turn(&session, &[(kind, &i.to_string())]), session));
        }
        for (turn, session) in turns {
            turn.await.unwrap().unwrap();
            session.close().await.unwrap();
        }
        for parity in 0..2 {
            let mut numbers: Vec<_> = (0..4).map(|i| t.contents(&(i * 2 + parity).to_string())).collect();
            numbers.sort();
            assert_eq!(numbers, ["1", "2", "3", "4"]);
        }
        assert_eq!(t.counts(), json!({ "review": 4, "test-report": 4 }));
    });
}

#[test]
fn rolls_back_the_whole_prompts_counters_on_a_write_error_releases_the_lock_and_replays_the_entries() {
    local(async {
        let t = Fixture::new();
        let playbook = json!({ "default": { "content": "{kind}:{n}" } });
        let session = t.open(playbook.clone()).await;
        let written = t.output("written");
        // The root is a directory, which no file can replace.
        let prompt = asking_for([("spec", &*written), ("review", t.root.path().to_str().unwrap())]);
        session
            .prompt(prompt.into(), PromptOptions::default())
            .await
            .unwrap_err();
        assert_eq!(t.contents("written"), "spec:1");
        assert!(!t.state_file().exists());
        assert!(!t.lock().exists());
        let retry = t.open(playbook).await;
        t.ask(&retry, &[("spec", "retry"), ("review", "review")]).await.unwrap();
        assert_eq!(t.contents("retry"), "spec:1");
        assert_eq!(t.contents("review"), "review:1");
        assert_eq!(t.counts(), json!({ "spec": 1, "review": 1 }));
        session.close().await.unwrap();
        retry.close().await.unwrap();
    });
}

/// An option whose change says that the agent has begun to wait.
fn marker() -> Value {
    json!([{ "type": "boolean", "id": "marker", "name": "Marker", "currentValue": false }])
}

#[test]
fn leaves_an_entry_unconsumed_when_cancelled_before_its_write_and_releases_for_a_new_process() {
    local(async {
        let t = Fixture::new();
        let waiting = json!({ "delayMs": 5000, "setConfig": { "configId": "marker", "value": true } });
        let playbook = json!({ "configOptions": marker(), "default": waiting });
        let session = t.open(playbook).await;
        let sleeping = hears(&session, "config_option_update", "");
        let turn = t.turn(&session, &[("test-report", "cancelled")]);
        until(|| sleeping.get()).await;
        session.cancel().await.unwrap();
        assert_eq!(turn.await.unwrap().unwrap().stop_reason, StopReason::Cancelled);
        assert_eq!(t.counts(), json!({}));
        assert!(!t.written("cancelled"));
        let retry = t.open(sequence()).await;
        t.ask(&retry, &[("test-report", "retry")]).await.unwrap();
        assert_eq!(t.contents("retry"), "false:1");
        session.close().await.unwrap();
        retry.close().await.unwrap();
    });
}

#[test]
fn commits_earlier_entries_when_cancellation_skips_the_next_deliverable() {
    local(async {
        let t = Fixture::new();
        let waiting = json!({ "delayMs": 5000, "setConfig": { "configId": "marker", "value": true } });
        let session = t
            .open(json!({
                "configOptions": marker(),
                "kinds": { "review": [waiting] },
                "default": { "content": "{n}" },
            }))
            .await;
        let sleeping = hears(&session, "config_option_update", "");
        let turn = t.turn(&session, &[("spec", "spec"), ("review", "review")]);
        until(|| sleeping.get()).await;
        session.cancel().await.unwrap();
        assert_eq!(turn.await.unwrap().unwrap().stop_reason, StopReason::Cancelled);
        assert_eq!(t.counts(), json!({ "spec": 1 }));
        assert_eq!(t.contents("spec"), "1");
        assert!(!t.written("review"));
        session.close().await.unwrap();
    });
}

#[test]
fn honours_cancellation_received_while_waiting_for_another_processs_transaction() {
    local(async {
        let t = Fixture::new();
        let (holder, gate) = t.open_asking(json!({ "default": { "askPermission": true } })).await;
        let waiter = t.open(sequence()).await;
        let first = t.turn(&holder, &[("review", "holder")]);
        until(|| gate.borrow().len() == 1).await;
        let greeted = hears(&waiter, "agent_message_chunk", "");
        let second = t.turn(&waiter, &[("test-report", "waiter")]);
        until(|| greeted.get()).await;
        waiter.cancel().await.unwrap();
        allow(&gate);
        first.await.unwrap().unwrap();
        assert_eq!(second.await.unwrap().unwrap().stop_reason, StopReason::Cancelled);
        assert_eq!(t.counts(), json!({ "review": 1 }));
        assert!(!t.written("waiter"));
        holder.close().await.unwrap();
        waiter.close().await.unwrap();
    });
}

#[test]
fn still_consumes_skipped_denied_and_completed_entries_returning_cancelled() {
    local(async {
        let t = Fixture::new();
        let playbook = json!({
            "kinds": { "skipped": [{ "skip": true }], "denied": [{ "askPermission": true }] },
            "default": { "content": "{n}", "stopReason": "cancelled" },
        });
        let (session, asks) = t.open_asking(playbook).await;
        let turn = t.turn(
            &session,
            &[("skipped", "skip"), ("denied", "deny"), ("review", "review")],
        );
        until(|| asks.borrow().len() == 1).await;
        asks.borrow()[0].answer.resolve(Ok(Some("deny".to_owned())));
        assert_eq!(turn.await.unwrap().unwrap().stop_reason, StopReason::Cancelled);
        assert_eq!(t.counts(), json!({ "skipped": 1, "denied": 1, "review": 1 }));
        assert!(!t.written("skip") && !t.written("deny"));
        assert_eq!(t.contents("review"), "1");
        session.close().await.unwrap();
    });
}

#[test]
fn still_consumes_an_entry_when_cancellation_arrives_during_its_permission_response() {
    local(async {
        let t = Fixture::new();
        let (session, asks) = t.open_asking(json!({ "default": { "askPermission": true } })).await;
        let turn = t.turn(&session, &[("review", "review")]);
        until(|| asks.borrow().len() == 1).await;
        session.cancel().await.unwrap();
        turn.await.unwrap().unwrap();
        assert_eq!(t.counts(), json!({ "review": 1 }));
        assert!(!t.written("review"));
        assert!(!t.lock().exists());
        session.close().await.unwrap();
    });
}

#[test]
fn releases_on_a_failed_state_save_without_reserving_a_counter() {
    local(async {
        let t = Fixture::new();
        std::fs::create_dir_all(t.state_file()).unwrap();
        let session = t.open(json!({ "default": { "content": "{n}" } })).await;
        t.ask(&session, &[("review", "first")]).await.unwrap_err();
        assert_eq!(t.contents("first"), "1");
        assert!(!t.lock().exists());
        std::fs::remove_dir_all(t.state_file()).unwrap();
        t.ask(&session, &[("review", "retry")]).await.unwrap();
        assert_eq!(t.contents("retry"), "1");
        assert_eq!(t.counts(), json!({ "review": 1 }));
        session.close().await.unwrap();
    });
}

#[test]
fn recovers_the_lock_after_a_hung_holder_process_is_terminated() {
    local(async {
        let t = Fixture::new();
        let holder = t.open(json!({ "default": { "hang": true } })).await;
        let hanging = hears(&holder, "agent_message_chunk", "Hanging on");
        let turn = t.turn(&holder, &[("test-report", "hung")]);
        until(|| hanging.get()).await;
        assert!(t.lock().is_dir());
        holder.close().await.unwrap();
        turn.await.unwrap().unwrap_err();
        let retry = t.open(sequence()).await;
        let asked = t.ask(&retry, &[("test-report", "retry")]);
        tokio::time::timeout(Duration::from_secs(5), asked)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(t.contents("retry"), "false:1");
        assert_eq!(t.counts(), json!({ "test-report": 1 }));
        assert!(!t.lock().exists());
        retry.close().await.unwrap();
    });
}

#[test]
fn starts_again_with_every_prompt_without_a_state_file() {
    local(async {
        let t = Fixture::new();
        let (session, _) = t.open_as(ScriptedAgent::new(sequence())).await;
        t.ask(&session, &[("test-report", "first")]).await.unwrap();
        t.ask(&session, &[("test-report", "second")]).await.unwrap();
        assert_eq!(t.contents("first"), "false:1");
        assert_eq!(t.contents("second"), "false:1");
        assert!(!t.state_file().exists());
        session.close().await.unwrap();
    });
}

#[test]
fn does_not_create_state_or_locks_for_a_prompt_without_deliverables() {
    local(async {
        let t = Fixture::new();
        let session = t.open(sequence()).await;
        let turn = session
            .prompt("No deliverables here.".into(), PromptOptions::default())
            .await;
        assert_eq!(json_of(&turn.unwrap().stop_reason), "end_turn");
        assert!(!t.state_file().exists());
        assert!(!t.lock().exists());
        session.close().await.unwrap();
    });
}

/// As remote-files.spec.ts of the app has an agent hand in a picture.
#[test]
fn hands_in_a_file_that_is_not_text_as_it_is() {
    local(async {
        let t = Fixture::new();
        let picture = [0x89, b'P', b'N', b'G', 0xff, 0x00, b'\r', b'\n'];
        std::fs::write(t.root.join("picture.png"), picture).unwrap();
        let entry = json!({ "file": "picture.png", "content": "not this" });
        let session = t.open(json!({ "kinds": { "screenshot": [entry] } })).await;
        let said = hears(&session, "agent_message_chunk", "Wrote screenshot (8 bytes) to ");
        t.ask(&session, &[("screenshot", "made")]).await.unwrap();
        assert_eq!(std::fs::read(t.output("made")).unwrap(), picture);
        assert!(said.get());
    });
}
