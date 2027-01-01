//! Writing suites over the daemon (#2476, protocol 2.177), through the real transport and guard, over
//! real files. Synthetic credentials only. From packages/daemon/test/evals-suites-2476.test.ts.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;

use orrery_admission::configuration_generation::GenerationAssets;
use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::CredentialStore;
use orrery_auth::guard::{RequestMeta, bind_principal};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, PresetName, Principal, ResourceScope, local_principal};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, MethodContext};
use orrery_base::{Json, json, system_clock};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_contracts::agents::HostSpec;
use orrery_contracts::agents::registry::{AgentRegistry, AgentRegistryConfig};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::evals::{EvalSuitesService, EvalsCaller, EvalsHost, EvalsService, EvalsSource};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::template::{TemplateRegistry, parse_prompt_template};
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_protocol::generated::eval_suites::{
    EVALS_CASES_FROM_RUN_RESULT_SCHEMA, EVALS_EDIT_METHODS, EVALS_SUITES_CHECK_RESULT_SCHEMA,
    EVALS_SUITES_CHOICES_RESULT_SCHEMA, EVALS_SUITES_GET_RESULT_SCHEMA, EVALS_SUITES_SAVE_RESULT_SCHEMA,
};
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION};
use orrery_reads::ReadModel;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{JsonlExperimentJournal, file_stores};
use orrery_testkit::{ScriptedAgent, ScriptedAgents, TempWorkspace, assert_includes};
use pretty_assertions::assert_eq;

use crate::evals_methods::{Acp, generations_of};
use crate::security_harness::issue;
use crate::support::{request, rpc_as, run};

const SECRET: &str = "synthetic-protected-value";

fn on() -> OnlyFeatures {
    only_features(&["evals"])
}

const GREETS: &str = "
id: greets
name: Greets
version: '2'
start: start
inputs: {}
inputSchema:
  fields:
    name: { type: string, required: true, description: Who to greet }
    token: { type: string, sensitive: true, default: synthetic-protected-value }
nodes:
  start: { type: start }
  ask: { type: gate, question: Good?, options: [ok, no] }
  done: { type: end }
edges:
  - { from: start, to: ask }
  - { from: ask, to: done, when: 'true' }
";
const QUICK: &str = "
id: quick
name: Quick
version: '1'
start: start
inputSchema:
  fields: { name: { type: string } }
nodes: { start: { type: start }, done: { type: end } }
edges: [{ from: start, to: done }]
";

struct World {
    dir: TempWorkspace,
    credentials: Rc<CredentialStore>,
    audit: Rc<MemoryAuditSink>,
    orchestrator: Rc<Orchestrator>,
    source: EvalsSource,
    config: Rc<ConfigModel>,
    daemon: DaemonHandle,
}

struct Options {
    read_only: bool,
    folder: bool,
}

async fn setup() -> World {
    setup_with(Options {
        read_only: false,
        folder: true,
    })
    .await
}

