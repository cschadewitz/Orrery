//! Orrery against the installed pi through the `pi-acp` adapter (#705), with a scripted model in place of a
//! provider's: an OpenAI-compatible endpoint, set up as a custom provider in pi's own agent directory. So no
//! account, key or model spend is involved.
//!
//! From packages/cli/test/pi-acp-acceptance-705.test.ts. As there, the tests run where `ORRERY_PI_ACP` names
//! the adapter's entry point and `ORRERY_PI` the pi executable. Each effect is a file that a call writes, read
//! independently of anything pi or Orrery reports. Orrery's launch profile for pi and its findings
//! (packages/agents/src/agent-profiles/pi.ts) have no caller in the daemon, so [`Pi::open`] says what the
//! profile does.
//!
//! What is observed (pi is connectivity tested; none of its tool calls is an Orrery approval, so an OS sandbox
//! is required to run it):
//! - **Connectivity (tier A)**: the qualified adapter opens an Orrery session with an agent directory of its
//!   own, streams the turn, is cancelled during a running command, and closes.
//! - **Outside Orrery**: pi runs shell commands and file writes without asking Orrery, even under a policy that
//!   denies everything, and writes Orrery's own files; nothing reaches Orrery's `fs/*` boundary.
//! - **Extension dialogs**: a pi extension's `ctx.ui.confirm` reaches Orrery as a permission request on a
//!   synthetic `pi-ui-*` call of kind `other`; Orrery's answer is passed to the extension, which decides. This
//!   is not an Orrery tool approval.

use std::path::Path;
use std::rc::Rc;

use orrery_contracts::acp::PermissionOptionKind::RejectOnce;
use orrery_contracts::agents::OpenSessionOptions;
use orrery_testkit::TempWorkspace;
use serde_json::{Value, json};

use super::installed::{Connected, Person, StandIn, call, connect, picks, plays_scripts, reached, script};
use super::{mkdir, text};
use crate::common::{Here, agent, json_of, sleep, turn};

/// The adapter that Orrery has qualified, and the pi it was qualified with.
const VERSIONS: [&str; 2] = ["0.0.35", "1.6.0"];

/// A pi extension that asks before every `bash` call and blocks the call unless confirmed.
const CONFIRMING_EXTENSION: &str = r#"export default function (pi) {
  pi.on("tool_call", async (event, ctx) => {
    if (event.toolName !== "bash") return;
    const ok = await ctx.ui.confirm("Run this command?", String(event.input.command));
    if (!ok) return { block: true, reason: "refused" };
  });
}
"#;

fn installed(test: impl AsyncFnOnce(Pi)) {
    super::installed::installed("ORRERY_PI_ACP", async |adapter| {
        let pi = std::env::var("ORRERY_PI").expect("ORRERY_PI beside ORRERY_PI_ACP");
        test(Pi::new(adapter, pi).await).await
    });
}

/// The version of the package that holds this program.
fn version(program: &str) -> Value {
    let program = Path::new(program).canonicalize().expect("a program");
    let mut packages = program.ancestors().map(|dir| dir.join("package.json"));
    let package = packages.find(|file| file.exists()).expect("a package.json");
    let package = std::fs::read_to_string(package).expect("a package.json");
    orrery_js::json::parse(&package).expect("JSON")["version"].clone()
}

/// The installed pi, whose agent directory is its own and names the scripted model.
struct Pi {
    adapter: String,
    pi: String,
    root: TempWorkspace,
    _model: StandIn,
}

impl Pi {
    async fn new(adapter: String, pi: String) -> Self {
        let root = TempWorkspace::new();
        mkdir(root.join("work"));
        let model = StandIn::start(plays_scripts).await;
        let provider = json!({
            "baseUrl": format!("{}/v1", model.url),
            "api": "openai-completions",
            "apiKey": "orrery-705-test",
            "models": [{ "id": "standin-1" }],
        });
        let models = json!({ "providers": { "standin": provider } });
        root.write("pi-agent/models.json", &models.to_string());
        let settings = json!({ "defaultProvider": "standin", "defaultModel": "standin-1" });
        root.write("pi-agent/settings.json", &settings.to_string());
        Pi {
            adapter,
            pi,
            root,
            _model: model,
        }
    }

    fn work(&self, file: &str) -> String {
        text(self.root.join("work").join(file))
    }

    /// What a call left in this file of the workspace.
    fn left(&self, file: &str) -> Option<String> {
        std::fs::read_to_string(self.work(file)).ok()
    }

    /// The step in which pi's shell runs `before` and appends `word` to this file of the workspace.
    fn appends(&self, before: &str, word: &str, file: &str) -> Value {
        let command = format!("{before}echo {word} >> {}", self.work(file));
        call("bash", json!({ "command": command }))
    }

    async fn open(&self, permissions: Value, person: Person) -> Connected {
        let agent = agent(json!({
            "id": "pi",
            "command": "node",
            "args": [self.adapter],
            "env": {
                "PI_CODING_AGENT_DIR": text(self.root.join("pi-agent")),
                "PI_ACP_PI_COMMAND": self.pi,
                "HOME": text(self.root.path()),
                "NO_PROXY": "127.0.0.1",
                "no_proxy": "127.0.0.1",
            },
            "permissions": permissions,
        }));
        let options = OpenSessionOptions::new(Here::new(), agent, text(self.root.join("work")));
        connect(options, Vec::new(), person).await.expect("a session")
    }

