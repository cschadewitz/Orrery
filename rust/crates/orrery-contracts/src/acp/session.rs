//! Opening a session and prompting it, and the requests an agent makes of its client.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::config_option::{answered_modes, answered_options};
use super::{ContentBlock, Meta, SessionConfigOption, SessionModeState, lossy};

/// `Implementation`: who the other side says it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Implementation {
    #[serde(default, deserialize_with = "lossy::text")]
    pub name: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Empty when an agent did not say. Its name counts without one: the guards go by the name.
    #[serde(default, deserialize_with = "lossy::text", skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

impl Implementation {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Implementation {
            name: name.into(),
            title: None,
            version: version.into(),
            meta: None,
        }
    }
}

/// `initialize`. The client's capabilities are the JSON the session writes, since every one of
/// them is a fixed literal there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeRequest {
    pub protocol_version: u32,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub client_capabilities: Map<String, Value>,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub client_info: Option<Implementation>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// The agent's answer to `initialize`. The SDK does not check it, so every part may be missing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InitializeResponse {
    /// As sent: it is only logged.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub protocol_version: Value,
    #[serde(deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub agent_capabilities: Option<AgentCapabilities>,
    #[serde(deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub agent_info: Option<Implementation>,
    #[serde(
        rename = "_meta",
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// What the agent says it can do; the flags Orrery reads.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentCapabilities {
    #[serde(deserialize_with = "lossy::truthy")]
    pub load_session: bool,
    #[serde(deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub prompt_capabilities: Option<PromptCapabilities>,
    #[serde(deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub mcp_capabilities: Option<McpCapabilities>,
    #[serde(deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub session_capabilities: Option<Map<String, Value>>,
    #[serde(
        rename = "_meta",
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PromptCapabilities {
    #[serde(deserialize_with = "lossy::flag")]
    pub image: bool,
    #[serde(deserialize_with = "lossy::flag")]
    pub audio: bool,
    #[serde(deserialize_with = "lossy::flag")]
    pub embedded_context: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpCapabilities {
    #[serde(deserialize_with = "lossy::flag")]
    pub http: bool,
    #[serde(deserialize_with = "lossy::flag")]
    pub sse: bool,
    /// MCP servers reached over the ACP connection (`type: "acp"`): not in the SDK's types yet.
    #[serde(deserialize_with = "lossy::flag")]
    pub acp: bool,
}

/// `EnvVariable` and `HttpHeader`: a name and a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameValue {
    pub name: String,
    pub value: String,
}

impl NameValue {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// `McpServer`: a server the agent is told to connect to. A stdio server has no `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum McpServer {
    Remote(McpServerRemote),
    Acp(McpServerAcp),
    Stdio(McpServerStdio),
}

impl McpServer {
    pub fn name(&self) -> &str {
        match self {
            Self::Remote(s) => &s.name,
            Self::Acp(s) => &s.name,
            Self::Stdio(s) => &s.name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpRemoteTransport {
    Http,
    Sse,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerRemote {
    #[serde(rename = "type")]
    pub transport: McpRemoteTransport,
    pub name: String,
    pub url: String,
    pub headers: Vec<NameValue>,
}

/// The only `type` of [`McpServerAcp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpAcpTransport {
    Acp,
}

/// A server Orrery itself serves over the ACP connection, named by its registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAcp {
    #[serde(rename = "type")]
    pub transport: McpAcpTransport,
    pub name: String,
    pub server_id: String,
}

impl McpServerAcp {
    pub fn new(name: impl Into<String>, server_id: impl Into<String>) -> Self {
        Self {
            transport: McpAcpTransport::Acp,
            name: name.into(),
            server_id: server_id.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerStdio {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<NameValue>,
}

/// `session/new`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionRequest {
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_directories: Option<Vec<String>>,
    pub mcp_servers: Vec<McpServer>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// The answer to `session/new`, unchecked by the SDK. `session/load` answers the same without an id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NewSessionResponse {
    /// As the agent gave it. It should be a text.
    pub session_id: Option<Value>,
    /// Read only where there are no `config_options`, which replace them.
    pub modes: Option<SessionModeState>,
    pub config_options: Option<Vec<SessionConfigOption>>,
}

impl<'de> Deserialize<'de> for NewSessionResponse {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let answer = Map::deserialize(d)?;
        let given = |key| answer.get(key).filter(|value| lossy::is_truthy(value));
        let config_options = given("configOptions").map(|options| answered_options("created", Some(options)));
        let config_options = config_options.transpose().map_err(serde::de::Error::custom)?;
        let modes = match (&config_options, given("modes")) {
            (None, Some(modes)) => answered_modes(modes).map_err(serde::de::Error::custom)?,
            _ => None,
        };
        Ok(NewSessionResponse {
            session_id: answer.get("sessionId").cloned(),
            modes,
            config_options,
        })
    }
}

/// `session/load`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadSessionRequest {
    pub session_id: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_directories: Option<Vec<String>>,
    pub mcp_servers: Vec<McpServer>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// `session/prompt`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptRequest {
    pub session_id: String,
    pub prompt: Vec<ContentBlock>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// Why a turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    /// A word the protocol does not have: the SDK does not check the answer, so it reaches the log.
    Other(String),
}

impl StopReason {
    pub fn as_str(&self) -> &str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
            Self::Other(word) => word,
        }
    }
}

