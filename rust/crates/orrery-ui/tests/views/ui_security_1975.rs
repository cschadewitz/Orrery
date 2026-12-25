//! From packages/daemon/test/ui-security-1975.test.ts.
//!
//! The agent-ui security claims, held at the daemon (#1975). Each block turns one claim of the
//! design's security model into a test against the real transports, guard and credential store,
//! with the `agent-ui` flag on:
//!
//! - no hostile spec gets past a boundary: every one is refused with issues or stored as a
//!   draft of plain components, and nothing a caller sends makes the daemon answer `INTERNAL`;
//! - nobody can say who wrote a revision, whose a view is or which thread it belongs to: the
//!   daemon reads each from the call it verified, and refuses every field that would claim one;
//! - a credential that may only propose is held at the guard: it cannot manage a view, have a
//!   view's data resolved, pass as the person or bind a thread, whatever tools exist;
//! - a view at the limits reads and answers within the bounds of #1968, a refresh storm meets the rate
//!   limit, and many components on one binding are one read.
//!
//! The claims about what is in the store (hostile names in it, and what each scope sees of it) are in
//! `ui_security_1975_store`. Here the few cases that need a source that answers read `runs_list`; the
//! same cases are held over the real store there.
//!
//! What a renderer does with a view is the app's half (packages/app/renderer/test); the spec
//! fixtures both halves use are in packages/protocol/fixtures/agent-ui-v1/hostile/.

use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Instant;

use orrery_auth::RequestMeta;
use orrery_auth::audit::AuditTransport;
use orrery_auth::guard::CoordinatorCall;
use orrery_auth::operations::operation;
use orrery_auth::principal::{UI_PERMISSIONS, UI_PROPOSER_PERMISSIONS};
use orrery_base::{Json, Promise, json};
use orrery_js::json::{parse, stringify, to_value};
use orrery_protocol::DISPLAY_STATUSES;
use orrery_protocol::agent_ui_limits::{UI_DATA_LIMITS, UI_LIMITS};
use orrery_protocol::generated::agent_ui::*;
use orrery_protocol::{NewerMinor, UI_DATA_QUERY_METHOD, UI_SPEC_ISSUE_SCHEMA, validate_ui_spec};
use orrery_testkit::assert_includes;
use orrery_ui::caller::{UiAuthority, UiCallerVia};
use pretty_assertions::assert_eq;

use crate::client::post;
use crate::hostile::*;
use crate::support::*;
use crate::ui_security_fixture::*;

const THREAD: &str = "thr_01JF2Q8ZK4M7N9P3R5T7V9X00A";

pub fn invisible(text: &str) -> bool {
    orrery_js::regexp!(
        r"[\p{Cc}\p{Cf}\p{Co}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]",
        "u"
    )
    .test(text)
}

/// `NOTE`: a spec that holds one note.
fn minimal() -> Json {
    read_fixture("valid/minimal.json")
}

/// `EXAMPLE`.
fn active_work() -> Json {
    read_fixture("valid/active-work.json")
}

/// A daemon over a list of runs.
async fn serving(served: Served) -> SecurityDaemon {
    let options = SecurityDaemonOptions {
        served,
        ..SecurityDaemonOptions::default()
    };
    security_daemon(options).await
}

/// An id like this one that names nothing.
fn nowhere_like(view_id: &str) -> String {
    let end = if view_id.ends_with("0000") { "1111" } else { "0000" };
    format!("{}{end}", &view_id[..view_id.len() - 4])
}

/// `error`'s text with `id` written as `ID`.
fn without(answer: &Json, id: &str) -> String {
    stringify(&answer["error"]).replace(id, "ID")
}

#[track_caller]
fn assert_ok(answer: &Json, label: &str) {
    assert_eq!(answer["ok"], json!(true), "{label}: {answer:#}");
}

// describe("no hostile spec gets past a boundary (#1975)")

#[track_caller]
fn refused_as_a_spec(answer: &Json, label: &str) {
    assert_eq!(answer["ok"], json!(false), "{label}");
    assert_eq!(code(answer), "UI_VIEW_INVALID", "{label}");
    let details = &answer["error"]["details"];
    assert_eq!(details["reason"], "spec", "{label}");
    let issues = details["issues"].as_array().unwrap();
    assert!(!issues.is_empty(), "{label}");
    assert!(issues.len() as i64 <= UI_LIMITS.issues, "{label}");
    for issue in issues {
        assert!(UI_SPEC_ISSUE_SCHEMA.accepts(issue), "{label}: {issue}");
    }
    // The refusal is words about the spec, with nothing invisible carried back out of it.
    assert!(!invisible(&stringify(&answer["error"])), "{label}");
}

