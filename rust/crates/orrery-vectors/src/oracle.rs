//! A recorder's functions, asked live: for inputs a test makes up, such as a fuzzer's.

use crate::{Answer, scan};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// Set to `1` to run the tests that ask the TypeScript. They need Node 24 and `pnpm install`.
const ENV: &str = "ORRERY_ORACLE";

/// A running `vectors.mjs oracle <area>/<recorder>`.
pub struct Oracle {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    recorder: String,
}

impl Oracle {
    /// Start the recorder's process, or `None` unless `ORRERY_ORACLE=1`, so that `cargo test` needs no
    /// Node. A test that uses it says so and returns:
    ///
    /// ```no_run
    /// let Some(mut oracle) = orrery_vectors::Oracle::start("example/codec") else { return };
    /// let answer = oracle.ask("sha256", "\"text\"");
    /// ```
    ///
    /// CI and the runner set the variable. Panics when it is set and the process does not start.
    #[track_caller]
    pub fn start(recorder: &str) -> Option<Self> {
        if std::env::var(ENV).as_deref() != Ok("1") {
            eprintln!("skipped: set {ENV}=1 to compare with the TypeScript");
            return None;
        }
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let node = std::env::var_os("ORRERY_ORACLE_NODE").unwrap_or_else(|| "node".into());
        let mut child = Command::new(node)
            .args(["--import", "tsx", "rust/tools/vectors.mjs", "oracle", recorder])
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("cannot start Node for the oracle: {e}"));
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap_or_else(|| panic!("no pipe")));
        let mut oracle = Self {
            child,
            input,
            output,
            recorder: recorder.to_owned(),
        };
        let ready = oracle.line();
        assert_eq!(ready, r#"{"ready":true}"#, "the oracle {recorder} did not start");
        Some(oracle)
    }

    /// What the group's `run` answers for `input`, a JSON text in the vector files' notation.
    #[track_caller]
    pub fn ask(&mut self, group: &str, input: &str) -> Answer {
        assert!(!input.contains('\n'), "an oracle's input is one line of JSON");
        let request = format!("{{\"group\":{},\"input\":{input}}}\n", crate::quoted(group));
        let pipe = self.input.as_mut().unwrap_or_else(|| panic!("no pipe"));
        pipe.write_all(request.as_bytes())
            .and_then(|()| pipe.flush())
            .unwrap_or_else(|e| panic!("the oracle {} is gone: {e}", self.recorder));
        let line = self.line();
        match scan::members(&line).as_deref() {
            Ok([("output", text)]) => Answer::Output((*text).to_owned()),
            Ok([("error", text)]) => Answer::Error((*text).to_owned()),
            _ => panic!("the oracle {} answered {line}", self.recorder),
        }
    }

    /// Ask, and compare as `Vectors::check` does.
    #[track_caller]
    pub fn check(&mut self, group: &str, input: &str, actual: &Answer) {
        if let Some(difference) = self.ask(group, input).difference(actual) {
            panic!(
                "{}.{group} differs from TypeScript\ninput: {input}\n{difference}",
                self.recorder
            );
        }
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        let read = self.output.read_line(&mut line);
        match read {
            Ok(n) if n > 0 && line.ends_with('\n') => line.trim_end_matches('\n').to_owned(),
            _ => panic!("the oracle {} ended; its error is above", self.recorder),
        }
    }
}

impl Drop for Oracle {
    fn drop(&mut self) {
        // The end of its input ends it.
        drop(self.input.take());
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::Oracle;
    use crate::Answer;

    #[test]
    fn answers_like_the_recorded_vectors() {
        let Some(mut oracle) = Oracle::start("example/codec") else {
            return;
        };
        for group in ["echo", "sha256", "refusal"] {
            for case in crate::load(&format!("example/codec.{group}")).cases() {
                assert_eq!(oracle.ask(group, &case.input), case.answer, "{group}: {}", case.name);
            }
        }
        oracle.check("echo", "[1]", &Answer::json(&[1]));
    }
}
