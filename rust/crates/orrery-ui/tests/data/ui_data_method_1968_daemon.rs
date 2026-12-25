//! packages/daemon/test/ui-data-method-1968.test.ts
//!
//! `ui.data.query` through the real transports, guard and credential store (#1968): a stored
//! revision of the caller's own view, each binding read as the caller. Synthetic credentials only.

use std::rc::Rc;

use orrery_auth::credentials::{CredentialStore, Issued};
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope, UI_PROPOSER_PERMISSIONS};
use orrery_base::{Clock, Json, json};
use orrery_core::ids::{IdPrefix, new_id, new_id_at};
use orrery_core::ui_view::seal_ui_spec;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::features::only_features;
use orrery_protocol::agent_ui_example::UI_EXAMPLE_SPEC;
use orrery_protocol::agent_ui_limits::UI_DATA_LIMITS;
use orrery_protocol::*;
use orrery_server::methods_for;
use orrery_store::{InMemoryUiViewJournal, UiViewAppendOptions, UiViewJournal, UiViewJournalOptions};
use orrery_testkit::{assert_includes, local};
use orrery_ui::view_service::{UiViewService, UiViewServiceOptions};

use crate::daemon::{Daemon, Serving, code, fixture, fixture_text, issue, preset, read};
use crate::ui_data_fixture::Fixture;

fn example() -> Json {
    parse(UI_EXAMPLE_SPEC).unwrap()
}

/// `{ ...UI_EXAMPLE_SPEC, ...more }`.
fn example_with(more: Json) -> Json {
    let mut spec = example();
    spec.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    spec
}

/// The run-detail fixture, about `run_id`.
fn run_detail(run_id: &str) -> Json {
    let text = fixture_text("valid/run-detail.json");
    parse(&text.replace("run_01JABCDEFGHJKMNPQRSTVWXYZ0", run_id)).unwrap()
}

/// Run a test with only these flags on. They decide what an owner credential is issued with.
fn with(flags: &[&str], test: impl Future<Output = ()>) {
    let _on = only_features(flags);
    local(test);
}

fn with_the_flag(test: impl Future<Output = ()>) {
    with(&["agent-ui"], test);
}

fn journal(f: &Fixture) -> Rc<dyn UiViewJournal> {
    Rc::new(InMemoryUiViewJournal::new(UiViewJournalOptions {
        clock: Some(Rc::new(f.clock.clone())),
        ..UiViewJournalOptions::default()
    }))
}

/// What a journal may hold that no save would write: put there before the daemon reads it.
async fn store(f: &Fixture, journal: &Rc<dyn UiViewJournal>, owner: &str, spec: &Json) -> String {
    let view_id = new_id_at(IdPrefix::UiView, f.clock.now() as u64);
    let sealed = seal_ui_spec(spec).unwrap();
    let created = json!({
        "type": "view.created",
        "author": { "kind": "person", "principal": owner },
        "payload": {
            "viewId": view_id,
            "owner": owner,
            "title": "A view",
            "spec": sealed.spec,
            "digest": sealed.digest,
        },
    });
    let created = from_value(created).unwrap();
    let appended = journal.append(&view_id, created, UiViewAppendOptions::default()).await;
    appended.unwrap();
    view_id
}

struct Issue {
    owner: Issued,
    /// The owner's agent: the same principal, every read a view could show, and of the view grants
    /// only a proposer's. It may read specs and propose, and may not have a view resolved.
    proposer: Issued,
    /// Another person who may read everything, and has views of their own.
    other: Issued,
    /// Its own runs only, and views.
    alice: Issued,
    /// Views and nothing they could show.
    designer: Issued,
    /// Everything a view could show, but not views.
    viewer: Issued,
}

struct Setup {
    f: Fixture,
    daemon: Daemon,
    tokens: Issue,
    stored: Vec<String>,
}

struct Options<'a> {
    views: bool,
    stored: &'a [(&'a str, Json)],
}

impl Default for Options<'_> {
    fn default() -> Self {
        Options {
            views: true,
            stored: &[],
        }
    }
}

