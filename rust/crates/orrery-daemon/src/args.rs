//! The command line, read as `parseArgs` of `node:util` reads it in packages/cli/src/main.ts.
//!
//! Every option of the CLI is known here, because an option of another command is not an error
//! for `orrery serve` either.

use indexmap::IndexMap;
use orrery_base::{Json, OrreryError, Result};

/// Options with one value.
const TEXT: &[&str] = &[
    "config",
    "endpoint",
    "token-env",
    "toolset",
    "cwd",
    "workflow-version",
    "expected-workflow-revision",
    "tailnet-ingress",
    "tailnet-app-capability",
    "proxy-socket",
    "preset",
    "label",
    "runs-scope",
    "expires-at",
    "item-workflow",
    "template-pack",
    "body",
    "body-file",
    "idempotency-key",
    "dir",
    "log-level",
    "note",
    "checkpoint",
    "plan",
    "status",
    "rationale",
    "workflow",
    "run",
    "host",
    "port",
    "ssh-port",
    "identity",
    "confirm",
    "pool",
    "remote-id",
    "repo",
    "name",
    "kind",
    "why",
    "topic",
    "participant",
    "state",
    "limit",
    "cursor",
    "place",
    "since",
    "until",
    "suite",
    "min-pass-rate",
    "view",
    "expected",
    "revision",
    "reason",
    "title",
    "message",
    "definition",
    "program",
    "interpreter",
    "event",
    "scope",
    "hook",
    "fixture",
    "from-run",
    "seq",
    "index",
    "out",
    "dashboard-lan",
    "dashboard-tls-cert",
    "dashboard-tls-key",
    "source-secret",
    "publish-secret",
    "prepare",
    "opt-out-label",
    "from",
    "to",
    "by",
];
/// Options that may be given more than once.
const LISTS: &[&str] = &[
    "var",
    "var-json",
    "trusted-proxy",
    "allow-origin",
    "workflow-scope",
    "plan-scope",
    "secret",
    "mcp-server",
    "skill",
    "judge-disclosure-kind",
    "host-key",
    "permission",
    "jump-host-key",
    "agent",
    "model",
    "ref",
    "dashboard-name",
    "dashboard-allow",
    "reviewer",
    "verify",
    "protected-branch",
];
/// Options without a value.
const SWITCHES: &[&str] = &[
    "unauthenticated-loopback",
    "judge-disclosure",
    "peers",
    "issue",
    "coordinator",
    "tailnet",
    "push-bundle",
    "join",
    "restart",
    "json",
    "all",
    "full",
    "mine",
    "shareable",
    "not-worse",
    "pinned",
    "yes",
    "follow",
    "pending",
    "local",
    "force",
    "quiet",
    "eval-trials",
    "mermaid",
    "keep",
    "run-again",
    "abandon",
    "exclusive",
    "no-resume",
    "read-only",
    "dashboard",
    "update",
    "help",
    "version",
];

/// The options that were given. A later value of an option with one value replaces the earlier.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    values: IndexMap<String, Vec<String>>,
}

impl Flags {
    /// An option with one value.
    pub fn text(&self, name: &str) -> Option<&str> {
        debug_assert!(TEXT.contains(&name), "--{name} has one value");
        self.values.get(name)?.first().map(String::as_str)
    }

    /// An option that may be given more than once; `None` when it was not given.
    pub fn list(&self, name: &str) -> Option<&[String]> {
        debug_assert!(LISTS.contains(&name), "--{name} is a list");
        self.values.get(name).map(Vec::as_slice)
    }

    /// An option without a value.
    pub fn on(&self, name: &str) -> bool {
        debug_assert!(SWITCHES.contains(&name), "--{name} has no value");
        self.values.contains_key(name)
    }

    /// Set an option, as if it had been given.
    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        let values = self.values.entry(name.to_owned()).or_default();
        if !LISTS.contains(&name) {
            values.clear();
        }
        values.push(value.into());
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub flags: Flags,
    pub positionals: Vec<String>,
}

