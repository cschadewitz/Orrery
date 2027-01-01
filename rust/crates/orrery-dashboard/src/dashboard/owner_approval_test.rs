//! packages/daemon/test/dashboard-signin-2018.test.ts, "who may approve a sign-in": an approver judged
//! as its credential is when the approval runs, not as it was when the call was let in. The other
//! cases are in `owner_test.rs`.

use orrery_auth::MethodContext;
use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::code_of;
use orrery_auth::guard::{RequestMeta, bind_principal};
use orrery_auth::principal::{PresetName, Principal};
use orrery_base::{Json, Result, json};
use orrery_protocol::{DASHBOARD_SIGNIN_APPROVE_METHOD, DASHBOARD_SIGNIN_PATH, DASHBOARD_SIGNIN_WAIT_PATH};
use orrery_testkit::local_paused;
use pretty_assertions::assert_eq;

use super::site_testing::*;

/// The approval of `code`, in a call that was let in as `approver`: the daemon's guard is not asked again.
async fn approve(site: &Site, approver: &Principal, code: &str) -> Result<Json> {
    let methods = site.dashboard.methods();
    let method = &methods[DASHBOARD_SIGNIN_APPROVE_METHOD];
    let meta = RequestMeta::of(AuditTransport::Http);
    let call = bind_principal(&MethodContext::default(), approver.clone(), meta);
    (method.handle)(method.params.parse(&json!({ "code": code }))?, call).await
}

#[test]
fn an_approver_is_checked_before_the_code_is_looked_at_from_the_credential_as_it_is_then() {
    local_paused(async {
        let site = Site::new(SiteOptions::default());
        let owner = site.issue("owner", PresetName::Owner).await;
        let approver = site.credentials.authenticate(&owner.token).unwrap();
        let asked = site
            .send(Ask::new(Main, "POST", DASHBOARD_SIGNIN_PATH).body("{}"))
            .await;
        let (code, cookie) = (asked.json()["code"].clone(), asked.cookie().unwrap());
        let code = code.as_str().unwrap();
        let state = async || {
            let wait = Ask::new(Main, "POST", DASHBOARD_SIGNIN_WAIT_PATH).cookie(&cookie);
            site.send(wait.body("{}")).await.json()["state"].clone()
        };

        // Revoked: refused before the code is looked at, so three wrong ones, which would end the
        // request, count for nothing, and the right one approves nothing.
        assert!(site.credentials.revoke(&owner.credential.id).await.unwrap());
        let held = site.credentials.list().len();
        for typed in ["2222-2222", "3333-3333", "4444-4444", code] {
            let refused = approve(&site, &approver, typed).await.unwrap_err();
            assert_eq!(code_of(&refused), "AUTH_INVALID", "{typed}");
            assert_eq!(state().await, "waiting", "{typed}");
        }
        assert_eq!(site.credentials.list().len(), held);

        // An owner credential approves it, and one credential is issued.
        let next = site.issue("owner", PresetName::Owner).await;
        let approver = site.credentials.authenticate(&next.token).unwrap();
        let held = site.credentials.list().len();
        let approved = approve(&site, &approver, code).await.unwrap();
        assert_eq!(
            (&approved["approved"], &approved["preset"]),
            (&json!(true), &json!("dashboard"))
        );
        assert_eq!(site.credentials.list().len(), held + 1);
        assert_eq!(state().await, "approved");
        site.sweep();
    });
}
