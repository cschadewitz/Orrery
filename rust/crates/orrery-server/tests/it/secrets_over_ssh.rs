//! The bound of packages/daemon/test/secrets-read-336.test.ts, over ssh processes that are really started.
//! The `ssh` is a script, which only Unix can start.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::principal::local_principal;
use orrery_base::{Result, json};
use orrery_config::{SecretsReadModel, SecretsSource};
use orrery_contracts::agents::AgentHost;
use orrery_contracts::agents::model::SshHost as SshSpec;
use orrery_hosts::{SshHost, SshHostOptions};
use orrery_js::json::to_value;
use orrery_model::SecretDefinition;
use orrery_testkit::{TempWorkspace, until};
use pretty_assertions::assert_eq;

use crate::support::run;

/// One secret on one host, which is reached by the ssh of the test.
struct OneSecret(Rc<SshHost>);

impl SecretsSource for OneSecret {
    fn secrets(&self) -> IndexMap<String, SecretDefinition> {
        let key = json!({ "key": { "host": "box", "provider": "file", "path": "/etc/orrery/key" } });
        serde_json::from_value(key).unwrap()
    }
    fn has_host(&self, id: &str) -> bool {
        id == "box"
    }
    fn host(&self, _: &str) -> Result<Rc<dyn AgentHost>> {
        Ok(self.0.clone())
    }
}

#[test]
fn a_check_past_the_bound_is_busy_and_starts_no_ssh_process() {
    run(async {
        let dir = TempWorkspace::new();
        let (count, gate) = (dir.join("count"), dir.join("go"));
        // An `ssh` that counts each start, holds it until the test lets go, and then prints a great deal.
        let script = format!(
            "echo started >> '{}'\nwhile [ ! -e '{}' ]; do sleep 0.02; done\nprintf '%0100000d' 0\nexit 0",
            count.display(),
            gate.display()
        );
        let mut spec = SshSpec::new("box".to_owned(), "box.example".to_owned());
        spec.ssh_binary = dir.script("ssh", &script).to_str().unwrap().to_owned();
        let options = SshHostOptions {
            sftp: false,
            ..SshHostOptions::default()
        };
        let source = Rc::new(OneSecret(Rc::new(SshHost::new(spec, options))));
        let model = SecretsReadModel::with_limit(move || source.clone(), 2);
        let owner = local_principal();
        let check = async || to_value(&model.check(&owner, "key").await.unwrap());
        let started = || std::fs::read_to_string(&count).unwrap_or_default().lines().count();
        let there = json!({ "id": "key", "host": "box", "available": true });
        let busy = json!({ "id": "key", "host": "box", "available": false, "reason": "busy" });

        let past = async {
            until(|| started() == 2).await;
            // Both places are taken: the next ones answer at once, and start nothing.
            assert_eq!(tokio::join!(check(), check()), (busy.clone(), busy.clone()));
            assert_eq!(started(), 2);
            dir.write("go", "");
        };
        let (first, second, ()) = tokio::join!(check(), check(), past);
        assert_eq!((first, second), (there.clone(), there.clone()));
        // The places are free again.
        assert_eq!(check().await, there);
        assert_eq!(started(), 3);
    });
}
