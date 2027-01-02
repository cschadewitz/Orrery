//! Forking and rewinding a Codex thread (#1175):
//!
//! - a fork keeps the source's turns up to its fork point, and the fork and the source go on
//!   independently of each other;
//! - a rewind (`thread/revert`) drops the later turns from what the model sees next, and leaves the
//!   files those turns wrote as they are: Codex restores no files;
//! - a fork's token totals start from its source's at the fork point, which is what a run's usage takes
//!   off so that nothing is counted twice (#345).
//!
//! From packages/cli/test/codex-app-server-fork-real-1175.test.ts.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use orrery_base::Subscription;
use orrery_codex::codex_app_server_session::options::{CodexFork, CodexForkBoundary};
use orrery_contracts::agents::{AgentSession, ForkedFrom};
use orrery_js::json::json;
use pretty_assertions::assert_eq;

use crate::callbacks::answering;
use crate::support::model::{Step, script};
use crate::support::{Place, open, prompt, real};

/// A command the model asks to run outside the sandbox, which Orrery's answerer allows.
fn escalated(cmd: &str) -> Step {
    let justification = "Orrery's fork test";
    Step::tool(
        "exec_command",
        json!({ "cmd": cmd, "sandbox_permissions": "require_escalated", "justification": justification }),
    )
}

async fn open_in(place: &Place, dir: &str, fork: Option<CodexFork>) -> Rc<dyn AgentSession> {
    let mut options = place.options();
    options.agent = place.agent(json!({ "permissions": { "default": "ask" } }));
    options.cwd = place.path(dir);
    options.ask_permission = Some(answering(|_| "accept").0);
    options.fork = fork;
    open(options).await
}

/// The prompt the model was asked to play last, with a marker the test can look for.
fn say(marker: &str, steps: &[Step]) -> String {
    format!("{}\n\n{marker}", script(steps))
}

/// The input tokens the session reports, turn by turn. The stand-in reports one input and one output
/// token for each model call.
fn calls(session: &dyn AgentSession) -> (Rc<RefCell<Vec<i64>>>, Subscription) {
    let said: Rc<RefCell<Vec<i64>>> = Rc::default();
    let heard = said.clone();
    let listening = session.on_update(Box::new(move |event| {
        heard
            .borrow_mut()
            .extend(event.summary.tokens.as_ref().map(|tokens| tokens.input));
    }));
    (said, listening)
}

fn last_request(place: &Place) -> String {
    let requests = place.model.requests.borrow();
    requests.last().expect("a request to the model").clone()
}

#[test]
fn rewinds_the_conversation_and_leaves_the_files_the_dropped_turns_wrote() {
    real(180, async {
        let place = Place::new().await;
        let session = open_in(&place, "work", None).await;
        prompt(&session, &script(&[escalated("echo one > one.txt")])).await;
        let start = session.fork_point().expect("a fork point");
        prompt(&session, &script(&[escalated("echo two > two.txt")])).await;
        let rewind = session.conversation_rewind().expect("a session that rewinds");
        let removed = rewind.rewind_conversation(Some(&start)).await;
        assert_eq!(removed.expect("a rewind"), 1);
        assert_eq!(session.fork_point(), Some(start));
        prompt(&session, &script(&[])).await;
        session.close().await.expect("a close");
        // The model no longer sees the dropped turn; the file it wrote is still there.
        assert!(last_request(&place).contains("one.txt"));
        assert!(!last_request(&place).contains("two.txt"));
        assert!(place.exists("work/two.txt"));
    });
}

#[test]
fn forks_a_thread_that_goes_on_independently_of_its_source() {
    real(240, async {
        let place = Place::new().await;
        fs::create_dir(place.join("fork")).expect("the fork's workspace");
        let source = open_in(&place, "work", None).await;
        let (source_calls, _source) = calls(&*source);
        prompt(&source, &say("orrery-1175-shared", &[escalated("true")])).await;
        let point = source.fork_point().expect("a fork point");
        prompt(&source, &say("orrery-1175-source-only", &[])).await;
        let source_id = source.acp_session_id();
        let approved = CodexForkBoundary {
            session_id: source_id.to_owned(),
            at: point.clone(),
        };
        let from = CodexFork {
            session_id: source_id.to_owned(),
            at: point.clone(),
            source_cwd: place.path("work"),
            source_roots: source.workspace_roots().expect("the source's roots").to_vec(),
            authorize: Rc::new(move |boundary| {
                assert_eq!(boundary, approved);
                Box::pin(async { Ok(()) })
            }),
        };
        let fork = open_in(&place, "fork", Some(from)).await;
        assert_ne!(fork.acp_session_id(), source_id);
        let forked_from = ForkedFrom {
            session_id: source_id.to_owned(),
            at: Some(point),
        };
        assert_eq!(fork.forked_from(), Some(&forked_from));
        assert_eq!(fork.workspace_roots(), Some(&[place.path("fork")][..]));
        let (fork_calls, _fork) = calls(&*fork);
        prompt(&fork, &say("orrery-1175-fork-only", &[])).await;
        // One call before the fork point (the marker keeps the script from playing), then one on each side.
        assert_eq!(*source_calls.borrow(), [1, 2]);
        assert_eq!(*fork_calls.borrow(), [2]);
        // The fork has the shared history up to its point, and not what the source did after it.
        assert!(last_request(&place).contains("orrery-1175-shared"));
        assert!(!last_request(&place).contains("orrery-1175-source-only"));
        fork.close().await.expect("a close");
        prompt(&source, &say("orrery-1175-source-again", &[])).await;
        // The source never sees the fork's turns.
        assert!(last_request(&place).contains("orrery-1175-source-only"));
        assert!(!last_request(&place).contains("orrery-1175-fork-only"));
        source.close().await.expect("a close");
        // Neither thread had Codex record a project as trusted in the user's config.
        assert!(!place.read("codex-home/config.toml").contains("trust_level"));
    });
}
