//! What the runner's tests share: the fixtures of the TypeScript suite, driven by their literal
//! arguments, the contract's golden envelopes, and this host's two routes.

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

use indexmap::IndexMap;
use orrery_base::Json;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_hooks::hook_runner::{
    HookCommandRequest, HookCommandResult, HookCompletion, HookContainmentChoice, HookContainmentKind,
    HookContainmentProbe, HookContainmentRefusal, HookContainmentRefusalCode, HookProcessSlots, HookRunnerOptions,
    PinnedHookProgram, choose_hook_containment, hook_program_digest, require_verified_completion, run_hook_command,
};
use orrery_model::HookEventName;
use orrery_model::hooks::{hook_failure_decision, serialize_hook_envelope};
use serde::Deserialize;
use tempfile::TempDir;

pub const SIGKILL: i32 = 9;
pub const DELIVERY_ID: &str = "hd_01JF8ZC003D3E4F5G6H7J8K9MN";

pub fn repository(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").join(path)
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: impl AsRef<Path>) -> T {
    let text = fs::read_to_string(path).unwrap();
    orrery_js::json::from_value(orrery_js::json::parse(&text).unwrap()).unwrap()
}

/// A program of the TypeScript suite's fixtures.
pub fn fixture(name: &str) -> String {
    let path = repository("packages/agents/test/fixtures/hook-runner").join(name);
    orrery_testkit::real_path(path).to_str().unwrap().to_owned()
}

/// `process.execPath`: the Node the fixtures run in.
pub fn node() -> &'static str {
    static NODE: OnceLock<String> = OnceLock::new();
    NODE.get_or_init(|| {
        let path = std::env::var_os("PATH").unwrap();
        let node = std::env::split_paths(&path)
            .map(|directory| directory.join("node").with_extension(std::env::consts::EXE_EXTENSION))
            .find(|node| node.is_file())
            .expect("the hook fixtures are programs for Node: put `node` on the PATH");
        orrery_testkit::real_path(node).to_str().unwrap().to_owned()
    })
}

/// The golden envelope for `event` (packages/core/test/fixtures/hooks), as this test's delivery of
/// hook `fixture`, changed by `edit`.
pub fn envelope_for(event: HookEventName, edit: impl FnOnce(&mut Json)) -> Json {
    let golden = repository("packages/core/test/fixtures/hooks").join(format!("{event}.json"));
    let mut envelope: Json = read_json(golden);
    envelope["hookId"] = "fixture".into();
    envelope["deliveryId"] = DELIVERY_ID.into();
    edit(&mut envelope);
    envelope
}

pub fn envelope_bytes(event: HookEventName, edit: impl FnOnce(&mut Json)) -> Vec<u8> {
    serialize_hook_envelope(&envelope_for(event, edit))
}

#[cfg(target_os = "linux")]
pub fn holder() -> orrery_hooks::hook_runner::HookHolder {
    orrery_hooks::hook_runner::HookHolder {
        file: env!("CARGO_BIN_EXE_orrery-hook-holder").to_owned(),
        args: vec![orrery_hooks::hook_runner::HOOK_HOLDER_ARGUMENT.to_owned()],
    }
}

/// Each route's probe on this host.
#[cfg(target_os = "linux")]
pub async fn probe(kind: HookContainmentKind) -> HookContainmentProbe {
    use orrery_guards::codex_exec_isolation::system_bubblewrap;
    use orrery_hooks::hook_runner::{own_hook_cgroup, probe_hook_cgroup, probe_hook_pid_namespace};
    match kind {
        HookContainmentKind::Cgroup => probe_hook_cgroup(own_hook_cgroup(), holder()),
        HookContainmentKind::PidNamespace => probe_hook_pid_namespace(system_bubblewrap(), holder()).await,
    }
}

#[cfg(not(target_os = "linux"))]
pub async fn probe(kind: HookContainmentKind) -> HookContainmentProbe {
    Err(format!("{kind} is a route of Linux"))
}

/// One route as the only one there is, or its refusal.
pub async fn only(kind: HookContainmentKind) -> HookContainmentChoice {
    probe(kind).await.map_err(|unavailable| HookContainmentRefusal {
        code: HookContainmentRefusalCode::Unavailable,
        message: format!("no {kind}: {unavailable}"),
    })
}

/// The completion a clean end in each route amounts to.
pub fn best(kind: HookContainmentKind) -> HookCompletion {
    match kind {
        HookContainmentKind::PidNamespace => HookCompletion::Verified,
        HookContainmentKind::Cgroup => HookCompletion::Observed,
    }
}

/// `{ pid, ns, cgroup }` of a child the fixture started: a pid means a process only in its pid
/// namespace, and the child was born in the fixture's cgroup (which the red-team fixture leaves out).
#[derive(Debug, Deserialize)]
pub struct Where {
    pub pid: i32,
    pub ns: String,
    #[serde(default)]
    pub cgroup: String,
}

fn own_namespace() -> String {
    fs::read_link("/proc/self/ns/pid").unwrap().to_str().unwrap().to_owned()
}

/// Whether `pid` is a live process (a zombie holds nothing and does not count).
fn running(pid: &str) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let state = stat.rsplit_once(") ").and_then(|(_, rest)| rest.chars().next());
    !matches!(state, Some('Z' | 'X'))
}

impl Where {
    pub fn is_outside(&self) -> bool {
        self.ns == own_namespace()
    }

    /// Whether the process the fixture named is still running: by its pid where it is in this
    /// test's own pid namespace, and otherwise by whether any process is left in its namespace at all.
    pub fn still_running(&self) -> bool {
        if self.is_outside() {
            return running(&self.pid.to_string());
        }
        fs::read_dir("/proc").unwrap().any(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            fs::read_link(format!("/proc/{name}/ns/pid")).is_ok_and(|ns| ns.to_str() == Some(&self.ns))
                && name.parse::<u32>().is_ok()
                && running(&name)
        })
    }
}