impl Default for StopReason {
    fn default() -> Self {
        Self::Other(String::new())
    }
}

fn stop_reason<'de, D: serde::Deserializer<'de>>(d: D) -> Result<StopReason, D::Error> {
    Ok(lossy::opt(d)?.unwrap_or_default())
}

impl From<&str> for StopReason {
    fn from(word: &str) -> Self {
        match word {
            "end_turn" => Self::EndTurn,
            "max_tokens" => Self::MaxTokens,
            "max_turn_requests" => Self::MaxTurnRequests,
            "refusal" => Self::Refusal,
            "cancelled" => Self::Cancelled,
            other => Self::Other(other.to_owned()),
        }
    }
}

impl Serialize for StopReason {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for StopReason {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::from(String::deserialize(d)?.as_str()))
    }
}

/// The answer to `session/prompt`, unchecked by the SDK.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResponse {
    /// An empty word when the agent gave no reason: the turn has ended all the same.
    #[serde(default, deserialize_with = "stop_reason")]
    pub stop_reason: StopReason,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// `session/set_config_option`: a boolean says so, a choice is named by its id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetSessionConfigOptionRequest {
    pub session_id: String,
    pub config_id: String,
    #[serde(flatten)]
    pub value: SetSessionConfigOptionValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SetSessionConfigOptionValue {
    Boolean {
        #[serde(rename = "type")]
        kind: BooleanTag,
        value: bool,
    },
    Choice {
        value: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BooleanTag {
    Boolean,
}

/// The answer to `session/set_config_option`, unchecked by the SDK: every option as it now is.
#[derive(Debug, Clone, PartialEq)]
pub struct SetSessionConfigOptionResponse {
    pub config_options: Vec<SessionConfigOption>,
}

impl<'de> Deserialize<'de> for SetSessionConfigOptionResponse {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let answer = Map::deserialize(d)?;
        let config_options = answered_options("res", answer.get("configOptions"));
        Ok(SetSessionConfigOptionResponse {
            config_options: config_options.map_err(serde::de::Error::custom)?,
        })
    }
}

/// `session/cancel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelNotification {
    pub session_id: String,
}

/// `fs/read_text_file`: the lines are 1-based.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadTextFileRequest {
    pub session_id: String,
    pub path: String,
    #[serde(default, deserialize_with = "whole_number", skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    #[serde(default, deserialize_with = "whole_number", skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// A `z.int().gte(0).max(4294967295).nullish()`: JavaScript has one kind of number, so `3.0` is 3.
