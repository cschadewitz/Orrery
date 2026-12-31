//! What a Cline permission ask says, and how it is answered.

use orrery_base::node_path;
use orrery_contracts::acp::{
    PermissionOptionKind, RequestPermissionRequest, RequestPermissionResponse, ToolCallUpdate,
};
use orrery_js::string;
use orrery_model::command_words::quote_word;
use serde_json::{Map, Value};

/// `typeof v === "string" && v.trim() !== ""`.
fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !string::trim(text).is_empty())
}

/// The first of `keys` that holds text.
fn first_text<'a>(object: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| object.get(*key).and_then(text))
}

/// The tool name Cline put in front of the title (`buildToolTitle`: `name` or `name: summary`).
pub fn cline_tool_name(title: Option<&str>) -> &str {
    let title = title.unwrap_or_default();
    string::trim(title.split_once(": ").map_or(title, |(name, _)| name))
}

/// What `read` finds in every entry of a value that is one entry or a list of them, or `None` when
/// there is none or one of them says nothing.
fn every<T>(value: &Value, read: impl Fn(&Value) -> Option<T>) -> Option<Vec<T>> {
    let entries = match value {
        Value::Array(entries) => entries.as_slice(),
        one => std::slice::from_ref(one),
    };
    let found: Vec<T> = entries.iter().map(read).collect::<Option<_>>()?;
    (!found.is_empty()).then_some(found)
}

/// Every path a `read_files` input names, in any of the shapes Cline's tool accepts.
fn read_files_paths(input: &Value) -> Option<Vec<String>> {
    let entry = |entry: &Value| {
        text(entry)
            .or_else(|| first_text(entry.as_object()?, &["path", "file_path", "filePath"]))
            .map(str::to_owned)
    };
    match input {
        Value::Object(object) => {
            let listed = ["files", "file_paths", "paths"].iter().find_map(|key| object.get(*key));
            every(listed.unwrap_or(input), entry)
        }
        _ => every(input, entry),
    }
}

/// One command of a `run_commands` input, as shell text.
fn command_text(entry: &Value) -> Option<String> {
    if let Some(command) = text(entry) {
        return Some(command.to_owned());
    }
    let object = entry.as_object()?;
    let command = object.get("command").and_then(text)?;
    let mut words = vec![quote_word(command)];
    match object.get("args") {
        None => {}
        Some(Value::Array(args)) => {
            for arg in args {
                words.push(quote_word(arg.as_str()?));
            }
        }
        Some(_) => return None,
    }
    Some(words.join(" "))
}

/// The commands a `run_commands` input runs, each as shell text.
fn run_commands_text(input: &Value) -> Option<Vec<String>> {
    let Value::Object(object) = input else {
        return every(input, command_text);
    };
    if let Some(commands) = object.get("commands") {
        return every(commands, command_text);
    }
    if let Some(command) = object.get("cmd").and_then(text) {
        return Some(vec![command.to_owned()]);
    }
    // Arguments that are not all text leave a command with no text for a rule to match.
    object.get("command").and_then(text)?;
    Some(vec![command_text(input).unwrap_or_default()])
}

struct Patch {
    paths: Vec<String>,
    deletes_only: bool,
}

/// The files an `apply_patch` payload adds, updates, deletes or moves to.
fn patch_paths(input: &Value) -> Option<Patch> {
    let patch = text(input).or_else(|| first_text(input.as_object()?, &["input"]))?;
    let mut paths = Vec::new();
    let mut deletes_only = true;
    for line in patch.split('\n') {
        let Some(header) = string::trim(line).strip_prefix("*** ") else {
            continue;
        };
        let Some((action, path)) = ["Add File", "Update File", "Delete File", "Move to"]
            .iter()
            .find_map(|action| Some((*action, header.strip_prefix(action)?.strip_prefix(": ")?)))
        else {
            continue;
        };
        // `.` in the TypeScript's pattern stops at a line end, and these two are line ends there.
        if path.is_empty() || path.contains(['\r', '\u{2028}', '\u{2029}']) {
            continue;
        }
        paths.push(string::trim(path).to_owned());
        if action != "Delete File" {
            deletes_only = false;
        }
    }
    (!paths.is_empty()).then_some(Patch { paths, deletes_only })
}