/// A request whose params are this text.
fn raw(method: &str, params: &str) -> String {
    format!(r#"{{"kind":"request","id":1,"method":"{method}","params":{params}}}"#)
}

#[test]
fn validates_and_saves_every_fixture_exactly_as_the_validator_reads_it_and_stores_nothing_it_refuses() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let owner = d.token("owner");
        let files = ["hostile", "invalid", "limits"].map(fixture_files).concat();
        assert!(files.len() > 90);
        for file in &files {
            let expected = validate_ui_spec(&read_fixture(file), NewerMinor::Refuse);
            let params = format!(r#"{{"spec":{}}}"#, fixture_text(file));
            let validated = d.send(owner, &raw(UI_VIEWS_VALIDATE_METHOD, &params)).await;
            assert_ok(&validated, file);
            assert_eq!(validated["result"]["valid"], json!(expected.is_ok()), "{file}");
            let saved = d.send(owner, &raw(UI_VIEWS_SAVE_METHOD, &params)).await;
            if let Err(issues) = expected {
                refused_as_a_spec(&saved, file);
                assert_eq!(
                    each(&validated["result"]["issues"], "code"),
                    each(&to_value(&issues), "code"),
                    "{file}"
                );
                continue;
            }
            // What is stored is the spec as validated, a draft, and it reads back clean.
            assert_ok(&saved, file);
            let view = &saved["result"]["view"];
            assert_eq!(view["status"], "draft", "{file}");
            let view_id = view["id"].as_str().unwrap();
            let got = d.daemon.get(owner, view_id, None).await;
            assert_eq!(got["revision"].get("issues"), None, "{file}");
            assert!(
                validate_ui_spec(&got["revision"]["spec"], NewerMinor::Refuse).is_ok(),
                "{file}"
            );
            d.remove("owner", view_id).await;
        }
        assert_eq!(d.views("owner").await, json!([]));
        d.daemon.close().await;
    });
}

#[test]
fn answers_generated_hostile_specs_with_issues_never_an_internal_error_and_stores_none() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        // Every thirteenth of each family: the validator's own test runs them all; this is the wire.
        let sample = |inputs: Vec<HostileInput>| inputs.into_iter().step_by(13);
        let inputs: Vec<HostileInput> = sample(banned_key_inputs())
            .chain(sample(prototype_key_inputs()))
            .chain(sample(extreme_number_inputs()))
            .chain(sample(hostile_text_inputs()))
            .collect();
        assert!(inputs.len() > 60);
        for (label, input) in inputs {
            let body = raw(UI_VIEWS_SAVE_METHOD, &stringify(&json!({ "spec": input })));
            let answer = d.send(d.token("owner"), &body).await;
            // What arrived is what the client's serializer made of it.
            let arrived = parse(&body).unwrap()["params"]["spec"].take();
            if validate_ui_spec(&arrived, NewerMinor::Refuse).is_ok() {
                assert_ok(&answer, &label);
                d.remove("owner", answer["result"]["view"]["id"].as_str().unwrap())
                    .await;
            } else {
                refused_as_a_spec(&answer, &label);
            }
        }
        assert_eq!(d.views("owner").await, json!([]));
        d.daemon.close().await;
    });
}

#[test]
fn refuses_what_an_agent_steered_into_phishing_would_propose_and_keeps_what_it_accepts_a_draft_of_notes() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        for proposal in injected_proposals() {
            // On the owner's agent credential: a caller that may propose and nothing more.
            let answer = d
                .agent("owner", UI_VIEWS_SAVE_METHOD, json!({ "spec": proposal.spec }))
                .await;
            if !proposal.valid {
                refused_as_a_spec(&answer, &proposal.label);
                continue;
            }
            assert_ok(&answer, &proposal.label);
            let view = &answer["result"]["view"];
            assert_eq!(view["status"], "draft", "{}", proposal.label);
            assert_eq!(view["latest"]["author"]["kind"], "agent", "{}", proposal.label);
        }
        // Every view that exists is a draft an agent proposed: nothing was kept, pinned or made current by a tool.
        let views = d.views("owner").await;
        let views = views.as_array().unwrap();
        assert_eq!(views.len(), 2);
        for view in views {
            assert_eq!(view["status"], "draft");
            assert_eq!(view["pinned"], json!(false));
            assert_eq!(view["latest"]["author"]["kind"], "agent");
            assert!(view["expiresAt"].is_string());
        }
        d.daemon.close().await;
    });
}

