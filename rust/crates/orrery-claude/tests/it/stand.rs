//! Claude sessions over the stand-in, as the TypeScript session suites open them.

use std::cell::RefCell;
use std::fmt::Debug;
use std::rc::Rc;

use orrery_base::{ErrorCode, JsonObject, OrreryError, Promise, Resolver, Result, Subscription, json};
use orrery_claude::launch::{ClaudeProbe, ClaudeSdkPreflight, Env};
use orrery_claude::session::{ClaudeSdkSessionOptions, open_claude_sdk_session};
use orrery_contracts::acp::{RequestPermissionRequest, StopReason};
use orrery_contracts::agents::model::{
    AgentUpdateSummary, SessionConfigOption, SessionConfigOptionSelectOptions, SessionConfigSelectOption,
};
use orrery_contracts::agents::{AgentSession, AskPermission, PromptOptions, SessionUpdateEvent, TurnResult};
use orrery_js::json::{parse, stringify};
use orrery_testkit::until;
use serde_json::Value;

use crate::support::{TempDir, adapter_program, agent, run, stand_in};

/// Words of the stand-in's that must never reach an Orrery error.
pub const SENTINEL: &str = "SENTINEL-7c1e-cli-text";

/// A directory to work in and the sessions opened in it, closed at the end of the test.
pub struct Stand {
    pub dir: TempDir,
    sessions: RefCell<Vec<Rc<dyn AgentSession>>>,
}

/// Runs one test over a new [`Stand`].
pub fn stand(test: impl AsyncFnOnce(&Stand)) {
    run(on_stand(test));
}

/// [`stand`] for a caller that runs it and has a time limit of its own.
pub async fn on_stand(test: impl AsyncFnOnce(&Stand)) {
    let stand = Stand {
        dir: TempDir::new(),
        sessions: RefCell::default(),
    };
    test(&stand).await;
    for session in stand.sessions.take() {
        let _over = session.close().await;
    }
}

impl Stand {
    /// What a session here is opened with; the stand-in runs with `env`.
    pub fn options(&self, env: &[(&str, &str)]) -> ClaudeSdkSessionOptions {
        let path = std::env::var("PATH").unwrap();
        let given = env
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()));
        let preflight = ClaudeSdkPreflight {
            executable: stand_in(),
            probe: ClaudeProbe {
                version: "2.1.357".into(),
                auth_method: "claude.ai".into(),
                api_provider: "firstParty".into(),
            },
            env: Env::from_iter([("PATH".to_owned(), path)])
                .into_iter()
                .chain(given)
                .collect(),
        };
        let spec = agent(json!({ "cancelGraceMs": 2_000 }));
        let mut options = ClaudeSdkSessionOptions::new(adapter_program(), spec, "local", self.dir.path(), preflight);
        options.startup_timeout_ms = 10_000;
        options.exit_grace_ms = 2_000;
        options
    }

    pub async fn try_open(
        &self,
        env: &[(&str, &str)],
        change: impl FnOnce(&mut ClaudeSdkSessionOptions),
    ) -> Result<Rc<dyn AgentSession>> {
        let mut options = self.options(env);
        change(&mut options);
        let session = open_claude_sdk_session(options).await?;
        self.sessions.borrow_mut().push(session.clone());
        Ok(session)
    }

    pub async fn open_with(
        &self,
        env: &[(&str, &str)],
        change: impl FnOnce(&mut ClaudeSdkSessionOptions),
    ) -> Rc<dyn AgentSession> {
        self.try_open(env, change).await.expect("a session")
    }

    pub async fn open(&self, env: &[(&str, &str)]) -> Rc<dyn AgentSession> {
        self.open_with(env, |_| {}).await
    }

    /// What the open fails with.
    pub async fn refused(
        &self,
        env: &[(&str, &str)],
        change: impl FnOnce(&mut ClaudeSdkSessionOptions),
    ) -> OrreryError {
        failure(self.try_open(env, change).await)
    }

    /// The stand-in's log, line by line; none before it wrote one.
    pub fn log(&self, file: &str) -> Vec<JsonObject> {
        let text = std::fs::read_to_string(self.dir.join(file)).unwrap_or_default();
        text.lines()
            .filter_map(|line| parse(line).ok()?.as_object().cloned())
            .collect()
    }

    /// The values of `key` in the stand-in's log, in order.
    pub fn logged(&self, file: &str, key: &str) -> Vec<Value> {
        self.log(file)
            .into_iter()
            .filter_map(|mut line| line.remove(key))
            .collect()
    }

    /// The arguments of each Claude Code started with this log.
    pub fn argv(&self, file: &str) -> Vec<Vec<String>> {
        let words = |argv: Value| orrery_js::json::from_value(argv).unwrap();
        self.logged(file, "argv").into_iter().map(words).collect()
    }

    /// The control requests of one kind that Claude Code got.
    pub fn requests(&self, file: &str, subtype: &str) -> Vec<Value> {
        self.logged(file, "in")
            .into_iter()
            .filter_map(|mut heard| heard.as_object_mut()?.remove("request"))
            .filter(|request| request["subtype"] == subtype)
            .collect()
    }
}

