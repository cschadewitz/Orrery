//! From packages/daemon/test/revision-input.test.ts: revision reads and edits recheck current grants
//! and exact run ownership after the originating gate closes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::input::{RevisionAccess, RevisionGrants};
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, RunScope};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::{Result, json};
use orrery_control::revision_input::{PrincipalRevisionAccess, RevisionAuthority};
use orrery_model::admission_retry::RetryAuthority;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::code;
use crate::support::people::{actor, principal, scope};

struct OneRun;

#[async_trait(?Send)]
impl ResourceResolver for OneRun {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        Ok((run_id == "run").then(|| RunFacts {
            workflow_id: "flow".to_owned(),
            ..RunFacts::default()
        }))
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        true
    }
}

struct Setup {
    access: Rc<PrincipalRevisionAccess>,
    permissions: Rc<RefCell<Vec<Permission>>>,
    other: Rc<Cell<bool>>,
}

fn setup() -> Setup {
    use Permission::*;
    let permissions = Rc::new(RefCell::new(vec![RunsRead, InputsAnswer, RunsControl]));
    let other = Rc::new(Cell::new(false));
    let ownership = OwnershipStore::in_memory();
    ownership.record("run", "human").unwrap();
    let (granted, wrong) = (permissions.clone(), other.clone());
    let current = move || {
        let id = if wrong.get() { "other" } else { "human" };
        let current = principal(id, Some("rotated"), &granted.borrow(), scope("flow", RunScope::Owned));
        Box::pin(async move { Ok(current) }) as orrery_base::LocalBoxFuture<'static, _>
    };
    let access = PrincipalRevisionAccess {
        workspace_id: "workspace".to_owned(),
        principal_id: "human".to_owned(),
        current_principal: Rc::new(current),
        authorizer: Authorizer::new(AuthorizerOptions::new(Rc::new(OneRun), ownership)),
    };
    Setup {
        access: Rc::new(access),
        permissions,
        other,
    }
}

#[test]
fn allows_owned_pending_revisions_without_consulting_the_closed_input_lookup() {
    local(async {
        let f = setup();
        f.access.mutate("run").await.unwrap();
        assert_eq!(f.access.actor().await.unwrap(), actor("human", "rotated"));
        let all = RevisionGrants {
            content: true,
            mutate: true,
        };
        assert_eq!(f.access.read("run").await.unwrap(), all);
        assert_eq!(code(f.access.read("other").await), "RUN_NOT_FOUND");
    });
}

#[test]
fn omits_payload_for_readers_and_rejects_edits_without_both_mutation_grants() {
    local(async {
        let f = setup();
        f.permissions.replace(vec![Permission::RunsRead]);
        let none = RevisionGrants {
            content: false,
            mutate: false,
        };
        assert_eq!(f.access.read("run").await.unwrap(), none);
        assert_eq!(code(f.access.mutate("run").await), "AUTH_FORBIDDEN");
        f.permissions.replace(vec![Permission::InputsAnswer]);
        assert_eq!(code(f.access.mutate("run").await), "AUTH_FORBIDDEN");
        f.permissions.replace(vec![Permission::RunsControl]);
        assert_eq!(code(f.access.mutate("run").await), "AUTH_FORBIDDEN");
    });
}

#[test]
fn refuses_to_read_for_an_editor_that_may_not_read_runs() {
    local(async {
        let f = setup();
        f.permissions
            .replace(vec![Permission::InputsAnswer, Permission::RunsControl]);
        f.access.mutate("run").await.unwrap();
        assert_eq!(code(f.access.read("run").await), "AUTH_FORBIDDEN");
    });
}

#[test]
fn rechecks_principal_and_revocation_on_reads_and_retries() {
    local(async {
        let f = setup();
        let authority = RevisionAuthority(f.access.clone());
        let command = json!({ "target": { "runId": "run" } });
        authority.authorize(&command).await.unwrap();
        f.other.set(true);
        assert_eq!(code(authority.authorize(&command).await), "AUTH_FORBIDDEN");
        assert_eq!(code(f.access.read("run").await), "AUTH_FORBIDDEN");
    });
}