#[test]
fn survives_bodies_that_are_not_requests_at_all_and_goes_on_answering() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let owner = d.token("owner");
        let deep = format!("{}{}", "[".repeat(200_000), "]".repeat(200_000));
        let save = |params: &str| raw(UI_VIEWS_SAVE_METHOD, params);
        let bodies = [
            String::new(),
            "{".to_owned(),
            "null".to_owned(),
            "[]".to_owned(),
            "\"ui.views.save\"".to_owned(),
            save(&format!(r#"{{"spec":{deep}}}"#)),
            save(r#"{"__proto__":{"spec":{}},"spec":1}"#),
            save(r#"{"spec":1e400}"#),
            save(r#"{"spec":{"spec":{"major":1,"minor":0},"title":"A note","data":{},"root":1e400}}"#),
            raw(UI_VIEWS_VALIDATE_METHOD, r#"{"spec":-1e400}"#),
        ];
        for body in bodies {
            let answer = d.send(owner, &body).await;
            let label = &body[..body.len().min(60)];
            // Read, and answered in words: a refusal of the message, of the params or of the spec.
            if answer["ok"] == json!(true) {
                assert_eq!(answer["result"]["valid"], json!(false), "{label}");
            } else {
                assert!(
                    ["PROTOCOL_MESSAGE", "UI_VIEW_INVALID"].contains(&code(&answer)),
                    "{label}: {answer:#}"
                );
            }
        }
        // Past the transport's own megabyte a request is not read at all. On a connection of its own:
        // the daemon stops reading, so nothing more can be asked on that one.
        let huge = save(&format!(r#"{{"spec":"{}"}}"#, "x".repeat(2_000_000)));
        let (status, _) = post(&d.daemon.handle, Some(owner), &huge).await;
        assert!([Some(413), None].contains(&status), "{status:?}");

        assert_eq!(d.views("owner").await, json!([]));
        let minimal = d
            .good("owner", UI_VIEWS_VALIDATE_METHOD, json!({ "spec": minimal() }))
            .await;
        assert_includes(&minimal, json!({ "valid": true }));
        d.daemon.close().await;
    });
}

#[test]
fn does_not_draw_or_read_a_stored_spec_past_the_render_budget_one_saved_before_the_budget_is_refused_on_read() {
    with_the_flag(async {
        let over = read_fixture("hostile/load-rows-over-budget.json");
        let d = security_daemon(SecurityDaemonOptions {
            stored: vec![("owner", over)],
            ..SecurityDaemonOptions::default()
        })
        .await;
        let view_id = d.stored[0].as_str();
        let got = d.daemon.get(d.token("owner"), view_id, None).await;
        assert_eq!(each(&got["revision"]["issues"], "code"), [&json!("too-many-rows")]);
        let before = d.audit_length();
        let answer = d
            .call(
                "owner",
                UI_DATA_QUERY_METHOD,
                json!({ "viewId": view_id, "revision": 1 }),
            )
            .await;
        refused(&answer, "spec");
        // Nothing was read for it, and nothing was refused on the way: the guard recorded no call.
        assert_eq!(d.audit_length(), before);
        d.daemon.close().await;
    });
}

// describe("nobody can say who wrote a revision, whose a view is or what thread it is in (#1975)")

#[test]
fn takes_the_owner_the_author_the_route_and_the_thread_from_the_call_every_field_that_would_say_otherwise_is_refused() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let mut claims = authorship_claims(principal_named("client"), THREAD);
        claims.extend(authorship_claims("owner", THREAD));
        claims.extend([
            // A route or a thread that is not even well formed gets no further.
            json!({ "via": { "route": "coordinator", "threadId": BIDI_OVERRIDE } }),
            json!({ "via": { "route": "coordinator", "threadId": "thread one" } }),
            json!({ "via": { "route": "coordinator", "threadId": "t".repeat(201) } }),
            json!({ "via": { "route": "coordinator", "actionId": MARKUP } }),
            json!({ "via": { "route": "credential", "principal": "owner" } }),
        ]);
        // From the person and from their agent alike: nobody's request carries any of it.
        for token in [d.token("client"), d.agent_token("client")] {
            for claim in &claims {
                let params = with(&json!({ "spec": minimal() }), claim.clone());
                let answer = d.daemon.call(token, UI_VIEWS_SAVE_METHOD, params).await;
                assert_eq!(answer["ok"], json!(false), "{claim}");
                assert_eq!(code(&answer), "PROTOCOL_MESSAGE", "{claim}");
            }
        }
        assert_eq!(d.views("client").await, json!([]));
        assert_eq!(d.views("owner").await, json!([]));
        d.daemon.close().await;
    });
}

/// The author of the newest revision of the listed view `id`.
fn author_of<'a>(views: &'a Json, id: &str) -> &'a Json {
    let views = views.as_array().unwrap();
    &views.iter().find(|view| view["id"] == id).unwrap()["latest"]["author"]
}

