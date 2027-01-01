use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Json, JsonObject, LogLevel, Logger};

/// One line that was logged, with the fields of the loggers it came through.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub level: LogLevel,
    pub message: String,
    pub fields: JsonObject,
}

/// A logger that keeps its lines. Its children write to the same list.
#[derive(Default)]
pub struct Lines {
    base: JsonObject,
    lines: Rc<RefCell<Vec<Line>>>,
}

impl Lines {
    pub fn new() -> Rc<Lines> {
        Rc::default()
    }

    /// The lines so far.
    pub fn all(&self) -> Vec<Line> {
        self.lines.borrow().clone()
    }

    /// The messages logged at `level` so far.
    pub fn at(&self, level: LogLevel) -> Vec<String> {
        self.lines
            .borrow()
            .iter()
            .filter(|line| line.level == level)
            .map(|line| line.message.clone())
            .collect()
    }

    /// The lines since the last call.
    pub fn take(&self) -> Vec<Line> {
        self.lines.take()
    }
}

impl Logger for Lines {
    fn log(&self, level: LogLevel, message: &str, fields: Json) {
        let mut all = self.base.clone();
        if let Json::Object(fields) = fields {
            all.extend(fields);
        }
        self.lines.borrow_mut().push(Line {
            level,
            message: message.to_owned(),
            fields: all,
        });
    }

    fn child(&self, fields: JsonObject) -> Rc<dyn Logger> {
        let mut base = self.base.clone();
        base.extend(fields);
        Rc::new(Lines {
            base,
            lines: self.lines.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use orrery_base::json;

    use super::*;

    #[test]
    fn keeps_the_lines_of_children_with_their_fields() {
        let lines = Lines::new();
        let Json::Object(fields) = json!({ "component": "store" }) else {
            unreachable!()
        };
        lines.child(fields).warn("slow", json!({ "ms": 5 }));
        lines.info("up", Json::Null);
        assert_eq!(lines.at(LogLevel::Warn), ["slow"]);
        assert_eq!(
            Json::Object(lines.take()[0].fields.clone()),
            json!({ "component": "store", "ms": 5 })
        );
        assert!(lines.all().is_empty());
    }
}