async fn setup_with(options: Options) -> World {
    let dir = TempWorkspace::new();
    fs::create_dir(dir.join("repo")).unwrap();
    if options.folder {
        fs::create_dir(dir.join("evals")).unwrap();
    }
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let agent = ScriptedAgent {
        id: Some("first".to_owned()),
        state_file: Some(dir.join("s.json")),
        roles: Some(vec!["builder".to_owned()]),
        ..ScriptedAgent::new(json!({ "kinds": {} }))
    };
    let mut first = to_value(&agent.spec());
    first["defaultModel"] = json!("small-1");
    let config = json!({
        "hosts": [{ "id": "local", "type": "local" }],
        "agents": [first],
        "roles": { "critic": "first" },
    });
    let config = parse_orrery_config(&config).unwrap();
    let registry = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    let agents = AgentRegistry::from_config(registry, system_clock(), None, |spec| match spec {
        HostSpec::Local(local) => ScriptedAgents::on(LocalHost::new(local)),
        HostSpec::Ssh(_) => unreachable!("only this computer"),
    });
    let agents = Rc::new(agents.unwrap());
    let definitions = [GREETS, QUICK].map(|text| parse_workflow(text, "").unwrap()).to_vec();
    let mut workflows = WorkflowRegistry::default();
    for definition in definitions.clone() {
        workflows.register(definition);
    }
    let prompts = ["reply", "strict/reply"].map(|id| {
        let text = format!("---\nid: {id}\n---\nAnswer: {{{{vars.question}}}}\n");
        parse_prompt_template(&text, None).unwrap()
    });
    let mut templates = TemplateRegistry::default();
    for prompt in prompts.clone() {
        templates.register(prompt);
    }
    let mut engine = OrchestratorOptions::new(
        file_stores(&path("store"), None, None).unwrap(),
        agents.clone(),
        Rc::new(workflows),
        Rc::new(templates),
        Rc::new(Acp),
    );
    engine.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(path("repo"))));
    let orchestrator = Orchestrator::new(engine);
    let assets = GenerationAssets {
        workflows: definitions,
        templates: prompts.to_vec(),
        agents: Some(agents),
        runtime_fingerprint: Some("scripted agents".to_owned()),
        ..Default::default()
    };
    let generations = generations_of(&orchestrator, &config, assets).await;

    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let audit = Rc::<MemoryAuditSink>::default();
    let engine_source = EngineSource::new(orchestrator.clone());
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let config = ConfigModel::new(ConfigModelOptions {
        config_dir: dir.path().to_str().unwrap().to_owned(),
        generations: None,
        config_file: None,
        permissions_file: None,
        clock: None,
    });
    let source = EvalsSource {
        orchestrator: orchestrator.clone(),
        generations,
        journal: Rc::new(JsonlExperimentJournal::new(&path("store"), Default::default())),
        config_dir: dir.path().to_str().unwrap().to_owned(),
        pick_up: true,
        judge: Rc::new(|_| unreachable!("nobody is judged here")),
        patterns: None,
        tick_ms: None,
    };
    let mut sources = MethodSources::new("test", vec![DaemonCapability::RunsRead]);
    sources.source = Some(engine_source.clone());
    sources.config = Some(config.clone());
    sources.control = (!options.read_only).then(|| {
        Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: orchestrator.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        }))
    });
    sources.reads = Some(reads);
    let ownership = OwnershipStore::open(dir.join("ownership.json")).unwrap();
    let auth = DaemonAuthOptions::Token(TokenAuthOptions {
        audit: Some(audit.clone()),
        ..TokenAuthOptions::new(credentials.clone(), ownership, engine_source)
    });
    let mut daemon = DaemonOptions::new(sources, auth);
    daemon.evals = Some(source.clone());
    let daemon = start_daemon(daemon).await.unwrap();
    World {
        dir,
        credentials,
        audit,
        orchestrator,
        source,
        config,
        daemon,
    }
}

impl World {
    async fn close(&self) {
        self.daemon.stop_evals().await;
        self.daemon.close().await.unwrap();
    }

    async fn issue(&self, preset: PresetName) -> Caller<'_> {
        let token = issue(&self.credentials, "p", preset).await.token;
        Caller { w: self, token }
    }

    async fn owner(&self) -> Caller<'_> {
        self.issue(PresetName::Owner).await
    }

    fn path(&self, file: &str) -> PathBuf {
        self.dir.join("evals").join(file)
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.path(file), text).unwrap();
    }

    fn text(&self, file: &str) -> String {
        fs::read_to_string(self.path(file)).unwrap()
    }

    fn files(&self) -> Vec<String> {
        names(&self.dir.join("evals"))
    }

    fn audited(&self) -> String {
        stringify(&to_value(&*self.audit.records.borrow()))
    }
}

fn names(folder: &std::path::Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

struct Caller<'a> {
    w: &'a World,
    token: String,
}

