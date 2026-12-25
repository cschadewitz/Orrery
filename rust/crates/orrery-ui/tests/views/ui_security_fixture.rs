//! From packages/daemon/test/ui-security-fixture.ts.
//!
//! The agent-ui security suite's daemon (#1975): one credential for each preset and each kind of
//! restricted scope, all of which may hold views.
//!
//! Every viewer is a person: their credential holds all four view grants. Each also has an
//! agent: a second credential for the same principal with the same reads and scope and, of the
//! view grants, only a proposer's (`ui.read`, `ui.propose`).
//!
//! The TypeScript's daemon also serves the store of `ui-data-fixture.ts`: an orchestrator, a plan
//! service and a read model over them. This crate's tests cannot make those, so the cases about what is
//! in the store are not here, and where a case only needs a source that answers, `runs_list` is it.

use std::path::PathBuf;
use std::rc::Rc;

use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::{
    Grant, Permission, PresetName, ResourceScope, RunScope, UI_PERMISSIONS, UI_PROPOSER_PERMISSIONS, unrestricted,
};
use orrery_auth::{Method, MethodTable};
use orrery_base::{Clock, FakeClock, Json, json};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::ui_view::seal_ui_spec;
use orrery_js::date;
use orrery_js::json::{parse, parse_slice, stringify};
use orrery_model::{UiViewAuthorPerson, UiViewEventInput, UiViewEventViewCreated};
use orrery_protocol::generated::runs::RUNS_LIST_PARAMS_SCHEMA;
use orrery_protocol::runs::{RunsListPlace, runs_list_cursor};
use orrery_protocol::{UI_DATA_QUERY_METHOD, UI_DATA_QUERY_RESULT_SCHEMA, UI_VIEWS_LIST_RESULT_SCHEMA};
use orrery_store::{InMemoryUiViewJournal, UiViewAppendOptions, UiViewJournal, UiViewJournalOptions};

use crate::client::post;
use crate::support::*;

const NOON: &str = "2026-12-10T12:00:00.000Z";

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../packages/protocol/fixtures/agent-ui-v1")
}

/// A fixture's text.
pub fn fixture_text(file: &str) -> String {
    std::fs::read_to_string(fixtures().join(file)).unwrap()
}

pub fn read_fixture(file: &str) -> Json {
    parse(&fixture_text(file)).unwrap()
}

pub fn fixture_files(dir: &str) -> Vec<String> {
    let entries = std::fs::read_dir(fixtures().join(dir)).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let files = names.filter(|name| name.ends_with(".json"));
    sorted(files.map(|name| format!("{dir}/{name}")).collect())
}

/// What a credential with a restricted scope may be issued of the viewer preset: no workspace-wide grant.
const SCOPED_READS: &[Permission] = &[
    Permission::RunsRead,
    Permission::ArtifactsRead,
    Permission::WorkflowsRead,
];

pub struct Viewer {
    pub name: &'static str,
    pub principal: &'static str,
    pub permissions: Vec<Permission>,
    scope: ResourceScope,
}

/// Who looks at the fixture views: each preset as it is issued, and each kind of restricted
/// scope the scope matrix of #1968 names. Every one may read and write views; what a view shows
/// each of them is the rest of its grants.
pub fn viewers() -> Vec<Viewer> {
    let preset = |name, principal, preset: PresetName| Viewer {
        name,
        principal,
        permissions: preset.permissions(),
        scope: preset.scope(),
    };
    let scoped = |name, principal, permissions, scope| Viewer {
        name,
        principal,
        permissions,
        scope,
    };
    let owned = ResourceScope {
        runs: RunScope::Owned,
        ..unrestricted()
    };
    vec![
        preset("owner", "owner", PresetName::Owner),
        preset("operator", "operator", PresetName::Operator),
        preset("viewer", "viewer", PresetName::Viewer),
        preset("client", "alice", PresetName::Client),
        scoped(
            "workflowScoped",
            "auditor",
            SCOPED_READS.to_vec(),
            ResourceScope {
                workflows: Grant::Only(vec!["gated".to_owned()]),
                ..unrestricted()
            },
        ),
        scoped("ownedRuns", "bob", SCOPED_READS.to_vec(), owned.clone()),
        scoped(
            "planScoped",
            "carol",
            [PresetName::Client.permissions(), vec![Permission::PlanRead]].concat(),
            ResourceScope {
                plans: Some(Grant::Only(vec!["sso".to_owned()])),
                ..owned
            },
        ),
        scoped("runsOnly", "reader", vec![Permission::RunsRead], unrestricted()),
        scoped("nothing", "nobody", Vec::new(), unrestricted()),
    ]
}