/// The settings layer of one start's arguments.
pub fn settings_of(argv: &[String]) -> Option<Value> {
    let at = argv
        .iter()
        .position(|word| word == "--settings" || word.starts_with("--settings="))?;
    let text = argv[at].strip_prefix("--settings=").unwrap_or_else(|| &argv[at + 1]);
    Some(parse(text).unwrap())
}

#[track_caller]
pub fn failure<T>(result: Result<T>) -> OrreryError {
    match result {
        Ok(_) => panic!("it did not fail"),
        Err(error) => error,
    }
}

#[track_caller]
pub fn fails_as<T: Debug>(result: Result<T>, code: ErrorCode, says: &str) -> OrreryError {
    let error = result.expect_err("a failure");
    assert!(error.is(code), "{error:?}");
    assert!(error.message().contains(says), "{error:?}");
    error
}

/// Everything an error shows: its message and its details.
pub fn shown(error: &OrreryError) -> String {
    let details = error
        .details()
        .map(|details| stringify(&json!(details)))
        .unwrap_or_default();
    format!("{}{details}", error.message())
}

/// The updates of one session, from now on.
pub struct Heard {
    events: Rc<RefCell<Vec<SessionUpdateEvent>>>,
    _subscription: Subscription,
}

impl Heard {
    pub fn of(session: &Rc<dyn AgentSession>) -> Self {
        let events: Rc<RefCell<Vec<SessionUpdateEvent>>> = Rc::default();
        let into = events.clone();
        Heard {
            events,
            _subscription: session.on_update(Box::new(move |event| into.borrow_mut().push(event.clone()))),
        }
    }

    pub fn events(&self) -> Vec<SessionUpdateEvent> {
        self.events.borrow().clone()
    }

    /// The summaries of one kind.
    pub fn summaries(&self, kind: &str) -> Vec<AgentUpdateSummary> {
        let events = self.events.borrow();
        let of_kind = events.iter().filter(|event| event.summary.kind == kind);
        of_kind.map(|event| event.summary.clone()).collect()
    }

    /// What Claude said.
    pub fn texts(&self) -> Vec<String> {
        let said = self.summaries("agent_message_chunk");
        said.into_iter().map(|said| said.text.unwrap_or_default()).collect()
    }

    pub fn last(&self) -> String {
        self.texts().pop().expect("a message")
    }

    /// The last message, which the stand-in wrote as JSON.
    pub fn last_json(&self) -> Value {
        parse(&self.last()).unwrap()
    }

    /// Until Claude has said `text` this many times.
    #[track_caller]
    pub fn said(&self, text: &str, times: usize) -> impl Future<Output = ()> {
        until(move || self.texts().iter().filter(|said| *said == text).count() >= times)
    }
}

/// People who answer each ask by what it is, and keep it with the id of its turn.
pub struct People {
    says: Box<dyn Fn(&RequestPermissionRequest) -> &'static str>,
    pub asked: RefCell<Vec<(RequestPermissionRequest, String)>>,
}

impl People {
    pub fn who(says: impl Fn(&RequestPermissionRequest) -> &'static str + 'static) -> Rc<Self> {
        Rc::new(People {
            says: Box::new(says),
            asked: RefCell::default(),
        })
    }

