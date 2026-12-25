//! From packages/daemon/test/live-input-authority.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{AbortReason, OrreryError};
use orrery_control::live_input_authority::LiveExecutionAuthorities;
use orrery_model::MutationActor;
use orrery_testkit::local;

fn actor(principal: &str) -> MutationActor {
    MutationActor::new(principal.to_owned())
}

#[test]
fn revalidates_waiting_runs_and_children_without_anyone_connected() {
    local(async {
        let valid = Rc::new(Cell::new(true));
        let known = valid.clone();
        let authority = LiveExecutionAuthorities::new(move |_, _| Ok(known.get()), Some(10.0)).unwrap();
        authority.bind("root", &actor("alice")).unwrap();
        authority.inherit("child", "root").unwrap();
        let root = authority.signal_for("root").unwrap();
        assert!(authority.signal_for("child").unwrap().same_as(&root));
        assert!(!root.aborted());
        assert!(authority.allows_current("child", |actor| actor.principal_id == "alice"));
        valid.set(false);
        root.wait().await;
        valid.set(true);
        assert!(authority.signal_for("root").unwrap().aborted());
        assert!(!authority.allows_current("child", |_| true));
        authority.close();
    });
}

#[test]
fn fails_closed_for_unknown_roots_broken_storage_rebinding_and_shutdown() {
    local(async {
        let authority = LiveExecutionAuthorities::new(|_, _| Err(OrreryError::plain("unreadable")), None).unwrap();
        assert!(authority.signal_for("unknown").is_err());
        assert!(!authority.allows_current("unknown", |_| true));
        authority.bind("root", &actor("alice")).unwrap();
        assert!(authority.signal_for("root").unwrap().aborted());
        assert!(authority.bind("root", &actor("bob")).is_err());
        assert!(authority.inherit("child", "unknown").is_err());
        assert!(authority.inherit("root", "root").is_err());
        authority.close();
        assert!(authority.bind("another", &actor("bob")).is_err());
    });
}

#[test]
fn says_why_an_authority_ended() {
    local(async {
        let reason = |signal: &orrery_base::AbortSignal| signal.reason().as_ref().map(AbortReason::to_js_string);
        let authority = LiveExecutionAuthorities::new(|actor, _| Ok(actor.principal_id == "alice"), None).unwrap();
        authority.bind("kept", &actor("alice")).unwrap();
        authority.bind("revoked", &actor("bob")).unwrap();
        let kept = authority.signal_for("kept").unwrap();
        let revoked = authority.signal_for("revoked").unwrap();
        authority.close();
        assert_eq!(reason(&kept).as_deref(), Some("daemon stopped"));
        assert_eq!(reason(&revoked).as_deref(), Some("execution authority revoked"));
        assert!(LiveExecutionAuthorities::new(|_, _| Ok(true), Some(f64::NAN)).is_err());
        assert!(LiveExecutionAuthorities::new(|_, _| Ok(true), Some(0.0)).is_err());
    });
}
