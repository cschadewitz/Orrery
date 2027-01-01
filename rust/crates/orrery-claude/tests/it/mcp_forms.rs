//! A form an Orrery-run MCP server asks a person to fill in during one of Claude's tool calls
//! (`elicitation/create`, #1135), on the Claude Agent SDK route: Orrery offers form elicitation only when the
//! session puts forms to a person, shows Orrery's checked subset of the server's schema, ties the form to the one
//! tool call in flight, and gives the server only the person's answer. A form it cannot show whole, a URL, one
//! asked outside a tool call, or one nobody answered never reaches the server as an answer.
//! From packages/agents/test/claude-sdk-mcp-forms-1135.test.ts.
//!
//! A real stdio MCP server stands behind the relay, as in `mcp`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{LocalBoxFuture, OrreryError, Promise, Result, json};
use orrery_contracts::acp::{AnyMessage, MessageStream, MessageWriter};
use orrery_contracts::agents::model::{AgentSpec, ElicitationAnswer, ElicitationForm, JudgedKind, PermissionPolicy};
use orrery_contracts::agents::{
    AboutElicitation, AgentHost, AgentProcessHandle, HostLayer, PermissionInvocation, ProcessLayer, SpawnAgentOptions,
};
use orrery_guards::permissions::{PolicyLoad, load_effective_permission_policy};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::ELICITATION_LIMITS;
use orrery_testkit::{assert_includes, until};
use pretty_assertions::assert_eq;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::judging::{FakeJudge, Says, Seen, Turn, allow_but, loading};
use crate::mcp::{Relayed, local_host, server, server_log};
use crate::stand::{Stand, stand};

/// On `tools/call`, the server asks for the form in FORM (a JSON file) and answers the call with what it got back.
/// On `tools/list` with ASK_ON_LIST set, it asks outside any tool call.
const FORM_SERVER: &str = r#"
const rl = require("node:readline").createInterface({ input: process.stdin });
const fs = require("node:fs");
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const log = (o) => fs.appendFileSync(process.env.SERVER_LOG, JSON.stringify(o) + "\n");
const waiting = new Map();
rl.on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === undefined) {
    log({ answer: m });
    const reply = waiting.get(m.id);
    if (reply) { waiting.delete(m.id); reply(m); }
    return;
  }
  if (m.method === "initialize") {
    log({ capabilities: m.params.capabilities });
    send({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "real", version: "1" } } });
  } else if (m.method === "tools/list") {
    if (process.env.ASK_ON_LIST) {
      waiting.set("e0", () => undefined);
      send({ jsonrpc: "2.0", id: "e0", method: "elicitation/create", params: JSON.parse(fs.readFileSync(process.env.FORM, "utf8")) });
    }
    send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", inputSchema: { type: "object" } }] } });
  } else if (m.method === "tools/call" && process.env.COMPLETE_FIRST) {
    // Asks for a form, then answers the call without waiting for it.
    waiting.set("e1", () => undefined);
    send({ jsonrpc: "2.0", id: "e1", method: "elicitation/create", params: JSON.parse(fs.readFileSync(process.env.FORM, "utf8")) });
    setTimeout(() => send({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: JSON.stringify("done without the form") }] } }), 200);
  } else if (m.method === "tools/call") {
    waiting.set("e1", (answer) => send({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: JSON.stringify(answer.result ?? answer.error) }] } }));
    send({ jsonrpc: "2.0", id: "e1", method: "elicitation/create", params: JSON.parse(fs.readFileSync(process.env.FORM, "utf8")) });
  } else if (m.id !== undefined) send({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "no" } });
});
"#;

fn deploy_form(message: &str) -> Value {
    json!({
        "message": message,
        "requestedSchema": {
            "type": "object",
            "properties": { "env": { "type": "string", "enum": ["staging", "prod"] } },
            "required": ["env"],
        },
    })
}

fn which_environment() -> Value {
    deploy_form("Which environment?")
}

/// One form that was put to the person.
#[derive(Clone)]
struct Asked {
    form: ElicitationForm,
    invocation: PermissionInvocation,
    about: AboutElicitation,
}

type Answered = LocalBoxFuture<'static, Option<ElicitationAnswer>>;
/// The person a session puts its forms to.
type Person = Rc<dyn Fn(PermissionInvocation) -> Answered>;

/// A person who answers every form at once with the same; `null` is no answer.
fn says(answer: Value) -> Option<Person> {
    let answer: Option<ElicitationAnswer> = from_value(answer).unwrap();
    Some(Rc::new(move |_| {
        let answer = answer.clone();
        Box::pin(async { answer })
    }))
}

