//! Of packages/daemon/test/dashboard-fleet-2012.test.ts, what each caller of a hub sees of its
//! members: the fleet and its revisions, relayed rows, and the fleet's invalidations.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::MethodContext;
use orrery_auth::principal::{Grant, Permission, Principal, ResourceScope, RunScope};
use orrery_base::{Json, Result, Subscription, iso_from_ms, json};
use orrery_js::date;
use orrery_js::json::{parse, stringify, to_value};
use orrery_protocol::{
    DASHBOARD_AGENTS_METHOD, DASHBOARD_ATTENTION_METHOD, DASHBOARD_FLEET_METHOD, DASHBOARD_INVALIDATED_PARAMS_SCHEMA,
    DASHBOARD_RUN_METHOD, DASHBOARD_RUNS_METHOD, DASHBOARD_SESSION_METHOD, DashboardInvalidatedParams,
    DashboardMemberLink, DashboardMemberReason as Reason, DashboardMemberState as State, PROTOCOL_VERSION,
};
use orrery_testkit::{local, local_paused, settle};
use pretty_assertions::{assert_eq, assert_ne};

use super::facade::{DashboardFleetSource, WatchedHub, fleet_watch_source};
use super::facade_testing::{Boot, Facade, WORKSPACE, fits, is_unchanged, items, ok, state, unavailable};
use super::hub::{FleetMember, FleetOverview, HubRelayOutcome, HubRelayedKind};
use super::invalidations::{
    DASHBOARD_WATCH_LIMITS, DashboardCollection as Collection, DashboardInvalidations, DashboardInvalidationsOptions,
    DashboardWatch, WatchFleetSource, WatchSubscriber,
};
use super::watch_testing::{Guard, Listeners, advance, owner, owner_scope, scoped, who};
use crate::host_resource_fixtures::host_resource_fixture;

fn full() -> Principal {
    owner()
}
fn runs_only() -> Principal {
    who("runs-only", &[Permission::RunsRead])
}
/// Holds both row grants over one workflow alone.
fn restricted() -> Principal {
    let scope = ResourceScope {
        workflows: Grant::Only(vec!["gated".to_owned()]),
        runs: RunScope::Owned,
        ..owner_scope()
    };
    scoped("scoped", &[Permission::RunsRead, Permission::AgentsRead], scope)
}

fn hub_of(fleet: Rc<dyn DashboardFleetSource>) -> Facade {
    let boot = Boot {
        fleet: Some(fleet),
        at: "2026-12-11T12:00:00.000Z",
        ..Boot::default()
    };
    // Only its session reads anything of the hub itself.
    Facade::new(boot, |method, _| {
        assert_eq!(method, "hello", "read of the hub");
        Ok(json!({ "protocol": PROTOCOL_VERSION, "orreryVersion": "0.0.0-hub" }))
    })
}

/// The hub's one member, whose held overview the test replaces as the hub does when it reads the
/// member again.
struct Member {
    state: Cell<State>,
    /// Seconds after noon at which it was last heard.
    heard: Cell<i64>,
    revision: RefCell<String>,
    runs: Cell<i64>,
    down: Cell<i64>,
    host: Cell<bool>,
    /// The machine its host part describes (`hostResourceFixture`).
    platform: Cell<&'static str>,
    listeners: Listeners<dyn Fn(&str)>,
    watching: Rc<Cell<i64>>,
}

impl Member {
    fn new() -> Rc<Self> {
        Rc::new(Member {
            state: Cell::new(State::Current),
            heard: Cell::new(0),
            revision: RefCell::new("member-rev-1".to_owned()),
            runs: Cell::new(3),
            down: Cell::new(0),
            host: Cell::new(true),
            platform: Cell::new("healthy"),
            listeners: Listeners::new(),
            watching: Rc::default(),
        })
    }

    /// The member is read again: its own revision and its times move.
    fn heard_again(&self) {
        self.heard.set(self.heard.get() + 60);
        *self.revision.borrow_mut() = format!("member-rev-{}", self.heard.get());
    }