    pub fn ask(self: &Rc<Self>) -> Option<AskPermission> {
        let people = self.clone();
        Some(Rc::new(move |request, invocation, _| {
            let says = (people.says)(&request);
            let turn = invocation.expect("which turn asks").turn_id;
            people.asked.borrow_mut().push((request, turn));
            Box::pin(async move { Ok(Some(says.to_owned())) })
        }))
    }

    pub fn requests(&self) -> Vec<RequestPermissionRequest> {
        self.asked.borrow().iter().map(|(request, _)| request.clone()).collect()
    }
}

/// An ask that a person is still answering until the test lets them.
pub struct Held {
    reached: Resolver<()>,
    released: Resolver<()>,
}

impl Held {
    pub fn new() -> Rc<Self> {
        let resolver = || Promise::with_resolver().1;
        Rc::new(Held {
            reached: resolver(),
            released: resolver(),
        })
    }

    /// The person's side: the ask is there, and is answered once it is released.
    pub fn wait(&self) -> Promise<()> {
        self.reached.resolve(());
        self.released.promise()
    }

    /// Runs the call in a turn that is cancelled while the person is asked. The answer comes after it, and the tool
    /// must not have run.
    pub async fn outlives_its_turn(&self, session: &Rc<dyn AgentSession>, call: &Value) {
        let heard = Heard::of(session);
        let turn = begin(session, &format!("call {call}"));
        self.reached.promise().await;
        session.cancel().await.unwrap();
        self.released.resolve(());
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        let results = heard.summaries("tool_call_update").into_iter();
        let statuses: Vec<_> = results.map(|result| result.status).collect();
        assert_eq!(statuses, [Some("failed".to_owned())]);
    }
}

/// One prompt to its end.
pub async fn turn(session: &Rc<dyn AgentSession>, text: &str) -> Result<TurnResult> {
    session.prompt(text.into(), PromptOptions::default()).await
}

/// A prompt that runs while the test goes on.
pub fn begin(session: &Rc<dyn AgentSession>, text: &str) -> Promise<Result<TurnResult>> {
    let (session, text) = (session.clone(), text.to_owned());
    Promise::spawn(async move { turn(&session, &text).await })
}

/// What Claude says to one prompt, which the stand-in writes as JSON.
pub async fn answer(session: &Rc<dyn AgentSession>, text: &str) -> Value {
    let heard = Heard::of(session);
    turn(session, text).await.unwrap();
    heard.last_json()
}

/// What a session's `claude` has in its transcript, this prompt included.
pub async fn history(session: &Rc<dyn AgentSession>) -> Vec<String> {
    let heard = Heard::of(session);
    session
        .prompt("history".into(), PromptOptions::default())
        .await
        .unwrap();
    orrery_js::json::from_value(heard.last_json()).unwrap()
}

/// Whether an id is one Orrery makes for a Claude Code session.
pub fn is_uuid(id: &str) -> bool {
    let lengths = [8, 4, 4, 4, 12];
    let parts: Vec<&str> = id.split('-').collect();
    let hex = |part: &str| part.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    parts.iter().map(|part| part.len()).eq(lengths) && parts.iter().all(|part| hex(part))
}

pub fn current(option: &SessionConfigOption) -> &str {
    match option {
        SessionConfigOption::Select(option) => &option.current_value,
        SessionConfigOption::Boolean(_) => panic!("a switch"),
    }
}

/// The current value of each option.
pub fn currents(session: &Rc<dyn AgentSession>) -> Vec<String> {
    session
        .config_options()
        .iter()
        .map(|option| current(option).to_owned())
        .collect()
}

pub fn choices(option: &SessionConfigOption) -> Vec<SessionConfigSelectOption> {
    match option {
        SessionConfigOption::Select(option) => match &option.options {
            SessionConfigOptionSelectOptions::Options(options) => options.clone(),
            SessionConfigOptionSelectOptions::Groups(groups) => {
                groups.iter().flat_map(|group| group.options.clone()).collect()
            }
        },
        SessionConfigOption::Boolean(_) => panic!("a switch"),
    }
}

pub fn values(option: &SessionConfigOption) -> Vec<String> {
    choices(option).into_iter().map(|choice| choice.value).collect()
}
