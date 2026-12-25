//! `remotes.list` and `remotes.enroll` with purposes (#2011, protocol 2.95). From
//! packages/daemon/test/enrollment-purposes-2011.test.ts.

use orrery_auth::audit::{AuditOutcome, AuditTransport, MemoryAuditSink};
use orrery_auth::guard::{Authorizer, AuthorizerOptions, RequestMeta, bind_principal};
use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, Principal, PrincipalKind, unrestricted};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_delegation::enrollment::{enrollment_file, read_enrollment};
use orrery_delegation::purposes::EnrollmentPurpose::{Coordinator, Dashboard};
use orrery_protocol::generated::remotes::REMOTES_ENROLL_PARAMS_SCHEMA;
use orrery_protocol::{PROTOCOL_VERSION, RemotesBindingParams, RemotesListResult};

use super::*;
use crate::member::spec;

/// A model of `hub`'s one member, that an agent delegates to.
fn model(hub: &Hub, member: Option<&Rc<Member>>, remote: RemoteDaemonSpec) -> (RemotesModel, Rc<Asked>, Config) {
    let config = config(vec![remote], &[delegates("b", "member", "build")], json!([]));
    let (source, asked) = source(hub.work.path(), &config, member);
    (RemotesModel::new(source), asked, config)
}

fn the_member() -> RemotesBindingParams {
    RemotesBindingParams {
        id: "member".to_owned(),
    }
}

/// The first row of the list, as a client reads it.
fn row(model: &RemotesModel) -> Json {
    let listed = RemotesListResult::parse(&to_value(&model.list())).unwrap();
    to_value(&listed.remotes[0])
}

#[test]
fn is_version_2_95_or_later() {
    assert_eq!(PROTOCOL_VERSION.major, 2);
    const { assert!(PROTOCOL_VERSION.minor >= 95) }
}

#[test]
fn with_the_flag_off_rows_are_what_they_were_and_the_dashboard_purpose_is_refused_by_name() {
    local(async {
        let hub = Hub::new();
        let _on = only_features(&[]);
        let (model, asked, _) = model(&hub, None, spec(json!({})));
        assert_eq!(
            row(&model),
            json!({
                "id": "member",
                "name": "Member",
                "destination": "ops@member.example",
                "workflows": ["build"],
                "pinned": [],
                "jumpPinned": [],
                "credentialSaved": false,
                "enrollment": { "state": "none" },
            })
        );
        // Before the remote is looked up, any principal asked or any host contacted.
        for id in ["member", "nowhere"] {
            let params = asks(json!({ "id": id, "purpose": "dashboard", "hostKeys": ["SHA256:x"] }));
            let (code, _, message) = refusal(model.enroll(params, None).await);
            assert_eq!(code, "CONFIG_INVALID");
            assert!(message.contains("ORRERY_EXPERIMENTAL=daemon-dashboard"), "{message}");
        }
        assert!(asked.nothing());
        assert!(hub.files().is_empty());
    });
}

// No credential is issued by an enrollment on Windows (`durable_enrollment`), here and below.
#[cfg(unix)]
#[test]
fn with_the_purpose_left_out_enrolls_for_delegation_as_before_flag_on_or_off() {
    local(async {
        for flags in [&[][..], &["daemon-dashboard"]] {
            let (hub, member) = (Hub::new(), Member::start());
            let _on = only_features(flags);
            let (model, asked, _) = model(&hub, Some(&member), spec(json!({})));
            let params = asks(json!({ "id": "member", "hostKeys": [member.fingerprint()] }));
            let answer = to_value(&model.enroll(params, None).await.unwrap());
            assert_eq!(answer["warnings"], json!([]));
            assert_eq!(answer["remote"]["enrollment"]["state"], "enrolled");
            assert_eq!(answer["remote"]["enrollment"]["issued"], true);
            assert_eq!(*asked.principals.borrow(), [None]);
            assert!(!hub.files().iter().any(|name| name.contains(".dashboard.")));
            let commands = member.commands.borrow();
            for words in [["--preset", "client"], ["--workflow-scope", "build"]] {
                assert!(commands[0].windows(2).any(|pair| pair == words), "{commands:?}");
            }
        }
    });
}

