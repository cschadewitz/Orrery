//! What the hook schemas call, from packages/core/src/hooks.

use orrery_js::json::Value;
use orrery_js::json::from_value;
use orrery_js::string;
use orrery_js::uri::{Url, can_parse};
use orrery_schema::fields::{all_differ, entries, field, has, is_undefined, key_count, number, text};
use orrery_schema::{Function, RefineCtx, Segment, path};

use crate::hooks::{
    HookScope, HookToolHandler, PathSegment, canonical_hook_json, check_hook_list, hook_event_name_problem,
    hook_events_problem, hook_orrery_tool_refusal, hook_timeout_seconds, hook_tool_handler_issues, is_hook_fixed_event,
    is_hook_gate_event,
};
use crate::{
    HOOK_COMMAND_VARIABLES, HOOK_HANDLER_KINDS, HOOK_LIMITS, HOOK_MATCH_SCHEMAS, HOOK_ORRERY_FILLED_ARGUMENTS,
    HOOK_SCOPES, HOOK_TEMPLATE_LIMITS, HookEventName,
};

pub(super) static FUNCTIONS: &[Function] = &[
    Function::error(
        "core/src/hooks/config.ts#HookSourceSchema.error",
        "e2204fc89048d27e",
        source_problem,
    ),
    Function::is(
        "core/src/hooks/config.ts#HookUrlPatternSchema",
        "f6c6a1be55052fe5",
        is_url_pattern,
    ),
    Function::is(
        "core/src/hooks/config.ts#HooksConfigSchema",
        "4c084d85ba501d13",
        |sources| all_differ(orrery_schema::fields::list(sources)),
    ),
    Function::is(
        "core/src/hooks/decision.ts#decisionSchema",
        "03af62b9781209ea",
        |context| string::byte_len(context.as_str().unwrap_or_default()) as i64 <= HOOK_LIMITS.context_bytes,
    ),
    Function::is(
        "core/src/hooks/decision.ts#decisionSchema.2",
        "37b4305bc54b0352",
        |decision| text(decision, "decision") != "retry" || !string::trim(text(decision, "reason")).is_empty(),
    ),
    Function::issues(
        "core/src/hooks/definition.ts#HookCommandHandlerSchema",
        "4fa563b07fa8305e",
        check_script_shell,
    ),
    Function::is(
        "core/src/hooks/definition.ts#HookCommandHandlerSchema.2",
        "3211826456a54bab",
        |handler| !has(handler, "interpreter") || !has(handler, "shell"),
    ),
    Function::is(
        "core/src/hooks/definition.ts#HookCommandHandlerSchema.3",
        "4f2ec41c3f06f3fa",
        |program| is_absolute_word(program.as_str().unwrap_or_default()),
    ),
    Function::is(
        "core/src/hooks/definition.ts#HookCommandHandlerSchema.4",
        "cf447e88dd09cb29",
        |interpreter| {
            let interpreter = interpreter.as_str().unwrap_or_default();
            is_absolute_word(interpreter) || !interpreter.contains(['\\', '/'])
        },
    ),
    Function::issues(
        "core/src/hooks/definition.ts#HookDefinitionSchema",
        "a68f1eeb0957a6b7",
        check_definition,
    ),
    Function::is(
        "core/src/hooks/definition.ts#HookDefinitionSchema.2",
        "ee8c9d517af61b04",
        |name| !name.as_str().unwrap_or_default().to_uppercase().starts_with("ORRERY_"),
    ),
    Function::is(
        "core/src/hooks/definition.ts#HookHttpHandlerSchema",
        "593c44433fe1ee65",
        has_no_credentials,
    ),
    Function::is(
        "core/src/hooks/definition.ts#HookHttpHandlerSchema.2",
        "728a3ac7dd082742",
        |headers| {
            let names = headers.as_object().into_iter().flat_map(|headers| headers.keys());
            let names: Vec<Value> = names.map(|name| name.to_lowercase().into()).collect();
            all_differ(&names)
        },
    ),
    Function::is(
        "core/src/hooks/definition.ts#HookHttpHandlerSchema.3",
        "f8f71e56f5456aa3",
        |headers| key_count(headers) <= 32,
    ),
    Function::is(
        "core/src/hooks/definition.ts#HookHttpHandlerSchema.4",
        "88030d49fe480942",
        |name| !FRAMING_HEADERS.contains(&&*name.as_str().unwrap_or_default().to_lowercase()),
    ),
    Function::is(
        "core/src/hooks/definition.ts#HookHttpHandlerSchema.5",
        "12d3ffc1855b2807",
        |name| !name.as_str().unwrap_or_default().to_lowercase().starts_with("orrery-"),
    ),
    Function::issues("core/src/hooks/definition.ts#word", "daa67b505c24a74d", check_word),
    Function::issues(
        "core/src/hooks/delivery.ts#withinBound",
        "e80a52bf9b9215b4",
        check_envelope_size,
    ),
    Function::error(
        "core/src/hooks/events.ts#HookEventNameSchema.error",
        "f4d4b8182f0762a7",
        |name| Some(hook_event_name_problem(Some(name))),
    ),
    Function::error(
        "core/src/hooks/events.ts#HookEventsSchema.error",
        "cc81b0a04aca4410",
        |events| {
            // The first bad name is `undefined` itself here, which the TypeScript takes for "none is bad".
            if is_undefined(events) {
                None
            } else {
                hook_events_problem(Some(events))
            }
        },
    ),
    Function::is(
        "core/src/hooks/http-effect.ts#HookHttpEffectIntentSchema",
        "1fa302a02c9c78b1",
        names_its_attempt,
    ),
    Function::issues(
        "core/src/hooks/http-effect.ts#HookHttpEffectOutcomeSchema",
        "73b5e8387a67211f",
        check_effect_outcome,
    ),
    Function::is(
        "core/src/hooks/match.ts#HookMatchPatternSchema",
        "50eca6ddf211f9c0",
        |pattern| !pattern.as_str().unwrap_or_default().contains(REGEX_SYNTAX),
    ),
    Function::is(
        "core/src/hooks/payloads.ts#HookSummaryPathSchema",
        "3c38d5a265803279",
        |path| {
            let path = path.as_str().unwrap_or_default();
            !(path.starts_with(['\\', '/']) || has_drive(path))
        },
    ),
    Function::is(
        "core/src/hooks/payloads.ts#HookTextSchema",
        "02428b16942c88f8",
        |value| string::len(text(value, "text")) as f64 <= number(value, "length"),
    ),
    Function::issues(
        "core/src/hooks/scope.ts#hookListSchema",
        "c9e6cfc1ac5ecf8e",
        |hooks, ctx| {
            let scope = ctx.given().value("scope").as_str().and_then(HookScope::parse);
            check_hook_list(scope.unwrap_or(HookScope::Daemon), hooks, ctx);
        },
    ),
    Function::is(
        "core/src/hooks/tool-effect.ts#HookMcpEffectIntentSchema",
        "20aee7aa15dd6049",
        names_its_attempt,
    ),
    Function::issues(
        "core/src/hooks/tool-effect.ts#HookMcpEffectOutcomeSchema",
        "73b5e8387a67211f",
        check_effect_outcome,
    ),
    Function::issues(
        "core/src/hooks/tool-handlers.ts#HookOrreryHandlerSchema",
        "fa1e8286958aabcc",
        check_orrery_input,
    ),
    Function::issues(
        "core/src/hooks/tool-handlers.ts#HookOrreryHandlerSchema.2",
        "80a5fd16c68c1afe",
        |tool, ctx| {
            if let Some(refusal) = hook_orrery_tool_refusal(tool.as_str().unwrap_or_default()) {
                ctx.add_message(refusal);
            }
        },
    ),
    Function::is(
        "core/src/hooks/tool-handlers.ts#HookTemplateSchema",
        "23cd3a879b21e8ca",
        |template| key_count(template) as i64 <= HOOK_TEMPLATE_LIMITS.keys,
    ),
    Function::is(
        "core/src/hooks/tool-handlers.ts#HookTemplateValueSchema",
        "ce19b78a97517da5",
        |value| {
            let value = value.as_str().unwrap_or_default();
            !value.contains("${") && !value.contains("{{")
        },
    ),
];