/// The principal of a viewer.
pub fn principal_named(name: &str) -> &'static str {
    let viewer = viewers().into_iter().find(|viewer| viewer.name == name);
    viewer.unwrap().principal
}

/// Where a run is in the order of `runs.list`.
fn place(run: &Json) -> RunsListPlace<'_> {
    RunsListPlace {
        created_at: run["createdAt"].as_str().unwrap(),
        id: run["id"].as_str().unwrap(),
    }
}

/// `runs.list` over `count` finished runs, newest first: what a view's bindings read.
pub fn runs_list(count: usize) -> Served {
    let start = instant(NOON);
    let run = |index: usize| {
        json!({
            "id": format!("run-bulk-{index:05}"),
            "name": format!("Run {index}"),
            "workflowId": if index.is_multiple_of(2) { "other" } else { "gated" },
            "workflowVersion": "1",
            "status": if index.is_multiple_of(5) { "failed" } else { "succeeded" },
            "createdAt": date::to_iso_string(start - 1000 * index as i64),
        })
    };
    let all: Rc<Vec<Json>> = Rc::new((0..count).map(run).collect());
    let method = Method::json(&RUNS_LIST_PARAMS_SCHEMA, move |params, _| {
        let all = all.clone();
        async move {
            let status = params.get("status").and_then(Json::as_array);
            let matching = all
                .iter()
                .filter(|run| status.is_none_or(|status| status.contains(&run["status"])));
            let matching: Vec<&Json> = matching.collect();
            let cursor = params.get("cursor").and_then(Json::as_str);
            let from = cursor.map_or(0, |cursor| {
                let last = matching.iter().position(|run| runs_list_cursor(place(run)) == cursor);
                last.unwrap() + 1
            });
            let limit = params
                .get("limit")
                .map_or(100, |limit| limit.as_u64().unwrap() as usize);
            let page: Vec<&&Json> = matching.iter().skip(from).take(limit).collect();
            let mut answer = json!({ "runs": page, "total": matching.len(), "asOf": date::to_iso_string(start) });
            if from + limit < matching.len() {
                answer["nextCursor"] = json!(runs_list_cursor(place(matching[from + limit - 1])));
            }
            Ok(answer)
        }
    });
    Served::only(MethodTable::from_iter([("runs.list".to_owned(), method)]))
}

/// A viewer's two tokens.
struct Pair {
    name: &'static str,
    person: String,
    agent: String,
}

