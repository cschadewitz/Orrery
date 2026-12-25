//! `judge.status` (#701), answered for the caller's current principal, which the server resolves and never
//! the table. From `judgeStatusSource` in packages/daemon/src/server.ts.

use std::rc::Rc;

use orrery_auth::credentials::CredentialStore;
use orrery_auth::{MethodContext, MethodTable, Permission, Principal};
use orrery_base::{LocalBoxFuture, Result};
use orrery_config::SecretsReadModel;
use orrery_control::judge_budget::JudgeBudgetInspection;
use orrery_control::judge_status::{
    JudgeKeyStatus, JudgeStatusAuth, JudgeStatusInputs, JudgeStatusMachine, judge_key_status, judge_status,
};
use orrery_model::OrreryConfig;
use orrery_protocol::generated::judge::JUDGE_STATUS_PARAMS_SCHEMA;
use orrery_protocol::judge::judge_status_for_reader;
use orrery_protocol::{JudgeStatusParams, JudgeStatusResult};

use super::{CurrentPrincipal, row};

/// The key check of a configuration.
pub type JudgeKeyCheck = Rc<dyn Fn(Rc<OrreryConfig>) -> LocalBoxFuture<'static, Result<JudgeKeyStatus>>>;

/// The active generation's configuration and a read-only inspection of the judge's budget. The caller's
/// grants are read from its own current credentials.
#[derive(Clone)]
pub struct JudgeStatusSource {
    pub config: Rc<dyn Fn() -> Rc<OrreryConfig>>,
    pub budget: Rc<dyn Fn() -> LocalBoxFuture<'static, JudgeBudgetInspection>>,
    /// `judge_key_status` by default; a test gives one to count probes.
    pub key: JudgeKeyCheck,
    /// The machine `judge.status` speaks for, named only by a test.
    pub machine: JudgeStatusMachine<'static>,
}

impl JudgeStatusSource {
    pub fn new(
        config: impl Fn() -> Rc<OrreryConfig> + 'static,
        budget: impl Fn() -> LocalBoxFuture<'static, JudgeBudgetInspection> + 'static,
    ) -> Self {
        JudgeStatusSource {
            config: Rc::new(config),
            budget: Rc::new(budget),
            key: Rc::new(|config| {
                Box::pin(async move { judge_key_status((&*config).into(), |name| std::env::var_os(name)).await })
            }),
            machine: JudgeStatusMachine::default(),
        }
    }
}

#[derive(Clone)]
pub struct JudgeStatusRead {
    pub source: JudgeStatusSource,
    pub current: CurrentPrincipal,
    /// Who may see the judge's key reference: the same boundary as `secrets.check`.
    pub secrets: Option<Rc<SecretsReadModel>>,
    /// With token authentication only: loopback keeps no credentials.
    pub credentials: Option<Rc<CredentialStore>>,
}

impl JudgeStatusRead {
    /// The caller as it is now: a revoked or narrowed credential stops answering.
    fn caller(&self, ctx: &MethodContext) -> Result<Principal> {
        (self.current)(ctx, Permission::ConfigRead)
    }

    async fn status(&self, ctx: &MethodContext) -> Result<JudgeStatusResult> {
        let before = self.caller(ctx)?;
        let config = (self.source.config)();
        let plain_rules = config.review.as_ref().and_then(|review| review.plain_rules.as_ref());
        let judge = plain_rules.and_then(|rules| rules.judge.as_ref());
        let credential = judge.and_then(|judge| judge.get("credential")?.as_str());
        // The key is probed only for a caller who may see that reference; otherwise it is withheld unprobed.
        let sees = |principal: &Principal| match (credential, &self.secrets) {
            (Some(credential), Some(secrets)) => secrets.sees(principal, credential),
            _ => Ok(false),
        };
        let may_probe = sees(&before)?;
        let budget = (self.source.budget)().await;
        // Authorized again immediately before the probe: a caller revoked or narrowed during the budget
        // read causes no secret-specific inspection at all.
        let probe = may_probe && sees(&self.caller(ctx)?)?;
        let key = if probe {
            (self.source.key)(config.clone()).await?
        } else {
            JudgeKeyStatus::Withheld
        };
        // Again after the awaits, before anything is answered: the caller, its permission, its secret
        // visibility and its grants as they are now.
        let after = self.caller(ctx)?;
        let visible = probe && sees(&after)?;
        let principals = self
            .credentials
            .as_ref()
            .map(|all| all.current_for_principal(&after.id));
        Ok(judge_status(&JudgeStatusInputs {
            config: (&*config).into(),
            key: if visible { key } else { JudgeKeyStatus::Withheld },
            auth: match &principals {
                Some(principals) => JudgeStatusAuth::Token {
                    principal: &after.id,
                    principals,
                },
                None => JudgeStatusAuth::Loopback,
            },
            budget: &budget,
            machine: self.source.machine,
        }))
    }
}

pub fn add(table: &mut MethodTable, judge: &JudgeStatusRead) {
    row!(
        table,
        with & JUDGE_STATUS_PARAMS_SCHEMA,
        judge,
        "judge.status",
        |judge, JudgeStatusParams { protocol }, ctx| {
            let status = judge.status(&ctx).await?;
            Ok(judge_status_for_reader(status, protocol.as_ref()))
        }
    );
}
