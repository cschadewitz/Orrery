//! What the hooks core's tests share.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, OrreryError, Promise, Resolver, Result, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::hooks::{
    DeclaredHook, HookCommandVariables, HookDecisionValue, HookOrigin, HookRefusedRoot, PathFlavour,
    hook_command_variables, hook_ref, hook_source_id,
};
use orrery_hooks::hook_runner::{
    HookCommandFailure, HookCommandOutcome, HookCommandRequest, HookCommandResult, HookCompletion, HookContainment,
    HookContainmentKind, HookProcessSlots, HookRunnerOptions, run_hook_command,
};
use orrery_hooks::hooks::{HookCommandRunner, HookEnvelopeDaemon, HookSetup, HookTrustReader};
use orrery_js::json::{parse, parse_slice, stringify};
use orrery_js::string::byte_len;
use orrery_model::{HOOK_DEFINITION_SCHEMA, HookAssurance};
use orrery_store::{HookTrustCheck, HookTrustRecord, HookUntrustedReason, TrustedHook};
use orrery_sys::crypto::sha256_hex;
use tempfile::TempDir;

use crate::processes;

pub fn repository(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").join(path)
}

/// `sha256:` and the hex digest of `text`.
pub fn sha(text: &str) -> String {
    format!("sha256:{}", sha256_hex(text))
}

/// A golden envelope of the contract (packages/core/test/fixtures/hooks).
pub fn golden_envelope(event: &str) -> Json {
    let file = repository("packages/core/test/fixtures/hooks").join(format!("{event}.json"));
    parse(&fs::read_to_string(file).unwrap()).unwrap()
}

/// How long `text` is in JavaScript, as a content or text field's `length`.
pub fn length(text: &str) -> i64 {
    i64::try_from(orrery_js::string::len(text)).unwrap()
}

/// How many bytes `value` takes as JSON.
pub fn json_bytes(value: &Json) -> usize {
    byte_len(&stringify(value))
}

/// The directories and programs a dispatcher or a gate works with, with the `hooks` flag on.
pub struct Fixture {
    pub store_dir: String,
    pub config_dir: String,
    pub workspace: String,
    /// The copy the trust store pinned.
    pub pinned: String,
    /// Where all of them are.
    pub base: String,
    _dir: Option<TempDir>,
    _flag: OnlyFeatures,
}

impl Fixture {
    pub fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let base = orrery_testkit::real_path(dir.path());
        let fixture = Fixture {
            _dir: Some(dir),
            ..Self::over(base.to_str().unwrap())
        };
        fs::create_dir_all(format!("{}/hooks", fixture.config_dir)).unwrap();
        fs::create_dir_all(&fixture.workspace).unwrap();
        fs::write(
            format!("{}/hooks/notify.sh", fixture.config_dir),
            "#!/bin/sh\ncat > /dev/null\n",
        )
        .unwrap();
        fixture.pin("#!/bin/sh\ncat > /dev/null\n");
        fixture
    }

    /// The directories another process made under `base`, and removes.
    pub fn over(base: &str) -> Self {
        Fixture {
            store_dir: format!("{base}/store"),
            config_dir: format!("{base}/config"),
            workspace: format!("{base}/workspace"),
            pinned: format!("{base}/pinned-notify"),
            base: base.to_owned(),
            _dir: None,
            _flag: only_features(&["hooks"]),
        }
    }

    /// Make `body` the pinned program, and return its digest.
    pub fn pin(&self, body: &str) -> String {
        #[cfg(not(unix))]
        fs::write(&self.pinned, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            orrery_testkit::write_program(&self.pinned, body);
            fs::set_permissions(&self.pinned, fs::Permissions::from_mode(0o700)).unwrap();
        }
        sha(body)
    }

    pub fn variables(&self) -> HookCommandVariables {
        hook_command_variables(&self.config_dir, PathFlavour::Posix)
    }

    /// The agents' directories: the workspace, and `more`.
    pub fn roots(&self) -> Vec<HookRefusedRoot> {
        vec![HookRefusedRoot {
            source: "workspace.root".to_owned(),
            path: self.workspace.clone(),
        }]
    }

    pub fn setup(&self, trust: Rc<dyn HookTrustReader>) -> HookSetup {
        let slots = HookProcessSlots::new(4).unwrap();
        HookSetup::new(trust, daemon(), self.workspace.clone(), slots)
    }
}

pub fn daemon() -> HookEnvelopeDaemon {
    HookEnvelopeDaemon {
        instance_id: "inst_1".to_owned(),
        workspace_id: "ws_1".to_owned(),
        orrery_version: "0.10.0".to_owned(),
        protocol: "2.129".to_owned(),
    }
}

