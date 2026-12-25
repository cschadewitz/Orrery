//! From packages/daemon/test/ui-security-1975.test.ts: the claims about what is in the store (#1975).
//!
//! - hostile text in the store reaches a view only as inert, typed cells;
//! - a view at the limits over a large store reads and answers within the bounds of #1968, a refresh
//!   storm meets the rate limit, and many components on one binding are one read;
//! - no fixture view shows any credential a row, a name or an id its own direct calls would
//!   not return, and naming something out of scope answers exactly as naming nothing.
//!
//! The daemon serves the read side of `ui_data_fixture` with hostile text planted wherever a person,
//! an agent or a repository names something a view can show, and where a case asks, a store large
//! enough to meet every bound.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;

use orrery_auth::principal::Principal;
use orrery_base::{Json, json};
use orrery_js::date;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::{PlanOrigin, PlanOriginKind};
use orrery_plan::{EnsurePlanInput, PlanService, PlanServiceOptions, RegisterInput};
use orrery_protocol::agent_ui_limits::{UI_DATA_LIMITS, ui_inert_text};
use orrery_protocol::{DISPLAY_STATUSES, UI_DATA_QUERY_RESULT_SCHEMA, UI_DATA_SOURCES, ui_data_source};
use pretty_assertions::assert_eq;

use crate::hostile::{BIDI_OVERRIDE, FAKE_GATE, MARKUP, texts};
use crate::support::*;
use crate::ui_data_fixture::Fixture;
use crate::ui_security_1975::*;
use crate::ui_security_fixture::*;

const OWNERS: [Option<&str>; 3] = [Some("alice"), Some("bob"), None];

/// The base store with every hostile text where the engine records a name: a workflow's name and its
/// gate's question (one open gate each), a plan's title, a work item's title, and so a run's name.
async fn hostile_store() -> Fixture {
    let workflows: Vec<_> = texts()
        .iter()
        .zip(OWNERS.into_iter().cycle())
        .map(|((name, text), owner)| {
            let (id, text) = (name.to_lowercase(), stringify(&json!(text)));
            let workflow = format!(
                r#"
id: hostile-{id}
name: {text}
start: s
nodes:
  s: {{ type: start }}
  gate: {{ type: gate, question: {text}, options: [ship, hold] }}
  shipped: {{ type: end }}
edges:
  - {{ from: s, to: gate }}
  - {{ from: gate, to: shipped }}
"#
            );
            (workflow, owner)
        })
        .collect();
    let f = Fixture::with_runs_of(&workflows).await;

    // The service keeps nothing of its own: this one is over the fixture's plans.
    let service = PlanService::new(PlanServiceOptions {
        clock: Some(Rc::new(f.clock.clone())),
        ..PlanServiceOptions::new(f.stores.clone())
    });
    let planner = PlanOrigin {
        actor: Some("planner".to_owned()),
        ..PlanOrigin::new(PlanOriginKind::Decomposition)
    };
    let hostile = EnsurePlanInput {
        key: Some("hostile".to_owned()),
        name: Some(FAKE_GATE.to_owned()),
        request_id: Some("req-h".to_owned()),
        ..EnsurePlanInput::default()
    };
    let plan = service.ensure_plan(hostile, &planner).await.unwrap();
    let items = RegisterInput {
        request_id: "req-h".to_owned(),
        items: texts()
            .iter()
            .map(|(name, text)| json!({ "slug": format!("h-{}", name.to_lowercase()), "title": text }))
            .collect(),
        ..RegisterInput::default()
    };
    let registered = service.register_work_items(&plan.id, items, &planner).await.unwrap();
    // A run about each item: its name in every list is the item's title.
    for (index, item) in registered.items.iter().enumerate() {
        let run_id = format!("run-hostile-{index}");
        let about = json!({ "workflowId": "gated", "vars": {}, "workItemId": item.id, "requestId": "req-h" });
        begin(&f, &run_id, about, OWNERS[index % OWNERS.len()]).await;
    }
    f
}

/// A run created and started.
async fn begin(f: &Fixture, run_id: &str, about: Json, owner: Option<&str>) {
    f.clock.advance(1000);
    let payload = with(
        &json!({ "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/tmp" } }),
        about,
    );
    f.append(json!({ "type": "run.created", "runId": run_id, "payload": payload }))
        .await;
    f.append(json!({ "type": "run.started", "runId": run_id, "payload": {} }))
        .await;
    if let Some(owner) = owner {
        f.ownership.record(run_id, owner).unwrap();
    }
}

