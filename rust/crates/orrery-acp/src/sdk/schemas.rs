//! What an agent may send Orrery, from the SDK's generated schemas (2.16.0, `dist/v1/schema`):
//! only the requests and notifications Orrery takes.

use std::sync::LazyLock;

use orrery_contracts::acp::{
    CreateElicitationRequest, ReadTextFileRequest, RequestError, RequestPermissionRequest, SessionNotification,
    WriteTextFileRequest,
};
use orrery_js::json::Exotic;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::validate::Schema::{self, *};

/// Reads a request's params. Absent params are an empty object, so a request that needs none may
/// leave them out.
fn request<T: DeserializeOwned>(schema: &Schema, params: Option<Value>) -> Result<T, RequestError> {
    let params = params.filter(|params| !params.is_null()).unwrap_or_else(|| json!({}));
    typed(schema, Some(&params))
}

fn typed<T: DeserializeOwned>(schema: &Schema, params: Option<&Value>) -> Result<T, RequestError> {
    held(parsed(schema, params)?)
}

fn parsed(schema: &Schema, params: Option<&Value>) -> Result<Value, RequestError> {
    let read = schema.parse(params);
    read.map(Option::unwrap_or_default)
        .map_err(|wrong| RequestError::invalid_params(Some(wrong)))
}

/// The types hold everything the schemas let through.
fn held<T: DeserializeOwned>(read: Value) -> Result<T, RequestError> {
    orrery_js::json::from_value(read)
        .map_err(|error| RequestError::invalid_params(Some(json!({ "details": error.to_string() }))))
}

pub fn request_permission(params: Option<Value>) -> Result<RequestPermissionRequest, RequestError> {
    request(&REQUEST_PERMISSION, params)
}

pub fn read_text_file(params: Option<Value>) -> Result<ReadTextFileRequest, RequestError> {
    request(&READ_TEXT_FILE, params)
}

pub fn write_text_file(params: Option<Value>) -> Result<WriteTextFileRequest, RequestError> {
    request(&WRITE_TEXT_FILE, params)
}

pub fn create_elicitation(params: Option<Value>) -> Result<CreateElicitationRequest, RequestError> {
    request(&CREATE_ELICITATION, params)
}

/// Updates only a client that advertises `plan` or `subagents` should be sent. The SDK's stable parser
/// accepts them from any agent, and Orrery advertises neither, so they are dropped here rather than
/// recorded as updates nothing in Orrery reads.
const UNADVERTISED_UPDATES: [&str; 5] = [
    "plan_update",
    "plan_removed",
    "subagent_update",
    "session_message",
    "session_message_chunk",
];

fn is_unadvertised(notification: &Value) -> bool {
    let update = notification["update"]["sessionUpdate"].as_str();
    update.is_some_and(|update| UNADVERTISED_UPDATES.contains(&update))
}

/// `None` for an update Orrery never said it takes.
pub fn session_notification(params: Option<Value>) -> Result<Option<SessionNotification>, RequestError> {
    let read = parsed(&SESSION_NOTIFICATION, params.as_ref())?;
    if is_unadvertised(&read) {
        return Ok(None);
    }
    held(read).map(Some)
}

static WRITE_TEXT_FILE: LazyLock<Schema> = LazyLock::new(|| {
    Object(vec![
        ("sessionId", String),
        ("path", String),
        ("content", String),
        meta(),
    ])
});

static READ_TEXT_FILE: LazyLock<Schema> = LazyLock::new(|| {
    Object(vec![
        ("sessionId", String),
        ("path", String),
        ("line", nullish(Uint32)),
        ("limit", nullish(Uint32)),
        meta(),
    ])
});

static REQUEST_PERMISSION: LazyLock<Schema> = LazyLock::new(|| {
    let option = Object(vec![
        ("optionId", String),
        ("name", String),
        (
            "kind",
            literals(&["allow_once", "allow_always", "reject_once", "reject_always"]),
        ),
        meta(),
    ]);
    Object(vec![
        ("sessionId", String),
        ("toolCall", tool_call_update()),
        ("options", array(option)),
        meta(),
    ])
});

static SESSION_NOTIFICATION: LazyLock<Schema> =
    LazyLock::new(|| Object(vec![("sessionId", String), ("update", session_update()), meta()]));

