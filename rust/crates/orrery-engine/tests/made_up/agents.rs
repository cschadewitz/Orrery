//! Agents that answer from a list of turns: whoever is asked next does the next of them. From
//! rust/vectors/engine/agents.mjs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::node_path::posix;
use orrery_base::turn::next_turn;
use orrery_base::{Clock, Json, JsonObject, OrreryError, Result, json};
use orrery_contracts::acp::{SessionUpdate, StopReason};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, AskPermission, CommandResult, ConfigOptionValue, ExecOptions,
    ExecResult, HostFileSystem, HostFileTooLarge, OpenSessionOptions, ReadBytesOptions, SecretUse, SessionConfigOption,
    SessionPromptCapabilities, SessionUpdateEvent, SpawnAgentOptions, TurnDeliverable, TurnResult, WriteBytesSource,
};
use orrery_core::util::hash::sha256;
use orrery_js::buffer::{from_base64, to_utf8};
use orrery_js::json::{from_value, to_value};
use orrery_js::string::slice;
use orrery_model::{AgentSpec, CapabilitiesConfig, EnvValue, HostSpec};
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_schema::Parse as _;
use orrery_testkit::FakeSession;
use tokio::sync::Notify;

const CANCEL_WAIT: Duration = Duration::from_millis(300);

/// `one` has a session for each step; `two` keeps one for the run, reviews, runs commands and gives typed results.
fn specs() -> Vec<Json> {
    vec![
        json!({ "id": "one", "command": "one", "roles": ["writer"] }),
        json!({ "id": "two", "command": "two", "roles": ["writer", "reviewer"], "sessionMode": "per-run" }),
    ]
}

/// The same two and a third where steps are given more: servers, skills, secrets, limits and models.
fn given_specs() -> Vec<Json> {
    let mut specs = specs();
    specs[0]["models"] = json!([{ "id": "m1", "name": "M1" }]);
    specs[0]["capabilities"] = json!({
        "mcpServers": { "enable": ["git"], "available": ["web", "gone", "mute"] },
        "skills": { "available": ["style", "house"] },
    });
    let servers = json!({ "available": ["git", "web", "gone", "mute"] });
    specs[1]["capabilities"] = json!({ "mcpServers": servers, "skills": { "available": ["style", "house"] } });
    specs.push(json!({
        "id": "three",
        "driver": "claude-agent-sdk",
        "roles": ["writer"],
        "sessionMode": "per-run",
        "env": { "PLAIN": "text" },
        "claudeCode": { "maxTurns": 9 },
        "capabilities": { "mcpServers": servers, "skills": { "enable": ["style"], "available": ["house"] } },
    }));
    specs
}

fn catalog() -> CapabilitiesConfig {
    let catalog = json!({
        "mcpServers": {
            "git": { "command": "/usr/bin/git-mcp", "args": ["--all"], "env": { "GIT": "yes" } },
            "web": { "command": "web-mcp" },
            "gone": { "command": "gone-mcp" },
            "mute": { "command": "mute-mcp" },
        },
        "skills": { "style": { "path": "style" }, "house": { "path": "house/SKILL.md", "version": "2" } },
    });
    CapabilitiesConfig::parse(&catalog).unwrap()
}

/// Where the skills are, which no story may tell.
pub fn skills() -> String {
    let here = concat!(env!("CARGO_MANIFEST_DIR"), "/../../vectors/engine/skills");
    orrery_testkit::real_path(here).to_str().unwrap().to_owned()
}

fn model_option(current: &str) -> SessionConfigOption {
    let models = ["m1", "m2", "m3"].map(|model| json!({ "value": model, "name": model.to_uppercase() }));
    let option = json!({ "type": "select", "id": "model", "name": "Model", "category": "model" });
    let mut option = option.as_object().unwrap().clone();
    option.insert("currentValue".to_owned(), current.into());
    option.insert("options".to_owned(), models.into_iter().collect());
    from_value(option.into()).unwrap()
}

/// The agents of an installation, which outlive its processes, and all that they heard.
pub struct Agents {
    turns: Vec<Json>,
    /// How each session opens, and which of the questions about grants are answered with yes.
    pub given: Option<Json>,
    wanted: Cell<usize>,
    pub heard: RefCell<Vec<Json>>,
    /// What the agents wrote: text, or bytes and what happens to who reads them. It is in no folder: a story's
    /// secrets are taken out of the names of folders too.
    files: RefCell<HashMap<String, Json>>,
    asked: Cell<usize>,
    opened: Cell<usize>,
    /// The run that all others are part of.
    pub main: RefCell<String>,
    cancel: RefCell<Option<Rc<dyn Fn(String)>>>,
    me: Weak<Agents>,
}

