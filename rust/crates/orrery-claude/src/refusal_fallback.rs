//! A refused turn on the Claude Agent SDK route (#1135). When safeguards flag a message, Claude
//! Code by default re-runs it on another model unasked (`switchModelsOnFlag`). Orrery turns that
//! off in the settings layer it passes, so Claude Code instead offers the switch as a dialog
//! (`request_user_dialog`, kind `refusal_fallback_prompt`) when the session declares it, and ends
//! the turn with the refusal when it does not.
//!
//! The project owner chose (2026-12-03) to put that offer to a person, behind a per-agent
//! setting that is off by default (`claudeCode.modelFallbackOffer`). With it off and nobody yet
//! asked, the first eligible offer asks a person whether to turn retry offers on, once; a yes
//! turns it on and shows that offer, a no keeps it off. The session declares the dialog only with
//! somebody to ask and the setting not off, and shows only an offer from the session's own model
//! to another model it offers; anything else ends with the refusal, nobody asked. The offer
//! becomes a one-question form, and only a person's pick of "retry" retries. The retry Claude Code
//! then reports must be the one the person picked (`session`), or the session is stopped. The pick
//! is not a permission: the fallback model's own refusals still end the turn, and its tool calls
//! go through Orrery's rules, the judge and the tool hook as before.
//!
//! Orrery declares only this dialog kind; another kind Claude Code sends anyway is cancelled
//! without asking anybody.

use async_trait::async_trait;
use orrery_base::{Result, json};
use orrery_contracts::acp::{Notice, SessionUpdate};
use orrery_contracts::agents::{ElicitationAnswer, ElicitationField, ElicitationForm};
use orrery_js::string;
use orrery_model::{ELICITATION_LIMITS, ElicitationFieldChoice, ElicitationOption};
use serde_json::{Map, Value};

use crate::config_options::claude_label;
use crate::js::{object_of, text_of};

/// The settings Orrery passes so a flagged message is never re-run on another model unasked.
pub fn claude_refusal_settings() -> Map<String, Value> {
    Map::from_iter([("switchModelsOnFlag".to_owned(), Value::Bool(false))])
}

/// The one dialog kind Orrery renders on the Claude Agent SDK route.
pub const CLAUDE_REFUSAL_FALLBACK_DIALOG: &str = "refusal_fallback_prompt";

/// The form's one field, and the pick that retries.
pub const REFUSAL_FALLBACK_FIELD: &str = "choice";
pub const REFUSAL_FALLBACK_RETRY: &str = "retry_fallback";

const MAX_MODEL: usize = 200;

/// The offer as a person is shown it.
#[derive(Clone, Debug, PartialEq)]
pub struct RefusalFallbackOffer {
    pub form: ElicitationForm,
    pub fallback: String,
}

fn message(parts: &[&str]) -> String {
    string::slice(&parts.join("\n\n"), 0, Some(ELICITATION_LIMITS.message as isize))
}

/// One required field with these picks: what each answers, how it reads, and what it does.
fn pick_one(key: &str, options: [(&str, &str, Option<&str>); 2]) -> Vec<ElicitationField> {
    let options = options.map(|(value, label, description)| ElicitationOption {
        value: value.to_owned(),
        label: label.to_owned(),
        description: description.map(str::to_owned),
    });
    vec![ElicitationFieldChoice::new(key.to_owned(), true, options.into()).into()]
}

/// The form a person answers for Claude Code's offer, or why Orrery does not show it (then
/// nobody is asked, and the turn ends with the refusal).
pub fn refusal_fallback_form(payload: Option<&Value>) -> std::result::Result<RefusalFallbackOffer, &'static str> {
    let payload = object_of(payload).ok_or("the offer has no details")?;
    let original = claude_label(payload.get("originalModel"), MAX_MODEL);
    let fallback = claude_label(payload.get("fallbackModel"), MAX_MODEL);
    let (Some(original), Some(fallback)) = (original, fallback) else {
        return Err("the offer does not name both models");
    };
    // What Claude Code says about the refusal, for a person to read; never parsed.
    let guidance = claude_label(payload.get("guidanceText"), ELICITATION_LIMITS.label as usize);
    let served = object_of(payload.get("servedNotice"))
        .and_then(|notice| claude_label(notice.get("text"), ELICITATION_LIMITS.label as usize));
    let offer = format!(
        "Claude's model ({original}) declined this turn. Claude Code can retry the turn on {fallback}, and the session \
         then stays on {fallback}."
    );
    let parts: Vec<&str> = [Some(offer.as_str()), guidance.as_deref(), served.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let form = ElicitationForm {
        message: message(&parts),
        fields: pick_one(
            REFUSAL_FALLBACK_FIELD,
            [
                (REFUSAL_FALLBACK_RETRY, &format!("Retry on {fallback}"), None),
                ("stop", "Don't retry", Some("The turn ends with the refusal.")),
            ],
        ),
    };
    Ok(RefusalFallbackOffer { form, fallback })
}

/// Whether retry offers are shown for an agent (#1135), as its setting says now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeSdkFallbackOfferState {
    /// Each eligible offer is put to a person.
    On,
    /// None is; the turn ends with the refusal, nobody asked.
    Off,
    /// The setting is at its default and nobody has been asked about it yet. The first eligible
    /// offer first asks a person whether to turn retry offers on; their answer is remembered, and
    /// only a yes shows that offer.
    AskFirst,
}

/// The agent's retry-offer setting (#1135), read live and written only with a person's answer.
#[async_trait(?Send)]
pub trait ClaudeSdkFallbackOfferSetting {
    async fn state(&self) -> Result<ClaudeSdkFallbackOfferState>;
    /// A person answered the first-occurrence question: turn retry offers on (`true`) or keep them
    /// off.
    async fn answered(&self, enabled: bool) -> Result<()>;
}

