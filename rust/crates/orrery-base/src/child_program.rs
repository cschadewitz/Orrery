//! Which file the name of a child's program stands for, and how it is started.
//!
//! On Windows Node looks for it itself (libuv's `search_path`), in other places than the standard library: a
//! relative name with a folder is looked for in the child's working directory and not in this process's, one
//! without an extension is only ever a `.com` or an `.exe`, and the system's folders are not looked in unless
//! `PATH` names them (there is a `bash.exe` in one of them that is not Git's). A batch file is refused, for its
//! arguments cannot be escaped; the standard library starts it.
//!
//! A child on Windows is given one text and takes its arguments out of it itself. Node writes one with a quotation
//! mark in it within quotation marks; the standard library does so only where there is a space. That is the same to
//! most programs, but not to Git's: outside of quotation marks theirs take `\"` for the start of a quoted part, and
//! `{` and `*` for a pattern of files, so `{"a":1}` would not arrive.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::io;
use std::process::Command;

/// A program that can be started.
pub struct ChildProgram<'a> {
    file: Cow<'a, OsStr>,
    /// Where a bare name was looked for, on Windows.
    path: Option<OsString>,
}

impl<'a> ChildProgram<'a> {
    /// The program `file` for a child in the directory `cwd` (default: this process's own) whose environment has
    /// this `PATH` (default: this process's own). Fails as the start would.
    #[cfg(not(windows))]
    pub fn find(file: &'a OsStr, _cwd: Option<&OsStr>, _path: Option<&OsStr>) -> io::Result<Self> {
        Ok(ChildProgram {
            file: Cow::Borrowed(file),
            path: None,
        })
    }

    /// The command that starts it with these arguments. Its environment names `PATH`, if only to make the standard
    /// library look there first: `env_clear` takes that away, so the caller then gives the child's own.
    pub fn command(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Command {
        let mut command = Command::new(&self.file);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        #[cfg(not(windows))]
        command.args(args);
        #[cfg(windows)]
        for arg in args {
            system::add(&mut command, arg.as_ref());
        }
        command
    }
}

/// The `PATH` that a child gets of an environment. Windows does not care how the name is written, and Node keeps
/// the first of the ways in their order.
pub fn path_of<'a>(env: impl IntoIterator<Item = (&'a OsStr, &'a OsStr)>) -> Option<&'a OsStr> {
    env.into_iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        .max_by(|(one, _), (other, _)| other.cmp(one))
        .map(|(_, value)| value)
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::process::CommandExt;
    use std::path::Path;

    use super::arguments::within_quotes;
    use super::search::{Search, is_batch_file};

    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().collect()
    }

    /// `GetFileAttributesW` finds something that is no folder. It does not follow a link.
    fn is_file(path: &Path) -> bool {
        path.symlink_metadata()
            .is_ok_and(|found| found.file_attributes() & FILE_ATTRIBUTE_DIRECTORY == 0)
    }

    /// The standard library writes all others as Node does, and refuses one with a NUL.
    pub(super) fn add(command: &mut Command, arg: &OsStr) {
        let bytes = arg.as_encoded_bytes();
        if bytes.contains(&b'"') && !bytes.contains(&0) {
            command.raw_arg(OsString::from_wide(&within_quotes(&wide(arg))));
        } else {
            command.arg(arg);
        }
    }

    impl<'a> ChildProgram<'a> {
        /// The program `file` for a child in the directory `cwd` (default: this process's own) whose environment
        /// has this `PATH` (default: this process's own). Fails as the start would.
        pub fn find(file: &'a OsStr, cwd: Option<&OsStr>, path: Option<&OsStr>) -> io::Result<Self> {
            let name = wide(file);
            if is_batch_file(&name) {
                return Err(io::Error::from_raw_os_error(ERROR_INVALID_PARAMETER));
            }
            let cwd = match cwd.filter(|cwd| !cwd.is_empty()) {
                Some(cwd) => cwd.to_owned(),
                None => std::env::current_dir()?.into_os_string(),
            };
            let path = path.map(OsStr::to_owned).or_else(|| std::env::var_os("PATH"));
            let path = path.unwrap_or_default();
            let search = Search {
                file: &name,
                cwd: &wide(&cwd),
                path: &wide(&path),
                // `NeedCurrentDirectoryForExePathW`.
                here: std::env::var_os("NoDefaultCurrentDirectoryInExePath").is_none(),
            };
            let found = search
                .find(&|file| is_file(Path::new(&OsString::from_wide(file))))
                .ok_or_else(|| io::Error::from_raw_os_error(ERROR_FILE_NOT_FOUND))?;
            let found = OsString::from_wide(&found);
            // The child is told its program as it was given, where the standard library finds the same file by it.
            // (`bash -c` puts that name before its errors.) Else it is told the whole path.
            let bare = search.is_bare();
            let known = if bare {
                first_on_path(file, &path).is_some_and(|file| file == found)
            } else {
                let rest = found.as_encoded_bytes().strip_prefix(file.as_encoded_bytes());
                Path::new(file).is_absolute() && rest.is_some_and(|rest| rest.is_empty() || rest == b".exe")
            };
            Ok(ChildProgram {
                file: if known { Cow::Borrowed(file) } else { Cow::Owned(found) },
                path: bare.then_some(path),
            })
        }
    }