#[cfg(unix)]
#[test]
fn enrolls_for_the_dashboard_and_reports_its_state_on_the_row_never_a_token() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let _on = only_features(&["daemon-dashboard"]);
        let (model, asked, _) = model(&hub, Some(&member), spec(json!({})));
        assert_eq!(row(&model)["purposes"], json!({ "dashboard": { "state": "none" } }));
        let binding = model.binding(&the_member()).unwrap().binding;

        let params = asks(json!({
            "id": "member",
            "purpose": "dashboard",
            "hostKeys": [member.fingerprint()],
        }));
        let answer = to_value(&model.enroll(params, None).await.unwrap());
        assert_eq!(*asked.principals.borrow(), [Some(Dashboard)]);
        let record = read_enrollment(&enrollment_file(&hub.dir(), "member", Dashboard), Dashboard);
        let record = record.unwrap().unwrap();
        let row = row(&model);
        assert_eq!(row, answer["remote"]);
        assert!(record.expires_at.is_some());
        assert_eq!(
            row["purposes"],
            json!({
                "dashboard": {
                    "state": "enrolled",
                    "workspaceId": WORKSPACE,
                    "principalId": principal_for(Dashboard),
                    "credentialId": record.credential_id,
                    "enrolledAt": record.enrolled_at,
                    "expiresAt": record.expires_at,
                    "routeCurrent": true,
                },
            })
        );
        // Delegation's own state on the row is untouched: it was never enrolled.
        assert_eq!(row["enrollment"], json!({ "state": "none" }));
        assert_eq!(row["credentialSaved"], false);
        let token = hub.read(record.token_file.as_ref().unwrap());
        let secret = token.trim().split('.').nth(2).unwrap();
        let now = model.binding(&the_member()).unwrap();
        let said = json!([answer, to_value(&model.list()), to_value(&now)]).to_string();
        assert!(!said.contains(secret), "{said}");
        // What was reviewed includes it: the binding moved.
        assert_ne!(now.binding, binding);
    });
}

#[cfg(unix)]
#[test]
fn reports_a_changed_route_and_an_unreadable_record_on_the_row() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let _on = only_features(&["daemon-dashboard"]);
        hub.enroll(&member, Dashboard).await.unwrap();
        let moved = spec(json!({ "destination": "ops@elsewhere.example" }));
        let moved = row(&model(&hub, Some(&member), moved).0);
        assert_eq!(moved["purposes"]["dashboard"]["state"], "enrolled");
        assert_eq!(moved["purposes"]["dashboard"]["routeCurrent"], false);
        std::fs::write(hub.file("member.dashboard.json"), "{").unwrap();
        let row = row(&model(&hub, Some(&member), spec(json!({}))).0);
        assert_eq!(row["purposes"], json!({ "dashboard": { "state": "unreadable" } }));
    });
}

#[test]
fn takes_no_pasted_credential_for_the_dashboard_and_no_expiry_for_delegation() {
    let pasted = token("abcdefghijkl", "a");
    let expires_at = "2027-06-01T00:00:00.000Z";
    for (params, accepted) in [
        (json!({ "purpose": "dashboard", "credential": pasted }), false),
        (json!({ "expiresAt": expires_at }), false),
        // The coordinator's purpose is on the wire since #1898 (2.89), and takes no pasted credential either.
        (json!({ "purpose": "coordinator" }), true),
        (json!({ "purpose": "coordinator", "credential": pasted }), false),
        (json!({ "purpose": "dashboard", "expiresAt": expires_at }), true),
    ] {
        let mut whole = params.clone();
        whole["id"] = json!("member");
        assert_eq!(RemotesEnrollParams::parse(&whole).is_ok(), accepted, "{params}");
    }
    // And the model refuses them itself, whatever parsed the request.
    local(async {
        let hub = Hub::new();
        let _on = only_features(&["daemon-dashboard"]);
        let (model, asked, _) = model(&hub, None, spec(json!({})));
        let with_credential = RemotesEnrollParams {
            purpose: Some(Dashboard),
            credential: Some(pasted),
            ..RemotesEnrollParams::new("member".to_owned())
        };
        let with_expiry = RemotesEnrollParams {
            expires_at: Some(expires_at.to_owned()),
            ..RemotesEnrollParams::new("member".to_owned())
        };
        for (params, why) in [
            (with_credential, "issued by the remote"),
            (with_expiry, "does not expire"),
        ] {
            let (code, _, message) = refusal(model.enroll(params, None).await);
            assert_eq!(code, "CONFIG_INVALID");
            assert!(message.contains(why), "{message}");
        }
        assert!(asked.nothing());
        assert!(hub.files().is_empty());
    });
}

#[test]
fn holds_a_dashboard_enrollment_to_the_reviewed_binding_contacting_nothing_when_the_remote_changed() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let _on = only_features(&["daemon-dashboard"]);
        let (model, asked, config) = model(&hub, Some(&member), spec(json!({})));
        let reviewed = model.binding(&the_member()).unwrap().binding;
        configure(&config, spec(json!({ "destination": "ops@elsewhere.example" })));
        let params = asks(json!({
            "id": "member",
            "purpose": "dashboard",
            "hostKeys": [member.fingerprint()],
            "expect": reviewed,
        }));
        let (code, reason, _) = refusal(model.enroll(params, None).await);
        assert_eq!((code.as_str(), reason), ("DELEGATION_REFUSED", json!("remote-changed")));
        assert!(asked.nothing() && member.reached_by_nothing());
        assert!(hub.files().is_empty());
    });
}

