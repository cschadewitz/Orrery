//! `PluginWorkspaceProvider`: what crosses, and what a provider without the optional methods does.

use std::rc::Rc;

use orrery_base::{ErrorCode, json};
use orrery_hooks::plugin_host::PluginWorkspaceProvider;
use orrery_hooks::plugin_host::registered::RegisteredWorkspaceProvider;
use orrery_js::json::{parse, to_value};
use orrery_model::Workspace;
use orrery_model::submission::GitRefAllowance;
use orrery_run::workspace::{ForkWorkspaceInput, ProvisionInput, WorkspaceProvider};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::plugins;

async fn provider(methods: &str, optional: bool) -> Rc<dyn WorkspaceProvider> {
    let registered = RegisteredWorkspaceProvider {
        name: "worktrees".to_owned(),
        check_ref: optional,
        fork_workspace: optional,
        validate: optional,
        release: optional,
    };
    PluginWorkspaceProvider::new(&plugins(methods).await, &registered)
}

fn workspace() -> Workspace {
    Workspace::new("local".to_owned(), "/work".to_owned())
}

fn fork() -> ForkWorkspaceInput {
    ForkWorkspaceInput {
        base: workspace(),
        run_id: "run_1".to_owned(),
        step_run_id: "step_1".to_owned(),
    }
}

/// What the plugin was given comes back as the workspace's branch.
const ANSWERING: &str = "{
    'workspace.provision': ({ input }) => ({ hostId: 'local', cwd: '/made', branch: JSON.stringify(input) }),
    'workspace.forkWorkspace': ({ input }) => ({ hostId: 'local', cwd: '/fork', branch: JSON.stringify(input) }),
    'workspace.checkRef': (params) => {
        if (params.ref === 'refs/heads/none') throw { kind: 'orrery', code: 'NOT_SUPPORTED', message: 'no such ref' };
        return JSON.stringify(params);
    },
    'workspace.validate': ({ workspace }) => { if (workspace.cwd !== '/work') throw new Error('not mine') },
    'workspace.release': ({ workspace }) => { if (workspace.cwd !== '/work') throw new Error('in use') },
}";

#[test]
fn provisioning_gives_the_plugin_the_fields_that_are_there() {
    local(async {
        let provider = provider(ANSWERING, true).await;
        assert_eq!(provider.name(), "worktrees");
        let made = provider
            .provision(ProvisionInput {
                run_id: "run_1".to_owned(),
                workflow_id: "ship".to_owned(),
                request: None,
                work_item: None,
                parent: Some(workspace()),
                git_ref: Some("refs/heads/a".to_owned()),
                git_ref_object: None,
                allowed_git_ref: Some(GitRefAllowance {
                    git_ref: "refs/heads/a".to_owned(),
                    object: "0".repeat(40),
                }),
                base_commit: None,
            })
            .await
            .unwrap();
        assert_eq!(made.cwd, "/made");
        assert_eq!(
            parse(made.branch.as_deref().unwrap()).unwrap(),
            json!({
                "runId": "run_1", "workflowId": "ship", "parent": to_value(&workspace()), "gitRef": "refs/heads/a",
                "allowedGitRef": { "ref": "refs/heads/a", "object": "0".repeat(40) },
            })
        );
    });
}

#[test]
fn the_optional_methods_ask_the_plugin_that_has_them() {
    local(async {
        let provider = provider(ANSWERING, true).await;
        let object = provider.check_ref("refs/heads/a", None).await.unwrap().unwrap();
        assert_eq!(object, r#"{"ref":"refs/heads/a"}"#);
        let error = provider.check_ref("refs/heads/none", None).await.unwrap().unwrap_err();
        assert!(error.is(ErrorCode::NotSupported));
        let made = provider.fork_workspace(fork()).await.unwrap().unwrap();
        assert_eq!(made.cwd, "/fork");
        let given = json!({ "base": to_value(&workspace()), "runId": "run_1", "stepRunId": "step_1" });
        assert_eq!(parse(made.branch.as_deref().unwrap()).unwrap(), given);
        provider.validate(&workspace()).await.unwrap();
        provider.release(&workspace()).await.unwrap();
        assert_eq!(provider.validate(&made).await.unwrap_err().message(), "not mine");
        assert_eq!(provider.release(&made).await.unwrap_err().message(), "in use");
    });
}

#[test]
fn a_provider_without_the_optional_methods_is_not_asked_for_them() {
    local(async {
        let provider = provider(ANSWERING, false).await;
        assert!(provider.check_ref("refs/heads/a", None).await.is_none());
        assert!(provider.fork_workspace(fork()).await.is_none());
        let other = Workspace::new("local".to_owned(), "/other".to_owned());
        let error = provider.validate(&workspace()).await.unwrap_err();
        assert_eq!(error.message(), orrery_store::unavailable().message());
        provider.release(&other).await.unwrap();
    });
}

#[test]
fn an_answer_that_is_no_workspace_is_an_error() {
    local(async {
        let provider = provider(
            "{ 'workspace.provision': () => '/made', 'workspace.forkWorkspace': () => undefined, 'workspace.checkRef': () => 7 }",
            true,
        )
        .await;
        let input = ProvisionInput {
            run_id: "run_1".to_owned(),
            workflow_id: "ship".to_owned(),
            ..ProvisionInput::default()
        };
        let misshapen = |method: &str| {
            format!("the workspace provider 'worktrees' answered '{method}' with something else than it promises")
        };
        let error = provider.provision(input).await.unwrap_err();
        assert_eq!(error.message(), misshapen("workspace.provision"));
        let error = provider.fork_workspace(fork()).await.unwrap().unwrap_err();
        assert_eq!(error.message(), misshapen("workspace.forkWorkspace"));
        let error = provider.check_ref("refs/heads/a", None).await.unwrap().unwrap_err();
        assert_eq!(error.message(), misshapen("workspace.checkRef"));
    });
}
