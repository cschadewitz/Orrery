//! What the MCP SDK (`@modelcontextprotocol/server` 2.6.0) checks a client's messages against, as far
//! as a server of tools reads them. `schemas.jsonl` is written by hand, in the form
//! rust/schema-export/README.md gives. It says less than the SDK of one thing: the parts of the
//! client's `elicitation` capability, which this server has no use for.

use orrery_schema::{Graph, Schema};

static GRAPH: Graph = Graph::new("orrery-mcp", include_str!("schemas.jsonl"), &[], &[]);

/// One line: a request, a notification or an answer.
pub static MESSAGE: Schema = Schema::at(&GRAPH, 24);
/// The older revisions' handshake.
pub static INITIALIZE: Schema = Schema::at(&GRAPH, 58);
/// `tools/list`.
pub static LIST_TOOLS: Schema = Schema::at(&GRAPH, 61);
/// `tools/call` of the older revisions.
pub static CALL_TOOL: Schema = Schema::at(&GRAPH, 66);
/// `tools/call` of the stateless revision, which knows no tasks.
pub static STATELESS_CALL_TOOL: Schema = Schema::at(&GRAPH, 68);
/// `notifications/cancelled`.
pub static CANCELLED: Schema = Schema::at(&GRAPH, 70);
/// What each request of the stateless revision says of its client in `_meta`.
pub static ENVELOPE: Schema = Schema::at(&GRAPH, 74);
/// `subscriptions/listen`.
pub static LISTEN: Schema = Schema::at(&GRAPH, 77);

#[cfg(test)]
static ALL: &[(&str, &Schema)] = &[
    ("Message", &MESSAGE),
    ("Initialize", &INITIALIZE),
    ("ListTools", &LIST_TOOLS),
    ("CallTool", &CALL_TOOL),
    ("StatelessCallTool", &STATELESS_CALL_TOOL),
    ("Cancelled", &CANCELLED),
    ("Envelope", &ENVELOPE),
    ("Listen", &LISTEN),
];

#[cfg(test)]
#[test]
fn the_names_are_the_schemas() {
    for (name, schema) in ALL {
        assert!(GRAPH.find(name).is_some_and(|found| found.is(schema)), "{name}");
    }
}