    fn data(&self) -> Json {
        let runs = self.runs.get();
        let counts = json!({
            "running": runs, "waiting": 0, "succeeded": 0, "failed": 0, "cancelled": 0, "blocked": 0, "held": 0,
            "stale": 0,
        });
        let host = if self.host.get() {
            let mut host = to_value(&host_resource_fixture(self.platform.get()));
            host["workstreams"] =
                json!({ "status": "unavailable", "source": "runtime-ownership", "reason": "scope-unverified" });
            json!({ "state": "ok", "value": host })
        } else {
            unavailable("failed")
        };
        let health = json!({ "unknown": 0, "ok": 2 - self.down.get(), "degraded": 0, "down": self.down.get() });
        json!({
            "daemon": {
                "release": "0.0.0-member",
                "protocol": { "major": 2, "minor": 0 },
                "startedAt": "2026-12-11T11:00:00.000Z",
                "readOnly": false,
                "draining": false,
            },
            "runs": { "state": "ok", "value": { "counts": counts, "total": runs } },
            "attention": { "state": "ok", "value": { "waiting": 0 } },
            "sessions": { "state": "ok", "value": { "inUse": 0, "queued": 0 } },
            "agents": { "state": "ok", "value": { "health": health, "total": 2 } },
            "host": host,
        })
    }

    fn members(&self) -> Vec<FleetMember> {
        let mut member = FleetMember::new("build-box".to_owned(), DashboardMemberLink::Ssh, self.state.get());
        if self.state.get() == State::Current {
            let noon = date::parse("2026-12-11T12:00:00.000Z").unwrap();
            let heard = iso_from_ms(noon + self.heard.get() * 1000);
            member.last_heard_at = Some(heard.clone());
            member.release = Some("0.0.0-member".to_owned());
            member.overview = Some(FleetOverview {
                as_of: heard,
                revision: self.revision.borrow().clone(),
                data: Rc::new(self.data()),
            });
        } else {
            member.reason = Some(Reason::CredentialRefused);
        }
        vec![member]
    }
}

struct Held(Rc<Member>);

#[async_trait(?Send)]
impl DashboardFleetSource for Held {
    fn fleet(&self) -> Vec<FleetMember> {
        self.0.members()
    }
    fn has(&self, _: &str) -> bool {
        false
    }
    async fn relay(&self, _: &str, _: HubRelayedKind, _: Json) -> Result<HubRelayOutcome> {
        panic!("this fleet relays nothing")
    }
    fn relays(&self, _: &MethodContext) -> bool {
        false
    }
}

impl WatchedHub for Held {
    fn ids(&self) -> Vec<String> {
        vec!["build-box".to_owned()]
    }
    fn fleet(&self) -> Vec<FleetMember> {
        self.0.members()
    }
    fn on_change(&self, listener: Rc<dyn Fn(&str)>) -> Subscription {
        self.0.listeners.attach(listener)
    }
    fn watch(&self) -> Subscription {
        let watching = self.0.watching.clone();
        watching.set(watching.get() + 1);
        Subscription::new(move || watching.set(watching.get() - 1))
    }
}

async fn read(facade: &Facade, principal: Principal, method: &str, params: Json) -> Json {
    facade.script.becomes(principal);
    let packet = facade.call(method, params).await.unwrap();
    fits(method, &packet);
    packet
}

// ---------------------------------------------------------------- the fleet as each caller sees it

fn member_of(packet: &Json) -> &Json {
    &packet["data"]["members"][0]
}

/// A packet with its times left out: what a reader sees change.
fn timeless(packet: &Json) -> Json {
    let mut packet = packet.clone();
    packet["asOf"] = Json::Null;
    packet["data"]["members"][0]["lastHeardAt"] = Json::Null;
    packet["data"]["members"][0]["overview"]["asOf"] = Json::Null;
    packet
}

