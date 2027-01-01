//! The feature flag registry (docs/WORKSTREAMS.md, #1239). Unfinished work with no target release
//! lands on main behind a flag here instead of waiting on a long-lived branch: it ships as dead code
//! in whatever release comes next, and a short promotion pull request turns it on in the release that
//! wants it. One list, so what is dark in a build is answered in one place.
//!
//! Stages:
//! - `incubating`: off by default. Only a developer or a test turns it on, through the
//!   `ORRERY_INCUBATING` environment variable (`all`, or flag names separated by commas). Never
//!   settable from app configuration, so it is off for anyone who does not launch the process with
//!   that override. That is a default, not an authorization boundary: whoever controls the process
//!   environment can reach incubating code.
//! - `experimental`: off unless the owner opts in (the caller passes the opt-in it read, such as a
//!   config switch), or `ORRERY_EXPERIMENTAL` names it. `ORRERY_EXPERIMENTAL` takes names only: `all`
//!   is reserved to the incubating test switch, so no setting opts into experiments added after it was
//!   written.
//! - `stable`: on. Its checks are removed in the next minor. Its entry here stays, so a configuration
//!   that still opts in to it (`experimental:`) keeps loading; an unknown name there is refused.

use std::cell::RefCell;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use indexmap::IndexMap;
use orrery_base::OrreryError;
use orrery_js::string::{locale_compare, trim};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeatureStage {
    Incubating,
    Experimental,
    Stable,
}

