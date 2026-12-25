//! Recovery and resume of the Codex app-server driver (#1158) against scripted app-servers: an
//! app-server that exits fails its turn and is restarted on the same thread by the next prompt,
//! within a crash budget with backoff; a restart is held to the same policy checks as the open; an
//! ask is never answered once its process is gone; and a resumed thread replays its history, or
//! falls back to a new thread unless recovery is required.
//!
//! From packages/agents/test/codex-app-server-recovery-1158.test.ts.

mod replacements;
mod restarts;
mod resuming;

use std::rc::Rc;

use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::AgentSession;
use serde_json::{Value, json};

use crate::codex_app_server_session::options::OpenCodexAppServerSessionOptions;
use crate::codex_session_fixture::*;

/// The config checks around a thread's start or resume (#1160).
const CHECKS: [&str; 3] = ["config/read", "configRequirements/read", "hooks/list"];

/// The thread `id`, as Codex answers a start or a resume with it.
fn thread_of(id: &str, over: Value) -> Value {
    let thread_of = json!({ "thread": { "id": id }, "reasoningEffort": null });
    thread(merged(thread_of, over))
}

/// The thread a `thread/resume` asked for.
fn resumed(request: &Value, over: Value) -> Value {
    thread_of(request["params"]["threadId"].as_str().expect("a thread id"), over)
}

/// An app-server that starts or resumes the thread, and whose turns complete.
fn serving() -> Answers {
    turns(completed)
        .with("model/list", json!({ "data": [], "nextCursor": null }))
        .with("thread/start", thread_of("thr_1", json!({})))
        .on("thread/resume", |request, _| Some(resumed(request, json!({}))))
        .with(
            "thread/turns/list",
            json!({ "data": [], "nextCursor": null, "backwardsCursor": null }),
        )
}

/// [`serving`], where each turn ends with the app-server's exit.
fn crashing(codex: Answers) -> Answers {
    codex.on("turn/start", |_, peer| {
        let peer = peer.clone();
        later(move || peer.crash());
        Some(in_progress("t0"))
    })
}

/// A host whose app-servers answer as `codex` says of the `n`th, counting from 0.
fn servers(codex: impl Fn(usize) -> Answers + 'static) -> Rc<Scripted> {
    scripted_each(move |n| (codex(n), Behavior::default()))
}

/// [`servers`], where the replacement of the first app-server answers as `replacement` changes it.
fn replaced(replacement: impl Fn(Answers) -> Answers + 'static) -> Rc<Scripted> {
    servers(move |n| if n == 1 { replacement(serving()) } else { serving() })
}

/// [`servers`], where nothing stops the `hanging`th app-server and its exit cannot be seen.
fn hanging(hanging: usize, codex: impl Fn(usize) -> Answers + 'static) -> Rc<Scripted> {
    scripted_each(move |n| {
        let behavior = Behavior {
            hang: n == hanging,
            ..Behavior::default()
        };
        (codex(n), behavior)
    })
}

/// Open a session that waits for no backoff, with what `change` sets of its options.
async fn opened(
    s: &Rc<Scripted>,
    change: impl FnOnce(&mut OpenCodexAppServerSessionOptions),
) -> Result<Rc<dyn AgentSession>> {
    open(s, |o| {
        o.overrides.sleep = Some(Rc::new(|_| Box::pin(async {})));
        change(o);
    })
    .await
}

/// [`opened`], and then the app-server exits.
async fn crashed(s: &Rc<Scripted>, change: impl FnOnce(&mut OpenCodexAppServerSessionOptions)) -> Rc<dyn AgentSession> {
    let session = opened(s, change).await.unwrap();
    s.proc(0).crash();
    settle().await;
    session
}

/// Prompt, which fails.
async fn failed(session: &Rc<dyn AgentSession>, text: &str) -> OrreryError {
    failure(prompt(session, text).await)
}

/// Prompt, and the turn ends as it should.
async fn answered(session: &Rc<dyn AgentSession>, text: &str) {
    assert_eq!(prompt(session, text).await.unwrap().stop_reason.as_str(), "end_turn");
}

/// The session has ended with `error`: it takes no prompt, and starts nothing after the `starts`
/// app-servers it had.
async fn assert_ended(session: &Rc<dyn AgentSession>, s: &Scripted, error: &OrreryError, starts: usize) {
    assert_eq!(error_json(&failed(session, "again").await), error_json(error));
    assert_eq!(s.spawns().len(), starts);
}
