//! packages/protocol/src/dashboard-sessions.ts: the checks of its schemas.

use std::collections::HashSet;

use orrery_js::date;
use orrery_js::json::Value;
use orrery_js::uri::Url;
use orrery_schema::{Function, RefineCtx, Segment};

pub use crate::generated::dashboard_sessions::*;

fn rows<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value[name].as_array().map_or(&[], Vec::as_slice)
}

fn is_named_once(rows: &[Value], key: &str) -> bool {
    let mut names = HashSet::new();
    rows.iter().all(|row| names.insert(&row[key]))
}

fn check_status(status: &Value, ctx: &mut RefineCtx) {
    let listeners = rows(status, "listeners");
    if status["served"] == false && !listeners.is_empty() {
        ctx.add_issue(["listeners"], "a dashboard that is not served has no listener");
    }
    if !is_named_once(listeners, "name") {
        ctx.add_issue(["listeners"], "a listener is named once");
    }
    for (index, listener) in listeners.iter().enumerate() {
        if listener.get("fingerprint").is_some() && listener["name"] != "lan" {
            let path: [Segment; 3] = ["listeners".into(), index.into(), "fingerprint".into()];
            ctx.add_issue(path, "only the local network listener serves a certificate of its own");
        }
    }
    if status["role"] == "standalone" && !rows(status, "members").is_empty() {
        ctx.add_issue(["members"], "a standalone daemon reads no members");
    }
}

fn check_session(row: &Value, ctx: &mut RefineCtx) {
    let at = |key: &str| row[key].as_str().and_then(date::parse);
    let before = |one: &str, other: &str| at(one).zip(at(other)).is_some_and(|(one, other)| one < other);
    if before("lastSeenAt", "createdAt") {
        ctx.add_issue(["lastSeenAt"], "a session is seen after it is made");
    }
    if before("expiresAt", "idleExpiresAt") {
        ctx.add_issue(["idleExpiresAt"], "a session never idles past its end");
    }
}

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is(
        "protocol/src/dashboard-sessions.ts#DashboardStatusListenerSchema",
        "c39a8abdcca3b069",
        |url| {
            let url = url.as_str().and_then(|url| Url::parse(url).ok());
            // `new URL(url)` throws, and `z.url()` has said that already.
            url.is_none_or(|url| url.path() == "/dashboard/")
        },
    ),
    Function::issues(
        "protocol/src/dashboard-sessions.ts#DashboardStatusResultSchema",
        "8330e27a7d89c4da",
        check_status,
    ),
    Function::issues(
        "protocol/src/dashboard-sessions.ts#DashboardSessionRowSchema",
        "1a987577c925a6f1",
        check_session,
    ),
    Function::issues(
        "protocol/src/dashboard-sessions.ts#DashboardSessionsListResultSchema",
        "3c3f4d61f78c5a39",
        |list, ctx| {
            if !is_named_once(rows(list, "sessions"), "id") {
                ctx.add_issue(["sessions"], "a session is listed once");
            }
        },
    ),
];
