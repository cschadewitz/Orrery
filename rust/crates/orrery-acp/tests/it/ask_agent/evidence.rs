//! What is known about a question's session (its tools, whose bill) is that session's own, never that of the
//! one started behind it for the next question. The sessions are scripted; the other suites here run the
//! real openers.
//!
//! From packages/agents/test/ask-agent-session-evidence.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::ask_agent::{
    AgentAskAccount, AgentAskFailure, AskOptions, AskReport, AskRouteSeams, AskSession, AskedSession,
};
use orrery_base::{Listeners, OrreryError, Promise, Result, Subscription, json};
use orrery_contracts::acp::{SessionUpdate, StopReason};
use orrery_contracts::agents::model::SessionConfigOption;
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, PromptInput, PromptOptions, SessionUpdateEvent, TurnResult, UpdateListener,
    summarize_update,
};
use orrery_testkit::until;

use super::{bench, code};
use crate::common::{agent, sleep};

/// The sessions to open, in order; any more are like the last.
#[derive(Default)]
struct Script {
    sessions: RefCell<Vec<AskedSession>>,
    opened: Cell<usize>,
    /// Which sessions got a question.
    asked: RefCell<Vec<usize>>,
}

impl Script {
    fn open(self: &Rc<Self>) -> AskSession {
        let n = self.opened.replace(self.opened.get() + 1);
        let sessions = self.sessions.borrow();
        let state = *sessions.get(n).or(sessions.last()).expect("a session");
        let report = AskReport::default();
        report.account.set(state.account);
        let session = Scripted {
            script: self.clone(),
            n,
            own_tools_none: state.own_tools_none,
            updates: Listeners::new(),
        };
        AskSession::new(Rc::new(session), Rc::new(report))
    }
}

struct Scripted {
    script: Rc<Script>,
    n: usize,
    own_tools_none: bool,
    updates: Listeners<SessionUpdateEvent>,
}

#[async_trait(?Send)]
impl AgentSession for Scripted {
    fn id(&self) -> &str {
        "scripted"
    }
    fn agent_id(&self) -> &str {
        "a"
    }
    fn host_id(&self) -> &str {
        "local"
    }
    fn cwd(&self) -> &str {
        "/"
    }
    fn acp_session_id(&self) -> &str {
        "scripted"
    }
    fn own_tools_none(&self) -> bool {
        self.own_tools_none
    }
    fn closed(&self) -> Promise<()> {
        Promise::with_resolver().0
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        Vec::new()
    }
    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.updates.subscribe(listener)
    }

    async fn prompt(&self, _: PromptInput, _: PromptOptions) -> Result<TurnResult> {
        self.script.asked.borrow_mut().push(self.n);
        // Answers only once the next session is up, so what that one reports is already known.
        until(|| self.script.opened.get() > self.n + 1).await;
        sleep(20).await;
        let raw = SessionUpdate::agent_message("yes");
        self.updates.emit(&SessionUpdateEvent {
            session_id: "scripted".to_owned(),
            summary: summarize_update(&raw),
            raw,
            at: 0,
        });
        Ok(TurnResult::new(StopReason::EndTurn, 0))
    }

    async fn set_config_option(&self, _: &str, _: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        Err(OrreryError::plain("it has no options"))
    }
    async fn cancel(&self) -> Result<()> {
        Ok(())
    }
    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

const NONE: AskedSession = AskedSession {
    own_tools_none: true,
    account: AgentAskAccount::Plan,
};
const CHANGED: AskedSession = AskedSession {
    own_tools_none: false,
    account: AgentAskAccount::ApiKey,
};

#[test]
fn does_not_give_an_answer_the_state_of_the_session_started_behind_it() {
    bench(async |b| {
        let script = Rc::new(Script::default());
        script.sessions.replace(vec![NONE, CHANGED]);
        let opening = script.clone();
        let seams = AskRouteSeams {
            open: Some(Rc::new(move |_| {
                let opened = opening.open();
                Box::pin(async move { Ok(opened) })
            })),
            ..AskRouteSeams::default()
        };
        let scripted = agent(json!({ "id": "a", "command": "a" }));
        let asker = b.try_open_on(seams, scripted, |_| {}).await.unwrap();

        let seen: Rc<RefCell<Vec<AskedSession>>> = Rc::default();
        let looks = |check: fn(&AskedSession) -> Result<()>| {
            let seen = seen.clone();
            AskOptions {
                before_send: Some(Box::new(move |session| {
                    seen.borrow_mut().push(*session);
                    check(session)
                })),
                ..AskOptions::default()
            }
        };
        let answer = asker.ask("?", looks(|_| Ok(()))).await.unwrap();
        assert_eq!((answer.text.as_str(), answer.own_tools_none), ("yes", true));
        assert_eq!(*seen.borrow(), [NONE]);
        // The asker itself already speaks of the next one.
        assert!(!asker.own_tools_none());
        assert_eq!(asker.identity().account, AgentAskAccount::ApiKey);

        // Nor the other way round: an earlier session's good state does not cover the next question.
        script.sessions.replace(vec![NONE, CHANGED, NONE]);
        let only_that = |session: &AskedSession| match *session == NONE {
            true => Ok(()),
            false => Err(OrreryError::plain("not this session")),
        };
        let refused = asker.ask("?", looks(only_that)).await;
        assert_eq!(code(refused), AgentAskFailure::AgentFailed);
        assert_eq!(seen.borrow()[1], CHANGED);
        assert_eq!(*script.asked.borrow(), [0]);
    });
}
