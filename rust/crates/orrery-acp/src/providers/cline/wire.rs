//! Cline's side of the connection as Orrery reads it.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{OrreryError, Result, json, spawn};
use orrery_contracts::acp::{AnyMessage, MessageReader, MessageStream, MessageWriter, ToolCallUpdate};
use orrery_contracts::agents::{AgentProcessHandle, ProcessLayer};
use orrery_js::json::to_value;
use serde_json::{Map, Value};

use super::asks::{cline_refusal, normalize_cline_call};
use super::{CLINE_AGENT_NAME, CLINE_CLI_VERIFIED_VERSIONS};

/// The `initialize` reply's agent, when `message` is one; `Some(None)` when the reply names none.
fn initialize_agent_info(message: &AnyMessage) -> Option<Option<&Map<String, Value>>> {
    if message.contains_key("method") {
        return None;
    }
    let result = message.get("result")?.as_object()?;
    if !result.contains_key("protocolVersion") || !result.contains_key("agentCapabilities") {
        return None;
    }
    Some(result.get("agentInfo").and_then(Value::as_object))
}

/// What Orrery's connection reads instead of a reply from an agent that is not a verified Cline.
fn unverified_agent(message: &AnyMessage, agent_id: &str) -> Option<AnyMessage> {
    let info = initialize_agent_info(message)?;
    let said = |key: &str| info.and_then(|info| info.get(key)).and_then(Value::as_str);
    let (name, version) = (said("name"), said("version"));
    if name == Some(CLINE_AGENT_NAME) && version.is_some_and(|version| CLINE_CLI_VERIFIED_VERSIONS.contains(&version)) {
        return None;
    }
    let error = format!(
        "Agent '{agent_id}' reported {} {} at initialize; Orrery opens only Cline CLI {}. Install that version with \
         auto-update off.",
        name.unwrap_or("an unnamed agent"),
        version.unwrap_or("(no version)"),
        CLINE_CLI_VERIFIED_VERSIONS.join(", ")
    );
    Some(Map::from_iter([
        ("jsonrpc".to_owned(), json!("2.0")),
        ("id".to_owned(), message.get("id").cloned().unwrap_or(Value::Null)),
        ("error".to_owned(), json!({ "code": -32603, "message": error })),
    ]))
}

/// Cline's side of the wire as Orrery reads it: the `initialize` reply checked against the
/// verified versions, each ask given the facts Orrery's policy needs, and an ask about a tool
/// outside `CLINE_ASKED_TOOLS` answered with Cline's reject option instead of being passed on.
struct ClineReader {
    readable: Box<dyn MessageReader>,
    /// Where Orrery's client writes too; one writer, so neither's messages land inside the other's.
    writable: Rc<dyn MessageWriter>,
    cwd: String,
    agent_id: String,
}

impl ClineReader {
    /// The message to pass on, or `None` for one answered here.
    fn passed(&self, mut message: AnyMessage) -> Option<AnyMessage> {
        if let Some(refused) = unverified_agent(&message, &self.agent_id) {
            return Some(refused);
        }
        if message.get("method").and_then(Value::as_str) != Some("session/request_permission") {
            return Some(message);
        }
        let id = message.get("id").filter(|id| !id.is_null()).cloned();
        let Some(Value::Object(params)) = message.get_mut("params") else {
            return Some(message);
        };
        // A request whose call is not an object is refused as invalid where it is read.
        let Some(Value::Object(call)) = params.get("toolCall") else {
            return Some(message);
        };
        let call = ToolCallUpdate(call.clone());
        if let (Some(id), Some(Value::Array(options))) = (id, params.get("options"))
            && let Some(refusal) = cline_refusal(call.title(), options)
        {
            self.answer(id, to_value(&refusal));
            return None;
        }
        // In its place, so the request keeps the order Cline wrote it in.
        params.insert(
            "toolCall".to_owned(),
            Value::Object(normalize_cline_call(call, &self.cwd).0),
        );
        Some(message)
    }