    /// Where the standard library finds a bare name first, once the child's `PATH` is set.
    fn first_on_path(file: &OsStr, path: &OsStr) -> Option<OsString> {
        let mut name = file.to_owned();
        if !file.as_encoded_bytes().contains(&b'.') {
            name.push(".exe");
        }
        std::env::split_paths(path)
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(|dir| dir.join(&name))
            .find(|file| is_file(file))
            .map(Into::into)
    }
}

/// Part of libuv's `quote_cmd_arg`.
#[cfg(any(windows, test))]
mod arguments {
    /// An argument with a space or a quotation mark in it, as it is written for the child.
    pub(super) fn within_quotes(arg: &[u16]) -> Vec<u16> {
        const QUOTE: u16 = b'"' as u16;
        const BACKSLASH: u16 = b'\\' as u16;
        let mut written = vec![QUOTE];
        let mut backslashes = 0;
        for &unit in arg {
            if unit == QUOTE {
                // Those before it count twice there, and one more is its own.
                written.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
            }
            backslashes = if unit == BACKSLASH { backslashes + 1 } else { 0 };
            written.push(unit);
        }
        written.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        written.push(QUOTE);
        written
    }
}

/// libuv's `search_path`, over UTF-16 as Windows has it.
#[cfg(any(windows, test))]
mod search {
    const COLON: u16 = b':' as u16;
    const DOT: u16 = b'.' as u16;
    const BACKSLASH: u16 = b'\\' as u16;

    fn is_separator(unit: u16) -> bool {
        unit == BACKSLASH || unit == u16::from(b'/')
    }
    fn is_quote(unit: u16) -> bool {
        unit == u16::from(b'"') || unit == u16::from(b'\'')
    }

