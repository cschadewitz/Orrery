//! A plain sidecar writer that takes the lock and waits, for a test to pause or kill: the program of
//! packages/agents/test/sidecar-lock-child.ts. It says `locked` and `saved` on stdout, and goes on at a `continue`
//! on stdin.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::OrreryError;
use orrery_guards::permissions::{SaveJudgedRuleOptions, SidecarLock, save_judged_rule};
use orrery_model::{PermissionRuleMatch, PermissionRuleMatchScope, ToolKind};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let file = std::env::args().nth(1).expect("the sidecar");
    let paused = Rc::new(Cell::new(false));
    let options = SaveJudgedRuleOptions {
        file,
        agent_id: "a".into(),
        r#match: PermissionRuleMatch {
            kind: Some(ToolKind::Read),
            scope: Some(PermissionRuleMatchScope::Workspace),
            ..Default::default()
        },
        criterion: "Written by the child.".into(),
        expires_at: None,
        authorize: Some(Rc::new(move || {
            let first = !paused.replace(true);
            Box::pin(async move { if first { wait_to_continue() } else { Ok(()) } })
        })),
        now: None,
        lock: SidecarLock::default(),
    };
    tokio::task::LocalSet::new()
        .run_until(save_judged_rule(options))
        .await
        .expect("saved");
    println!("saved");
}

/// Nothing else runs here, so the wait may hold the thread.
fn wait_to_continue() -> orrery_base::Result<()> {
    println!("locked");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).expect("stdin");
    if line.trim_end() == "continue" {
        Ok(())
    } else {
        Err(OrreryError::plain("not resumed"))
    }
}
