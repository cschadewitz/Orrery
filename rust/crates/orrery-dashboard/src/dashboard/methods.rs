//! packages/daemon/src/dashboard/methods.ts
//!
//! The read-only clamp (#2006): the only methods `POST /dashboard/api/rpc` dispatches.
//!
//! A browser session reaches the daemon's guarded method table through this list and nothing
//! else, so it cannot call a mutation whatever its credential holds. The list is fixed in code;
//! no option widens it. Every other entry of `OPERATIONS` is refused with `AUTH_FORBIDDEN` before
//! its params are read, and the refusal is audited.
//!
//! It is an explicit subset of `@orrery/protocol`'s `DASHBOARD_METHODS`: `dashboard.session` and
//! `dashboard.overview` (#2004, protocol 2.92), and `dashboard.runs`, `dashboard.run`,
//! `dashboard.attention` and `dashboard.agents` (#2005, protocol 2.93, opened to a browser for the
//! screens of #2009), and `dashboard.fleet` (#2012, protocol 2.96, opened to a browser for the
//! Fleet screen of #2013), and `dashboard.files` (#2547, protocol 2.197, opened to a browser with the
//! route that serves the bytes, both only while the `remote-files` flag is on: `routes.ts` refuses
//! it like any other method otherwise), the read facade's methods (`facade.ts`). Each is a read made as the
//! session's principal under its own grants and the per-session read limit. The four row reads
//! also take `daemon` from a browser session (protocol 2.97): the hub relays that one read to
//! that member under the same clamps a bearer caller gets, and a session whose scope on the hub is
//! restricted gets every member `forbidden` without any member being asked (`relayed` in
//! `facade.ts`). It is written out here, not copied from the contract, so adding a method to the protocol does not
//! expose it to a browser session: that takes a separately reviewed change to this list. Each
//! entry must be a contract method, checked when this module is compiled. With
//! the `daemon-dashboard` flag off the facade is not mounted, and the guard refuses them like any
//! operation the table lacks.

use std::sync::LazyLock;

use orrery_protocol::DASHBOARD_METHODS as CONTRACT_METHODS;

use super::invalidations::DashboardCollection;

/// Whether every entry of `methods` is in `contract`. Checked at compile time, so a list that names
/// a method the protocol lacks does not build.
pub const fn is_contract_subset(methods: &[&str], contract: &[&str]) -> bool {
    let mut method = 0;
    while method < methods.len() {
        let mut entry = 0;
        while entry < contract.len() && !same(methods[method].as_bytes(), contract[entry].as_bytes()) {
            entry += 1;
        }
        if entry == contract.len() {
            return false;
        }
        method += 1;
    }
    true
}

const fn same(one: &[u8], other: &[u8]) -> bool {
    let mut at = 0;
    while at < one.len() && at < other.len() && one[at] == other[at] {
        at += 1;
    }
    at == one.len() && at == other.len()
}

/// The methods a dashboard session may call: these eight contract reads, and no other.
pub const DASHBOARD_METHODS: &[&str] = &[
    "dashboard.session",
    "dashboard.overview",
    "dashboard.runs",
    "dashboard.run",
    "dashboard.attention",
    "dashboard.agents",
    "dashboard.fleet",
    "dashboard.files",
];

const _: () = assert!(
    is_contract_subset(DASHBOARD_METHODS, CONTRACT_METHODS),
    "a dashboard browser method is not in the protocol's DASHBOARD_METHODS"
);

/// Whether `method` is one a dashboard session may call.
pub fn is_dashboard_method(method: &str) -> bool {
    DASHBOARD_METHODS.contains(&method)
}

/// The read each collection of a `dashboard.invalidated` is reread with: the contract's own table
/// (`DASHBOARD_COLLECTIONS`). `fleet` is reread with `dashboard.fleet`, which only a hub answers
/// (#2012); a standalone daemon never announces it (`invalidations.rs`).
pub const DASHBOARD_COLLECTION_READS: [(DashboardCollection, &str); 6] = [
    (DashboardCollection::Session, "dashboard.session"),
    (DashboardCollection::Overview, "dashboard.overview"),
    (DashboardCollection::Runs, "dashboard.runs"),
    (DashboardCollection::Attention, "dashboard.attention"),
    (DashboardCollection::Agents, "dashboard.agents"),
    (DashboardCollection::Fleet, "dashboard.fleet"),
];

