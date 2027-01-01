//! Asking through Codex's app-server, scripted in this process: it answers as a stock Codex 0.180.0 does, and
//! plays each turn as the test says.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_acp::ask_agent::{
    AgentAnswer, AgentAskAccount, AgentAskFailure, AgentAskRoute, AgentAskUsage, AgentAsker, AgentAskerIdentity,
    AskRouteSeams,
};
use orrery_base::{LogLevel, OrreryError, ProcessExit, Promise, Resolver, Result, Signal};
use orrery_codex::codex_app_server_session::options::CodexSessionOverrides;
use orrery_codex::codex_image::{CODEX_VERIFIED_IMAGES, ImageIdentity, SealedInstall, pin};
use orrery_contracts::acp::MessageStream;
use orrery_contracts::agents::model::{AgentSpec, LocalHost as LocalSpec};
use orrery_contracts::agents::{AgentHost, AgentProcessHandle, AgentStdio, HostLayer, SpawnAgentOptions};
use orrery_hosts::LocalHost;
use orrery_js::json::{parse, stringify};
use orrery_testkit::{Lines, assert_includes, until};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::{SYSTEM, YES, ask, bench, code, schema};
use crate::common::{agent, sleep};

/// Codex app-servers, one for each session.
struct Codex {
    /// What a turn does before and as it ends.
    turn: Box<dyn Fn(&Server)>,
    /// Answers in place of the stock ones, by method: a result, or the code of an error.
    answers: RefCell<HashMap<&'static str, Result<Value, i64>>>,
    /// Every message, of all the servers.
    received: RefCell<Vec<Value>>,
    servers: RefCell<Vec<Rc<Server>>>,
}

impl Codex {
    fn new(turn: impl Fn(&Server) + 'static) -> Rc<Self> {
        Rc::new(Codex {
            turn: Box::new(turn),
            answers: RefCell::default(),
            received: RefCell::default(),
            servers: RefCell::default(),
        })
    }

    fn answers(&self, method: &'static str, result: Value) {
        self.answers.borrow_mut().insert(method, Ok(result));
    }

    fn refuses(&self, method: &'static str, code: i64) {
        self.answers.borrow_mut().insert(method, Err(code));
    }

    /// The params of each request with this method.
    fn sent(&self, method: &str) -> Vec<Value> {
        let received = self.received.borrow();
        let sent = received.iter().filter(|message| message["method"] == method);
        sent.map(|message| message["params"].clone()).collect()
    }

    /// How many of its servers were started.
    fn started(&self) -> usize {
        self.servers.borrow().len()
    }

    fn seams(self: &Rc<Self>) -> AskRouteSeams {
        let codex = self.clone();
        AskRouteSeams {
            host: Some(Rc::new(move || {
                Rc::new(ScriptedHost {
                    local: Rc::new(LocalHost::new(LocalSpec::new("local".to_owned()))),
                    codex: codex.clone(),
                })
            })),
            codex: verified_image(),
            open: None,
        }
    }

    fn start(self: &Rc<Self>, cwd: String) -> Rc<Server> {
        let (stdin, input) = duplex(1 << 20);
        let (output, stdout) = duplex(1 << 20);
        let (exited, exit) = Promise::with_resolver();
        let server = Rc::new(Server {
            stdio: RefCell::new(Some((stdin, stdout))),
            says: RefCell::new(Some(written_to(output))),
            exited,
            exit,
        });
        self.servers.borrow_mut().push(server.clone());
        orrery_base::spawn(self.clone().serve(server.clone(), input, cwd));
        server
    }

