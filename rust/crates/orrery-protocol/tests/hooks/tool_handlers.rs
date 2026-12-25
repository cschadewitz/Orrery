//! `hooks-tool-handlers-1943.test.ts` (protocol 2.135): the `orrery` handler's allow-list is the
//! registry's, and what the wire has of a hook's `via`.
//!
//! The model lists the registry's read tools by name, since it cannot read this crate; these tests hold
//! that list equal to the registry, so a read tool that gains an effect, or a new read tool, fails here
//! rather than reaching a hook.

use orrery_base::json;
use orrery_model::hooks::{HookOrreryToolKind, hook_orrery_tool_kind};
use orrery_model::{HOOK_ORRERY_READ_TOOLS, HOOK_ORRERY_RUN_TOOLS, HOOK_ORRERY_WITHHELD_READ_TOOLS};
use orrery_protocol::generated::hooks::HookViewHandler;
use orrery_protocol::version::is_compatible;
use orrery_protocol::{
    HOOK_VIA_SINCE, HOOK_VIEW_SCHEMA, HookViaSince, OPERATOR_TOOLS, OperatorToolAudience, OperatorToolDefinition,
    OperatorToolEffect, PROTOCOL_VERSION, ProtocolVersion, RUN_SUMMARY_VIEW_SCHEMA,
};

use super::accepts;

fn tool(name: &str) -> &'static OperatorToolDefinition {
    OPERATOR_TOOLS.iter().find(|tool| tool.name == name).unwrap()
}

/// A coordinator-only read (the peer inbox, #1890) is never a hook's: no peer body reaches a hook. The
/// agent-designed UI reads (#1973) are withheld from hooks by name, a choice of its own.
fn hook_readable(tool: &OperatorToolDefinition) -> bool {
    tool.effect == OperatorToolEffect::Read
        && tool.audience != OperatorToolAudience::Coordinator
        && !HOOK_ORRERY_WITHHELD_READ_TOOLS.contains(&tool.name)
}

fn sorted(names: impl IntoIterator<Item = &'static str>) -> Vec<&'static str> {
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_unstable();
    names
}

#[test]
fn a_hook_is_withheld_exactly_the_agent_designed_ui_reads_and_the_keyed_command_lookup() {
    let ui_reads = OPERATOR_TOOLS
        .iter()
        .filter(|tool| tool.method().starts_with("ui.") && tool.effect == OperatorToolEffect::Read)
        .map(|tool| tool.name);
    assert_eq!(
        sorted(HOOK_ORRERY_WITHHELD_READ_TOOLS.iter().copied()),
        sorted(ui_reads.chain(["get_command_status"]))
    );
    // Each is a registry read for every audience.
    for name in HOOK_ORRERY_WITHHELD_READ_TOOLS {
        let withheld = tool(name);
        assert_eq!(withheld.effect, OperatorToolEffect::Read, "{name}");
        assert_eq!(withheld.audience, OperatorToolAudience::All, "{name}");
        assert_eq!(hook_orrery_tool_kind(name), None, "{name}");
    }
}

#[test]
fn a_hook_may_read_exactly_the_registrys_read_tools_for_every_audience() {
    let reads = OPERATOR_TOOLS.iter().filter(|tool| hook_readable(tool));
    assert_eq!(
        sorted(HOOK_ORRERY_READ_TOOLS.iter().copied()),
        sorted(reads.map(|tool| tool.name))
    );
}

#[test]
fn a_hook_has_no_tool_with_an_effect_but_cancel_run_and_pause_as_run_tools() {
    for tool in OPERATOR_TOOLS {
        let expected = if hook_readable(tool) {
            Some(HookOrreryToolKind::Read)
        } else if HOOK_ORRERY_RUN_TOOLS.contains(&tool.name) {
            Some(HookOrreryToolKind::Run)
        } else {
            None
        };
        assert_eq!(hook_orrery_tool_kind(tool.name), expected, "{}", tool.name);
    }
    assert_eq!(tool("cancel_run").method(), "operator.cancel");
}

#[test]
fn a_hook_is_never_offered_the_coordinators_peer_inbox_tools() {
    for name in ["read_peer_inbox", "ack_peer_messages"] {
        assert_eq!(tool(name).audience, OperatorToolAudience::Coordinator, "{name}");
        assert_eq!(hook_orrery_tool_kind(name), None, "{name}");
    }
}

#[test]
fn a_hooks_via_is_known_since_2_135() {
    assert_eq!(HOOK_VIA_SINCE, HookViaSince { major: 2, minor: 135 });
    let since = ProtocolVersion {
        major: HOOK_VIA_SINCE.major,
        minor: HOOK_VIA_SINCE.minor,
    };
    assert!(is_compatible(&since, &PROTOCOL_VERSION));
}

#[test]
fn a_run_view_takes_a_hooks_via_and_the_handler_kinds_include_mcp_and_orrery() {
    let cancelled_by = json!({
        "principalId": "owner",
        "via": { "hook": "workflow/flow/stop-on-fail", "delivery": "hd_0123456789ABCDEFGHJKMNPQRS" },
    });
    let schema = RUN_SUMMARY_VIEW_SCHEMA.field("cancelledBy").unwrap();
    assert_eq!(schema.parse(&cancelled_by).unwrap(), cancelled_by);
    let kinds: Vec<_> = HookViewHandler::ALL.iter().map(|kind| kind.as_str()).collect();
    assert_eq!(kinds, ["command", "http", "mcp", "orrery"]);
    let handler = HOOK_VIEW_SCHEMA.field("handler").unwrap();
    assert!(kinds.iter().all(|kind| accepts(handler, &json!(kind))));
}
