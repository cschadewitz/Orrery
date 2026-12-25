//! Claude's permission mode: every Claude session Orrery opens is in Manual, so each call comes to Orrery.

use orrery_base::ErrorCode;
use orrery_contracts::agents::ConfigOptionValue;
use orrery_contracts::agents::model::SessionConfigOption;
use pretty_assertions::assert_eq;

use super::*;

fn mode(session: &Rc<dyn AgentSession>) -> String {
    let options = session.config_options();
    let mode = options.into_iter().find_map(|option| match option {
        SessionConfigOption::Select(select) if select.id == "mode" => Some(select.current_value),
        _ => None,
    });
    mode.expect("a mode")
}

#[test]
fn starts_claude_in_auto_mode_when_orrery_does_not_pin_it_where_a_call_orrery_denies_runs_without_asking() {
    // Pinned so a change in the adapter's default is noticed: this is what Orrery's pin answers.
    adapted(async |p| {
        remember(p, &json!({}));
        let person = Person::declining();
        let session = open_with(p, &plain(p, always("deny")), &person, None).await;
        assert_eq!(mode(&session), "auto");
        mark(&session).await;
        assert_eq!(marks(p), 1);
        assert_eq!(person.titles(), [""; 0]);
        close(session).await;
    });
}

#[test]
fn runs_every_claude_session_in_manual_mode_so_a_call_goes_to_orrerys_policy() {
    adapted(async |p| {
        remember(p, &json!({}));
        // Denied by Orrery's policy: not run, and nobody asked.
        let person = Person::declining();
        let session = open(p, &plain(p, always("deny")), &person).await;
        assert_eq!(mode(&session), "default");
        mark(&session).await;
        assert_eq!(marks(p), 0);
        assert_eq!(person.titles(), [""; 0]);
        // Orrery does not switch it out of Manual.
        for other in ["auto", "bypassPermissions"] {
            let set = session.set_config_option("mode", ConfigOptionValue::Choice(other.to_owned()));
            assert_eq!(set.await.unwrap_err().code(), &ErrorCode::NotSupported);
        }
        assert_eq!(mode(&session), "default");
        close(session).await;

        // Asked about under Orrery's default policy: the ask reaches the person, is refused, and nothing runs.
        let mut spec = plain(p, json!({}));
        spec.as_object_mut().unwrap().remove("permissions");
        let session = open(p, &spec, &person).await;
        mark(&session).await;
        assert_eq!(person.titles(), [COMMAND]);
        assert_eq!(marks(p), 0);
        close(session).await;

        // Allowed by an Orrery rule: runs without asking.
        let session = open(p, &plain(p, permitting()), &person).await;
        mark(&session).await;
        assert_eq!(marks(p), 1);
        assert_eq!(person.titles(), [COMMAND]);
        close(session).await;
    });
}

#[test]
fn pins_a_checkouts_own_starting_mode_back_to_manual() {
    adapted(async |p| {
        remember(p, &json!({}));
        p.write(
            "workspace/.claude/settings.json",
            r#"{"permissions":{"defaultMode":"acceptEdits"}}"#,
        );
        let session = open(p, &plain(p, always("deny")), &Person::declining()).await;
        assert_eq!(mode(&session), "default");
        mark(&session).await;
        assert_eq!(marks(p), 0);
        close(session).await;
    });
}

#[test]
fn pins_a_session_it_loads_to_manual_too_and_the_loaded_session_asks_orrery() {
    adapted(async |p| {
        remember(p, &json!({}));
        let person = Person::declining();
        // A session Orrery did not pin: Claude Code records it in auto.
        let first = open_with(p, &plain(p, always("allow")), &person, None).await;
        assert_eq!(mode(&first), "auto");
        mark(&first).await;
        assert_eq!(marks(p), 1);
        let id = first.acp_session_id().to_owned();
        close(first).await;

        // Loaded through the factory, with recovery required, it opens in Manual and Orrery's deny holds.
        let mut options = options(p, &plain(p, always("deny")), &person);
        options.resume_session_id = Some(id);
        options.require_context_recovery = true;
        let loaded = try_open_from(p, "orrery", options).await.expect("a session");
        assert_eq!(mode(&loaded), "default");
        mark(&loaded).await;
        assert_eq!(marks(p), 1);
        assert_eq!(person.titles(), [""; 0]);
        close(loaded).await;
    });
}

#[test]
fn pins_a_hooked_claude_session_to_manual_too() {
    adapted(async |p| {
        let session = open(p, &hooked(p, json!({})), &Person::declining()).await;
        assert_eq!(mode(&session), "default");
        close(session).await;
    });
}