impl Agents {
    pub fn that(turns: &Json, given: Option<&Json>) -> Rc<Self> {
        Rc::new_cyclic(|me| Agents {
            turns: turns.as_array().expect("turns").clone(),
            given: given.cloned(),
            wanted: Cell::default(),
            heard: RefCell::default(),
            files: RefCell::default(),
            asked: Cell::default(),
            opened: Cell::default(),
            main: RefCell::default(),
            cancel: RefCell::default(),
            me: me.clone(),
        })
    }

    /// What another process has to know to go on with the same agents.
    pub fn state(&self) -> Json {
        json!({ "asked": self.asked, "opened": self.opened, "wanted": self.wanted, "files": self.files })
    }

    /// Go on where another process left them.
    pub fn go_on(&self, state: &Json) {
        let count = |name: &str| usize::try_from(state[name].as_u64().unwrap()).unwrap();
        self.asked.set(count("asked"));
        self.opened.set(count("opened"));
        self.wanted.set(count("wanted"));
        self.files.replace(from_value(state["files"].clone()).unwrap());
    }

    pub fn registry(&self, clock: Rc<dyn Clock>) -> AgentRegistry {
        let agents = AgentRegistry::new(clock);
        let host = match self.given {
            Some(_) => json!({ "id": "local", "type": "ssh", "host": "far.example" }),
            None => json!({ "id": "local", "type": "local" }),
        };
        agents
            .add_host(Rc::new(Here {
                spec: HostSpec::parse(&host).unwrap(),
                agents: self.me.clone(),
            }))
            .unwrap();
        let given = self.given.is_some();
        for spec in if given { given_specs() } else { specs() } {
            agents.add_agent(AgentSpec::parse(&spec).unwrap()).unwrap();
        }
        if given {
            let secrets = json!({
                "gh": { "host": "local", "provider": "env", "name": "GH" },
                "npm": { "host": "local", "provider": "file", "path": "/etc/npm" },
                "far": { "host": "elsewhere", "provider": "env", "name": "FAR" },
            });
            agents.set_capabilities(Some(catalog()), Some(skills())).unwrap();
            agents.set_secrets(Some(from_value(secrets).unwrap())).unwrap();
        }
        agents
    }

    /// Whether what a run is about to use is granted to it, which may change at any time.
    pub fn granted(&self, what: &str, run_id: &str, uses: Json) -> Result<()> {
        self.hear(json!([what, run_id, uses]));
        let grants = self.given.as_ref().unwrap()["grants"].as_array().unwrap();
        let wanted = self.wanted.replace(self.wanted.get() + 1);
        if grants[wanted % grants.len()] == json!(true) {
            return Ok(());
        }
        Err(OrreryError::new(
            "AUTHORITY_DENIED",
            format!("no grant for this {what}"),
        ))
    }

    /// What a session does with what it is given before it is open.
    async fn begin(&self, id: &str, options: &OpenSessionOptions, given: &Json) -> Result<()> {
        let agent = &options.agent;
        let (servers, env) = (to_value(&agent.mcp_servers), to_value(&agent.env));
        self.hear(json!(["given", id, servers, env, to_value(&agent.claude_code)]));
        let opens = given["opens"].as_array().unwrap();
        let fails = &opens[(self.opened.get() - 1) % opens.len()];
        if let Some(code) = fails["code"].as_str() {
            return Err(OrreryError::new(code, fails["message"].as_str().unwrap()));
        }
        let opened = self.opened.get();
        let secrets = agent.env.values().filter_map(|value| match value {
            EnvValue::SecretRef(of) => Some(of.secret.clone()),
            EnvValue::String(_) => None,
        });
        let secrets: Vec<String> = secrets.collect();
        if !secrets.is_empty() {
            let uses = secrets.iter().map(|secret| SecretUse {
                secret: secret.clone(),
                provider: "env".to_owned(),
                host_id: "local".to_owned(),
                host_binding: "here".to_owned(),
                agent_id: agent.id.clone(),
                purpose: None,
                destination: None,
                source_binding: None,
            });
            options.authorize_secret_use.as_ref().expect("a check")(uses.collect()).await?;
            let values: Vec<String> = secrets.iter().map(|secret| format!("value-of-{secret}")).collect();
            options.on_secret_values.as_ref().expect("who hides them")(&values);
        }
        if let Some(authorize) = &options.authorize_capability_delivery {
            authorize().await?;
        }
        match &options.require_embedded_context {
            Some(refusal) if agent.id == "one" && opened % 2 == 1 => Err(refusal()),
            _ => Ok(()),
        }
    }

