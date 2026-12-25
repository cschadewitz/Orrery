//! The wire contract's own logic, against what TypeScript answers (rust/vectors/protocol/wire.rec.mjs).

use orrery_js::json::{self, Value};
use orrery_model::{RunOutcome, RunStatus, StepStatus};
use orrery_protocol::version::ProtocolVersion;
use orrery_protocol::{
    CLIENT_PROTOCOL, CLIENT_PROTOCOL_WINDOW, DaemonCapability, Deployment, PREVIOUS_PROTOCOL, PROTOCOL_VERSION,
    PROTOCOL_WINDOW, ProtocolFault, ProtocolOnlyErrorCode, ProtocolWindow, RunDisplayContext, WaitKind,
    announced_capabilities, daemon_relation, deployment_for_reader, describe_protocol_refusal, display_status_for_run,
    display_status_for_step, event_type_readable, hello_offer, is_compatible, negotiate_protocol, parse_message,
    protocol_error, socket_url_for, wait_kind, window_of, without_trailing_slashes,
};
use orrery_vectors::{Answer, load};
use serde::Deserialize;
use serde_json::json;

fn v(major: i64, minor: i64) -> ProtocolVersion {
    ProtocolVersion { major, minor }
}

#[derive(Deserialize)]
struct Window {
    current: ProtocolVersion,
    previous: Option<ProtocolVersion>,
}

impl Window {
    fn made(self) -> orrery_base::Result<ProtocolWindow> {
        window_of(self.current, self.previous)
    }
}

/// An object without the fields that are `null`, as `JSON.stringify` leaves out `undefined`.
fn present(mut value: Value) -> Value {
    if let Value::Object(object) = &mut value {
        object.retain(|_, value| !value.is_null());
    }
    value
}

#[test]
fn reads_frames() {
    load("protocol/wire.parse-message").check(|case| Answer::json(&parse_message(&case.input::<String>())));
}

#[test]
fn writes_errors() {
    #[derive(Deserialize)]
    struct Input {
        code: String,
        message: String,
        details: Option<orrery_base::JsonObject>,
    }
    load("protocol/wire.protocol-error").check(|case| {
        let input: Input = case.input();
        let fault = ProtocolFault {
            code: ProtocolOnlyErrorCode::parse(&input.code).unwrap(),
            message: input.message.clone(),
            details: input.details.clone(),
        };
        Answer::json(&[
            protocol_error(input.code, input.message, input.details),
            fault.to_error(),
        ])
    });
}

#[test]
fn finds_a_fault_in_a_result() {
    let fault = ProtocolFault::new(ProtocolOnlyErrorCode::InputStale, "moved");
    let error = orrery_base::OrreryError::from(fault.clone());
    assert_eq!(ProtocolFault::of(&error), Some(&fault));
    assert_eq!(error.message(), "moved");
    assert_eq!(ProtocolFault::of(&orrery_base::OrreryError::plain("moved")), None);
}

#[test]
fn a_window_spans_one_major() {
    load("protocol/wire.window").check(|case| match case.input::<Window>().made() {
        Ok(window) => Answer::json(&present(
            json!({ "current": window.current, "previous": window.previous }),
        )),
        Err(error) => Answer::error(None, &error.message(), None),
    });
}

#[test]
fn negotiates() {
    #[derive(Deserialize)]
    struct Input {
        offered: Vec<ProtocolVersion>,
        window: Window,
    }
    load("protocol/wire.negotiate").check(|case| {
        let Input { offered, window } = case.input();
        let window = window.made().unwrap();
        let (protocol, fallback) = hello_offer(&window);
        let answer = negotiate_protocol(&offered, &window)
            .map(|(protocol, relation)| json!({ "protocol": protocol, "relation": relation.as_str() }));
        let relations = offered
            .iter()
            .map(|daemon| daemon_relation(daemon, &window).map(|relation| relation.as_str()));
        Answer::json(&json!({
            "answer": answer,
            "refusal": describe_protocol_refusal(&offered, &window),
            "relations": relations.collect::<Vec<_>>(),
            "offer": present(json!({ "protocol": protocol, "fallback": fallback })),
        }))
    });
}