impl FeatureStage {
    pub fn as_str(self) -> &'static str {
        match self {
            FeatureStage::Incubating => "incubating",
            FeatureStage::Experimental => "experimental",
            FeatureStage::Stable => "stable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureFlag {
    /// kebab-case, unique.
    pub name: &'static str,
    pub stage: FeatureStage,
    /// The workstream's tracking issue.
    pub issue: u32,
    /// One line: what turning it on does.
    pub summary: &'static str,
    /// Shown to the owner whenever they turn the flag on (the app's review before saving, first run,
    /// the daemon's log), for an `experimental` flag whose risk they must accept knowingly.
    pub warning: Option<&'static str>,
}

/// Every flag, in name order.
pub const FEATURES: &[FeatureFlag] = &[
    FeatureFlag {
        name: "agent-ui",
        stage: FeatureStage::Experimental,
        issue: 1963,
        summary: "Let an agent design a view as a declarative spec over a fixed catalog, which the daemon fills in as the person looking and only that person keeps.",
        warning: Some(
            "Agent-designed views are experimental. An agent holding a credential with ui.propose can save views that you will see. A view shows only what you may read yourself, read by the daemon as you, and nothing in a view can act. Without the coordinator flag on, only outside agents and `orrery ui` can propose views.",
        ),
    },
    FeatureFlag {
        name: "claude-agent-sdk",
        stage: FeatureStage::Experimental,
        issue: 1153,
        summary: "Run Claude through the Claude Agent SDK: agents with driver: claude-agent-sdk open sessions instead of being refused.",
        warning: Some(
            "The Claude Agent SDK integration is not officially approved by Anthropic. Use it at your own risk.",
        ),
    },
    FeatureFlag {
        name: "codex-app-server",
        stage: FeatureStage::Experimental,
        issue: 1189,
        summary: "Run Codex through its app-server: agents with driver: codex-app-server open sessions instead of being refused.",
        warning: None,
    },
    FeatureFlag {
        name: "coordinator",
        stage: FeatureStage::Experimental,
        issue: 1875,
        summary: "A chat coordinator in the daemon that reads runs freely and acts only on a person's approval or a bounded mandate.",
        warning: None,
    },
    FeatureFlag {
        name: "coordinator-remote",
        stage: FeatureStage::Incubating,
        issue: 1902,
        summary: "Let the coordinator reach other daemons: linked daemons enrolled for it, watches on their runs, the coordinator preset and the app relay (only with `coordinator` on).",
        warning: None,
    },
    FeatureFlag {
        name: "daemon-dashboard",
        stage: FeatureStage::Experimental,
        issue: 2002,
        summary: "Let a daemon serve a read-only web dashboard of its work in progress under /dashboard/, never on a public address.",
        warning: Some(
            "The daemon dashboard is experimental. It is a read-only web page of this daemon's work: a signed-in browser reads status and can change nothing. It is served only when you start the daemon with `orrery serve --dashboard`: on loopback by default, and on your local network or tailnet only when you also pass --dashboard-lan or --tailnet-ingress. Every browser must sign in, with a credential or with your approval. The supported listeners do not expose it to the public internet by themselves, and you must not expose it either: no port forward, no tunnel, no Tailscale Funnel. The daemon refuses requests that carry a Funnel or relay header, but it cannot detect a plain TCP forward.",
        ),
    },
    FeatureFlag {
        name: "docker-images",
        stage: FeatureStage::Incubating,
        issue: 1857,
        summary: "Run the daemon in a container: the proxy socket a TLS sidecar fronts, saved HTTPS connections and Add a machine's Docker path in the app, and the agent namespace preflight.",
        warning: None,
    },
    FeatureFlag {
        name: "evals",
        stage: FeatureStage::Incubating,
        issue: 2463,
        summary: "Test a workflow or a prompt template against a suite of cases, in several versions, and compare the results.",
        warning: None,
    },
    FeatureFlag {
        name: "feedback-triggers",
        stage: FeatureStage::Experimental,
        issue: 1852,
        summary: "Address review feedback on enrolled GitHub pull requests unattended: poll, batch per pull request, run address-feedback, and publish the tested commit and one summary comment.",
        warning: Some(
            "Feedback triggers are experimental. Once you enroll a GitHub repository, a review from a reviewer you named starts an agent run with nobody watching, and Orrery can push the result to that pull request's own branch and post one comment, with the tokens you gave it. It never merges and never forces a push. Your verify commands run code the agent just edited. The agent's sandbox and the verify sandbox are not certified guards. It needs a Linux daemon and the experimental codex-app-server flag, and it pushes only with sealed verify set (feedbackTriggers.verifyIsolation).",
        ),
    },
    FeatureFlag {
        name: "hooks",
        stage: FeatureStage::Experimental,
        issue: 1950,
        summary: "Run handlers the owner configures and trusts at Orrery's lifecycle points; at a gate a hook may only make Orrery's decision stricter.",
        warning: Some(
            "Hooks are experimental. A hook you trust runs its program, request or tool call with the daemon's own account and outside any agent sandbox, so it can do anything that account can. At a gate a hook can only make Orrery's decision stricter, never looser. A command hook's answer counts only on Windows or on a Linux host with bubblewrap; on macOS command hooks do not run. On Windows, a hook written to start a process under another program can leave it running without Orrery seeing it, and its answer still counts.",
        ),
    },
    FeatureFlag {
        name: "mobile-companion",
        stage: FeatureStage::Experimental,
        issue: 472,
        summary: "Pair a phone with the daemon so it can read runs and what needs attention, get attention alerts and, only where the owner allows it, cancel runs and answer gates a workflow marks continue-or-stop. Other gates stay on the desktop.",
        warning: Some(
            "The mobile companion is experimental. A phone you pair gets a credential of its own, renewed every thirty days, and reads this daemon's runs and what needs attention within the scope you gave it. Its API does not expose the secret store, prompts or configuration directly. If you grant a phone artifact bodies, it also reads the text of short text artifacts as they were written: that text is not scrubbed and can contain sensitive content. It reaches the daemon over HTTPS through the tailnet ingress, which needs the experimental tailnet-https flag; do not expose that address to the public internet. Once you configure a push provider, attention alerts pass through Apple or Google and hold no run details. A phone starts read-only. Once you allow commands for it, it can cancel runs and answer gates a workflow marks `phone: continue-or-stop` (Continue or Stop the run, in Orrery's own words), and each command needs Face ID or the passcode on the phone. Every other gate is answered on your desktop. Revoke a lost phone with `orrery devices revoke`, which works with the flag off and the daemon stopped.",
        ),
    },
    FeatureFlag {
        name: "one-off-workflows",
        stage: FeatureStage::Incubating,
        issue: 2440,
        summary: concat!(
            "Let the coordinator run a graph it wrote for one task on a single approval, without saving it as a ",
            "workflow (only with `coordinator` on)."
        ),
        warning: None,
    },
    FeatureFlag {
        name: "peer-collaboration",
        stage: FeatureStage::Experimental,
        issue: 1853,
        summary: "Let agent steps in one request find each other and exchange short, durable messages through peer tools and checkpoint delivery, with operator inspection.",
        warning: Some(
            "Peer collaboration is experimental. Agent steps that a workflow puts in the same collaboration group can message each other without a person relaying it. A peer message is another agent's words, framed as data: it reaches the recipient's model, can change what that agent does, and is kept in the run's mailbox. Only groups this configuration names and runs whose owner holds peers.use take part, every message is bounded by the collaboration limits, and an operator can read each one and cancel what is not yet received. It may change before it is stable.",
        ),
    },
    FeatureFlag {
        name: "peer-stdio-shim",
        stage: FeatureStage::Experimental,
        issue: 1855,
        summary: "Give a collaborating ACP agent without MCP over ACP the peer tools through the `orrery mcp --toolset peers` stdio shim (only with `peer-collaboration` on).",
        warning: Some(
            "The peer tools' stdio shim hands each such agent a session token it can read, and so can any other process running as the same OS account, not only the programs the agent runs: any of them can make that one participant's peer tool calls while its session lives. Use it only on a trusted single-user host; an agent with MCP over ACP needs no token.",
        ),
    },
    FeatureFlag {
        name: "planning-trackers",
        stage: FeatureStage::Incubating,
        issue: 348,
        summary: "Read issues from a tracker, GitHub first, as plan items: one identity per issue, people keep every field, and nothing is written back.",
        warning: None,
    },
    FeatureFlag {
        name: "project-memory",
        stage: FeatureStage::Experimental,
        issue: 1387,
        summary: "Remember what was learned across requests and give each agent session a short, scoped brief of it.",
        warning: Some(
            "Project memory is experimental. Orrery keeps notes across requests in its store and puts a short brief of them into each agent step's prompt, so the agent's model provider sees that brief. Private notes stay out of briefs unless memory.privateEntries is on, and a learned note waits for you unless memory.admission is auto. It may change before it is stable.",
        ),
    },
    FeatureFlag {
        name: "remote-files",
        stage: FeatureStage::Incubating,
        issue: 2533,
        summary: "Read the files of a run in pieces (`files.stat`, `files.read`) and show them in the app, wherever the run's host is.",
        warning: None,
    },
    FeatureFlag {
        name: "role-subagents",
        stage: FeatureStage::Incubating,
        issue: 1141,
        summary: "Let an agent step give its Claude Agent SDK agent Orrery roles as subagents, each held to its role's rules (held until verified against the real Claude Code).",
        warning: None,
    },
    FeatureFlag {
        name: "rust-daemon",
        stage: FeatureStage::Incubating,
        issue: 2519,
        summary: "Let `orrery serve` run the Rust daemon: with ORRERY_DAEMON_IMPL=rust it starts the program ORRERY_DAEMON_BIN names.",
        warning: None,
    },
    FeatureFlag {
        name: "session-fork",
        stage: FeatureStage::Incubating,
        issue: 1140,
        summary: "Let an agent step fork an earlier step's Claude Agent SDK session into a worktree of its own (held until a fork is verified against the real Claude Code).",
        warning: None,
    },
    FeatureFlag {
        name: "tailnet-hosts",
        stage: FeatureStage::Experimental,
        issue: 1225,
        summary: "Find, pin and set up remote daemon hosts from the user's own Tailscale tailnet, and group delegation workers in pools.",
        warning: None,
    },
    FeatureFlag {
        name: "tailnet-https",
        stage: FeatureStage::Experimental,
        issue: 1225,
        summary: "Reach a daemon over HTTPS through tailscale serve: the daemon's tailnet ingress, and the app's saved HTTPS connections.",
        warning: None,
    },
    FeatureFlag {
        name: "update-go-back",
        stage: FeatureStage::Incubating,
        issue: 995,
        summary: "On Windows, reinstall the exact previous version by itself when a desktop update cannot start, only when that provably loses nothing.",
        warning: None,
    },
    FeatureFlag {
        name: "usage-ledger",
        stage: FeatureStage::Incubating,
        issue: 345,
        summary: "Keep what each agent turn used in the store, with where each figure came from, and sum it by agent, model, project, step or time.",
        warning: None,
    },
];

/// The owner's opt-ins for `experimental` flags, by name. An explicit `false` is kept.
pub type OptIns = IndexMap<String, bool>;

/// Where a check looks. Anything left out is this process's own.
#[derive(Clone, Copy, Default)]
pub struct FeatureContext<'a> {
    /// Reads one environment variable.
    pub env: Option<&'a dyn Fn(&str) -> Option<String>>,
    pub opt_ins: Option<&'a OptIns>,
}