/// The path of an issue about the whole value.
const NOWHERE: [Segment; 0] = [];

/// Windows scripts that are not executables: each runs only through one of these shells.
const SCRIPT_SHELLS: [(&str, &[&str]); 3] = [("cmd", &["cmd"]), ("bat", &["cmd"]), ("ps1", &["pwsh", "powershell"])];

/// Headers that frame the request: Orrery sets them (or its HTTP client does), never a hook.
const FRAMING_HEADERS: [&str; 12] = [
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "expect",
    "proxy-authorization",
    "proxy-connection",
];

/// The characters that would make a pattern a regular expression.
const REGEX_SYNTAX: [char; 12] = ['\\', '^', '$', '|', '?', '+', '(', ')', '[', ']', '{', '}'];

fn source_problem(source: &Value) -> Option<String> {
    Some(if source == "repo" {
        "repository hook files (repo) are not available yet".to_owned()
    } else {
        format!("a hook source is one of: {}", HOOK_SCOPES.join(", "))
    })
}

fn is_url_pattern(pattern: &Value) -> bool {
    let pattern = pattern.as_str().unwrap_or_default();
    let rest = pattern.strip_prefix("http://").or(pattern.strip_prefix("https://"));
    rest.is_some_and(|rest| !rest.is_empty() && !rest.contains(string::is_space))
        && can_parse(&pattern.replace('*', "x"))
}