async fn setup(options: Options<'_>) -> Setup {
    let f = Fixture::new().await;
    let journal = journal(&f);
    let mut stored = Vec::new();
    for (owner, spec) in options.stored {
        stored.push(store(&f, &journal, owner, spec).await);
    }
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let views = [
        Permission::UiRead,
        Permission::UiPropose,
        Permission::UiManage,
        Permission::UiDataRead,
    ];
    let viewer = PresetName::Viewer.permissions();
    let client = PresetName::Client.permissions();
    let everywhere = || PresetName::Viewer.scope();
    let designer = ResourceScope {
        workflows: Grant::Only(vec!["gated".to_owned()]),
        runs: RunScope::Owned,
        plans: None,
    };
    let proposer = [&viewer[..], UI_PROPOSER_PERMISSIONS].concat();
    let tokens = Issue {
        owner: preset(&credentials, "owner", PresetName::Owner).await,
        proposer: issue(&credentials, "owner", &proposer, everywhere()).await,
        other: issue(&credentials, "other", &[&viewer[..], &views].concat(), everywhere()).await,
        alice: issue(
            &credentials,
            "alice",
            &[&client[..], &views].concat(),
            PresetName::Client.scope(),
        )
        .await,
        designer: issue(&credentials, "designer", &views, designer).await,
        viewer: preset(&credentials, "viewer", PresetName::Viewer).await,
    };
    let clock: Rc<dyn Clock> = Rc::new(f.clock.clone());
    let daemon = Daemon::start(Serving {
        sources: &|| {
            let mut sources = f.sources();
            sources.source = Some(f.engine.clone());
            sources
        },
        more: f.plan_methods(),
        credentials,
        ownership: f.ownership.clone(),
        resolver: f.engine.clone(),
        audit: f.audit.clone(),
        // On the fixture's clock, as its journal is: by the real one, a draft stored here expires 14
        // days on.
        views: options.views.then(|| {
            UiViewService::new(UiViewServiceOptions {
                clock: clock.clone(),
                ..UiViewServiceOptions::new(journal)
            })
        }),
        clock,
    })
    .await;
    Setup {
        f,
        daemon,
        tokens,
        stored,
    }
}

impl Setup {
    async fn call(&self, who: &Issued, method: &str, params: Json) -> Json {
        self.daemon.call(&who.token, method, params).await
    }

    /// `ui.data.query`, whatever it answers.
    async fn ask(&self, who: &Issued, view_id: &str, revision: i64) -> Json {
        let params = json!({ "viewId": view_id, "revision": revision });
        self.call(who, UI_DATA_QUERY_METHOD, params).await
    }

    /// `ui.data.query` with params that must be answered.
    async fn answered(&self, who: &Issued, params: Json) -> Json {
        let answer = self.call(who, UI_DATA_QUERY_METHOD, params).await;
        assert!(answer.get("error").is_none(), "{answer:#}");
        read(&UI_DATA_QUERY_RESULT_SCHEMA, &answer["result"])
    }

    async fn query(&self, who: &Issued, view_id: &str) -> Json {
        self.answered(who, json!({ "viewId": view_id, "revision": 1 })).await
    }

    /// A view that `who`'s principal saved, whose first revision is `spec`.
    async fn save(&self, who: &Issued, spec: Json) -> String {
        let answer = self.call(who, UI_VIEWS_SAVE_METHOD, json!({ "spec": spec })).await;
        assert!(answer.get("error").is_none(), "{answer:#}");
        answer["result"]["view"]["id"].as_str().unwrap().to_owned()
    }

    fn audited(&self) -> usize {
        self.f.audit.records.borrow().len()
    }
}

/// The rows of an `ok` answer.
#[track_caller]
fn rows(answer: &Json) -> &Json {
    assert_eq!(answer["state"], "ok", "{answer:#}");
    &answer["rows"]
}

fn ids(runs: &Json) -> Vec<&str> {
    let mut ids: Vec<&str> = runs
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids
}