/// Nothing to find.
struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _run_id: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        false
    }
}

#[test]
fn audits_the_enrollment_with_the_remote_id_as_its_only_target() {
    local(async {
        let audit = Rc::new(MemoryAuditSink::default());
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            ..AuthorizerOptions::new(Rc::new(NoResources), OwnershipStore::in_memory())
        });
        let answered = Method::json(&REMOTES_ENROLL_PARAMS_SCHEMA, |_, _| async {
            Ok(json!({ "ok": true }))
        });
        let table = MethodTable::from([("remotes.enroll".to_owned(), answered)]);
        let owner = Principal {
            id: "owner".to_owned(),
            kind: PrincipalKind::Credential,
            credential_id: Some("cred-owner".to_owned()),
            permissions: Permission::ALL.iter().copied().collect(),
            scope: unrestricted(),
            secrets: None,
            capabilities: None,
            disclosures: None,
            feedback_secrets: None,
            expires_at: None,
            device: None,
            mobile_permissions: None,
        };
        let ctx = bind_principal(&MethodContext::default(), owner, RequestMeta::of(AuditTransport::Http));
        let params = json!({
            "id": "member",
            "purpose": "dashboard",
            "hostKeys": [fingerprint()],
            "jumpHostKeys": [],
            "rotate": true,
            "expiresAt": "2027-06-01T00:00:00.000Z",
        });
        let guarded = authorizer.guard(&table);
        (guarded["remotes.enroll"].handle)(params, ctx).await.unwrap();
        let records = audit.records.borrow();
        let record = records
            .iter()
            .find(|record| record.operation.as_deref() == Some("remotes.enroll"))
            .unwrap();
        assert_eq!(record.outcome, AuditOutcome::Succeeded);
        assert_eq!(to_value(&record.target), json!({ "id": "member" }));
        // Its own time is not the expiry's.
        let mut said = to_value(record);
        said.as_object_mut().unwrap().remove("at");
        let said = said.to_string();
        for kept in ["dashboard", "SHA256", "2027"] {
            assert!(!said.contains(kept), "{said}");
        }
    });
}

/// The coordinator over the same method (#1898, #1899). From
/// packages/daemon/test/coordinator-linked-daemons-1898.test.ts.
#[cfg(unix)]
#[test]
fn enrolls_for_the_coordinator_on_behalf_of_an_authenticated_caller_only() {
    local(async {
        let (hub, member) = (Hub::new(), Member::start());
        let (model, asked, _) = model(&hub, Some(&member), spec(json!({})));
        let purposes = row(&model)["purposes"].clone();
        assert_eq!(
            purposes,
            json!({ "dashboard": { "state": "none" }, "coordinator": { "state": "none" } })
        );
        let reviewed = model.binding(&the_member()).unwrap().binding;
        let params = asks(json!({
            "id": "member",
            "purpose": "coordinator",
            "hostKeys": [member.fingerprint()],
            "expect": reviewed,
        }));

        let (code, reason, message) = refusal(model.enroll(params.clone(), None).await);
        assert_eq!((code.as_str(), reason), ("DELEGATION_REFUSED", json!("not-enrolled")));
        assert!(
            message.contains("needs an authenticated caller to own the link"),
            "{message}"
        );
        assert!(asked.nothing() && member.reached_by_nothing());
        assert!(hub.files().is_empty());

        let answer = model.enroll(params.clone(), Some("laptop".to_owned())).await.unwrap();
        assert_eq!(*asked.principals.borrow(), [Some(Coordinator)]);
        let record = read_enrollment(&hub.file("member.coordinator.json"), Coordinator);
        let record = record.unwrap().unwrap();
        assert_eq!(record.enrolled_by.as_deref(), Some("laptop"));
        let row = row(&model);
        assert_eq!(row, to_value(&answer.remote));
        let enrolled = &row["purposes"]["coordinator"];
        assert_eq!(enrolled["state"], "enrolled");
        assert_eq!(enrolled["principalId"], principal_for(Coordinator));
        assert_eq!(enrolled["routeCurrent"], true);
        assert_eq!(enrolled["expiresAt"], json!(record.expires_at));
        assert_eq!(row["enrollment"], json!({ "state": "none" }));
        assert!(!hub.has("member.json"));

        // What was reviewed includes it, so the same review does not enroll again.
        let (_, reason, _) = refusal(model.enroll(params, Some("laptop".to_owned())).await);
        assert_eq!(reason, "remote-changed");
    });
}