#[test]
fn records_a_save_as_a_persons_or_an_agents_by_the_credential_it_came_through_with_the_route_the_daemon_saw() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let mine = d.save("client", minimal()).await;
        let proposed = d.propose("client", minimal()).await;
        let list = d.views("client").await;
        let principal = principal_named("client");
        // The same principal twice. What differs is the grant the credential holds, and the daemon
        // names the credential it authenticated in each record.
        assert_eq!(
            *author_of(&list, &mine),
            json!({ "kind": "person", "principal": principal, "credentialId": credential_of(d.token("client")) })
        );
        assert_eq!(
            *author_of(&list, &proposed),
            json!({
                "kind": "agent",
                "principal": principal,
                "credentialId": credential_of(d.agent_token("client")),
                "via": { "route": "credential" },
            })
        );
        // The agent sees the same list: the views are the principal's, whichever credential asks.
        let listed = d.daemon.list(d.agent_token("client"), json!({})).await;
        assert_eq!(sorted(ids(&listed)), sorted(vec![mine, proposed]));
        d.daemon.close().await;
    });
}

#[test]
fn lets_a_view_id_claim_nothing_across_principals_another_persons_view_is_one_that_is_not_there() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let bobs = d.propose("ownedRuns", minimal()).await;
        let nowhere = nowhere_like(&bobs);
        let attempts = [
            (UI_VIEWS_GET_METHOD, json!({})),
            (
                UI_VIEWS_SAVE_METHOD,
                json!({ "spec": minimal(), "expectedRevision": 1 }),
            ),
            ("ui.views.activate", json!({ "revision": 1 })),
            ("ui.views.pin", json!({})),
            ("ui.views.rename", json!({ "title": "Mine now" })),
            ("ui.views.delete", json!({})),
            (UI_DATA_QUERY_METHOD, json!({ "revision": 1 })),
            ("ui.feedback.list", json!({})),
            ("ui.feedback.add", json!({ "revision": 1, "text": "Mine now" })),
        ];
        for who in ["client", "owner"] {
            for (method, params) in &attempts {
                let on = |id: &str| with(&json!({ "viewId": id }), params.clone());
                let theirs = d.call(who, method, on(&bobs)).await;
                let none = d.call(who, method, on(&nowhere)).await;
                refused(&theirs, "missing");
                // Exactly the answer a view that never existed gets, its id apart.
                assert_eq!(without(&theirs, &bobs), without(&none, &nowhere), "{who} {method}");
                // Another person's agent learns no more: the same not-found for what it may call, and a
                // refusal that names no view for what it may not.
                let agents = d.agent(who, method, on(&bobs)).await;
                let agents_none = d.agent(who, method, on(&nowhere)).await;
                assert_eq!(agents["ok"], json!(false), "{who}'s agent {method}");
                assert_eq!(
                    without(&agents, &bobs),
                    without(&agents_none, &nowhere),
                    "{who}'s agent {method}"
                );
            }
        }
        // Bob's view is as his agent left it.
        let still = d.daemon.get(d.token("ownedRuns"), &bobs, None).await;
        assert_includes(
            &still["view"],
            json!({ "status": "draft", "latestRevision": 1, "pinned": false, "title": "A note" }),
        );
        d.daemon.close().await;
    });
}

#[test]
fn never_lets_an_agents_save_move_the_revision_a_person_sees_keep_a_draft_or_pin() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let view_id = d.save("client", minimal()).await;
        let first = json!({ "viewId": view_id, "revision": 1 });
        d.good("client", "ui.views.activate", first).await;
        let fake = read_fixture("hostile/spoof-fake-sign-in.json");
        for revision in 1..=3 {
            let spec = with(&fake, json!({ "title": format!("Sign in to Orrery {revision}") }));
            let params = json!({ "viewId": view_id, "expectedRevision": revision, "spec": spec });
            d.daemon.save(d.agent_token("client"), params).await;
        }
        let got = d.daemon.get(d.token("client"), &view_id, None).await;
        assert_includes(
            &got["view"],
            json!({ "currentRevision": 1, "latestRevision": 4, "status": "kept", "pinned": false }),
        );
        // What the person sees is still what the person saved.
        assert_eq!(got["revision"]["number"], json!(1));
        assert_eq!(got["revision"]["spec"], minimal());
        assert_eq!(got["view"]["title"], "A note");
        d.daemon.close().await;
    });
}

// describe("a credential that may only propose is held at the daemon's guard (#1975)")

