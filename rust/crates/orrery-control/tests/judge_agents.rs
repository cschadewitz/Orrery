//! #701: the daemon's running judge agents, from packages/daemon/test/judge-agents-701.test.ts. The
//! agents are fakes that answer when told to. That suite's judge on a real ACP agent, prepared and asked
//! end to end, is in plain_rule_judge.rs.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use orrery_acp::ask_agent::{AgentAnswer, AgentAskFailed, AgentAskFailure, AskOptions};
use orrery_base::{AbortController, AbortSignal, JsonObject, Promise, Resolver, Result, json};
use orrery_control::judge_agents::{JudgeAgents, JudgeAgentsOptions, OpenAgentAsker, RunningAgent};
use orrery_judge::plain_rule_agent::{PlainRuleAgentService, PlainRuleAgentSetup};
use orrery_model::{AGENT_SPEC_SCHEMA, AgentSpec};
use orrery_testkit::{local, local_paused, settle};
use pretty_assertions::assert_eq;
use tokio::time::sleep;

fn setup(system: &str) -> Rc<PlainRuleAgentSetup> {
    let spec: AgentSpec = AGENT_SPEC_SCHEMA
        .read(&json!({ "id": "other", "command": "agent" }))
        .unwrap();
    Rc::new(PlainRuleAgentSetup {
        spec,
        model: None,
        effort: None,
        system: system.to_owned(),
        schema: JsonObject::new(),
        on_a_plan: false,
    })
}

/// A fake agent, which answers its question when told to.
struct Fake {
    system: String,
    closed: Cell<bool>,
    question: RefCell<Option<Resolver<()>>>,
}

impl Fake {
    fn answer(&self) {
        if let Some(question) = self.question.take() {
            question.resolve(());
        }
    }
}

struct FakeAsker(Rc<Fake>);

impl RunningAgent for FakeAsker {
    fn ask(&self, _text: &str, _options: AskOptions) -> Promise<std::result::Result<AgentAnswer, AgentAskFailed>> {
        let (answered, question) = Promise::with_resolver();
        self.0.question.replace(Some(question));
        Promise::start(async move {
            answered.await;
            Ok(AgentAnswer {
                text: "yes".into(),
                own_tools_none: false,
                warm: true,
                model: None,
                usage: None,
                cost: None,
            })
        })
    }

    fn close(&self) -> Promise<()> {
        self.0.closed.set(true);
        Promise::start(async {})
    }
}

struct Agents {
    pool: JudgeAgents,
    started: Rc<RefCell<Vec<Rc<Fake>>>>,
}

impl Agents {
    /// A pool of fake agents, or of agents that do not start.
    fn with(fail: bool, change: impl FnOnce(&mut JudgeAgentsOptions)) -> Self {
        let started: Rc<RefCell<Vec<Rc<Fake>>>> = Rc::default();
        let fakes = Rc::clone(&started);
        let open: OpenAgentAsker = Rc::new(move |asked| {
            let fakes = Rc::clone(&fakes);
            Box::pin(async move {
                if fail {
                    return Err(AgentAskFailed::new(AgentAskFailure::NotSignedIn, &asked.agent.id));
                }
                let fake = Rc::new(Fake {
                    system: asked.system,
                    closed: Cell::new(false),
                    question: RefCell::default(),
                });
                fakes.borrow_mut().push(Rc::clone(&fake));
                Ok(Rc::new(FakeAsker(fake)) as Rc<dyn RunningAgent>)
            })
        });
        let mut options = JudgeAgentsOptions {
            open,
            ..JudgeAgentsOptions::default()
        };
        change(&mut options);
        Self {
            pool: JudgeAgents::new(options),
            started,
        }
    }

    fn new() -> Self {
        Self::with(false, |_| ())
    }

    fn warm(&self, system: &str) {
        self.pool.warm(&setup(system));
    }

    /// The question, not yet asked.
    fn question(
        &self,
        system: &str,
        text: &str,
        signal: AbortSignal,
    ) -> impl Future<Output = Result<String>> + 'static {
        let (pool, setup, text) = (self.pool.clone(), setup(system), text.to_owned());
        async move { pool.ask(&setup, &text, &signal, Box::new(|_| Ok(()))).await }
    }

    /// Asks it now, and leaves the answer for later.
    fn ask(&self, system: &str, text: &str) -> Promise<Result<String>> {
        Promise::start(self.question(system, text, AbortSignal::never()))
    }

    fn count(&self) -> usize {
        self.started.borrow().len()
    }

    /// Each agent started, by what it was told, and whether it was stopped.
    fn list(&self) -> Vec<(String, bool)> {
        let started = self.started.borrow();
        started
            .iter()
            .map(|fake| (fake.system.clone(), fake.closed.get()))
            .collect()
    }

    fn answer_all(&self) {
        for fake in self.started.borrow().iter() {
            fake.answer();
        }
    }
}