#[track_caller]
fn run_ids(answer: &Json) -> Vec<&str> {
    let mut runs: Vec<&str> = rows(answer)["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["run"]["id"].as_str().unwrap())
        .collect();
    runs.sort_unstable();
    runs
}

fn sorted<const N: usize>(runs: [&String; N]) -> Vec<&str> {
    let mut runs = runs.map(String::as_str).to_vec();
    runs.sort_unstable();
    runs
}

/// The ids of an answer's bindings, sorted.
fn bound(result: &Json) -> Vec<&str> {
    let mut ids: Vec<&str> = result["bindings"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    ids.sort_unstable();
    ids
}

fn refused_for(reason: &str) -> Json {
    json!({ "code": "UI_VIEW_INVALID", "details": { "reason": reason } })
}

mod the_method {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn is_answered_only_with_the_flag_on_by_a_daemon_that_stores_views() {
        let lists = async |s: &Setup| {
            let methods = s.daemon.methods_of(&s.tokens.owner.token).await;
            methods.iter().any(|method| method == UI_DATA_QUERY_METHOD)
        };
        with_the_flag(async {
            let on = setup(Options::default()).await;
            assert!(lists(&on).await);
            on.daemon.close().await;

            let no_views = setup(Options {
                views: false,
                ..Options::default()
            })
            .await;
            assert!(!lists(&no_views).await);
            no_views.daemon.close().await;
        });
        with(&[], async {
            let off = setup(Options::default()).await;
            assert!(!lists(&off).await);
            let view_id = new_id(IdPrefix::UiView);
            // The owner credential was issued without the grant, so the guard refuses before dispatch.
            assert_eq!(code(&off.ask(&off.tokens.owner, &view_id, 1).await), "AUTH_FORBIDDEN");
            // A credential that holds the grant by name reaches a method this daemon does not answer.
            assert_eq!(off.ask(&off.tokens.other, &view_id, 1).await["ok"], json!(false));
            // A table built with the flag off has no such method.
            let table = methods_for(&Rc::new(off.f.sources()));
            assert!(!table.contains_key(UI_DATA_QUERY_METHOD));
            off.daemon.close().await;
        });
    }

    #[test]
    fn takes_a_view_a_revision_and_binding_ids_and_nothing_a_caller_could_read_with() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let owner = &s.tokens.owner;
            let view_id = s.save(owner, example()).await;
            for params in [
                json!({ "viewId": view_id, "revision": 1, "source": "runs.list" }),
                json!({ "viewId": view_id, "revision": 1, "params": { "status": ["failed"] } }),
                json!({ "viewId": view_id, "revision": 1, "bindings": [{ "source": "runs.list" }] }),
                json!({ "viewId": view_id, "revision": 1, "data": { "all": { "source": "runs.list" } } }),
                json!({ "viewId": view_id, "revision": 0 }),
                json!({ "viewId": view_id }),
                json!({ "revision": 1 }),
            ] {
                let answer = s.call(owner, UI_DATA_QUERY_METHOD, params.clone()).await;
                assert_eq!(answer["ok"], json!(false), "{params}");
                assert_eq!(code(&answer), "PROTOCOL_MESSAGE", "{params}");
            }
            s.daemon.close().await;
        });
    }
}

