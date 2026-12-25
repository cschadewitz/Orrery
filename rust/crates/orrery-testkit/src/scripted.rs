use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use orrery_base::Json;
use orrery_model::{AgentSpec, AgentSpecSessionMode, EnvValue, PermissionPolicy};

/// The repository's checkout.
pub fn repository() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(3).expect("the repository").to_owned()
}

/// The scripted agent's program: one file, built from its sources once by each process that needs it,
/// because starting it from them takes over a second.
static PROGRAM: LazyLock<PathBuf> = LazyLock::new(|| {
    let root = repository();
    let built = root.join("rust/target/scripted-agent");
    let staging = built.join(std::process::id().to_string());
    fs::create_dir_all(&staging).expect("a directory");
    let status = Command::new("node")
        .arg(root.join("node_modules/tsx/dist/cli.mjs"))
        .arg("--tsconfig")
        .arg(root.join("tsconfig.json"))
        .arg(root.join("rust/crates/orrery-testkit/scripted-agent.mjs"))
        .arg(&staging)
        .status();
    assert!(status.expect("Node").success(), "the scripted agent was not built");
    let program = built.join("main.mjs");
    let moved = fs::rename(staging.join("scripted-agent/main.mjs"), &program);
    // Another process may have it open, which Windows does not let be replaced.
    assert!(moved.is_ok() || program.exists(), "{moved:?}");
    fs::remove_dir_all(&staging).expect("the directory it was built in");
    program
});

/// `scriptedAgentSpec`: the repository's scripted agent, a real process that speaks ACP and writes the
/// deliverables its playbook says.
#[derive(Default)]
pub struct ScriptedAgent {
    /// `scripted` when empty.
    pub id: String,
    pub playbook: Json,
    pub state_file: Option<PathBuf>,
    /// Where it appends each prompt it gets.
    pub prompt_log: Option<PathBuf>,
    /// Where it appends each `session/new` it gets.
    pub session_log: Option<PathBuf>,
    /// It takes embedded context, so skills can be delivered.
    pub embedded_context: bool,
    pub mcp_over_acp: bool,
    /// The session configuration options it offers, in place of the playbook's.
    pub config_options: Option<Json>,
    pub session_mode: Option<AgentSpecSessionMode>,
    pub permissions: Option<PermissionPolicy>,
    pub turn_timeout_ms: Option<i64>,
    pub cancel_grace_ms: Option<i64>,
}

impl ScriptedAgent {
    /// `playbook`: packages/testing/src/scripted-agent/playbook.ts.
    pub fn new(playbook: Json) -> Self {
        ScriptedAgent {
            playbook,
            ..ScriptedAgent::default()
        }
    }

    pub fn spec(self) -> AgentSpec {
        let text = |path: &Path| path.to_str().expect("a path in UTF-8").to_owned();
        let id = if self.id.is_empty() { "scripted" } else { &self.id };
        let mut spec = AgentSpec::new(id.to_owned(), self.permissions.unwrap_or_default());
        spec.name = Some("Scripted test agent".to_owned());
        spec.command = "node".to_owned();
        spec.args = vec![text(&PROGRAM)];
        for (option, file) in [("--state", &self.state_file), ("--log", &self.prompt_log)] {
            if let Some(file) = file {
                spec.args.extend([option.to_owned(), text(file)]);
            }
        }
        let mut set = |name: &str, value: String| spec.env.insert(name.to_owned(), EnvValue::String(value));
        if !self.playbook.is_null() {
            set("ORRERY_PLAYBOOK_JSON", self.playbook.to_string());
        }
        if let Some(options) = &self.config_options {
            set("ORRERY_CONFIG_OPTIONS_JSON", options.to_string());
        }
        if let Some(file) = &self.session_log {
            set("ORRERY_SESSION_LOG", text(file));
        }
        for (name, on) in [
            ("ORRERY_EMBEDDED_CONTEXT", self.embedded_context),
            ("ORRERY_MCP_OVER_ACP", self.mcp_over_acp),
        ] {
            if on {
                set(name, "1".to_owned());
            }
        }
        spec.roles = [
            "planner",
            "designer",
            "builder",
            "tester",
            "reviewer",
            "deployer",
            "decomposer",
        ]
        .map(str::to_owned)
        .to_vec();
        spec.session_mode = self.session_mode.unwrap_or(spec.session_mode);
        spec.turn_timeout_ms = self.turn_timeout_ms.unwrap_or(spec.turn_timeout_ms);
        spec.cancel_grace_ms = self.cancel_grace_ms.unwrap_or(spec.cancel_grace_ms);
        spec
    }
}
