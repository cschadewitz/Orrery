//! Asking an agent one question on its own sign-in (`orrery_acp::ask_agent`), each route against a stand-in
//! for its agent: no account, no model and no network.
//!
//! From packages/agents/test/ask-agent.test.ts.

#[cfg(unix)]
mod acceptance;
mod acp;
#[cfg(unix)]
mod claude;
mod codex;
mod eval_judge;
mod evidence;

use std::cell::RefCell;
use std::ffi::OsStr;
use std::process::Command;
use std::time::Duration;

use orrery_acp::ask_agent::{
    AgentAnswer, AgentAskFailed, AgentAskFailure, AgentAsker, AgentAskerOptions, AskOptions, AskRouteSeams,
    open_agent_asker, open_agent_asker_with,
};
use orrery_base::JsonObject;
use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_contracts::agents::model::AgentSpec;
use orrery_js::json::{parse, stringify};
use orrery_testkit::{TempWorkspace, local};
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::common::{repository, typed};

const SYSTEM: &str = "You judge one thing.";
/// What the stand-ins answer a question they have no script for.
const YES: &str = r#"{"ok":true}"#;

fn schema() -> JsonObject {
    typed(json!({ "type": "object", "properties": { "ok": { "type": "boolean" } }, "required": ["ok"] }))
}

fn schema_text() -> String {
    stringify(&schema())
}

fn fixture(name: &str) -> String {
    let path = repository().join("packages/agents/test/fixtures").join(name);
    path.to_str().expect("a path in UTF-8").to_owned()
}

/// The process that holds the Claude Agent SDK, from its TypeScript source, which Node strips the types of.
fn claude_adapter() -> ClaudeAdapterProgram {
    let source = repository().join("packages/agents/src/claude-sdk-adapter.ts");
    ClaudeAdapterProgram {
        program: "node".to_owned(),
        args: vec!["--no-warnings".to_owned(), source.display().to_string()],
        env: Vec::new(),
    }
}

/// A directory with the log the agents write, and the askers a test opened.
struct Bench {
    dir: TempWorkspace,
    askers: RefCell<Vec<AgentAsker>>,
}

/// Runs one test over a new [`Bench`], and closes its askers.
fn bench(test: impl AsyncFnOnce(&Bench)) {
    bench_in(TempWorkspace::new(), Duration::from_secs(30), test);
}

fn bench_in(dir: TempWorkspace, limit: Duration, test: impl AsyncFnOnce(&Bench)) {
    let bench = Bench {
        dir,
        askers: RefCell::default(),
    };
    local(async {
        let whole = async {
            test(&bench).await;
            for asker in bench.askers.take() {
                asker.close().await;
            }
        };
        timeout(limit, whole).await.expect("the test hangs");
    });
}

impl Bench {
    /// Where an agent writes what it was started with and sent.
    fn log(&self) -> String {
        self.dir.join("log.jsonl").to_str().expect("a path in UTF-8").to_owned()
    }

    /// The lines of the log; none before an agent wrote one.
    fn lines(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.log()).unwrap_or_default();
        let written = text.lines().filter(|line| !line.is_empty());
        written.map(|line| parse(line).expect("a line of JSON")).collect()
    }

    /// The params of each request with this method.
    fn sent(&self, method: &str) -> Vec<Value> {
        let mut lines = self.lines();
        lines.retain(|line| line["method"] == method);
        lines.into_iter().map(|line| line["params"].clone()).collect()
    }

    async fn open(&self, agent: AgentSpec) -> AgentAsker {
        self.open_with(agent, |_| {}).await
    }

    async fn open_with(&self, agent: AgentSpec, change: impl FnOnce(&mut AgentAskerOptions)) -> AgentAsker {
        let opened = self.try_open(agent, change).await;
        opened.expect("an asker")
    }

    async fn try_open(
        &self,
        agent: AgentSpec,
        change: impl FnOnce(&mut AgentAskerOptions),
    ) -> Result<AgentAsker, AgentAskFailed> {
        let opened = open_agent_asker(options(agent, change)).await;
        self.keep(opened)
    }

    async fn try_open_on(
        &self,
        seams: AskRouteSeams,
        agent: AgentSpec,
        change: impl FnOnce(&mut AgentAskerOptions),
    ) -> Result<AgentAsker, AgentAskFailed> {
        let opened = open_agent_asker_with(options(agent, change), seams).await;
        self.keep(opened)
    }

    fn keep(&self, opened: Result<AgentAsker, AgentAskFailed>) -> Result<AgentAsker, AgentAskFailed> {
        self.askers.borrow_mut().extend(opened.iter().cloned());
        opened
    }

    /// Why an agent cannot be opened.
    async fn refused(&self, agent: AgentSpec, change: impl FnOnce(&mut AgentAskerOptions)) -> AgentAskFailure {
        code(self.try_open(agent, change).await)
    }
}

fn options(agent: AgentSpec, change: impl FnOnce(&mut AgentAskerOptions)) -> AgentAskerOptions {
    let mut options = AgentAskerOptions::new(agent, SYSTEM, schema());
    options.claude_adapter = Some(claude_adapter());
    change(&mut options);
    options
}

async fn ask(asker: &AgentAsker, text: &str) -> Result<AgentAnswer, AgentAskFailed> {
    asker.ask(text, AskOptions::default()).await
}

#[track_caller]
fn failure<T>(result: Result<T, AgentAskFailed>) -> AgentAskFailed {
    result.err().expect("a failure")
}

/// The code a call failed with.
#[track_caller]
fn code<T>(result: Result<T, AgentAskFailed>) -> AgentAskFailure {
    failure(result).code
}

/// Runs the test `name` again in a process that has `env`, as an environment is its whole process's.
fn run_again_with<'a>(name: &str, env: impl IntoIterator<Item = (&'a str, &'a OsStr)>) {
    let again = Command::new(std::env::current_exe().expect("this program"))
        .args(["--exact", name])
        .envs(env)
        .output()
        .expect("its output");
    let said = String::from_utf8_lossy(&again.stdout);
    assert!(again.status.success() && said.contains("1 passed"), "{said}");
}
