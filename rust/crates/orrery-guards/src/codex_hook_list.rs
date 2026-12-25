//! Whether Codex lists Orrery's hook as in force, from packages/agents/src/native-tool-hook-session.ts.
//!
//! Its own file because the Codex app-server route's config check needs it too. Written by CODEX.

use serde_json::Value;

/// How Codex keys the first `PreToolUse` hook of its session flags.
pub const CODEX_HOOK_KEY: &str = "/<session-flags>/config.toml:pre_tool_use:0:0";

/// Why Codex's list does not show Orrery's hook in force, or `None` when it does.
pub fn codex_hook_list_problem(hooks: Option<&Value>, command: &str) -> Option<String> {
    let Some(Value::Array(hooks)) = hooks else {
        return Some("the adapter did not list its hooks".to_owned());
    };
    // The TypeScript fails to read such an entry, and so refuses the session.
    if hooks.contains(&Value::Null) {
        return Some("the adapter listed a hook that is null".to_owned());
    }
    fn field<'a>(hook: &'a Value, name: &str) -> Option<&'a str> {
        hook.get(name)?.as_str()
    }
    let mut ours = hooks.iter().filter(|hook| field(hook, "key") == Some(CODEX_HOOK_KEY));
    let (Some(hook), None) = (ours.next(), ours.next()) else {
        return Some("Codex does not list Orrery's hook".to_owned());
    };
    if field(hook, "eventName") != Some("preToolUse")
        || field(hook, "command") != Some(command)
        || field(hook, "matcher") != Some("*")
    {
        return Some("Codex lists a different hook where Orrery's should be".to_owned());
    }
    if hook.get("enabled") != Some(&Value::Bool(true)) {
        return Some("Codex lists Orrery's hook as turned off".to_owned());
    }
    if field(hook, "trustStatus") != Some("trusted") {
        return Some(format!(
            "Codex does not trust Orrery's hook (it reports {}, hash {})",
            shown(hook.get("trustStatus")),
            shown(hook.get("currentHash"))
        ));
    }
    None
}

/// `String(value)`.
fn shown(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    shown(Some(item))
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(value @ (Value::Bool(_) | Value::Number(_))) => orrery_js::json::stringify(value),
    }
}
