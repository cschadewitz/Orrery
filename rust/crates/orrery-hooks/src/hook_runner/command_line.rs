//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"): the
//! argument vector a command hook runs as. Pure: the platform is a parameter, so every shell's
//! vector is tested on every platform.
//!
//! - No shell: the pinned program itself, with the hook's literal arguments.
//! - `interpreter`: the interpreter's absolute path (resolved when the hook was trusted), then the
//!   pinned program as its script, then the arguments.
//! - `shell`: the named shell runs the pinned program as its script file, by the absolute path it
//!   resolved to when the hook was trusted (`interpreter`), when there is one. There is never an inline
//!   command string, and nothing from the payload is ever a word here: the payload goes on stdin.
//!   `cmd` is Windows only, and its command line is the one place Orrery quotes words itself, so
//!   a word cmd would expand or could break out of (`"`, `%`, a line break) is refused.
//!
//! Anything this cannot run as written is refused with [`HookCommandRefused`], before any process
//! starts.

use orrery_base::node_path::{posix, win32};
use orrery_js::regexp;
use orrery_model::hooks::{HookCommandHandler, HookShell, PathFlavour, hook_command_handler_issues};

/// A command hook that cannot run as given. Its message names why; it never holds payload text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct HookCommandRefused(pub String);

fn refused<T>(why: &str) -> Result<T, HookCommandRefused> {
    Err(HookCommandRefused(why.to_owned()))
}

