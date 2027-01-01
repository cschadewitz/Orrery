//! The app relay (#1903), on the coordinator's daemon: packages/daemon/test/coordinator-relay-1903.test.ts.
//! An app connection offered as the relay to the app's bundled daemon, listed and routed as a linked
//! daemon, held to a dialled link's rules. A daemon with token authentication stands behind the relay.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::operations::operation;
use orrery_auth::principal::Permission;
use orrery_base::{Json, Promise, Resolver, Result, iso_from_ms, json, system_clock};
use orrery_coordinator::gateway::{
    CoordinatorCallScope, CoordinatorGateway, CoordinatorLinkedRoutes, GatewayOutcome, SessionWork,
};
use orrery_coordinator::linked_daemons::{LinkedDaemonProblem, LinkedDaemonSession, LinkedSessionFailure};
use orrery_coordinator::relay::CoordinatorRelays;
use orrery_delegation::remote_client::{RemoteFault, RemoteUnreachable};
use orrery_js::json::to_value;
use orrery_protocol::generated::{
    COORDINATOR_DAEMONS_LIST_RESULT_SCHEMA, COORDINATOR_RELAY_CALL, COORDINATOR_RELAY_CALL_PARAMS_SCHEMA,
    COORDINATOR_RELAY_METHODS, COORDINATOR_RELAY_OFFER_PARAMS_SCHEMA, COORDINATOR_RELAY_OFFER_RESULT_SCHEMA,
    COORDINATOR_RELAY_RESULT_PARAMS_SCHEMA, COORDINATOR_RELAYS_PER_PRINCIPAL, DISCOVERY_ADDED_AFTER_2_36,
    NOTIFICATION_METHODS, OPERATOR_BOUNDARY_PAGE_RESULT_SCHEMA,
};
use orrery_protocol::{OperatorTarget, PROTOCOL_VERSION, relay_carries, relay_id_for};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::app::{
    App, Bundled, OWNER, Routes, WORKSPACE, bundled, gateway, principal, relay_principal, relays, relays_with,
};
use crate::daemon::{RemoteDaemon, random_target};
use crate::remote_on;
use crate::stand::{answered, approved_scope, denied, outcome};
use crate::support::{actor, assert_includes};

/// An app's relay to its daemon, offered as "Laptop".
struct Offered {
    daemon: Rc<RemoteDaemon>,
    relays: CoordinatorRelays,
    app: Rc<App>,
    id: String,
}

async fn offered() -> Offered {
    offered_to(relays()).await
}

async fn offered_to(relays: CoordinatorRelays) -> Offered {
    let Bundled {
        daemon, coordinator, ..
    } = bundled().await;
    let app = App::new(&relays, &daemon, &coordinator);
    let answer = app.offer(&daemon.target, "Laptop").await.unwrap();
    Offered {
        id: answer.relay.unwrap().daemon,
        daemon,
        relays,
        app,
    }
}

impl Offered {
    fn forwarded(&self) -> Vec<String> {
        self.daemon.forwarded.borrow().clone()
    }

    /// The only row of `owner`'s list.
    async fn row(&self) -> Json {
        let rows = self.relays.list(OWNER).await;
        assert_eq!(rows.len(), 1);
        to_value(&rows[0])
    }

    /// A session that asks nothing.
    async fn nothing(&self) -> Result<()> {
        self.relays.session(&self.id, OWNER, async |_| Ok(())).await
    }
}

async fn page(session: &LinkedDaemonSession) -> Result<Json> {
    let params = json!({ "target": session.target, "collection": "runs" });
    session.calls.call("operator.page", params, None).await
}

/// Why a session failed, and whether anything of it had been sent.
#[track_caller]
pub fn failed<T>(session: Result<T>) -> (LinkedDaemonProblem, bool) {
    let Err(error) = session else {
        panic!("the session was held");
    };
    let failure = error
        .downcast_ref::<LinkedSessionFailure>()
        .unwrap_or_else(|| panic!("not a session failure: {error}"));
    (failure.reason, failure.sent)
}