/// A daemon hook `id`, with a command of the hooks directory unless `definition` names its handler.
pub fn hook(id: &str, definition: Json) -> DeclaredHook {
    hook_of(HookOrigin::Daemon, id, definition)
}

pub fn hook_of(origin: HookOrigin, id: &str, definition: Json) -> DeclaredHook {
    let mut whole = json!({ "id": id });
    let handlers = ["command", "http", "mcp", "orrery"];
    if handlers.iter().all(|handler| definition.get(handler).is_none()) {
        whole["command"] = json!({ "program": "${ORRERY_HOOKS_DIR}/notify.sh" });
    }
    for (key, value) in definition.as_object().unwrap() {
        whole[key] = value.clone();
    }
    DeclaredHook {
        source_id: hook_source_id(&origin),
        r#ref: hook_ref(&origin, id),
        definition: HOOK_DEFINITION_SCHEMA.read(&whole).unwrap(),
        origin,
    }
}

/// A trust reader that trusts every hook with the pinned program, except the references in `untrusted`.
pub struct Trust {
    pub program: String,
    pub digest: String,
    pub interpreter: Option<String>,
    pub untrusted: RefCell<HashMap<String, HookUntrustedReason>>,
    /// Trust records by reference, as the synchronous read gives them.
    pub records: RefCell<HashMap<String, HookTrustRecord>>,
}

impl Trust {
    pub fn all(fixture: &Fixture) -> Rc<Self> {
        Self::with_digest(fixture, sha("p"))
    }

    pub fn with_digest(fixture: &Fixture, digest: String) -> Rc<Self> {
        Rc::new(Trust {
            program: fixture.pinned.clone(),
            digest,
            interpreter: None,
            untrusted: RefCell::default(),
            records: RefCell::default(),
        })
    }

    /// The pinned program with this digest, trusted with the interpreter that runs it.
    pub fn run_by(fixture: &Fixture, digest: String, interpreter: Option<String>) -> Rc<Self> {
        let trust = Rc::into_inner(Self::with_digest(fixture, digest)).unwrap();
        Rc::new(Trust { interpreter, ..trust })
    }

    pub fn distrust(&self, reference: &str, reason: HookUntrustedReason) {
        self.untrusted.borrow_mut().insert(reference.to_owned(), reason);
    }
}

#[async_trait(?Send)]
impl HookTrustReader for Trust {
    async fn check(&self, hook: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        let r#ref = hook.r#ref.clone();
        if let Some(&reason) = self.untrusted.borrow().get(&r#ref) {
            return Ok(HookTrustCheck::Untrusted { r#ref, reason });
        }
        let command = hook.definition.command.is_some();
        Ok(HookTrustCheck::Trusted(TrustedHook {
            trust_hash: match self.records.borrow().get(&r#ref) {
                Some(record) => record.trust_hash.clone(),
                None => sha("t"),
            },
            r#ref,
            program: command.then(|| self.program.clone()),
            program_digest: command.then(|| self.digest.clone()),
            interpreter: self.interpreter.clone().filter(|_| command),
            server_definition: None,
        }))
    }

    fn current_sync(&self, reference: &str) -> Result<Option<HookTrustRecord>> {
        if self.untrusted.borrow().contains_key(reference) {
            return Ok(None);
        }
        Ok(self.records.borrow().get(reference).cloned())
    }
}

/// A trust reader whose every check fails with `message`.
pub struct BrokenTrust(pub &'static str);

#[async_trait(?Send)]
impl HookTrustReader for BrokenTrust {
    async fn check(&self, _: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        Err(OrreryError::plain(self.0))
    }
}

/// A trust reader that trusts no hook, for the reason given.
pub struct DistrustAll(pub HookUntrustedReason);

#[async_trait(?Send)]
impl HookTrustReader for DistrustAll {
    async fn check(&self, hook: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        Ok(HookTrustCheck::Untrusted {
            r#ref: hook.r#ref.clone(),
            reason: self.0,
        })
    }
}

/// A trust reader that has a pinned program for every hook, even one that runs none.
pub struct ProgramForAll;

#[async_trait(?Send)]
impl HookTrustReader for ProgramForAll {
    async fn check(&self, hook: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        Ok(HookTrustCheck::Trusted(TrustedHook {
            r#ref: hook.r#ref.clone(),
            trust_hash: sha("t"),
            program: Some("/pinned/program".to_owned()),
            program_digest: Some(sha("p")),
            interpreter: None,
            server_definition: None,
        }))
    }

    fn current_sync(&self, _: &str) -> Result<Option<HookTrustRecord>> {
        Ok(None)
    }
}

type Answer = Rc<dyn Fn(&HookCommandRequest, usize) -> Result<HookCommandResult>>;

/// A runner that answers from a function, or holds each call until released.
#[derive(Clone, Default)]
pub struct Runner {
    pub calls: Rc<RefCell<Vec<HookCommandRequest>>>,
    held: Rc<RefCell<Vec<Option<Resolver<HookCommandResult>>>>>,
}

impl Runner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer each call with `answer(request, n)`, `n` from 1.
    pub fn answering(
        &self,
        answer: impl Fn(&HookCommandRequest, usize) -> HookCommandResult + 'static,
    ) -> HookCommandRunner {
        self.trying(move |request, n| Ok(answer(request, n)))
    }

    /// `answering`, for a runner that may fail.
    pub fn trying(
        &self,
        answer: impl Fn(&HookCommandRequest, usize) -> Result<HookCommandResult> + 'static,
    ) -> HookCommandRunner {
        let (calls, answer): (_, Answer) = (self.calls.clone(), Rc::new(answer));
        Rc::new(move |request, _| {
            let (calls, answer) = (calls.clone(), answer.clone());
            Box::pin(async move {
                calls.borrow_mut().push(request.clone());
                let n = calls.borrow().len();
                answer(&request, n)
            })
        })
    }

    /// Answer each call with an observed end.
    pub fn run(&self) -> HookCommandRunner {
        self.answering(|_, _| observed())
    }

    /// Hold each call until it is released.
    pub fn hold(&self) -> HookCommandRunner {
        let runner = self.clone();
        Rc::new(move |request, _| {
            let runner = runner.clone();
            Box::pin(async move {
                let (result, resolver) = Promise::with_resolver();
                runner.calls.borrow_mut().push(request);
                runner.held.borrow_mut().push(Some(resolver));
                Ok(result.await)
            })
        })
    }

    pub fn held(&self) -> usize {
        self.held.borrow().len()
    }

    pub fn release(&self, call: usize, result: HookCommandResult) {
        let resolver = self.held.borrow_mut()[call].take().unwrap();
        resolver.resolve(result);
    }

    /// Each call's hook, by id.
    pub fn hooks(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|call| call.hook_id.clone()).collect()
    }

    pub fn count(&self) -> usize {
        self.calls.borrow().len()
    }

    /// Each call's event, by name.
    pub fn events(&self) -> Vec<&'static str> {
        self.calls.borrow().iter().map(|call| call.event.as_str()).collect()
    }

