//! Pools on `agents.list` (#1237, protocol 2.19): two optional fields, as
//! packages/protocol/test/agents-pools-1237.test.ts has them. A 2.18 daemon's result still reads, and a 2.18
//! client, which has the same schemas without the new keys, reads a 2.19 result and drops them.

use orrery_protocol::AgentsListResult;
use orrery_protocol::generated::agents::{AGENTS_LIST_RESULT_SCHEMA, SESSION_SLOTS_VIEW_SCHEMA};
use orrery_schema::{Parse, Schema};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn old() -> Value {
    json!({
        "agents": [],
        "claims": [],
        "sessionSlots": {
            "limits": { "agents": {}, "hosts": {} },
            "inUse": { "total": 1, "agents": { "worker": 1 }, "hosts": { "local": 1 } },
            "queued": 0,
        },
        "asOf": "2026-12-01T00:00:00.000Z",
    })
}

fn new() -> Value {
    let mut new = old();
    new["sessionSlots"]["inUse"]["remotes"] = json!({ "box-a": 1 });
    new["pools"] = json!([{
        "id": "builders",
        "name": "Builders",
        "members": [
            { "id": "box-a", "name": "Box A", "draining": true, "capKnown": false },
            { "id": "box-b", "draining": false, "cap": 2, "capKnown": true },
        ],
    }]);
    new
}

/// `agents.list` as a 2.18 client declares it: no `pools`, no `inUse.remotes`.
fn client_of_218() -> Schema {
    let in_use = SESSION_SLOTS_VIEW_SCHEMA.field("inUse").unwrap().omit(&["remotes"]);
    let slots = SESSION_SLOTS_VIEW_SCHEMA.extend("inUse", in_use);
    AGENTS_LIST_RESULT_SCHEMA.omit(&["pools"]).extend("sessionSlots", slots)
}

#[test]
fn reads_a_result_with_the_pool_fields() {
    assert_eq!(AGENTS_LIST_RESULT_SCHEMA.safe_parse(&new()).unwrap(), new());
    let read = AgentsListResult::parse(&new()).unwrap();
    assert_eq!(serde_json::to_value(&read).unwrap(), new());
    assert_eq!(read.pools.unwrap()[0].members[1].cap, Some(2));
    assert_eq!(read.session_slots.unwrap().in_use.remotes.unwrap()["box-a"], 1);
}

#[test]
fn an_older_daemons_result_has_them_absent_and_not_empty() {
    assert_eq!(AGENTS_LIST_RESULT_SCHEMA.safe_parse(&old()).unwrap(), old());
    let read = AgentsListResult::parse(&old()).unwrap();
    // Written again, neither key appears.
    assert_eq!(serde_json::to_value(&read).unwrap(), old());
    assert_eq!(read.pools, None);
    assert_eq!(read.session_slots.unwrap().in_use.remotes, None);
}

#[test]
fn an_older_client_drops_what_it_does_not_know() {
    assert_eq!(client_of_218().safe_parse(&new()).unwrap(), old());
}

#[test]
fn refuses_a_member_whose_cap_is_not_a_positive_whole_number() {
    for (cap, taken) in [
        (json!(1), true),
        (json!(0), false),
        (json!(-1), false),
        (json!(1.5), false),
    ] {
        let mut result = new();
        let member = json!({ "id": "x", "draining": false, "cap": cap, "capKnown": true });
        result["pools"] = json!([{ "id": "p", "members": [member] }]);
        assert_eq!(AGENTS_LIST_RESULT_SCHEMA.accepts(&result), taken, "{cap}");
        assert_eq!(AgentsListResult::parse(&result).is_ok(), taken, "{cap}");
    }
}