mod a_views_data_for_its_owner {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn answers_every_binding_of_the_stored_revision_as_the_callers_own_calls_would() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let owner = &s.tokens.owner;
            let view_id = s.save(owner, example()).await;
            let result = s.query(owner, &view_id).await;
            assert_includes(&result, json!({ "viewId": view_id, "revision": 1 }));
            let example = example();
            let mut declared: Vec<&str> = example["data"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            declared.sort_unstable();
            assert_eq!(bound(&result), declared);
            for (id, answer) in result["bindings"].as_object().unwrap() {
                assert_eq!(answer["state"], "ok", "{id}");
            }

            let active = &result["bindings"]["active"];
            let params = json!({ "status": ["running", "waiting", "blocked", "held"], "roots": true });
            let direct = s.call(owner, "runs.list", params).await;
            assert_eq!(run_ids(active), ids(&direct["result"]["runs"]));
            assert_eq!(rows(active)["total"], direct["result"]["total"]);
            let runs = &s.f.runs;
            let waiting = sorted([&runs.alice, &runs.alice_other, &runs.bob, &runs.legacy]);
            assert_eq!(run_ids(active), waiting);
            assert!(!active["refreshOn"].as_array().unwrap().is_empty());
            s.daemon.close().await;
        });
    }

    #[test]
    fn answers_the_same_over_the_socket() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let owner = &s.tokens.owner;
            let view_id = s.save(owner, example()).await;
            let params = json!({ "viewId": view_id, "revision": 1 });
            let answer = s.daemon.over_socket(&owner.token, UI_DATA_QUERY_METHOD, params).await;
            let result = read(&UI_DATA_QUERY_RESULT_SCHEMA, &answer["result"]);
            let bindings = result["bindings"].as_object().unwrap();
            let states: Vec<&Json> = bindings.values().map(|binding| &binding["state"]).collect();
            assert_eq!(states, ["ok"; 7]);
            s.daemon.close().await;
        });
    }

    #[test]
    fn answers_only_the_bindings_asked_for_and_refuses_one_the_revision_does_not_declare() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let owner = &s.tokens.owner;
            let view_id = s.save(owner, example()).await;
            let asking = |bindings: [&str; 2]| json!({ "viewId": view_id, "revision": 1, "bindings": bindings });
            let some = s.answered(owner, asking(["slots", "failed"])).await;
            assert_eq!(bound(&some), ["failed", "slots"]);
            let undeclared = s.call(owner, UI_DATA_QUERY_METHOD, asking(["slots", "secrets"])).await;
            assert_eq!(undeclared["ok"], json!(false));
            assert_includes(&undeclared["error"], refused_for("binding-missing"));
            s.daemon.close().await;
        });
    }

    #[test]
    fn reads_the_revision_named_not_the_newest() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let owner = &s.tokens.owner;
            let view_id = s.save(owner, example()).await;
            let revision = json!({
                "viewId": view_id,
                "expectedRevision": 1,
                "spec": fixture("valid/minimal.json"),
            });
            let revised = s.call(owner, UI_VIEWS_SAVE_METHOD, revision).await;
            assert_includes(&revised["result"], json!({ "revision": 2 }));
            assert_eq!(bound(&s.query(owner, &view_id).await).len(), 7);
            let newest = s.answered(owner, json!({ "viewId": view_id, "revision": 2 })).await;
            assert_eq!(newest["bindings"], json!({}));
            s.daemon.close().await;
        });
    }
}