#[test]
fn shows_a_restricted_caller_no_member_and_any_other_each_part_only_under_its_grant() {
    local(async {
        let member = Member::new();
        let f = hub_of(Rc::new(Held(member.clone())));
        let packet = read(&f, full(), DASHBOARD_FLEET_METHOD, json!({})).await;
        let seen = member_of(&packet);
        for (field, value) in [
            ("id", "build-box"),
            ("link", "ssh"),
            ("state", "current"),
            ("lastHeardAt", "2026-12-11T12:00:00.000Z"),
            ("release", "0.0.0-member"),
        ] {
            assert_eq!(seen[field], value);
        }
        assert_eq!(seen["overview"]["data"], member.data());
        // The member's own revision is never what a caller is given.
        assert_ne!(seen["overview"]["revision"], "member-rev-1");
        assert!(seen["overview"].get("context").is_none());

        let packet = read(&f, runs_only(), DASHBOARD_FLEET_METHOD, json!({})).await;
        let data = &member_of(&packet)["overview"]["data"];
        for part in ["runs", "attention", "sessions"] {
            ok(&data[part]);
        }
        assert_eq!(data["agents"], state("forbidden"));
        assert_eq!(data["host"], state("forbidden"));

        let packet = read(&f, restricted(), DASHBOARD_FLEET_METHOD, json!({})).await;
        assert_eq!(
            packet["data"]["members"],
            json!([{ "id": "build-box", "link": "ssh", "state": "forbidden", "reason": "scope-restricted" }])
        );

        let packet = read(&f, full(), DASHBOARD_SESSION_METHOD, json!({})).await;
        assert_eq!(packet["data"]["role"], "hub");
        // The fleet is the first of a hub's methods, and no method of a standalone daemon.
        assert_eq!(f.table.keys().next().unwrap(), DASHBOARD_FLEET_METHOD);
        let alone = Facade::new(Boot::default(), |_, _| Ok(Json::Null));
        assert!(!alone.table.contains_key(DASHBOARD_FLEET_METHOD));
        assert_eq!(alone.table.len(), f.table.len() - 1);
    });
}

#[test]
fn sends_a_windows_members_cpu_and_memory_to_the_hubs_own_page_and_its_storage_alone_to_any_other_caller() {
    local(async {
        let member = Member::new();
        member.platform.set("windows");
        let f = hub_of(Rc::new(Held(member.clone())));
        let storage = to_value(&host_resource_fixture("windows").storage);
        let other = read(&f, full(), DASHBOARD_FLEET_METHOD, json!({})).await;
        let host = ok(&member_of(&other)["overview"]["data"]["host"]);
        assert_eq!(host["storage"], storage);
        assert_eq!(host["cpu"]["reason"], "unsupported-platform");
        assert!(!stringify(&other).contains("node-os-"));
        // What the hub holds is as the member sent it, for the next caller.
        f.script.page.set(true);
        let page = read(&f, full(), DASHBOARD_FLEET_METHOD, json!({})).await;
        assert_eq!(member_of(&page)["overview"]["data"], member.data());
        let host = ok(&member_of(&page)["overview"]["data"]["host"]);
        assert_eq!(host["storage"], storage);
        assert_eq!(host["cpu"]["source"], "node-os-cpus");
        assert_eq!(host["memory"]["source"], "node-os-memory");
    });
}

#[test]
fn a_restricted_callers_revisions_stand_when_only_a_part_it_cannot_read_changes() {
    local(async {
        let member = Member::new();
        let f = hub_of(Rc::new(Held(member.clone())));
        let fleet = async |principal| read(&f, principal, DASHBOARD_FLEET_METHOD, json!({})).await;
        let restricted_before = fleet(runs_only()).await;
        let full_before = fleet(full()).await;
        let revision = |packet: &Json| member_of(packet)["overview"]["revision"].clone();

        // On the member, only agents and host change: an agent goes down, and the host part's state
        // turns from ok to unavailable. The hub reads it again.
        f.script.pass(60_000);
        member.heard_again();
        member.down.set(1);
        member.host.set(false);
        let restricted_after = fleet(runs_only()).await;
        let full_after = fleet(full()).await;

        // The times moved; nothing else the restricted caller is given did, revisions included.
        assert_ne!(
            member_of(&restricted_after)["lastHeardAt"],
            member_of(&restricted_before)["lastHeardAt"]
        );
        assert_ne!(restricted_after["asOf"], restricted_before["asOf"]);
        assert_eq!(timeless(&restricted_after), timeless(&restricted_before));
        assert_eq!(revision(&restricted_after), revision(&restricted_before));
        assert_eq!(restricted_after["revision"], restricted_before["revision"]);

        // A caller that can read those parts sees both revisions move.
        assert_ne!(revision(&full_after), revision(&full_before));
        assert_ne!(full_after["revision"], full_before["revision"]);

        // A refresh with nothing changed but the member's own revision and the times moves neither
        // caller's revisions; a change in a part the restricted caller reads moves both of its.
        f.script.pass(60_000);
        member.heard_again();
        assert_eq!(fleet(full()).await["revision"], full_after["revision"]);
        assert_eq!(fleet(runs_only()).await["revision"], restricted_after["revision"]);
        member.heard_again();
        member.runs.set(4);
        let moved = fleet(runs_only()).await;
        assert_ne!(revision(&moved), revision(&restricted_after));
        assert_ne!(moved["revision"], restricted_after["revision"]);
    });
}