    /// How a person cancels a run while an agent is at work.
    pub fn cancel_with(&self, cancel: impl Fn(String) + 'static) {
        self.cancel.replace(Some(Rc::new(cancel)));
    }

    /// A person cancels the run, or the one that it is part of.
    fn cancel(&self, of: &str, run_id: &str) {
        let run_id = if of == "main" {
            self.main.borrow().clone()
        } else {
            run_id.to_owned()
        };
        let cancel = self.cancel.borrow().clone().expect("a process");
        cancel(run_id);
    }

    /// What an agent leaves at the end of its turn.
    fn put(&self, deliverables: &[TurnDeliverable], writes: &[Json], run_id: &str) {
        for (at, deliverable) in deliverables.iter().enumerate() {
            let mut content = writes[at % writes.len()].clone();
            if content.is_null() {
                continue;
            }
            if content.get("cancels").is_some() {
                content["runId"] = json!(run_id);
            }
            self.files.borrow_mut().insert(deliverable.path.clone(), content);
        }
    }

    fn hear(&self, what: Json) {
        self.heard.borrow_mut().push(what);
    }

    /// What both a prompt and a command begin with.
    fn next(&self, session: &FakeSession) -> Result<Json> {
        let asked = self.asked.replace(self.asked.get() + 1);
        let does = self.turns[asked % self.turns.len()].clone();
        for summary in does["says"].as_array().expect("what it says") {
            session.updates.emit(&SessionUpdateEvent {
                session_id: session.id.clone(),
                raw: SessionUpdate::agent_message(""),
                summary: from_value(summary.clone()).unwrap(),
                media: Rc::default(),
                media_omitted: Rc::default(),
                at: 0,
            });
        }
        if does["leaves"] == json!(true) {
            session.disconnect();
        }
        let Some(message) = does["fails"]["message"].as_str() else {
            return Ok(does);
        };
        Err(match does["fails"]["code"].as_str() {
            Some(code) => OrreryError::new(code, message),
            None => OrreryError::plain(message),
        })
    }
}

fn bytes_of(file: &Json) -> Vec<u8> {
    match file.as_str() {
        Some(text) => text.as_bytes().to_vec(),
        None => from_base64(file["base64"].as_str().unwrap()),
    }
}

/// Each answer comes in a later turn of the event loop, as a disk's does.
#[async_trait(?Send)]
impl HostFileSystem for Agents {
    async fn read_file(&self, path: &str) -> Result<String> {
        next_turn().await;
        Ok(to_utf8(&bytes_of(&self.files.borrow()[path])))
    }
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        let ReadBytesOptions { max_bytes, signal } = options;
        self.hear(json!(["read", path, max_bytes]));
        next_turn().await;
        let file = self.files.borrow()[path].clone();
        if let Some(size) = file.get("size") {
            let size = size.as_u64();
            return Err(HostFileTooLarge { max_bytes, size }.into());
        }
        if let Some(message) = file["breaks"]["message"].as_str() {
            return Err(match file["breaks"]["code"].as_str() {
                Some(code) => OrreryError::new(code, message),
                None => OrreryError::plain(message),
            });
        }
        if let Some(of) = file["cancels"].as_str() {
            let whole = json!({ "base64": file["base64"] });
            self.files.borrow_mut().insert(path.to_owned(), whole);
            self.cancel(of, file["runId"].as_str().unwrap());
            if let Ok(reason) = tokio::time::timeout(CANCEL_WAIT, signal.expect("a signal").wait()).await {
                return Err(reason.to_error());
            }
        }
        Ok(bytes_of(&file))
    }
    async fn write_file(&self, _: &str, _: &str) -> Result<()> {
        unreachable!("only agents write")
    }
    async fn write_file_bytes(&self, _: &str, _: WriteBytesSource) -> Result<()> {
        unreachable!("only agents write")
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        next_turn().await;
        Ok(self.files.borrow().contains_key(path))
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        next_turn().await;
        Ok(paths
            .iter()
            .map(|path| self.files.borrow().contains_key(path))
            .collect())
    }
    async fn mkdirp(&self, _: &str) -> Result<()> {
        unreachable!("only agents write")
    }
}