/// `count` finished runs over the two workflows, owned in turn by alice, bob and nobody.
async fn plant_many(f: &Fixture, count: usize) {
    for index in 0..count {
        let run_id = format!("run-bulk-{index:05}");
        let workflow_id = if index % 2 == 1 { "gated" } else { "other" };
        let about = json!({ "workflowId": workflow_id, "vars": {} });
        begin(f, &run_id, about, OWNERS[index % OWNERS.len()]).await;
        let end = if index.is_multiple_of(5) {
            let error = json!({ "code": "AGENT_TRANSPORT", "message": "x" });
            json!({ "type": "run.failed", "runId": run_id, "payload": { "error": error } })
        } else {
            json!({ "type": "run.completed", "runId": run_id, "payload": { "outcome": "success" } })
        };
        f.append(end).await;
    }
}

/// The daemon over a store.
async fn over(f: &Rc<Fixture>) -> SecurityDaemon {
    let sources = f.clone();
    let served = Served {
        sources: Rc::new(move || sources.sources()),
        more: f.plan_methods(),
        resolver: f.engine.clone(),
        ownership: f.ownership.clone(),
    };
    security_daemon(SecurityDaemonOptions {
        served,
        clock: Some(f.clock.clone()),
        ..SecurityDaemonOptions::default()
    })
    .await
}

/// The daemon over the hostile store and `runs` more.
async fn large(runs: usize) -> SecurityDaemon {
    let f = hostile_store().await;
    plant_many(&f, runs).await;
    over(&Rc::new(f)).await
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Name,
    Id,
}

/// One string a result carries, with where it sits.
struct Cell<'a> {
    binding: &'a str,
    field: &'a str,
    kind: Kind,
    value: &'a str,
}

/// Every string a result carries: cell text, an id's name, an id.
fn cells<'a>(result: &'a Json) -> Vec<Cell<'a>> {
    let mut cells = Vec::new();
    for (id, binding) in result["bindings"].as_object().unwrap() {
        if binding["state"] != "ok" {
            continue;
        }
        let items = |of: &str| binding[of]["items"].as_array().into_iter().flatten();
        let record = binding["record"].get("values");
        for row in items("rows").chain(items("groups")).chain(record) {
            for (field, value) in row.as_object().unwrap() {
                let cell = |kind, value: &'a Json| Cell {
                    binding: id,
                    field,
                    kind,
                    value: value.as_str().unwrap(),
                };
                if value.is_string() {
                    cells.push(cell(Kind::Text, value));
                } else if value.is_object() {
                    cells.push(cell(Kind::Id, &value["id"]));
                    cells.extend(value.get("name").map(|name| cell(Kind::Name, name)));
                }
            }
        }
    }
    cells
}

// describe("hostile text in the store reaches a view only as inert, typed cells (#1975)")

fn names_from_data() -> Json {
    read_fixture("hostile/spoof-names-from-data.json")
}

#[test]
fn is_really_in_the_store_raw_where_the_owners_own_reads_find_it() {
    with_the_flag(async {
        let d = large(0).await;
        let workflows = stringify(&d.good("owner", "workflows.list", json!({})).await);
        let inputs = stringify(&d.good("owner", "inputs.list", json!({})).await);
        let runs = d.good("owner", "runs.list", json!({ "limit": 500 })).await;
        let (_, zero_width) = texts().into_iter().find(|(name, _)| *name == "zeroWidth").unwrap();
        for text in [BIDI_OVERRIDE, &zero_width, MARKUP] {
            let quoted = stringify(&json!(text));
            let written = &quoted[1..quoted.len() - 1];
            assert!(workflows.contains(written), "{text}");
            assert!(inputs.contains(written), "{text}");
            assert!(each(&runs["runs"], "name").iter().any(|name| *name == text), "{text}");
        }
        d.daemon.close().await;
    });
}

