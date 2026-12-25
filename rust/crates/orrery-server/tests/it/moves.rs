//! What a caller is told while things move under a list or between two calls, against what the TypeScript
//! daemon told, audited and read: `rust/vectors/server/moves.rec.mjs`.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use futures_util::FutureExt;
use orrery_auth::credentials::IssueOptions;
use orrery_base::{Json, json};
use orrery_js::json::stringify;
use orrery_model::{OrreryEventInput, WorkflowDefinition};
use orrery_protocol::ConfigDocument;
use orrery_store::EventStore;
use orrery_vectors::{Answer, load};
use serde::Deserialize;

use crate::support::run;
use crate::world::{Opened, Opening, World, open};

#[derive(Deserialize)]
struct Script {
    caller: String,
    steps: Vec<Step>,
}

/// One thing done: a call, something arranged for the next one, a credential issued, or something that
/// happens.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    call: Option<(String, Json)>,
    r#as: Option<String>,
    /// Tells of the call which runs its page has, where the rows themselves are told elsewhere.
    #[serde(default)]
    ids: bool,
    /// A call with each cursor in turn, until there is none.
    walk: Option<(String, Json)>,
    crowd: Option<usize>,
    during: Option<VecDeque<Waiting>>,
    issue: Option<String>,
    ttl_ms: Option<i64>,
    #[serde(flatten)]
    what: Happening,
}

/// What happens at the first read of this run by this letter.
#[derive(Deserialize)]
pub struct Waiting {
    at: (String, char),
    #[serde(flatten)]
    what: Happening,
}

#[derive(Deserialize)]
pub struct Happening {
    forget: Option<(String, String)>,
    record: Option<(String, String)>,
    append: Option<Json>,
    /// Stores a version of a workflow.
    define: Option<WorkflowDefinition>,
    /// Has the host of the secrets be another machine.
    rebind: Option<String>,
    /// A standing answer of an agent's, which is written beside the configuration.
    sidecar: Option<String>,
    revoke: Option<bool>,
    /// Revokes the credential that was issued last under this name.
    end: Option<String>,
    advance: Option<i64>,
}

/// All of it is done by the time this returns, since no part of it waits for anything.
pub fn happen(opened: &Opened, what: Happening) {
    if let Some((run_id, owner)) = what.forget {
        opened.ownership.forget(&run_id, &owner).unwrap();
    }
    if let Some((run_id, owner)) = what.record {
        opened.ownership.record(&run_id, &owner).unwrap();
    }
    if let Some(event) = what.append {
        let event: OrreryEventInput = serde_json::from_value(event).unwrap();
        opened.events.append(event).now_or_never().unwrap().unwrap();
    }
    if let Some(definition) = what.define {
        let kept = opened.stores.workflows.put(&definition);
        kept.now_or_never().unwrap().unwrap();
    }
    if let Some(host) = what.rebind {
        let mut secrets = opened.secrets.borrow_mut();
        let mut spec = serde_json::to_value(&*secrets).unwrap();
        spec["host"] = json!(host);
        *secrets = serde_json::from_value(spec).unwrap();
    }
    if let Some(text) = what.sidecar {
        std::fs::write(opened.config_dir.path().join("orrery.permissions.json"), text).unwrap();
        let config = opened.config.clone();
        tokio::task::spawn_local(async move { config.announce(ConfigDocument::Permissions).await.unwrap() });
    }
    if what.revoke == Some(true) {
        let revoked = opened.credentials.revoke(&opened.issued.credential.id);
        assert!(revoked.now_or_never().unwrap().unwrap());
    }
    if let Some(name) = what.end {
        let id = opened.credential_of(&name);
        let revoked = opened.credentials.revoke(&id);
        assert!(revoked.now_or_never().unwrap().unwrap());
    }
    if let Some(ms) = what.advance {
        opened.clock.advance(ms);
    }
}

/// Does each of what is put here once, in turn, at the first read of its run by its letter.
pub fn arrange(opened: &Rc<Opened>) -> Rc<RefCell<VecDeque<Waiting>>> {
    let waiting: Rc<RefCell<VecDeque<Waiting>>> = Rc::default();
    let (watched, arranged) = (Rc::downgrade(opened), waiting.clone());
    *opened.events.during.borrow_mut() = Some(Rc::new(move |run_id, letter| {
        let next = {
            let mut arranged = arranged.borrow_mut();
            let due = arranged
                .front()
                .is_some_and(|next| next.at.0 == run_id && next.at.1 == letter);
            if due { arranged.pop_front() } else { None }
        };
        if let (Some(next), Some(opened)) = (next, watched.upgrade()) {
            happen(&opened, next.what);
        }
    }));
    waiting
}

fn page(result: &Json) -> Json {
    let runs = result["runs"].as_array().unwrap().iter();
    let ids: Vec<&str> = runs.map(|run| run["id"].as_str().unwrap()).collect();
    let mut page = vec![json!(ids.join(" ")), result["total"].clone()];
    page.extend(result.get("nextCursor").cloned());
    Json::Array(page)
}

async fn play(world: &World, script: Script) -> Vec<Json> {
    let opened = Rc::new(open(world, &script.caller, Opening::default()).await);
    let waiting = arrange(&opened);
    let mut tokens: HashMap<String, String> = HashMap::new();
    let mut told = Vec::new();
    for step in script.steps {
        let token = match step.r#as.as_deref() {
            None => Some(opened.issued.token.clone()),
            Some("nobody") => None,
            Some(name) => Some(tokens.get(name).cloned().unwrap_or_else(|| name.to_owned())),
        };
        if let Some(during) = step.during {
            *waiting.borrow_mut() = during;
        } else if let Some(name) = step.issue {
            let options = IssueOptions {
                ttl_ms: step.ttl_ms,
                ..world.callers[&name].options()
            };
            let issued = opened.credentials.issue(options).await.unwrap();
            opened.name(&name, &issued.credential.id);
            tokens.insert(name, issued.token);
        } else if let Some(count) = step.crowd {
            opened.crowd(world, count).await;
        } else if let Some((method, mut params)) = step.walk {
            loop {
                let answer = opened.call_as(token.as_deref(), &method, &params).await;
                told.push(page(&answer["result"]));
                match answer["result"].get("nextCursor") {
                    Some(cursor) => params["cursor"] = cursor.clone(),
                    None => break,
                }
            }
        } else if let Some((method, params)) = step.call {
            let answer = opened.call_as(token.as_deref(), &method, &params).await;
            told.push(if step.ids { page(&answer["result"]) } else { answer });
            assert!(waiting.borrow().is_empty(), "not everything arranged came to pass");
        } else {
            happen(&opened, step.what);
        }
    }
    *opened.events.during.borrow_mut() = None;
    Rc::into_inner(opened).unwrap().close().await;
    told
}

#[test]
fn lists_and_calls_answer_the_same_while_things_move() {
    let world = World::recorded();
    load("server/moves.scripts").check_values(|case| {
        let told = run(play(&world, case.input()));
        Answer::Output(stringify(&json!(told)))
    });
}
