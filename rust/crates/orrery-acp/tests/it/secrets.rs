//! A session's use of a secret is decided before its host reads anything: the session's part of
//! packages/daemon/test/secret-use-authority-336.test.ts. What decides here is a stand-in for the credentials
//! of the run's owner, with one grant: orrery-auth has the decision's rules.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, OrreryError};
use orrery_contracts::agents::OpenSessionOptions;
use orrery_contracts::agents::model::{HostSpec, SshHost as SshSpec};
use orrery_contracts::agents::secrets::{AuthorizeSecretUse, SecretUse};
use orrery_guards::secrets::secret_host_binding;
use orrery_hosts::{SshHost, SshHostOptions};
use orrery_testkit::{TempWorkspace, local};
use serde_json::json;

use crate::common::{Here, agent, options, typed};

/// Grants `token` on the endpoint `binding`, and remembers what it was asked.
fn grant(binding: String) -> (AuthorizeSecretUse, Rc<RefCell<Vec<SecretUse>>>) {
    let asked = Rc::<RefCell<Vec<SecretUse>>>::default();
    let uses_seen = asked.clone();
    let decide: AuthorizeSecretUse = Rc::new(move |uses| {
        uses_seen.borrow_mut().extend(uses.iter().cloned());
        let refused = uses
            .into_iter()
            .find(|its| its.secret != "token" || its.host_binding != binding);
        Box::pin(async move {
            let Some(its) = refused else { return Ok(()) };
            let details = json!({ "secret": its.secret, "hostId": its.host_id, "reason": "unauthorized" });
            Err(OrreryError::new(ErrorCode::ConfigInvalid, "not granted to this run").with_details(details))
        })
    });
    (decide, asked)
}

#[test]
fn a_host_id_pointed_at_another_endpoint_is_refused_before_ssh_starts() {
    local(async {
        let dir = TempWorkspace::new();
        let started = dir.join("ssh-started");
        let ssh = dir.script("ssh", &format!("touch '{}'\nexit 1", started.display()));
        let spec = |host: &str| {
            let mut spec = SshSpec::new("build-box".to_owned(), host.to_owned());
            spec.ssh_binary = ssh.to_str().unwrap().to_owned();
            spec.remote_shell = "sh -c".to_owned();
            spec
        };
        // Granted while build-box was old.example.
        let (decide, asked) = grant(secret_host_binding(&HostSpec::Ssh(spec("old.example"))));
        let open = async |host: &str| {
            let its_agent = agent(json!({ "id": "claude", "command": "agent", "env": { "T": { "secret": "token" } } }));
            let options = OpenSessionOptions {
                host: Rc::new(SshHost::new(spec(host), SshHostOptions::default())),
                cwd: "/".to_owned(),
                secrets: Some(typed(
                    json!({ "token": { "host": "build-box", "provider": "env", "name": "ORRERY_TOKEN" } }),
                )),
                authorize_secret_use: Some(decide.clone()),
                ..options(&Here::new(), its_agent)
            };
            open_acp_session(options).await.err().expect("no session")
        };
        // Same id, new machine: refused at the decision, before the host reads anything.
        let error = open("new.example").await;
        assert_eq!(error.code(), &ErrorCode::ConfigInvalid);
        assert_eq!(error.detail("reason"), Some(&json!("unauthorized")));
        assert_eq!(error.detail("hostId"), Some(&json!("build-box")));
        assert!(!started.exists());
        // The binding it was granted for still passes the decision and reaches ssh.
        let error = open("old.example").await;
        assert_eq!(error.code(), &ErrorCode::AgentTransport);
        assert!(started.exists());

        let asked = asked.borrow();
        assert_eq!(asked.len(), 2);
        assert_ne!(asked[0].host_binding, asked[1].host_binding);
        for its in &*asked {
            assert_eq!((&*its.secret, &*its.provider), ("token", "env"));
            assert_eq!((&*its.host_id, &*its.agent_id), ("build-box", "claude"));
            assert_eq!(
                (&its.purpose, &its.destination, &its.source_binding),
                (&None, &None, &None)
            );
        }
    });
}

/// One refused use refuses the open, whatever else was granted; and without a decision there is none to use.
#[test]
fn a_refused_session_reads_nothing_and_starts_nothing() {
    local(async {
        let dir = TempWorkspace::new();
        dir.write("value", "value-that-must-not-be-read-0123");
        let host = Here::new();
        let file = json!({ "host": "local", "provider": "file", "path": dir.join("value") });
        let (decide, asked) = grant(secret_host_binding(orrery_contracts::agents::AgentHost::spec(&*host)));
        for (decide, reason) in [
            (Some(decide), "not granted to this run"),
            (None, "no server-verified authority"),
        ] {
            let env = json!({ "A": { "secret": "token" }, "B": { "secret": "other" } });
            let read = Rc::<RefCell<Vec<String>>>::default();
            let told = read.clone();
            let options = OpenSessionOptions {
                secrets: Some(typed(json!({ "token": file, "other": file }))),
                authorize_secret_use: decide,
                on_secret_values: Some(Rc::new(move |values| told.borrow_mut().extend_from_slice(values))),
                ..options(
                    &host,
                    agent(json!({ "id": "claude", "command": "/bin/true", "env": env })),
                )
            };
            let error = open_acp_session(options).await.err().expect("no session");
            assert_eq!(error.detail("reason"), Some(&json!("unauthorized")));
            assert!(error.message().contains(reason), "{}", error.message());
            assert!(!format!("{error} {error:?}").contains("value-that"));
            assert!(host.processes.borrow().is_empty() && read.borrow().is_empty());
        }
        assert_eq!(asked.borrow().len(), 2);
    });
}