impl FeatureContext<'_> {
    fn var(&self, name: &str) -> String {
        if let Some(read) = self.env {
            return read(name).unwrap_or_default();
        }
        match SCOPED.with_borrow(Clone::clone) {
            Some(only) if name == "ORRERY_INCUBATING" => only.keys().map(String::as_str).collect::<Vec<_>>().join(","),
            Some(_) => String::new(),
            None => std::env::var_os(name)
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }
}

fn named(value: &str, name: &str, all: bool) -> bool {
    value
        .split(',')
        .map(trim)
        .any(|part| part == name || (all && part == "all"))
}

/// `/^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/`
fn kebab_case(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

/// A registry over a list of flags: [`FEATURES`] for the product, a fixture list in tests.
#[derive(Debug)]
pub struct FeatureRegistry {
    pub flags: Vec<FeatureFlag>,
}

impl FeatureRegistry {
    pub fn new(flags: &[FeatureFlag]) -> Result<Self, OrreryError> {
        for (index, flag) in flags.iter().enumerate() {
            let name = flag.name;
            if !kebab_case(name) {
                return Err(OrreryError::plain(format!("feature flag \"{name}\" is not kebab-case")));
            }
            if flags[..index].iter().any(|earlier| earlier.name == name) {
                return Err(OrreryError::plain(format!("feature flag \"{name}\" is listed twice")));
            }
            if flag.issue == 0 {
                return Err(OrreryError::plain(format!(
                    "feature flag \"{name}\" names no tracking issue"
                )));
            }
        }
        Ok(FeatureRegistry { flags: flags.to_vec() })
    }

    pub fn get(&self, name: &str) -> Result<&FeatureFlag, OrreryError> {
        self.flags.iter().find(|flag| flag.name == name).ok_or_else(|| {
            OrreryError::plain(format!(
                "unknown feature flag \"{name}\"; add it to FEATURES (packages/core/src/features.ts)"
            ))
        })
    }

    /// Whether `name` is on here. An unknown name is an error, so a typo fails loudly.
    pub fn enabled(&self, name: &str, context: &FeatureContext<'_>) -> Result<bool, OrreryError> {
        Ok(match self.get(name)?.stage {
            FeatureStage::Stable => true,
            FeatureStage::Experimental => {
                context.opt_ins.is_some_and(|opt_ins| opt_ins.get(name) == Some(&true))
                    || named(&context.var("ORRERY_EXPERIMENTAL"), name, false)
            }
            FeatureStage::Incubating => named(&context.var("ORRERY_INCUBATING"), name, true),
        })
    }

    /// The flags at a stage, in name order.
    pub fn at_stage(&self, stage: FeatureStage) -> Vec<&FeatureFlag> {
        let mut flags: Vec<&FeatureFlag> = self.flags.iter().filter(|flag| flag.stage == stage).collect();
        flags.sort_by(|a, b| locale_compare(a.name, b.name));
        flags
    }
}

/// The owner's opt-ins in a configuration (`experimental:` in `orrery.config.yaml`), by flag name, as
/// [`FeatureContext::opt_ins`] takes them. An explicit `false` is kept, so a flag that inherits from
/// another (`tailnet-https`) can be turned off; anything that is not a boolean is left out.
pub fn experimental_opt_ins(config: &Value) -> OptIns {
    let section = config.get("experimental").and_then(Value::as_object);
    section
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.clone(), value.as_bool()?)))
        .collect()
}