/// Read the arguments after the program's own name. Errors carry Node's message.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Args> {
    let mut parsed = Args::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            parsed.positionals.extend(args);
            break;
        }
        let Some(long) = arg.strip_prefix("--") else {
            match arg.strip_prefix('-').and_then(|short| short.chars().next()) {
                Some(letter) => return Err(unknown(&format!("-{letter}"))),
                None => parsed.positionals.push(arg),
            }
            continue;
        };
        // Node looks for "=" from the fourth character, so "--=x" is an option of that name.
        let (name, inline) = match long.char_indices().skip(1).find(|(_, char)| *char == '=') {
            Some((at, _)) => (&long[..at], Some(&long[at + 1..])),
            None => (long, None),
        };
        if SWITCHES.contains(&name) {
            if inline.is_some() {
                return Err(OrreryError::plain(format!(
                    "Option '--{name}' does not take an argument"
                )));
            }
            parsed.flags.set(name, "");
        } else if TEXT.contains(&name) || LISTS.contains(&name) {
            let value = match inline {
                Some(value) => value.to_owned(),
                None => match args.next() {
                    None => {
                        return Err(OrreryError::plain(format!(
                            "Option '--{name} <value>' argument missing"
                        )));
                    }
                    Some(value) if value.len() > 1 && value.starts_with('-') => {
                        return Err(OrreryError::plain(format!(
                            "Option '--{name}' argument is ambiguous.\n\
                             Did you forget to specify the option argument for '--{name}'?\n\
                             To specify an option argument starting with a dash use '--{name}=-XYZ'."
                        )));
                    }
                    Some(value) => value,
                },
            };
            parsed.flags.set(name, value);
        } else {
            return Err(unknown(&format!("--{name}")));
        }
    }
    Ok(parsed)
}

fn unknown(option: &str) -> OrreryError {
    OrreryError::plain(format!(
        "Unknown option '{option}'. To specify a positional argument starting with a '-', place it at the end of \
         the command after '--', as in '-- {}",
        orrery_js::json::stringify(&Json::from(option))
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Result<Args> {
        parse(line.split(' ').map(str::to_owned))
    }
    fn refusal(line: &str) -> String {
        read(line).unwrap_err().message().to_owned()
    }

    #[test]
    fn reads_options_of_each_kind() {
        let args =
            read("--cwd /w serve --port=-1 --read-only --allow-origin a --allow-origin=b --port 7 -- --x -").unwrap();
        assert_eq!(args.positionals, ["serve", "--x", "-"]);
        assert_eq!(args.flags.text("cwd"), Some("/w"));
        assert_eq!(args.flags.text("port"), Some("7"));
        assert_eq!(
            args.flags.list("allow-origin"),
            Some(&["a".to_owned(), "b".to_owned()][..])
        );
        assert_eq!(args.flags.list("trusted-proxy"), None);
        assert!(args.flags.on("read-only") && !args.flags.on("no-resume"));
    }

    /// The table of packages/cli/src/main.ts, `OPTIONS`.
    #[test]
    fn knows_every_option_of_the_cli() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../packages/cli/src/main.ts");
        let source = std::fs::read_to_string(file).unwrap();
        let table = source.split_once("const OPTIONS = {\n").unwrap().1;
        let table = table.split_once("\n} as const;").unwrap().0;
        let mut theirs: [Vec<&str>; 3] = Default::default();
        for line in table.lines().map(str::trim) {
            let Some((name, declared)) = line.split_once(": {") else {
                continue;
            };
            let kind = match declared.trim() {
                r#"type: "string" },"# => 0,
                r#"type: "string", multiple: true },"# => 1,
                r#"type: "boolean" },"# => 2,
                other => panic!("{name}: {other}"),
            };
            theirs[kind].push(name.trim_matches('"'));
        }
        for (ours, mut theirs) in [TEXT, LISTS, SWITCHES].into_iter().zip(theirs) {
            let mut ours = ours.to_vec();
            ours.sort_unstable();
            theirs.sort_unstable();
            assert_eq!(ours, theirs);
        }
    }

    #[test]
    fn refuses_with_nodes_messages() {
        let hint = "To specify a positional argument starting with a '-', place it at the end of the command after \
                    '--', as in '-- ";
        assert_eq!(
            refusal("serve --bogus=1"),
            format!("Unknown option '--bogus'. {hint}\"--bogus\"")
        );
        assert_eq!(refusal("serve -abc"), format!("Unknown option '-a'. {hint}\"-a\""));
        assert_eq!(refusal("serve --port"), "Option '--port <value>' argument missing");
        assert_eq!(refusal("serve --json=1"), "Option '--json' does not take an argument");
        assert_eq!(
            refusal("serve --port --json"),
            "Option '--port' argument is ambiguous.\nDid you forget to specify the option argument for '--port'?\n\
             To specify an option argument starting with a dash use '--port=-XYZ'."
        );
    }
}
