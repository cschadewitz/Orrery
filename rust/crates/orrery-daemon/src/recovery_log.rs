//! One log line per change of state of continuation recovery, from
//! packages/cli/src/continuation-recovery-log.ts.
//!
//! The daemon retries continuation recovery every 5 s (#1197). This logs the first failure with its
//! code and message, nothing while the same failure repeats, a new line if the reason changes, and
//! one line when a later tick passes again.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Json, Logger, OrreryError, json};

pub struct ContinuationRecoveryLog {
    logger: Rc<dyn Logger>,
    last: RefCell<Option<(String, String)>>,
}

impl ContinuationRecoveryLog {
    pub fn new(logger: Rc<dyn Logger>) -> Self {
        ContinuationRecoveryLog {
            logger,
            last: RefCell::default(),
        }
    }

    pub fn passed(&self) {
        if self.last.take().is_some() {
            self.logger.info("Continuation recovery is running again", Json::Null);
        }
    }

    pub fn failed(&self, error: &OrreryError) {
        let code = match error.errno() {
            Some(errno) => errno,
            None if error.is_orrery() => error.code().as_str(),
            None => "UNKNOWN",
        };
        let reason = (code.to_owned(), error.message().to_owned());
        if self.last.borrow().as_ref() == Some(&reason) {
            return;
        }
        let mut fields = json!({ "code": reason.0, "message": reason.1 });
        if code == "STORE_LOCK_TIMEOUT" {
            fields["help"] = "docs/storage/file-locks.md".into();
        }
        self.last.replace(Some(reason));
        self.logger
            .warn("Continuation recovery could not run; retrying every 5 s", fields);
    }
}

#[cfg(test)]
mod tests {
    use orrery_base::LogLevel;
    use orrery_testkit::Lines;

    use super::*;

    #[test]
    fn logs_the_first_failure_with_its_reason_stays_quiet_while_it_repeats_and_says_when_it_clears() {
        let lines = Lines::new();
        let log = ContinuationRecoveryLog::new(lines.clone());
        let count = || lines.all().len();
        let last = || {
            let line = lines.all().pop().unwrap();
            (line.level, line.message, Json::Object(line.fields))
        };
        let text = "lock /store/admission-retries/catalog.lock still held after 100ms";
        let stuck = OrreryError::new("STORE_LOCK_TIMEOUT", text);

        log.passed();
        for _ in 0..12 {
            log.failed(&stuck);
        }
        assert_eq!(count(), 1);
        let fields = json!({ "code": "STORE_LOCK_TIMEOUT", "message": text, "help": "docs/storage/file-locks.md" });
        let message = "Continuation recovery could not run; retrying every 5 s".to_owned();
        assert_eq!(last(), (LogLevel::Warn, message.clone(), fields));

        log.failed(&OrreryError::new("RUN_STATE", "Retry admission journal is unavailable"));
        assert_eq!(count(), 2);
        let fields = json!({ "code": "RUN_STATE", "message": "Retry admission journal is unavailable" });
        assert_eq!(last(), (LogLevel::Warn, message, fields));

        log.passed();
        log.passed();
        assert_eq!(count(), 3);
        assert_eq!(
            last(),
            (
                LogLevel::Info,
                "Continuation recovery is running again".to_owned(),
                json!({})
            )
        );

        log.failed(&stuck);
        assert_eq!(count(), 4);
    }
}
