//! Claude Code's offer to retry a refused turn on its fallback model (`onUserDialog`, kind
//! `refusal_fallback_prompt`, #1135): Orrery turns Claude Code's unasked switch off, declares the offer only with
//! somebody to ask, shows it only from the session's model to another model it offers, and retries only on a
//! person's pick of "retry"; then the session follows Claude onto the fallback model and says so. Any other
//! answer, none, an offer Orrery cannot show, or another dialog kind is `cancelled`, and a retry nobody picked
//! stops the session. From packages/agents/test/claude-sdk-refusal-fallback-1135.test.ts.
//!
//! The stand-in's `refuse` script refuses and makes the offer as Claude Code does.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Result, json};
use orrery_claude::refusal_fallback::{
    ClaudeSdkFallbackOfferSetting,
    ClaudeSdkFallbackOfferState::{self, AskFirst, Off, On},
    claude_refusal_settings, refusal_fallback_form,
};
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::acp::{Notice, SessionUpdate, StopReason};
use orrery_contracts::agents::{AboutElicitation, AgentSession, ElicitationAnswer, ElicitationForm};
use orrery_js::json::to_value;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::judging::Seen;
use crate::stand::{Heard, Stand, current, failure, stand, turn};
use crate::support::agent;

/// Whoever answers a form; `None` when nobody does.
type Person = fn(&ElicitationForm) -> Option<ElicitationAnswer>;

/// The agent's retry-offer setting in memory, with what a person answered to the first-occurrence question.
struct Setting {
    state: Cell<ClaudeSdkFallbackOfferState>,
    answers: RefCell<Vec<bool>>,
}

#[async_trait(?Send)]
impl ClaudeSdkFallbackOfferSetting for Setting {
    async fn state(&self) -> Result<ClaudeSdkFallbackOfferState> {
        Ok(self.state.get())
    }

    async fn answered(&self, enabled: bool) -> Result<()> {
        self.answers.borrow_mut().push(enabled);
        self.state.set(if enabled { On } else { Off });
        Ok(())
    }
}

type Asked = Rc<RefCell<Vec<(ElicitationForm, AboutElicitation)>>>;

struct Opened {
    session: Rc<dyn AgentSession>,
    asked: Asked,
    seen: Rc<Seen>,
    setting: Rc<Setting>,
}

/// One turn's last words, which the stand-in writes as JSON, and its notice.
struct Turned {
    reply: Value,
    notice: Option<Notice>,
}

/// A session whose agent's retry offers are `offers`, with `person` to ask.
async fn open_with(
    s: &Stand,
    env: &[(&str, &str)],
    person: Option<Person>,
    offers: ClaudeSdkFallbackOfferState,
    change: impl FnOnce(&mut ClaudeSdkSessionOptions),
) -> Opened {
    let (asked, seen) = (Asked::default(), Rc::new(Seen::default()));
    let setting = Rc::new(Setting {
        state: Cell::new(offers),
        answers: RefCell::default(),
    });
    let session = s.open_with(env, |o| {
        o.on_permission = seen.log();
        o.model_fallback_offer = Some(setting.clone());
        if let Some(person) = person {
            let asked = asked.clone();
            o.ask_elicitation = Some(Rc::new(move |form, _, about| {
                let answer = person(&form);
                asked.borrow_mut().push((form, about));
                Box::pin(async { Ok(answer) })
            }));
        }
        change(o);
    });
    Opened {
        session: session.await,
        asked,
        seen,
        setting,
    }
}

async fn open(s: &Stand, person: Person) -> Opened {
    open_with(s, &[], Some(person), On, |_| {}).await
}

impl Opened {
    async fn turn(&self, prompt: &str) -> Turned {
        let heard = Heard::of(&self.session);
        turn(&self.session, prompt).await.unwrap();
        let mut notices = heard.events().into_iter().filter_map(|event| match event.raw {
            SessionUpdate::Notice(notice) => Some(notice),
            _ => None,
        });
        Turned {
            reply: heard.last_json(),
            notice: notices.next(),
        }
    }

    /// The model the session says it runs on.
    fn model(&self) -> String {
        let options = self.session.config_options();
        let model = options.iter().find(|option| option.id() == "model");
        current(model.expect("a model option")).to_owned()
    }

    fn asks(&self) -> usize {
        self.asked.borrow().len()
    }