#[test]
fn this_build_s_window() {
    assert_eq!(PROTOCOL_WINDOW, window_of(PROTOCOL_VERSION, PREVIOUS_PROTOCOL).unwrap());
    assert_eq!(
        CLIENT_PROTOCOL_WINDOW,
        window_of(CLIENT_PROTOCOL, PREVIOUS_PROTOCOL).unwrap()
    );
    // 2.1 adds only the daemon's reading of `fallback`; no client depends on it.
    assert_eq!(CLIENT_PROTOCOL, v(2, 0));
    assert!(is_compatible(&CLIENT_PROTOCOL, &PROTOCOL_VERSION));
    assert!(is_compatible(&PROTOCOL_VERSION, &PROTOCOL_VERSION));
}

#[test]
fn withholds_newer_event_types() {
    #[derive(Deserialize)]
    struct Input {
        r#type: String,
        reader: Option<ProtocolVersion>,
    }
    load("protocol/wire.event-type").check(|case| {
        let input: Input = case.input();
        Answer::json(&event_type_readable(&input.r#type, input.reader.as_ref()))
    });
}

#[test]
fn withholds_a_container_deployment() {
    #[derive(Deserialize)]
    struct Input {
        deployment: Deployment,
        reader: ProtocolVersion,
    }
    load("protocol/wire.deployment").check(|case| {
        let input: Input = case.input();
        Answer::json(&deployment_for_reader(&input.deployment, &input.reader))
    });
}

#[test]
fn announces_only_what_released_clients_know() {
    load("protocol/wire.capabilities")
        .check(|case| Answer::json(&announced_capabilities(case.input::<Vec<DaemonCapability>>())));
}

#[test]
fn folds_statuses() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Run {
        status: RunStatus,
        outcome: Option<RunOutcome>,
        waiting_on: Option<String>,
        #[serde(default)]
        lease_lapsed: bool,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Step {
        status: StepStatus,
        waiting_on: Option<String>,
    }
    load("protocol/wire.wait-kind").check(|case| {
        Answer::json(match wait_kind(case.input::<Option<String>>().as_deref()) {
            WaitKind::Human => "human",
            WaitKind::Dependency => "dependency",
            WaitKind::Work => "work",
        })
    });
    load("protocol/wire.run-status").check(|case| {
        let run: Run = case.input();
        let context = RunDisplayContext {
            waiting_on: run.waiting_on.as_deref(),
            lease_lapsed: run.lease_lapsed,
        };
        Answer::json(&display_status_for_run(run.status, run.outcome, context))
    });
    load("protocol/wire.step-status").check(|case| {
        let step: Step = case.input();
        Answer::json(&display_status_for_step(step.status, step.waiting_on.as_deref()))
    });
}

#[test]
fn makes_service_urls() {
    load("protocol/wire.url").check(|case| {
        let url: String = case.input();
        Answer::json(&[without_trailing_slashes(&url), &socket_url_for(&url)])
    });
}

#[test]
fn preprocesses_a_hello_result() {
    use orrery_protocol::handshake::known_capabilities;
    use orrery_protocol::legacy_wire::reading_legacy_version;
    for case in load("protocol/wire.hello-result").cases() {
        let answer: Value = case.answer.output();
        let Some(expected) = answer.get("data") else { continue };
        let mut read = reading_legacy_version(case.input());
        read["capabilities"] = known_capabilities(read["capabilities"].take());
        for key in ["orreryVersion", "orcaVersion", "capabilities"] {
            assert_eq!(read.get(key), expected.get(key), "{}: {key}", case.name);
        }
    }
    let kept = known_capabilities(json!([1, "nope", "runs.read"]));
    assert_eq!(json::stringify(&kept), r#"[1,"runs.read"]"#);
}