#[test]
fn answers_a_view_over_it_with_one_bounded_visible_line_a_cell_each_of_its_fields_type() {
    with_the_flag(async {
        let d = large(0).await;
        let result = d.shown("owner", &names_from_data()).await;

        let mut seen = HashSet::new();
        for Cell {
            binding,
            field,
            kind,
            value,
        } in cells(&result)
        {
            let at = format!("{binding}.{field}");
            if kind == Kind::Id {
                // An id is one the daemon minted or the engine recorded: never text a name could forge.
                let recorded = orrery_js::regexp!(r"^[A-Za-z0-9][A-Za-z0-9._:-]*$");
                assert!(recorded.test(value), "{at}: {value}");
                continue;
            }
            seen.insert(value);
            assert!(value.encode_utf16().count() as i64 <= UI_DATA_LIMITS.cell_chars, "{at}");
            assert!(!invisible(value), "{at}: {value:?}");
            assert!(!value.contains(['\r', '\n', '\t']), "{at}: {value:?}");
            assert_eq!(ui_inert_text(value), value, "{at}");
        }
        // Every hostile text is there, made inert: nothing was dropped to make the test pass.
        for (name, text) in texts() {
            assert!(seen.contains(ui_inert_text(&text).as_str()), "{name}");
        }

        // A status is one of the eight, whatever a name beside it says.
        let runs = &result["bindings"]["runs"];
        assert_eq!(runs["state"], "ok");
        assert_eq!(runs["rows"]["fields"]["status"], json!({ "type": "status" }));
        for status in each(&runs["rows"]["items"], "status") {
            assert!(DISPLAY_STATUSES.contains(&status.as_str().unwrap()), "{status}");
        }
        // The whole answer, as bytes on the wire, holds no invisible character at all.
        assert!(!invisible(&stringify(&result)));
        d.daemon.close().await;
    });
}

#[test]
fn keeps_the_canned_answer_for_renderers_equal_to_what_the_resolvers_answer() {
    with_the_flag(async {
        let d = large(0).await;
        let live = d.shown("owner", &names_from_data()).await;
        // Ids and instants differ a run; what a renderer is tested on is the text, so that is what is held.
        fn texts(result: &Json) -> BTreeSet<&str> {
            let texts = cells(result).into_iter().filter(|cell| cell.kind != Kind::Id);
            let texts = texts.map(|cell| cell.value);
            texts.filter(|value| date::parse(value).is_none()).collect()
        }
        let canned = read(&UI_DATA_QUERY_RESULT_SCHEMA, &read_fixture("data/hostile-names.json"));
        let bindings = |result: &Json| {
            let bindings = result["bindings"].as_object().unwrap().keys();
            sorted(bindings.cloned().collect())
        };
        assert_eq!(bindings(&canned), bindings(&live));
        assert_eq!(texts(&canned), texts(&live));
        for (id, binding) in canned["bindings"].as_object().unwrap() {
            let now = &live["bindings"][id];
            assert_eq!((&binding["state"], &now["state"]), (&json!("ok"), &json!("ok")), "{id}");
            assert_eq!(binding["rows"].get("fields"), now["rows"].get("fields"), "{id}");
            let drawn = |binding: &Json| binding["rows"]["items"].as_array().map(Vec::len);
            assert_eq!(drawn(binding), drawn(now), "{id}");
        }
        d.daemon.close().await;
    });
}

// describe("a credential that may only propose is held at the guard (#1975)")

#[test]
fn cannot_have_a_views_data_resolved_though_it_reads_every_row_a_view_could_show() {
    with_the_flag(async { an_agent_is_refused_a_views_data(over(&Rc::new(Fixture::new().await)).await).await });
}

// describe("a view at the limits, a large store and a refresh storm stay within the bounds (#1975)")

#[test]
fn answers_every_binding_full_within_the_row_and_byte_bounds_reading_no_more_than_the_scan_bound() {
    with_the_flag(async { every_binding_is_full_and_bounded(large(RUNS).await).await });
}

#[test]
fn reads_one_binding_once_however_many_components_draw_it() {
    with_the_flag(async { one_binding_is_one_read(large(300).await).await });
}

#[test]
fn meets_a_refresh_storm_with_the_rate_limit_sixty_answers_typed_refusals_for_the_rest_nobody_else_slowed() {
    with_the_flag(async { a_refresh_storm_meets_the_limit(large(300).await).await });
}

// describe("no fixture view shows a credential what its own direct calls would not (#1975)")

/// Everything a viewer can read with direct calls.
#[derive(Default)]
struct Reach {
    ids: HashSet<String>,
    texts: HashSet<String>,
}

impl Reach {
    fn walk(&mut self, value: &Json) {
        match value {
            Json::String(text) => {
                self.ids.insert(text.clone());
                self.texts.insert(ui_inert_text(text));
            }
            Json::Array(items) => items.iter().for_each(|item| self.walk(item)),
            Json::Object(fields) => fields.values().for_each(|field| self.walk(field)),
            Json::Null | Json::Bool(_) | Json::Number(_) => {}
        }
    }

