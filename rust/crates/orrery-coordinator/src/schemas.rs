//! What a tool accepts and answers, as the coordinator's gateway narrows it for a model.

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject};
use orrery_protocol::{OperatorOperation, OperatorToolDefinition, OperatorToolEffect};
use orrery_schema::{Io, Kind, Node, Rule, Schema};

/// A tool's arguments as JSON Schema.
pub(crate) type InputSchema = IndexMap<String, Json>;

/// `{ ...z.toJSONSchema(schema, { io: "input", unrepresentable: "any" }), type: "object" }`
pub(crate) fn input_json_schema(schema: &Schema) -> InputSchema {
    let mut input: InputSchema = match schema.to_json_schema(Io::Input) {
        Json::Object(input) => input.into_iter().collect(),
        _ => InputSchema::new(),
    };
    input.insert("type".to_owned(), "object".into());
    input
}

/// The optional `daemon` argument of a tool that may name a linked daemon.
pub(crate) fn daemon_argument(description: &str) -> Schema {
    let id = Node::new(Kind::String).with_checks([Rule::MinLength(1.0), Rule::MaxLength(256.0)]);
    Schema::build(Node::new(Kind::Optional(Schema::build(id))).describe(description))
}

/// The tool's arguments as the model gives them: the operator target is the gateway's to fill in, and
/// so is an action's retry key (derived from the action id). A model that sends either is refused by
/// the strict schema, and so is one that sends a coordinator record (#1893), which no public command
/// takes, so it can never state a different thread, action or key.
pub(crate) fn model_input(tool: &OperatorToolDefinition) -> Schema {
    let input = tool.input_schema();
    if !matches!(input.node().kind, Kind::Object(_)) {
        return input;
    }
    let mut omit = Vec::new();
    if input.has_field("target") {
        omit.push("target");
    }
    if tool.effect != OperatorToolEffect::Read && input.has_field("retry") {
        omit.push("retry");
    }
    if omit.is_empty() { input } else { input.omit(&omit) }
}

/// The tool's arguments with routing (#1899): [`model_input`] and an optional `daemon`, on every tool
/// but `list_daemons` (which lists them all).
pub(crate) fn routed_input(tool: &OperatorToolDefinition, description: &str) -> Schema {
    let input = model_input(tool);
    if tool.operation == OperatorOperation::Daemons || !matches!(input.node().kind, Kind::Object(_)) {
        return input;
    }
    input.extend("daemon", daemon_argument(description))
}

/// `tool.output.safeParse(raw)`: the answer without what the operation's contract does not name.
pub(crate) fn tool_output(tool: &OperatorToolDefinition, raw: &Json) -> Option<Json> {
    tool.output_schema().safe_parse(raw).ok()
}

/// `modelInput(tool).safeParse(args)`
pub(crate) fn tool_input(tool: &OperatorToolDefinition, args: &Json) -> Option<JsonObject> {
    match model_input(tool).safe_parse(args) {
        Ok(Json::Object(args)) => Some(args),
        _ => None,
    }
}
