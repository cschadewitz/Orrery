//! Bounded, shared termination of one owned agent process handle.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{ErrorCode, OrreryError, Promise, Result, describe_error};
use orrery_contracts::agents::{AgentProcessHandle, Signal};
use serde_json::{Value, json};

/// Each signal gets at most two seconds to produce an observed direct-child exit.
pub const EXIT_GRACE_MS: u64 = 2_000;

/// Ends one process. Clones share the one termination.
#[derive(Clone)]
pub struct ProcessCleanup {
    process: Rc<dyn AgentProcessHandle>,
    grace: Duration,
    started: Rc<RefCell<Option<Promise<Result<()>>>>>,
}

/// Only this live handle is owned. No descendant or remote-process exit is implied. `grace_ms`
/// replaces the per-signal wait; production leaves it at [`EXIT_GRACE_MS`].
pub fn process_cleanup(process: Rc<dyn AgentProcessHandle>, grace_ms: Option<u64>) -> ProcessCleanup {
    ProcessCleanup {
        process,
        grace: Duration::from_millis(grace_ms.unwrap_or(EXIT_GRACE_MS)),
        started: Rc::default(),
    }
}

impl ProcessCleanup {
    /// Start the termination, or join the one that runs. It goes on whether or not anybody waits.
    pub fn run(&self) -> Promise<Result<()>> {
        self.started
            .borrow_mut()
            .get_or_insert_with(|| Promise::spawn(terminate(self.process.clone(), self.grace)))
            .clone()
    }
}

async fn terminate(process: Rc<dyn AgentProcessHandle>, grace: Duration) -> Result<()> {
    // An already-settled exit is seen before anything is sent.
    let exit = process.exited();
    let mut signal_errors: Vec<Value> = Vec::new();
    for signal in [Signal::TERM, Signal::KILL] {
        if matches!(exit.peek(), Some(Ok(_))) {
            return Ok(());
        }
        if let Err(error) = process.kill(signal) {
            signal_errors.push(json!({ "signal": signal.as_str(), "error": describe_error(&error) }));
        }
        // An exit that cannot be observed is not evidence the process is gone, so the next signal
        // follows it at once.
        if matches!(tokio::time::timeout(grace, exit.clone()).await, Ok(Ok(_))) {
            return Ok(());
        }
    }
    Err(OrreryError::new(
        ErrorCode::AgentTransport,
        "agent cleanup incomplete: direct-child exit was not observed",
    )
    .with_details(json!({ "cleanupIncomplete": true, "signalErrors": signal_errors })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_base::Resolver;
    use orrery_contracts::acp::MessageStream;
    use orrery_contracts::agents::ProcessExit;

    struct Child {
        exited: Promise<Result<ProcessExit>>,
        exit: Resolver<Result<ProcessExit>>,
        kills: RefCell<Vec<&'static str>>,
        /// Exits as soon as a signal is sent.
        cooperative: bool,
        refuses: bool,
    }

    impl Child {
        fn new() -> Self {
            let (exited, exit) = Promise::with_resolver();
            Child {
                exited,
                exit,
                kills: RefCell::default(),
                cooperative: false,
                refuses: false,
            }
        }
        fn exit(&self) {
            self.exit.resolve(Ok(ProcessExit {
                code: Some(0),
                signal: None,
            }));
        }
        fn kills(&self) -> Vec<&'static str> {
            self.kills.borrow().clone()
        }
    }

    impl AgentProcessHandle for Child {
        fn stream(&self) -> Result<MessageStream> {
            Err(OrreryError::plain("no stream"))
        }
        fn pid(&self) -> Option<u32> {
            None
        }
        fn exited(&self) -> Promise<Result<ProcessExit>> {
            self.exited.clone()
        }
        fn stderr_tail(&self) -> String {
            String::new()
        }
        fn kill(&self, signal: Signal) -> Result<()> {
            self.kills.borrow_mut().push(signal.as_str());
            if self.cooperative {
                self.exit();
            }
            if self.refuses {
                return Err(OrreryError::plain("signal refused"));
            }
            Ok(())
        }
    }

    async fn local<T>(work: impl Future<Output = T>) -> T {
        tokio::task::LocalSet::new().run_until(work).await
    }

    /// `vi.advanceTimersByTimeAsync`.
    async fn advance(ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn does_not_signal_an_already_exited_child() {
        local(async {
            let child = Rc::new(Child::new());
            let cleanup = process_cleanup(child.clone(), None);
            child.exit();
            cleanup.run().await.unwrap();
            assert!(child.kills().is_empty());
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn shares_concurrent_and_repeated_cleanup() {
        local(async {
            let child = Rc::new(Child {
                cooperative: true,
                ..Child::new()
            });
            let cleanup = process_cleanup(child.clone(), None);
            let (first, second) = (cleanup.run(), cleanup.clone().run());
            first.await.unwrap();
            second.await.unwrap();
            cleanup.run().await.unwrap();
            assert_eq!(child.kills(), ["SIGTERM"]);
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn escalates_once_and_waits_for_the_actual_exit() {
        local(async {
            let child = Rc::new(Child::new());
            let pending = process_cleanup(child.clone(), None).run();
            advance(2_001).await;
            assert_eq!(child.kills(), ["SIGTERM", "SIGKILL"]);
            assert!(!pending.is_settled());
            child.exit();
            pending.await.unwrap();
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn waits_the_grace_after_each_signal() {
        for (grace_ms, expected) in [(None, 2_000), (Some(100), 100)] {
            local(async {
                let child = Rc::new(Child::new());
                let pending = process_cleanup(child.clone(), grace_ms).run();
                advance(expected - 1).await;
                assert_eq!(child.kills(), ["SIGTERM"]);
                advance(2).await;
                assert_eq!(child.kills(), ["SIGTERM", "SIGKILL"]);
                advance(expected - 3).await;
                assert!(!pending.is_settled());
                advance(3).await;
                assert!(pending.peek().unwrap().is_err());
            })
            .await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn bounds_an_unobserved_exit() {
        for refuses in [false, true] {
            local(async {
                let child = Rc::new(Child {
                    refuses,
                    ..Child::new()
                });
                let cleanup = process_cleanup(child.clone(), None);
                let error = cleanup.run().await.unwrap_err();
                assert!(error.is(ErrorCode::AgentTransport));
                assert_eq!(error.detail("cleanupIncomplete"), Some(&json!(true)));
                let errors = error.detail("signalErrors").unwrap().as_array().unwrap();
                if refuses {
                    assert_eq!(errors.len(), 2);
                    assert_eq!(errors[0]["signal"], "SIGTERM");
                    assert_eq!(errors[1]["signal"], "SIGKILL");
                    assert!(errors.iter().all(|e| e["error"]["message"] == "signal refused"));
                } else {
                    assert!(errors.is_empty());
                }
                assert!(cleanup.run().await.is_err());
                assert_eq!(child.kills().len(), 2);
            })
            .await;
        }
    }
}
