//! What a session's `claude` is given from secret references (#1126), read on this machine.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::json;
use orrery_claude::secrets::claude_sdk_secrets;
use orrery_contracts::agents::secrets::{
    AgentSecretDelivery, AuthorizeSecretUse, SecretSpawnOptions, SessionSecretPlan,
};
use orrery_hosts::local_host::LocalHost;
use orrery_model::SecretsConfig;
use pretty_assertions::assert_eq;

use crate::support::{TempDir, agent, chmod, run};

struct Given {
    dir: TempDir,
    host: LocalHost,
    secrets: SecretsConfig,
}

/// A secret in a private file, and one that nothing refers to in a variable of the daemon's.
fn given() -> Given {
    let dir = TempDir::new();
    let file = dir.write("token", "s3cr3t\n");
    chmod(&file, 0o600);
    let secrets = orrery_js::json::from_value(json!({
        "token": { "host": "local", "provider": "file", "path": file },
        "other": { "host": "local", "provider": "env", "name": "ORRERY_OTHER_TOKEN" },
    }));
    Given {
        dir,
        host: LocalHost::new(orrery_model::LocalHost::new("local".to_owned())),
        secrets: secrets.unwrap(),
    }
}

fn spec() -> orrery_model::AgentSpec {
    agent(json!({
        "env": { "PLAIN": "1", "TOKEN": { "secret": "token" }, "AGAIN": { "secret": "token" } },
        "mcpServers": [
            { "name": "gh", "command": "gh-mcp", "args": ["--ro"], "env": { "GH": { "secret": "token" }, "MODE": "ro" } },
        ],
    }))
}

#[test]
fn reads_each_secret_once_allowed_and_fills_only_the_variables_that_name_it() {
    run(async {
        let given = given();
        let asked = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&asked);
        let allow: AuthorizeSecretUse = Rc::new(move |uses| {
            seen.borrow_mut().extend(uses.into_iter().map(|used| used.secret));
            Box::pin(std::future::ready(Ok(())))
        });
        let read = claude_sdk_secrets(&given.host, &spec(), Some(&given.secrets), Some(&allow), None).await;
        let read = read.unwrap();
        assert_eq!(*asked.borrow(), ["token"]);
        assert_eq!(json!(read.env), json!({ "TOKEN": "s3cr3t", "AGAIN": "s3cr3t" }));
        assert_eq!(read.withheld, ["ORRERY_OTHER_TOKEN"]);
        assert_eq!(read.values, ["s3cr3t"]);
        let [server] = read.mcp_servers.as_slice() else {
            panic!("one server");
        };
        assert_eq!((server.name.as_str(), server.command.as_str()), ("gh", "gh-mcp"));
        assert_eq!(server.args, ["--ro"]);
        assert_eq!(json!(server.env), json!({ "GH": "s3cr3t", "MODE": "ro" }));
    });
}

#[test]
fn reads_nothing_that_nobody_allowed_or_that_would_be_delivered_another_way() {
    struct Brokered;
    impl AgentSecretDelivery for Brokered {
        fn kind(&self) -> &str {
            "broker"
        }
        fn spawn_options(&self, plan: &SessionSecretPlan) -> SecretSpawnOptions {
            SecretSpawnOptions {
                secrets: Some(plan.deliveries.clone()),
                withheld_env: None,
            }
        }
    }
    run(async {
        let given = given();
        // Were it read, this would be the error.
        std::fs::remove_file(given.dir.join("token")).unwrap();
        let refused = claude_sdk_secrets(&given.host, &spec(), Some(&given.secrets), None, None).await;
        let refused = refused.err().unwrap();
        assert!(!refused.message().contains("no such file"), "{}", refused.message());

        let allow: AuthorizeSecretUse = Rc::new(|_| Box::pin(std::future::ready(Ok(()))));
        let delivery = Some(Rc::new(Brokered) as Rc<dyn AgentSecretDelivery>);
        let refused = claude_sdk_secrets(&given.host, &spec(), Some(&given.secrets), Some(&allow), delivery).await;
        let refused = refused.err().unwrap();
        assert_eq!(refused.code().as_str(), "NOT_SUPPORTED");
        assert_eq!(
            refused.message(),
            "agent claude-sdk has driver: claude-agent-sdk, which delivers secrets only as environment variables; this \
             session's secret delivery is 'broker'."
        );
    });
}