    pub(super) struct Search<'a> {
        pub file: &'a [u16],
        /// The child's working directory.
        pub cwd: &'a [u16],
        pub path: &'a [u16],
        /// Whether a bare name is looked for in `cwd` before `path`, as `cmd.exe` does.
        pub here: bool,
    }

    impl Search<'_> {
        /// The folder of `file` as it is written, with its last separator, and the name in it.
        fn parts(&self) -> (&[u16], &[u16]) {
            let folder = self.file.iter().rposition(|&unit| is_separator(unit) || unit == COLON);
            self.file.split_at(folder.map_or(0, |at| at + 1))
        }

        /// Whether `file` is only a name, which `path` is for.
        pub fn is_bare(&self) -> bool {
            self.parts().0.is_empty()
        }

        pub fn find(&self, is_file: &dyn Fn(&[u16]) -> bool) -> Option<Vec<u16>> {
            if self.file.is_empty() || self.file == [DOT] {
                return None;
            }
            let (folder, name) = self.parts();
            // Any dot but one at the very end.
            let first = name.iter().position(|&unit| unit == DOT);
            let extensions: &[&str] = if first.is_some_and(|at| at + 1 < name.len()) {
                &["", "com", "exe"]
            } else {
                &["com", "exe"]
            };
            let within = |folder: &[u16]| {
                let files = extensions
                    .iter()
                    .map(|extension| joined(self.cwd, folder, name, extension));
                files.into_iter().find(|file| is_file(file))
            };
            if !folder.is_empty() {
                return within(folder);
            }
            let here = self.here.then(|| within(&[])).flatten();
            here.or_else(|| folders(self.path).into_iter().find_map(within))
        }
    }

    /// The folders of a `PATH`. One in quotes may hold a semicolon.
    fn folders(path: &[u16]) -> Vec<&[u16]> {
        let mut found = Vec::new();
        let mut rest = path;
        loop {
            let quoted = match rest {
                [quote, after @ ..] if is_quote(*quote) => after
                    .iter()
                    .position(|unit| unit == quote)
                    .map_or(rest.len(), |at| at + 1),
                _ => 0,
            };
            let end = rest[quoted..].iter().position(|&unit| unit == u16::from(b';'));
            let folder = &rest[..end.map_or(rest.len(), |at| quoted + at)];
            if !folder.is_empty() {
                let folder = &folder[usize::from(is_quote(folder[0]))..];
                let closed = folder.last().is_some_and(|&unit| is_quote(unit));
                found.push(&folder[..folder.len() - usize::from(closed)]);
            }
            match end {
                Some(at) => rest = &rest[quoted + at + 1..],
                None => return found,
            }
        }
    }

    /// `name` in `folder`, which is seen from `cwd`.
    fn joined(cwd: &[u16], folder: &[u16], name: &[u16], extension: &str) -> Vec<u16> {
        let drive = |path: &[u16]| path.get(..2).map(String::from_utf16_lossy);
        let (cwd, folder) = match folder {
            // A share, or another whole path without a drive.
            [first, second, _, ..] if is_separator(*first) && is_separator(*second) => (&[][..], folder),
            [first, ..] if is_separator(*first) => (cwd.get(..2).unwrap_or(cwd), folder),
            [_, COLON, third, ..] if is_separator(*third) => (&[][..], folder),
            // From where that drive is, which is known of one drive only.
            [_, COLON, rest @ ..] => match (drive(cwd), drive(folder)) {
                (Some(own), Some(other)) if own.eq_ignore_ascii_case(&other) => (cwd, rest),
                _ => (&[][..], folder),
            },
            _ => (cwd, folder),
        };
        let mut path = Vec::with_capacity(cwd.len() + folder.len() + name.len() + 6);
        for part in [cwd, folder] {
            path.extend_from_slice(part);
            if !part.is_empty() && !path.last().is_some_and(|&unit| is_separator(unit) || unit == COLON) {
                path.push(BACKSLASH);
            }
        }
        path.extend_from_slice(name);
        if !extension.is_empty() {
            if name.last() != Some(&DOT) {
                path.push(DOT);
            }
            path.extend(extension.encode_utf16());
        }
        path
    }

    /// Node's `IsWindowsBatchFile`. Windows takes spaces and dots at the end of a name away.
    pub(super) fn is_batch_file(file: &[u16]) -> bool {
        let file = String::from_utf16_lossy(file);
        let file = file.trim_end_matches(|c: char| c == '.' || c == '\u{b}' || c.is_ascii_whitespace());
        let extension = file.rsplit_once('.').map(|(_, extension)| extension);
        extension.is_some_and(|extension| ["cmd", "bat"].iter().any(|batch| extension.eq_ignore_ascii_case(batch)))
    }
}

#[cfg(test)]
mod tests {
    use super::arguments::within_quotes;
    use super::search::{Search, is_batch_file};
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    /// What `file` is, seen from `C:\at` on a disk of these files, with every file that was looked for before.
    fn looked_for(file: &str, path: &str, here: bool, files: &[&str]) -> (Option<String>, Vec<String>) {
        let asked = std::cell::RefCell::default();
        let (name, path) = (wide(file), wide(path));
        let search = Search {
            file: &name,
            cwd: &wide("C:\\at"),
            path: &path,
            here,
        };
        assert_eq!(search.is_bare(), !file.contains(['\\', '/', ':']));
        let found = search.find(&|file| {
            let file = String::from_utf16(file).unwrap();
            let is_file = files.contains(&&*file);
            Vec::push(&mut asked.borrow_mut(), file);
            is_file
        });
        (
            found.map(|found| String::from_utf16(&found).unwrap()),
            asked.into_inner(),
        )
    }

    #[test]
    fn a_name_is_looked_for_in_each_folder_of_the_path_as_com_then_exe() {
        let (found, asked) = looked_for("git", "C:\\one;D:\\two\\", false, &["D:\\two\\git.exe"]);
        assert_eq!(found.unwrap(), "D:\\two\\git.exe");
        assert_eq!(
            asked,
            [
                "C:\\one\\git.com",
                "C:\\one\\git.exe",
                "D:\\two\\git.com",
                "D:\\two\\git.exe"
            ]
        );
        let (found, asked) = looked_for("git.exe", "C:\\one", true, &[]);
        assert_eq!(found, None);
        assert_eq!(
            asked,
            [
                "C:\\at\\git.exe",
                "C:\\at\\git.exe.com",
                "C:\\at\\git.exe.exe",
                "C:\\one\\git.exe",
                "C:\\one\\git.exe.com",
                "C:\\one\\git.exe.exe",
            ]
        );
    }