/// `/^[A-Za-z]:[\\/]/`
pub(super) fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

fn is_absolute_word(word: &str) -> bool {
    let under_a_variable = HOOK_COMMAND_VARIABLES.iter().any(|name| {
        let rest = word.strip_prefix("${").and_then(|word| word.strip_prefix(name));
        rest.is_some_and(|rest| rest.starts_with('}'))
    });
    word.starts_with('/') || has_drive(word) || under_a_variable
}

/// `/\.([A-Za-z0-9]+)$/`, in lower case.
fn extension(program: &str) -> Option<String> {
    let (_, extension) = program.rsplit_once('.')?;
    let good = !extension.is_empty() && extension.bytes().all(|byte| byte.is_ascii_alphanumeric());
    good.then(|| extension.to_ascii_lowercase())
}

fn check_script_shell(handler: &Value, ctx: &mut RefineCtx) {
    let Some(extension) = extension(text(handler, "program")) else {
        return;
    };
    let Some((_, shells)) = SCRIPT_SHELLS.iter().find(|(name, _)| *name == extension) else {
        return;
    };
    if !shells.contains(&text(handler, "shell")) {
        let shells = shells.join(" or ");
        ctx.add_issue(
            path!["shell"],
            format!("a .{extension} program runs only through shell: {shells}"),
        );
    }
}

/// `${NAME}` in a program or argument is one of the two folders, and nothing else is filled in.
fn check_word(word: &Value, ctx: &mut RefineCtx) {
    let mut rest = word.as_str().unwrap_or_default();
    let mut without = String::new();
    while let Some((before, name, after)) = rest.split_once("${").and_then(|(before, at)| {
        let (name, after) = at.split_once('}')?;
        Some((before, name, after))
    }) {
        if !HOOK_COMMAND_VARIABLES.contains(&name) {
            ctx.add_message(format!(
                "only ${{{}}} may be referenced; payload values are never interpolated",
                HOOK_COMMAND_VARIABLES.join("} and ${")
            ));
        }
        without.push_str(before);
        rest = after;
    }
    without.push_str(rest);
    if without.contains("${") {
        ctx.add_message("an unterminated ${ reference");
    }
}

fn to_segment(segment: PathSegment) -> Segment {
    match segment {
        PathSegment::Key(key) => key.into(),
        PathSegment::Index(index) => index.into(),
    }
}