    /// The envelope of each call, parsed.
    pub fn envelopes(&self) -> Vec<Json> {
        let calls = self.calls.borrow();
        calls.iter().map(|call| parse_slice(&call.envelope).unwrap()).collect()
    }
}

/// A program that ran and exited 0, its end only observed.
pub fn observed() -> HookCommandResult {
    let mut result = HookCommandResult::new(
        HookCommandOutcome::Ok,
        HookDecisionValue::Continue,
        HookCompletion::Observed,
    );
    result.exit_code = Some(0);
    result.scratch_removed = true;
    result.duration_ms = 5;
    result
}

/// `observed`, in a Windows Job Object that was shown empty.
pub fn in_a_job() -> HookCommandResult {
    HookCommandResult {
        containment: Some(HookContainmentKind::JobObject),
        assurance: Some(HookAssurance::Job),
        ..observed()
    }
}

/// `observed`, its end verified.
pub fn verified() -> HookCommandResult {
    let mut result = observed();
    result.completion = HookCompletion::Verified;
    result
}

/// A verified end with `outcome` and `decision`.
pub fn decided(outcome: HookCommandOutcome, decision: HookDecisionValue) -> HookCommandResult {
    HookCommandResult {
        outcome,
        decision,
        ..verified()
    }
}

/// `decided`, for a run that failed with `failure`.
pub fn failed_with(
    outcome: HookCommandOutcome,
    decision: HookDecisionValue,
    failure: HookCommandFailure,
) -> HookCommandResult {
    HookCommandResult {
        failure: Some(failure),
        ..decided(outcome, decision)
    }
}

/// A program that never started, for `failure`.
pub fn not_started(failure: HookCommandFailure, message: &str) -> HookCommandResult {
    let mut result = HookCommandResult::new(
        HookCommandOutcome::Failed,
        HookDecisionValue::Continue,
        HookCompletion::NotStarted,
    );
    result.scratch_removed = true;
    result.failure = Some(failure);
    result.message = Some(message.to_owned());
    result
}

/// The real runner in this host's own route, and that route; `None` where command hooks are refused.
pub async fn real_runner() -> (HookCommandRunner, Option<Rc<dyn HookContainment>>) {
    let choice = processes::Bench::new().await.choice;
    let route = choice.as_ref().ok().cloned();
    let runner: HookCommandRunner = Rc::new(move |request, options| {
        let options = HookRunnerOptions {
            containment: Some(choice.clone()),
            ..options
        };
        Box::pin(run_hook_command(request, options))
    });
    (runner, route)
}
