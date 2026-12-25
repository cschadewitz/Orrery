//! How many looks at the host of the secrets there are at once, over all callers, against the TypeScript's:
//! `rust/vectors/server/secrets.rec.mjs`. The last case of packages/daemon/test/secrets-rpc-336.test.ts; the
//! others are among the callers of `reads` and the connections of `sockets`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::future::join_all;
use orrery_base::{Json, json};
use orrery_js::json::stringify;
use orrery_vectors::{Answer, load};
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