fn check_definition(hook: &Value, ctx: &mut RefineCtx) {
    let names = match field(hook, "event") {
        Some(Value::Array(names)) => names.as_slice(),
        Some(name) => std::slice::from_ref(name),
        None => &[],
    };
    if !all_differ(names) {
        ctx.add_issue(path!["event"], "an event is named twice");
    }
    match HOOK_HANDLER_KINDS.iter().filter(|kind| has(hook, kind)).count() {
        1 => {}
        0 => ctx.add_issue(NOWHERE, "a hook needs a handler: command, http, mcp or orrery"),
        _ => ctx.add_issue(NOWHERE, "name exactly one handler"),
    }
    let events: Vec<HookEventName> = names
        .iter()
        .filter_map(|name| HookEventName::parse(name.as_str()?))
        .collect();
    // Only a handler its schema accepted comes here, so both read.
    let mcp = field(hook, "mcp").and_then(|value| from_value(value.clone()).ok());
    let orrery = field(hook, "orrery").and_then(|value| from_value(value.clone()).ok());
    let tool = match (&mcp, &orrery) {
        (Some(handler), _) => Some(HookToolHandler::Mcp(handler)),
        (None, Some(handler)) => Some(HookToolHandler::Orrery(handler)),
        (None, None) => None,
    };
    for issue in tool
        .into_iter()
        .flat_map(|tool| hook_tool_handler_issues(&events, tool))
    {
        ctx.add_issue(issue.path.into_iter().map(to_segment), issue.message);
    }
    let empty = Value::Object(Default::default());
    for event in events {
        let schema = HOOK_MATCH_SCHEMAS.get(event.as_str());
        let found = schema.and_then(|schema| schema.safe_parse(field(hook, "match").unwrap_or(&empty)).err());
        for issue in found.into_iter().flat_map(|error| error.issues) {
            let at = std::iter::once(Segment::from("match")).chain(issue.path);
            ctx.add_issue(at, format!("{event}: {}", issue.message));
        }
        let max = hook_timeout_seconds(event).max;
        if number(hook, "timeout") > max as f64 {
            ctx.add_issue(path!["timeout"], format!("{event} allows at most {max} seconds"));
        }
        if has(hook, "onFailure") && (!is_hook_gate_event(event) || is_hook_fixed_event(event)) {
            let message = if is_hook_gate_event(event) {
                format!("{event} has a fixed failure outcome")
            } else {
                format!("{event} is an observe event; its hooks never block")
            };
            ctx.add_issue(path!["onFailure"], message);
        }
        if has(hook, "coverage") && event != HookEventName::ToolPre {
            ctx.add_issue(
                path!["coverage"],
                format!("coverage applies to tool.pre only, not {event}"),
            );
        }
    }
}

/// A text that is no URL has its issue already.
fn has_no_credentials(url: &Value) -> bool {
    let url = Url::parse(url.as_str().unwrap_or_default());
    !url.is_ok_and(|url| !url.username().is_empty() || !url.password().unwrap_or_default().is_empty())
}

fn check_envelope_size(envelope: &Value, ctx: &mut RefineCtx) {
    let mode = text(envelope, "payloadMode");
    let bytes = string::byte_len(&canonical_hook_json(envelope));
    let bound = match mode {
        "full" => HOOK_LIMITS.envelope_full_bytes,
        _ => HOOK_LIMITS.envelope_bytes,
    };
    if bytes as i64 > bound {
        ctx.add_issue(
            NOWHERE,
            format!("the envelope is {bytes} bytes as canonical JSON; a {mode} envelope is at most {bound}"),
        );
    }
}

/// `hookHttpEffectId` and `hookMcpEffectId`: the delivery and the attempt.
fn names_its_attempt(intent: &Value) -> bool {
    let attempt = orrery_js::number::to_string(number(intent, "attempt"));
    text(intent, "effectId") == format!("{}.{attempt}", text(intent, "deliveryId"))
}

fn check_effect_outcome(outcome: &Value, ctx: &mut RefineCtx) {
    let success = text(outcome, "outcome") == "success";
    if success && has(outcome, "reason") {
        ctx.add_issue(path!["reason"], "a success carries no reason");
    }
    if !success && !has(outcome, "reason") {
        ctx.add_issue(path!["reason"], "an outcome other than success says why");
    }
}

fn check_orrery_input(handler: &Value, ctx: &mut RefineCtx) {
    for (key, value) in entries(handler, "input") {
        let at = || path!["input", key];
        if HOOK_ORRERY_FILLED_ARGUMENTS.contains(&key.as_str()) {
            ctx.add_issue(at(), format!("Orrery fills in '{key}'"));
        }
        let taken = field(value, "field").and_then(Value::as_str);
        if key == "runId" && taken != Some("run.id") {
            ctx.add_issue(
                at(),
                "an orrery hook acts only on the run that triggered it: runId is { field: run.id } or absent",
            );
        }
        if taken == Some("run.rootRunId") {
            ctx.add_issue(
                at(),
                "an orrery hook acts only on the run that triggered it, not its root run",
            );
        }
    }
}