    fn answer(&self, id: Value, result: Value) {
        let writable = Rc::clone(&self.writable);
        let reply = Map::from_iter([
            ("jsonrpc".to_owned(), json!("2.0")),
            ("id".to_owned(), id),
            ("result".to_owned(), result),
        ]);
        // Nothing hears of a connection that is already closed.
        spawn(async move { drop(writable.write(reply).await) });
    }
}

#[async_trait(?Send)]
impl MessageReader for ClineReader {
    async fn read(&mut self) -> std::result::Result<Option<AnyMessage>, OrreryError> {
        while let Some(message) = self.readable.read().await? {
            if let Some(passed) = self.passed(message) {
                return Ok(Some(passed));
            }
        }
        Ok(None)
    }
}

/// A started Cline whose messages pass through `ClineReader`.
pub(super) struct ClineProcess {
    pub process: Rc<dyn AgentProcessHandle>,
    pub cwd: String,
    pub agent_id: String,
}

impl ProcessLayer for ClineProcess {
    fn inner(&self) -> &Rc<dyn AgentProcessHandle> {
        &self.process
    }

    fn stream(&self) -> Result<MessageStream> {
        let MessageStream { readable, writable } = self.process.stream()?;
        Ok(MessageStream {
            readable: Box::new(ClineReader {
                readable,
                writable: Rc::clone(&writable),
                cwd: self.cwd.clone(),
                agent_id: self.agent_id.clone(),
            }),
            writable,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use orrery_js::json::{parse, stringify};
    use orrery_testkit::local;
    use orrery_vectors::{Answer, Oracle};

    use super::*;

    /// A connection of which only what is written matters.
    #[derive(Default)]
    struct Wire(RefCell<Vec<Value>>);

    #[async_trait(?Send)]
    impl MessageWriter for Wire {
        async fn write(&self, message: AnyMessage) -> Result<()> {
            self.0.borrow_mut().push(Value::Object(message));
            Ok(())
        }
        async fn close(&self) -> Result<()> {
            Ok(())
        }
        async fn abort(&self, _: OrreryError) -> Result<()> {
            Ok(())
        }
    }

    #[async_trait(?Send)]
    impl MessageReader for Wire {
        async fn read(&mut self) -> Result<Option<AnyMessage>> {
            Ok(None)
        }
    }

    fn answer(input: &Value) -> Value {
        let Value::Object(message) = input["message"].clone() else {
            panic!("no message: {input}");
        };
        let wire = Rc::new(Wire::default());
        let reader = ClineReader {
            readable: Box::new(Wire::default()),
            writable: wire.clone(),
            cwd: "/work/here".to_owned(),
            agent_id: "a".to_owned(),
        };
        let passed = local(async move {
            let passed = reader.passed(message);
            orrery_base::next_turn().await;
            passed
        });
        json!({ "passed": Vec::from_iter(passed.map(Value::Object)), "refused": wire.0.take() })
    }

    /// The TypeScript ends the session where a call is no call at all, which is recorded as null. Here such a
    /// request is refused where it is read.
    fn check(input: &Value, theirs: &str) {
        let ours = stringify(&answer(input));
        if theirs != "null" {
            assert_eq!(ours, theirs, "{}", stringify(input));
        }
    }

    #[test]
    fn reads_what_cline_writes_as_the_typescript_does() {
        if !orrery_vectors::recorded_here("acp/guards") {
            return;
        }
        for case in orrery_vectors::load("acp/guards.wire").cases() {
            let Answer::Output(theirs) = &case.answer else {
                panic!("{:?}", case.answer);
            };
            check(&parse(&case.input).unwrap(), theirs);
        }
    }

    /// Many more, asked of the TypeScript while the test runs (`ORRERY_ORACLE=1`).
    #[test]
    fn reads_thousands_of_messages_as_the_typescript_does() {
        let Some(mut oracle) = Oracle::start("acp/guards") else {
            return;
        };
        for seed in 0..5_000 {
            let Answer::Output(told) = oracle.ask("seeded", &json!({ "name": "wire", "seed": seed }).to_string())
            else {
                panic!("no answer for {seed}");
            };
            let told = parse(&told).unwrap();
            check(&told["input"], &stringify(&told["answer"]));
        }
    }
}