mod a_view_that_is_not_the_callers_to_read {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn answers_one_not_found_for_another_persons_view_an_unknown_id_and_a_deleted_view() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let (owner, other) = (&s.tokens.owner, &s.tokens.other);
            let theirs = s.save(other, example()).await;
            let mine = s.save(owner, example()).await;
            let gone = s.save(owner, example()).await;
            let deleted = s.call(owner, UI_VIEWS_DELETE_METHOD, json!({ "viewId": gone })).await;
            assert_eq!(deleted["ok"], json!(true));
            let never = new_id(IdPrefix::UiView);
            // The answer is built from the id the caller sent and nothing else: with the id taken out,
            // nothing tells one case from another.
            let refusal = async |who: &Issued, view_id: &str| {
                let answer = s.ask(who, view_id, 1).await;
                assert_eq!(answer["ok"], json!(false));
                assert_includes(&answer["error"], refused_for("missing"));
                stringify(&answer["error"]).replace(view_id, "<id>")
            };
            let unknown = refusal(owner, &never).await;
            assert_eq!(refusal(owner, &theirs).await, unknown);
            assert_eq!(refusal(owner, &gone).await, unknown);
            assert_eq!(refusal(other, &mine).await, unknown);
            // An id is also a file name: anything but its one spelling is not a view id at all.
            for view_id in [
                "../../credentials".to_owned(),
                mine.to_lowercase(),
                format!("{mine}/../{theirs}"),
            ] {
                let answer = s.ask(owner, &view_id, 1).await;
                assert_eq!(answer["ok"], json!(false), "{view_id}");
                assert!(!stringify(&answer).contains("Active work"));
            }
            // The owner of the daemon is no exception: a view belongs to the person it was saved for.
            assert_eq!(s.ask(other, &theirs, 1).await["ok"], json!(true));
            // A revision the caller's own view does not hold is said plainly, to its owner only.
            let missing = s.ask(owner, &mine, 2).await;
            assert_includes(&missing["error"], refused_for("revision-missing"));
            let hidden = s.ask(other, &mine, 2).await;
            assert_eq!(hidden["error"]["details"]["reason"], "missing");
            s.daemon.close().await;
        });
    }

    #[test]
    fn is_refused_to_a_credential_without_ui_data_read_whatever_else_it_may_read() {
        with_the_flag(async {
            let s = setup(Options {
                stored: &[("viewer", example())],
                ..Options::default()
            })
            .await;
            let answer = s.ask(&s.tokens.viewer, &s.stored[0], 1).await;
            assert_eq!(code(&answer), "AUTH_FORBIDDEN");
            s.daemon.close().await;
        });
    }

    #[test]
    fn is_refused_to_a_proposer_at_the_outer_method_it_reads_the_spec_and_never_what_the_view_shows() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let (owner, proposer) = (&s.tokens.owner, &s.tokens.proposer);
            // The person's view, and a draft the proposer saved itself: both are the same principal's.
            let mine = s.save(owner, example()).await;
            let proposed = s.save(proposer, example_with(json!({ "title": "Proposed" }))).await;
            // It holds `ui.read`: the spec, with the queries it names, is its to read.
            for view_id in [&mine, &proposed] {
                let view = s.call(proposer, "ui.views.get", json!({ "viewId": view_id })).await;
                let spec = json!({ "spec": { "data": example()["data"] } });
                assert_includes(&view["result"]["revision"], spec);
            }
            // It holds every grant the bindings need, so a direct read of the same rows is its own to
            // make.
            assert_eq!(s.call(proposer, "runs.list", json!({})).await["ok"], json!(true));
            let methods = s.daemon.methods_of(&proposer.token).await;
            let lists = |method: &str| methods.iter().any(|listed| listed == method);
            assert!(!lists(UI_DATA_QUERY_METHOD));
            for method in ["ui.views.get", "ui.views.save", "runs.list"] {
                assert!(lists(method), "{method}");
            }
            // The view's data is not: refused before the view is looked for, for any id, and audited.
            let never = new_id_at(IdPrefix::UiView, s.f.clock.now() as u64);
            for view_id in [&mine, &proposed, &never] {
                let from = s.audited();
                let answer = s.ask(proposer, view_id, 1).await;
                assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{view_id}");
                assert!(!stringify(&answer["error"]).contains(view_id.as_str()));
                let written = to_value(&s.f.audit.records.borrow()[from..]);
                let denied = json!([{
                    "event": "authz.denied",
                    "operation": UI_DATA_QUERY_METHOD,
                    "reason": "missing-permission:ui.data.read",
                    "actor": { "principal": "owner", "credential": proposer.credential.id },
                }]);
                assert_includes(&written, denied);
            }
            // The person looking at the agent's draft gets its data: the grant is the viewer's.
            let drafted = s.query(owner, &proposed).await;
            assert!(!run_ids(&drafted["bindings"]["active"]).is_empty());
            s.daemon.close().await;
        });
    }

    #[test]
    fn does_not_trust_what_was_stored_a_revision_that_is_not_a_valid_spec_reads_nothing() {
        with_the_flag(async {
            let mut data = example()["data"].clone();
            data["active"] = json!({ "source": "runs.list", "params": { "vars": true } });
            let stored = [
                example_with(json!({ "data": { "all": { "source": "events.list" } } })),
                example_with(json!({ "data": data })),
                json!({ "title": "Not a spec" }),
                json!({
                    "spec": { "major": 9, "minor": 0 },
                    "title": "From another major",
                    "data": {},
                    "root": { "id": "root", "kind": "stack" },
                }),
            ]
            .map(|spec| ("owner", spec));
            let s = setup(Options {
                stored: &stored,
                ..Options::default()
            })
            .await;
            assert_eq!(s.stored.len(), 4);
            for view_id in &s.stored {
                let before = s.audited();
                let answer = s.ask(&s.tokens.owner, view_id, 1).await;
                assert_includes(&answer["error"], refused_for("spec"));
                assert_eq!(s.audited(), before);
            }
            s.daemon.close().await;
        });
    }
}

