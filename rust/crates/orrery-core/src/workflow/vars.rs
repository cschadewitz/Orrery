//! Node `vars` share one convention across every node type that carries them (set, agent, subworkflow):
//! a string value starting with `=` is an expression in Orrery's expression language, anything else is a
//! literal. Keeping the rule in one place stops executors from drifting apart: an unevaluated `=...`
//! silently reaches prompts and artifact paths as literal text.

use indexmap::IndexMap;
use orrery_js::json::Value;

/// The expression source of a `vars` value, or `None` when the value is a literal.
pub fn var_expression(value: &Value) -> Option<&str> {
    value.as_str()?.strip_prefix('=')
}

/// Evaluate every `=`-prefixed value in `vars`, one after the other; literals pass through untouched.
pub async fn evaluate_vars<T: From<Value>, E>(
    vars: &IndexMap<String, Value>,
    mut evaluate: impl AsyncFnMut(&str) -> Result<T, E>,
) -> Result<IndexMap<String, T>, E> {
    let mut out = IndexMap::with_capacity(vars.len());
    for (name, value) in vars {
        let value = match var_expression(value) {
            Some(expression) => evaluate(expression).await?,
            None => value.clone().into(),
        };
        out.insert(name.clone(), value);
    }
    Ok(out)
}