#[derive(Default)]
pub struct SecurityDaemonOptions {
    pub served: Served,
    /// The clock the store's own times come from, when it has one.
    pub clock: Option<FakeClock>,
    /// What a journal may hold that no save would write: put there before the daemon reads it.
    pub stored: Vec<(&'static str, Json)>,
}

pub struct SecurityDaemon {
    pub daemon: Daemon,
    tokens: Vec<Pair>,
    /// The ids of the stored views.
    pub stored: Vec<String>,
}

pub async fn security_daemon(options: SecurityDaemonOptions) -> SecurityDaemon {
    // On one clock, as its journal is: by the real one, a draft stored here expires 14 days on.
    let clock = Rc::new(options.clock.unwrap_or_else(|| FakeClock::at(instant(NOON))));
    let journal = InMemoryUiViewJournal::new(UiViewJournalOptions {
        clock: Some(clock.clone()),
        logger: None,
    });
    let mut stored = Vec::new();
    for (owner, spec) in options.stored {
        let view_id = new_id_at(IdPrefix::UiView, clock.now().try_into().unwrap());
        let sealed = seal_ui_spec(&spec).unwrap();
        let author = UiViewAuthorPerson {
            principal: owner.to_owned(),
            credential_id: None,
        };
        let created = UiViewEventViewCreated {
            view_id: view_id.clone(),
            owner: owner.to_owned(),
            title: "A view".to_owned(),
            spec: sealed.spec,
            digest: sealed.digest,
            note: None,
        };
        let input = UiViewEventInput::new(author, created);
        journal
            .append(&view_id, input, UiViewAppendOptions::default())
            .await
            .unwrap();
        stored.push(view_id);
    }

    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let mut tokens = Vec::new();
    for viewer in viewers() {
        let issue = |views: &[Permission]| {
            let reads = viewer.permissions.iter().copied();
            let mut permissions: Vec<Permission> = reads.filter(|grant| !grant.as_str().starts_with("ui.")).collect();
            permissions.extend_from_slice(views);
            credentials.issue(IssueOptions {
                principal: viewer.principal.to_owned(),
                permissions: Some(permissions),
                scope: Some(viewer.scope.clone()),
                ..IssueOptions::default()
            })
        };
        tokens.push(Pair {
            name: viewer.name,
            person: issue(UI_PERMISSIONS).await.unwrap().token,
            // The same principal, reads and scope, and only a proposer's view grants.
            agent: issue(UI_PROPOSER_PERMISSIONS).await.unwrap().token,
        });
    }
    let daemon = Daemon::start(Serving {
        journal: Rc::new(journal),
        read_only: false,
        clock,
        credentials,
        served: options.served,
    })
    .await;
    SecurityDaemon { daemon, tokens, stored }
}

fn request(method: &str, params: Json) -> String {
    stringify(&json!({ "kind": "request", "id": 1, "method": method, "params": params }))
}

impl SecurityDaemon {
    fn pair(&self, who: &str) -> &Pair {
        self.tokens.iter().find(|pair| pair.name == who).unwrap()
    }

    /// The person's own token.
    pub fn token(&self, who: &str) -> &str {
        &self.pair(who).person
    }

    /// Their agent's.
    pub fn agent_token(&self, who: &str) -> &str {
        &self.pair(who).agent
    }

    /// A raw request body on a token: what any client on the network can send.
    pub async fn send(&self, token: &str, body: &str) -> Json {
        let (_, answer) = post(&self.daemon.handle, Some(token), body).await;
        parse_slice(&answer).unwrap()
    }

    pub async fn call(&self, who: &str, method: &str, params: Json) -> Json {
        self.send(self.token(who), &request(method, params)).await
    }

    /// The same call on `who`'s agent credential: a caller that may only propose.
    pub async fn agent(&self, who: &str, method: &str, params: Json) -> Json {
        self.send(self.agent_token(who), &request(method, params)).await
    }

    /// A call that must not be refused: its result.
    #[track_caller]
    pub fn good(&self, who: &str, method: &str, params: Json) -> impl Future<Output = Json> {
        self.daemon.good(self.token(who), method, params)
    }

    /// A view `who`'s agent proposed, whose first revision is `spec`.
    pub async fn propose(&self, who: &str, spec: Json) -> String {
        self.daemon.saved(self.agent_token(who), spec).await
    }

    /// A view `who` saved themselves, whose first revision is `spec`.
    pub async fn save(&self, who: &str, spec: Json) -> String {
        self.daemon.saved(self.token(who), spec).await
    }

    pub async fn remove(&self, who: &str, view_id: &str) {
        self.good(who, "ui.views.delete", json!({ "viewId": view_id })).await;
    }

    pub async fn query(&self, who: &str, view_id: &str) -> Json {
        let params = json!({ "viewId": view_id, "revision": 1 });
        let answered = self.good(who, UI_DATA_QUERY_METHOD, params).await;
        read(&UI_DATA_QUERY_RESULT_SCHEMA, &answered)
    }

    /// Save `spec` as `who`, read its data, and remove it again (a person holds few drafts).
    pub async fn shown(&self, who: &str, spec: &Json) -> Json {
        let view_id = self.save(who, spec.clone()).await;
        let result = self.query(who, &view_id).await;
        self.remove(who, &view_id).await;
        result
    }

    pub async fn views(&self, who: &str) -> Json {
        let listed = self.good(who, "ui.views.list", json!({})).await;
        read(&UI_VIEWS_LIST_RESULT_SCHEMA, &listed)["views"].take()
    }

    /// What the guard has recorded since `from`.
    pub fn audited(&self, from: usize) -> Vec<Json> {
        records(&self.daemon.audit, from)
    }

    pub fn audit_length(&self) -> usize {
        self.daemon.audit.records.borrow().len()
    }
}
