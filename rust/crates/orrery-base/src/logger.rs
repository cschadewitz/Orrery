//! `Logger`, from packages/core/src/util/logger.ts.

use std::io::Write as _;
use std::rc::Rc;

use orrery_js::json::stringify;
use serde_json::Value;

use crate::clock::{Clock as _, SystemClock};
use crate::error::JsonObject;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        }
    }

    pub fn parse(text: &str) -> Option<LogLevel> {
        [LogLevel::Debug, LogLevel::Info, LogLevel::Warn, LogLevel::Error]
            .into_iter()
            .find(|level| level.as_str() == text)
    }
}

/// Minimal structured logger interface; `serve` wires a console implementation. `fields` is an
/// object, usually from `json!({ … })`, or `Value::Null` for none.
pub trait Logger {
    fn log(&self, level: LogLevel, message: &str, fields: Value);
    fn child(&self, fields: JsonObject) -> Rc<dyn Logger>;

    fn debug(&self, message: &str, fields: Value) {
        self.log(LogLevel::Debug, message, fields);
    }
    fn info(&self, message: &str, fields: Value) {
        self.log(LogLevel::Info, message, fields);
    }
    fn warn(&self, message: &str, fields: Value) {
        self.log(LogLevel::Warn, message, fields);
    }
    fn error(&self, message: &str, fields: Value) {
        self.log(LogLevel::Error, message, fields);
    }
}

struct ConsoleLogger {
    min: LogLevel,
    base: JsonObject,
    sink: Rc<dyn Fn(&str)>,
}

impl Logger for ConsoleLogger {
    fn log(&self, level: LogLevel, message: &str, fields: Value) {
        if level < self.min {
            return;
        }
        let merged = merge(&self.base, fields);
        let extra = if merged.is_empty() {
            String::new()
        } else {
            format!(" {}", stringify(&merged))
        };
        let name = level.as_str().to_uppercase();
        (self.sink)(&format!("{} {name:<5} {message}{extra}", SystemClock.iso_now()));
    }

    fn child(&self, fields: JsonObject) -> Rc<dyn Logger> {
        let base = merge(&self.base, Value::Object(fields));
        Rc::new(ConsoleLogger {
            min: self.min,
            base,
            sink: self.sink.clone(),
        })
    }
}

/// `{ ...base, ...fields }`.
fn merge(base: &JsonObject, fields: Value) -> JsonObject {
    let mut merged = base.clone();
    if let Value::Object(fields) = fields {
        merged.extend(fields);
    }
    merged
}

/// `consoleLogger(min)`: one line for each entry on standard error.
pub fn console_logger(min: LogLevel) -> Rc<dyn Logger> {
    console_logger_to(min, |line| {
        // A closed standard error must not stop the daemon.
        let _ = writeln!(std::io::stderr(), "{line}");
    })
}

pub fn console_logger_to(min: LogLevel, sink: impl Fn(&str) + 'static) -> Rc<dyn Logger> {
    Rc::new(ConsoleLogger {
        min,
        base: JsonObject::new(),
        sink: Rc::new(sink),
    })
}

struct SilentLogger;

impl Logger for SilentLogger {
    fn log(&self, _level: LogLevel, _message: &str, _fields: Value) {}
    fn child(&self, _fields: JsonObject) -> Rc<dyn Logger> {
        Rc::new(SilentLogger)
    }
}

/// `silentLogger`.
pub fn silent_logger() -> Rc<dyn Logger> {
    Rc::new(SilentLogger)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    #[test]
    fn writes_level_message_and_merged_fields() {
        let lines = Rc::new(RefCell::new(Vec::new()));
        let logger = console_logger_to(LogLevel::Info, {
            let lines = lines.clone();
            move |line| lines.borrow_mut().push(line[25..].to_owned())
        });
        let Value::Object(fields) = json!({ "runId": "r1", "n": 1 }) else {
            unreachable!()
        };
        logger.debug("hidden", Value::Null);
        logger.info("plain", Value::Null);
        logger.child(fields).warn("slow", json!({ "n": 2, "ms": 5 }));
        logger.info(
            "numbers",
            json!({ "whole": 5.0, "large": 1e21, "small": 1e-7, "2": "\u{7f}" }),
        );
        assert_eq!(
            *lines.borrow(),
            [
                "INFO  plain",
                r#"WARN  slow {"runId":"r1","n":2,"ms":5}"#,
                "INFO  numbers {\"2\":\"\u{7f}\",\"whole\":5,\"large\":1e+21,\"small\":1e-7}",
            ]
        );
    }
}
