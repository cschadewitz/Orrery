//! Gates over command hooks whose programs a function stands in for. Each hook is trusted, and
//! nothing of it is started.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Result, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::hooks::{
    DeclaredHook, HookCommandVariables, HookDecisionValue, HookOrigin, HookRefusedRoot, PathFlavour,
    hook_command_variables, hook_ref, hook_source_id,
};
use orrery_hooks::hook_runner::{HookCommandOutcome, HookCommandResult, HookCompletion, HookProcessSlots};
use orrery_hooks::hooks::{
    HOOK_ADMISSION_GATES, HOOK_COMPLETION_GATES, HookCommandRunner, HookCompletionGates, HookEnvelopeDaemon,
    HookEnvelopeRedaction, HookEnvelopeRun, HookEnvelopeScope, HookEnvelopeStep, HookGateScope, HookGates,
    HookGatesOptions, HookSetup, HookTrustReader,
};
use orrery_hooks::lifecycle::{LifecycleGateRunner, RawLifecycleEvent};
use orrery_js::json::{parse_slice, stringify};
use orrery_model::{HOOK_DEFINITION_SCHEMA, HookDefinition};
use orrery_store::{HookTrustCheck, TrustedHook};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::TempWorkspace;
use serde::Serialize;

/// Synthetic: no real credential. Its tail has i/l/o/u, which no ULID or hex id holds, so any six
/// characters of it found anywhere are a disclosure.
pub const CANARY: &str = "SYNTHETIC-CANARY-HOOKS-q7uL2iO9lX4uK8oW";

pub fn leaks(value: &impl Serialize) -> bool {
    let text = stringify(value).to_lowercase();
    let tail = CANARY.rsplit('-').next().unwrap().to_lowercase();
    (0..tail.len() - 5).any(|at| text.contains(&tail[at..at + 6]))
}

/// The programs of a daemon's hooks, and what they are given. The flag `hooks` is on for this thread
/// while it lives.
pub struct Programs {
    envelopes: Rc<RefCell<Vec<Json>>>,
    run: HookCommandRunner,
    /// `config`, `workspace` and the pinned copy of the program.
    dir: TempWorkspace,
    _flag: OnlyFeatures,
}

impl Programs {
    /// The n-th run of a hook, from 1, ends as `answer(n)`.
    pub fn answering(answer: impl Fn(usize) -> HookCommandResult + 'static) -> Self {
        let envelopes: Rc<RefCell<Vec<Json>>> = Rc::default();
        let given = envelopes.clone();
        let run: HookCommandRunner = Rc::new(move |request, _| {
            given.borrow_mut().push(parse_slice(&request.envelope).unwrap());
            let result = answer(given.borrow().len());
            Box::pin(async { Ok(result) })
        });
        let dir = TempWorkspace::new();
        std::fs::create_dir(dir.join("workspace")).unwrap();
        dir.write("config/hooks/gate.sh", "#!/bin/sh\ncat > /dev/null\n");
        dir.write("pinned-gate", "#!/bin/sh\ncat > /dev/null\n");
        Programs {
            envelopes,
            run,
            dir,
            _flag: only_features(&["hooks"]),
        }
    }

    /// What each program that ran was given.
    pub fn envelopes(&self) -> Vec<Json> {
        self.envelopes.borrow().clone()
    }

    /// The daemon's hook with this definition, which need not name its command, as a gate of
    /// `run.admit`, `step.pre` and `prompt.pre`.
    pub fn admission(&self, definition: Json) -> Rc<dyn LifecycleGateRunner> {
        self.admission_with(definition, |_| {})
    }

    pub fn admission_with(
        &self,
        definition: Json,
        change: impl FnOnce(&mut HookGatesOptions),
    ) -> Rc<dyn LifecycleGateRunner> {
        let mut options = self.options(definition);
        change(&mut options);
        Rc::new(HookGates::new(options, &HOOK_ADMISSION_GATES).unwrap())
    }

    /// The daemon's hook with this definition as a gate of `step.completing`.
    pub fn completion(&self, definition: Json) -> Rc<dyn LifecycleGateRunner> {
        let options = self.options(definition);
        Rc::new(HookCompletionGates::new(options, &HOOK_COMPLETION_GATES).unwrap())
    }