// ---------------------------------------------------------------- relayed rows

/// A member that answers the four row reads from the contract's fixtures.
struct Relays {
    packets: RefCell<Json>,
    fail: Cell<Option<Reason>>,
    missing: Cell<bool>,
    relays: Cell<bool>,
    asked: RefCell<Vec<(String, &'static str, Json)>>,
}

impl Relays {
    fn new() -> Rc<Self> {
        let packets = parse(include_str!(
            "../../../../../packages/protocol/fixtures/dashboard-v1/packets.json"
        ));
        Rc::new(Relays {
            packets: RefCell::new(packets.unwrap()),
            fail: Cell::default(),
            missing: Cell::default(),
            relays: Cell::new(true),
            asked: RefCell::default(),
        })
    }
}

struct Relaying(Rc<Relays>);

#[async_trait(?Send)]
impl DashboardFleetSource for Relaying {
    fn fleet(&self) -> Vec<FleetMember> {
        vec![]
    }
    fn has(&self, id: &str) -> bool {
        id == "build-box"
    }
    async fn relay(&self, id: &str, kind: HubRelayedKind, params: Json) -> Result<HubRelayOutcome> {
        self.0.asked.borrow_mut().push((id.to_owned(), kind.as_str(), params));
        if self.0.missing.get() {
            return Ok(HubRelayOutcome::NotFound);
        }
        Ok(match self.0.fail.get() {
            Some(reason) => HubRelayOutcome::Failed(reason),
            None => HubRelayOutcome::Answered(Rc::new(self.0.packets.borrow()[kind.as_str()].clone())),
        })
    }
    fn relays(&self, _: &MethodContext) -> bool {
        self.0.relays.get()
    }
}

fn relaying() -> (Facade, Rc<Relays>) {
    let member = Relays::new();
    (hub_of(Rc::new(Relaying(member.clone()))), member)
}
fn of_member() -> Json {
    json!({ "daemon": "build-box" })
}

#[test]
fn a_relayed_read_is_the_hubs_own_packet_with_the_member_beside_it() {
    local(async {
        let (f, member) = relaying();
        for (method, params) in [
            (DASHBOARD_RUNS_METHOD, of_member()),
            (DASHBOARD_RUN_METHOD, json!({ "daemon": "build-box", "runId": "run-1" })),
            (DASHBOARD_ATTENTION_METHOD, of_member()),
            (DASHBOARD_AGENTS_METHOD, of_member()),
        ] {
            let packet = read(&f, full(), method, params).await;
            let theirs = member.packets.borrow()[packet["kind"].as_str().unwrap()].clone();
            // The hub's context for this caller, never the member's workspace or the hub's principal
            // there; nor the member's own revision.
            assert_eq!(packet["context"]["workspaceId"], WORKSPACE);
            assert_eq!(packet["context"]["principalId"], "owner");
            assert_ne!(packet["revision"], theirs["revision"]);
            assert_eq!(
                packet["member"],
                json!({ "id": "build-box", "state": "current", "asOf": theirs["asOf"] })
            );
            assert_eq!(
                packet["data"].as_object().unwrap().len(),
                theirs["data"].as_object().unwrap().len()
            );
        }
        // A run it does not have: the same not-found a run the hub does not have gets.
        member.missing.set(true);
        let params = json!({ "daemon": "build-box", "runId": "no-such-run" });
        assert_eq!(f.refused(DASHBOARD_RUN_METHOD, params).await, "RUN_NOT_FOUND");
    });
}

#[test]
fn a_members_page_goes_on_under_the_hubs_own_cursor_sealed_to_the_caller_member_and_filter() {
    local(async {
        let (f, member) = relaying();
        for (method, name) in [
            (DASHBOARD_RUNS_METHOD, "runs"),
            (DASHBOARD_ATTENTION_METHOD, "attention"),
        ] {
            member.packets.borrow_mut()[name]["data"][name]["value"]["nextCursor"] = "the-members-own".into();
            member.packets.borrow_mut()[name]["data"][name]["value"]["truncated"] = true.into();
            let first = read(&f, full(), method, of_member()).await;
            let cursor = ok(&first["data"][name])["nextCursor"].clone();
            assert!(!cursor.as_str().unwrap().contains("the-members-own"));
            let with = |cursor: &Json| json!({ "daemon": "build-box", "limit": 7, "cursor": cursor });
            let second = read(&f, full(), method, with(&cursor)).await;
            assert_eq!(ok(&second["data"][name])["restartRequired"], false);
            assert_eq!(
                member.asked.borrow().last().unwrap().2,
                json!({ "cursor": "the-members-own", "limit": 7 })
            );
            // The member's own cursor, and this one from another caller: from the start, and the
            // member is asked for no place.
            for (principal, cursor) in [(full(), &json!("the-members-own")), (runs_only(), &cursor)] {
                let again = read(&f, principal, method, with(cursor)).await;
                let page = ok(&again["data"][name]);
                assert_eq!(items(&again["data"][name]).len(), 0);
                assert_eq!(page["nextCursor"], Json::Null);
                assert_eq!(page["restartRequired"], true);
                assert_eq!(member.asked.borrow().last().unwrap().2, json!({ "limit": 7 }));
            }
            // A cursor too long to be carried sealed: the page cannot say where it goes on.
            member.packets.borrow_mut()[name]["data"][name]["value"]["nextCursor"] = "x".repeat(2_000).into();
            let long = read(&f, full(), method, of_member()).await;
            assert_eq!(long["data"][name], unavailable("failed"));
        }
    });
}

#[test]
fn names_a_runs_or_a_live_sessions_host_only_to_a_caller_with_agents_read_on_the_hub() {
    local(async {
        let (f, member) = relaying();
        let whole = read(&f, full(), DASHBOARD_RUNS_METHOD, of_member()).await;
        assert!(stringify(&whole["data"]).contains("hostId"));
        let narrow = read(&f, runs_only(), DASHBOARD_RUNS_METHOD, of_member()).await;
        assert!(!stringify(&narrow["data"]).contains("hostId"));
        assert_eq!(
            items(&narrow["data"]["runs"]).len(),
            items(&whole["data"]["runs"]).len()
        );
        let live = read(&f, runs_only(), DASHBOARD_AGENTS_METHOD, of_member()).await;
        assert_eq!(live["data"]["agents"], state("forbidden"));
        assert!(!stringify(&live["data"]["liveSessions"]).contains("hostId"));
        // The member is asked with what the read named, and never with `daemon` or `since`.
        assert_eq!(
            member.asked.borrow()[0],
            ("build-box".to_owned(), "runs", json!({ "limit": 50 }))
        );
        // Without the grant of a part, whatever the member answered for it.
        let agents_only = who("agents-only", &[Permission::AgentsRead]);
        let packet = read(&f, agents_only.clone(), DASHBOARD_AGENTS_METHOD, of_member()).await;
        ok(&packet["data"]["agents"]);
        ok(&packet["data"]["sessions"]);
        assert_eq!(packet["data"]["liveSessions"], state("forbidden"));
        let packet = read(&f, agents_only, DASHBOARD_RUNS_METHOD, of_member()).await;
        assert_eq!(packet["data"]["runs"], state("forbidden"));
    });
}

#[test]
fn a_relayed_revision_stands_when_only_a_part_the_caller_cannot_read_changed_on_the_member() {
    local(async {
        let (f, member) = relaying();
        let agents = async |principal, params| read(&f, principal, DASHBOARD_AGENTS_METHOD, params).await;
        let before = agents(full(), of_member()).await;
        let restricted = agents(runs_only(), of_member()).await;
        // An agent's health changes on the member, and the member's own revision and time move.
        {
            let mut packets = member.packets.borrow_mut();
            packets["agents"]["data"]["agents"]["value"]["items"] = json!([]);
            packets["agents"]["revision"] = "member-rev-2".into();
            packets["agents"]["asOf"] = "2026-12-11T12:05:00Z".into();
        }
        let after = agents(runs_only(), of_member()).await;
        assert_eq!(after["revision"], restricted["revision"]);
        assert_eq!(after["data"], restricted["data"]);
        assert_ne!(agents(full(), of_member()).await["revision"], before["revision"]);
        // `since` at the caller's revision: unchanged, with the member beside it.
        let since = json!({ "daemon": "build-box", "since": after["revision"] });
        let same = agents(runs_only(), since.clone()).await;
        assert!(is_unchanged(&same));
        assert_eq!(same["member"], after["member"]);
        // A member that did not answer is never `unchanged`.
        member.fail.set(Some(Reason::Unreachable));
        assert!(!is_unchanged(&agents(runs_only(), since).await));
    });
}

#[test]
fn refuses_a_member_the_caller_may_not_name_and_says_why_one_did_not_answer() {
    local(async {
        let (f, member) = relaying();
        let runs = DASHBOARD_RUNS_METHOD;
        let forbidden = state("forbidden");
        // A restricted caller learns nothing of members, not even which exist.
        for daemon in ["build-box", "no-such-member"] {
            let params = json!({ "daemon": daemon });
            let packet = read(&f, restricted(), runs, params.clone()).await;
            let beside = json!({ "id": daemon, "state": "forbidden", "reason": "scope-restricted" });
            assert_eq!(packet["member"], beside);
            assert_eq!(packet["data"], json!({ "runs": forbidden }));
            let packet = read(&f, restricted(), DASHBOARD_AGENTS_METHOD, params).await;
            let parts = json!({ "agents": forbidden, "sessions": forbidden, "liveSessions": forbidden });
            assert_eq!(packet["data"], parts);
        }
        // A caller whose transport may not name members, and a member the hub does not read.
        f.script.becomes(full());
        member.relays.set(false);
        assert_eq!(f.refused(runs, of_member()).await, "NOT_SUPPORTED");
        member.relays.set(true);
        assert_eq!(
            f.refused(runs, json!({ "daemon": "no-such-member" })).await,
            "NOT_SUPPORTED"
        );
        // Strict params: a method name, or anything else, is refused before the member is reached.
        for extra in ["method", "relay", "params"] {
            let mut params = of_member();
            params[extra] = "runs.cancel".into();
            assert!(f.call(runs, params).await.is_err(), "{extra}");
        }
        assert_eq!(*member.asked.borrow(), []);

        for (reason, part) in [(Reason::Busy, "busy"), (Reason::CredentialRefused, "failed")] {
            member.fail.set(Some(reason));
            let packet = read(&f, full(), DASHBOARD_AGENTS_METHOD, of_member()).await;
            assert_eq!(
                packet["member"],
                json!({ "id": "build-box", "state": "unavailable", "reason": reason })
            );
            for name in ["agents", "sessions", "liveSessions"] {
                assert_eq!(packet["data"][name], unavailable(part));
            }
        }

        // A standalone daemon names no member at all.
        let alone = Facade::new(Boot::default(), |method, _| panic!("{method} was read"));
        for method in [runs, DASHBOARD_ATTENTION_METHOD, DASHBOARD_AGENTS_METHOD] {
            assert_eq!(alone.refused(method, of_member()).await, "NOT_SUPPORTED", "{method}");
        }
        let params = json!({ "daemon": "x", "runId": "r" });
        assert_eq!(alone.refused(DASHBOARD_RUN_METHOD, params).await, "NOT_SUPPORTED");
    });
}

// ---------------------------------------------------------------- the fleet's invalidations

struct Seat {
    principal: Rc<Principal>,
    collections: Option<Vec<Collection>>,
    frames: RefCell<Vec<Json>>,
}
impl WatchSubscriber for Seat {
    fn credential_id(&self) -> &str {
        self.principal.credential_id.as_deref().unwrap()
    }
    fn current(&self) -> Option<Rc<Principal>> {
        Some(self.principal.clone())
    }
    fn collections(&self) -> Option<&[Collection]> {
        self.collections.as_deref()
    }
    fn send(&self, params: &DashboardInvalidatedParams) {
        self.frames.borrow_mut().push(to_value(params));
    }
}
struct Watching {
    seat: Rc<Seat>,
    watch: DashboardWatch,
}
impl Watching {
    fn open(watches: &DashboardInvalidations, principal: Principal, collections: Option<Vec<Collection>>) -> Self {
        let principal = Rc::new(principal);
        let seat = Rc::new(Seat {
            principal: principal.clone(),
            collections,
            frames: RefCell::default(),
        });
        let watch = watches.watch(seat.clone(), principal).ok().unwrap();
        Watching { seat, watch }
    }
    fn frames(&self) -> Vec<Json> {
        self.seat.frames.borrow().clone()
    }
}

fn watches_of(fleet: Option<Rc<dyn WatchFleetSource>>) -> DashboardInvalidations {
    DashboardInvalidations::new(DashboardInvalidationsOptions {
        source: None,
        agents: None,
        live_inputs: None,
        fleet,
        authorizer: Rc::new(Guard::default()),
        limits: DASHBOARD_WATCH_LIMITS,
    })
}

/// The member is read again: its own revision and time move, then what the test changes of it.
async fn changed(member: &Member, change: impl FnOnce(&Member)) {
    advance(1_000).await;
    member.heard_again();
    change(member);
    for listener in member.listeners.all() {
        listener("build-box");
    }
    settle().await;
    advance(1_000).await;
    settle().await;
}

#[test]
fn tells_each_watcher_only_when_what_it_sees_of_the_member_moved() {
    local_paused(async {
        let member = Member::new();
        let watches = watches_of(Some(fleet_watch_source(Rc::new(Held(member.clone())))));
        let watch = |principal, collections| Watching::open(&watches, principal, collections);
        let everything = watch(full(), None);
        let narrow = watch(runs_only(), None);
        let scoped = watch(restricted(), None);
        // A watcher whose transport cannot reread `fleet`.
        let page: Vec<Collection> = Collection::ALL
            .iter()
            .copied()
            .filter(|one| *one != Collection::Fleet)
            .collect();
        let browser = watch(
            who("page", &full().permissions.iter().copied().collect::<Vec<_>>()),
            Some(page),
        );
        // Only the watchers that can hear the fleet are counted as watching it.
        assert_eq!(member.watching.get(), 2);
        let frame = json!({ "collection": "fleet", "daemon": "build-box", "reason": "changed" });
        let frames = |count| vec![frame.clone(); count];

        // Nothing a caller sees moved: the member's own revision and its times only.
        changed(&member, |_| {}).await;
        for watcher in [&everything, &narrow, &scoped, &browser] {
            assert_eq!(watcher.frames(), frames(0));
        }

        // Only the agents part moved: the caller that holds agents.read is told, the other is not.
        changed(&member, |member| member.down.set(1)).await;
        assert_eq!(everything.frames(), frames(1));
        assert_eq!(narrow.frames(), frames(0));

        // The runs part moved: both callers that see members are told.
        changed(&member, |member| member.runs.set(4)).await;
        assert_eq!(everything.frames(), frames(2));
        assert_eq!(narrow.frames(), frames(1));

        // The state moved (credential refused): both again; never the restricted or the browser watcher.
        changed(&member, |member| member.state.set(State::Refused)).await;
        assert_eq!(everything.frames(), frames(3));
        assert_eq!(narrow.frames(), frames(2));
        assert_eq!(scoped.frames(), frames(0));
        assert_eq!(browser.frames(), frames(0));
        assert!(DASHBOARD_INVALIDATED_PARAMS_SCHEMA.accepts(&frame));

        // Watches that end are no longer counted.
        everything.watch.close();
        assert_eq!(member.watching.get(), 1);
        for watcher in [&everything, &narrow, &scoped, &browser] {
            watcher.watch.close();
        }
        assert_eq!(member.watching.get(), 0);
        assert_eq!(member.listeners.len(), 0);
    });
}

#[test]
fn names_fleet_among_the_announced_collections_only_on_a_hub() {
    let source = fleet_watch_source(Rc::new(Held(Member::new())));
    let announced = |fleet| to_value(&watches_of(fleet).describe())["collections"].clone();
    assert_eq!(
        announced(Some(source)),
        json!(["overview", "runs", "attention", "agents", "fleet", "session"])
    );
    assert_eq!(
        announced(None),
        json!(["overview", "runs", "attention", "agents", "session"])
    );
}