/// The call of a permission request with what Orrery's policy needs to decide it: the paths a file
/// tool touches as `locations`, resolved against the session's directory as Cline resolves them, and
/// a `run_commands` call's commands as `rawInput.command`. A call whose target cannot be read
/// from its input, and `spawn_agent`, become kind `other`. Nothing is removed from the call,
/// and one Cline already gave locations to is left as it is.
pub fn normalize_cline_call(call: ToolCallUpdate, cwd: &str) -> ToolCallUpdate {
    // Read before anything has checked it: whatever has a length is taken for locations.
    if match call.0.get("locations") {
        Some(Value::Array(locations)) => !locations.is_empty(),
        Some(Value::String(locations)) => !locations.is_empty(),
        _ => false,
    } {
        return call;
    }
    let null = Value::Null;
    let input = call.raw_input().unwrap_or(&null);
    let at = |paths: Vec<String>| paths.into_iter().map(|path| node_path::resolve(&[cwd, &path]));
    match cline_tool_name(call.title()) {
        "editor" => {
            let path = input
                .as_object()
                .and_then(|input| first_text(input, &["path", "file_path", "filePath", "notebook_path"]))
                .map(str::to_owned);
            match path {
                Some(path) => call.with_kind("edit").with_locations(at(vec![path])),
                None => call.with_kind("other"),
            }
        }
        "read_files" => match read_files_paths(input) {
            Some(paths) => call.with_kind("read").with_locations(at(paths)),
            None => call.with_kind("other"),
        },
        "apply_patch" => match patch_paths(input) {
            Some(patch) => {
                let kind = if patch.deletes_only { "delete" } else { "edit" };
                call.with_kind(kind).with_locations(at(patch.paths))
            }
            None => call.with_kind("other"),
        },
        "run_commands" => match run_commands_text(input) {
            Some(commands) => {
                let mut raw = match input {
                    Value::Object(object) => object.clone(),
                    other => Map::from_iter([("input".to_owned(), other.clone())]),
                };
                raw.insert("command".to_owned(), Value::String(commands.join(" ; ")));
                call.with_kind("execute").with_raw_input(raw)
            }
            None => call.with_kind("other"),
        },
        // Refused on the wire before this (`cline_refusal`); never a thought a default rule allows.
        "spawn_agent" => call.with_kind("other"),
        // `search_codebase`, `fetch_web_content`, `skills`, `ask_question`, MCP tools: as Cline
        // reports them. None carries a path, so no path or workspace rule matches them.
        _ => call,
    }
}

/// The tools Cline runs in the process that asked Orrery about them (`DefaultToolNames` in
/// 3.0.75). Every other tool is refused on the wire, without asking Orrery or the person:
/// `spawn_agent`, team tools, configured agents and `ux_verifier` start a sub-agent whose own
/// tools Cline runs without asking anyone (its `createSessionSpawnTool` passes the sub-agent no
/// tool policy and no approval callback), so allowing one would allow every call it makes.
pub const CLINE_ASKED_TOOLS: &[&str] = &[
    "read_files",
    "search_codebase",
    "run_commands",
    "fetch_web_content",
    "apply_patch",
    "editor",
    "skills",
    "ask_question",
    "submit_and_exit",
];

/// The answer Orrery gives, itself, to an ask about a tool outside `CLINE_ASKED_TOOLS`; `None` for one
/// inside. `options` are the ask's own, unchecked.
pub fn cline_refusal(title: Option<&str>, options: &[Value]) -> Option<RequestPermissionResponse> {
    if CLINE_ASKED_TOOLS.contains(&cline_tool_name(title)) {
        return None;
    }
    // Only a one-time rejection; with none on offer, the ask is cancelled, so no lasting decision is
    // kept.
    let reject = options
        .iter()
        .find(|option| option.get("kind").and_then(Value::as_str) == Some("reject_once"))
        .and_then(|option| option.get("optionId")?.as_str());
    Some(match reject {
        Some(option_id) => RequestPermissionResponse::selected(option_id),
        None => RequestPermissionResponse::cancelled(),
    })
}

/// Only one-time answers reach Cline: "always" becomes its "once" option, and with no "once"
/// option offered, or an answer that is not one of the request's options, nothing is chosen
/// and the ask is cancelled.
pub fn cline_bounded_option_id(request: &RequestPermissionRequest, chosen: Option<&str>) -> Option<String> {
    let chosen = chosen?;
    let option = request.options.iter().find(|option| option.option_id == chosen)?;
    let once = if option.kind.rejects() {
        PermissionOptionKind::RejectOnce
    } else {
        PermissionOptionKind::AllowOnce
    };
    request
        .options
        .iter()
        .find(|option| option.kind == once)
        .map(|option| option.option_id.clone())
}
