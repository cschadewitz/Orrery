//! The rules of a `command` handler (#1933, experimental flag `hooks`; docs/hooks.md): the bodies of
//! `HookCommandHandlerSchema`'s refinements. The runner asks them again before every start.

use orrery_js::{regexp, string};

use super::issue_path::{PathIssue, PathSegment};
use crate::{HOOK_COMMAND_VARIABLES, HookCommandHandler, HookShell};

const WORD_CHARS: usize = 4096;
const ARGS: usize = 64;

/// What is wrong with a word: only the two variables of Orrery's may be referenced.
pub fn hook_word_problems(word: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let mut outside = String::new();
    let mut rest = word;
    // Each `${` up to the next `}`, as `/\$\{([^}]*)\}/g` finds them.
    while let Some(open) = rest.find("${") {
        let after = &rest[open + 2..];
        let Some(close) = after.find('}') else { break };
        if !HOOK_COMMAND_VARIABLES.contains(&&after[..close]) {
            problems.push(format!(
                "only ${{{}}} may be referenced; payload values are never interpolated",
                HOOK_COMMAND_VARIABLES.join("} and ${")
            ));
        }
        outside.push_str(&rest[..open]);
        rest = &after[close + 1..];
    }
    outside.push_str(rest);
    if outside.contains("${") {
        problems.push("an unterminated ${ reference".to_owned());
    }
    problems
}

/// Whether `word` is an absolute path, or one under a directory a variable names.
pub fn is_hook_absolute_word(word: &str) -> bool {
    regexp!(r"^(\/|[A-Za-z]:[\\/]|\$\{(ORRERY_HOOKS_DIR|ORRERY_CONFIG_DIR)\})").test(word)
}

/// The shells a Windows script that is not an executable may run through.
fn script_shells(extension: &str) -> Option<&'static [HookShell]> {
    match extension {
        "cmd" | "bat" => Some(&[HookShell::Cmd]),
        "ps1" => Some(&[HookShell::Pwsh, HookShell::Powershell]),
        _ => None,
    }
}

/// Every problem of a command handler, in the schema's order.
pub fn hook_command_handler_issues(handler: &HookCommandHandler) -> Vec<PathIssue> {
    let mut issues = Vec::new();
    let program = [PathSegment::from("program")];
    check_word(&mut issues, &program, &handler.program);
    if !is_hook_absolute_word(&handler.program) {
        issues.push(issue(
            &program,
            "program is an absolute path, or one under ${ORRERY_HOOKS_DIR} or ${ORRERY_CONFIG_DIR}",
        ));
    }
    if let Some(interpreter) = &handler.interpreter {
        let path = [PathSegment::from("interpreter")];
        check_word(&mut issues, &path, interpreter);
        if !is_hook_absolute_word(interpreter) && interpreter.contains(['\\', '/']) {
            issues.push(issue(&path, "interpreter is an absolute path or a bare name"));
        }
    }
    if let Some(args) = &handler.args {
        // A list over its bound is refused before its items are looked at.
        if args.len() > ARGS {
            let message = format!("Too big: expected array to have <={ARGS} items");
            issues.push(issue(&["args".into()], message));
        } else {
            for (at, arg) in args.iter().enumerate() {
                check_word(&mut issues, &["args".into(), at.into()], arg);
            }
        }
    }
    if handler.interpreter.is_some() && handler.shell.is_some() {
        issues.push(issue(&[], "name an interpreter or a shell, not both"));
    }
    let extension = regexp!(r"\.([A-Za-z0-9]+)$")
        .exec(&handler.program)
        .and_then(|found| found.get(1).map(str::to_ascii_lowercase));
    if let Some(extension) = extension
        && let Some(shells) = script_shells(&extension)
        && !handler.shell.is_some_and(|shell| shells.contains(&shell))
    {
        let names: Vec<&str> = shells.iter().map(|shell| shell.as_str()).collect();
        issues.push(issue(
            &["shell".into()],
            format!("a .{extension} program runs only through shell: {}", names.join(" or ")),
        ));
    }
    issues
}

fn check_word(issues: &mut Vec<PathIssue>, path: &[PathSegment], word: &str) {
    if word.is_empty() {
        issues.push(issue(path, "Too small: expected string to have >=1 characters"));
    }
    if string::code_point_len(word) > WORD_CHARS {
        let message = format!("Too big: expected string to have <={WORD_CHARS} characters");
        issues.push(issue(path, message));
    }
    issues.extend(hook_word_problems(word).into_iter().map(|problem| issue(path, problem)));
}

fn issue(path: &[PathSegment], message: impl Into<String>) -> PathIssue {
    PathIssue {
        path: path.to_vec(),
        message: message.into(),
    }
}
