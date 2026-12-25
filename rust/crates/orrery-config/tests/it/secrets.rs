//! `secrets.list` and `secrets.check`, against the TypeScript's answers (rust/vectors/config/secrets.rec.mjs),
//! and that no value of a secret is in what they answer, wherever the value is.

use std::cell::RefCell;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::principal::{DeviceBinding, PermissionSet, PrincipalKind, SecretGrant, local_principal, unrestricted};
use orrery_auth::{Permission, Principal};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_config::secrets_model::{SecretsReadModel, SecretsSource};
use orrery_contracts::agents::host::{AgentHost, ExecStatus};
use orrery_contracts::agents::{
    AgentProcessHandle, AgentSpec, ExecOptions, ExecResult, HostFileSystem, SpawnAgentOptions,
};
use orrery_js::json as js;
use orrery_model::{HOST_SPEC_SCHEMA, HostSpec, SECRETS_CONFIG_SCHEMA, SecretDefinition, SecretsConfig};
use orrery_testkit::{local, settle};
use orrery_vectors::{Answer, load};
use pretty_assertions::assert_eq;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;
use tokio::task::spawn_local;

fn read<T: DeserializeOwned>(value: &Json) -> T {
    js::from_value(value.clone()).unwrap_or_else(|e| panic!("{e}: {value}"))
}

/// The host, its command and the milliseconds it was given.
type Ran = Rc<RefCell<Vec<(String, String, i64)>>>;

/// What a remote shell does with a command.
enum Shell {
    /// Answers these in turn, and the last for the rest; `"throws"` is a connection that fails.
    Scripted(RefCell<Vec<Json>>),
    /// Runs it in this shell, traced, after the prefix. What was printed is kept.
    Real {
        program: String,
        prefix: Rc<RefCell<String>>,
        printed: Rc<RefCell<Vec<u8>>>,
    },
}

struct Host {
    spec: HostSpec,
    shell: Option<Shell>,
    ran: Ran,
    /// A command answers once there is a permit here, and leaves it for the others.
    gate: Rc<Semaphore>,
}

#[async_trait(?Send)]
impl AgentHost for Host {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        panic!("a check opens no file through a host")
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        panic!("a check starts no agent")
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        panic!("a check never runs a command whose output is collected")
    }
    fn exec_status(&self) -> Option<&dyn ExecStatus> {
        self.shell.is_some().then_some(self)
    }
    fn join_path(&self, _: &[&str]) -> String {
        panic!("a check joins no path")
    }
}

fn next(answers: &mut Vec<Json>) -> Json {
    if answers.len() > 1 {
        answers.remove(0)
    } else {
        answers[0].clone()
    }
}

#[async_trait(?Send)]
impl ExecStatus for Host {
    async fn exec_status(&self, command: &str, timeout_ms: i64) -> Result<Option<i32>> {
        let ran = (self.spec.id().to_owned(), command.to_owned(), timeout_ms);
        self.ran.borrow_mut().push(ran);
        match self.shell.as_ref().unwrap() {
            Shell::Scripted(answers) => {
                let answer = next(&mut answers.borrow_mut());
                drop(self.gate.acquire().await);
                if answer == "throws" {
                    return Err(OrreryError::new(ErrorCode::Internal, "connection refused"));
                }
                Ok(answer.as_i64().map(|code| code as i32))
            }
            Shell::Real {
                program,
                prefix,
                printed,
            } => {
                let mut run = Command::new(program);
                run.args(["-x", "-c", &format!("{}{command}", prefix.borrow())]);
                run.env_clear().env("PATH", std::env::var_os("PATH").unwrap());
                let run = run.env("ORRERY_SET", VALUE).env("ORRERY_EMPTY", "").output().unwrap();
                printed.borrow_mut().extend([run.stdout, run.stderr].concat());
                Ok(run.status.code())
            }
        }
    }
}

struct Registry {
    secrets: SecretsConfig,
    hosts: IndexMap<String, Rc<Host>>,
}

impl SecretsSource for Registry {
    fn secrets(&self) -> IndexMap<String, SecretDefinition> {
        self.secrets.clone()
    }
    fn has_host(&self, id: &str) -> bool {
        self.hosts.contains_key(id)
    }
    fn host(&self, id: &str) -> Result<Rc<dyn AgentHost>> {
        Ok(self.hosts[id].clone())
    }
}