mod a_spec_can_never_widen_access {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn shows_a_scoped_callers_view_only_that_callers_rows_whoever_designed_it() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let (alice, runs) = (&s.tokens.alice, &s.f.runs);
            let view_id = s.save(alice, example()).await;
            let result = s.query(alice, &view_id).await;
            let bindings = &result["bindings"];
            assert_eq!(run_ids(&bindings["active"]), sorted([&runs.alice, &runs.alice_other]));
            let params = json!({ "status": ["running", "waiting", "blocked", "held"], "roots": true });
            let direct = s.call(alice, "runs.list", params).await;
            assert_eq!(rows(&bindings["active"])["total"], direct["result"]["total"]);
            assert_eq!(bindings["byWorkflow"]["state"], "ok");
            let groups = bindings["byWorkflow"]["groups"]["items"].as_array().unwrap();
            let counted: i64 = groups.iter().map(|group| group["count"].as_i64().unwrap()).sum();
            assert_eq!(counted, 2);
            assert!(!stringify(&result).contains(&runs.bob));
            // What the client preset may not read is that binding's answer, and the others still answer.
            let forbidden = json!({ "state": "forbidden", "permission": "agents.read" });
            assert_eq!(bindings["agents"], forbidden);
            assert_eq!(bindings["slots"], forbidden);
            s.daemon.close().await;
        });
    }

    #[test]
    fn answers_a_run_outside_the_callers_scope_exactly_as_a_run_that_does_not_exist() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let alice = &s.tokens.alice;
            let detail = async |run_id: &str| {
                let view_id = s.save(alice, run_detail(run_id)).await;
                s.query(alice, &view_id).await["bindings"].take()
            };
            let bobs = detail(&s.f.runs.bob).await;
            let nobodys = detail("run_01JZZZZZZZZZZZZZZZZZZZZZZZ").await;
            assert_eq!(bobs["steps"], json!({ "state": "not-found" }));
            for id in ["steps", "inputs", "children"] {
                assert_eq!(bobs[id], nobodys[id], "{id}");
            }
            // Her own run answers.
            let hers = detail(&s.f.runs.alice).await;
            assert!(!rows(&hers["steps"])["items"].as_array().unwrap().is_empty());
            s.daemon.close().await;
        });
    }

    #[test]
    fn gives_a_credential_that_holds_only_the_view_grants_a_view_with_nothing_in_it() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let designer = &s.tokens.designer;
            let view_id = s.save(designer, example()).await;
            let before = s.audited();
            let result = s.query(designer, &view_id).await;
            for (id, answer) in result["bindings"].as_object().unwrap() {
                assert_eq!(answer["state"], "forbidden", "{id}");
                let permission = answer["permission"].as_str().unwrap();
                assert!(["runs.read", "agents.read"].contains(&permission), "{id}: {permission}");
            }
            // Nothing was called, so nothing was denied: a view a person may not fill is not an attack.
            assert_eq!(s.audited(), before);
            s.daemon.close().await;
        });
    }
}

mod the_rate_limit {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn answers_a_typed_retryable_refusal_past_60_calls_a_minute_to_that_principal_only() {
        with_the_flag(async {
            let s = setup(Options::default()).await;
            let (owner, other) = (&s.tokens.owner, &s.tokens.other);
            let mine = s.save(owner, fixture("valid/minimal.json")).await;
            let theirs = s.save(other, fixture("valid/minimal.json")).await;
            let allowed = UI_DATA_LIMITS.calls_per_minute as usize;
            let mut answers = Vec::new();
            for _ in 0..allowed + 10 {
                answers.push(s.ask(owner, &mine, 1).await);
            }
            assert!(answers[..allowed].iter().all(|answer| answer["ok"] == json!(true)));
            answers.retain(|answer| answer["ok"] != json!(true));
            assert!(!answers.is_empty());
            for answer in &answers {
                let limited = json!({
                    "code": "UI_RATE_LIMITED",
                    "details": { "retryable": true, "limit": UI_DATA_LIMITS.calls_per_minute },
                });
                assert_includes(&answer["error"], limited);
                let wait = answer["error"]["details"]["retryAfterMs"].as_i64().unwrap();
                assert!(wait > 0 && wait <= 60_000 / UI_DATA_LIMITS.calls_per_minute, "{wait}");
            }
            // A refusal says nothing about the view, and is the same for one that does not exist.
            let probe = s.ask(owner, &theirs, 1).await;
            if code(&probe) == "UI_RATE_LIMITED" {
                let mut details: Vec<&String> = probe["error"]["details"].as_object().unwrap().keys().collect();
                details.sort();
                assert_eq!(details, ["limit", "retryAfterMs", "retryable"]);
            }
            assert_eq!(s.ask(other, &theirs, 1).await["ok"], json!(true));
            s.daemon.close().await;
        });
    }
}

mod authority_that_changes_while_a_view_is_being_answered {
    use std::cell::RefCell;
    use std::rc::Weak;

