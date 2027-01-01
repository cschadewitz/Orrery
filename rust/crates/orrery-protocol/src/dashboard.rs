//! packages/protocol/src/dashboard.ts: the functions beside the generated types, and the checks of
//! its schemas.

use std::collections::HashSet;

use orrery_js::json::Value;
use orrery_schema::{Function, RefineCtx, Schema};

use crate::read_projections::{
    ProjectionDecodeResult, ProjectionRefusal, ProjectionRejectReason, projection_member, projection_other_major,
    projection_out_of_bounds,
};
use crate::{AGENT_HEALTH_STATES, DISPLAY_STATUSES};

pub use crate::generated::dashboard::*;

orrery_schema::string_enum! {
    /// What a packet carries (`DASHBOARD_PACKET_KINDS`).
    pub enum DashboardPacketKind {
        Session = "session",
        Overview = "overview",
        Runs = "runs",
        Run = "run",
        Attention = "attention",
        Agents = "agents",
        Fleet = "fleet",
        Files = "files",
    }
}

impl DashboardPacketKind {
    /// The packet that carries its data, and the one that says only `unchanged`.
    fn schemas(self) -> (&'static Schema, Option<&'static Schema>) {
        match self {
            Self::Session => (&DASHBOARD_SESSION_PACKET_SCHEMA, None),
            Self::Overview => (
                &DASHBOARD_OVERVIEW_FULL_PACKET_SCHEMA,
                Some(&DASHBOARD_OVERVIEW_UNCHANGED_PACKET_SCHEMA),
            ),
            Self::Runs => (
                &DASHBOARD_RUNS_FULL_PACKET_SCHEMA,
                Some(&DASHBOARD_RUNS_UNCHANGED_PACKET_SCHEMA),
            ),
            Self::Run => (
                &DASHBOARD_RUN_FULL_PACKET_SCHEMA,
                Some(&DASHBOARD_RUN_UNCHANGED_PACKET_SCHEMA),
            ),
            Self::Attention => (
                &DASHBOARD_ATTENTION_FULL_PACKET_SCHEMA,
                Some(&DASHBOARD_ATTENTION_UNCHANGED_PACKET_SCHEMA),
            ),
            Self::Agents => (
                &DASHBOARD_AGENTS_FULL_PACKET_SCHEMA,
                Some(&DASHBOARD_AGENTS_UNCHANGED_PACKET_SCHEMA),
            ),
            Self::Fleet => (&DASHBOARD_FLEET_PACKET_SCHEMA, None),
            Self::Files => (
                &DASHBOARD_FILES_FULL_PACKET_SCHEMA,
                Some(&DASHBOARD_FILES_UNCHANGED_PACKET_SCHEMA),
            ),
        }
    }
}

/// Whether a packet says only that nothing changed since the revision the caller named.
pub fn is_dashboard_unchanged(packet: &Value) -> bool {
    packet["data"].get("unchanged").is_some()
}

/// Validate one decoded packet. With `expected`, a well-formed packet of another kind is refused as
/// `unexpected-kind`: the answer to `dashboard.overview` is `overview` and nothing else. The value
/// returned holds only the fields this contract names.
///
/// Passing says the packet is well formed. It does not say it may be shown: the caller still
/// compares `context` with the daemon and principal it signed in to.
pub fn parse_dashboard_packet(value: &Value, expected: Option<DashboardPacketKind>) -> ProjectionDecodeResult<Value> {
    if let Some(bounds) = projection_out_of_bounds(value) {
        return Err(bounds.into());
    }
    let schema = projection_member(Some(value), "schema");
    if projection_other_major(projection_member(schema, "major"), DASHBOARD_SCHEMA_MAJOR) {
        return Err(ProjectionRejectReason::SchemaMajor.into());
    }
    let Some(kind) = projection_member(Some(value), "kind").and_then(Value::as_str) else {
        return Err(ProjectionRefusal {
            reason: ProjectionRejectReason::Invalid,
            path: Some("kind".to_owned()),
        });
    };
    let Some(kind) = DashboardPacketKind::parse(kind) else {
        return Err(ProjectionRejectReason::UnknownKind.into());
    };
    if expected.is_some_and(|expected| kind != expected) {
        return Err(ProjectionRejectReason::UnexpectedKind.into());
    }
    let data = projection_member(Some(value), "data");
    // The session and the overview say which protocol the daemon speaks; a row packet does not.
    let reported = match kind {
        DashboardPacketKind::Session => projection_member(data, "protocol"),
        DashboardPacketKind::Overview => projection_member(projection_member(data, "daemon"), "protocol"),
        _ => None,
    };
    if projection_other_major(projection_member(reported, "major"), DASHBOARD_PROTOCOL_MAJOR) {
        return Err(ProjectionRejectReason::ProtocolMajor.into());
    }
    let schema = match kind.schemas() {
        (_, Some(unchanged)) if projection_member(data, "unchanged").is_some() => unchanged,
        (full, _) => full,
    };
    Ok(schema.safe_parse(value)?)
}