/// The model of a case: `<dir>` in a path is `dir`.
fn model(input: &Json, dir: &str, ran: &Ran, gate: &Rc<Semaphore>) -> Rc<SecretsReadModel> {
    let mut secrets: Json = input["secrets"].clone();
    for secret in secrets.as_object_mut().unwrap().values_mut() {
        if let Some(path) = secret.get("path").and_then(Json::as_str) {
            secret["path"] = json!(path.replacen("<dir>", dir, 1));
        }
    }
    let hosts = input["hosts"].as_array().unwrap().iter().map(|written| {
        let mut written = written.clone();
        let status = written.as_object_mut().unwrap().shift_remove("status");
        let spec: HostSpec = HOST_SPEC_SCHEMA.read(&written).unwrap();
        let answers = status.map(|status| RefCell::new(read(&status)));
        let host = Host {
            spec,
            shell: answers.map(Shell::Scripted),
            ran: ran.clone(),
            gate: gate.clone(),
        };
        (host.spec.id().to_owned(), Rc::new(host))
    });
    let registry = Rc::new(Registry {
        secrets: SECRETS_CONFIG_SCHEMA.read(&secrets).unwrap(),
        hosts: hosts.collect(),
    });
    let source = move || registry.clone() as Rc<dyn SecretsSource>;
    Rc::new(match input.get("limit").and_then(Json::as_u64) {
        Some(limit) => SecretsReadModel::with_limit(source, limit as usize),
        None => SecretsReadModel::new(source),
    })
}

