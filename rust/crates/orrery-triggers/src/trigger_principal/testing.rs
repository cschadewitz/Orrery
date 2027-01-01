//! An enrolled binding, for the tests of what the daemon does as its principal. Issuing the
//! credential is `issueTriggerPrincipal`, which only `orrery triggers enroll` calls.

use std::rc::Rc;

use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::{FeedbackSecretGrant, Grant, ResourceScope, RunScope};
use orrery_model::{FeedbackBinding, FeedbackBindingPrincipal, FeedbackBindingState};
use orrery_store::FileFeedbackBindingStore;
use tempfile::TempDir;

use super::{TRIGGER_PRINCIPAL_PERMISSIONS, trigger_principal_name};
use crate::testing::lanes::binding;

/// The grant enrollment issues for `binding`.
pub fn grant_for(binding: &FeedbackBinding, tokens: Option<FeedbackSecretGrant>) -> IssueOptions {
    IssueOptions {
        principal: trigger_principal_name(&binding.binding_id),
        label: Some(format!("feedback trigger for {}", binding.repository_name)),
        permissions: Some(TRIGGER_PRINCIPAL_PERMISSIONS.to_vec()),
        scope: Some(ResourceScope {
            workflows: Grant::Only(vec![binding.workflow_id.clone()]),
            runs: RunScope::Owned,
            plans: None,
        }),
        feedback_secrets: tokens,
        ..IssueOptions::default()
    }
}

/// Issue a credential, as the principal a binding records.
pub async fn issue(credentials: &CredentialStore, options: IssueOptions) -> FeedbackBindingPrincipal {
    let id = options.principal.clone();
    let issued = credentials.issue(options).await.unwrap();
    FeedbackBindingPrincipal {
        id,
        credential_id: issued.credential.id,
    }
}

/// A binding enrolled in both stores, enabled at revision 4.
pub struct Enrolled {
    dir: TempDir,
    pub credentials: Rc<CredentialStore>,
    pub bindings: Rc<FileFeedbackBindingStore>,
    pub binding: FeedbackBinding,
}

impl Enrolled {
    pub async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let bindings = Rc::new(FileFeedbackBindingStore::for_config_dir(dir.path().to_str().unwrap()));
        let principal = issue(&credentials, grant_for(&binding(), None)).await;
        let mut stored = bindings
            .create(FeedbackBinding {
                revision: 1,
                principal: Some(principal),
                ..binding()
            })
            .await
            .unwrap();
        while stored.revision < binding().revision {
            stored = bindings
                .update(&stored.binding_id, stored.revision, |binding| binding)
                .await
                .unwrap();
        }
        Enrolled {
            dir,
            credentials,
            bindings,
            binding: stored,
        }
    }

    /// The bindings file, to break it.
    pub fn bindings_file(&self) -> std::path::PathBuf {
        debug_assert!(self.dir.path().exists());
        self.bindings.file().into()
    }

    pub fn credential_id(&self) -> &str {
        &self.binding.principal.as_ref().unwrap().credential_id
    }

    pub async fn revoke(&self) {
        assert!(self.credentials.revoke(self.credential_id()).await.unwrap());
    }

    /// The stored binding, disabled: one revision later.
    pub async fn disable(&self) -> FeedbackBinding {
        let disable = |binding| FeedbackBinding {
            state: FeedbackBindingState::Disabled,
            ..binding
        };
        let FeedbackBinding {
            binding_id, revision, ..
        } = &self.binding;
        self.bindings.update(binding_id, *revision, disable).await.unwrap()
    }

    /// Unenroll the binding, which has to be disabled first.
    pub async fn remove(&self) {
        let disabled = self.disable().await;
        self.bindings
            .remove(&disabled.binding_id, disabled.revision)
            .await
            .unwrap();
    }
}