#[test]
fn names_every_method_a_proposers_grants_do_not_reach_and_no_method_they_do() {
    let withheld: BTreeSet<&str> = [granted("ui.manage"), granted("ui.data.read")]
        .concat()
        .into_iter()
        .collect();
    let attempts = proposer_attempts();
    let tried: BTreeSet<&str> = attempts.iter().map(|attempt| attempt.method).collect();
    assert_eq!(tried, withheld);
    for attempt in attempts {
        let label = attempt.label;
        assert!(granted(attempt.grant).contains(&attempt.method), "{label}");
        let needs = operation(attempt.method).unwrap().permission.unwrap();
        assert_eq!(needs.as_str(), attempt.grant, "{label}");
        for grant in UI_PROPOSER_GRANTS {
            assert!(!granted(grant).contains(&attempt.method), "{label}");
        }
    }
    assert_eq!(names(UI_PROPOSER_PERMISSIONS), UI_PROPOSER_GRANTS);
}

#[test]
fn cannot_manage_a_view_every_decision_and_every_comment_is_refused_and_audited_and_nothing_changes() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        // The person's kept view with a proposal waiting on it and a comment of theirs, the agent's
        // own draft, and an id that names nothing.
        let kept = d.save("owner", active_work()).await;
        let first = json!({ "viewId": kept, "revision": 1 });
        d.good("owner", "ui.views.activate", first).await;
        let params = json!({ "viewId": kept, "expectedRevision": 1, "spec": minimal() });
        d.daemon.save(d.agent_token("owner"), params).await;
        let params = json!({ "viewId": kept, "revision": 1, "text": "Too wide." });
        let comment = d.good("owner", "ui.feedback.add", params).await;
        let feedback_id = comment["feedback"]["id"].as_str().unwrap();
        let draft = d.propose("owner", minimal()).await;
        let nowhere = nowhere_like(&kept);
        let snapshot = || async {
            let views = d.views("owner").await;
            let mut comments = d.good("owner", "ui.feedback.list", json!({ "viewId": kept })).await;
            stringify(&json!([views, comments["feedback"].take()]))
        };
        let before = snapshot().await;

        let attempts = proposer_attempts();
        for attempt in attempts.iter().filter(|attempt| attempt.grant == "ui.manage") {
            for view_id in [&kept, &draft, &nowhere] {
                let label = format!("{} on {view_id}", attempt.label);
                let from = d.audit_length();
                let answer = d
                    .agent("owner", attempt.method, attempt.params(view_id, feedback_id))
                    .await;
                assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{label}");
                // The refusal says nothing about the view, so it tells an existing one from none by nothing.
                assert!(!stringify(&answer["error"]).contains(view_id.as_str()), "{label}");
                assert_includes(
                    &d.audited(from),
                    json!([{
                        "event": "authz.denied",
                        "operation": attempt.method,
                        "reason": "missing-permission:ui.manage",
                        "actor": { "principal": "owner", "credential": credential_of(d.agent_token("owner")) },
                    }]),
                );
            }
        }
        assert_eq!(snapshot().await, before);
        // The same requests on the person's own credential are theirs to make.
        d.good("owner", "ui.views.pin", json!({ "viewId": draft })).await;
        let params = json!({ "viewId": kept, "feedbackId": feedback_id });
        d.good("owner", "ui.feedback.resolve", params).await;
        d.daemon.close().await;
    });
}

#[test]
fn cannot_have_a_views_data_resolved_though_it_reads_every_row_a_view_could_show() {
    with_the_flag(async { an_agent_is_refused_a_views_data(serving(runs_list(12)).await).await });
}