impl Caller<'_> {
    async fn call(&self, method: &str, params: Json) -> Json {
        rpc_as(&self.w.daemon, &self.token, &request(1, method, params)).await
    }

    /// An answer as the schema the wire promises parses it.
    async fn read(&self, method: &str, params: Json) -> Json {
        let answer = self.call(method, params).await;
        assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
        let schema = match method {
            "evals.suites.get" => &EVALS_SUITES_GET_RESULT_SCHEMA,
            "evals.suites.choices" => &EVALS_SUITES_CHOICES_RESULT_SCHEMA,
            "evals.suites.check" => &EVALS_SUITES_CHECK_RESULT_SCHEMA,
            "evals.suites.save" => &EVALS_SUITES_SAVE_RESULT_SCHEMA,
            _ => &EVALS_CASES_FROM_RUN_RESULT_SCHEMA,
        };
        schema.parse(&answer["result"]).unwrap()
    }

    async fn get(&self, file: &str) -> Json {
        self.read("evals.suites.get", json!({ "file": file })).await
    }

    async fn save(&self, file: &str, revision: &Json, document: &Json) -> Json {
        self.call("evals.suites.save", saving(file, revision, document)).await
    }

    async fn saved(&self, file: &str, revision: &Json, document: &Json) -> Json {
        self.read("evals.suites.save", saving(file, revision, document)).await
    }
}

fn saving(file: &str, revision: &Json, document: &Json) -> Json {
    json!({ "file": file, "expectedRevision": revision, "document": document })
}

#[track_caller]
fn refused(answer: &Json, code: &str) {
    assert_eq!(answer["error"]["code"], json!(code), "{answer}");
}

const NEW: Json = Json::Null;
const HAND: &str = "# Written by hand.
id: hand
cases:
  - vars: { name: Ada } # first
    id: ada
target: { workflow: greets }
graders: [{ id: ended, type: outcome }]
answers: { ask: ok }
";

fn with(mut document: Json, more: Json) -> Json {
    for (key, value) in more.as_object().unwrap() {
        document[key.as_str()] = value.clone();
    }
    document
}

fn suite(id: &str, more: Json) -> Json {
    let suite = json!({
        "id": id,
        "target": { "workflow": "greets" },
        "cases": [{ "id": "a", "vars": { "name": "Ada" } }],
        "graders": [{ "id": "ended", "type": "outcome" }],
        "answers": { "ask": "ok" },
    });
    with(suite, more)
}

fn plain(id: &str) -> Json {
    suite(id, json!({}))
}

/// `test` over a daemon that is closed after it.
fn over<F: Future<Output = ()>>(test: impl FnOnce(Rc<World>) -> F) {
    let _on = on();
    run(async {
        let w = Rc::new(setup().await);
        test(w.clone()).await;
        w.close().await;
    });
}

mod get_and_save {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn changes_a_hand_written_suite_and_keeps_its_comments_and_order() {
        over(async |w| {
            let owner = w.owner().await;
            w.write("hand.yaml", HAND);
            let got = owner.get("hand.yaml").await;
            // As written: no default is filled in.
            let keys: Vec<&String> = got["document"].as_object().unwrap().keys().collect();
            assert_eq!(keys, ["id", "cases", "target", "graders", "answers"]);
            let document = with(got["document"].clone(), json!({ "repeats": 5 }));
            let saved = owner.saved("hand.yaml", &got["revision"], &document).await;
            assert_eq!(w.text("hand.yaml"), format!("{HAND}repeats: 5\n"));
            assert_eq!(saved["document"], document);
            assert_includes(
                &saved["view"],
                json!({ "suite": { "id": "hand", "trials": 5 }, "problems": [] }),
            );
            let told = w.audit.records.borrow().iter().any(|record| {
                record.operation.as_deref() == Some("evals.suites.save")
                    && stringify(&to_value(record)).contains("hand.yaml")
            });
            assert!(told, "{}", w.audited());
            // What it answers is what the next save is made against.
            owner.saved("hand.yaml", &saved["revision"], &got["document"]).await;
            assert_eq!(w.text("hand.yaml"), HAND);
        });
    }