/// The flags with a `warning` that `after` turns on and `before` did not (both parsed configurations,
/// either possibly absent or malformed), in name order: what a person must be shown before a change
/// that flips one on is saved.
pub fn experimental_warnings_turned_on(before: &Value, after: &Value) -> Vec<&'static FeatureFlag> {
    let was = experimental_opt_ins(before);
    let now = experimental_opt_ins(after);
    let on = |opt_ins: &OptIns, name: &str| opt_ins.get(name) == Some(&true);
    let mut flags: Vec<&FeatureFlag> = FEATURES
        .iter()
        .filter(|flag| flag.stage == FeatureStage::Experimental && flag.warning.is_some())
        .filter(|flag| on(&now, flag.name) && !on(&was, flag.name))
        .collect();
    flags.sort_by(|a, b| locale_compare(a.name, b.name));
    flags
}

static REGISTRY: LazyLock<FeatureRegistry> = LazyLock::new(|| must(FeatureRegistry::new(FEATURES)));

/// The product's own flag names are written in the code, so an unknown one is a mistake there.
fn must<T>(found: Result<T, OrreryError>) -> T {
    match found {
        Ok(value) => value,
        Err(error) => panic!("{error}"),
    }
}

/// How to turn the product flag `name` on, as a refusal names it: "the experimental 'x' flag: set
/// experimental: { x: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=x", or "the incubating 'x'
/// flag: set ORRERY_INCUBATING=x".
///
/// # Panics
/// On a name that is not in [`FEATURES`], as every function below does.
pub fn feature_turn_on(name: &str) -> String {
    match must(REGISTRY.get(name)).stage {
        FeatureStage::Experimental => format!(
            "the experimental '{name}' flag: set experimental: {{ {name}: true }} in orrery.config.yaml, or ORRERY_EXPERIMENTAL={name}"
        ),
        FeatureStage::Incubating => format!("the incubating '{name}' flag: set ORRERY_INCUBATING={name}"),
        FeatureStage::Stable => format!("the '{name}' feature, which is on"),
    }
}