static CREATE_ELICITATION: LazyLock<Schema> = LazyLock::new(|| {
    let form = both(
        elicitation_scope(),
        Object(vec![("requestedSchema", elicitation_schema())]),
    );
    let url = both(
        elicitation_scope(),
        Object(vec![("elicitationId", String), ("url", Url)]),
    );
    let known = vec!["form", "url"];
    let other = ExcludeTags(
        Box::new(both(elicitation_scope(), Object(vec![("mode", String)]))),
        "mode",
        known.clone(),
    );
    let modes = Tagged {
        key: "mode",
        options: vec![("form", form), ("url", url)],
        other: Some(Box::new(other)),
    };
    CustomPayload(
        Box::new(both(modes, Object(vec![("message", String), meta()]))),
        "mode",
        known,
    )
});

fn session_update() -> Schema {
    let items = |name, item| {
        let items = RequiredCatch(Box::new(ArraySkippingErrors(Box::new(item))), json!([]));
        (name, items)
    };
    let list = |name, item| Object(vec![items(name, item), meta()]);
    let plan_entry = || {
        Object(vec![
            ("content", String),
            ("priority", literals(&["high", "medium", "low"])),
            ("status", literals(&["pending", "in_progress", "completed"])),
            meta(),
        ])
    };
    let command = Object(vec![
        ("name", String),
        ("description", String),
        ("input", lenient(Object(vec![("hint", String), meta()]))),
        meta(),
    ]);
    let cost = Object(vec![("amount", Number), ("currency", String), meta()]);
    let plan_update = Tagged {
        key: "type",
        options: vec![
            (
                "items",
                Object(vec![("planId", String), items("entries", plan_entry()), meta()]),
            ),
            (
                "markdown",
                Object(vec![
                    ("planId", String),
                    ("content", String),
                    ("path", lenient(String)),
                    meta(),
                ]),
            ),
        ],
        other: None,
    };
    Tagged {
        key: "sessionUpdate",
        options: vec![
            ("user_message_chunk", content_chunk()),
            ("agent_message_chunk", content_chunk()),
            ("agent_thought_chunk", content_chunk()),
            ("tool_call", tool_call()),
            ("tool_call_update", tool_call_update()),
            ("plan", list("entries", plan_entry())),
            ("plan_update", Object(vec![("plan", plan_update), meta()])),
            ("plan_removed", Object(vec![("planId", String), meta()])),
            ("available_commands_update", list("availableCommands", command)),
            ("current_mode_update", Object(vec![("currentModeId", String), meta()])),
            ("config_option_update", list("configOptions", config_option())),
            (
                "session_info_update",
                Object(vec![("title", lenient(String)), ("updatedAt", lenient(String)), meta()]),
            ),
            (
                "usage_update",
                Object(vec![
                    ("used", WideCount),
                    ("size", WideCount),
                    ("cost", lenient(cost)),
                    meta(),
                ]),
            ),
            (
                "notice",
                Object(vec![
                    ("severity", names(&["info", "warning", "error"])),
                    ("title", NonEmptyString),
                    ("description", lenient(String)),
                    meta(),
                ]),
            ),
            (
                "compaction_update",
                Object(vec![
                    ("compactionId", String),
                    ("status", names(&["in_progress", "completed", "failed", "cancelled"])),
                    ("summary", lenient(ArraySkippingErrors(Box::new(content_block())))),
                    ("error", lenient(String)),
                    meta(),
                ]),
            ),
            (
                "compaction_summary_chunk",
                Object(vec![("compactionId", String), ("content", content_block()), meta()]),
            ),
            // What only makes a field of these three read as absent is not checked: they are dropped whole.
            (
                "subagent_update",
                Object(vec![
                    ("sessionId", String),
                    ("cwd", nullish(String)),
                    ("additionalDirectories", nullish(array(String))),
                ]),
            ),
            ("session_message", Object(vec![("messageId", String)])),
            (
                "session_message_chunk",
                Object(vec![("messageId", String), ("content", content_block())]),
            ),
        ],
        other: None,
    }
}

fn content_chunk() -> Schema {
    Object(vec![
        ("content", content_block()),
        ("messageId", lenient(String)),
        meta(),
    ])
}

fn tool_call() -> Schema {
    // Absent stays absent; only a malformed list reads as an empty one.
    let list = |of| Catch(Box::new(optional(ArraySkippingErrors(Box::new(of)))), Some(json!([])));
    Object(vec![
        ("toolCallId", String),
        ("title", String),
        ("name", lenient(String)),
        ("kind", Catch(Box::new(optional(tool_kind())), None)),
        ("status", Catch(Box::new(optional(tool_status())), None)),
        ("content", list(tool_call_content())),
        ("locations", list(tool_call_location())),
        ("rawInput", Unknown),
        ("rawOutput", Unknown),
        meta(),
    ])
}