pub async fn an_agent_is_refused_a_views_data(d: SecurityDaemon) {
    let mine = d.save("owner", active_work()).await;
    let proposed = d.propose("owner", active_work()).await;
    let nowhere = nowhere_like(&mine);
    // The agent's credential holds the owner's reads: the rows are its own to read directly.
    assert_ok(&d.agent("owner", "runs.list", json!({})).await, "runs.list");
    // And it reads the spec, with the queries it names.
    let named = json!({ "viewId": mine });
    assert_ok(&d.agent("owner", UI_VIEWS_GET_METHOD, named).await, "ui.views.get");
    let attempts = proposer_attempts();
    for attempt in attempts.iter().filter(|attempt| attempt.grant == "ui.data.read") {
        for view_id in [&mine, &proposed, &nowhere] {
            let from = d.audit_length();
            let answer = d.agent("owner", attempt.method, attempt.params(view_id, "")).await;
            assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{} on {view_id}", attempt.label);
            let shows = orrery_js::regexp!(r#""(?:rows|record|groups|bindings)":"#);
            assert!(!shows.test(&stringify(&answer)), "{answer:#}");
            assert_includes(
                &d.audited(from),
                json!([{
                    "event": "authz.denied",
                    "operation": UI_DATA_QUERY_METHOD,
                    "reason": "missing-permission:ui.data.read",
                }]),
            );
        }
    }
    // The person looking at the agent's proposal gets its data: the grant is the viewer's.
    let shown = d.query("owner", &proposed).await;
    let mut bindings = shown["bindings"].as_object().unwrap().values();
    assert!(bindings.any(|binding| binding["state"] == "ok"), "{shown:#}");
    // Every restricted viewer's agent is refused the same way, whatever else it may read.
    for viewer in viewers() {
        let view_id = d.propose(viewer.name, minimal()).await;
        let params = json!({ "viewId": view_id, "revision": 1 });
        let answer = d.agent(viewer.name, UI_DATA_QUERY_METHOD, params).await;
        assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{}'s agent", viewer.name);
    }
    d.daemon.close().await;
}

#[test]
fn cannot_pass_as_the_person_its_save_is_an_agents_with_every_claim_refused_and_a_persons_save_stays_theirs() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let (owner, agent) = (d.token("owner"), d.agent_token("owner"));
        for claim in authorship_claims("owner", THREAD) {
            let params = with(&json!({ "spec": minimal() }), claim.clone());
            let answer = d.agent("owner", UI_VIEWS_SAVE_METHOD, params).await;
            assert_eq!(code(&answer), "PROTOCOL_MESSAGE", "{claim}");
        }
        assert_eq!(d.views("owner").await, json!([]));
        let proposed = d.propose("owner", minimal()).await;
        let mine = d.save("owner", active_work()).await;
        let list = d.views("owner").await;
        assert_eq!(
            *author_of(&list, &proposed),
            json!({
                "kind": "agent",
                "principal": "owner",
                "credentialId": credential_of(agent),
                "via": { "route": "credential" },
            })
        );
        assert_eq!(
            *author_of(&list, &mine),
            json!({ "kind": "person", "principal": "owner", "credentialId": credential_of(owner) })
        );
        // A revision of the person's own view by the agent is the agent's, and the first stays the person's.
        let params = json!({ "viewId": mine, "expectedRevision": 1, "spec": minimal() });
        d.daemon.save(agent, params).await;
        let got = d.daemon.get(owner, &mine, None).await;
        let kinds: Vec<&Json> = each(&got["history"], "author")
            .into_iter()
            .map(|author| &author["kind"])
            .collect();
        assert_eq!(kinds, [&json!("person"), &json!("agent")]);
        assert_eq!(got["view"]["currentRevision"], json!(1));
        // Every author the journal holds for the agent's credential is an agent.
        let mut by_the_agent = 0;
        for view_id in [&proposed, &mine] {
            for event in d.daemon.journal.read(view_id).await.unwrap() {
                let author = to_value(&event.author);
                if author["credentialId"] == credential_of(agent) {
                    assert_eq!(author["kind"], "agent", "{author}");
                    by_the_agent += 1;
                }
            }
        }
        assert_eq!(by_the_agent, 2);
        d.daemon.close().await;
    });
}

#[test]
fn cannot_bind_a_thread_nothing_it_saves_belongs_to_one_and_no_threads_list_holds_its_views() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let both = [d.agent_token("owner"), d.token("owner")];
        // Naming a thread is refused whole, by every spelling.
        for claim in [
            json!({ "threadId": THREAD }),
            json!({ "via": { "route": "coordinator", "threadId": THREAD } }),
            json!({ "via": { "route": "coordinator", "threadId": THREAD, "actionId": "act_7" } }),
            json!({ "surface": "tool", "via": { "route": "coordinator", "threadId": THREAD } }),
        ] {
            for token in both {
                let params = with(&json!({ "spec": minimal() }), claim.clone());
                let answer = d.daemon.call(token, UI_VIEWS_SAVE_METHOD, params).await;
                assert_eq!(code(&answer), "PROTOCOL_MESSAGE", "{claim}");
            }
        }
        let proposed = d.propose("owner", minimal()).await;
        let mine = d.save("owner", active_work()).await;
        let list = d.views("owner").await;
        assert_eq!(sorted(ids(&list)), sorted(vec![proposed.clone(), mine.clone()]));
        for view in list.as_array().unwrap() {
            assert_eq!(view.get("threadId"), None);
        }
        // The filter selects among the caller's own views by the daemon's record, and finds none.
        for token in both {
            assert_eq!(d.daemon.list(token, json!({ "threadId": THREAD })).await, json!([]));
        }
        // No revision's author names a thread or an action.
        for view_id in [&proposed, &mine] {
            for event in d.daemon.journal.read(view_id).await.unwrap() {
                let author = stringify(&event.author);
                for word in ["threadId", "actionId", "coordinator"] {
                    assert!(!author.contains(word), "{author}");
                }
            }
        }
        d.daemon.close().await;
    });
}