/// A product flag's `warning`, or an empty string when it has none.
pub fn feature_warning(name: &str) -> &'static str {
    must(REGISTRY.get(name)).warning.unwrap_or("")
}

/// The opt-ins this process was started with: the `experimental:` section of the configuration the
/// daemon loaded. Set once at start, because `experimental:` is not reloadable (a change to it waits
/// for a restart), so a check anywhere in the process reads the same answer the process started with.
/// A caller that passes its own `opt_ins` is not affected.
static PROCESS_OPT_INS: LazyLock<RwLock<Arc<OptIns>>> = LazyLock::new(RwLock::default);

thread_local! {
    /// The opt-ins [`with_process_opt_ins`] answers with meanwhile.
    static CANDIDATE: RefCell<Option<Arc<OptIns>>> = const { RefCell::new(None) };
    /// The flags [`only_features`] turned on for this thread.
    static SCOPED: RefCell<Option<Arc<OptIns>>> = const { RefCell::new(None) };
}

/// Record the opt-ins this process runs with (see [`PROCESS_OPT_INS`]).
pub fn set_process_opt_ins(opt_ins: OptIns) {
    *PROCESS_OPT_INS.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(opt_ins);
}

/// Run `check` as in a process started with `opt_ins`, to say what a start with another configuration
/// would (#2603). `check` is synchronous: nothing else can then see these opt-ins.
pub fn with_process_opt_ins<T>(opt_ins: &OptIns, check: impl FnOnce() -> T) -> T {
    struct Running(Option<Arc<OptIns>>);
    impl Drop for Running {
        fn drop(&mut self) {
            CANDIDATE.set(self.0.take());
        }
    }
    let _running = Running(CANDIDATE.replace(Some(Arc::new(opt_ins.clone()))));
    check()
}