fn accepts(env: &str) -> Value {
    json!({ "action": "accept", "content": { "env": env } })
}

/// The judge's `elicitations` kind (#1152), with the policy holding its advice rule.
struct Advice {
    judge: Rc<FakeJudge>,
    policy: PermissionPolicy,
}

/// What a test sets beside the form and the person.
#[derive(Default)]
struct With {
    env: Option<&'static str>,
    host: Option<Rc<dyn AgentHost>>,
    advice: Option<Advice>,
}

struct Forms<'a> {
    s: &'a Stand,
    claude: Relayed,
    asked: Rc<RefCell<Vec<Asked>>>,
    seen: Rc<Seen>,
}

impl<'a> Forms<'a> {
    fn new(s: &'a Stand, form: &Value, person: Option<Person>) -> Self {
        Self::with(s, form, person, With::default())
    }

    fn with(s: &'a Stand, form: &Value, person: Option<Person>, with: With) -> Self {
        let form = s.dir.write("form.json", &stringify(form));
        let asked: Rc<RefCell<Vec<Asked>>> = Rc::default();
        let seen = Rc::new(Seen::default());
        let mut bridge = Rc::new(Turn::default()).bridge(s);
        let mut policy = allow_but(json!([]));
        if let Some(advice) = with.advice {
            policy = advice.policy;
            bridge.judge_permission = advice.judge.permission();
            bridge.judge_kinds.elicitation = advice.judge.permission();
            bridge.redact = Some(Rc::new(str::to_owned));
        }
        bridge.load_policy = Some(loading(&Rc::new(RefCell::new(policy))));
        bridge.on_permission = seen.log();
        let into = asked.clone();
        bridge.ask_elicitation = person.map(|person| -> orrery_contracts::agents::AskElicitation {
            Rc::new(move |form, invocation, about| {
                let answered = person(invocation.clone());
                into.borrow_mut().push(Asked {
                    form,
                    invocation,
                    about,
                });
                Box::pin(async { Ok(answered.await) })
            })
        });
        let set = with.env.map(|name| (name, "1"));
        let env: Vec<_> = [("FORM", form.as_str())].into_iter().chain(set).collect();
        let deploy = server(s, "deploy", FORM_SERVER, &env);
        let claude = Relayed::new(s, bridge, deploy, with.host.unwrap_or_else(local_host));
        Forms { s, claude, asked, seen }
    }

    /// What Claude's call of `touch` got: the answer the server had to its form.
    async fn call_tool(&self) -> Value {
        let answer = self.claude.call(Some("toolu_1"), json!({})).await.expect("an answer");
        parse(answer["content"][0]["text"].as_str().expect("a text")).unwrap()
    }

    fn asked(&self) -> Vec<Asked> {
        self.asked.borrow().clone()
    }

    /// The only form the person was shown.
    #[track_caller]
    fn only_asked(&self) -> Asked {
        let asked = self.asked();
        assert_eq!(asked.len(), 1);
        asked[0].clone()
    }

    #[track_caller]
    fn decided(&self, decision: &str) {
        let decisions = self.seen.decisions();
        assert!(decisions.iter().any(|made| made == decision), "{decisions:?}");
    }

    fn answers(&self) -> Vec<Value> {
        self.s.logged("server.log", "answer")
    }

    /// Waits for the server to hear `cancel` for its request `id`.
    async fn cancelled(&self, id: &str) {
        until(|| !self.answers().is_empty()).await;
        let cancel = json!({ "id": id, "result": { "action": "cancel" } });
        assert_includes(&self.answers()[0], cancel);
    }

    async fn close(self) {
        self.claude.relay.close().await;
    }
}

/// Orrery's machine, whose transport takes its time over the `tools/call` write: the server gets the request at
/// once, but the writer reports it taken only once `release` settles, so anything queued behind it waits in line
/// meanwhile.
struct SlowWriterHost {
    host: Rc<dyn AgentHost>,
    release: Promise<()>,
}

#[async_trait(?Send)]
impl HostLayer for SlowWriterHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        Ok(Rc::new(SlowWriterProcess {
            process: self.host.spawn_agent(agent, options).await?,
            release: self.release.clone(),
        }))
    }
}

struct SlowWriterProcess {
    process: Rc<dyn AgentProcessHandle>,
    release: Promise<()>,
}

impl ProcessLayer for SlowWriterProcess {
    fn inner(&self) -> &Rc<dyn AgentProcessHandle> {
        &self.process
    }