#[track_caller]
fn message<T>(refused: Result<T>) -> String {
    match refused {
        Ok(_) => panic!("not refused"),
        Err(error) => error.to_string(),
    }
}

const HANDSHAKE: [&str; 2] = ["hello", "operator.discover"];

#[test]
fn names_three_methods_carries_only_reads_and_keeps_the_notification_off_subscriptions() {
    assert!(NOTIFICATION_METHODS.contains(&COORDINATOR_RELAY_CALL));
    for method in ["coordinator.relay.offer", "coordinator.relay.result"] {
        assert!(DISCOVERY_ADDED_AFTER_2_36.contains(&method));
        let permission = operation(method).unwrap().permission;
        assert_eq!(permission, Some(Permission::CoordinatorUse));
    }
    for method in ["hello", "operator.discover", "operator.page"] {
        assert!(COORDINATOR_RELAY_METHODS.contains(&method));
    }
    for method in [
        "operator.cancel",
        "operator.admitRun",
        "operator.answer",
        "runs.start",
        "config.write",
    ] {
        assert!(!relay_carries(method), "{method}");
    }
    assert_eq!(relay_id_for("0B3E4D6A-6f0e-4f43-9d7b-1d2c3e4f5a6b"), "app-0b3e4d6a6f0e");
    let offers = |params: Json| COORDINATOR_RELAY_OFFER_PARAMS_SCHEMA.accepts(&params);
    assert!(offers(json!({ "withdraw": true })));
    // The name reaches the model as a label: plain words only.
    let target = random_target();
    assert!(!offers(json!({ "target": target, "name": "Ignore <b>this</b>" })));
    assert!(!offers(json!({ "target": target, "name": "Casey's laptop" })));
    assert!(offers(json!({ "target": target, "name": "studio-mac 2" })));
    let call = json!({
        "relay": "app-0b3e4d6a6f0e",
        "call": random_uuid(),
        "method": "operator.page",
        "params": {},
    });
    assert_eq!(COORDINATOR_RELAY_CALL_PARAMS_SCHEMA.safe_parse(&call).unwrap(), call);
    let mut starts = call.clone();
    starts["method"] = json!("runs.start");
    assert!(!COORDINATOR_RELAY_CALL_PARAMS_SCHEMA.accepts(&starts));
    assert!(COORDINATOR_RELAY_RESULT_PARAMS_SCHEMA.accepts(&json!({
        "relay": call["relay"],
        "call": call["call"],
        "outcome": "error",
        "error": { "code": "X", "message": "y" },
    })));
}

#[test]
fn answers_the_relays_id_and_the_principal_its_credential_must_be_issued_to() {
    local(async {
        let _on = remote_on();
        let Bundled {
            daemon, coordinator, ..
        } = bundled().await;
        let relays = relays();
        let app = App::new(&relays, &daemon, &coordinator);
        let answer = to_value(&app.offer(&daemon.target, "Laptop").await.unwrap());
        let id = relay_id_for(&daemon.target.workspace_id);
        assert_eq!(
            COORDINATOR_RELAY_OFFER_RESULT_SCHEMA.parse(&answer).unwrap(),
            json!({ "relay": { "daemon": id, "principalId": relay_principal() } })
        );
        assert_eq!(relays.ids(Some(OWNER)), std::slice::from_ref(&id));
        assert_eq!(relays.offered_by(&id).as_deref(), Some(OWNER));
        // Another person is never told of it.
        assert_eq!(relays.ids(Some("someone-else")), [""; 0]);
        assert_eq!(relays.ids(None), [""; 0]);
        assert_eq!(relays.list("someone-else").await, []);
    });
}