    async fn serve(self: Rc<Self>, server: Rc<Server>, input: DuplexStream, cwd: String) {
        let mut lines = BufReader::new(input).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let message = parse(&line).expect("a line of JSON");
            self.received.borrow_mut().push(message.clone());
            let (Some(method), Some(id)) = (message["method"].as_str(), message.get("id")) else {
                continue;
            };
            let own = self.answers.borrow().get(method).cloned();
            server.say(match own.unwrap_or_else(|| stock_answer(method, &cwd)) {
                Ok(result) => json!({ "id": id, "result": result }),
                Err(code) => json!({ "id": id, "error": { "code": code, "message": "refused" } }),
            });
            if method == "turn/start" {
                let (codex, server) = (self.clone(), server.clone());
                orrery_base::spawn(async move {
                    sleep(5).await;
                    (codex.turn)(&server);
                });
            }
        }
    }
}

/// Lines that are written one after the other, until every sender is gone.
fn written_to(mut output: DuplexStream) -> mpsc::UnboundedSender<String> {
    let (says, mut lines) = mpsc::unbounded_channel::<String>();
    orrery_base::spawn(async move {
        while let Some(line) = lines.recv().await {
            // Nobody may be reading any more.
            let _ = output.write_all(line.as_bytes()).await;
        }
    });
    says
}

/// One running app-server.
struct Server {
    stdio: RefCell<Option<(DuplexStream, DuplexStream)>>,
    says: RefCell<Option<mpsc::UnboundedSender<String>>>,
    exited: Promise<Result<ProcessExit>>,
    exit: Resolver<Result<ProcessExit>>,
}

impl Server {
    fn say(&self, message: Value) {
        if let Some(says) = &*self.says.borrow() {
            let _ = says.send(format!("{}\n", stringify(&message)));
        }
    }

    fn notify(&self, method: &str, mut params: Value) {
        params["threadId"] = "thr_1".into();
        self.say(json!({ "method": method, "params": params }));
    }

    /// A message of the model's.
    fn completes(&self, id: &str, phase: &str, text: &str) {
        let item = json!({ "type": "agentMessage", "id": id, "text": text, "phase": phase });
        self.notify("item/completed", json!({ "turnId": "turn_1", "item": item }));
    }

    fn answers_yes(&self) {
        self.completes("m1", "final_answer", YES);
        self.ends(json!({ "status": "completed", "error": null }));
    }

    fn ends(&self, mut how: Value) {
        how["id"] = "turn_1".into();
        self.notify("turn/completed", json!({ "turn": how }));
    }

    /// Its stdout ends and the process is gone.
    fn crash(&self) {
        self.says.take();
        self.exit.resolve(Ok(ProcessExit::code(1)));
    }
}

struct Handle(Rc<Server>);

impl AgentProcessHandle for Handle {
    fn stream(&self) -> Result<MessageStream> {
        Err(OrreryError::plain("no ACP stream"))
    }

    fn stdio(&self) -> Option<Result<AgentStdio>> {
        let (stdin, stdout) = self.0.stdio.take()?;
        Some(Ok(AgentStdio {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
        }))
    }

    fn pid(&self) -> Option<u32> {
        Some(4242)
    }

    fn exited(&self) -> Promise<Result<ProcessExit>> {
        self.0.exited.clone()
    }

    fn stderr_tail(&self) -> String {
        String::new()
    }

    fn kill(&self, _: Signal) -> Result<()> {
        self.0.exit.resolve(Ok(ProcessExit::signal(Signal::TERM)));
        Ok(())
    }
}

struct ScriptedHost {
    local: Rc<dyn AgentHost>,
    codex: Rc<Codex>,
}

#[async_trait(?Send)]
impl HostLayer for ScriptedHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.local
    }

    async fn spawn_agent(&self, _: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        Ok(Rc::new(Handle(self.codex.start(options.cwd))))
    }
}