/// Whether `total` is the sum of the counts `of` names. Added as the doubles they are.
fn is_total(total: &Value, counts: &Value, of: &[&str]) -> bool {
    let count = |name: &&str| counts[*name].as_f64().unwrap_or(f64::NAN);
    total.as_f64() == Some(of.iter().map(count).sum())
}

fn check_fleet_member(member: &Value, ctx: &mut RefineCtx) {
    let (state, reason) = (&member["state"], member.get("reason"));
    let heard = state == "current" || state == "stale";
    if (state == "current") != reason.is_none() {
        ctx.add_issue(["reason"], "a member says why exactly when it is not current");
    }
    if heard != member.get("overview").is_some() {
        ctx.add_issue(["overview"], "only a member that answered carries its overview");
    }
    if heard != member.get("lastHeardAt").is_some() {
        ctx.add_issue(["lastHeardAt"], "only a member that answered says when");
    }
    if state == "forbidden" && !reason.is_some_and(|reason| reason == "scope-restricted") {
        ctx.add_issue(["reason"], "a forbidden member is forbidden by the caller's scope");
    }
}

fn check_relayed_member(member: &Value, ctx: &mut RefineCtx) {
    let (state, reason) = (&member["state"], member.get("reason"));
    if (state == "current") != reason.is_none() {
        ctx.add_issue(["reason"], "a member says why exactly when it is not current");
    }
    if (state == "current") != member.get("asOf").is_some() {
        ctx.add_issue(["asOf"], "only a member that answered says when");
    }
    if (state == "forbidden") != reason.is_some_and(|reason| reason == "scope-restricted") {
        let message = "a forbidden member is forbidden by the caller's scope, and only it";
        ctx.add_issue(["reason"], message);
    }
}

fn check_row_packet(packet: &Value, ctx: &mut RefineCtx) {
    let Some(state) = packet["member"]["state"].as_str() else {
        return;
    };
    let (Some(parts), true) = (packet["data"].as_object(), state != "current") else {
        return;
    };
    if parts.contains_key("unchanged") {
        return ctx.add_issue(["data"], "only a member that answered is unchanged");
    }
    let want = if state == "forbidden" {
        "forbidden"
    } else {
        "unavailable"
    };
    for (name, part) in parts {
        if part["state"] != want {
            let message = format!("a member that is {state} is {want} throughout");
            ctx.add_issue(["data", name], message);
        }
    }
}

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/dashboard.ts#DashboardSessionDataSchema",
        "f9e98f10a8329254",
        |session| session["scope"]["workflows"] != "*" || session["scope"]["workflowsCompleteness"] == "complete",
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardRunCountsSchema",
        "668288c4fdfceac2",
        |runs| is_total(&runs["total"], &runs["counts"], DISPLAY_STATUSES),
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardAgentHealthSchema",
        "5e6587f3468ddfa9",
        |agents| is_total(&agents["total"], &agents["health"], AGENT_HEALTH_STATES),
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardHostSchema",
        "bf01b473ed25480f",
        |host| host["workstreams"].get("value").is_none(),
    ),
    Function::issues(
        "protocol/src/dashboard.ts#DashboardFleetMemberSchema",
        "0b84426c919d1e56",
        check_fleet_member,
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardFleetDataSchema.2",
        "6be6b22f8cdb2d4d",
        |data| {
            let mut ids = HashSet::new();
            data["members"]
                .as_array()
                .is_none_or(|members| members.iter().all(|member| ids.insert(&member["id"])))
        },
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardFleetDataSchema",
        "bed0b011036f47aa",
        |data| {
            let (listed, members) = (data["configuredMembers"].as_array(), data["members"].as_array());
            listed.is_none_or(|listed| !(listed.iter()).eq(members.into_iter().flatten().map(|member| &member["id"])))
        },
    ),
    Function::issues(
        "protocol/src/dashboard.ts#DashboardRelayedMemberSchema",
        "aba95922fcb9febd",
        check_relayed_member,
    ),
    Function::issues(
        "protocol/src/dashboard.ts#rowPacket",
        "0a35e630c002a04a",
        check_row_packet,
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardInvalidatedParamsSchema",
        "5cfd2d1707bf45b9",
        |params| (params["reason"] == "changed") != (params["collection"] == "session"),
    ),
];