/// The collections a caller that may call only `methods` can reread, in the table's order.
pub fn collections_read_by(methods: &[&str]) -> Vec<DashboardCollection> {
    let readable = |(_, read): &&(DashboardCollection, &str)| methods.contains(read);
    let table = DASHBOARD_COLLECTION_READS.iter().filter(readable);
    table.map(|(collection, _)| *collection).collect()
}

/// The collections a dashboard session's event stream names (#2007): the ones the session can
/// reread through the list above: `session`, `overview`, `runs`, `attention`, `agents` and `fleet`.
/// It is derived from that list and from nothing else. An invalidation is a disclosure of its own,
/// even of a name or an id, so a collection whose read a browser cannot call is not announced to
/// one: a collection reaches the stream only through the same separately reviewed change to
/// `DASHBOARD_METHODS` that opens its read. `fleet` is sent only on a hub, and only to a session
/// whose scope there is unrestricted, when what it sees of a member moved (`invalidations.rs`).
pub static DASHBOARD_SESSION_COLLECTIONS: LazyLock<Vec<DashboardCollection>> =
    LazyLock::new(|| collections_read_by(DASHBOARD_METHODS));

#[cfg(test)]
mod tests {
    //! From dashboard-sessions-2006.test.ts and dashboard-event-streams-2007.test.ts.

    use super::*;

    #[test]
    fn the_browser_list_is_a_subset_of_the_protocols_dashboard_contract() {
        for method in DASHBOARD_METHODS {
            assert!(CONTRACT_METHODS.contains(method), "{method}");
        }
    }

    #[test]
    fn does_not_follow_a_widened_contract() {
        for method in DASHBOARD_METHODS {
            assert!(is_dashboard_method(method), "{method}");
        }
        // Not the bearer-only watch, or the general reads the dashboard reads are built on.
        for method in ["dashboard.watch", "runs.list", "agents.list", "run.start"] {
            assert!(!is_dashboard_method(method), "{method}");
        }
    }

    #[test]
    fn refuses_a_list_naming_a_method_outside_the_contract() {
        assert!(is_contract_subset(&["dashboard.session"], CONTRACT_METHODS));
        for outside in ["run.start", "dashboard.sessio", "dashboard.sessions", ""] {
            let list = ["dashboard.session", outside];
            assert!(!is_contract_subset(&list, CONTRACT_METHODS), "{outside}");
        }
    }

    #[test]
    fn derives_the_collections_from_the_rpc_allowlist_and_from_nothing_else() {
        let mut named = DASHBOARD_METHODS.to_vec();
        named.sort_unstable();
        assert_eq!(
            named,
            [
                "dashboard.agents",
                "dashboard.attention",
                "dashboard.files",
                "dashboard.fleet",
                "dashboard.overview",
                "dashboard.run",
                "dashboard.runs",
                "dashboard.session",
            ]
        );
        let read_by = |methods: &[&str]| -> Vec<&str> {
            let collections = collections_read_by(methods);
            collections.iter().map(|collection| collection.as_str()).collect()
        };
        // `fleet` with `dashboard.fleet` (#2013); only a hub announces it.
        let all = ["session", "overview", "runs", "attention", "agents", "fleet"];
        assert_eq!(read_by(DASHBOARD_METHODS), all);
        assert_eq!(*DASHBOARD_SESSION_COLLECTIONS, collections_read_by(DASHBOARD_METHODS));
        // Each collection is opened by its own read and by no other, and by nothing off the list.
        assert_eq!(read_by(&[]), [""; 0]);
        let off = ["runs.list", "subscribe", "dashboard.watch", "dashboard.run"];
        assert_eq!(read_by(&off), [""; 0]);
        assert_eq!(read_by(&["dashboard.runs"]), ["runs"]);
        let two = ["dashboard.overview", "dashboard.attention"];
        assert_eq!(read_by(&two), ["overview", "attention"]);
        let two = ["dashboard.session", "dashboard.overview"];
        assert_eq!(read_by(&two), ["session", "overview"]);
        assert_eq!(read_by(&["dashboard.fleet"]), ["fleet"]);
        assert_eq!(read_by(&["dashboard.files"]), [""; 0]);
        // The table is the contract's: every collection, each read by a contract method.
        for collection in DashboardCollection::ALL {
            let read = DASHBOARD_COLLECTION_READS.iter().find(|(one, _)| one == collection);
            let (_, method) = read.expect("a read");
            assert!(CONTRACT_METHODS.contains(method), "{method}");
        }
    }
}