/// What a stock Codex, signed in with a ChatGPT plan, answers. It refuses a method it does not know.
fn stock_answer(method: &str, cwd: &str) -> Result<Value, i64> {
    Ok(match method {
        "initialize" => json!({
            "userAgent": "orrery/0.180.0 (test)",
            "codexHome": "/h/.codex",
            "platformFamily": "unix",
            "platformOs": "linux",
        }),
        "account/read" => json!({
            "account": { "type": "chatgpt", "planType": "plus" },
            "requiresOpenaiAuth": true,
            "userId": "u",
        }),
        "config/read" => config_read(),
        "configRequirements/read" => json!({ "supportsIndependentSpeedModes": true, "requirements": null }),
        "hooks/list" => json!({ "data": [{ "cwd": "/", "hooks": [], "warnings": [], "errors": [] }] }),
        "mcpServerStatus/list" => json!({ "data": [], "nextCursor": null }),
        "model/list" => json!({
            "data": [{
                "model": "gpt-5.5",
                "displayName": "GPT-5.5",
                "description": "",
                "hidden": false,
                "supportedReasoningEfforts": [
                    { "reasoningEffort": "low", "description": "" },
                    { "reasoningEffort": "high", "description": "" },
                ],
            }],
            "nextCursor": null,
        }),
        "thread/start" => json!({
            "thread": { "id": "thr_1" },
            "model": "gpt-5.5",
            "modelProvider": "openai",
            "reasoningEffort": "high",
            "approvalPolicy": "on-request",
            "approvalsReviewer": "user",
            "sandbox": { "type": "readOnly", "networkAccess": false },
            "cwd": cwd,
        }),
        "turn/start" => json!({ "turn": { "id": "turn_1", "status": "inProgress" } }),
        "turn/interrupt" | "thread/unsubscribe" => json!({}),
        _ => return Err(-32600),
    })
}

/// `config/read` with Orrery's session flags in force and nothing else set (#1160).
fn config_read() -> Value {
    let flags = json!({
        "approval_policy": "on-request",
        "approvals_reviewer": "user",
        "sandbox_mode": "read-only",
    });
    let origin = json!({ "name": { "type": "sessionFlags" }, "version": "sha256:flags" });
    let mut config = flags.clone();
    config["mcp_servers"] = json!({});
    json!({
        "config": config,
        "origins": { "approval_policy": origin, "approvals_reviewer": origin, "sandbox_mode": origin },
        "layers": [
            { "name": { "type": "sessionFlags" }, "version": "sha256:flags", "config": flags },
            {
                "name": { "type": "user", "file": "/home/u/.codex/config.toml", "profile": null },
                "version": "v",
                "config": {},
                "disabledReason": null,
            },
            {
                "name": { "type": "system", "file": "/etc/codex/config.toml" },
                "version": "v",
                "config": {},
                "disabledReason": null,
            },
        ],
    })
}

/// The verified Codex 0.180.0 build for linux-x64 (#1162).
fn pinned_image() -> ImageIdentity {
    let sha256 = pin(CODEX_VERIFIED_IMAGES, "0.180.0").and_then(|targets| pin(targets, "linux-x64"));
    ImageIdentity {
        sha256: sha256.expect("a pinned build").to_owned(),
        dev: 64769,
        ino: 1162,
    }
}

/// The image checks a scripted app-server passes (#1162): this "machine" is linux-x64, and the file Orrery
/// starts, and the process it then runs, are the pinned build.
fn verified_image() -> CodexSessionOverrides {
    CodexSessionOverrides {
        image_target: Some("linux-x64".to_owned()),
        image_file: Some(Rc::new(|_| Box::pin(async { Ok(pinned_image()) }))),
        image_digest: Some(Rc::new(|_| Box::pin(async { Ok(pinned_image()) }))),
        package_check: Some(Rc::new(|_| Box::pin(async { Ok(None) }))),
        install_seal_check: Some(Rc::new(|command, _| {
            Box::pin(async move {
                let image = pinned_image();
                let files = [(command, format!("{}:{}", image.dev, image.ino))].into();
                Ok(Ok(SealedInstall { files }))
            })
        })),
        ..CodexSessionOverrides::default()
    }
}

fn codex_agent() -> AgentSpec {
    let program = std::env::current_exe().expect("this program");
    agent(json!({ "id": "codex", "driver": "codex-app-server", "command": program }))
}