    /// Whether each form was the first-occurrence question.
    fn opt_ins(&self) -> Vec<bool> {
        self.asked.borrow().iter().map(|(form, _)| is_opt_in(form)).collect()
    }

    #[track_caller]
    fn decided(&self, decision: &str) {
        let decisions = self.seen.decisions();
        assert!(
            decisions.iter().any(|made| made == decision),
            "no {decision} in {decisions:?}"
        );
    }

    /// Claude Code retries where nobody approved it: the turn fails and the session stops, on the model it had.
    async fn is_stopped_by(&self, prompt: &str) {
        let failed = failure(turn(&self.session, prompt).await);
        assert!(failed.message().contains("nobody approved"), "{failed:?}");
        assert_eq!(self.model(), "default");
        failure(turn(&self.session, "hello").await);
    }
}

fn pick(choice: &str) -> Option<ElicitationAnswer> {
    Some(ElicitationAnswer::Accept {
        content: IndexMap::from([("choice".to_owned(), choice.into())]),
    })
}

fn retry(_: &ElicitationForm) -> Option<ElicitationAnswer> {
    pick("retry_fallback")
}

/// Whether a form is the first-occurrence question about turning retry offers on.
fn is_opt_in(form: &ElicitationForm) -> bool {
    let first = &to_value(form)["fields"][0];
    let options = first["options"].as_array();
    first["kind"] == "choice" && options.is_some_and(|options| options.iter().any(|o| o["value"] == "turn_on"))
}

#[test]
fn asks_a_person_retries_on_their_pick_and_follows_claude_onto_the_fallback_model() {
    stand(async |s| {
        let opened = open(s, retry).await;
        assert_eq!(opened.model(), "default");
        let Turned { reply, notice } = opened.turn("refuse").await;
        assert_eq!(
            reply,
            json!({
                "declared": ["refusal_fallback_prompt"],
                "answer": { "behavior": "completed", "result": "retry_fallback" },
                "retried": true,
            })
        );
        assert_eq!(opened.asks(), 1);
        let (form, about) = opened.asked.borrow()[0].clone();
        assert_eq!(
            to_value(&form),
            json!({
                "message": "Claude's model (default) declined this turn. Claude Code can retry the turn on sonnet, \
                            and the session then stays on sonnet.",
                "fields": [{
                    "key": "choice",
                    "kind": "choice",
                    "required": true,
                    "options": [
                        { "value": "retry_fallback", "label": "Retry on sonnet" },
                        { "value": "stop", "label": "Don't retry", "description": "The turn ends with the refusal." },
                    ],
                }],
            })
        );
        assert_eq!((about.tool_call_id, about.judged), (None, None));
        opened.decided("fallback:retry");
        assert_includes(
            &notice,
            json!({
                "title": "Claude retried on sonnet",
                "_meta": { "orrery": { "modelFallback": { "from": "default", "to": "sonnet", "scope": "session" } } },
            }),
        );
        assert_eq!(opened.model(), "sonnet");
    });
}

#[test]
fn asks_once_whether_to_turn_retry_offers_on_at_the_settings_default_and_on_yes_shows_the_offer() {
    stand(async |s| {
        let person: Person = |form| if is_opt_in(form) { pick("turn_on") } else { retry(form) };
        let opened = open_with(s, &[], Some(person), AskFirst, |_| {}).await;
        let answer = json!({ "behavior": "completed", "result": "retry_fallback" });
        assert_includes(
            &opened.turn("refuse").await.reply,
            json!({ "answer": answer, "retried": true }),
        );
        assert_eq!(opened.opt_ins(), [true, false]);
        let message = opened.asked.borrow()[0].0.message.clone();
        assert!(message.contains("Retry offers are off for claude-sdk"), "{message}");
        assert_eq!(*opened.setting.answers.borrow(), [true]);
        opened.decided("fallback:opt-in-on");
        opened.decided("fallback:retry");
        assert_eq!(opened.model(), "sonnet");
    });
}

/// The turn ended with the refusal: the offer was cancelled and nothing was retried.
#[track_caller]
fn refused(turned: &Turned) {
    assert_includes(
        &turned.reply,
        json!({ "answer": { "behavior": "cancelled" }, "retried": false }),
    );
}

