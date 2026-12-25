//! packages/cli/test/feedback-profile-449.test.ts: the profile check against a real config. It reads
//! the config and writes nothing, and the binding's own vectors need no allow rule in the agent's
//! shared policy (an exact one is refused).

use orrery_base::Json;
use orrery_js::json::parse;
use orrery_schema::Parse as _;
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use super::*;

const WORKFLOW: &str = "
id: address-feedback
name: Address feedback
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
";

const CONFIG: &str = "orrery.config.yaml";

/// The configuration's file, as JSON, which is YAML too: this crate has no YAML reader.
fn config(agent: Json, workspace: Json) -> String {
    let secret = |name: &str, purpose: &str| {
        json!({
            "host": "local", "provider": "env", "name": name,
            "destination": "https://api.github.com", "purpose": purpose,
        })
    };
    let config = json!({
        "version": 1,
        "workflows": ["address-feedback.yaml"],
        "templates": [],
        "workspace": workspace,
        "secrets": {
            "gh-read": secret("GH_READ", "feedback-source"),
            "gh-write": secret("GH_WRITE", "feedback-publisher"),
        },
        "agents": [agent],
    });
    format!("{config}\n")
}

fn codex() -> Json {
    json!({ "id": "codex", "command": "/opt/codex/bin/codex", "driver": "codex-app-server" })
}

fn codex_with(permissions: Json) -> Json {
    let mut agent = codex();
    agent["permissions"] = permissions;
    agent
}

fn worktree() -> Json {
    json!({ "provider": "git-worktree", "repo": ".", "isolateRoots": true })
}

fn workspace() -> TempWorkspace {
    let dir = TempWorkspace::new();
    dir.write("address-feedback.yaml", WORKFLOW);
    dir
}

/// `workspaceProfileCheck(dir, undefined, platform)`.
fn check(dir: &TempWorkspace, platform: &'static str) -> WorkspaceProfileCheck {
    let config_dir = dir.path().to_str().unwrap().to_owned();
    let file = dir.join(CONFIG);
    WorkspaceProfileCheck::on(
        platform,
        Rc::new(move || {
            let (config_dir, file) = (config_dir.clone(), file.clone());
            Box::pin(async move {
                let text = std::fs::read_to_string(file).unwrap();
                let config = OrreryConfig::parse(&parse(&text).unwrap())?;
                Ok(FeedbackProfileConfig { config, config_dir })
            })
        }),
    )
}

fn request() -> FeedbackProfileRequest {
    let words = |argv: &[&str]| argv.iter().map(|&word| word.to_owned()).collect();
    FeedbackProfileRequest {
        workflow_id: "address-feedback".to_owned(),
        agent_id: "codex".to_owned(),
        prepare: Some(words(&["pnpm", "install", "--offline"])),
        verify: vec![words(&["pnpm", "test"])],
    }
}

/// Every file in the workspace, with its text.
fn files(dir: &TempWorkspace) -> Vec<(String, String)> {
    let entries = std::fs::read_dir(dir.path()).unwrap().map(|entry| {
        let entry = entry.unwrap();
        let text = std::fs::read_to_string(entry.path()).unwrap();
        (entry.file_name().into_string().unwrap(), text)
    });
    let mut files: Vec<_> = entries.collect();
    files.sort();
    files
}

#[tokio::test(flavor = "local")]
async fn digests_the_profile_without_writing_anything_and_the_same_config_gives_the_same_digest() {
    let dir = workspace();
    dir.write(CONFIG, &config(codex(), worktree()));
    let before = files(&dir);
    let digest = check(&dir, "linux").profile_digest(&request()).await.unwrap();
    assert!(digest.starts_with("sha256:"), "{digest}");
    assert_eq!(files(&dir), before);
    assert_eq!(check(&dir, "linux").profile_digest(&request()).await.unwrap(), digest);
}

#[tokio::test(flavor = "local")]
async fn refuses_a_standing_allow_rule_for_a_vector_in_the_agents_policy() {
    let dir = workspace();
    let allowing = codex_with(json!({
        "rules": [{ "match": { "kind": "execute", "titlePattern": "^pnpm test$" }, "decision": "allow" }],
    }));
    dir.write(CONFIG, &config(allowing, worktree()));
    let error = check(&dir, "linux").profile_digest(&request()).await.unwrap_err();
    assert_eq!(
        error.message(),
        "the execution profile is not the one feedback triggers accept (profile-unsupported): \
         a permission rule allows execute titled ^pnpm test$"
    );
}

#[tokio::test(flavor = "local")]
async fn refuses_every_other_profile_writing_nothing() {
    let dir = workspace();
    for text in [
        config(json!({ "id": "codex", "command": "codex-acp" }), worktree()),
        config(codex(), json!({ "provider": "git-worktree", "repo": "." })),
        config(codex_with(json!({ "default": "allow" })), worktree()),
    ] {
        dir.write(CONFIG, &text);
        let before = files(&dir);
        let error = check(&dir, "linux").profile_digest(&request()).await.unwrap_err();
        assert!(error.is(ErrorCode::ConfigInvalid), "{error}");
        assert_eq!(error.detail("reason"), Some(&json!("profile-unsupported")));
        assert_eq!(files(&dir), before);
    }
    dir.write(CONFIG, &config(codex(), worktree()));
    let error = check(&dir, "darwin").profile_digest(&request()).await.unwrap_err();
    assert!(
        error.message().contains("the daemon runs on darwin, not Linux"),
        "{error}"
    );
    let missing = FeedbackProfileRequest {
        workflow_id: "missing".to_owned(),
        ..request()
    };
    let error = check(&dir, "linux").profile_digest(&missing).await.unwrap_err();
    // The whole refusal, as the TypeScript says it.
    let problem = r#"the workflow is not configured (add the shipped workflows/address-feedback.yaml and templates/feedback/address.md to the config's workflows: and templates:; a managed server ships them under ${ORRERY_RELEASE}, the Linux desktop package under /opt/Orrery/resources/starters; see docs/feedback-triggers.md, "Setting up a host")"#;
    assert_eq!(
        error.message(),
        format!("the execution profile is not the one feedback triggers accept (profile-unsupported): {problem}")
    );
    assert_eq!(error.detail("problems"), Some(&json!([problem])));
}

/// An agent the config does not have: its policy is the one that asks, so only the agent is missing.
#[tokio::test(flavor = "local")]
async fn names_an_agent_the_config_does_not_have() {
    let dir = workspace();
    dir.write(CONFIG, &config(codex(), worktree()));
    let unknown = FeedbackProfileRequest {
        agent_id: "other".to_owned(),
        ..request()
    };
    let error = check(&dir, "linux").profile_digest(&unknown).await.unwrap_err();
    assert_eq!(
        error.detail("problems"),
        Some(&json!(["no configured agent has id other"]))
    );
}