#[test]
fn asks_on_a_throwaway_read_only_thread_and_takes_only_the_final_answer() {
    bench(async |b| {
        let codex = Codex::new(|server| {
            server.completes("m0", "commentary", "Let me think.");
            let tokens = json!({
                "totalTokens": 40,
                "inputTokens": 40,
                "cachedInputTokens": 0,
                "cacheWriteInputTokens": 0,
                "outputTokens": 7,
                "reasoningOutputTokens": 0,
            });
            let usage = json!({ "total": tokens, "last": tokens, "modelContextWindow": null });
            server.notify(
                "thread/tokenUsage/updated",
                json!({ "turnId": "turn_1", "tokenUsage": usage }),
            );
            server.answers_yes();
        });
        let low = |o: &mut orrery_acp::ask_agent::AgentAskerOptions| o.effort = Some("low".to_owned());
        let asker = b.try_open_on(codex.seams(), codex_agent(), low).await.unwrap();
        assert_eq!(asker.route(), AgentAskRoute::CodexAppServer);
        assert!(!asker.own_tools_none());
        let identity = AgentAskerIdentity {
            version: Some("0.180.0".to_owned()),
            model: Some("gpt-5.5".to_owned()),
            effort: Some("low".to_owned()),
            account: AgentAskAccount::Plan,
        };
        assert_eq!(asker.identity(), identity);
        let answer = AgentAnswer {
            text: YES.to_owned(),
            own_tools_none: false,
            warm: true,
            model: Some("gpt-5.5".to_owned()),
            usage: Some(AgentAskUsage {
                input_tokens: 40,
                output_tokens: 7,
            }),
            cost: None,
        };
        assert_eq!(ask(&asker, "is it?").await.unwrap(), answer);
        assert_includes(
            &codex.sent("thread/start")[0],
            json!({
                "ephemeral": true,
                "baseInstructions": SYSTEM,
                "sandbox": "read-only",
                "config": { "web_search": "disabled" },
            }),
        );
        let turns = codex.sent("turn/start");
        assert_eq!(turns.len(), 1);
        assert_includes(&turns[0], json!({ "outputSchema": schema(), "effort": "low" }));
    });
}

#[test]
fn drops_the_answer_of_a_turn_that_ran_a_command() {
    bench(async |b| {
        let codex = Codex::new(|server| {
            let item = json!({
                "type": "commandExecution",
                "id": "c1",
                "command": "ls",
                "cwd": "/",
                "commandActions": [],
                "status": "inProgress",
            });
            server.notify("item/started", json!({ "turnId": "turn_1", "item": item }));
            server.answers_yes();
        });
        let asker = b.try_open_on(codex.seams(), codex_agent(), |_| {}).await.unwrap();
        assert_eq!(code(ask(&asker, "is it?").await), AgentAskFailure::UsedATool);
    });
}

fn on_a_key() -> Value {
    json!({ "account": { "type": "apiKey" }, "requiresOpenaiAuth": true, "userId": "u" })
}

/// `vi.waitFor`: until the next session is refused for `why`.
async fn until_refused(asker: &AgentAsker, why: AgentAskFailure) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ready = asker.ready().await;
        if ready.as_ref().is_err_and(|failed| failed.code == why) {
            return;
        }
        assert!(Instant::now() < deadline, "after five seconds: {ready:?}");
        sleep(5).await;
    }
}

#[test]
fn sends_a_plan_only_question_to_no_replacement_session_off_the_plan() {
    let elsewhere = json!({ "account": { "type": "amazonBedrock" }, "requiresOpenaiAuth": false, "userId": "u" });
    for account in [on_a_key(), elsewhere] {
        bench(async |b| {
            let codex = Codex::new(Server::answers_yes);
            let opened = b.try_open_on(codex.seams(), codex_agent(), |o| o.on_a_plan = true);
            let asker = opened.await.unwrap();
            asker.ready().await.unwrap();
            // The person signs in differently, and the waiting session ends after it was found ready.
            codex.answers("account/read", account.clone());
            let first = codex.servers.borrow()[0].clone();
            first.crash();
            until_refused(&asker, AgentAskFailure::NotOnAPlan).await;
            assert_eq!(code(ask(&asker, "is it?").await), AgentAskFailure::NotOnAPlan);
            assert!(codex.started() > 1);
            assert!(codex.sent("turn/start").is_empty(), "{account}");
        });
    }
}