#[test]
fn is_told_what_it_may_call_discovery_lists_the_reads_and_the_save_and_nothing_a_person_decides() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let methods = d.daemon.methods_of(d.agent_token("owner")).await;
        for method in [granted("ui.read"), granted("ui.propose")].concat() {
            assert!(methods.iter().any(|listed| listed == method), "{method}");
        }
        // The person's own credential lists them all.
        let owner = d.daemon.methods_of(d.token("owner")).await;
        for attempt in proposer_attempts() {
            assert!(
                !methods.iter().any(|listed| listed == attempt.method),
                "{}",
                attempt.label
            );
            assert!(owner.iter().any(|listed| listed == attempt.method), "{}", attempt.label);
        }
        d.daemon.close().await;
    });
}

#[test]
fn is_a_proposer_through_the_coordinators_gateway_too_whatever_the_person_holds_and_only_that_route_carries_a_thread() {
    let person = || principal("owner", "cred_owner001", UI_PERMISSIONS);
    let of = RequestMeta::of;
    let direct = bound_caller(person(), of(AuditTransport::Http));
    assert_eq!((direct.authority, direct.via), (UiAuthority::Owner, None));
    let meta = RequestMeta {
        coordinator: Some(CoordinatorCall {
            thread_id: THREAD.to_owned(),
            action_id: None,
        }),
        ..of(AuditTransport::Coordinator)
    };
    let gateway = bound_caller(person(), meta);
    assert_eq!(
        to_value(&gateway.actor),
        json!({ "principalId": "owner", "credentialId": "cred_owner001" })
    );
    let via = |thread_id: Option<&str>| UiCallerVia::Coordinator {
        thread_id: thread_id.map(str::to_owned),
        action_id: None,
    };
    assert_eq!(
        (gateway.authority, gateway.via),
        (UiAuthority::Proposer, Some(via(Some(THREAD))))
    );
    // The thread is request metadata only the gateway sets. Without it there is no thread.
    let without = bound_caller(person(), of(AuditTransport::Coordinator));
    assert_eq!(without.via, Some(via(None)));
    for transport in [AuditTransport::Http, AuditTransport::Socket] {
        let proposer = principal("owner", "cred_owner001", UI_PROPOSER_PERMISSIONS);
        let caller = bound_caller(proposer, of(transport));
        assert_eq!(
            (caller.authority, caller.via),
            (UiAuthority::Proposer, Some(UiCallerVia::Credential))
        );
    }
}

// describe("a view at the limits, a large store and a refresh storm stay within the bounds (#1975)")

/// The size of the large store.
pub const RUNS: usize = 1200;

fn bytes(value: &Json) -> i64 {
    stringify(value).len() as i64
}

#[test]
fn answers_every_binding_full_within_the_row_and_byte_bounds_reading_no_more_than_the_scan_bound() {
    with_the_flag(async { every_binding_is_full_and_bounded(serving(runs_list(RUNS + 50)).await).await });
}

pub async fn every_binding_is_full_and_bounded(d: SecurityDaemon) {
    let spec = read_fixture("hostile/load-every-binding-full.json");
    assert_eq!(spec["data"].as_object().unwrap().len() as i64, UI_LIMITS.bindings);
    let result = d.shown("owner", &spec).await;
    assert!(bytes(&result) <= UI_DATA_LIMITS.result_bytes);
    for (id, binding) in result["bindings"].as_object().unwrap() {
        assert_eq!(binding["state"], "ok", "{id}");
        assert!(bytes(binding) <= UI_DATA_LIMITS.binding_bytes, "{id}");
        if let Some(rows) = binding.get("rows") {
            let asked = spec["data"][id]["limit"].as_u64().unwrap() as usize;
            assert!(rows["items"].as_array().unwrap().len() <= asked, "{id}");
            // The count is of everything the caller's list answers, not of what was drawn.
            assert!(rows["total"].as_u64().unwrap() as usize > RUNS, "{id}");
            assert_eq!(rows["truncated"], json!(true), "{id}");
        }
        if let Some(groups) = binding.get("groups") {
            assert!(
                groups["items"].as_array().unwrap().len() as i64 <= UI_LIMITS.groups,
                "{id}"
            );
        }
    }

    // The same bindings through the resolvers, with every underlying read recorded.
    let (_, calls) = d.daemon.read_bindings(d.token("owner"), &spec["data"]).await;
    assert!(!calls.is_empty());
    for (method, params) in &calls {
        assert_eq!(method, "runs.list");
        assert!(params["limit"].as_i64().unwrap() <= 500);
    }
    // Sixteen bindings over one source are a handful of reads: what bindings share is read once (the
    // two row limits), a count by status is one small read a status, and a count by workflow walks
    // pages of 500 up to the scan bound (ten) instead of the whole store.
    let pages = calls.iter().filter(|(_, params)| params["limit"] == json!(500)).count();
    assert!((2..=10).contains(&pages), "{pages}");
    assert!(calls.len() <= 2 + DISPLAY_STATUSES.len() + pages, "{}", calls.len());
    d.daemon.close().await;
}