struct Here {
    spec: HostSpec,
    agents: Weak<Agents>,
}

#[async_trait(?Send)]
impl AgentHost for Here {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.agents.upgrade().unwrap()
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        unreachable!("these agents are no programs")
    }
    /// Only where a server is gets asked here.
    async fn exec(&self, script: &str, _: ExecOptions) -> Result<ExecResult> {
        self.agents.upgrade().unwrap().hear(json!(["exec", sha256(script)]));
        if script.contains("mute-mcp") {
            return Err(OrreryError::plain("The line is dead."));
        }
        if script.contains("gone-mcp") {
            return Ok(ExecResult {
                code: Some(3),
                ..ExecResult::default()
            });
        }
        let path = match script.contains("/usr/bin/git-mcp") {
            true => "1:/usr/bin/git-mcp",
            false => "0:/opt/web-mcp",
        };
        Ok(ExecResult {
            code: Some(0),
            stdout: format!("Welcome.\n__orrery_path__={path}\n"),
            stderr: String::new(),
        })
    }
    fn join_path(&self, parts: &[&str]) -> String {
        posix::join(parts)
    }
}

fn shown(deliverable: &TurnDeliverable) -> Json {
    let mut shown = json!({ "kind": deliverable.kind, "path": deliverable.path, "required": deliverable.required });
    if let Some(name) = &deliverable.name {
        shown["name"] = json!(name);
    }
    if let Some(media_type) = &deliverable.media_type {
        shown["mediaType"] = json!(media_type);
    }
    shown
}

/// What comes of a permission question.
async fn asked(ask: &AskPermission, session_id: &str) -> Json {
    let kinds = [("yes", "allow_once"), ("no", "reject_once"), ("always", "allow_always")];
    let options = kinds.map(|(id, kind)| json!({ "optionId": id, "name": id, "kind": kind }));
    let request = from_value(json!({
        "sessionId": session_id,
        "toolCall": { "toolCallId": "call-9", "title": "Write note.md" },
        "options": options,
    }));
    match ask(request.unwrap(), None, None).await {
        Ok(answer) => json!(answer),
        Err(error) => json!({ "code": error.code().as_str(), "message": error.message() }),
    }
}