fn code(answer: Result<String>) -> AgentAskFailure {
    let error = answer.expect_err("a refusal");
    error.downcast_ref::<AgentAskFailed>().expect("an ask's failure").code
}

#[test]
fn shares_one_agent_starts_a_second_for_a_call_that_arrives_meanwhile_and_refuses_past_that() {
    local(async {
        let agents = Agents::new();
        agents.warm("s");
        agents.warm("s");
        let first = agents.ask("s", "1");
        settle().await;
        assert_eq!(agents.count(), 1);
        let second = agents.ask("s", "2");
        settle().await;
        assert_eq!(agents.count(), 2);
        assert_eq!(code(agents.ask("s", "3").await), AgentAskFailure::Busy);
        agents.answer_all();
        assert_eq!(first.await.unwrap(), "yes");
        assert_eq!(second.await.unwrap(), "yes");
        let _asked = agents.ask("s", "4");
        settle().await;
        assert_eq!(agents.count(), 2);
        agents.pool.close().await;
    });
}

#[test]
fn makes_room_by_stopping_the_agent_longest_idle_for_a_question_but_not_for_a_guess() {
    local(async {
        let agents = Agents::with(false, |options| options.total = 2);
        agents.warm("a");
        agents.warm("b");
        agents.warm("c");
        settle().await;
        assert_eq!(agents.list(), [("a".into(), false), ("b".into(), false)]);
        let _asked = agents.ask("c", "?");
        settle().await;
        assert_eq!(
            agents.list(),
            [("a".into(), true), ("b".into(), false), ("c".into(), false)]
        );
        agents.pool.close().await;
    });
}

#[test]
fn stops_an_agent_nobody_asks() {
    local_paused(async {
        let agents = Agents::with(false, |options| options.idle = Duration::from_secs(1));
        agents.warm("s");
        sleep(Duration::from_millis(999)).await;
        settle().await;
        assert_eq!(agents.list(), [("s".into(), false)]);
        sleep(Duration::from_millis(1)).await;
        settle().await;
        assert_eq!(agents.list(), [("s".into(), true)]);
    });
}

#[test]
fn fails_the_call_when_the_agent_does_not_start_and_tries_again_at_the_next() {
    local(async {
        let starts = Rc::new(Cell::new(0));
        let agents = Agents::with(true, |options| {
            let (open, starts) = (Rc::clone(&options.open), Rc::clone(&starts));
            options.open = Rc::new(move |asked| {
                starts.set(starts.get() + 1);
                open(asked)
            });
        });
        for (text, started) in [("1", 1), ("2", 2)] {
            assert_eq!(code(agents.ask("s", text).await), AgentAskFailure::NotSignedIn);
            assert_eq!(starts.get(), started);
        }
    });
}

#[test]
fn refuses_questions_once_closed() {
    local(async {
        let agents = Agents::new();
        agents.warm("s");
        settle().await;
        agents.pool.close().await;
        assert_eq!(agents.list(), [("s".into(), true)]);
        assert_eq!(code(agents.ask("s", "?").await), AgentAskFailure::Cancelled);
    });
}

/// What an awaited promise gives in TypeScript without asking: the question goes on.
#[test]
fn a_question_whose_caller_is_gone_still_gives_the_agent_back() {
    local(async {
        let agents = Agents::with(false, |options| options.per_setup = 1);
        let mut gone = Box::pin(agents.question("s", "1", AbortSignal::never()));
        assert!(futures_util::poll!(gone.as_mut()).is_pending());
        settle().await;
        drop(gone);
        assert_eq!(code(agents.ask("s", "2").await), AgentAskFailure::Busy);
        agents.answer_all();
        settle().await;
        let next = agents.ask("s", "3");
        settle().await;
        agents.answer_all();
        assert_eq!(next.await.unwrap(), "yes");
        assert_eq!(agents.count(), 1);
        agents.pool.close().await;
    });
}

/// "A caller that stops waiting leaves the starting agent to the next question."
#[test]
fn a_question_cancelled_while_its_agent_starts_leaves_that_agent_to_the_next() {
    local(async {
        let (ready, start) = Promise::with_resolver();
        let agents = Agents::with(false, |options| {
            let open = Rc::clone(&options.open);
            options.open = Rc::new(move |asked| {
                let (ready, opened) = (ready.clone(), open(asked));
                Box::pin(async move {
                    ready.await;
                    opened.await
                })
            });
        });
        let controller = AbortController::new();
        let first = Promise::start(agents.question("s", "1", controller.signal()));
        settle().await;
        controller.abort_default();
        assert_eq!(code(first.await), AgentAskFailure::Cancelled);
        let second = agents.ask("s", "2");
        start.resolve(());
        settle().await;
        agents.answer_all();
        assert_eq!(second.await.unwrap(), "yes");
        assert_eq!(agents.list(), [("s".into(), false)]);
        agents.pool.close().await;
    });
}
