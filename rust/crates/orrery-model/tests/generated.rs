//! The generated types write what they read, in the schema's order.

use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::*;

fn same<T: serde::Serialize + serde::de::DeserializeOwned>(text: &str) -> T {
    let value: T = from_value(parse(text).unwrap()).unwrap();
    assert_eq!(stringify(&to_value(&value)), text);
    value
}

#[test]
fn an_event_keeps_its_type_in_place() {
    let text = r#"{"id":"e1","seq":3,"runId":"r1","at":"2026-01-01T00:00:00.000Z","type":"run.cancelled","payload":{"reason":"stop"}}"#;
    let event: OrreryEvent = same(text);
    assert_eq!(event.event_type(), OrreryEventType::RunCancelled);
    let OrreryEventPayload::RunCancelled(payload) = &event.payload else {
        panic!("{event:?}")
    };
    let input = OrreryEventInput::new("r1", payload.clone());
    assert_eq!(input.into_event("e1", 3, "2026-01-01T00:00:00.000Z"), event);
}

#[test]
fn a_union_reads_by_its_tag_and_writes_its_constant() {
    let node: NodeDef = same(r#"{"name":"done","type":"end","outcome":"failure"}"#);
    let NodeDef::End(end) = &node else { panic!("{node:?}") };
    assert_eq!(end.outcome, EndNodeOutcome::Failure);
    assert_eq!(node.r#type(), "end");
    let node: NodeDef = same(r#"{"type":"custom:deploy","name":"d","target":"prod"}"#);
    let NodeDef::Custom(custom) = &node else {
        panic!("{node:?}")
    };
    assert_eq!(custom.extra["target"], "prod");
}

#[test]
fn a_union_without_a_tag_reads_the_option_that_fits() {
    let selector: AgentSelector = same(r#"{"role":"reviewer"}"#);
    assert!(matches!(selector, AgentSelector::Role(_)));
    let selector: AgentSelector = same(r#""claude""#);
    assert_eq!(selector, AgentSelector::String("claude".into()));
}

#[test]
fn an_unknown_tag_is_an_error() {
    let read: Result<OrreryEventPayload, _> =
        OrreryEventPayload::read(OrreryEventType::RunCreated, parse(r#"{"workflowId":7}"#).unwrap());
    assert!(read.is_err());
    let read: Result<HostSpec, _> = from_value(parse(r#"{"type":"nope"}"#).unwrap());
    assert_eq!(
        read.unwrap_err().to_string(),
        r#""nope" is not the "type" of a HostSpec"#
    );
}
