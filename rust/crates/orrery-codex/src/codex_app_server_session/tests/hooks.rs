//! Orrery's hook on this route (#1161).

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_guards::native_tool_hook_session::CodexAppServerHook;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::codex_config_fixture::{ConfigRead, HOOK_COMMAND, config_read, orrery_hook_listed};
use crate::codex_session_fixture::*;

const FLAGS: [&str; 6] = [
    "-c",
    "hooks.PreToolUse=[]",
    "-c",
    "hooks.state={}",
    "-c",
    r#"web_search="disabled""#,
];

/// A Codex running Orrery's hook: web search off, the hook listed.
fn hooked() -> Answers {
    let change = ConfigRead {
        policy: json!({}),
        config: json!({ "web_search": "disabled" }),
        ..ConfigRead::default()
    };
    base()
        .with("config/read", config_read(change))
        .with("hooks/list", orrery_hook_listed())
}

fn hook(admit: impl Fn(Option<u32>) -> Result<()> + 'static) -> Option<CodexAppServerHook> {
    let admit = Rc::new(admit);
    Some(CodexAppServerHook {
        session_flags: FLAGS.map(str::to_owned).into(),
        command: HOOK_COMMAND.to_owned(),
        admit: Rc::new(move |pid, signal| {
            assert!(signal.is_some(), "the admission can be stopped");
            let admitted = admit(pid);
            Box::pin(async move { admitted })
        }),
    })
}

#[test]
fn installs_it_through_the_session_flags_after_orrerys_policy_flags_and_admits_the_very_process_before_any_thread() {
    local(async {
        let t = scripted(hooked());
        let order: Seen<Vec<String>> = Seen::new();
        let (seen, host) = (order.clone(), Rc::downgrade(&t));
        let session = open(&t, |o| {
            o.native_tool_hook = hook(move |pid| {
                let sent = host.upgrade().expect("the host").peer().methods();
                seen.push([vec![format!("admit {pid:?}")], sent].concat());
                Ok(())
            });
        })
        .await
        .unwrap();
        let args = &t.spawns()[0].agent.args;
        assert_eq!(
            args[args.len() - FLAGS.len() - 1..],
            [&FLAGS[..], &["app-server"]].concat()
        );
        let at = |flag: &str| args.iter().position(|arg| arg == flag).unwrap();
        assert!(at("hooks.PreToolUse=[]") > at(r#"sandbox_mode="workspace-write""#));
        assert_eq!(order.len(), 1);
        assert_eq!(order.at(0)[0], "admit Some(4242)");
        assert!(!order.at(0).contains(&"thread/start".to_owned()));
        assert!(t.peer().was_sent("thread/start"));
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_the_session_before_any_thread_when_the_hook_is_not_admitted() {
    local(async {
        let t = scripted(hooked());
        let why = "the hook did not block a call it must block";
        let refused = open(&t, |o| {
            o.native_tool_hook = hook(move |_| Err(OrreryError::new(ErrorCode::NotSupported, why)));
        });
        let error = failure(refused.await);
        assert_has(&error_json(&error), json!({ "code": "NOT_SUPPORTED" }));
        assert_contains(error.message(), "did not block");
        assert!(!t.peer().was_sent("thread/start"));
        assert!(t.peer().was_killed());
    });
}

#[test]
fn refuses_the_session_when_codex_does_not_list_orrerys_hook_as_trusted() {
    local(async {
        let mut untrusted = orrery_hook_listed();
        untrusted["data"][0]["hooks"][0]["trustStatus"] = json!("untrusted");
        let t = scripted(hooked().with("hooks/list", untrusted));
        let error = failure(open(&t, |o| o.native_tool_hook = hook(|_| Ok(()))).await);
        assert_has(&error_json(&error), json!({ "code": "NOT_SUPPORTED" }));
        assert_contains(error.message(), "Codex does not trust Orrery's hook");
        assert!(!t.peer().was_sent("thread/start"));
    });
}