#[test]
fn keeps_retry_offers_off_on_a_no_remembers_it_and_ends_the_turn_with_the_refusal() {
    stand(async |s| {
        let person: Person = |form| if is_opt_in(form) { pick("keep_off") } else { retry(form) };
        let opened = open_with(s, &[], Some(person), AskFirst, |_| {}).await;
        refused(&opened.turn("refuse").await);
        assert_eq!(opened.opt_ins(), [true]);
        assert_eq!(*opened.setting.answers.borrow(), [false]);
        opened.decided("fallback:opt-in-off");
        opened.decided("fallback:off");
        // Asked once: the next flagged turn ends with the refusal, nobody asked.
        refused(&opened.turn("refuse").await);
        assert_eq!(opened.asks(), 1);
        assert_eq!(opened.model(), "default");
    });
}

#[test]
fn remembers_nothing_when_nobody_answers_the_first_occurrence_question_so_it_can_come_again() {
    stand(async |s| {
        let person: Person = |form| if is_opt_in(form) { None } else { retry(form) };
        let opened = open_with(s, &[], Some(person), AskFirst, |_| {}).await;
        refused(&opened.turn("refuse").await);
        assert!(opened.setting.answers.borrow().is_empty());
        opened.decided("fallback:opt-in-unanswered");
        opened.turn("refuse").await;
        assert_eq!(opened.opt_ins(), [true, true]);
    });
}

#[test]
fn with_the_setting_off_declares_no_offers_and_asks_nobody_so_a_flagged_turn_ends_with_the_refusal() {
    stand(async |s| {
        let opened = open_with(s, &[], Some(retry), Off, |_| {}).await;
        let ended = turn(&opened.session, "refuse").await.unwrap();
        assert_eq!(ended.stop_reason, StopReason::Refusal);
        assert_eq!(opened.asks(), 0);
        assert_eq!(opened.model(), "default");
    });
}

#[test]
fn without_a_setting_at_all_takes_no_offer_and_a_flagged_turn_ends_with_the_refusal() {
    stand(async |s| {
        let opened = open_with(s, &[], Some(retry), On, |o| o.model_fallback_offer = None).await;
        let reply = opened.turn("refuse").await.reply;
        assert_includes(&reply, json!({ "declared": [], "retried": false }));
        assert_eq!(opened.asks(), 0);
    });
}

#[test]
fn keeps_the_sessions_model_when_only_part_of_the_work_fell_back() {
    stand(async |s| {
        let opened = open(s, retry).await;
        assert_includes(
            &opened.turn("refuse local").await.notice,
            json!({ "_meta": { "orrery": { "modelFallback": { "scope": "local" } } } }),
        );
        assert_eq!(opened.model(), "default");
    });
}

#[test]
fn shows_what_claude_code_says_about_the_refusal_and_ties_the_offer_to_its_tool_call() {
    stand(async |s| {
        let env = [("STAND_IN_DIALOG_TOOL", "toolu_9")];
        let opened = open_with(s, &env, Some(retry), On, |_| {}).await;
        let offer = json!({
            "originalModel": "default",
            "fallbackModel": "sonnet",
            "guidanceText": "Try rephrasing.",
            "servedNotice": { "text": "This request was declined.\u{7}" },
        });
        opened.turn(&format!("refuse {offer}")).await;
        let (form, about) = opened.asked.borrow()[0].clone();
        assert_eq!(
            form.message,
            "Claude's model (default) declined this turn. Claude Code can retry the turn on sonnet, and the session \
             then stays on sonnet.\n\nTry rephrasing.\n\nThis request was declined."
        );
        assert_eq!((about.tool_call_id.as_deref(), about.judged), (Some("toolu_9"), None));
    });
}

#[test]
fn cancels_on_a_pick_of_dont_retry_a_decline_or_no_answer_and_the_model_stays() {
    let answers: [(Person, &str); 3] = [
        (|_| pick("stop"), "fallback:stop"),
        (|_| Some(ElicitationAnswer::Decline), "fallback:decline"),
        (|_| None, "fallback:unanswered"),
    ];
    stand(async |s| {
        for (person, decision) in answers {
            let opened = open(s, person).await;
            let Turned { reply, notice } = opened.turn("refuse").await;
            assert_eq!(reply["answer"], json!({ "behavior": "cancelled" }));
            opened.decided(decision);
            assert_eq!(notice, None);
            assert_eq!(opened.model(), "default");
        }
    });
}