fn tool_call_update() -> Schema {
    Object(vec![
        ("toolCallId", String),
        ("kind", lenient(tool_kind())),
        ("status", lenient(tool_status())),
        ("title", lenient(String)),
        ("name", lenient(String)),
        ("content", lenient(ArraySkippingErrors(Box::new(tool_call_content())))),
        (
            "locations",
            lenient(ArraySkippingErrors(Box::new(tool_call_location()))),
        ),
        ("rawInput", Unknown),
        ("rawOutput", Unknown),
        meta(),
    ])
}

fn tool_kind() -> Schema {
    literals(&[
        "read",
        "edit",
        "delete",
        "move",
        "search",
        "execute",
        "think",
        "fetch",
        "switch_mode",
        "other",
    ])
}

fn tool_status() -> Schema {
    literals(&["pending", "in_progress", "completed", "failed"])
}

fn tool_call_content() -> Schema {
    let diff = vec![
        ("path", String),
        ("oldText", lenient(String)),
        ("newText", String),
        meta(),
    ];
    Tagged {
        key: "type",
        options: vec![
            ("content", Object(vec![("content", content_block()), meta()])),
            ("diff", Object(diff)),
            ("terminal", Object(vec![("terminalId", String), meta()])),
            ("session", Object(vec![("sessionId", String), meta()])),
        ],
        other: None,
    }
}

fn tool_call_location() -> Schema {
    Object(vec![("path", String), ("line", lenient(Uint32)), meta()])
}

fn content_block() -> Schema {
    let media = |more: Vec<(&'static str, Schema)>| {
        let mut fields = vec![annotations(), ("data", String), ("mimeType", String)];
        fields.extend(more);
        Object(fields)
    };
    let link = vec![
        annotations(),
        ("description", lenient(String)),
        ("mimeType", lenient(String)),
        ("name", String),
        ("size", lenient(WideInt)),
        ("title", lenient(String)),
        ("uri", String),
        meta(),
    ];
    let text = Object(vec![
        ("mimeType", lenient(String)),
        ("text", String),
        ("uri", String),
        meta(),
    ]);
    let blob = Object(vec![
        ("blob", String),
        ("mimeType", lenient(String)),
        ("uri", String),
        meta(),
    ]);
    Tagged {
        key: "type",
        options: vec![
            ("text", Object(vec![annotations(), ("text", String), meta()])),
            ("image", media(vec![("uri", lenient(String)), meta()])),
            ("audio", media(vec![meta()])),
            ("resource_link", Object(link)),
            (
                "resource",
                Object(vec![annotations(), ("resource", Union(vec![text, blob])), meta()]),
            ),
        ],
        other: None,
    }
}

fn annotations() -> (&'static str, Schema) {
    let fields = vec![
        (
            "audience",
            lenient(ArraySkippingErrors(Box::new(literals(&["assistant", "user"])))),
        ),
        ("lastModified", lenient(String)),
        ("priority", lenient(Number)),
        meta(),
    ];
    ("annotations", lenient(Object(fields)))
}

fn config_option() -> Schema {
    let option = || {
        Object(vec![
            ("value", String),
            ("name", String),
            ("description", lenient(String)),
            meta(),
        ])
    };
    let group = Object(vec![
        ("group", String),
        ("name", String),
        (
            "options",
            RequiredCatch(Box::new(ArraySkippingErrors(Box::new(option()))), json!([])),
        ),
        meta(),
    ]);
    let select = Object(vec![
        ("currentValue", String),
        ("options", Union(vec![array(option()), array(group)])),
    ]);
    let kinds = Tagged {
        key: "type",
        options: vec![("select", select), ("boolean", Object(vec![("currentValue", Boolean)]))],
        other: None,
    };
    both(
        kinds,
        Object(vec![
            ("id", String),
            ("name", String),
            ("description", lenient(String)),
            (
                "category",
                lenient(names(&["mode", "model", "model_config", "speed", "thought_level"])),
            ),
            meta(),
        ]),
    )
}

fn elicitation_scope() -> Schema {
    let id = Union(vec![WideInt, String]);
    Union(vec![
        Object(vec![("sessionId", String), ("toolCallId", lenient(String))]),
        Object(vec![("requestId", Nullable(Box::new(id)))]),
    ])
}

fn elicitation_schema() -> Schema {
    let kind = Default(Box::new(Literal("object")), "object".into());
    Object(vec![
        ("type", Catch(Box::new(kind), Some("object".into()))),
        ("title", lenient(String)),
        (
            "properties",
            Default(Box::new(Record(Box::new(elicitation_property()))), json!({})),
        ),
        ("required", nullish(array(String))),
        ("description", lenient(String)),
        named_meta(),
    ])
}