fn holding(permissions: PermissionSet, secrets: Option<SecretGrant>) -> Principal {
    Principal {
        id: "ci-bot".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: None,
        permissions,
        scope: unrestricted(),
        secrets,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

fn everyone() -> Principal {
    holding([Permission::SecretsRead].into(), Some(SecretGrant::All))
}

fn principal(input: &Json) -> Principal {
    let permissions = match input.get("permissions") {
        Some(permissions) => read(permissions),
        None => [Permission::SecretsRead].into(),
    };
    let mut principal = holding(permissions, input.get("secrets").map(read));
    if let Some(scope) = input.get("scope") {
        principal.scope = read(scope);
    }
    if input.get("device").is_some() {
        principal.device = Some(read::<DeviceBinding>(
            &json!({ "enrollmentId": "enrollment-1", "audience": "mobile" }),
        ));
    }
    principal
}

fn open() -> Rc<Semaphore> {
    Rc::new(Semaphore::new(1))
}

/// Among them: a grant for a review's judge never shows a secret pinned for a feedback trigger, though it names
/// the same destination and source.
#[test]
fn a_list_shows_what_typescript_shows() {
    load("config/secrets.list").check_values(|case| {
        let input = js::parse(&case.input).unwrap();
        let model = model(&input, "", &Ran::default(), &open());
        let principal = principal(&input["principal"]);
        let mut answer = js::to_value(&model.list(&principal).unwrap());
        let ids = input["secrets"].as_object().unwrap().keys().map(String::as_str);
        let sees = ids.chain(["nope"]).filter(|id| model.sees(&principal, id).unwrap());
        answer["sees"] = sees.collect();
        Answer::Output(js::stringify(&answer))
    });
}

async fn check(model: Rc<SecretsReadModel>, principal: Principal, id: String) -> Json {
    match model.check(&principal, &id).await {
        Ok(result) => js::to_value(&result),
        Err(error) => json!({
            "refused": { "code": error.code(), "message": error.message(), "details": error.details() }
        }),
    }
}

fn fill(dir: &Path, files: &Json) {
    for (name, content) in files.as_object().into_iter().flatten() {
        let path = dir.join(name);
        match content {
            Json::Null => std::fs::create_dir(path).unwrap(),
            Json::String(text) => std::fs::write(path, text).unwrap(),
            link => std::os::unix::fs::symlink(link["link"].as_str().unwrap(), path).unwrap(),
        }
    }
}

#[test]
fn a_check_answers_and_asks_what_typescript_does() {
    load("config/secrets.check").check_values(|case| {
        let input = js::parse(&case.input).unwrap();
        let folder = tempfile::tempdir().unwrap();
        fill(folder.path(), &input["files"]);
        let dir = folder.path().to_str().unwrap();
        let (ran, together) = (Ran::default(), input.get("together").map(read::<Vec<String>>));
        let gate = Rc::new(Semaphore::new(usize::from(together.is_none())));
        let model = model(&input, dir, &ran, &gate);
        let principal = principal(&input["principal"]);
        let ids: Vec<String> = match input.get("ids") {
            Some(ids) => read(ids),
            None => input["secrets"].as_object().unwrap().keys().cloned().collect(),
        };
        let mut answer = local(async {
            let mut answer = json!({});
            if let Some(ids) = together {
                let started = ids.into_iter();
                let started = started.map(|id| spawn_local(check(model.clone(), principal.clone(), id)));
                let started: Vec<_> = started.collect();
                // Those with room are waiting for their host by now, and the others have been turned away.
                settle().await;
                answer["probes"] = json!(ran.borrow().len());
                gate.add_permits(1);
                let mut results = Vec::new();
                for check in started {
                    results.push(check.await.unwrap());
                }
                answer["together"] = Json::Array(results);
            }
            let mut answers = Vec::new();
            for id in ids {
                answers.push(json!([id, check(model.clone(), principal.clone(), id.clone()).await]));
            }
            answer["answers"] = Json::Array(answers);
            answer
        });
        let ran = ran.borrow();
        let ran = ran.iter();
        answer["ran"] = ran
            .map(|(host, command, ms)| json!([host, command.replace(dir, "<dir>"), ms]))
            .collect();
        Answer::Output(js::stringify(&answer))
    });
}

/// The owner on this machine sees every reference, with where its value is.
#[test]
fn the_local_principal_sees_everything() {
    let input = json!({
        "secrets": { "key": { "host": "box", "provider": "file", "path": "/etc/orrery/key" } },
        "hosts": [{ "id": "box", "type": "ssh", "host": "box.example" }],
    });
    let model = model(&input, "", &Ran::default(), &open());
    let shown = js::to_value(&model.list(&local_principal()).unwrap());
    let key = json!({ "id": "key", "host": "box", "provider": "file", "path": "/etc/orrery/key" });
    assert_eq!(shown, json!({ "secrets": [key] }));
    assert!(model.sees(&local_principal(), "key").unwrap());
}

const VALUE: &str = "probe-value-0123456789";
/// Set for the run of this program that has the variables below.
const CHILD: &str = "ORRERY_SECRETS_TEST_CHILD";

/// What a process can print about a variable's secret is what the next test looks at, so this one prints all
/// that a caller gets, and what each type says of itself. Only in a process of its own can a variable be set.
#[test]
fn child_prints_all_it_is_told_of_its_own_variables() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let dir = std::env::var("ORRERY_SECRETS_TEST_DIR").unwrap();
    let variable = |name: &str| json!({ "host": "local", "provider": "env", "name": name });
    let file = |name: &str| json!({ "host": "local", "provider": "file", "path": format!("{dir}/{name}") });
    let input = json!({
        "secrets": {
            "set": variable("ORRERY_SET"), "empty": variable("ORRERY_EMPTY"), "blank": variable("ORRERY_BLANK"),
            "bytes": variable("ORRERY_BYTES"), "unset": variable("ORRERY_UNSET"),
            "file": file("file"), "binary": file("binary"),
        },
        "hosts": [{ "id": "local", "type": "local" }],
    });
    let model = model(&input, "", &Ran::default(), &open());
    let mut principal = everyone();
    principal.permissions.insert(Permission::ConfigRead);
    println!("{principal:?} {:?}", model.list(&principal).unwrap());
    let reason = |id: &str| {
        let result = local(model.check(&principal, id));
        println!("{result:?}");
        let result = js::to_value(&result.unwrap());
        println!("{}", js::stringify(&result));
        assert_eq!(result["available"], result.get("reason").is_none());
        result.get("reason").cloned()
    };
    assert_eq!(reason("set"), None);
    // White space and bytes that are not text are a value too: whether it can be delivered is not asked here.
    assert_eq!(reason("blank"), None);
    assert_eq!(reason("bytes"), None);
    assert_eq!(reason("file"), None);
    assert_eq!(reason("binary"), None);
    assert_eq!(reason("empty"), Some(json!("missing")));
    assert_eq!(reason("unset"), Some(json!("missing")));
    let refused = local(model.check(&holding(principal.permissions.clone(), None), "set")).unwrap_err();
    println!("{refused} {refused:?} {:?}", refused.details());
}

#[test]
fn a_check_on_this_host_tells_no_value() {
    use std::os::unix::ffi::OsStrExt as _;
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("file"), VALUE).unwrap();
    let binary = [VALUE.as_bytes(), &[0, 0xff]].concat();
    std::fs::write(folder.path().join("binary"), &binary).unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "secrets::child_prints_all_it_is_told_of_its_own_variables",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("ORRERY_SECRETS_TEST_DIR", folder.path())
        .env("ORRERY_SET", VALUE)
        .env("ORRERY_EMPTY", "")
        .env("ORRERY_BLANK", " ")
        .env(
            "ORRERY_BYTES",
            std::ffi::OsStr::from_bytes(&[VALUE.as_bytes(), &[0xff]].concat()),
        )
        .env_remove("ORRERY_UNSET")
        .output()
        .unwrap();
    let printed = String::from_utf8_lossy(&[child.stdout, child.stderr].concat()).into_owned();
    assert!(child.status.success(), "the child failed");
    assert!(
        printed.contains("1 passed") && printed.contains("ORRERY_SET"),
        "{printed}"
    );
    assert!(!printed.contains("probe-value"), "a value was printed");
}