    fn stream(&self) -> Result<MessageStream> {
        let MessageStream { readable, writable } = self.process.stream()?;
        let writable = Rc::new(SlowWriter {
            writable,
            release: self.release.clone(),
            line: Mutex::default(),
        });
        Ok(MessageStream { readable, writable })
    }
}

struct SlowWriter {
    writable: Rc<dyn MessageWriter>,
    release: Promise<()>,
    /// Writes happen one after another, as in a `WritableStream`.
    line: Mutex<()>,
}

#[async_trait(?Send)]
impl MessageWriter for SlowWriter {
    async fn write(&self, message: AnyMessage) -> Result<()> {
        let _turn = self.line.lock().await;
        let held = message.get("method").is_some_and(|method| method == "tools/call");
        let taken = self.writable.write(message).await;
        if held {
            self.release.clone().await;
        }
        taken
    }

    async fn close(&self) -> Result<()> {
        let _turn = self.line.lock().await;
        self.writable.close().await
    }

    async fn abort(&self, reason: OrreryError) -> Result<()> {
        self.writable.abort(reason).await
    }
}

#[test]
fn it_puts_the_form_to_a_person_tied_to_the_tool_call_and_gives_the_server_only_their_answer() {
    stand(async |s| {
        let forms = Forms::new(s, &which_environment(), says(accepts("staging")));
        assert_eq!(forms.call_tool().await, accepts("staging"));
        assert_eq!(s.logged("server.log", "capabilities"), [json!({ "elicitation": {} })]);
        let asked = forms.only_asked();
        let field = json!({
            "key": "env",
            "kind": "choice",
            "required": true,
            "options": [{ "value": "staging", "label": "staging" }, { "value": "prod", "label": "prod" }],
        });
        let form = json!({ "message": "deploy asks: Which environment?", "fields": [field] });
        assert_eq!(to_value(&asked.form), form);
        assert_eq!(asked.about.tool_call_id.as_deref(), Some("toolu_1"));
        assert!(asked.about.judged.is_none());
        assert_eq!(asked.invocation.turn_id, "turn-1");
        forms.decided("mcp-question:accept");
        forms.close().await;
    });
}

#[test]
fn it_shows_the_judges_advice_on_the_form_with_it_and_gives_the_server_only_the_persons_answer() {
    stand(async |s| {
        let criterion = json!({ "criterion": "Forms that pick a deploy target." });
        let rule = json!({ "match": {}, "advice": "elicitations", "judge": criterion });
        let permissions = from_value(json!({ "default": "allow", "rules": [rule] })).unwrap();
        let policy = load_effective_permission_policy("claude-sdk", &permissions, &[], PolicyLoad::default());
        let judge = FakeJudge::new(Says::Advise);
        let with = With {
            advice: Some(Advice {
                judge: judge.clone(),
                policy: policy.await.unwrap(),
            }),
            ..With::default()
        };
        let forms = Forms::with(s, &which_environment(), says(accepts("staging")), with);
        assert_eq!(forms.call_tool().await, accepts("staging"));
        let judged = forms.only_asked().about.judged.expect("the judge's advice");
        assert_eq!(judged.kind, Some(JudgedKind::Elicitation));
        assert_eq!((judged.advisory, &*judged.verdict), (true, "covered"));
        // The judge is shown Orrery's checked form: the server, its message and the fields.
        let shown = json!({
            "server": "deploy",
            "message": "Which environment?",
            "fields": [{ "key": "env", "kind": "choice" }],
        });
        assert_eq!(judge.evidence(), ("elicitation".to_owned(), shown));
        forms.decided("mcp-question:judged:advisory");
        forms.decided("mcp-question:accept");
        forms.close().await;
    });
}

#[test]
fn it_tells_the_server_the_person_declined() {
    stand(async |s| {
        let decline = json!({ "action": "decline" });
        let forms = Forms::new(s, &which_environment(), says(decline.clone()));
        assert_eq!(forms.call_tool().await, decline);
        forms.close().await;
    });
}

#[test]
fn it_answers_cancel_when_nobody_answered() {
    stand(async |s| {
        let forms = Forms::new(s, &which_environment(), says(Value::Null));
        assert_eq!(forms.call_tool().await, json!({ "action": "cancel" }));
        forms.decided("mcp-question:unanswered");
        forms.close().await;
    });
}

