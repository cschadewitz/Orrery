//! What the store's tests share.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, LogLevel, Logger, OrreryError, Result, console_logger_to, node_path};
use serde::de::DeserializeOwned;

/// A temporary directory, removed with everything in it.
pub struct TempDir(tempfile::TempDir);

impl TempDir {
    #[expect(clippy::new_without_default, reason = "it touches the disk")]
    pub fn new() -> Self {
        TempDir(tempfile::Builder::new().prefix("orrery-store-").tempdir().unwrap())
    }

    pub fn path(&self) -> &str {
        self.0.path().to_str().unwrap()
    }

    pub fn join(&self, name: &str) -> String {
        node_path::join(&[self.path(), name])
    }
}

/// `readdir(dir)`, sorted.
pub fn names_in(dir: &str) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

pub fn read(file: &str) -> String {
    std::fs::read_to_string(file).unwrap()
}

pub fn write(file: &str, text: impl AsRef<[u8]>) {
    std::fs::write(file, text).unwrap();
}

/// A logger that keeps its lines, and the lines.
pub fn capture() -> (Rc<dyn Logger>, Rc<RefCell<Vec<String>>>) {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let kept = lines.clone();
    let logger = console_logger_to(LogLevel::Warn, move |line| kept.borrow_mut().push(line.to_owned()));
    (logger, lines)
}

/// A parser from a type's own deserializer.
pub fn parse<T: DeserializeOwned>(raw: Json) -> Result<T> {
    orrery_js::json::from_value(raw).map_err(OrreryError::foreign)
}

#[track_caller]
pub fn assert_code<T>(result: Result<T>, code: ErrorCode) -> OrreryError {
    match result {
        Ok(_) => panic!("expected {} but it succeeded", code.as_str()),
        Err(error) => {
            assert!(error.is(code.clone()), "expected {}, got {error:?}", code.as_str());
            error
        }
    }
}