    use orrery_auth::audit::AuditTransport;
    use orrery_auth::errors::auth_invalid;
    use orrery_auth::guard::{RequestMeta, bind_principal};
    use orrery_auth::principal::Principal;
    use orrery_auth::{Method, MethodContext, MethodTable};
    use orrery_base::Result;
    use orrery_ui::data::{UiDataAccess, UiDataAccessOptions, UiDataMethodsOptions, ui_data_methods};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::support::codes;
    use crate::ui_data_fixture::socket;

    /// The credential as it is after so many reads.
    type Current = Rc<dyn Fn(usize) -> Result<Principal>>;

    /// The method over the fixture's guarded table, with a credential the test can change under it.
    struct Live {
        f: Fixture,
        table: Rc<MethodTable>,
        view_id: String,
        start: Principal,
        current: Rc<RefCell<Current>>,
        reads: Rc<RefCell<Vec<String>>>,
    }

    /// The table with every call to it noted.
    fn noted(table: &MethodTable, reads: &Rc<RefCell<Vec<String>>>) -> MethodTable {
        let noted = table.iter().map(|(name, method)| {
            let (reads, called, handle) = (reads.clone(), name.clone(), method.handle.clone());
            let method = Method {
                params: method.params.clone(),
                handle: Rc::new(move |params, ctx| {
                    reads.borrow_mut().push(called.clone());
                    handle(params, ctx)
                }),
            };
            (name.clone(), method)
        });
        noted.collect()
    }

    impl Live {
        async fn new(start: impl FnOnce(&Fixture) -> Principal) -> Live {
            let f = Fixture::new().await;
            let start = start(&f);
            let journal = journal(&f);
            let view_id = store(&f, &journal, &start.id, &example()).await;
            let clock: Rc<dyn Clock> = Rc::new(f.clock.clone());
            let views = UiViewService::new(UiViewServiceOptions {
                read_only: true,
                clock: clock.clone(),
                ..UiViewServiceOptions::new(journal)
            });
            let always = start.clone();
            let current: Rc<RefCell<Current>> = Rc::new(RefCell::new(Rc::new(move |_| Ok(always.clone()))));
            let reads = Rc::<RefCell<Vec<String>>>::default();
            let guarded = Rc::<RefCell<Weak<MethodTable>>>::default();
            let access = UiDataAccess::new(UiDataAccessOptions {
                base: MethodContext::default(),
                methods: Rc::new({
                    let (guarded, reads) = (guarded.clone(), reads.clone());
                    move || Some(Rc::new(noted(&*guarded.borrow().upgrade()?, &reads)))
                }),
                authorizer: f.authorizer.clone(),
                current: Rc::new({
                    let (current, reads) = (current.clone(), reads.clone());
                    move |_| {
                        let (current, reads) = (current.borrow().clone(), reads.borrow().len());
                        current(reads)
                    }
                }),
            });
            let mut table = methods_for(&Rc::new(f.sources()));
            table.extend(f.plan_methods());
            table.extend(ui_data_methods(UiDataMethodsOptions {
                now: clock,
                ..UiDataMethodsOptions::new(Rc::new(views), access)
            }));
            let table = Rc::new(f.authorizer.guard(&table));
            *guarded.borrow_mut() = Rc::downgrade(&table);
            Live {
                f,
                table,
                view_id,
                start,
                current,
                reads,
            }
        }

        /// The owner, looking at a view of theirs.
        async fn owners() -> (Live, Principal) {
            let live = Live::new(|f| with_ui(&f.principals.owner, None)).await;
            let base = live.f.principals.owner.clone();
            (live, base)
        }

        fn becomes(&self, current: impl Fn(usize) -> Result<Principal> + 'static) {
            *self.current.borrow_mut() = Rc::new(current);
        }

        fn reads(&self) -> usize {
            self.reads.borrow().len()
        }

        async fn run_over(&self, transport: AuditTransport) -> Result<Json> {
            let ctx = bind_principal(
                &MethodContext::default(),
                self.start.clone(),
                RequestMeta { transport, ..socket() },
            );
            let method = self.table[UI_DATA_QUERY_METHOD].clone();
            let params = json!({ "viewId": self.view_id, "revision": 1 });
            (method.handle)(method.params.parse(&params).unwrap(), ctx).await
        }

        async fn run(&self) -> Result<Json> {
            self.run_over(AuditTransport::Socket).await
        }
    }

