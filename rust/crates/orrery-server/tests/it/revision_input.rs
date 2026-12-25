//! Revision reads and edits recheck current grants and exact run ownership after the originating gate
//! closes. From packages/daemon/test/revision-input.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::input::{RevisionAccess, RevisionGrants};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, PrincipalKind, RunScope};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::{Authorizer, AuthorizerOptions, Permission, Principal, ResourceScope};
use orrery_base::{ErrorCode, Result, json};
use orrery_control::revision_input::{PrincipalRevisionAccess, RevisionAuthority};
use orrery_model::MutationActor;
use orrery_model::admission_retry::RetryAuthority as _;
use orrery_protocol::errors::ProtocolFault;

use super::support::run;

struct OneRun;

#[async_trait(?Send)]
impl ResourceResolver for OneRun {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        Ok((run_id == "run").then(|| RunFacts {
            workflow_id: "flow".to_owned(),
            parent_run_id: None,
            dry_run: false,
            started_by: None,
            audience_run_id: None,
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

struct Fixture {
    access: Rc<PrincipalRevisionAccess>,
    current: Rc<RefCell<Principal>>,
}

fn setup() -> Fixture {
    let permissions = [Permission::RunsRead, Permission::InputsAnswer, Permission::RunsControl];
    let current = Rc::new(RefCell::new(Principal {
        id: "human".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some("rotated".to_owned()),
        permissions: permissions.into_iter().collect(),
        scope: ResourceScope {
            workflows: Grant::Only(vec!["flow".to_owned()]),
            runs: RunScope::Owned,
            plans: None,
        },
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }));
    let ownership = OwnershipStore::in_memory();
    ownership.record("run", "human").unwrap();
    let live = current.clone();
    let access = PrincipalRevisionAccess {
        workspace_id: "workspace".to_owned(),
        principal_id: "human".to_owned(),
        current_principal: Rc::new(move || {
            let principal = live.borrow().clone();
            Box::pin(async move { Ok(principal) })
        }),
        authorizer: Authorizer::new(AuthorizerOptions::new(Rc::new(OneRun), ownership)),
    };
    Fixture {
        access: Rc::new(access),
        current,
    }
}

impl Fixture {
    fn change(&self, permissions: &[Permission]) {
        self.current.borrow_mut().permissions = permissions.iter().copied().collect();
    }

    fn wrong(&self) {
        self.current.borrow_mut().id = "other".to_owned();
    }
}

#[track_caller]
fn assert_forbidden<T: std::fmt::Debug>(answer: Result<T>) {
    let refused = answer.unwrap_err();
    let fault = ProtocolFault::of(&refused).expect("a refusal of the caller");
    assert_eq!(fault.code.as_str(), "AUTH_FORBIDDEN");
}

#[test]
fn allows_owned_pending_revisions_without_consulting_the_closed_input_lookup() {
    run(async {
        let f = setup();
        f.access.mutate("run").await.unwrap();
        let actor = MutationActor {
            principal_id: "human".to_owned(),
            credential_id: Some("rotated".to_owned()),
            via: None,
        };
        assert_eq!(f.access.actor().await.unwrap(), actor);
        let all = RevisionGrants {
            content: true,
            mutate: true,
        };
        assert_eq!(f.access.read("run").await.unwrap(), all);
        let refused = f.access.read("other").await.unwrap_err();
        assert!(refused.is(ErrorCode::RunNotFound), "{refused:?}");
    });
}

#[test]
fn omits_payload_for_readers_and_rejects_edits_without_both_mutation_grants() {
    run(async {
        let f = setup();
        f.change(&[Permission::RunsRead]);
        let metadata = RevisionGrants {
            content: false,
            mutate: false,
        };
        assert_eq!(f.access.read("run").await.unwrap(), metadata);
        for alone in [Permission::RunsRead, Permission::InputsAnswer, Permission::RunsControl] {
            f.change(&[alone]);
            assert_forbidden(f.access.mutate("run").await);
        }
    });
}

#[test]
fn rechecks_principal_and_revocation_on_reads_and_retries() {
    run(async {
        let f = setup();
        let authority = RevisionAuthority(f.access.clone());
        let command = json!({ "target": { "runId": "run" } });
        authority.authorize(&command).await.unwrap();
        f.wrong();
        assert_forbidden(authority.authorize(&command).await);
        assert_forbidden(f.access.read("run").await);
    });
}