#[test]
fn ends_without_a_retry_nobody_asked_an_offer_not_from_the_sessions_model_to_one_it_offers() {
    stand(async |s| {
        for (original, fallback) in [
            ("default", "claude-unrecognized"),
            ("default", "bad id with spaces"),
            ("sonnet", "sonnet"),
            ("old-model", "sonnet"),
            ("default", "default"),
        ] {
            let opened = open(s, retry).await;
            let offer = json!({ "originalModel": original, "fallbackModel": fallback });
            let Turned { reply, notice } = opened.turn(&format!("refuse {offer}")).await;
            assert_eq!(reply["answer"], json!({ "behavior": "cancelled" }), "{offer}");
            assert_eq!(opened.asks(), 0);
            opened.decided("fallback:ineligible");
            assert_eq!(notice, None);
            assert_eq!(opened.model(), "default");
        }
    });
}

#[test]
fn fails_the_turn_and_stops_the_session_when_claude_code_retries_on_another_model_than_the_one_approved() {
    stand(async |s| {
        let offer = json!({ "originalModel": "default", "fallbackModel": "sonnet", "reportedModel": "old-model" });
        open(s, retry).await.is_stopped_by(&format!("refuse {offer}")).await;
    });
}

#[test]
fn fails_the_turn_and_stops_the_session_when_claude_code_retries_without_asking() {
    stand(async |s| {
        // The session's own turn, and a subagent's.
        for prompt in ["refuse", "refuse local"] {
            let env = [("STAND_IN_FORCE_FALLBACK", "1")];
            let opened = open_with(s, &env, Some(retry), On, |_| {}).await;
            opened.is_stopped_by(prompt).await;
            assert_eq!(opened.asks(), 0);
        }
    });
}

#[test]
fn keeps_orrerys_permission_rules_on_the_fallback_model_a_persons_retry_allows_no_tool() {
    stand(async |s| {
        let opened = open_with(s, &[], Some(retry), On, |o| {
            let deny_all = json!({ "rules": [{ "match": { "titlePattern": "." }, "decision": "deny" }] });
            o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": deny_all }));
        })
        .await;
        opened.turn("refuse").await;
        assert_eq!(opened.model(), "sonnet");
        let call = json!({ "name": "Bash", "input": { "command": "echo hi" } });
        assert_eq!(opened.turn(&format!("call {call}")).await.reply["ran"], "denied");
        assert_eq!(opened.seen.decisions(), ["fallback:retry", "gate:deny"]);
    });
}

#[test]
fn cancels_nobody_asked_an_offer_that_does_not_name_both_models() {
    stand(async |s| {
        let opened = open(s, retry).await;
        let offer = json!({ "originalModel": "default" });
        let reply = opened.turn(&format!("refuse {offer}")).await.reply;
        assert_eq!(reply["answer"], json!({ "behavior": "cancelled" }));
        assert_eq!(opened.asks(), 0);
        opened.decided("fallback:refused");
    });
}

#[test]
fn cancels_nobody_asked_a_dialog_kind_orrery_did_not_declare() {
    stand(async |s| {
        let opened = open(s, retry).await;
        let reply = opened.turn("dialog auto_mode_outside_reads").await.reply;
        assert_eq!(reply["answer"], json!({ "behavior": "cancelled" }));
        assert_eq!(opened.asks(), 0);
        opened.decided("fallback:unknown-dialog");
    });
}

#[test]
fn declares_no_dialogs_when_the_session_has_nobody_to_ask_so_the_turn_ends_with_the_refusal() {
    stand(async |s| {
        let opened = open_with(s, &[], None, On, |_| {}).await;
        let ended = turn(&opened.session, "refuse").await.unwrap();
        assert_eq!(ended.stop_reason, StopReason::Refusal);
        assert_eq!(opened.model(), "default");
    });
}

#[test]
fn never_lets_claude_code_switch_models_unasked_the_switch_is_off_in_the_settings_it_gets() {
    stand(async |s| {
        let opened = open_with(s, &[], None, On, |_| {}).await;
        assert_eq!(
            opened.turn("refuse").await.reply,
            json!({ "declared": [], "settings": claude_refusal_settings(), "answer": null, "retried": false })
        );
    });
}

#[test]
fn refuses_an_offer_without_details() {
    assert_eq!(refusal_fallback_form(None), Err("the offer has no details"));
    let blank = json!({ "originalModel": "a", "fallbackModel": "  " });
    assert_eq!(
        refusal_fallback_form(Some(&blank)),
        Err("the offer does not name both models")
    );
}
