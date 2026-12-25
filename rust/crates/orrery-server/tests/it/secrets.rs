//! How many looks at the host of the secrets there are at once, over all callers, against the TypeScript's:
//! `rust/vectors/server/secrets.rec.mjs`. The last case of packages/daemon/test/secrets-rpc-336.test.ts; the
//! others are among the callers of `reads` and the connections of `sockets`. And the bound of
//! packages/daemon/test/secrets-read-336.test.ts, over ssh processes that are really started.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use futures_util::future::join_all;
use indexmap::IndexMap;
use orrery_auth::principal::local_principal;
use orrery_base::{Json, Result, json};
use orrery_config::{SecretsReadModel, SecretsSource};
use orrery_contracts::agents::AgentHost;
use orrery_contracts::agents::model::SshHost as SshSpec;
use orrery_hosts::{SshHost, SshHostOptions};
use orrery_js::json::{stringify, to_value};
use orrery_model::SecretDefinition;
use orrery_testkit::{TempWorkspace, until};
use orrery_vectors::{Answer, load};
use pretty_assertions::assert_eq;
use serde::Deserialize;

use crate::support::run;
use crate::world::{Opening, World, open};

/// Whose checks there are, and of whom none is let in; null for the caller that the daemon was opened for.
#[derive(Deserialize)]
struct Checks {
    checks: Vec<Option<String>>,
    refused: Vec<Option<String>>,
}

fn sorted(answers: &[Json]) -> Vec<String> {
    let mut lines: Vec<String> = answers.iter().map(stringify).collect();
    lines.sort();
    lines
}

async fn busy(world: &World, Checks { checks, refused }: Checks) -> Json {
    let opened = open(world, "one-secret", Opening::default()).await;
    let mut tokens = BTreeMap::from([(None, opened.issued.token.clone())]);
    for name in checks.iter().chain(&refused).flatten() {
        if tokens.contains_key(&Some(name.clone())) {
            continue;
        }
        let issued = opened.credentials.issue(world.callers[name].options()).await.unwrap();
        opened.name(name, &issued.credential.id);
        tokens.insert(Some(name.clone()), issued.token);
    }
    let params = json!({ "id": "key" });
    let check = |name: &Option<String>| opened.post(Some(&tokens[name]), "secrets.check", &params);

    opened.events.held.set(true);
    let denied = sorted(&join_all(refused.iter().map(check)).await);
    let early = RefCell::new(Vec::new());
    let all = join_all(checks.iter().map(|name| async {
        let answer = check(name).await;
        if opened.events.held.get() {
            early.borrow_mut().push(answer.clone());
        }
        answer
    }));
    let release = async {
        // The ones past the bound are answered while every other one is still waiting for the host.
        while early.borrow().len() < checks.len() - orrery_config::secrets_model::MAX_REMOTE_CHECKS {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let early = sorted(&early.borrow());
        opened.events.held.set(false);
        early
    };
    let (all, early) = tokio::join!(all, release);
    let read = opened.events.take();
    let after = check(&None).await;
    let mut audited = opened.records(Some("secrets.check"));
    audited.sort();
    let told = json!({
        "denied": denied,
        "early": early,
        "all": sorted(&all),
        "read": read,
        "after": after,
        "audited": audited,
    });
    opened.close().await;
    told
}

#[test]
fn looks_at_the_host_only_so_often_at_once_over_all_callers() {
    let world = World::recorded();
    load("server/secrets.busy").check_values(|case| Answer::Output(stringify(&run(busy(&world, case.input())))));
}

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