    #[test]
    fn opens_checks_and_saves_a_suite_that_tests_a_prompt_and_says_which_values_a_case_lacks() {
        over(async |w| {
            let owner = w.owner().await;
            let text = "id: words # by hand
target: { template: reply, agent: { role: builder } }
variants:
  - { id: now }
  - { id: strict, overrides: { templatePack: strict } } # the other pack
cases:
  - { id: late, vars: { question: 40 days? } }
  - { id: empty } # nothing given yet
graders:
  - { id: limit, type: text, artifact: result, contains: 30 days }
";
            w.write("words.yaml", text);
            let got = owner.get("words.yaml").await;
            let check = async |document: &Json| {
                let params = json!({ "file": "words.yaml", "document": document });
                owner.read("evals.suites.check", params).await
            };
            let before = check(&got["document"]).await;
            assert_includes(&before, json!({ "savable": true, "workflows": [], "warnings": [] }));
            let problems = before["problems"].as_array().unwrap().iter();
            let paths: BTreeSet<&str> = problems.map(|problem| problem["path"].as_str().unwrap()).collect();
            assert_eq!(paths, BTreeSet::from(["cases.1.vars.question"]));

            let mut filled = got["document"].clone();
            filled["cases"][1] = json!({ "id": "empty", "vars": { "question": "A gift?" } });
            assert_eq!(check(&filled).await["problems"], json!([]));
            let saved = owner.saved("words.yaml", &got["revision"], &filled).await;
            assert_eq!(saved["view"]["problems"], json!([]));
            // One line of the file changed, and it kept its comment.
            let now = w.text("words.yaml");
            let (was, now): (Vec<&str>, Vec<&str>) = (text.split('\n').collect(), now.split('\n').collect());
            assert_eq!(now.len(), was.len());
            let changed: Vec<&&str> = now
                .iter()
                .zip(&was)
                .filter(|(now, was)| now != was)
                .map(|both| both.0)
                .collect();
            let [line] = changed[..] else { panic!("{changed:?}") };
            assert!(
                line.contains("A gift?") && line.ends_with(" # nothing given yet"),
                "{line}"
            );
            assert_eq!(saved["document"], filled);
        });
    }

    #[test]
    fn refuses_to_overwrite_someone_elses_change_or_a_file_that_is_there_already() {
        over(async |w| {
            let owner = w.owner().await;
            w.write("hand.yaml", HAND);
            let got = owner.get("hand.yaml").await;
            let changed = format!("{HAND}repeats: 9\n");
            w.write("hand.yaml", &changed);
            let document = with(got["document"].clone(), json!({ "repeats": 2 }));
            let save = async || owner.save("hand.yaml", &got["revision"], &document).await;
            refused(&save().await, "REVISION_STALE");
            refused(&owner.save("hand.yaml", &NEW, &plain("hand")).await, "EVAL_INVALID");
            // The same id under another extension would stop both.
            let twin = owner.save("hand.yml", &NEW, &plain("hand")).await;
            let message = twin["error"]["message"].as_str().unwrap();
            assert!(message.contains("already used by hand.yaml"), "{message}");
            assert_eq!(w.text("hand.yaml"), changed);
            fs::remove_file(w.path("hand.yaml")).unwrap();
            refused(&save().await, "REVISION_STALE");
            assert_eq!(w.files(), Vec::<String>::new());
        });
    }

    #[test]
    fn never_replaces_a_file_with_a_new_suite_whatever_id_it_is_sent_with() {
        over(async |w| {
            w.write("hand.yaml", HAND);
            let owner = w.owner().await;
            for (file, id) in [
                ("hand.yaml", "other-unused-id"),
                ("hand.yaml", "hand"),
                // A new file, which is named after its id too.
                ("new.yaml", "other-unused-id"),
            ] {
                let answer = owner.save(file, &NEW, &plain(id)).await;
                let id_taken = json!({ "code": "EVAL_INVALID", "details": { "reason": "id" } });
                assert_includes(&answer["error"], id_taken);
            }
            assert_eq!(w.text("hand.yaml"), HAND);
            assert_eq!(w.files(), ["hand.yaml"]);
        });
    }