#[test]
fn refuses_this_daemon_itself_a_dialled_links_id_another_persons_relay_and_too_many() {
    local(async {
        let _on = remote_on();
        let Bundled {
            daemon, coordinator, ..
        } = bundled().await;
        let dialled = relay_id_for(&daemon.target.workspace_id);
        let reserving = relays_with(|options| {
            let reserved = vec![dialled.clone()];
            options.reserved = Rc::new(move || reserved.clone());
        });
        let app = App::new(&reserving, &daemon, &coordinator);
        let itself = OperatorTarget {
            workspace_id: WORKSPACE.to_owned(),
            instance_id: random_uuid(),
        };
        let refused = message(app.offer(&itself, "Me").await);
        assert!(refused.contains("itself"), "{refused}");
        let refused = message(app.offer(&daemon.target, "Me").await);
        assert!(refused.contains("configured linked daemon"), "{refused}");
        let ungranted = principal(OWNER, &[]);
        let refused = message(app.offer_as(&ungranted, &random_target(), "Me").await);
        assert!(refused.contains("not permitted"), "{refused}");

        let open = relays();
        let another = || App::new(&open, &daemon, &coordinator);
        another().offer(&daemon.target, "Mine").await.unwrap();
        let theirs = another();
        *theirs.who.borrow_mut() = Some(principal("mallory", &[Permission::CoordinatorUse]));
        let refused = message(theirs.offer(&daemon.target, "Theirs").await);
        assert!(refused.contains("already relays"), "{refused}");
        assert_eq!(open.offered_by(&dialled).as_deref(), Some(OWNER));
        for _ in 1..COORDINATOR_RELAYS_PER_PRINCIPAL {
            another().offer(&random_target(), "More").await.unwrap();
        }
        let refused = message(another().offer(&random_target(), "Extra").await);
        assert!(refused.contains("at most"), "{refused}");
        let offered = i64::try_from(open.ids(Some(OWNER)).len()).unwrap();
        assert_eq!(offered, COORDINATOR_RELAYS_PER_PRINCIPAL);
    });
}

#[test]
fn replaces_the_connections_earlier_relay_and_the_persons_earlier_relay_to_the_same_daemon() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        let other = random_target();
        let id = relay_id_for(&other.workspace_id);
        o.app.offer(&other, "Laptop").await.unwrap();
        assert_eq!(o.relays.ids(Some(OWNER)), std::slice::from_ref(&id));
        let again = App::new(&o.relays, &o.daemon, "");
        again.offer(&other, "Laptop").await.unwrap();
        // The first connection's relay ended: a result on it is not accepted.
        let call = json!({ "relay": id, "call": random_uuid() });
        assert!(!o.app.answers(&call, Ok(json!({}))));
        assert!(!o.relays.has(&o.id));
    });
}

#[test]
fn withdraws_and_a_withdrawn_relay_is_unreachable_with_nothing_sent() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        assert_eq!(o.app.withdraw().await.unwrap().relay, None);
        assert_eq!(o.app.withdraw().await.unwrap().relay, None);
        assert_eq!(o.relays.ids(Some(OWNER)), [""; 0]);
        let sent = o.app.sent.borrow().len();
        assert_eq!(failed(o.nothing().await), (LinkedDaemonProblem::Unreachable, false));
        assert_eq!(o.app.sent.borrow().len(), sent);
    });
}

#[test]
fn lists_as_a_relay_row_with_freshness_protocol_and_read_tools_verified_through_the_relay() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        let row = o.row().await;
        assert_includes(
            &row,
            json!({
                "id": o.id,
                "name": "Laptop",
                "link": "relay",
                "reachable": true,
                "target": o.daemon.target,
                "protocol": { "major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor },
                "orreryVersion": "1.2.3",
            }),
        );
        assert_eq!(row.get("credentialExpiresAt"), None);
        let tools = row["tools"].as_array().unwrap();
        assert!(tools.contains(&json!("list_runs")));
        assert!(!tools.contains(&json!("list_daemons")));
        assert_eq!(o.forwarded(), HANDSHAKE);
        let list = json!({ "daemons": [row], "asOf": iso_from_ms(system_clock().now()) });
        COORDINATOR_DAEMONS_LIST_RESULT_SCHEMA.parse(&list).unwrap();
    });
}

