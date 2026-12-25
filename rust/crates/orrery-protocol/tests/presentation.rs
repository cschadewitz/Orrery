//! How a client is shown the configuration form and the agents, against TypeScript's answers
//! (rust/vectors/protocol/presentation.rec.mjs).

use orrery_js::json as js;
use orrery_protocol::generated::agents::{AGENTS_LIST_RESULT_SCHEMA, SESSION_SLOTS_VIEW_SCHEMA};
use orrery_protocol::generated::config::CONFIG_FIELD_SHAPE_SCHEMA;
use orrery_protocol::{AgentsListResult, ConfigFieldShape, agent_kind_of, with_config_presentation};
use orrery_schema::Schema;
use orrery_vectors::{Answer, load};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

#[test]
fn a_form_schema_is_presented_as_typescript_presents_it() {
    load("protocol/presentation.config").check_values(|case| {
        let shape: ConfigFieldShape = js::from_value(js::parse(&case.input).unwrap()).unwrap();
        let presented = js::to_value(&with_config_presentation(shape));
        assert_eq!(CONFIG_FIELD_SHAPE_SCHEMA.safe_parse(&presented).unwrap(), presented);
        // No client hint, only what every client can draw.
        let text = js::stringify(&presented);
        assert!(!text.contains("\"control\"") && !text.contains("\"drawnIn\""));
        Answer::Output(text)
    });
}

/// The place of a field: the names of the object fields, `item`, `value` and branches on the way.
fn at<'a>(shape: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(shape, |shape, step| &shape[*step])
}

#[test]
fn only_a_key_with_an_entry_of_its_own_has_a_presentation() {
    let cases = load("protocol/presentation.config");
    let shape: ConfigFieldShape = cases.cases()[0].input();
    let shown = js::to_value(&with_config_presentation(shape));
    let command = ["fields", "agents", "item", "branches", "local", "fields", "command"];
    // A variant's fields are spelled as the union's own, so `command` finds `agents[].command`.
    assert_eq!(at(&shown, &command)["presentation"]["label"], "Command");
    let agents = &at(&shown, &command[..2])["presentation"];
    assert_eq!(
        (&agents["label"], &agents["tier"], agents.get("group")),
        (&json!("Agents"), &json!("default"), None)
    );
    assert!(agents["help"].is_string());
    for without in [&[][..], &command[..3], &command[..5], &["fields", "roles", "value"]] {
        assert_eq!(at(&shown, without).get("presentation"), None, "{without:?}");
    }
}

#[test]
fn a_commands_kind_is_the_one_typescript_finds() {
    load("protocol/presentation.agent-kind").check(|case| {
        let (kind, command, args): (String, String, Vec<String>) = case.input();
        Answer::json(agent_kind_of(&kind, &command, &args))
    });
}

/// `agents.list` as a 2.18 client declares it: no `pools`, no `inUse.remotes`.
fn client_218() -> Schema {
    let in_use = SESSION_SLOTS_VIEW_SCHEMA.field("inUse").unwrap().omit(&["remotes"]);
    let slots = SESSION_SLOTS_VIEW_SCHEMA.extend("inUse", in_use);
    let optional = orrery_schema::Node::new(orrery_schema::Kind::Optional(slots));
    AGENTS_LIST_RESULT_SCHEMA
        .omit(&["pools"])
        .extend("sessionSlots", Schema::build(optional))
}

/// #1237: pools are two optional fields, which an older daemon does not send and an older client drops.
#[test]
fn pools_are_read_by_a_client_of_today_and_dropped_by_one_from_before_them() {
    let older = client_218();
    load("protocol/presentation.agents-list").check_values(|case| {
        let input = js::parse(&case.input).unwrap();
        let schema = if input["client"] == "2.18" {
            &older
        } else {
            &AGENTS_LIST_RESULT_SCHEMA
        };
        Answer::Output(js::stringify(&match schema.safe_parse(&input["value"]) {
            Ok(value) => {
                // What the daemon holds loses nothing.
                let held: AgentsListResult = js::from_value(value.clone()).unwrap();
                assert_eq!(js::to_value(&held), value);
                json!({ "value": value })
            }
            Err(refusal) => {
                let issues = refusal.issues.iter();
                let issues = issues.map(|issue| json!({ "path": issue.dotted(), "message": issue.message }));
                json!({ "issues": Value::from_iter(issues) })
            }
        }))
    });
}