    #[test]
    fn does_not_let_a_caller_who_sees_one_workflow_replace_anothers_suite_or_read_of_it() {
        over(async |w| {
            w.write("hand.yaml", HAND);
            // No credential limited to a workflow can hold `config.write` today, so this one is limited right
            // after it has shown that it may write: by its fourth look, at the workflows.
            let narrow = Principal {
                scope: ResourceScope {
                    workflows: Grant::Only(vec!["quick".to_owned()]),
                    ..local_principal().scope
                },
                ..local_principal()
            };
            let meta = RequestMeta::of(AuditTransport::Socket);
            let bound = bind_principal(&MethodContext::default(), local_principal(), meta);
            let caller = || {
                let (narrow, looks) = (narrow.clone(), Cell::new(0));
                let current = move |_: &_| {
                    looks.set(looks.get() + 1);
                    Some(if looks.get() < 4 {
                        local_principal()
                    } else {
                        narrow.clone()
                    })
                };
                EvalsCaller::of(&bound, Rc::new(current)).unwrap()
            };
            let host = EvalsHost {
                writable: false,
                current: Rc::new(|_| None),
                attribute_run: Rc::new(|_, _| unreachable!("nothing is run here")),
                admission_closed: Rc::new(|| Ok(false)),
            };
            let evals = EvalsService::new(w.source.clone(), host);
            let suites = EvalSuitesService::new(&w.source, evals, w.config.clone());
            for id in ["other-unused-id", "hand"] {
                let document = suite(id, json!({ "target": { "workflow": "quick" }, "answers": {} }));
                let params = from_value(saving("hand.yaml", &NEW, &document)).unwrap();
                let caller = caller();
                let error = suites.save(params, &caller).await.unwrap_err();
                assert!(!caller.reads(&Some(vec!["greets".to_owned()]), None).unwrap());
                let shown = json!([error.code().as_str(), error.message(), error.details()]);
                assert_eq!(shown[0], json!("EVAL_INVALID"), "{shown}");
                assert_eq!(shown[2]["reason"], json!("id"));
                let shown = stringify(&shown);
                assert!(!shown.contains("greets") && !shown.contains("sha256"), "{shown}");
            }
            assert_eq!(w.text("hand.yaml"), HAND);
            assert_eq!(w.files(), ["hand.yaml"]);
        });
    }

    #[test]
    fn makes_a_json_suite_again_as_json_when_its_file_has_gone() {
        over(async |w| {
            let owner = w.owner().await;
            w.write("hand.json", &stringify(&plain("hand")));
            let got = owner.get("hand.json").await;
            let document = with(got["document"].clone(), json!({ "repeats": 5 }));
            fs::remove_file(w.path("hand.json")).unwrap();
            refused(
                &owner.save("hand.json", &got["revision"], &document).await,
                "REVISION_STALE",
            );
            let saved = owner.saved("hand.json", &NEW, &document).await;
            assert_eq!(saved["document"], document);
            assert_eq!(orrery_js::json::parse(&w.text("hand.json")).unwrap(), document);
            let again = json!({ "file": "hand.json", "revision": saved["revision"], "document": document });
            assert_eq!(owner.get("hand.json").await, again);
        });
    }

    #[test]
    fn makes_the_folder_with_the_first_suite_and_leaves_nothing_else_behind() {
        let _on = on();
        run(async {
            let w = setup_with(Options {
                read_only: false,
                folder: false,
            })
            .await;
            let owner = w.owner().await;
            owner.saved("new.yaml", &NEW, &plain("new")).await;
            assert_eq!(w.files(), ["new.yaml"]);
            let listed = owner.call("evals.suites.list", json!({})).await;
            let only = json!({ "suites": [{ "file": "new.yaml", "problems": [] }] });
            assert_includes(&listed["result"], only);
            w.close().await;
        });
    }

    #[test]
    fn lets_one_of_several_people_who_save_at_once_win_and_tells_the_others() {
        over(async |w| {
            let owner = w.owner().await;
            w.write("hand.yaml", HAND);
            let got = owner.get("hand.yaml").await;
            let documents = [2, 3, 4].map(|repeats| with(got["document"].clone(), json!({ "repeats": repeats })));
            let save = |document| owner.save("hand.yaml", &got["revision"], document);
            let [a, b, c] = documents.each_ref().map(save);
            let answers: [Json; 3] = tokio::join!(a, b, c).into();
            let codes = answers.iter().filter_map(|answer| answer["error"]["code"].as_str());
            assert_eq!(codes.collect::<Vec<_>>(), ["REVISION_STALE", "REVISION_STALE"]);
        });
    }

    #[test]
    fn saves_a_suite_that_cannot_run_yet_and_not_one_that_is_no_suite() {
        over(async |w| {
            let owner = w.owner().await;
            let half = suite("half", json!({ "target": { "workflow": "gone" } }));
            let saved = owner.saved("half.yaml", &NEW, &half).await;
            assert_includes(
                &saved,
                json!({ "view": { "problems": [{ "path": "target.workflow" }] } }),
            );
            let none = owner.save("x.yaml", &NEW, &json!({ "id": "x" })).await;
            let format = json!({ "code": "EVAL_INVALID", "details": { "reason": "format" } });
            assert_includes(&none["error"], format);
            assert_eq!(w.files(), ["half.yaml"]);
        });
    }

