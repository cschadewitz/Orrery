//! Secret references in a run (#336): the session factory is given the secrets catalog, and a value that
//! a session read never reaches the run's events, its stored inputs, its artifacts or its log. From
//! packages/engine/test/secrets-336.test.ts.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, LogLevel, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, PromptInput, SecretUse};
use orrery_core::template::deliverables::parse_deliverables_block;
use orrery_core::util::hash::sha256;
use orrery_engine::orchestrator::{OrchestratorOptions, SecretUseCheck};
use orrery_js::json::{stringify, to_value};
use orrery_model::{OrreryEventPayload, Request, RequestSource, RequestSourceManual, RunStatus};
use orrery_plan::{EnsurePlanInput, system_origin};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{ArtifactQuery, Stores, file_stores};
use orrery_testkit::{FakeSession, Lines, TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::{agents_with_secrets, assert_completed, end_turn};
use crate::support::{Engine, starting, workflow};

const VALUE: &str = "ghp_value-that-must-not-be-written-0123";

const PARENT: &str = r#"
id: parent
name: Parent
start: s
nodes:
  s: { type: start }
  inner:
    type: loop
    mode: until
    condition: 'true'
    maxIterations: 1
    body:
      graph:
        start: a
        nodes:
          a: { type: start }
          work: { type: agent, agent: { role: coder }, prompt: "do it" }
          z: { type: end }
        edges: [{ from: a, to: work }, { from: work, to: z }]
  e: { type: end }
edges: [{ from: s, to: inner }, { from: inner, to: e }]
"#;

const SINGLE: &str = r#"
id: single
name: Single
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

const PRODUCING: &str = r#"
id: producing
name: Producing
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { role: coder }
    prompt: "do it"
    produces: [{ kind: report, name: report, path: report.md }]
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

/// What the factory was asked to open: the secrets catalog and the agent's environment.
type Given = Rc<RefCell<Vec<(Json, Json)>>>;

/// Does what `open_acp_session` does: asks the use check, then reads the reference on the host. Its agent
/// writes its credential into a deliverable (`deliver`), or echoes it into an error.
struct Reading {
    deliver: Option<String>,
    given: Given,
}

#[async_trait(?Send)]
impl SessionFactory for Reading {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let given = (to_value(&options.secrets), to_value(&options.agent.env));
        self.given.borrow_mut().push(given);
        let authorize = options.authorize_secret_use.expect("a use check");
        authorize(vec![SecretUse {
            secret: "token".to_owned(),
            provider: "env".to_owned(),
            host_id: options.host.id().to_owned(),
            host_binding: "h1:local".to_owned(),
            agent_id: options.agent.id.clone(),
            purpose: None,
            destination: None,
            source_binding: None,
        }])
        .await?;
        options.on_secret_values.expect("a redactor")(&[VALUE.to_owned()]);
        let logger = options.logger.expect("a logger");
        logger.log(LogLevel::Info, &format!("agent started with {VALUE}"), json!({}));

        let mut session = FakeSession::new("sess_1", &options.agent.id);
        session.cwd = options.cwd;
        let deliver = self.deliver.clone();
        session.on_prompt = Some(Box::new(move |input, _| {
            let deliver = deliver.clone();
            Box::pin(async move {
                let Some(body) = deliver else {
                    return Err(OrreryError::plain(format!("upstream rejected token {VALUE} (401)")));
                };
                let PromptInput::Text(prompt) = input else {
                    panic!("a prompt of blocks")
                };
                let path = parse_deliverables_block(&prompt)?.remove(0).path;
                std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
                std::fs::write(path, body).unwrap();
                end_turn()
            })
        }));
        Ok(Rc::new(session))
    }
}

struct Lab {
    engine: Engine,
    lines: Rc<Lines>,
    given: Given,
}

fn allow() -> Option<SecretUseCheck> {
    Some(Rc::new(|_, _| Box::pin(async { Ok(()) })))
}

