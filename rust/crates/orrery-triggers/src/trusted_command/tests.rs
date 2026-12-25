//! packages/engine/test/feedback-trusted-command.test.ts: one run, one exact argv, and the binding
//! re-read at the moment the command would run.

use std::cell::{Cell, RefCell};

use orrery_base::OrreryError;
use orrery_model::FeedbackReasonCode;
use pretty_assertions::assert_eq;

use super::*;
use crate::testing::lanes;

use FeedbackCommandRole::{Prepare, Verify};

fn words(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|word| (*word).to_owned()).collect()
}

fn binding() -> FeedbackBinding {
    FeedbackBinding {
        prepare: Some(words(&["pnpm", "install", "--offline"])),
        verify: vec![words(&["pnpm", "test"]), words(&["pnpm", "run", "lint"])],
        ..lanes::binding()
    }
}

fn admitted() -> FeedbackAdmittedBinding {
    FeedbackAdmittedBinding {
        binding_id: "fb-1".to_owned(),
        binding_revision: 4,
    }
}

fn problem(binding: Option<&FeedbackBinding>, role: FeedbackCommandRole, argv: &[&str]) -> Option<String> {
    feedback_trusted_command_problem(&admitted(), binding, role, &words(argv))
}

#[test]
fn allows_exactly_the_bindings_own_vectors_for_their_role() {
    let binding = binding();
    for (role, argv) in [
        (Verify, &["pnpm", "test"][..]),
        (Verify, &["pnpm", "run", "lint"]),
        (Prepare, &["pnpm", "install", "--offline"]),
    ] {
        assert_eq!(problem(Some(&binding), role, argv), None);
    }
}

#[test]
fn refuses_any_other_argv_a_prefix_or_an_extension_and_a_vector_under_the_other_role() {
    let binding = binding();
    for argv in [
        &["pnpm"][..],
        &["pnpm", "test", "--", "-u"],
        &["pnpm test"],
        &["sh", "-c", "pnpm test"],
        &[],
    ] {
        let expected = "binding fb-1 has no such verify command";
        assert_eq!(problem(Some(&binding), Verify, argv).as_deref(), Some(expected));
    }
    let no_prepare = Some("binding fb-1 has no such prepare command");
    assert_eq!(
        problem(Some(&binding), Prepare, &["pnpm", "test"]).as_deref(),
        no_prepare
    );
    let without = FeedbackBinding {
        prepare: None,
        ..binding
    };
    let install = &["pnpm", "install", "--offline"];
    assert_eq!(problem(Some(&without), Prepare, install).as_deref(), no_prepare);
}

#[test]
fn refuses_once_the_binding_is_gone_changed_disabled_or_suspended() {
    let changed = |change: fn(&mut FeedbackBinding)| {
        let mut binding = binding();
        change(&mut binding);
        Some(binding)
    };
    for (binding, expected) in [
        (None, "binding fb-1 is gone"),
        (changed(|b| b.binding_id = "fb-2".to_owned()), "binding fb-1 is gone"),
        (changed(|b| b.revision = 5), "binding fb-1 is at revision 5, not 4"),
        (
            changed(|b| {
                b.revision = 5;
                b.state = FeedbackBindingState::Disabled;
            }),
            "binding fb-1 is at revision 5, not 4",
        ),
        (
            changed(|b| {
                b.state = FeedbackBindingState::Suspended;
                b.reason = Some(FeedbackReasonCode::ProfileChanged);
            }),
            "binding fb-1 is suspended",
        ),
    ] {
        let found = problem(binding.as_ref(), Verify, &["pnpm", "test"]);
        assert_eq!(found.as_deref(), Some(expected));
    }
}

#[tokio::test(flavor = "local")]
async fn names_its_binding_and_revision_and_rereads_the_binding_on_every_confirm() {
    let now = Rc::new(RefCell::new(Some(binding())));
    let reads = Rc::new(Cell::new(0));
    let (reading, stored) = (reads.clone(), now.clone());
    let read: FeedbackBindingReader = Rc::new(move || {
        reading.set(reading.get() + 1);
        let binding = stored.borrow().clone();
        Box::pin(async move { Ok(binding) })
    });
    let grant = FeedbackTrustedCommand::new(admitted(), Verify, words(&["pnpm", "test"]), read);
    assert_eq!(grant.source, "feedback-trigger:fb-1@4");
    assert!(grant.confirm().await.unwrap());
    now.replace(Some(FeedbackBinding {
        revision: 5,
        ..lanes::disabled()
    }));
    assert!(!grant.confirm().await.unwrap());
    now.replace(None);
    assert!(!grant.confirm().await.unwrap());
    assert_eq!(reads.get(), 3);
}

#[tokio::test(flavor = "local")]
async fn fails_which_the_session_takes_as_a_refusal_when_the_binding_cannot_be_read() {
    let read: FeedbackBindingReader = Rc::new(|| Box::pin(async { Err(OrreryError::plain("CONFIG_INVALID")) }));
    let grant = FeedbackTrustedCommand::new(admitted(), Verify, words(&["pnpm", "test"]), read);
    assert_eq!(grant.confirm().await.unwrap_err().message(), "CONFIG_INVALID");
}