#[test]
fn sends_a_plan_only_question_to_no_session_started_after_the_sign_in_changed() {
    bench(async |b| {
        let codex = Codex::new(Server::answers_yes);
        let opened = b.try_open_on(codex.seams(), codex_agent(), |o| o.on_a_plan = true);
        let asker = opened.await.unwrap();
        codex.answers("account/read", on_a_key());
        // Asked of the session that was already on the plan; the one started behind it is not.
        assert!(ask(&asker, "is it?").await.unwrap().warm);
        assert_eq!(code(ask(&asker, "and this?").await), AgentAskFailure::NotOnAPlan);
        assert_eq!(codex.sent("turn/start").len(), 1);
    });
}

#[test]
fn says_when_the_plans_limit_is_reached_and_when_nobody_is_signed_in() {
    bench(async |b| {
        let limited = Codex::new(|server| {
            let error = json!({ "message": "limit", "codexErrorInfo": "usageLimitExceeded" });
            server.ends(json!({ "status": "failed", "error": error }));
        });
        let asker = b.try_open_on(limited.seams(), codex_agent(), |_| {}).await.unwrap();
        assert_eq!(code(ask(&asker, "is it?").await), AgentAskFailure::UsageLimit);

        let signed_out = Codex::new(|_| {});
        signed_out.answers("account/read", json!({ "account": null, "requiresOpenaiAuth": true }));
        let refused = b.try_open_on(signed_out.seams(), codex_agent(), |_| {}).await;
        assert_eq!(code(refused), AgentAskFailure::NotSignedIn);
    });
}

/// Only in Rust, where each protocol has an error class of its own: the TypeScript reads any error's `code`.
#[test]
fn an_app_server_that_refuses_with_acps_auth_required_has_nobody_signed_in() {
    for method in ["account/read", "thread/start"] {
        bench(async |b| {
            let codex = Codex::new(|_| {});
            codex.refuses(method, -32000);
            let refused = b.try_open_on(codex.seams(), codex_agent(), |_| {}).await;
            assert_eq!(code(refused), AgentAskFailure::NotSignedIn, "{method}");
            // Any other code says nothing of the sign-in.
            codex.refuses(method, -32603);
            let refused = b.try_open_on(codex.seams(), codex_agent(), |_| {}).await;
            assert_eq!(code(refused), AgentAskFailure::StartFailed, "{method}");
        });
    }
}

/// Only in Rust. With the same user id, Codex itself goes on after a change from a plan to a key, so the
/// asker's last look at the account is all that keeps the question off the key.
#[test]
fn sends_a_plan_only_question_to_no_waiting_session_whose_sign_in_changed() {
    bench(async |b| {
        let (codex, logged) = (Codex::new(Server::answers_yes), Lines::new());
        let opened = b.try_open_on(codex.seams(), codex_agent(), |o| {
            o.on_a_plan = true;
            o.logger = logged.clone();
        });
        let asker = opened.await.unwrap();
        codex.answers("account/read", on_a_key());
        let update = json!({ "authMode": "apikey", "planType": null });
        codex.servers.borrow()[0].say(json!({ "method": "account/updated", "params": update }));
        let noticed = "Codex reported its account changed".to_owned();
        until(|| logged.at(LogLevel::Info).contains(&noticed)).await;
        assert_eq!(code(ask(&asker, "is it?").await), AgentAskFailure::NotOnAPlan);
        assert!(codex.sent("turn/start").is_empty());
    });
}