fn setup(
    source: &str,
    secret_use: Option<SecretUseCheck>,
    deliver: Option<&str>,
    change: impl FnOnce(&mut OrchestratorOptions),
) -> Lab {
    let (lines, given) = (Lines::new(), Given::default());
    let engine = Engine::with([workflow(source)], |options| {
        options.agents = agents_with_secrets(
            json!([{
                "id": "claude",
                "command": "unused",
                "roles": ["coder"],
                "env": { "TOKEN": { "secret": "token" } },
            }]),
            json!({ "token": { "host": "local", "provider": "env", "name": "ORRERY_TOKEN" } }),
        );
        options.logger = Some(lines.clone());
        options.secret_use = secret_use;
        options.session_factory = Rc::new(Reading {
            deliver: deliver.map(str::to_owned),
            given: given.clone(),
        });
        change(options);
    });
    Lab { engine, lines, given }
}

/// Everything the stores hold of these runs.
async fn everything(stores: &Stores, run_ids: &[&str]) -> String {
    let mut out = Vec::new();
    for id in run_ids {
        out.push(to_value(&stores.events.read(id).await.unwrap()));
        out.push(to_value(&stores.execution.get_inputs(id).await.unwrap()));
        out.push(to_value(&stores.artifacts.list(of(id)).await.unwrap()));
    }
    stringify(&out)
}

/// The artifacts of a run.
fn of(run_id: &str) -> ArtifactQuery {
    ArtifactQuery {
        run_id: Some(run_id.to_owned()),
        ..ArtifactQuery::default()
    }
}

impl Lab {
    #[track_caller]
    fn assert_kept(&self, written: &str) {
        assert!(!written.contains(VALUE), "{written}");
        let lines = format!("{:?}", self.lines.all());
        assert!(!lines.contains(VALUE), "{lines}");
    }
}

#[test]
fn the_factory_gets_the_catalog_and_the_value_stays_out_of_events_inputs_and_logs() {
    local(async {
        let lab = setup(SINGLE, allow(), None, |_| {});
        let run = lab.engine.start_and_run("single", json!({})).await.run;
        assert_eq!(run.status, RunStatus::Failed);
        // The reference reaches the factory as a reference: resolving it is the host's job.
        let catalog = json!({ "token": { "host": "local", "provider": "env", "name": "ORRERY_TOKEN" } });
        assert_eq!(
            *lab.given.borrow(),
            [(catalog, json!({ "TOKEN": { "secret": "token" } }))]
        );
        let written = everything(lab.engine.orchestrator.stores(), &[&run.id]).await;
        lab.assert_kept(&written);
        assert!(
            written.contains("upstream rejected token [REDACTED] (401)"),
            "{written}"
        );
    });
}

#[test]
fn the_value_of_a_child_run_stays_out_of_its_parents_log_too() {
    local(async {
        let lab = setup(PARENT, allow(), None, |_| {});
        let run = lab.engine.start_and_run("parent", json!({})).await.run;
        assert_eq!(run.status, RunStatus::Failed);
        let stores = lab.engine.orchestrator.stores();
        let events = stores.events.read(&run.id).await.unwrap();
        let children: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                OrreryEventPayload::ChildSpawned(spawned) => Some(spawned.child_run_id.as_str()),
                _ => None,
            })
            .collect();
        let [child] = children[..] else { panic!("{children:?}") };
        lab.assert_kept(&everything(stores, &[&run.id, child]).await);
    });
}