#[async_trait(?Send)]
impl SessionFactory for Agents {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.opened.set(self.opened.get() + 1);
        let (id, agent) = (format!("session-{}", self.opened.get()), options.agent.id.clone());
        self.hear(json!(["open", id, agent, options.read_only, options.output_schema]));
        if let Some(given) = &self.given {
            self.begin(&id, &options, given).await?;
        }
        let agents = self.me.upgrade().expect("the agents");
        let cancelled = Rc::new(Notify::new());
        let ask = options.ask_permission.clone();
        let prompts = Rc::new(Cell::new(0));
        let session = Rc::new_cyclic(|me: &Weak<FakeSession>| {
            let mut session = FakeSession::new(&id, &agent);
            session.structured_output = agent == "two";
            session.code_review = agent == "two";
            if self.given.is_some() && agent != "one" {
                session.prompt_capabilities = Some(SessionPromptCapabilities { embedded_context: true });
                session.config_options.replace(vec![model_option("m1")]);
            }
            session.on_config = Some({
                let (me, agents, prompts) = (me.clone(), agents.clone(), prompts.clone());
                Box::new(move |option, value| {
                    let session = me.upgrade().unwrap();
                    let ConfigOptionValue::Choice(value) = value else {
                        panic!("a model that is no name")
                    };
                    agents.hear(json!(["set", session.id, option, value]));
                    if value == "m3" && prompts.get() > 0 {
                        return Err(OrreryError::new("AGENT_PROTOCOL", "Not in the middle of it."));
                    }
                    session.config_options.replace(vec![model_option(&value)]);
                    Ok(session.config_options())
                })
            });
            session.on_prompt = Some({
                let (me, agents, cancelled) = (me.clone(), agents.clone(), cancelled.clone());
                Box::new(move |input, options| {
                    let (session, agents, cancelled) = (me.upgrade().unwrap(), agents.clone(), cancelled.clone());
                    let (ask, prompts) = (ask.clone(), prompts.clone());
                    Box::pin(async move {
                        let mut blocks = to_value(&input.into_blocks());
                        let blocks = blocks.as_array_mut().unwrap();
                        let text = blocks.pop().unwrap()["text"].take();
                        let turn = options.turn.expect("a step's turn");
                        let deliverables: Vec<Json> = turn.deliverables.iter().map(shown).collect();
                        let (review, schema) = (&options.review, &options.output_schema);
                        let id = &session.id;
                        let mut said = vec!["prompt".into(), json!(id), text, json!(review), json!(schema)];
                        said.extend([json!(turn.follow_up), deliverables.into()]);
                        said.extend((!blocks.is_empty()).then(|| blocks.clone().into()));
                        agents.hear(said.into());
                        prompts.set(prompts.get() + 1);
                        let does = agents.next(&session)?;
                        if let Some(model) = does["moves"].as_str() {
                            session.config_options.replace(vec![model_option(model)]);
                        }
                        if does["asks"] == json!(true) {
                            // A message of its own, which comes when what was said before it is recorded.
                            next_turn().await;
                            let answer = asked(&ask.expect("who is asked"), id).await;
                            agents.hear(json!(["asked", id, answer]));
                        }
                        agents.put(&turn.deliverables, does["writes"].as_array().unwrap(), &turn.run_id);
                        let mut stop = does["stop"].as_str().unwrap();
                        if let Some(of) = does["cancels"].as_str() {
                            agents.cancel(of, &turn.run_id);
                            stop = "cancelled";
                        }
                        if does["waits"] == json!(true)
                            && tokio::time::timeout(CANCEL_WAIT, cancelled.notified()).await.is_ok()
                        {
                            stop = "cancelled";
                        }
                        Ok(TurnResult {
                            final_answer: does["answer"].as_str().map(str::to_owned),
                            ..TurnResult::new(StopReason::from(stop), 5)
                        })
                    })
                })
            });
            session.on_cancel = Some(Box::new(move || cancelled.notify_one()));
            session.on_close = Some({
                let (me, agents) = (me.clone(), agents.clone());
                Box::new(move || {
                    let session = me.upgrade().unwrap();
                    agents.hear(json!(["close", session.id]));
                    session.disconnect();
                    Ok(())
                })
            });
            if agent == "two" {
                let me = me.clone();
                session.on_command = Some(Box::new(move |command, options| {
                    let (session, agents) = (me.upgrade().unwrap(), agents.clone());
                    Box::pin(async move {
                        let task = options.turn.expect("a step's turn").task.clone();
                        agents.hear(json!(["command", session.id, command, task]));
                        let ran = agents.next(&session)?["ran"].clone();
                        let text = |name: &str| ran[name].as_str().unwrap_or_default().to_owned();
                        Ok(match ran["exitCode"].as_i64() {
                            Some(exit_code) => CommandResult::Ran {
                                exit_code,
                                stdout: text("stdout"),
                                stderr: text("stderr"),
                                duration_ms: 5,
                            },
                            None => CommandResult::Denied {
                                decision: text("decision"),
                                duration_ms: 5,
                            },
                        })
                    })
                }));
            }
            session
        });
        Ok(session)
    }
}

/// The events with the prompt that a turn's record names in place of its hash and its beginning: these hold ids, and
/// the beginning may end in the middle of one.
pub fn with_prompts(events: &mut [Json], heard: &[Json]) {
    let sent = heard.iter().filter(|heard| heard[0] == json!("prompt"));
    let sent: HashMap<String, &str> = sent
        .map(|heard| heard[2].as_str().unwrap())
        .map(|text| (sha256(text), text))
        .collect();
    for event in events {
        if event["type"] != json!("agent.turn.started") {
            continue;
        }
        let payload: &mut JsonObject = event["payload"].as_object_mut().unwrap();
        let hash = payload.shift_remove("promptHash").unwrap();
        let Some(preview) = payload.shift_remove("promptPreview") else {
            continue;
        };
        let preview = preview.as_str().unwrap();
        let of = match sent.get(hash.as_str().unwrap()) {
            Some(text) => json!(slice(text, 0, Some(400)) == preview),
            None if preview.starts_with("command: ") || preview.starts_with("code review: ") => json!(preview),
            None => continue,
        };
        payload.insert("promptPreview".to_owned(), of);
    }
}
