//! `operator.discover` of a daemon with host readings alone (packages/daemon/src/server.ts): the caller it
//! answers as. In here because the credential changes between the transport's check and the read's own.

use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, RequestMeta, bind_principal};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use super::*;
use crate::server::dispatch::client_error;
use crate::server::{NoResources, authorizer_for, bind_callers};

#[test]
fn a_credential_that_became_another_principals_is_refused() {
    local(async {
        let dir = TempWorkspace::new();
        let credentials = Rc::new(CredentialStore::open(dir.join("credentials.json")).unwrap());
        let watcher = IssueOptions {
            principal: "watcher".to_owned(),
            preset: Some(PresetName::Dashboard),
            ..IssueOptions::default()
        };
        let token = credentials.issue(watcher).await.unwrap().token;
        let resolver = Rc::new(NoResources);
        let auth = TokenAuthOptions::new(credentials.clone(), OwnershipStore::in_memory(), resolver);
        let auth = DaemonAuthOptions::Token(auth);
        let identity = create_daemon_identity("20000000-0000-4000-8000-000000000002");
        let (authorizer, table) = (authorizer_for(&auth), LateTable::default());
        let mut sources = MethodSources::new("fixture", vec![]);
        sources.identity = Some(identity);
        bind_callers(&mut sources, &auth, &authorizer, &table);
        sources.host_resource_read = Some(Rc::new(|_, _| Box::pin(async { Ok(Json::Null) })));
        let reads = operator_reads(None, &sources, &table).unwrap();
        let bound = credentials.authenticate(&token).unwrap();
        let http = RequestMeta::of(AuditTransport::Http);
        let invocation = bind_principal(&MethodContext::default(), bound, http);
        let discover = async || (reads.model)(invocation.clone())?.discover().await;
        assert_eq!(discover().await.unwrap().principal_id, "watcher");

        let records = dir.read("credentials.json").replace("\"watcher\"", "\"somebody-else\"");
        std::fs::write(dir.join("credentials.json"), records).unwrap();
        let refused = client_error(&discover().await.unwrap_err());
        assert_eq!(refused, client_error(&auth_forbidden()));
    });
}