#[derive(Debug, Clone)]
pub struct HookCommandLineInput {
    /// The pinned copy of the program (#1934): an absolute path.
    pub program: String,
    /// The interpreter's absolute path, or with `shell` the shell's, resolved when the hook was trusted.
    pub interpreter: Option<String>,
    pub shell: Option<HookShell>,
    pub args: Vec<String>,
    pub platform: PathFlavour,
    /// `cmd`'s own path on Windows: the daemon's `ComSpec`, else `<SystemRoot>\System32\cmd.exe`.
    pub com_spec: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCommandLine {
    /// The executable spawned: a path, or a shell's bare name looked up on the hook's `PATH`.
    pub file: String,
    pub args: Vec<String>,
    /// Only for `cmd`, whose command line is quoted here rather than by the runtime.
    pub windows_verbatim_arguments: bool,
}

/// Flags that make PowerShell run one script file and nothing the profile adds.
const POWERSHELL_FLAGS: [&str; 4] = ["-NoLogo", "-NoProfile", "-NonInteractive", "-File"];

/// Characters cmd expands or ends a quoted word at, even inside double quotes with `/v:off`.
const CMD_UNSAFE: [char; 5] = ['"', '%', '\r', '\n', '\0'];

fn is_absolute_on(platform: PathFlavour, path: &str) -> bool {
    match platform {
        PathFlavour::Win32 => win32::is_absolute(path) && regexp!(r"^[A-Za-z]:[\\/]|^\\\\").test(path),
        PathFlavour::Posix => posix::is_absolute(path),
    }
}

/// The vector `input` runs as, or [`HookCommandRefused`].
pub fn hook_command_line(input: &HookCommandLineInput) -> Result<HookCommandLine, HookCommandRefused> {
    let HookCommandLineInput { program, args, .. } = input;
    // The contract's own rules first: absolute program, interpreter or shell, extension and shell.
    let handler = HookCommandHandler {
        // With a shell this is the shell's own path, not an interpreter the hook named beside it.
        interpreter: input.interpreter.clone().filter(|_| input.shell.is_none()),
        shell: input.shell,
        args: (!args.is_empty()).then(|| args.clone()),
        ..HookCommandHandler::new(program.clone())
    };
    if let Some(first) = hook_command_handler_issues(&handler).into_iter().next() {
        return Err(HookCommandRefused(first.message));
    }
    for word in std::iter::once(program).chain(&input.interpreter).chain(args) {
        if word.contains("${") {
            return refused("a ${…} reference is resolved when the hook is trusted; the runner takes none");
        }
        // No operating system passes a NUL in an argument: refused here, before the holder starts (#1948).
        if word.contains('\0') {
            return refused("a program path or argument may not hold a NUL character");
        }
    }
    if !is_absolute_on(input.platform, program) {
        return refused("the program is not an absolute path on this platform");
    }

    let script = |before: &[&str]| -> Vec<String> {
        before
            .iter()
            .map(|word| (*word).to_owned())
            .chain(std::iter::once(program.clone()))
            .chain(args.iter().cloned())
            .collect()
    };
    let plain = |file: &str, args: Vec<String>| HookCommandLine {
        file: file.to_owned(),
        args,
        windows_verbatim_arguments: false,
    };
    let resolved = input.interpreter.as_deref();
    if resolved.is_some_and(|path| !is_absolute_on(input.platform, path)) {
        return refused("the interpreter is resolved to an absolute path when the hook is trusted");
    }
    let run_by = |shell: HookShell, before: &[&str]| plain(resolved.unwrap_or(shell.as_str()), script(before));
    match input.shell {
        None => Ok(match resolved {
            Some(interpreter) => plain(interpreter, script(&[])),
            None => plain(program, args.clone()),
        }),
        Some(shell @ (HookShell::Sh | HookShell::Bash)) => Ok(run_by(shell, &[])),
        Some(shell @ (HookShell::Pwsh | HookShell::Powershell)) => Ok(run_by(shell, &POWERSHELL_FLAGS)),
        Some(HookShell::Cmd) => {
            if input.platform != PathFlavour::Win32 {
                return refused("shell: cmd runs only on Windows");
            }
            let cmd = resolved.or(input.com_spec.as_deref());
            let Some(cmd) = cmd.filter(|path| is_absolute_on(PathFlavour::Win32, path)) else {
                return refused("cmd's own path is not known: ComSpec and SystemRoot are both unset");
            };
            let words = script(&[]);
            if words.iter().any(|word| word.contains(CMD_UNSAFE)) {
                return refused("under shell: cmd a word may not hold \", % or a line break");
            }
            // `/s /c "<line>"`: cmd strips the outer quotes and runs the line; every word is quoted.
            let line: Vec<String> = words.iter().map(|word| format!("\"{word}\"")).collect();
            Ok(HookCommandLine {
                file: cmd.to_owned(),
                args: ["/d", "/v:off", "/s", "/c", &format!("\"{}\"", line.join(" "))]
                    .map(str::to_owned)
                    .to_vec(),
                windows_verbatim_arguments: true,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: &str = "C:\\Windows\\System32\\cmd.exe";

    fn posix(program: &str) -> HookCommandLineInput {
        HookCommandLineInput {
            program: program.into(),
            interpreter: None,
            shell: None,
            args: vec![],
            platform: PathFlavour::Posix,
            com_spec: None,
        }
    }

    fn win(program: &str) -> HookCommandLineInput {
        HookCommandLineInput {
            platform: PathFlavour::Win32,
            com_spec: Some(CMD.into()),
            ..posix(program)
        }
    }

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn line(file: &str, args: &[&str]) -> HookCommandLine {
        HookCommandLine {
            file: file.into(),
            args: words(args),
            windows_verbatim_arguments: false,
        }
    }

    #[test]
    fn each_route_has_its_vector() {
        let flags = ["-NoLogo", "-NoProfile", "-NonInteractive", "-File"];
        let cases = [
            (
                "no shell",
                HookCommandLineInput {
                    args: words(&["--flag", "$(id)"]),
                    ..posix("/store/pinned/abc")
                },
                line("/store/pinned/abc", &["--flag", "$(id)"]),
            ),
            (
                "an interpreter",
                HookCommandLineInput {
                    interpreter: Some("/usr/bin/node".into()),
                    args: words(&["a b"]),
                    ..posix("/store/pinned/abc.mjs")
                },
                line("/usr/bin/node", &["/store/pinned/abc.mjs", "a b"]),
            ),
            (
                "shell: sh",
                HookCommandLineInput {
                    shell: Some(HookShell::Sh),
                    args: words(&["x"]),
                    ..posix("/store/pinned/abc.sh")
                },
                line("sh", &["/store/pinned/abc.sh", "x"]),
            ),
            (
                "shell: bash",
                HookCommandLineInput {
                    shell: Some(HookShell::Bash),
                    ..posix("/store/pinned/abc.sh")
                },
                line("bash", &["/store/pinned/abc.sh"]),
            ),
            (
                "shell: pwsh",
                HookCommandLineInput {
                    shell: Some(HookShell::Pwsh),
                    args: words(&["-x"]),
                    ..posix("/store/pinned/abc.ps1")
                },
                line("pwsh", &[&flags[..], &["/store/pinned/abc.ps1", "-x"]].concat()),
            ),
            (
                "shell: powershell on Windows",
                HookCommandLineInput {
                    shell: Some(HookShell::Powershell),
                    ..win("C:\\store\\pinned\\abc.ps1")
                },
                line("powershell", &[&flags[..], &["C:\\store\\pinned\\abc.ps1"]].concat()),
            ),
            (
                "shell: cmd on Windows, every word quoted",
                HookCommandLineInput {
                    shell: Some(HookShell::Cmd),
                    args: words(&["one", "two & three"]),
                    ..win("C:\\store\\pinned\\a b.cmd")
                },
                HookCommandLine {
                    windows_verbatim_arguments: true,
                    ..line(
                        CMD,
                        &[
                            "/d",
                            "/v:off",
                            "/s",
                            "/c",
                            "\"\"C:\\store\\pinned\\a b.cmd\" \"one\" \"two & three\"\"",
                        ],
                    )
                },
            ),
            (
                "shell: sh, by the path it had when the hook was trusted",
                HookCommandLineInput {
                    interpreter: Some("/usr/bin/dash".into()),
                    shell: Some(HookShell::Sh),
                    args: words(&["x"]),
                    ..posix("/store/pinned/abc")
                },
                line("/usr/bin/dash", &["/store/pinned/abc", "x"]),
            ),
            (
                "shell: powershell, by its path",
                HookCommandLineInput {
                    interpreter: Some("C:\\ps\\powershell.exe".into()),
                    shell: Some(HookShell::Powershell),
                    ..win("C:\\p\\abc.ps1")
                },
                line("C:\\ps\\powershell.exe", &[&flags[..], &["C:\\p\\abc.ps1"]].concat()),
            ),
            (
                "shell: cmd, by its path",
                HookCommandLineInput {
                    interpreter: Some("C:\\w\\cmd.exe".into()),
                    shell: Some(HookShell::Cmd),
                    ..win("C:\\p\\abc.cmd")
                },
                HookCommandLine {
                    windows_verbatim_arguments: true,
                    ..line(
                        "C:\\w\\cmd.exe",
                        &["/d", "/v:off", "/s", "/c", "\"\"C:\\p\\abc.cmd\"\""],
                    )
                },
            ),
            (
                "an executable on Windows",
                win("C:\\store\\pinned\\abc.exe"),
                line("C:\\store\\pinned\\abc.exe", &[]),
            ),
        ];
        for (name, input, expected) in cases {
            assert_eq!(hook_command_line(&input), Ok(expected), "{name}");
        }
    }

    #[test]
    fn what_cannot_run_as_written_is_refused() {
        let shell = |shell, input: HookCommandLineInput| HookCommandLineInput {
            shell: Some(shell),
            ..input
        };
        let args = |args: &[&str], input: HookCommandLineInput| HookCommandLineInput {
            args: words(args),
            ..input
        };
        let interpreter = |interpreter: &str, input: HookCommandLineInput| HookCommandLineInput {
            interpreter: Some(interpreter.into()),
            ..input
        };
        let absolute = "program is an absolute path, or one under ${ORRERY_HOOKS_DIR} or ${ORRERY_CONFIG_DIR}";
        let here = "the program is not an absolute path on this platform";
        let reference = "a ${…} reference is resolved when the hook is trusted; the runner takes none";
        let cmd_word = "under shell: cmd a word may not hold \", % or a line break";
        let nul = "a program path or argument may not hold a NUL character";
        let cases = [
            ("a relative program", posix("hooks/abc.sh"), absolute),
            ("a Windows path on POSIX", posix("C:\\store\\abc.exe"), here),
            ("a POSIX path on Windows", win("/store/abc"), here),
            (
                "an unresolved ${ORRERY_HOOKS_DIR}",
                posix("${ORRERY_HOOKS_DIR}/abc.sh"),
                reference,
            ),
            (
                "an unresolved reference in an argument",
                args(&["${ORRERY_CONFIG_DIR}/x"], posix("/a")),
                reference,
            ),
            (
                "a bare interpreter name",
                interpreter("python3", posix("/a.py")),
                "the interpreter is resolved to an absolute path when the hook is trusted",
            ),
            (
                "a shell's path that is not absolute",
                shell(HookShell::Sh, interpreter("bin/sh", posix("/a.sh"))),
                "the interpreter is resolved to an absolute path when the hook is trusted",
            ),
            (
                "a .cmd without shell: cmd",
                win("C:\\a.cmd"),
                "a .cmd program runs only through shell: cmd",
            ),
            (
                "a .bat through sh",
                shell(HookShell::Sh, win("C:\\a.bat")),
                "a .bat program runs only through shell: cmd",
            ),
            (
                "a .ps1 without PowerShell",
                win("C:\\a.ps1"),
                "a .ps1 program runs only through shell: pwsh or powershell",
            ),
            (
                "shell: cmd off Windows",
                shell(HookShell::Cmd, posix("/a.cmd")),
                "shell: cmd runs only on Windows",
            ),
            (
                "shell: cmd with no known cmd",
                HookCommandLineInput {
                    com_spec: None,
                    ..shell(HookShell::Cmd, win("C:\\a.cmd"))
                },
                "cmd's own path is not known: ComSpec and SystemRoot are both unset",
            ),
            (
                "a \" under cmd",
                shell(HookShell::Cmd, args(&["x\" & calc & \""], win("C:\\a.cmd"))),
                cmd_word,
            ),
            (
                "a % under cmd",
                shell(HookShell::Cmd, args(&["%PATH%"], win("C:\\a.cmd"))),
                cmd_word,
            ),
            (
                "a line break under cmd",
                shell(HookShell::Cmd, args(&["a\r\nb"], win("C:\\a.cmd"))),
                cmd_word,
            ),
            ("a NUL in the program", posix("/a\0b"), nul),
            ("a NUL in an argument", args(&["a\0"], posix("/a")), nul),
        ];
        for (name, input, why) in cases {
            assert_eq!(
                hook_command_line(&input),
                Err(HookCommandRefused(why.to_owned())),
                "{name}"
            );
        }
    }
}