fn whole_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let Some(number) = Option::<f64>::deserialize(d)? else {
        return Ok(None);
    };
    if number.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&number) {
        // In range and whole, checked just above.
        return Ok(Some(number as i64));
    }
    Err(serde::de::Error::custom(
        "expected a whole number between 0 and 4294967295",
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadTextFileResponse {
    pub content: String,
}

/// `fs/write_text_file`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteTextFileRequest {
    pub session_id: String,
    pub path: String,
    pub content: String,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// `elicitation/create`, checked and normalized. The form's own schema is read by
/// `elicitation_form` in `orrery-core`, so it stays JSON here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CreateElicitationRequest(pub Map<String, Value>);

impl CreateElicitationRequest {
    fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }

    /// `form`, `url`, or a word of the agent's own.
    pub fn mode(&self) -> &str {
        self.text("mode").unwrap_or_default()
    }

    pub fn message(&self) -> &str {
        self.text("message").unwrap_or_default()
    }

    /// The session asked for, when the question is a session's and not a request's.
    pub fn session_id(&self) -> Option<&str> {
        self.text("sessionId")
    }

    pub fn tool_call_id(&self) -> Option<&str> {
        self.text("toolCallId")
    }

    /// The form's schema, when `mode` is `form`.
    pub fn requested_schema(&self) -> Option<&Value> {
        self.0.get("requestedSchema")
    }

    pub fn meta(&self) -> Option<&Meta> {
        self.0.get("_meta").and_then(Value::as_object)
    }
}

/// The answer to `elicitation/create`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum CreateElicitationResponse {
    Accept {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<Map<String, Value>>,
    },
    Decline,
    Cancel,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_unchecked_initialize_answer_reads_as_far_as_it_goes() {
        let read: InitializeResponse = serde_json::from_value(json!({
            "protocolVersion": 1,
            "agentCapabilities": { "loadSession": "yes", "mcpCapabilities": { "acp": true }, "promptCapabilities": 4 },
            "agentInfo": { "name": "a", "version": 3 },
        }))
        .unwrap();
        let caps = read.agent_capabilities.unwrap();
        assert!(caps.load_session);
        assert!(caps.mcp_capabilities.unwrap().acp);
        assert_eq!(caps.prompt_capabilities, None);
        assert_eq!(read.agent_info, Some(Implementation::new("a", "")));
        assert_eq!(serde_json::to_value(read.agent_info).unwrap(), json!({ "name": "a" }));
    }

    fn opened(answer: Value) -> Result<NewSessionResponse, serde_json::Error> {
        serde_json::from_value(answer)
    }

    #[test]
    fn a_loosely_shaped_answer_opens_the_session() {
        let choice = |value: &str, name: &str| json!({ "value": value, "name": name });
        let read = opened(json!({
            "sessionId": "s",
            "configOptions": [
                { "id": "a", "currentValue": "x", "options": [{ "value": "x" }, { "name": "Y" }] },
                { "type": "radio", "id": "b", "name": "B", "currentValue": null, "options": [] },
                { "id": "c", "name": "C", "currentValue": true, "options": [] },
                { "type": "boolean", "id": "d", "name": "D", "currentValue": "on" },
                { "id": "e", "name": "E", "currentValue": 3, "options": [
                    { "value": "dropped", "name": "beside a group" },
                    { "group": "g", "options": [{ "name": "no value" }] },
                ] },
            ],
            // Never looked at beside `configOptions`.
            "modes": { "currentModeId": 1 },
        }))
        .unwrap();
        assert_eq!(read.modes, None);
        assert_eq!(
            serde_json::to_value(read.config_options).unwrap(),
            json!([
                { "type": "select", "currentValue": "x", "options": [choice("x", ""), choice("", "Y")], "id": "a", "name": "" },
                { "type": "select", "currentValue": "", "options": [], "id": "b", "name": "B" },
                { "type": "boolean", "currentValue": true, "id": "c", "name": "C" },
                { "type": "select", "currentValue": "on", "options": [], "id": "d", "name": "D" },
                { "type": "select", "currentValue": "3", "id": "e", "name": "E",
                    "options": [{ "group": "g", "name": "", "options": [choice("", "no value")] }] },
            ])
        );
        let modes =
            opened(json!({ "configOptions": false, "modes": { "currentModeId": null, "availableModes": [{}] } }));
        let modes = modes.unwrap().modes.unwrap();
        assert_eq!((modes.current_mode_id.as_str(), modes.available_modes.len()), ("", 1));
        assert_eq!(opened(json!({ "modes": "" })).unwrap(), NewSessionResponse::default());
    }

    /// JavaScript reads a field of a list, a text or a number as one that is not there.
    #[test]
    fn a_choice_that_is_no_object_has_no_fields() {
        let none = json!({ "value": "", "name": "" });
        let read = |options| {
            opened(json!({ "configOptions": [{ "options": options }] }))
                .unwrap()
                .config_options
        };
        let read = |options| serde_json::to_value(read(options)).unwrap()[0]["options"].take();
        assert_eq!(read(json!([[]])), json!([none]));
        assert_eq!(
            read(json!([{ "group": "g", "options": ["a", 3] }])),
            json!([{ "group": "g", "name": "", "options": [none, none] }])
        );
        let modes = opened(json!({ "modes": { "availableModes": ["ask"] } })).unwrap().modes;
        assert_eq!(modes.unwrap().available_modes.len(), 1);
    }

    /// Each text is what `normalizeSessionConfig` throws in Node.
    #[test]
    fn options_that_cannot_be_read_fail_the_open_in_the_words_of_javascript() {
        let not_there = |what: &str, first: &str| format!("Cannot read properties of {what} (reading '{first}')");
        let in_operator = |value: &str| format!("Cannot use 'in' operator to search for 'group' in {value}");
        let no_function = |what: &str| format!("{what} is not a function");
        let grouped = |options: Value| json!([{ "options": [{ "group": "g", "options": options }] }]);
        for (options, why) in [
            (json!({}), no_function("created.configOptions.map")),
            (json!("text"), no_function("created.configOptions.map")),
            (json!([null]), not_there("null", "id")),
            (json!([["a"]]), not_there("undefined", "filter")),
            (json!(["a"]), not_there("undefined", "filter")),
            (
                json!([{ "id": "a", "currentValue": "x" }]),
                not_there("undefined", "filter"),
            ),
            (json!([{ "options": null }]), not_there("null", "filter")),
            (json!([{ "options": {} }]), no_function("sdk.options.filter")),
            (json!([{ "options": [[], "x"] }]), in_operator("x")),
            (json!([{ "options": [5.5] }]), in_operator("5.5")),
            (json!([{ "options": [null] }]), in_operator("null")),
            (
                json!([{ "options": [{ "group": "g" }] }]),
                not_there("undefined", "map"),
            ),
            (grouped(json!(null)), not_there("null", "map")),
            (grouped(json!({})), no_function("g.options.map")),
            (grouped(json!([null])), not_there("null", "value")),
        ] {
            let error = opened(json!({ "configOptions": options })).unwrap_err();
            assert_eq!(error.to_string(), why, "{options}");
        }
        for (modes, why) in [
            (json!({}), not_there("undefined", "map")),
            (json!("text"), not_there("undefined", "map")),
            (json!({ "availableModes": null }), not_there("null", "map")),
            (
                json!({ "availableModes": {} }),
                no_function("created.modes.availableModes.map"),
            ),
            (json!({ "availableModes": [null] }), not_there("null", "id")),
        ] {
            let error = opened(json!({ "modes": modes })).unwrap_err();
            assert_eq!(error.to_string(), why, "{modes}");
        }
        assert!(opened(json!(null)).is_err());
        for (answer, why) in [
            (json!({}), not_there("undefined", "map")),
            (json!({ "configOptions": 1 }), no_function("res.configOptions.map")),
        ] {
            let error = serde_json::from_value::<SetSessionConfigOptionResponse>(answer).unwrap_err();
            assert_eq!(error.to_string(), why);
        }
    }

    #[test]
    fn a_turn_may_end_without_a_reason() {
        let read = |answer| serde_json::from_value::<PromptResponse>(answer).map(|answer| answer.stop_reason);
        assert_eq!(read(json!({ "stopReason": "end_turn" })).unwrap(), StopReason::EndTurn);
        assert_eq!(read(json!({ "stopReason": null })).unwrap(), StopReason::default());
        assert_eq!(read(json!({})).unwrap(), StopReason::default());
    }

    #[test]
    fn mcp_servers_are_told_apart_by_type() {
        let servers = json!([
            { "type": "http", "name": "a", "url": "http://127.0.0.1/", "headers": [{ "name": "n", "value": "v" }] },
            { "type": "acp", "name": "b", "serverId": "b:1" },
            { "name": "c", "command": "x", "args": [], "env": [] },
        ]);
        let read: Vec<McpServer> = serde_json::from_value(servers.clone()).unwrap();
        assert!(matches!(
            read.as_slice(),
            [McpServer::Remote(_), McpServer::Acp(_), McpServer::Stdio(_)]
        ));
        assert_eq!(serde_json::to_value(&read).unwrap(), servers);
    }

    #[test]
    fn a_config_value_is_a_boolean_or_a_choice() {
        let request = |value| SetSessionConfigOptionRequest {
            session_id: "s".into(),
            config_id: "c".into(),
            value,
        };
        assert_eq!(
            serde_json::to_value(request(SetSessionConfigOptionValue::Boolean {
                kind: BooleanTag::Boolean,
                value: true
            }))
            .unwrap(),
            json!({ "sessionId": "s", "configId": "c", "type": "boolean", "value": true })
        );
        assert_eq!(
            serde_json::to_value(request(SetSessionConfigOptionValue::Choice { value: "x".into() })).unwrap(),
            json!({ "sessionId": "s", "configId": "c", "value": "x" })
        );
    }

    #[test]
    fn a_line_may_be_written_as_a_float() {
        let read = |line| {
            serde_json::from_value::<ReadTextFileRequest>(json!({ "sessionId": "s", "path": "/a", "line": line }))
        };
        assert_eq!(read(json!(3.0)).unwrap().line, Some(3));
        assert_eq!(read(Value::Null).unwrap().line, None);
        assert!(read(json!(1.5)).is_err());
        assert!(read(json!(-1)).is_err());
    }
}