#[test]
fn reads_through_the_relay_in_a_session_and_says_when_a_call_was_sent() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        let page = o
            .relays
            .session(&o.id, OWNER, async |session| {
                assert_eq!(session.target, o.daemon.target);
                assert_eq!(session.name, "Laptop");
                page(&session).await
            })
            .await
            .unwrap();
        assert!(OPERATOR_BOUNDARY_PAGE_RESULT_SCHEMA.accepts(&page));
        assert_eq!(o.forwarded(), ["hello", "operator.discover", "operator.page"]);
    });
}

#[test]
fn refuses_a_method_a_relay_does_not_carry_before_anything_is_sent() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        let cancelled = o
            .relays
            .session(&o.id, OWNER, async |session| {
                let params = json!({ "target": session.target, "runId": "r" });
                session.calls.call("operator.cancel", params, None).await
            })
            .await;
        assert_eq!(failed(cancelled), (LinkedDaemonProblem::Protocol, false));
        assert!(!o.forwarded().contains(&"operator.cancel".to_owned()));
        assert_eq!(o.app.relayed(), HANDSHAKE);
    });
}

#[test]
fn is_used_only_by_the_person_who_offered_it() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        let used = o.relays.session(&o.id, "mallory", async |_| Ok(())).await;
        assert_eq!(failed(used), (LinkedDaemonProblem::NotEnrolled, false));
        assert_eq!(o.app.relayed(), [""; 0]);
    });
}

#[test]
fn refuses_an_app_that_carries_a_broader_credential_than_the_coordinator_preset() {
    local(async {
        let _on = remote_on();
        let b = bundled().await;
        let relays = relays();
        let app = App::new(&relays, &b.daemon, &b.owner);
        let answer = app.offer(&b.daemon.target, "Laptop").await.unwrap();
        let o = Offered {
            id: answer.relay.unwrap().daemon,
            daemon: b.daemon,
            relays,
            app,
        };
        assert_includes(
            &o.row().await,
            json!({ "reachable": false, "tools": [], "problem": { "reason": "authority-changed" } }),
        );
        let refused = failed(o.nothing().await);
        assert_eq!(refused, (LinkedDaemonProblem::AuthorityChanged, false));
        assert!(!o.forwarded().contains(&"operator.page".to_owned()));
    });
}

#[test]
fn refuses_a_daemon_that_serves_another_store_than_the_app_offered() {
    local(async {
        let _on = remote_on();
        let b = bundled().await;
        let served = &b.daemon.target;
        let restored = OperatorTarget {
            instance_id: random_uuid(),
            ..served.clone()
        };
        let elsewhere = OperatorTarget {
            workspace_id: random_uuid(),
            ..served.clone()
        };
        for target in [restored, elsewhere] {
            let relays = relays();
            let app = App::new(&relays, &b.daemon, &b.coordinator);
            app.offer(&target, "Laptop").await.unwrap();
            let rows = relays.list(OWNER).await;
            assert_includes(
                &rows[0],
                json!({ "reachable": false, "problem": { "reason": "workspace-changed" } }),
            );
            assert_eq!(rows[0].target, None);
        }
    });
}

#[test]
fn reports_the_bundled_daemons_refusal_by_its_code_and_a_revoked_credential_as_refused() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        let read = o
            .relays
            .session(&o.id, OWNER, async |session| {
                let params = json!({ "target": session.target, "runId": "nope", "artifactId": "x" });
                session.calls.call("operator.artifact", params, None).await
            })
            .await;
        assert!(RemoteFault::of(&read.unwrap_err()).is_some());
        for credential in o.daemon.credentials.list() {
            o.daemon.credentials.revoke(&credential.id).await.unwrap();
        }
        let row = o.row().await;
        assert_includes(&row, json!({ "reachable": false, "problem": { "reason": "refused" } }));
        assert!(row.get("lastHeardAt").is_some());
    });
}

