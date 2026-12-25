//! Sealed verify for feedback triggers (#1852, experimental flag `feedback-triggers`): whether this
//! host binds the verify step's inputs, under the operator's setting
//! `feedbackTriggers.verifyIsolation` (docs/feedback-triggers.md, "Sealed verify").
//!
//! - **Absent** (the default): nothing is asked of the host. Verify runs in a checkout, its evidence
//!   is provisional, and publication holds every push (`verify-provisional`), as before the setting.
//! - **Set**: the host is asked once, with [`system_feedback_verify_isolation`]. It is available only
//!   when that returns what a verify command runs in (Linux, the system's bubblewrap, every toolchain
//!   directory acceptable, a probe that passes). Anything else is unavailable, with the reason, and
//!   the composition gets no isolation: the same as absent. The reason comes from the same checks run
//!   first ([`system_bubblewrap`], [`feedback_toolchain_problem`]), only to say why; nothing but the
//!   host's own answer makes it available.
//!
//! `orrery serve` decides once, when it starts, and logs the outcome; `orrery triggers status`
//! asks again on this host with the configuration as it reads now. The probe works in a directory
//! of its own under the system's temporary directory, removed when it ends; nothing else is
//! written. Experimental, not a certified guard; available approves no publication.

use async_trait::async_trait;
use orrery_base::Result;
use orrery_guards::codex_exec_isolation::system_bubblewrap;
use orrery_model::FeedbackTriggersConfig;
use orrery_sys::os;

use crate::verify_inputs::{FeedbackVerifyIsolation, feedback_toolchain_problem, system_feedback_verify_isolation};

#[cfg(test)]
mod tests;

/// What this host offers to bind verify inputs, as `orrery triggers status` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackSealedVerify {
    Absent,
    Unavailable {
        toolchain: Vec<String>,
        /// Empty for none, as below.
        scratch: Vec<String>,
        reason: String,
    },
    Available {
        toolchain: Vec<String>,
        scratch: Vec<String>,
        bubblewrap: String,
        version: String,
    },
}

/// The host as the decision sees it. Tests inject one.
#[async_trait(?Send)]
pub trait FeedbackSealedVerifyHost {
    /// `process.platform`.
    fn platform(&self) -> &str;
    fn bubblewrap(&self) -> Option<String>;
    async fn toolchain_problem(&self, path: &str) -> Result<Option<String>>;
    /// [`system_feedback_verify_isolation`]: the only source of an available answer.
    async fn offer(&self, toolchain: &[String], scratch: &[String]) -> Result<Option<FeedbackVerifyIsolation>>;
}

/// The host this process runs on.
#[derive(Clone, Copy, Debug)]
pub struct SystemSealedVerifyHost;

#[async_trait(?Send)]
impl FeedbackSealedVerifyHost for SystemSealedVerifyHost {
    fn platform(&self) -> &str {
        os::PLATFORM
    }

    fn bubblewrap(&self) -> Option<String> {
        system_bubblewrap()
    }

    async fn toolchain_problem(&self, path: &str) -> Result<Option<String>> {
        feedback_toolchain_problem(path).await
    }

    async fn offer(&self, toolchain: &[String], scratch: &[String]) -> Result<Option<FeedbackVerifyIsolation>> {
        system_feedback_verify_isolation(toolchain, scratch).await
    }
}

/// The setting asked of `host`: the status, and the isolation the composition gives verify, which is
/// there only when the status is available.
pub async fn feedback_sealed_verify(
    settings: Option<&FeedbackTriggersConfig>,
    host: &dyn FeedbackSealedVerifyHost,
) -> (FeedbackSealedVerify, Option<FeedbackVerifyIsolation>) {
    let Some(setting) = settings.and_then(|settings| settings.verify_isolation.as_ref()) else {
        return (FeedbackSealedVerify::Absent, None);
    };
    let toolchain = setting.toolchain.clone();
    let scratch = setting.scratch.clone().unwrap_or_default();
    let offered = match offered(&toolchain, &scratch, host).await {
        Ok(offered) => offered,
        Err(error) => Err(format!("the host could not be asked: {}", error.message())),
    };
    match offered {
        Ok(isolation) => {
            let status = FeedbackSealedVerify::Available {
                toolchain,
                scratch,
                bubblewrap: isolation.bubblewrap.clone(),
                version: isolation.version.clone(),
            };
            (status, Some(isolation))
        }
        Err(reason) => {
            let status = FeedbackSealedVerify::Unavailable {
                toolchain,
                scratch,
                reason,
            };
            (status, None)
        }
    }
}

/// The host's own answer, or why there is none.
async fn offered(
    toolchain: &[String],
    scratch: &[String],
    host: &dyn FeedbackSealedVerifyHost,
) -> Result<Result<FeedbackVerifyIsolation, String>> {
    let platform = host.platform();
    if platform != "linux" {
        return Ok(Err(format!("this host is not Linux ({platform})")));
    }
    if host.bubblewrap().is_none() {
        let reason = "no bubblewrap the system installed (owned by root, not writable by others)";
        return Ok(Err(reason.to_owned()));
    }
    for dir in toolchain {
        if let Some(problem) = host.toolchain_problem(dir).await? {
            return Ok(Err(format!("the toolchain is refused: {problem}")));
        }
    }
    let isolation = host.offer(toolchain, scratch).await?;
    Ok(isolation.ok_or_else(|| {
        "bubblewrap's probe did not show the isolation a verify command needs (no namespace could be made, or its mounts or network were not exactly a verify command's)".to_owned()
    }))
}
