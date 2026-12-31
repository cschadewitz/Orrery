//! The directories of the agent sessions `orrery serve` has open (#1950), which a launch check refuses a
//! hook's program inside: registered before a session is opened, and kept until its process is gone.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{OrreryError, Promise, Resolver, Result, Subscription};
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, OpenSessionOptions, PromptInput, PromptOptions, SessionConfigOption, TurnResult,
    UpdateListener,
};
use orrery_daemon::hook_dispatch_serve::SessionRoots;
use orrery_model::AgentSpec;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_testkit::agents::ScriptedHost;
use orrery_testkit::{FakeSession, local, settle};

type Opening = Promise<Result<Rc<Session>>>;

/// A session with the ends it says it has.
struct Session {
    session: FakeSession,
    roots: Option<Vec<String>>,
    terminated: Option<Promise<Result<()>>>,
}

#[async_trait(?Send)]
impl AgentSession for Session {
    fn id(&self) -> &str {
        self.session.id()
    }
    fn agent_id(&self) -> &str {
        self.session.agent_id()
    }
    fn host_id(&self) -> &str {
        self.session.host_id()
    }
    fn cwd(&self) -> &str {
        self.session.cwd()
    }
    fn acp_session_id(&self) -> &str {
        self.session.acp_session_id()
    }
    fn workspace_roots(&self) -> Option<&[String]> {
        self.roots.as_deref()
    }
    fn closed(&self) -> Promise<()> {
        self.session.closed()
    }
    fn terminated(&self) -> Option<Promise<Result<()>>> {
        self.terminated.clone()
    }
    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        self.session.prompt(input, options).await
    }
    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.session.on_update(listener)
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.session.config_options()
    }
    async fn set_config_option(&self, id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        self.session.set_config_option(id, value).await
    }
    async fn cancel(&self) -> Result<()> {
        self.session.cancel().await
    }
    async fn close(&self) -> Result<()> {
        self.session.close().await
    }
}

/// Opens each session when the test says so.
#[derive(Default)]
struct Sessions(RefCell<Vec<Opening>>);

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let opening = self.0.borrow_mut().remove(0);
        Ok(opening.await?)
    }
}

/// To open a session in `cwd`.
pub fn options(cwd: &str) -> OpenSessionOptions {
    let agent = AgentSpec::new("a".to_owned(), Default::default());
    OpenSessionOptions::new(ScriptedHost::new(|_| async {}), agent, cwd)
}

struct Test {
    roots: SessionRoots,
    sessions: Rc<Sessions>,
    factory: Rc<dyn SessionFactory>,
}

impl Test {
    fn new() -> Self {
        let roots = SessionRoots::default();
        let sessions = Rc::new(Sessions::default());
        Test {
            factory: roots.wrap(sessions.clone()),
            sessions,
            roots,
        }
    }

    /// Ask for a session in `cwd` that may also write `/more`; the resolver says how that ends.
    async fn ask(&self, cwd: &str) -> (Promise<Result<Rc<dyn AgentSession>>>, Resolver<Result<Rc<Session>>>) {
        let (opening, resolver) = Promise::with_resolver();
        self.sessions.0.borrow_mut().push(opening);
        let options = OpenSessionOptions {
            additional_directories: Some(vec!["/more".to_owned()]),
            ..options(cwd)
        };
        let factory = self.factory.clone();
        let opened = Promise::spawn(async move { factory.open(options, None).await });
        settle().await;
        (opened, resolver)
    }

    fn assert(&self, expected: &[&str]) {
        assert_eq!(self.roots.directories(), expected);
    }
}

fn session(roots: Option<&str>, terminated: Option<Promise<Result<()>>>) -> Rc<Session> {
    Rc::new(Session {
        session: FakeSession::new("s", "a"),
        roots: roots.map(|root| vec![root.to_owned()]),
        terminated,
    })
}

#[test]
fn a_sessions_directories_are_known_before_it_opens_and_until_its_process_is_gone() {
    local(async {
        let test = Test::new();
        let (opened, opening) = test.ask("/ws/a").await;
        test.assert(&["/ws/a", "/more"]);
        let (terminated, gone) = Promise::with_resolver();
        opening.resolve(Ok(session(Some("/reported"), Some(terminated))));
        let session = opened.await.unwrap();
        test.assert(&["/ws/a", "/more", "/reported"]);
        // A closed session's process may still write.
        session.close().await.unwrap();
        settle().await;
        test.assert(&["/ws/a", "/more", "/reported"]);
        gone.resolve(Ok(()));
        settle().await;
        test.assert(&[]);
    });
}

#[test]
fn a_session_that_cannot_say_when_its_process_ends_is_known_until_it_closes() {
    local(async {
        let test = Test::new();
        let (first, opening) = test.ask("/ws/a").await;
        opening.resolve(Ok(session(None, None)));
        let first = first.await.unwrap();
        let (_second, _opening) = test.ask("/ws/b").await;
        test.assert(&["/ws/a", "/more", "/ws/b"]);
        first.close().await.unwrap();
        settle().await;
        test.assert(&["/ws/b", "/more"]);
    });
}

/// An exit that cannot be observed is not evidence that the process is gone.
#[test]
fn a_session_whose_end_cannot_be_observed_stays_known() {
    local(async {
        let test = Test::new();
        let (opened, opening) = test.ask("/ws/a").await;
        let unseen = Promise::resolved(Err(OrreryError::plain("the process is lost")));
        opening.resolve(Ok(session(None, Some(unseen))));
        opened.await.unwrap().close().await.unwrap();
        settle().await;
        test.assert(&["/ws/a", "/more"]);
    });
}

#[test]
fn a_session_that_does_not_open_is_forgotten() {
    local(async {
        let test = Test::new();
        let (opened, opening) = test.ask("/ws/a").await;
        opening.resolve(Err(OrreryError::plain("no agent")));
        assert_eq!(opened.await.err().unwrap().message(), "no agent");
        test.assert(&[]);
    });
}

/// The opening goes on without its caller, and so does what is known of it.
#[test]
fn a_session_whose_caller_stopped_waiting_is_followed_to_its_end() {
    local(async {
        let test = Test::new();
        let (opening, resolver) = Promise::with_resolver();
        test.sessions.0.borrow_mut().push(opening);
        let opened = test.factory.open(options("/ws/a"), None);
        assert!(tokio::time::timeout(std::time::Duration::ZERO, opened).await.is_err());
        test.assert(&["/ws/a"]);
        let (terminated, gone) = Promise::with_resolver();
        resolver.resolve(Ok(session(Some("/reported"), Some(terminated))));
        settle().await;
        test.assert(&["/ws/a", "/reported"]);
        gone.resolve(Ok(()));
        settle().await;
        test.assert(&[]);
    });
}