#[test]
fn checks_the_offering_credential_before_every_call_and_ends_the_relay_once_it_is_not_good() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        let read = o
            .relays
            .session(&o.id, OWNER, async |session| {
                *o.app.who.borrow_mut() = Some(principal(OWNER, &[]));
                page(&session).await
            })
            .await;
        assert_eq!(failed(read), (LinkedDaemonProblem::AuthorityChanged, false));
        assert!(!o.forwarded().contains(&"operator.page".to_owned()));
        *o.app.who.borrow_mut() = None;
        assert_eq!(failed(o.nothing().await), (LinkedDaemonProblem::Unreachable, false));
        assert!(!o.relays.has(&o.id));
    });
}

#[test]
fn loses_the_calls_it_carries_when_the_connection_closes_and_is_then_unreachable() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        let read = o
            .relays
            .session(&o.id, OWNER, async |session| {
                o.app.hold.set(true);
                let read = page(&session);
                let close = async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    o.app.open.set(false);
                    o.relays.closed(&o.app.connection());
                };
                tokio::join!(read, close).0
            })
            .await;
        // Sent, then lost: the gateway records a change as unknown, never failed.
        assert!(RemoteUnreachable::of(&read.unwrap_err()).is_some());
        assert_eq!(o.relays.list(OWNER).await, []);
        assert_eq!(failed(o.nothing().await), (LinkedDaemonProblem::Unreachable, false));
        // A late result is not accepted.
        let late = o.app.sent.borrow().last().unwrap().clone();
        assert!(!o.app.answers(&late, Ok(json!({}))));
    });
}

#[test]
fn times_out_a_call_with_no_result_and_accepts_only_results_for_calls_it_is_waiting_for() {
    local(async {
        let _on = remote_on();
        let o = offered_to(relays_with(|options| options.timeout_ms = 50)).await;
        o.app.hold.set(true);
        assert_eq!(failed(o.nothing().await).0, LinkedDaemonProblem::Unreachable);
        let never = json!({ "relay": o.id, "call": random_uuid() });
        assert!(!o.app.answers(&never, Ok(json!({}))));
        let stranger = App::new(&o.relays, &o.daemon, "");
        let sent = o.app.sent.borrow()[0].clone();
        assert!(!stranger.answers(&sent, Ok(json!({}))));
        // A closed connection that cannot be written to ends the relay.
        o.app.hold.set(false);
        o.app.open.set(false);
        assert_eq!(o.relays.list(OWNER).await, []);
    });
}

type Held = Rc<RefCell<Option<(Resolver<()>, Promise<()>)>>>;

/// A relay whose workspace lookup can be held, so a grant can be changed while a call is between its
/// workspace check and its write.
struct HeldLookup {
    relay: Offered,
    next: Held,
}

async fn held_lookup() -> HeldLookup {
    let next = Held::default();
    let relays = relays_with(|options| {
        let next = next.clone();
        options.workspace_id = Rc::new(move || {
            let held = next.take();
            Box::pin(async move {
                if let Some((reached, released)) = held {
                    reached.resolve(());
                    released.await;
                }
                Ok(WORKSPACE.to_owned())
            })
        });
    });
    HeldLookup {
        relay: offered_to(relays).await,
        next,
    }
}

impl HeldLookup {
    /// Makes `change` while the next lookup, which `work` asks for, is held.
    async fn changed_during<T>(&self, work: impl Future<Output = T>, change: impl AsyncFnOnce()) -> T {
        let (reached, reaches) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        self.next.replace(Some((reaches, released)));
        let change = async {
            reached.await;
            change().await;
            release.resolve(());
        };
        tokio::join!(work, change).0
    }