/// One test's directory, with the `hooks` flag on.
pub struct Bench {
    pub work: TempDir,
    pub choice: HookContainmentChoice,
    _flag: OnlyFeatures,
}

/// A descendant that a failing case left behind is ended here; a passing case leaves none.
pub struct Leftover<'a>(&'a Where);

impl Drop for Leftover<'_> {
    fn drop(&mut self) {
        if self.0.is_outside() && self.0.still_running() {
            let _ = orrery_sys::process::kill(self.0.pid, SIGKILL);
        }
    }
}

impl Bench {
    /// In this host's own route: a pid namespace, else a cgroup leaf.
    pub async fn new() -> Self {
        let order = orrery_hooks::hook_runner::HOOK_CONTAINMENT_ORDER;
        Self::with(choose_hook_containment("linux", &order, probe).await)
    }

    pub fn with(choice: HookContainmentChoice) -> Self {
        Bench {
            work: tempfile::Builder::new().prefix("hook-runner-").tempdir().unwrap(),
            choice,
            _flag: only_features(&["hooks"]),
        }
    }

    /// What every end in this route is known as.
    pub fn ended(&self) -> HookCompletion {
        self.choice
            .as_ref()
            .map_or(HookCompletion::Verified, |route| route.best())
    }

    pub fn root(&self) -> String {
        self.work.path().canonicalize().unwrap().to_str().unwrap().to_owned()
    }

    pub fn file(&self, name: &str) -> String {
        format!("{}/{name}", self.root())
    }

    pub fn read<T: serde::de::DeserializeOwned>(&self, name: &str) -> T {
        read_json(self.file(name))
    }

    pub fn exists(&self, name: &str) -> bool {
        Path::new(&self.file(name)).exists()
    }

    pub fn leftover<'a>(&self, child: &'a Where) -> Leftover<'a> {
        Leftover(child)
    }

    pub fn options(&self) -> HookRunnerOptions {
        HookRunnerOptions {
            scratch_root: Some(self.root()),
            containment: Some(self.choice.clone()),
            ..HookRunnerOptions::new(slots(16))
        }
    }

    fn scratches(&self) -> usize {
        let names = fs::read_dir(self.work.path()).unwrap();
        names
            .filter(|name| {
                name.as_ref()
                    .unwrap()
                    .file_name()
                    .to_str()
                    .unwrap()
                    .starts_with("orrery-hook-")
            })
            .count()
    }

    /// Run `request` with [`Bench::options`]; see [`Bench::run_with`].
    pub async fn run(&self, request: HookCommandRequest) -> Option<HookCommandResult> {
        self.run_with(request, self.options()).await
    }

    /// Run `request`. A result that says the hook's processes ended is `verified` (pid namespace) and
    /// passes `require_verified_completion`; any other completion, `observed` from a cgroup leaf
    /// included, is refused by it. Where command hooks are refused, check that refusal and give
    /// `None`: nothing started, no scratch directory made, the event's failure decision and the
    /// refusal's code.
    pub async fn run_with(&self, request: HookCommandRequest, options: HookRunnerOptions) -> Option<HookCommandResult> {
        let before = self.scratches();
        let failure_decision = hook_failure_decision(request.event, request.on_failure);
        let result = run_hook_command(request, options).await.unwrap();
        assert_eq!(
            require_verified_completion(result.clone()).is_ok(),
            result.completion == HookCompletion::Verified
        );
        let refusal = match &self.choice {
            Ok(route) => {
                if result.completion != HookCompletion::NotStarted {
                    assert_eq!(result.containment, Some(route.kind()));
                }
                return Some(result);
            }
            Err(refusal) => refusal,
        };
        assert_refused(&result, refusal);
        assert_eq!(result.decision, failure_decision);
        assert_eq!(self.scratches(), before);
        None
    }
}

/// The result of a hook that no route could run.
pub fn assert_refused(result: &HookCommandResult, refusal: &HookContainmentRefusal) {
    use orrery_hooks::hook_runner::{HookCommandFailure, HookCommandOutcome};
    assert_eq!(result.outcome, HookCommandOutcome::Failed);
    assert_eq!(result.failure, Some(HookCommandFailure::Refused));
    assert_eq!(result.message.as_ref(), Some(&refusal.message));
    assert_eq!(result.refusal, Some(refusal.code));
    assert_eq!(result.completion, HookCompletion::NotStarted);
    assert_eq!(result.exit_code, None);
    assert_eq!(result.containment, None);
}

pub fn slots(limit: i64) -> HookProcessSlots {
    HookProcessSlots::new(limit).unwrap()
}

pub async fn pinned(path: &str) -> PinnedHookProgram {
    PinnedHookProgram {
        path: path.to_owned(),
        digest: hook_program_digest(path).await.unwrap(),
    }
}

/// A delivery of the node fixture, run by node as its interpreter.
pub async fn node_hook(event: HookEventName, args: &[&str]) -> HookCommandRequest {
    HookCommandRequest {
        hook_id: "fixture".to_owned(),
        event,
        delivery_id: DELIVERY_ID.to_owned(),
        on_failure: None,
        program: pinned(&fixture("hook.mjs")).await,
        interpreter: Some(node().to_owned()),
        shell: None,
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        env: IndexMap::new(),
        envelope: envelope_bytes(event, |_| {}),
        timeout_seconds: 10,
        run: None,
    }
}

/// A fixed answer for whichever route is asked for.
pub fn chosen(route: Rc<dyn orrery_hooks::hook_runner::HookContainment>) -> HookContainmentChoice {
    Ok(route)
}