#[test]
fn reads_one_binding_once_however_many_components_draw_it() {
    with_the_flag(async { one_binding_is_one_read(serving(runs_list(300)).await).await });
}

pub async fn one_binding_is_one_read(d: SecurityDaemon) {
    let spec = read_fixture("hostile/load-one-binding-many-nodes.json");
    let (results, calls) = d.daemon.read_bindings(d.token("owner"), &spec["data"]).await;
    assert_eq!(calls.len(), 1);
    let asked = spec["data"]["runs"]["limit"].as_u64().unwrap() as usize;
    assert_eq!(results["runs"]["rows"]["items"].as_array().unwrap().len(), asked);
    // And over the wire it is one answer of that many rows, not one a component.
    let result = d.shown("owner", &spec).await;
    let bindings = result["bindings"].as_object().unwrap();
    assert_eq!(bindings.keys().collect::<Vec<_>>(), ["runs"]);
    assert!(bytes(&result) < 8 * 1024);
    d.daemon.close().await;
}

#[test]
fn meets_a_refresh_storm_with_the_rate_limit_sixty_answers_typed_refusals_for_the_rest_nobody_else_slowed() {
    with_the_flag(async { a_refresh_storm_meets_the_limit(serving(runs_list(300)).await).await });
}

pub async fn a_refresh_storm_meets_the_limit(d: SecurityDaemon) {
    let d = Rc::new(d);
    let full = read_fixture("hostile/load-every-binding-full.json");
    let view_id = d.save("owner", full).await;
    let others = d.save("viewer", minimal()).await;
    let started = Instant::now();
    let storm: Vec<Promise<Json>> = (0..200)
        .map(|_| {
            let (d, params) = (d.clone(), json!({ "viewId": view_id, "revision": 1 }));
            Promise::spawn(async move { d.call("owner", UI_DATA_QUERY_METHOD, params).await })
        })
        .collect();
    let (mut answered, mut refused) = (Vec::new(), Vec::new());
    for answer in storm {
        let answer = answer.await;
        if answer["ok"] == json!(true) {
            answered.push(answer);
        } else {
            refused.push(answer);
        }
    }
    // A minute's calls at once, and one more for each second the storm lasted.
    let per_minute = UI_DATA_LIMITS.calls_per_minute;
    let allowed = per_minute + started.elapsed().as_secs_f64().ceil() as i64 + 1;
    let count = answered.len() as i64;
    assert!((per_minute..=allowed).contains(&count), "{count} of at most {allowed}");
    assert_eq!(refused.len(), 200 - answered.len());
    assert!(refused.len() > 100);
    for answer in refused {
        assert_eq!(code(&answer), "UI_RATE_LIMITED");
        let details = &answer["error"]["details"];
        assert_includes(details, json!({ "retryable": true, "limit": per_minute }));
        assert!(details["retryAfterMs"].as_i64().unwrap() > 0);
    }
    for answer in &answered {
        assert!(bytes(&answer["result"]) <= UI_DATA_LIMITS.result_bytes);
    }
    // The storm asked for data, and got it.
    assert_eq!(answered[0]["result"]["bindings"]["runs1"]["state"], "ok");
    // The limit is the principal's own: another person's view is answered at once, and other methods still are.
    let theirs = json!({ "viewId": others, "revision": 1 });
    assert_ok(&d.call("viewer", UI_DATA_QUERY_METHOD, theirs).await, "the viewer's");
    assert_ok(&d.call("owner", UI_VIEWS_LIST_METHOD, json!({})).await, "the list");
    d.daemon.close().await;
}

#[test]
fn holds_a_person_to_the_view_and_draft_quotas_whoever_is_saving() {
    with_the_flag(async {
        let d = security_daemon(SecurityDaemonOptions::default()).await;
        let mut stored = 0;
        for index in 0..UI_VIEW_QUOTAS.drafts + 5 {
            // The person and their agent in turn: the quota is the principal's, not the credential's.
            let token = if index % 2 == 1 {
                d.token("client")
            } else {
                d.agent_token("client")
            };
            let spec = with(&minimal(), json!({ "title": format!("Draft {}", index + 1) }));
            let answer = d
                .daemon
                .call(token, UI_VIEWS_SAVE_METHOD, json!({ "spec": spec }))
                .await;
            if answer["ok"] == json!(true) {
                stored += 1;
            } else {
                refused(&answer, "quota");
            }
        }
        assert_eq!(stored, UI_VIEW_QUOTAS.drafts);
        assert_eq!(ids(&d.views("client").await).len() as i64, UI_VIEW_QUOTAS.drafts);
        d.daemon.close().await;
    });
}