fn elicitation_property() -> Schema {
    let fields = |more: Vec<(&'static str, Schema)>| {
        let mut fields = vec![("title", lenient(String)), ("description", lenient(String))];
        fields.extend(more);
        fields.push(meta());
        Object(fields)
    };
    let choice = || {
        Object(vec![
            ("const", String),
            ("title", String),
            ("description", lenient(String)),
            meta(),
        ])
    };
    let text = fields(vec![
        ("minLength", nullish(Uint32)),
        ("maxLength", nullish(Uint32)),
        ("pattern", nullish(String)),
        ("format", nullish(literals(&["email", "uri", "date", "date-time"]))),
        ("default", lenient(String)),
        ("enum", nullish(array(String))),
        ("oneOf", nullish(array(choice()))),
    ]);
    let number = fields(vec![
        ("minimum", nullish(Number)),
        ("maximum", nullish(Number)),
        ("default", lenient(Number)),
    ]);
    let integer = fields(vec![
        ("minimum", nullish(WideInt)),
        ("maximum", nullish(WideInt)),
        ("default", lenient(WideInt)),
    ]);
    let other = |known: &[&'static str]| ExcludeTags(Box::new(Object(vec![("type", String)])), "type", known.to_vec());
    let items = CustomPayload(
        Box::new(Union(vec![
            Tagged {
                key: "type",
                options: vec![("string", Object(vec![("enum", array(String)), named_meta()]))],
                other: None,
            },
            other(&["string"]),
            Object(vec![("anyOf", array(choice())), named_meta()]),
        ])),
        "type",
        vec!["string"],
    );
    let many = fields(vec![
        ("minItems", nullish(WideCount)),
        ("maxItems", nullish(WideCount)),
        ("items", items),
        ("default", lenient(ArraySkippingErrors(Box::new(String)))),
    ]);
    let known = ["array", "boolean", "integer", "number", "string"];
    let kinds = Tagged {
        key: "type",
        options: vec![
            ("string", text),
            ("number", number),
            ("integer", integer),
            ("boolean", fields(vec![("default", lenient(Boolean))])),
            ("array", many),
        ],
        other: Some(Box::new(other(&known))),
    };
    CustomPayload(Box::new(kinds), "type", known.to_vec())
}

/// `_meta` where Orrery goes by the names a form sets, not by their values: one that cannot be read loses its
/// value and keeps its name.
fn named_meta() -> (&'static str, Schema) {
    let meta = nullish(Record(Box::new(Unknown)));
    ("_meta", Catch(Box::new(meta), Some(Exotic::Undefined.into_value())))
}

fn meta() -> (&'static str, Schema) {
    ("_meta", lenient(Record(Box::new(Unknown))))
}

/// A malformed value of an optional field reads as absent.
fn lenient(of: Schema) -> Schema {
    Catch(Box::new(nullish(of)), None)
}

fn nullish(of: Schema) -> Schema {
    Nullish(Box::new(of))
}

fn optional(of: Schema) -> Schema {
    Optional(Box::new(of))
}

fn array(of: Schema) -> Schema {
    Array(Box::new(of))
}

fn both(left: Schema, right: Schema) -> Schema {
    Both(Box::new(left), Box::new(right))
}

/// The values ACP names, or any other text.
fn names(values: &[&'static str]) -> Schema {
    Union(values.iter().map(|value| Literal(value)).chain([String]).collect())
}

fn literals(values: &[&'static str]) -> Schema {
    Union(values.iter().map(|value| Literal(value)).collect())
}

#[cfg(test)]
mod tests {
    use orrery_vectors::{Answer, Oracle};

    use super::*;

    /// `JSON.stringify` leaves out a field that is there and undefined.
    fn without_undefined(value: Value) -> Value {
        match value {
            Value::Object(fields) => fields
                .into_iter()
                .filter(|(_, value)| Exotic::of(value) != Some(Exotic::Undefined))
                .map(|(name, value)| (name, without_undefined(value)))
                .collect(),
            Value::Array(items) => items.into_iter().map(without_undefined).collect(),
            value => value,
        }
    }

    fn answer(schema: &Schema, input: &str) -> Answer {
        let input: Value = orrery_js::json::parse(input).unwrap();
        let read = match schema.parse(Some(&input)) {
            Ok(Some(read)) if is_unadvertised(&read) => json!({ "unadvertised": read["update"]["sessionUpdate"] }),
            Ok(read) => json!({ "read": read.map(without_undefined) }),
            Err(wrong) => json!({ "wrong": wrong }),
        };
        Answer::Output(orrery_js::json::stringify(&read))
    }

    fn groups() -> [(&'static str, &'static Schema); 5] {
        [
            ("permission", &REQUEST_PERMISSION),
            ("read", &READ_TEXT_FILE),
            ("write", &WRITE_TEXT_FILE),
            ("notification", &SESSION_NOTIFICATION),
            ("elicitation", &CREATE_ELICITATION),
        ]
    }

    #[test]
    fn reads_what_an_agent_sends_as_the_sdk_does() {
        for (name, schema) in groups() {
            orrery_vectors::load(&format!("acp/schema.{name}")).check(|case| answer(schema, &case.input));
        }
    }

    fn without_nulls(value: Value) -> Value {
        match value {
            Value::Object(fields) => fields
                .into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(name, value)| (name, without_nulls(value)))
                .collect(),
            Value::Array(items) => items.into_iter().map(without_nulls).collect(),
            value => value,
        }
    }

    /// The typed form holds all a schema lets through. Outside a tool call, an optional field that is
    /// null reads as absent.
    #[test]
    fn the_types_keep_what_was_read() {
        fn check<T: DeserializeOwned + serde::Serialize>(
            name: &str,
            schema: &Schema,
            read: fn(Option<Value>) -> Result<T, RequestError>,
        ) {
            orrery_vectors::load(&format!("acp/schema.{name}")).check(|case| {
                let input: Value = orrery_js::json::parse(&case.input).unwrap();
                match (read(Some(input.clone())), schema.parse(Some(&input))) {
                    (Ok(typed), Ok(Some(read))) => {
                        let kept = without_nulls(orrery_js::json::to_value(&typed));
                        let read = if is_unadvertised(&read) { Value::Null } else { read };
                        assert_eq!(kept, without_nulls(read), "{}", case.input);
                    }
                    (Err(_), Err(_)) => {}
                    (typed, read) => panic!("{}: {:?} {read:?}", case.input, typed.err()),
                }
                case.answer.clone()
            });
        }
        check("permission", &REQUEST_PERMISSION, request_permission);
        check("elicitation", &CREATE_ELICITATION, create_elicitation);
        check("notification", &SESSION_NOTIFICATION, session_notification);
    }

    #[test]
    fn params_may_be_left_out_of_a_request_but_not_of_a_notification() {
        let wrong = read_text_file(None).unwrap_err();
        assert_eq!((wrong.code, wrong.message.as_str()), (-32602, "Invalid params"));
        assert_eq!(
            wrong.data.unwrap()["path"]["_errors"][0],
            "Invalid input: expected string, received undefined"
        );
        assert_eq!(
            session_notification(None).unwrap_err().data.unwrap()["_errors"][0],
            "Invalid input: expected object, received undefined"
        );
    }

    /// The JSON pointer of a place at most `depth` below `value`.
    fn somewhere(mut value: &Value, depth: usize, random: &mut impl FnMut(usize) -> usize) -> std::string::String {
        let mut pointer = std::string::String::new();
        for _ in 0..depth {
            let step = match value {
                Value::Object(fields) if !fields.is_empty() => fields.keys().nth(random(fields.len())).unwrap().clone(),
                Value::Array(items) if !items.is_empty() => random(items.len()).to_string(),
                _ => break,
            };
            pointer = format!("{pointer}/{}", step.replace('~', "~0").replace('/', "~1"));
            value = match value {
                Value::Array(items) => &items[step.parse::<usize>().unwrap()],
                _ => &value[&step],
            };
        }
        pointer
    }

    /// Many more changed messages, asked of the SDK while the test runs (`ORRERY_ORACLE=1`).
    #[test]
    fn agrees_with_the_sdk_on_changed_messages() {
        let Some(mut oracle) = Oracle::start("acp/schema") else {
            return;
        };
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut random = move |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        for (name, schema) in groups() {
            let inputs: Vec<Value> = {
                let mut inputs = Vec::new();
                orrery_vectors::load(&format!("acp/schema.{name}")).check(|case| {
                    inputs.push(orrery_js::json::parse(&case.input).unwrap());
                    case.answer.clone()
                });
                inputs
            };
            for _ in 0..1_500 {
                // A part of one message put into a place of another.
                let mut input = inputs[random(inputs.len())].clone();
                let from = &inputs[random(inputs.len())];
                let part = from.pointer(&somewhere(from, random(6), &mut random)).unwrap();
                let place = somewhere(&input, 1 + random(5), &mut random);
                *input.pointer_mut(&place).unwrap() = part.clone();
                let input = orrery_js::json::stringify(&input);
                oracle.check(name, &input, &answer(schema, &input));
            }
        }
    }
}