    #[test]
    fn never_writes_or_shows_a_protected_value() {
        over(async |w| {
            let owner = w.owner().await;
            let cases = json!({ "cases": [{ "id": "a", "vars": { "name": "Ada", "token": SECRET } }] });
            let refused = owner.save("p.yaml", &NEW, &suite("p", cases.clone())).await;
            let protected = json!({ "reason": "protected", "issues": [{ "path": "cases.0.vars.token" }] });
            assert_includes(&refused["error"]["details"], protected);
            assert_eq!(w.files(), Vec::<String>::new());
            w.write("q.yaml", &stringify(&suite("q", cases.clone())));
            let get = async |file: &str| owner.call("evals.suites.get", json!({ "file": file })).await;
            let shown = get("q.yaml").await;
            assert_eq!(shown["error"]["details"]["reason"], json!("protected"));
            w.write("broken.yaml", &format!("id: [{SECRET}"));
            let broken = get("broken.yaml").await;
            assert_eq!(broken["error"]["details"]["reason"], json!("unreadable"));
            let checked = json!({ "document": suite("p", cases) });
            let checked = owner.call("evals.suites.check", checked).await;
            let all = format!("{refused}{shown}{broken}{checked}{}", w.audited());
            assert!(!all.contains(SECRET), "{all}");
        });
    }

    #[test]
    fn stays_in_the_folder() {
        over(async |w| {
            let owner = w.owner().await;
            for file in ["../x.yaml", "a/b.yaml", ".x.yaml", "x.txt", "..\\x.yaml", ""] {
                let answer = owner.call("evals.suites.get", json!({ "file": file })).await;
                assert_eq!(answer["ok"], json!(false), "{file}");
            }
        });
    }

    /// The rest of the test above. A link takes a right that not every account on Windows has.
    #[cfg(unix)]
    #[test]
    fn follows_no_link() {
        use std::os::unix::fs::symlink;

        over(async |w| {
            let owner = w.owner().await;
            let outside = HAND.replace("id: hand", "id: link");
            fs::write(w.dir.join("outside.yaml"), outside).unwrap();
            symlink(w.dir.join("outside.yaml"), w.path("link.yaml")).unwrap();
            let linked = owner.call("evals.suites.get", json!({ "file": "link.yaml" })).await;
            assert_eq!(linked["error"]["details"]["reason"], json!("file"));
            fs::remove_dir_all(w.dir.join("evals")).unwrap();
            fs::create_dir(w.dir.join("elsewhere")).unwrap();
            symlink(w.dir.join("elsewhere"), w.dir.join("evals")).unwrap();
            let saved = owner.save("new.yaml", &NEW, &plain("new")).await;
            assert_eq!(saved["error"]["details"]["reason"], json!("folder"));
            assert_eq!(names(&w.dir.join("elsewhere")), Vec::<String>::new());
        });
    }
}

mod check_and_choices {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn says_what_is_missing_in_a_draft_where_and_what_its_workflow_offers() {
        over(async |w| {
            let owner = w.owner().await;
            let draft = json!({
                "id": "new",
                "target": { "workflow": "greets" },
                "cases": [{ "id": "" }],
                "graders": [{ "id": "t", "type": "text" }],
            });
            let answer = owner.read("evals.suites.check", json!({ "document": draft })).await;
            assert_eq!(answer["savable"], json!(false));
            for path in ["cases.0.id", "graders.0.artifact"] {
                let needed = json!({ "path": path, "message": "is needed" });
                assert!(answer["problems"].as_array().unwrap().contains(&needed), "{answer}");
            }
            let questions = json!([{ "nodeId": "ask", "options": ["ok", "no"] }]);
            let offered = json!([{ "id": "greets", "version": "2", "versions": ["2"], "questions": questions }]);
            assert_includes(&answer["workflows"], offered);
            let token = &answer["workflows"][0]["inputSchema"]["fields"]["token"];
            assert_eq!(token, &json!({ "type": "string", "sensitive": true }));
        });
    }

