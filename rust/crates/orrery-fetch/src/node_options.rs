//! The switches of Node's own that it takes from the environment.

/// The environment: a variable's value.
pub trait Env: Fn(&str) -> Option<String> {}
impl<F: Fn(&str) -> Option<String>> Env for F {}

/// Whether Node runs with `--<name>`: `NODE_OPTIONS` says so or, where it says nothing, `variable` is `1`.
/// The last word in `NODE_OPTIONS` counts, and `--no-<name>` is one.
pub fn switched_on(env: &impl Env, name: &str, variable: Option<&str>) -> bool {
    let options = env("NODE_OPTIONS").unwrap_or_default();
    let said = options.split_whitespace().rev().find_map(|option| {
        let option = option.strip_prefix("--")?;
        let (on, option) = option
            .strip_prefix("no-")
            .map_or((true, option), |option| (false, option));
        (option == name).then_some(on)
    });
    said.unwrap_or_else(|| variable.and_then(env).as_deref() == Some("1"))
}