    /// The principal with what looking at a view needs; `permissions` in place of its own, if given.
    fn with_ui(principal: &Principal, permissions: Option<&[Permission]>) -> Principal {
        let mut principal = principal.clone();
        if let Some(permissions) = permissions {
            principal.permissions = permissions.iter().copied().collect();
        }
        let looking = [Permission::UiRead, Permission::UiDataRead];
        principal.permissions.extend(looking);
        principal
    }

    #[track_caller]
    fn fails(result: Result<Json>, code: &str) {
        match result {
            Ok(answer) => panic!("expected {code}, got {answer:#}"),
            Err(error) => assert_eq!(codes(&error), code),
        }
    }

    #[test]
    fn never_answers_the_coordinators_gateway_even_for_a_principal_that_holds_the_viewers_grant() {
        with_the_flag(async {
            let (live, _) = Live::owners().await;
            fails(live.run_over(AuditTransport::Coordinator).await, "AUTH_FORBIDDEN");
            // Nothing was read for it, and the same principal's own client is answered.
            assert_eq!(live.reads(), 0);
            assert!(!bound(&live.run().await.unwrap()).is_empty());
        });
    }

    #[test]
    fn stops_reading_when_the_credential_is_revoked_and_answers_nothing_read_so_far() {
        with_the_flag(async {
            let (live, base) = Live::owners().await;
            live.becomes(move |reads| match reads {
                0 | 1 => Ok(with_ui(&base, None)),
                _ => Err(auth_invalid()),
            });
            fails(live.run().await, "AUTH_INVALID");
            assert_eq!(live.reads(), 2);
        });
    }

    #[test]
    fn reads_each_binding_with_the_grants_the_credential_holds_at_that_moment() {
        with_the_flag(async {
            let (live, base) = Live::owners().await;
            // After the first read the credential keeps its views and loses everything they show.
            live.becomes(move |reads| Ok(with_ui(&base, (reads >= 1).then_some(&[][..]))));
            let result = live.run().await.unwrap();
            let bindings = result["bindings"].as_object().unwrap();
            let count = |state: &str| bindings.values().filter(|binding| binding["state"] == state).count();
            assert_eq!(count("ok"), 1);
            assert_eq!(count("forbidden"), bindings.len() - 1);
            assert_eq!(live.reads(), 1);
        });
    }

    #[test]
    fn ends_the_call_when_the_credential_loses_ui_data_read_or_comes_to_name_someone_else() {
        with_the_flag(async {
            /// The owner, whose credential is another after the first read.
            async fn after_one_read(change: impl Fn(&Principal) -> Principal + 'static) -> Result<Json> {
                let (live, base) = Live::owners().await;
                live.becomes(move |reads| {
                    let changed = if reads >= 1 {
                        change(&base)
                    } else {
                        with_ui(&base, None)
                    };
                    Ok(changed)
                });
                live.run().await
            }
            fails(after_one_read(Principal::clone).await, "AUTH_FORBIDDEN");
            // Narrowed to a proposer's grants under the call: `ui.read` alone does not keep it going.
            let narrowed = after_one_read(|base| {
                let mut proposer = base.clone();
                proposer.permissions.extend([Permission::UiRead, Permission::UiPropose]);
                proposer
            });
            fails(narrowed.await, "AUTH_FORBIDDEN");
            let renamed = after_one_read(|base| Principal {
                id: "somebody-else".to_owned(),
                ..with_ui(base, None)
            });
            fails(renamed.await, "AUTH_FORBIDDEN");
        });
    }

    #[test]
    fn never_carries_the_outer_calls_scope_into_a_read_each_read_is_bound_from_the_daemons_own_context() {
        with_the_flag(async {
            let live = Live::new(|f| with_ui(&f.principals.client, None)).await;
            let runs = &live.f.runs;
            let result = live.run().await.unwrap();
            let active = &result["bindings"]["active"];
            assert_eq!(run_ids(active), sorted([&runs.alice, &runs.alice_other]));
            // The same principal, widened between two calls, sees more: nothing was remembered.
            let wider = Principal {
                scope: PresetName::Viewer.scope(),
                ..with_ui(&live.start, Some(&PresetName::Viewer.permissions()))
            };
            live.becomes(move |_| Ok(wider.clone()));
            let wider = live.run().await.unwrap();
            assert!(run_ids(&wider["bindings"]["active"]).contains(&runs.bob.as_str()));
        });
    }
}