    /// One direct call: its result, or nothing where it is refused.
    async fn ask(&mut self, d: &SecurityDaemon, who: &str, method: &str, params: Json) -> Json {
        let mut answer = d.call(who, method, params).await;
        if answer["ok"] == json!(true) {
            self.walk(&answer["result"]);
        }
        answer["result"].take()
    }

    /// Everything `who` can read with direct calls to the methods the catalog's sources read.
    async fn of(d: &SecurityDaemon, who: &str) -> Reach {
        let mut reach = Reach::default();
        let ids_of = |listed: &Json, field: &str| match &listed[field] {
            Json::Null => Vec::new(),
            listed => ids(listed),
        };
        let mut run_ids = Vec::new();
        let mut params = json!({ "limit": 500 });
        loop {
            let page = reach.ask(d, who, "runs.list", params.clone()).await;
            run_ids.extend(ids_of(&page, "runs"));
            if !page["nextCursor"].is_string() {
                break;
            }
            params["cursor"] = page["nextCursor"].clone();
        }
        for run_id in run_ids {
            reach.ask(d, who, "runs.get", json!({ "runId": run_id })).await;
        }
        for method in ["inputs.list", "agents.list", "claims.list"] {
            reach.ask(d, who, method, json!({})).await;
        }
        // Spec 1.1 (#1976) reads a workflow's graph through `workflows.get` and a plan's edges through
        // `dependencies.list`.
        let workflows = reach.ask(d, who, "workflows.list", json!({})).await;
        for id in ids_of(&workflows, "workflows") {
            reach.ask(d, who, "workflows.get", json!({ "id": id })).await;
        }
        let plans = reach.ask(d, who, "plans.list", json!({})).await;
        for plan_id in ids_of(&plans, "plans") {
            for method in ["items.list", "schedule.get", "dependencies.list"] {
                reach.ask(d, who, method, json!({ "planId": plan_id })).await;
            }
        }
        reach
    }
}