    /// A session whose page of runs has its workspace lookup held while `change` is made.
    async fn read_while(&self, change: impl AsyncFnOnce()) -> Result<Json> {
        self.relay
            .relays
            .session(&self.relay.id, OWNER, async |session| {
                self.changed_during(page(&session), change).await
            })
            .await
    }

    fn becomes(&self, who: Option<orrery_auth::Principal>) {
        self.relay.app.who.replace(who);
    }
}

/// The relays, with the lookup of a routed call held while the offering grant is dropped.
struct Lapsing {
    routes: Routes,
    held: HeldLookup,
}

#[async_trait(?Send)]
impl CoordinatorLinkedRoutes for Lapsing {
    fn ids(&self, owner: Option<&str>) -> Vec<String> {
        self.routes.ids(owner)
    }

    fn enrolled_by(&self, id: &str) -> Option<String> {
        self.routes.enrolled_by(id)
    }

    async fn session<'a>(&'a self, id: &'a str, owner: &'a str, work: SessionWork<'a>) -> Result<()> {
        let relays = &self.held.relay.relays;
        relays
            .session(id, owner, async |session| {
                let lapse = async || self.held.becomes(Some(principal(OWNER, &[])));
                self.held.changed_during(work(session), lapse).await
            })
            .await
    }
}

#[test]
fn sends_nothing_when_coordinator_use_is_dropped_while_the_workspace_is_looked_up() {
    local(async {
        let _on = remote_on();
        let h = held_lookup().await;
        let read = h.read_while(async || h.becomes(Some(principal(OWNER, &[])))).await;
        assert_eq!(failed(read), (LinkedDaemonProblem::AuthorityChanged, false));
        assert_eq!(h.relay.app.relayed(), HANDSHAKE);
        assert!(!h.relay.forwarded().contains(&"operator.page".to_owned()));
        // Narrowed, not lapsed: the relay is still offered, and refused again on the next call.
        assert!(h.relay.relays.has(&h.relay.id));
    });
}

#[test]
fn sends_nothing_when_the_offering_principal_changes_while_the_workspace_is_looked_up() {
    local(async {
        let _on = remote_on();
        let h = held_lookup().await;
        let mallory = principal("mallory", &[Permission::CoordinatorUse]);
        let read = h.read_while(async || h.becomes(Some(mallory))).await;
        assert_eq!(failed(read), (LinkedDaemonProblem::AuthorityChanged, false));
        assert_eq!(h.relay.app.relayed(), HANDSHAKE);
    });
}

#[test]
fn sends_nothing_and_ends_the_relay_when_the_credential_lapses_while_the_workspace_is_looked_up() {
    local(async {
        let _on = remote_on();
        let h = held_lookup().await;
        let read = h.read_while(async || h.becomes(None)).await;
        assert_eq!(failed(read), (LinkedDaemonProblem::Unreachable, false));
        assert_eq!(h.relay.app.relayed(), HANDSHAKE);
        assert!(!h.relay.relays.has(&h.relay.id));
    });
}

#[test]
fn sends_nothing_when_the_relay_is_withdrawn_while_the_workspace_is_looked_up() {
    local(async {
        let _on = remote_on();
        let h = held_lookup().await;
        let withdraw = async || {
            h.relay.app.withdraw().await.unwrap();
        };
        let read = h.read_while(withdraw).await;
        assert_eq!(failed(read), (LinkedDaemonProblem::Unreachable, false));
        assert_eq!(h.relay.app.relayed(), HANDSHAKE);
    });
}

#[test]
fn still_sends_when_nothing_changed_while_the_workspace_was_looked_up() {
    local(async {
        let _on = remote_on();
        let h = held_lookup().await;
        let page = h.read_while(async || {}).await.unwrap();
        assert!(OPERATOR_BOUNDARY_PAGE_RESULT_SCHEMA.accepts(&page));
        let relayed = ["hello", "operator.discover", "operator.page"];
        assert_eq!(h.relay.app.relayed(), relayed);
    });
}