#[test]
fn an_artifact_the_agent_wrote_is_stored_with_the_value_already_replaced() {
    local(async {
        let dir = TempWorkspace::new();
        let (store_dir, work) = (dir.join("store"), dir.join("work"));
        std::fs::create_dir(&work).unwrap();
        let store_dir = store_dir.to_str().unwrap();
        let body = format!(
            "---\nstatus: done\ntoken: {VALUE}\nrisks:\n  - {{ key: leak, title: \"Leaks {VALUE}\" }}\n---\n\
             Used {VALUE} to call the API – done.\n"
        );
        let lab = setup(PRODUCING, allow(), Some(&body), |options| {
            options.stores = file_stores(store_dir, None, None).unwrap();
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(work.to_str().unwrap())));
        });
        let orchestrator = &lab.engine.orchestrator;
        let request = Request::new(
            "req_1".to_owned(),
            "Call the API".to_owned(),
            String::new(),
            RequestSource::Manual(RequestSourceManual {}),
            "t".to_owned(),
            "t".to_owned(),
        );
        orchestrator.stores().requests.put(request).await.unwrap();
        let input = EnsurePlanInput {
            key: Some("main".to_owned()),
            request_id: Some("req_1".to_owned()),
            ..EnsurePlanInput::default()
        };
        let plan = orchestrator.plan.ensure_plan(input, &system_origin()).await.unwrap();
        let mut options = starting("producing", json!({}));
        options.request_id = Some("req_1".to_owned());
        let run_id = orchestrator.start_run(options, None).await.unwrap();
        let state = orchestrator.run(&run_id).await.unwrap();
        assert_completed(&state);

        let expected = body.replace(VALUE, "[REDACTED]");
        let artifacts = orchestrator.stores().artifacts.list(of(&run_id)).await.unwrap();
        let [artifact] = &artifacts[..] else {
            panic!("{artifacts:?}")
        };
        assert_eq!(artifact.size, i64::try_from(expected.len()).unwrap());
        assert_eq!(artifact.content_hash, sha256(&expected));
        // Structured data is extracted from the stored text, so it never disagrees with it (in YAML
        // front matter the unquoted placeholder reads as a list of one).
        assert_includes(&artifact.data, json!({ "status": "done", "token": ["REDACTED"] }));
        let content = orchestrator.stores().artifacts.content(&artifact.id).await.unwrap();
        assert_eq!(content, expected);

        // Planning takes the artifact as stored, so nothing it journals can carry the value.
        let risks = orchestrator.plan.snapshot(&plan.id).await.unwrap().risks;
        let titles: Vec<_> = risks.iter().map(|risk| risk.title.as_str()).collect();
        assert_eq!(titles, ["Leaks [REDACTED]"]);

        // A restarted daemon reads the same redacted bytes: nothing on disk ever held the value.
        let reopened = file_stores(store_dir, None, None).unwrap();
        let bytes = reopened.artifacts.bytes(&artifact.id).await.unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), expected);
        let files = files_under(Path::new(store_dir));
        assert!(!files.is_empty());
        for file in files {
            let held = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).contains(VALUE);
            assert!(!held, "{}", file.display());
        }
        lab.assert_kept(&everything(&reopened, &[&run_id]).await);
    });
}

fn files_under(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => files.extend(files_under(&path)),
            false => files.push(path),
        }
    }
    files
}

#[test]
fn a_launch_that_would_use_a_secret_is_refused_when_there_is_no_use_check() {
    local(async {
        let lab = setup(SINGLE, None, None, |_| {});
        let orchestrator = &lab.engine.orchestrator;
        let start = orchestrator.start_run(starting("single", json!({})), None);
        let refused = start.await.unwrap_err();
        assert!(refused.is(ErrorCode::ConfigInvalid));
        let details = json!({
            "nodeId": "work", "agentId": "claude", "secrets": ["token"], "reason": "unauthorized",
        });
        assert_includes(refused.details().unwrap(), details);
        assert_eq!(lab.given.borrow().len(), 0);
        assert_eq!(
            orchestrator.stores().events.list_runs().await.unwrap(),
            Vec::<String>::new()
        );
    });
}

#[test]
fn the_use_check_is_asked_at_every_open_and_a_denial_fails_the_step_before_anything_is_read() {
    local(async {
        let asked: Rc<RefCell<Vec<(String, Vec<SecretUse>)>>> = Rc::default();
        let asking = asked.clone();
        let deny: SecretUseCheck = Rc::new(move |run_id, uses| {
            asking.borrow_mut().push((run_id, uses));
            let denied = "use of secret 'token' is not granted to this run";
            Box::pin(async move { Err(OrreryError::new(ErrorCode::ConfigInvalid, denied)) })
        });
        let lab = setup(SINGLE, Some(deny), None, |_| {});
        let run = lab.engine.start_and_run("single", json!({})).await.run;
        assert_eq!(run.status, RunStatus::Failed);
        let token = SecretUse {
            secret: "token".to_owned(),
            provider: "env".to_owned(),
            host_id: "local".to_owned(),
            host_binding: "h1:local".to_owned(),
            agent_id: "claude".to_owned(),
            purpose: None,
            destination: None,
            source_binding: None,
        };
        assert_eq!(*asked.borrow(), [(run.id.clone(), vec![token])]);
        let written = everything(lab.engine.orchestrator.stores(), &[&run.id]).await;
        lab.assert_kept(&written);
        assert!(written.contains("is not granted to this run"), "{written}");
    });
}