    #[test]
    fn a_name_with_a_folder_is_looked_for_there_alone_and_from_the_childs_directory() {
        for (file, asked) in [
            (".\\tools\\x", ["C:\\at\\.\\tools\\x.com", "C:\\at\\.\\tools\\x.exe"]),
            ("tools/x", ["C:\\at\\tools/x.com", "C:\\at\\tools/x.exe"]),
            ("\\tools\\x", ["C:\\tools\\x.com", "C:\\tools\\x.exe"]),
            ("D:\\tools\\x.", ["D:\\tools\\x.com", "D:\\tools\\x.exe"]),
            ("c:x", ["C:\\at\\x.com", "C:\\at\\x.exe"]),
            ("D:x", ["D:x.com", "D:x.exe"]),
            ("//host/share/x", ["//host/share/x.com", "//host/share/x.exe"]),
        ] {
            assert_eq!(
                looked_for(file, "C:\\one", true, &["C:\\one\\x.exe"]),
                (None, asked.map(String::from).into())
            );
        }
        for file in ["", "."] {
            assert_eq!(looked_for(file, "C:\\one", true, &[]), (None, vec![]), "{file:?}");
        }
    }

    #[test]
    fn a_path_may_have_quotes_empty_folders_and_folders_seen_from_the_childs_directory() {
        let asked = looked_for("x.exe", ";;\"C:\\a;b\";'C:\\c';\"\";sub;\"C:\\open;C:\\d", false, &[]).1;
        let first: Vec<_> = asked.iter().step_by(3).collect();
        assert_eq!(
            first,
            [
                "C:\\a;b\\x.exe",
                "C:\\c\\x.exe",
                "C:\\at\\x.exe",
                "C:\\at\\sub\\x.exe",
                "C:\\open;C:\\d\\x.exe",
            ]
        );
    }

    #[test]
    fn a_batch_file_is_known_by_the_name_that_windows_would_open() {
        for file in ["x.cmd", "C:\\a b\\X.BAT", "x.cmd. .", "x.bat\t", ".cmd"] {
            assert!(is_batch_file(&wide(file)), "{file:?}");
        }
        for file in ["cmd", "x.cmd.exe", "x.cmdx", "x.cmd\u{a0}", "x.bat\\y", "", "."] {
            assert!(!is_batch_file(&wide(file)), "{file:?}");
        }
    }