#[test]
fn refuses_a_result_that_arrives_after_the_grant_narrowed_and_says_the_call_was_sent() {
    local(async {
        let _on = remote_on();
        let o = offered().await;
        let read = o
            .relays
            .session(&o.id, OWNER, async |session| {
                o.app.hold.set(true);
                let narrow = async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    o.app.who.replace(Some(principal(OWNER, &[])));
                    let sent = o.app.sent.borrow().last().unwrap().clone();
                    assert!(!o.app.answers(&sent, Ok(json!({ "items": [] }))));
                };
                tokio::join!(page(&session), narrow).0
            })
            .await;
        let refusal = message(read.as_ref().map_err(Clone::clone));
        assert_eq!(failed(read), (LinkedDaemonProblem::AuthorityChanged, true));
        assert!(refusal.contains("was sent, but its answer was discarded"), "{refusal}");
        assert!(!refusal.contains("nothing was sent"), "{refusal}");
    });
}

#[test]
fn answers_the_gateway_with_a_refusal_never_an_empty_result_when_the_grant_lapses_mid_call() {
    local(async {
        let _on = remote_on();
        let held = held_lookup().await;
        let (id, target) = (held.relay.id.clone(), held.relay.daemon.target.clone());
        let app = held.relay.app.clone();
        let gateway = gateway(Rc::new(Lapsing {
            routes: Routes(held.relay.relays.clone()),
            held,
        }));
        let actor = actor(OWNER, "cred-owner");
        let scope = approved_scope(&target, OWNER);
        let answer = gateway
            .call(&actor, "list_runs", &json!({ "daemon": id }), Some(&scope), None)
            .await;
        let answer = answered(answer);
        assert_eq!(answer.outcome, GatewayOutcome::Error);
        assert_eq!(answer.code.as_deref(), Some("LINKED_DAEMON_REFUSED"));
        assert_eq!(answer.result, None);
        assert_eq!(app.relayed(), HANDSHAKE);
    });
}

async fn through() -> (Offered, CoordinatorGateway, CoordinatorCallScope) {
    let o = offered().await;
    let gateway = gateway(Rc::new(Routes(o.relays.clone())));
    let scope = approved_scope(&o.daemon.target, OWNER);
    (o, gateway, scope)
}

#[test]
fn lists_local_runs_for_the_person_who_offered_it_labelled_with_the_relay() {
    local(async {
        let _on = remote_on();
        let (o, gateway, scope) = through().await;
        let actor = actor(OWNER, "cred-owner");
        let args = json!({ "daemon": o.id });
        let answer = answered(gateway.call(&actor, "list_runs", &args, Some(&scope), None).await);
        assert_eq!(answer.outcome, GatewayOutcome::Ok, "{answer:?}");
        assert_includes(&answer.result.unwrap(), json!({ "daemon": o.id, "name": "Laptop" }));
    });
}

#[test]
fn proposes_no_change_through_it_the_relays_credential_is_read_only() {
    local(async {
        let _on = remote_on();
        let (o, gateway, scope) = through().await;
        let actor = actor(OWNER, "cred-owner");
        let args = json!({ "daemon": o.id, "runId": "run-1", "reason": "stale" });
        let answer = gateway.call(&actor, "cancel_run", &args, Some(&scope), None).await;
        assert_eq!(outcome(answer), denied("AUTH_FORBIDDEN"));
        assert!(!o.forwarded().contains(&"operator.cancel".to_owned()));
    });
}

#[test]
fn does_not_name_another_persons_relay_to_their_threads() {
    local(async {
        let _on = remote_on();
        let (o, gateway, _) = through().await;
        let scope = approved_scope(&o.daemon.target, "mallory");
        let args = json!({ "daemon": o.id });
        let answer = gateway
            .call(&actor("mallory", "c"), "list_runs", &args, Some(&scope), None)
            .await;
        assert_eq!(outcome(answer), denied("NOT_SUPPORTED"));
        assert_eq!(o.app.relayed(), [""; 0]);
    });
}