fn process_opt_ins() -> Arc<OptIns> {
    if let Some(candidate) = CANDIDATE.with_borrow(Clone::clone) {
        return candidate;
    }
    SCOPED
        .with_borrow(Clone::clone)
        .unwrap_or_else(|| PROCESS_OPT_INS.read().unwrap_or_else(PoisonError::into_inner).clone())
}

/// Until the guard is dropped, exactly these flags (and the stable ones) are on for this thread,
/// whatever their stage, the environment and the process's opt-ins. For tests: they run side by side
/// in one process, where each TypeScript test file had a process, and an environment, to itself.
pub fn only_features(names: &[&str]) -> OnlyFeatures {
    let opt_ins: OptIns = names
        .iter()
        .map(|name| {
            must(REGISTRY.get(name));
            ((*name).to_owned(), true)
        })
        .collect();
    OnlyFeatures {
        before: SCOPED.replace(Some(Arc::new(opt_ins))),
        _thread: std::marker::PhantomData,
    }
}

#[must_use = "the flags go back when this is dropped"]
pub struct OnlyFeatures {
    before: Option<Arc<OptIns>>,
    /// Not `Send`: it restores the thread it was made on.
    _thread: std::marker::PhantomData<*const ()>,
}

impl Drop for OnlyFeatures {
    fn drop(&mut self) {
        SCOPED.set(self.before.take());
    }
}

/// Whether the product feature `name` is on in this process (see the stages above).
pub fn feature_enabled(name: &str) -> bool {
    feature_enabled_in(name, &FeatureContext::default())
}

/// [`feature_enabled`] by the environment alone: what the process answers before it has read a
/// configuration.
pub fn feature_enabled_by_env(name: &str) -> bool {
    let context = FeatureContext {
        opt_ins: Some(&OptIns::new()),
        ..Default::default()
    };
    feature_enabled_in(name, &context)
}

/// [`feature_enabled`] in `context`. Without `opt_ins` there, an experimental flag reads the opt-ins
/// this process started with.
pub fn feature_enabled_in(name: &str, context: &FeatureContext<'_>) -> bool {
    let process;
    let mut context = *context;
    if context.opt_ins.is_none() {
        process = process_opt_ins();
        context.opt_ins = Some(&process);
    }
    must(REGISTRY.enabled(name, &context))
}

/// What the owner said about `name` themselves, whatever its stage: `true` when they opted in or
/// `ORRERY_EXPERIMENTAL` names it, `false` when their settings turn it off, `None` when they said
/// nothing. Unlike [`feature_enabled`], a flag that is on because it became stable is not an answer
/// here.
pub fn feature_choice(name: &str, context: &FeatureContext<'_>) -> Option<bool> {
    must(REGISTRY.get(name));
    if named(&context.var("ORRERY_EXPERIMENTAL"), name, false) {
        return Some(true);
    }
    match context.opt_ins {
        Some(opt_ins) => opt_ins.get(name).copied(),
        None => process_opt_ins().get(name).copied(),
    }
}

/// The product's flags at a stage.
pub fn features_at(stage: FeatureStage) -> Vec<&'static FeatureFlag> {
    REGISTRY.at_stage(stage)
}