/// The hostile fixtures that are valid views.
fn valid_hostile_files() -> Vec<String> {
    let manifest = read_fixture("manifest.json");
    let fixtures = manifest["hostile"].as_array().unwrap().iter();
    let valid = fixtures.filter(|fixture| fixture["valid"] == json!(true));
    valid
        .map(|fixture| fixture["file"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn for_every_credential_and_every_valid_fixture_view_each_id_name_and_text_is_one_the_viewer_can_read_directly() {
    with_the_flag(async {
        let f = Rc::new(hostile_store().await);
        let d = over(&f).await;
        let mut files = fixture_files("valid");
        files.extend(valid_hostile_files());
        files.push("limits/bindings-at-limit.json".to_owned());
        // The fixture view, about objects of this store: one of Alice's runs, the plan one scope names
        // and, for the graphs of spec 1.1 (#1976), the workflow her run is of.
        let about = |file: &str| {
            let text = stringify(&read_fixture(file))
                .replace("run_01JABCDEFGHJKMNPQRSTVWXYZ0", &f.runs.alice)
                .replace("run_01JF2Q8ZK4M7N9P3R5T7V9X001", &f.runs.alice)
                .replace("plan_01JABCDEFGHJKMNPQRSTVWXYZ0", &f.plans.sso)
                .replace(r#""ai-sdlc""#, r#""gated""#);
            parse(&text).unwrap()
        };
        let mut compared = 0;
        let mut states: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for viewer in viewers() {
            let who = viewer.name;
            let direct = Reach::of(&d, who).await;
            let holds = names(&viewer.permissions);
            let states = states.entry(who).or_default();
            for file in &files {
                let spec = about(file);
                let result = d.shown(who, &spec).await;
                let source = |id: &str| spec["data"][id]["source"].as_str().unwrap();
                for (id, binding) in result["bindings"].as_object().unwrap() {
                    let at = format!("{who} {file} {id}");
                    let state = binding["state"].as_str().unwrap();
                    states.insert(state.to_owned());
                    // A binding is forbidden exactly when the credential lacks the permission its source's
                    // method needs.
                    let permission = ui_data_source(source(id)).unwrap().permission;
                    assert_eq!(state == "forbidden", !holds.contains(&permission), "{at}");
                    if state == "forbidden" {
                        assert_eq!(binding["permission"], permission, "{at}");
                    }
                }
                for cell in cells(&result) {
                    // The bounds of a time bucket (spec 1.1, #1976) are the daemon's clock cut into hours or
                    // days. They are the same for every caller and say nothing about the store.
                    if source(cell.binding) == "runs.countByTime" && ["start", "end"].contains(&cell.field) {
                        continue;
                    }
                    compared += 1;
                    let known = match cell.kind {
                        Kind::Id => &direct.ids,
                        Kind::Text | Kind::Name => &direct.texts,
                    };
                    let at = format!("{who} {file} {}.{}", cell.binding, cell.field);
                    assert!(known.contains(cell.value), "{at}: {:?}", cell.value);
                }
            }
        }
        // The matrix is not vacuous: every credential met its own mix of answers, and cells were compared.
        assert!(compared > 5000, "{compared}");
        let met = |who: &str| states[who].iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(met("owner"), ["ok"]);
        assert_eq!(met("nothing"), ["forbidden"]);
        assert!(met("client").contains(&"forbidden"));
        assert!(met("runsOnly").contains(&"forbidden"));
        assert!(met("planScoped").contains(&"not-found"));
        d.daemon.close().await;
    });
}

/// For an id a binding's params may name: a caller, something of its own, and something it may not read.
struct Named<'a> {
    param: &'static str,
    who: &'a Principal,
    own: &'a str,
    foreign: &'a str,
}

#[test]
fn answers_a_reference_to_something_out_of_scope_through_every_source_exactly_as_a_reference_to_nothing() {
    with_the_flag(async {
        let f = hostile_store().await;
        let p = &f.principals;
        let named = |param, who, own, foreign| Named {
            param,
            who,
            own,
            foreign,
        };
        let refs = [
            named("runId", &p.client, &f.runs.alice, &f.runs.bob),
            named("parentRunId", &p.client, &f.runs.alice, &f.runs.bob),
            named("workItemId", &p.client, &f.items["auth-api"], &f.items["auth-ui"]),
            named("requestId", &p.plan_scoped, "req-1", "req-2"),
            named("workflowId", &p.workflow_scoped, "gated", "other"),
            named("planId", &p.plan_scoped, &f.plans.sso, &f.plans.billing),
        ];
        let own = |param: &str| refs.iter().find(|named| named.param == param).map(|named| named.own);
        let mut cases = 0;
        for source in UI_DATA_SOURCES {
            for named in &refs {
                if !source.params.iter().any(|param| param.name == named.param) {
                    continue;
                }
                // Any other id the source needs is one of the caller's own, so only `param` is out of scope.
                // A required param that names no object (the `window` of `runs.countByTime`) takes a fixed value.
                let mut rest = json!({});
                for param in source.params {
                    if param.required && param.name != named.param {
                        let value = own(param.name).or((param.name == "window").then_some("P7D"));
                        rest[param.name] = json!(value.unwrap());
                    }
                }
                let binding = |value: &str| {
                    let params = with(&rest, json!({ named.param: value }));
                    json!({ "source": source.id, "params": params })
                };
                let at = format!("{} {}", source.id, named.param);
                let theirs = to_value(&f.one(named.who, binding(named.foreign)).await);
                let nothing = to_value(&f.one(named.who, binding("zz-nothing-has-this-id")).await);
                let strip = |result: &Json| with(result, json!({ "asOf": null }));
                assert_eq!(strip(&theirs), strip(&nothing), "{at}");
                // And nothing about the thing itself came back: not a row, a count or its id.
                let foreign = match named.foreign {
                    "other" => r#""other""#,
                    foreign => foreign,
                };
                assert!(!stringify(&theirs).contains(foreign), "{at}: {theirs:#}");
                if theirs["state"] == "ok" {
                    let items = |of: &str| theirs[of]["items"].as_array().cloned().unwrap_or_default();
                    let sum = |items: Vec<Json>, field: &str| -> i64 {
                        items.iter().map(|item| item[field].as_i64().unwrap()).sum()
                    };
                    if source.id == "runs.countByTime" {
                        // A count over time always answers its buckets: out of scope, every one of them is empty.
                        assert_eq!(sum(items("rows"), "total"), 0, "{at}");
                    } else {
                        assert!(items("rows").is_empty(), "{at}");
                        assert_eq!(theirs["rows"]["total"].as_i64().unwrap_or(0), 0, "{at}");
                        assert_eq!(sum(items("groups"), "count"), 0, "{at}");
                    }
                }
                // The same caller naming something of its own is answered, and so is the owner naming the
                // foreign thing: the reference is real and the test is not vacuous.
                assert_eq!(f.one(named.who, binding(named.own)).await.state(), "ok", "{at}");
                assert_eq!(f.one(&p.owner, binding(named.foreign)).await.state(), "ok", "{at}");
                cases += 1;
            }
        }
        assert!(cases >= 15, "{cases}");
    });
}