    #[test]
    fn finds_what_a_whole_suite_would_be_refused_for_and_a_taken_id() {
        over(async |w| {
            let owner = w.owner().await;
            w.write("hand.yaml", HAND);
            let document = suite("hand", json!({ "cases": [{ "id": "a" }] }));
            let answer = owner.read("evals.suites.check", json!({ "document": document })).await;
            let both = json!([{ "path": "id" }, { "path": "cases.0.vars.name" }]);
            assert_includes(&answer, json!({ "savable": false, "problems": both }));
            let own = json!({ "document": document, "file": "hand.yaml" });
            let own = owner.read("evals.suites.check", own).await;
            let one = json!([{ "path": "cases.0.vars.name" }]);
            assert_includes(&own, json!({ "savable": true, "canCompare": false, "problems": one }));
        });
    }

    #[test]
    fn names_what_a_suite_can_use() {
        over(async |w| {
            let choices = w.owner().await.read("evals.suites.choices", json!({})).await;
            let expected = json!({
                "workflows": [{ "id": "greets", "name": "Greets" }, { "id": "quick", "name": "Quick" }],
                "templates": ["reply"],
                "packs": ["strict"],
                "agents": [{ "id": "first", "model": "small-1" }],
                "roles": ["builder", "critic"],
            });
            assert_eq!(choices, expected);
        });
    }
}

#[test]
fn makes_a_case_of_a_finished_run_apart_from_the_drafts_own() {
    over(async |w| {
        let owner = w.owner().await;
        let start = StartRunOptions {
            workflow_id: Some("quick".to_owned()),
            vars: json!({ "name": "Ada" }).as_object().cloned(),
            ..StartRunOptions::default()
        };
        let run_id = w.orchestrator.start_run(start, None).await.unwrap();
        w.orchestrator.run(&run_id).await.unwrap();
        let id = format!("run-{}", run_id[run_id.len() - 6..].to_lowercase());
        let document = json!({ "cases": [{ "id": id }], "graders": [] });
        let params = json!({ "runId": run_id, "document": document });
        let made = owner.read("evals.cases.fromRun", params).await;
        let expected = json!({
            "case": { "id": format!("{id}-2"), "vars": { "name": "Ada" }, "graders": [{ "type": "outcome" }] },
            "workflow": { "id": "quick", "version": "1" },
            "missing": [],
        });
        assert_includes(&made, expected);
        let none = owner.call("evals.cases.fromRun", json!({ "runId": "run_none" })).await;
        assert_eq!(none["ok"], json!(false));
    });
}

mod who_may_write_a_suite {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn is_a_person_with_the_configurations_own_permission_for_workflows_they_may_see() {
        over(async |w| {
            w.write("hand.yaml", HAND);
            for preset in [PresetName::Viewer, PresetName::Client] {
                let caller = w.issue(preset).await;
                for (method, params) in [
                    ("evals.suites.get", json!({ "file": "hand.yaml" })),
                    ("evals.suites.choices", json!({})),
                    ("evals.suites.check", json!({ "document": plain("n") })),
                    ("evals.suites.save", saving("n.yaml", &NEW, &plain("n"))),
                ] {
                    refused(&caller.call(method, params).await, "AUTH_FORBIDDEN");
                }
            }
            assert_eq!(w.files(), ["hand.yaml"]);
        });
    }

    #[test]
    fn is_nobody_on_a_daemon_that_only_reads_and_the_methods_are_listed_where_they_work() {
        let _on = on();
        run(async {
            for (read_only, expected) in [(true, &[][..]), (false, EVALS_EDIT_METHODS)] {
                let w = setup_with(Options {
                    read_only,
                    folder: true,
                })
                .await;
                let hello = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
                let hello = w.owner().await.call("hello", hello).await;
                let methods = hello["result"]["methods"].as_array().unwrap().iter();
                let methods = methods.map(|method| method.as_str().unwrap());
                let listed: BTreeSet<&str> = methods.filter(|method| EVALS_EDIT_METHODS.contains(method)).collect();
                assert_eq!(listed, expected.iter().copied().collect());
                w.close().await;
            }
        });
    }
}
