//! From packages/daemon/test/live-session-1144.test.ts: `runs.liveSession` and `runs.controlSession`
//! (#1144), a running step's live agent session. #1181's suite says the same of the same harness, so
//! what the two check is in `support::live`.

mod support;

use orrery_testkit::local;

use support::live;

#[test]
fn are_control_methods_and_the_event_is_withheld_from_older_readers() {
    live::are_control_methods_withheld_from_older_readers();
}

#[test]
fn reads_a_running_steps_session_applies_a_control_and_records_it_with_the_actor() {
    local(live::reads_applies_and_records());
}

#[test]
fn refuses_modes_orrery_does_not_offer_controls_the_session_does_not_take_and_records_no_refusal() {
    local(live::refuses_and_records_no_refusal());
}

#[test]
fn has_no_live_session_for_an_agent_that_offers_no_controls() {
    local(live::has_none_without_controls());
}
