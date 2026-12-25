//! From packages/daemon/test/admission-ownership-verification.test.ts: inspecting an admission proves
//! the attribution that is stored, without repairing it.

use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::PathBuf;

use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, RunScope};
use orrery_base::json;
use orrery_control::admission_retry::PrincipalAdmissionAuthority;
use orrery_control::request_submission::PrincipalSubmissionAuthority;
use orrery_model::MutationActor;
use orrery_model::submission::{DirectAdmissionAuthority, SubmissionAuthority};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::support::{Live, authorizer, code, principal};

struct Owners {
    _dir: TempWorkspace,
    file: PathBuf,
    ownership: OwnershipStore,
}

fn owners() -> Owners {
    let dir = TempWorkspace::new();
    let file = dir.path().join("owners.json");
    Owners {
        ownership: OwnershipStore::open(&file).unwrap(),
        file,
        _dir: dir,
    }
}

/// With `run` attributed to alice in the file.
async fn attributed() -> Owners {
    let f = owners();
    f.ownership.record("run", "alice").unwrap();
    f.ownership.flush("run").await.unwrap();
    f
}

#[test]
fn refuses_absent_ownership_without_creating_a_file_or_attributing_it() {
    local(async {
        let f = owners();
        assert_eq!(code(f.ownership.verify("run", "alice").await), "RUN_STATE");
        assert!(!f.file.exists());
        assert_eq!(f.ownership.owner("run").unwrap(), None);
    });
}

#[test]
fn ignores_pending_attribution_instead_of_flushing_it_as_verification() {
    local(async {
        let f = owners();
        f.ownership.record("run", "alice").unwrap();
        let verification = f.ownership.verify("run", "alice");
        assert_eq!(f.ownership.owner("run").unwrap().as_deref(), Some("alice"));
        assert_eq!(code(verification.await), "RUN_STATE");
        f.ownership.flush("run").await.unwrap();
        f.ownership.verify("run", "alice").await.unwrap();
    });
}

#[test]
fn refuses_removed_rewound_changed_or_corrupt_ownership_without_repairing_it() {
    local(async {
        let changes = [
            None,
            Some(json!({ "version": 1, "runs": {} }).to_string()),
            Some(json!({ "version": 1, "runs": { "run": "bob" } }).to_string()),
            Some("broken".to_owned()),
        ];
        for change in changes {
            let f = attributed().await;
            match &change {
                None => fs::remove_file(&f.file).unwrap(),
                Some(text) => fs::write(&f.file, text).unwrap(),
            }
            assert!(f.ownership.verify("run", "alice").await.is_err(), "{change:?}");
            assert_eq!(fs::read_to_string(&f.file).ok(), change);
        }
    });
}

#[test]
fn synchronizes_existing_exact_ownership_without_changing_bytes_inode_mode_or_mtime() {
    local(async {
        let f = attributed().await;
        let snapshot = || {
            let is = fs::metadata(&f.file).unwrap();
            let bytes = fs::read(&f.file).unwrap();
            (is.dev(), is.ino(), is.mode(), is.modified().unwrap(), bytes)
        };
        let before = snapshot();
        f.ownership.verify("run", "alice").await.unwrap();
        assert_eq!(snapshot(), before);
    });
}

#[test]
fn authority_verification_rechecks_grants_and_durable_owner_without_recording() {
    local(async {
        for kind in ["direct", "request"] {
            let f = owners();
            let alice = Live::new(principal("alice", &[Permission::RunsStart, Permission::PlanWrite]));
            alice.change(|alice| alice.scope.runs = RunScope::All);
            let (workspace_id, actor) = ("workspace".to_owned(), MutationActor::new("alice".into()));
            let authorizer = authorizer(f.ownership.clone());
            let direct = PrincipalAdmissionAuthority {
                workspace_id: workspace_id.clone(),
                actor: actor.clone(),
                principal: alice.read(),
                authorizer: authorizer.clone(),
            };
            let request = PrincipalSubmissionAuthority {
                workspace_id,
                actor,
                principal: alice.read(),
                authorizer,
            };
            let verifier = if kind == "direct" {
                direct.on_run_admitted("run").await.unwrap();
                DirectAdmissionAuthority::verifier(&direct).unwrap()
            } else {
                request.on_run_admitted("run").await.unwrap();
                SubmissionAuthority::verifier(&request).unwrap()
            };
            let before = fs::read(&f.file).unwrap();
            verifier.verify_run_admitted("run").await.unwrap();
            assert_eq!(fs::read(&f.file).unwrap(), before, "{kind}");
            // Attributed in the file no more: nothing puts it back.
            fs::remove_file(&f.file).unwrap();
            assert_eq!(code(verifier.verify_run_admitted("run").await), "RUN_STATE", "{kind}");
            assert!(!f.file.exists(), "{kind}");
            alice.permit(&[]);
            let refused = verifier.verify_run_admitted("run").await;
            assert_eq!(code(refused), "AUTH_FORBIDDEN", "{kind}");
        }
    });
}