    /// The examples in libuv's own comment, and more.
    #[test]
    fn an_argument_is_written_within_quotation_marks_as_node_writes_it() {
        for (arg, written) in [
            (r#"hello"world"#, r#""hello\"world""#),
            (r#"hello""world"#, r#""hello\"\"world""#),
            (r#"hello\"world"#, r#""hello\\\"world""#),
            (r#"hello\\"world"#, r#""hello\\\\\"world""#),
            (r"hello world\", r#""hello world\\""#),
            (r#"\a\"b"\"#, r#""\a\\\"b\"\\""#),
            (r#"{"a":1}"#, r#""{\"a\":1}""#),
            ("\"", r#""\"""#),
        ] {
            let own = String::from_utf16(&within_quotes(&wide(arg))).unwrap();
            assert_eq!(own, written, "{arg}");
        }
    }

    #[test]
    fn the_first_way_to_write_path_counts_and_of_one_way_the_last() {
        let path = |env: &[(&'static str, &'static str)]| {
            let env = env.iter().map(|(name, value)| (OsStr::new(name), OsStr::new(value)));
            path_of(env).map(|path| path.to_str().unwrap().to_owned())
        };
        assert_eq!(
            path(&[("path", "1"), ("PATH", "2"), ("Path", "3"), ("PATHEXT", "4")]).unwrap(),
            "2"
        );
        assert_eq!(path(&[("Path", "1"), ("Path", "2")]).unwrap(), "2");
        assert_eq!(path(&[("PATHS", "1")]), None);
    }
}

/// Node and this module start the same made-up names. The programs are this test program itself.
#[cfg(all(test, windows))]
mod beside_node {
    use super::*;
    use crate::child_process::{ChildProcess, SpawnOptions, process_env, read_text};
    use orrery_js::json::{parse, stringify};
    use serde_json::{Value, json};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    const SAYS: &str = "ORRERY_TEST_SAYS_WHO_IT_IS";
    const THIS: [&str; 3] = ["child_program::beside_node::says_who_it_is", "--exact", "--nocapture"];

    #[test]
    fn says_who_it_is() {
        if std::env::var_os(SAYS).is_some() {
            let file = std::env::current_exe().unwrap().canonicalize().unwrap();
            let given = std::env::args_os().next().unwrap();
            println!(
                "\nsays {}",
                json!([file.to_str().unwrap().to_lowercase(), given.to_str().unwrap()])
            );
        }
    }

    fn said(output: &str) -> Value {
        let line = output.lines().find_map(|line| line.strip_prefix("says "));
        parse(line.unwrap_or_else(|| panic!("said nothing: {output}"))).unwrap()
    }

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            // Windows does not delete a program that still runs, and the last child may be about to end.
            for _ in 0..100 {
                if std::fs::remove_dir_all(&self.0).is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }

    /// The folders and programs of the test, below one with a space in its name.
    fn made() -> Folder {
        let name = format!("orrery programs {}", std::process::id());
        let root = std::env::temp_dir().canonicalize().unwrap().join(name);
        // Without the `\\?\` that Node would not be given either.
        let root = Folder(PathBuf::from(root.to_str().unwrap().trim_start_matches("\\\\?\\")));
        // A copy, for Windows deletes no other name of a program that runs either.
        let this = root.0.join("this.exe");
        std::fs::create_dir(&root.0).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), &this).unwrap();
        for file in [
            "bin/tool.exe",
            "bin/both.com",
            "bin/both.exe",
            "bin/plain",
            "bin/named.tool",
            "bin/only.com",
            "bin/batch.cmd",
            "bin/dotted.name.exe",
            "a;b/quoted.exe",
            "work/here.exe",
            "work/tools/agent.exe",
            "work/tools/tool.exe",
        ] {
            let file = root.0.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            if std::fs::hard_link(&this, &file).is_err() {
                std::fs::copy(&this, &file).unwrap();
            }
        }
        std::fs::create_dir(root.0.join("bin/folder.exe")).unwrap();
        for text in ["bin/text", "bin/text.exe", "bin/words.tool", "work/tools/words"] {
            std::fs::write(root.0.join(text), "no program").unwrap();
        }
        root
    }

    fn cases(root: &Path) -> Vec<Value> {
        let at = |file: &str| root.join(file).to_str().unwrap().to_owned();
        let bare = "tool tool.exe TOOL both both.exe plain named.tool named only only.com batch.cmd batch dotted.name \
            quoted here agent folder folder.exe text text.exe words.tool nothing whoami cmd.exe .";
        let within = "tools/agent .\\tools\\agent tools\\agent.exe tools\\words tools\\nothing .\\here ..\\bin\\plain \
            ../bin/tool ..\\bin\\both ..\\bin\\batch.cmd";
        let whole = "tool tool.exe both plain named.tool named only batch.cmd dotted.name folder text text.exe words.tool nothing";
        let bare = bare.split_whitespace().map(str::to_owned);
        let within = within.split_whitespace().map(str::to_owned);
        let whole = whole.split_whitespace().flat_map(|name| {
            let file = at(&format!("bin/{name}"));
            [file.replace('\\', "/"), file.replace('/', "\\")]
        });
        let files: Vec<String> = bare.chain(within).chain(whole).chain([String::new()]).collect();
        let (bin, quoted) = (at("bin"), at("a;b"));
        let paths = [
            format!("{bin};{}", at("work\\tools")),
            format!(";;{};\"{quoted}\";{bin}\\", at("missing")),
            "tools;..\\bin".to_owned(),
        ];
        let mut cases = Vec::new();
        for file in &files {
            for path in &paths {
                for cwd in [None, Some(at("work"))] {
                    cases.push(json!({ "file": file, "path": path, "cwd": cwd }));
                }
            }
        }
        cases
    }

    /// What Node prints of `asked`, which this script reads.
    fn node(script: &str, asked: &Value) -> Value {
        let mut node = Command::new("node")
            .args(["-e", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("node");
        let mut input = node.stdin.take().unwrap();
        input.write_all(stringify(asked).as_bytes()).unwrap();
        drop(input);
        let output = node.wait_with_output().unwrap();
        assert!(output.status.success());
        parse(std::str::from_utf8(&output.stdout).unwrap()).unwrap()
    }

    /// Every case with Node's `spawnSync`.
    fn nodes_answers(cases: &[Value]) -> Vec<Value> {
        const SCRIPT: &str = r#"
            const { spawnSync } = require("node:child_process");
            const { cases, args, says } = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
            const others = Object.entries(process.env).filter(([name]) => !/^path$/i.test(name));
            const answers = cases.map(({ file, path, cwd }) => {
              const env = { ...Object.fromEntries(others), Path: path, [says]: "1" };
              try {
                const { error, stdout } = spawnSync(file, args, { cwd: cwd ?? undefined, env, encoding: "utf8" });
                return error ? { code: error.code } : { stdout };
              } catch (error) {
                return { code: error.code };
              }
            });
            console.log(JSON.stringify(answers));
        "#;
        let answers = node(SCRIPT, &json!({ "cases": cases, "args": THIS, "says": SAYS }));
        let answers = answers.as_array().unwrap().iter();
        answers
            .map(|answer| match answer["stdout"].as_str() {
                Some(output) => said(output),
                None => answer["code"].clone(),
            })
            .collect()
    }

    async fn own_answer(case: &Value) -> Value {
        let text = |field: &str| case[field].as_str().map(str::to_owned);
        let others = process_env()
            .into_iter()
            .filter(|(name, _)| !name.eq_ignore_ascii_case("path"));
        let env = [
            ("Path".to_owned(), text("path").unwrap()),
            (SAYS.to_owned(), "1".to_owned()),
        ];
        let options = SpawnOptions {
            cwd: text("cwd"),
            env: Some(others.chain(env).collect()),
            ..SpawnOptions::default()
        };
        match ChildProcess::spawn(&text("file").unwrap(), &THIS, &options) {
            Err(error) => error.code.into(),
            Ok(child) => said(&printed(&child).await),
        }
    }

    async fn printed(child: &ChildProcess) -> String {
        let output = Rc::new(std::cell::RefCell::new(String::new()));
        let into = output.clone();
        read_text(child.take_stdout(), move |text| into.borrow_mut().push_str(text)).await;
        output.take()
    }

    /// `echo` of `cmd.exe` prints its arguments as they were written, with all that is in them.
    #[tokio::test]
    async fn arguments_are_written_as_node_writes_them() {
        const SCRIPT: &str = r#"
            const args = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
            const { stdout } = require("node:child_process").spawnSync("cmd.exe", args, { encoding: "utf8" });
            console.log(JSON.stringify(stdout));
        "#;
        let texts = r#"plain|two words||back\slash\|at the end\|{"a":1}|{"a": 1}|"|a\"b\\"c|\\"\|it's|*.rs|{a,b}|~"#;
        let args: Vec<_> = ["/d", "/c", "echo", "a\ttab"]
            .into_iter()
            .chain(texts.split('|'))
            .collect();
        let own = tokio::task::LocalSet::new()
            .run_until(async {
                let child = ChildProcess::spawn("cmd.exe", &args, &SpawnOptions::default()).unwrap();
                printed(&child).await
            })
            .await;
        assert!(own.contains(r#""{\"a\":1}""#), "{own}");
        assert_eq!(node(SCRIPT, &json!(args)), own);
    }

    #[tokio::test]
    async fn starts_the_programs_that_node_starts_and_fails_where_node_fails() {
        let root = made();
        let cases = cases(&root.0);
        let nodes = nodes_answers(&cases);
        let mut started = 0;
        tokio::task::LocalSet::new()
            .run_until(async {
                for (case, node) in cases.iter().zip(&nodes) {
                    // An empty name is refused by Node's own check of the argument.
                    if case["file"] == "" {
                        continue;
                    }
                    let own = own_answer(case).await;
                    started += usize::from(own.is_array());
                    // The name it was given, or the whole path where the standard library would not find it.
                    let named = own[1] == node[1] || Path::new(own[1].as_str().unwrap_or_default()).is_absolute();
                    let same = if own.is_array() {
                        own[0] == node[0] && named
                    } else {
                        own == *node
                    };
                    assert!(same, "{case}: Node {node}, own {own}");
                }
            })
            .await;
        assert!(started * 4 > cases.len(), "only {started} of {} started", cases.len());
    }
}