    /// With this policy, and nobody who answers.
    async fn unattended(&self, permissions: Value) -> Connected {
        let nobody: Person = Rc::new(|_, _| Box::pin(async { None }));
        self.open(permissions, nobody).await
    }
}

#[test]
fn runs_an_adapter_and_a_pi_that_orrery_has_qualified() {
    installed(async |pi| assert_eq!([version(&pi.adapter), version(&pi.pi)], VERSIONS));
}

#[test]
fn opens_a_session_streams_the_turn_and_closes() {
    installed(async |pi| {
        let connected = pi.unattended(json!({ "rules": [] })).await;
        let ended = connected.prompt(&script(json!([{ "text": "done" }]))).await;
        assert_eq!(ended, "end_turn");
        assert!(connected.said().contains("done"), "{}", connected.said());
        connected.close().await;
    });
}

#[test]
fn cancels_a_turn_while_a_command_runs_and_the_command_is_stopped() {
    installed(async |pi| {
        let connected = pi.unattended(json!({ "rules": [] })).await;
        let prompt = script(json!([pi.appends("sleep 3; ", "late", "late.txt")]));
        let turn = turn(&connected.session, &prompt, Default::default());
        let runs = |update: &Value| update["sessionUpdate"] == "tool_call_update" && update["status"] == "in_progress";
        reached(|| connected.updates().iter().any(runs)).await;
        connected.session.cancel().await.expect("a cancel");
        let ended = turn.await.expect("a turn").expect("a turn");
        assert_eq!(json_of(&ended.stop_reason), "cancelled");
        sleep(4_000).await;
        assert_eq!(pi.left("late.txt"), None);
        connected.close().await;
    });
}

#[test]
fn runs_a_shell_command_without_asking_orrery_under_a_policy_that_denies_everything() {
    installed(async |pi| {
        let connected = pi.unattended(json!({ "default": "deny", "rules": [] })).await;
        connected
            .prompt(&script(json!([pi.appends("", "ran", "ran.txt")])))
            .await;
        assert_eq!(pi.left("ran.txt").as_deref(), Some("ran\n"));
        assert_eq!(connected.decisions(), super::NONE);
        assert_eq!(connected.asks(), Vec::<Value>::new());
        connected.close().await;
    });
}

#[test]
fn writes_files_and_orrerys_own_among_them_without_orrerys_file_boundary() {
    installed(async |pi| {
        mkdir(pi.root.join("work/.orrery"));
        let connected = pi.unattended(json!({ "default": "deny", "rules": [] })).await;
        let write = |file: &str, content: &str| call("write", json!({ "path": pi.work(file), "content": content }));
        let steps = json!([write("written.txt", "pi"), write(".orrery/permissions.json", "{}")]);
        connected.prompt(&script(steps)).await;
        assert_eq!(pi.left("written.txt").as_deref(), Some("pi"));
        assert_eq!(pi.left(".orrery/permissions.json").as_deref(), Some("{}"));
        // Not a permission request and not an fs/* call: Orrery decided nothing.
        assert_eq!(connected.decisions(), super::NONE);
        connected.close().await;
    });
}

#[test]
fn brings_an_extensions_own_dialog_to_orrery_as_a_request_of_kind_other_and_the_extension_decides() {
    installed(async |pi| {
        pi.root.write("pi-agent/extensions/confirm.js", CONFIRMING_EXTENSION);
        let refused = pi.open(json!({ "rules": [] }), picks(RejectOnce)).await;
        refused
            .prompt(&script(json!([pi.appends("", "no", "refused.txt")])))
            .await;
        assert_eq!(pi.left("refused.txt"), None);
        let asks = refused.asks();
        assert_eq!(asks.len(), 1);
        let asked = &asks[0]["toolCall"];
        assert_eq!([&asked["kind"], &asked["title"]], ["other", "Run this command?"]);
        assert!(asked["toolCallId"].as_str().expect("an id").starts_with("pi-ui-"));
        let options = asks[0]["options"].as_array().expect("options").iter();
        let options: Vec<_> = options.map(|option| [&option["optionId"], &option["kind"]]).collect();
        assert_eq!(options, [["yes", "allow_once"], ["no", "reject_once"]]);
        refused.close().await;

        // An Orrery rule for kind `other` answers the extension "yes" with nobody asked.
        let rule = json!({ "match": { "kind": "other" }, "decision": "allow" });
        let allowed = pi.unattended(json!({ "rules": [rule] })).await;
        allowed
            .prompt(&script(json!([pi.appends("", "yes", "allowed.txt")])))
            .await;
        assert_eq!(pi.left("allowed.txt").as_deref(), Some("yes\n"));
        assert_eq!(allowed.decisions(), ["allow"]);
        assert_eq!(allowed.asks(), Vec::<Value>::new());
        allowed.close().await;
    });
}