/// The first-occurrence question's one field, and the pick that turns retry offers on.
pub const FALLBACK_OFFER_OPT_IN_FIELD: &str = "choice";
pub const FALLBACK_OFFER_TURN_ON: &str = "turn_on";

/// The question put to a person the first time an eligible retry offer arrives while the setting
/// is at its default (off): what retry offers are, and whether to turn them on for this agent.
pub fn refusal_fallback_opt_in_form(agent_id: &str, fallback: &str) -> ElicitationForm {
    let agent = claude_label(Some(&agent_id.into()), MAX_MODEL).unwrap_or_else(|| "this agent".to_owned());
    ElicitationForm {
        message: message(&[
            &format!(
                "Claude's safeguards flagged this turn, and Claude Code can offer to retry flagged turns on another \
                 model (here {fallback})."
            ),
            &format!(
                "Retry offers are off for {agent}, so a flagged turn ends with the refusal. With them on, you are \
                 asked each time before a flagged turn is retried on another model, and nothing is retried without \
                 your yes."
            ),
            "Turn retry offers on? You are asked this once; the agent's claudeCode.modelFallbackOffer setting changes \
             it later.",
        ]),
        fields: pick_one(
            FALLBACK_OFFER_OPT_IN_FIELD,
            [
                (
                    FALLBACK_OFFER_TURN_ON,
                    "Turn retry offers on",
                    Some("You are then asked about this turn."),
                ),
                ("keep_off", "Keep them off", Some("This turn ends with the refusal.")),
            ],
        ),
    }
}

fn picked(answer: &ElicitationAnswer, field: &str, value: &str) -> bool {
    matches!(answer, ElicitationAnswer::Accept { content } if text_of(content.get(field)) == Some(value))
}

/// A person's answer to the first-occurrence question: whether to turn offers on, to remember, or
/// `None` when nobody answered (nothing is remembered, and the question can come again).
pub fn refusal_fallback_opt_in_choice(answer: Option<&ElicitationAnswer>) -> Option<bool> {
    answer.map(|answer| picked(answer, FALLBACK_OFFER_OPT_IN_FIELD, FALLBACK_OFFER_TURN_ON))
}

/// Claude Code's answer for a person's answer: only their pick of "retry" retries.
pub fn refusal_fallback_choice(answer: Option<&ElicitationAnswer>) -> &'static str {
    if answer.is_some_and(|answer| picked(answer, REFUSAL_FALLBACK_FIELD, REFUSAL_FALLBACK_RETRY)) {
        REFUSAL_FALLBACK_RETRY
    } else {
        "cancelled"
    }
}

/// A notice for Claude Code's `model_refusal_fallback`: the turn was retried on the fallback
/// model, and for the session's own turns (`scope` `session`, or absent) the session stays on it.
pub fn refusal_fallback_notice(message: &Value) -> SessionUpdate {
    let model = |key: &str, or: &str| claude_label(message.get(key), MAX_MODEL).unwrap_or_else(|| or.to_owned());
    let original = model("original_model", "Claude's model");
    let fallback = model("fallback_model", "another model");
    let local = text_of(message.get("scope")) == Some("local");
    let description = if local {
        format!("{original} declined part of the work; that part ran on {fallback}. The session's model is unchanged.")
    } else {
        format!("{original} declined the turn; it was retried on {fallback}, which the session now runs on.")
    };
    let scope = if local { "local" } else { "session" };
    let meta = Map::from_iter([(
        "orrery".to_owned(),
        json!({ "modelFallback": { "from": original, "to": fallback, "scope": scope } }),
    )]);
    SessionUpdate::Notice(
        Notice::new("warning", format!("Claude retried on {fallback}"))
            .with_description(description)
            .with_meta(meta),
    )
}

#[cfg(test)]
mod tests {
    use orrery_js::json::{from_value, parse, to_value};

    use super::*;
    use crate::testing::answer;

    #[test]
    fn asks_and_reads_the_answer_as_the_typescript_does() {
        orrery_vectors::load("claude/refusal-fallback.form").check(|case| {
            let input = parse(&case.input).unwrap();
            answer(Some(match refusal_fallback_form(input.get("payload")) {
                Ok(offer) => json!({ "fallback": offer.fallback, "form": to_value(&offer.form) }),
                Err(refused) => json!({ "refused": refused }),
            }))
        });
        orrery_vectors::load("claude/refusal-fallback.opt-in").check(|case| {
            let input = parse(&case.input).unwrap();
            let text = |key: &str| input[key].as_str().unwrap();
            answer(Some(to_value(&refusal_fallback_opt_in_form(
                text("agentId"),
                text("fallback"),
            ))))
        });
        orrery_vectors::load("claude/refusal-fallback.choice").check(|case| {
            let input = parse(&case.input).unwrap();
            let given: Option<ElicitationAnswer> = input.get("answer").map(|a| from_value(a.clone()).unwrap());
            let mut out = Map::new();
            if let Some(on) = refusal_fallback_opt_in_choice(given.as_ref()) {
                out.insert("optIn".to_owned(), if on { "on" } else { "off" }.into());
            }
            out.insert("retry".to_owned(), refusal_fallback_choice(given.as_ref()).into());
            answer(Some(out.into()))
        });
        orrery_vectors::load("claude/refusal-fallback.notice").check(|case| {
            let input = parse(&case.input).unwrap();
            answer(Some(to_value(&refusal_fallback_notice(&input))))
        });
    }
}