    fn options(&self, definition: Json) -> HookGatesOptions {
        let at = |name: &str| self.dir.join(name).to_str().unwrap().to_owned();
        let daemon = HookEnvelopeDaemon {
            instance_id: "inst_1".to_owned(),
            workspace_id: "ws_1".to_owned(),
            orrery_version: "0.10.0".to_owned(),
            protocol: "2.134".to_owned(),
        };
        let trust = Rc::new(Pinned(at("pinned-gate")));
        let mut setup = HookSetup::new(trust, daemon, at("workspace"), HookProcessSlots::new(4).unwrap());
        setup.runner = Some(self.run.clone());

        let hooks = vec![declared(definition)];
        let variables = hook_command_variables(&at("config"), PathFlavour::Posix);
        let roots = vec![HookRefusedRoot {
            source: "workspace.root".to_owned(),
            path: at("workspace"),
        }];
        HookGatesOptions::new(
            setup,
            Rc::new(move |event| {
                let scope = HookGateScope {
                    hooks: hooks.clone(),
                    variables: variables.clone(),
                    run: run_scope(&event),
                    allowed_urls: None,
                };
                Box::pin(async move { Ok(Some(scope)) })
            }),
            Rc::new(move |_| {
                let roots = roots.clone();
                Box::pin(async move { Ok(roots) })
            }),
        )
    }
}

fn declared(mut definition: Json) -> DeclaredHook {
    definition["command"] = json!({ "program": "${ORRERY_HOOKS_DIR}/gate.sh" });
    let definition: HookDefinition = HOOK_DEFINITION_SCHEMA.read(&definition).unwrap();
    let origin = HookOrigin::Daemon;
    DeclaredHook {
        source_id: hook_source_id(&origin),
        r#ref: hook_ref(&origin, &definition.id),
        definition,
        origin,
    }
}

fn run_scope(event: &RawLifecycleEvent) -> Option<HookEnvelopeScope> {
    let run_id = event.run_id.clone()?;
    Some(HookEnvelopeScope {
        run: HookEnvelopeRun {
            id: run_id.clone(),
            root_run_id: run_id,
            workflow_id: "flow".to_owned(),
            workflow_version: "1".to_owned(),
        },
        step: event.step_run_id.clone().map(|id| HookEnvelopeStep {
            agent_id: Some("a".to_owned()),
            host_id: Some("local".to_owned()),
            ..HookEnvelopeStep::new(id, "build".to_owned(), "agent".to_owned(), 1)
        }),
        secrets: HookEnvelopeRedaction::new(|value| match value {
            Json::String(text) => Json::String(text.replace(CANARY, "[REDACTED]")),
            other => other,
        }),
    })
}

/// Trusts every hook, with the program at this path as its pinned copy.
struct Pinned(String);

#[async_trait(?Send)]
impl HookTrustReader for Pinned {
    async fn check(&self, hook: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        let sha = |text: &str| format!("sha256:{}", sha256_hex(text));
        Ok(HookTrustCheck::Trusted(TrustedHook {
            r#ref: hook.r#ref.clone(),
            trust_hash: sha("t"),
            program: Some(self.0.clone()),
            program_digest: Some(sha("p")),
            interpreter: None,
            server_definition: None,
        }))
    }
}

/// A program that decided this, with what it gave as its reason. Its end is verified.
pub fn answered(decision: HookDecisionValue, reason: Option<&str>) -> HookCommandResult {
    let (outcome, exit_code) = match decision {
        HookDecisionValue::Continue => (HookCommandOutcome::Ok, 0),
        _ => (HookCommandOutcome::Blocked, 2),
    };
    let mut result = HookCommandResult::new(outcome, decision, HookCompletion::Verified);
    result.reason = reason.map(str::to_owned);
    result.exit_code = Some(exit_code);
    result.scratch_removed = true;
    result.duration_ms = 5;
    result
}

/// A program that has no objection.
pub fn verified() -> HookCommandResult {
    answered(HookDecisionValue::Continue, None)
}

/// A program that has no objection, but whose end was only observed.
pub fn observed() -> HookCommandResult {
    HookCommandResult {
        completion: HookCompletion::Observed,
        ..verified()
    }
}