/// The probe in the shells there are, with tracing on, as a profile might leave it.
#[test]
fn a_probe_never_lets_a_value_leave_the_shell() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("it's a key"), VALUE).unwrap();
    std::fs::write(dir.path().join("empty"), "").unwrap();
    let mut found = 0;
    for program in ["sh", "bash", "dash"] {
        if !Command::new(program)
            .args(["-c", "true"])
            .status()
            .is_ok_and(|run| run.success())
        {
            continue;
        }
        found += 1;
        let variable = |name: &str| json!({ "host": "box", "provider": "env", "name": name });
        let file = |name: &str| json!({ "host": "box", "provider": "file", "path": dir.path().join(name) });
        let secrets: SecretsConfig = read(&json!({
            "set": variable("ORRERY_SET"), "empty": variable("ORRERY_EMPTY"), "unset": variable("ORRERY_UNSET"),
            "shell": variable("ORRERY_SHELL_ONLY"),
            "file": file("it's a key"), "nothing": file("empty"), "absent": file("absent"), "folder": file(""),
        }));
        let (prefix, printed) = (Rc::<RefCell<String>>::default(), Rc::<RefCell<Vec<u8>>>::default());
        let shell = Shell::Real {
            program: program.to_owned(),
            prefix: prefix.clone(),
            printed: printed.clone(),
        };
        let box_ = Host {
            spec: HOST_SPEC_SCHEMA
                .read(&json!({ "id": "box", "type": "ssh", "host": "box.example" }))
                .unwrap(),
            shell: Some(shell),
            ran: Ran::default(),
            gate: open(),
        };
        let hosts = IndexMap::from([("box".to_owned(), Rc::new(box_))]);
        let registry = Rc::new(Registry { secrets, hosts });
        let model = SecretsReadModel::new(move || registry.clone());
        let reason = |id: &str| {
            let result = js::to_value(&local(model.check(&everyone(), id)).unwrap());
            result.get("reason").cloned()
        };
        let missing = Some(json!("missing"));
        assert_eq!(reason("set"), None, "{program}");
        assert_eq!(reason("file"), None, "{program}");
        for id in ["empty", "unset", "nothing", "absent", "folder"] {
            assert_eq!(reason(id), missing, "{program}: {id}");
        }
        let seen = String::from_utf8(printed.take()).unwrap();
        assert!(!seen.contains("probe-value"), "{program}: a value was printed");
        // Tracing was on, so the shell did print: what it did before the probe turned it off.
        assert!(seen.contains("set +xv"), "{program}: {seen}");
        // A shell variable that is not exported is not what delivery reads: not present.
        prefix.replace("ORRERY_SHELL_ONLY=shell-only-value; ".to_owned());
        assert_eq!(reason("shell"), missing, "{program}");
    }
    assert!(found > 0, "no shell to try");
}