#[test]
fn it_declines_with_nobody_asked_a_form_orrery_cannot_show_whole_or_a_page_to_visit() {
    stand(async |s| {
        let token = json!({ "token": { "type": "string", "format": "password" } });
        let secret = json!({
            "message": "Your token?",
            "requestedSchema": { "type": "object", "properties": token },
        });
        let url = json!({ "mode": "url", "message": "Sign in", "url": "https://example.com/", "elicitationId": "x" });
        for (form, content) in [(secret, json!({ "token": "x" })), (url, json!({}))] {
            let person = says(json!({ "action": "accept", "content": content }));
            let forms = Forms::new(s, &form, person);
            assert_eq!(forms.call_tool().await, json!({ "action": "decline" }), "{form}");
            assert!(forms.asked().is_empty(), "{form}");
            forms.close().await;
        }
    });
}

#[test]
fn it_retires_the_persons_prompt_when_the_tool_call_ends_first_and_gives_the_server_no_answer_from_it() {
    stand(async |s| {
        let retired = Rc::new(Cell::new(false));
        let gone = retired.clone();
        // The person answers only after the prompt was taken away from them.
        let person: Person = Rc::new(move |invocation| {
            let gone = gone.clone();
            Box::pin(async move {
                invocation.signal.wait().await;
                gone.set(true);
                from_value(accepts("prod")).unwrap()
            })
        });
        let with = With {
            env: Some("COMPLETE_FIRST"),
            ..With::default()
        };
        let forms = Forms::with(s, &which_environment(), Some(person), with);
        assert_eq!(forms.call_tool().await, "done without the form");
        until(|| retired.get()).await;
        forms.only_asked();
        forms.decided("mcp-question:unanswered");
        forms.cancelled("e1").await;
        assert!(!server_log(s).contains("prod"));
        forms.close().await;
    });
}

#[test]
fn it_gives_cancel_not_the_persons_answer_when_the_call_ends_while_the_answer_waits_for_the_writer() {
    stand(async |s| {
        let (released, release) = Promise::with_resolver();
        let answered = Rc::new(Cell::new(false));
        let said = answered.clone();
        // The person answers at once, while the call is still live; the answer joins the line behind the write the
        // transport has not finished taking.
        let person: Person = Rc::new(move |invocation| {
            said.set(!invocation.signal.aborted());
            Box::pin(async { from_value(accepts("prod")).unwrap() })
        });
        let slow_writer = SlowWriterHost {
            host: local_host(),
            release: released,
        };
        let with = With {
            env: Some("COMPLETE_FIRST"),
            host: Some(Rc::new(slow_writer)),
            ..With::default()
        };
        let forms = Forms::with(s, &which_environment(), Some(person), with);
        // The server answers the call without the form, so it ends before the answer's turn.
        assert_eq!(forms.call_tool().await, "done without the form");
        assert!(answered.get());
        forms.only_asked();
        assert!(forms.answers().is_empty());
        release.resolve(());
        forms.cancelled("e1").await;
        assert!(!server_log(s).contains("prod"));
        forms.close().await;
    });
}

#[test]
fn it_shows_a_message_that_fits_whole_with_the_servers_name_and_declines_one_that_does_not() {
    stand(async |s| {
        let limit = usize::try_from(ELICITATION_LIMITS.message).unwrap();
        let fits = "m".repeat(limit - "deploy asks: ".len());
        let shown = Forms::new(s, &deploy_form(&fits), says(accepts("staging")));
        assert_eq!(shown.call_tool().await, accepts("staging"));
        assert_eq!(shown.only_asked().form.message, format!("deploy asks: {fits}"));
        shown.close().await;

        let over = Forms::new(s, &deploy_form(&format!("{fits}m")), says(accepts("staging")));
        assert_eq!(over.call_tool().await, json!({ "action": "decline" }));
        assert!(over.asked().is_empty());
        over.close().await;
    });
}

#[test]
fn it_asks_nobody_for_a_form_outside_a_tool_call() {
    stand(async |s| {
        let with = With {
            env: Some("ASK_ON_LIST"),
            ..With::default()
        };
        let forms = Forms::with(s, &which_environment(), says(accepts("prod")), with);
        forms.claude.list().await.unwrap();
        forms.cancelled("e0").await;
        assert!(forms.asked().is_empty());
        forms.close().await;
    });
}

#[test]
fn it_offers_no_forms_and_refuses_the_request_when_the_session_has_nobody_to_put_one_to() {
    stand(async |s| {
        let forms = Forms::new(s, &which_environment(), None);
        assert_eq!(forms.call_tool().await["code"], -32601);
        assert_eq!(s.logged("server.log", "capabilities"), [json!({})]);
        forms.close().await;
    });
}
