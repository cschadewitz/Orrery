//! Who is interpreting what right now, and an operator's way to end that.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_js::string::locale_compare;
use orrery_run::orchestrator::{HeldRunLease, run_lease_resource};
use orrery_store::{describe_lease, lapsed};

use super::Orchestrator;

const RUN_LEASE_PREFIX: &str = "run:";

impl Orchestrator {
    /// `listLeases`: the run leases on file, each marked with whether it has lapsed (its holder
    /// stopped heartbeating, or its process is gone). A lapsed lease is taken over by the next `run`
    /// on its own; only a live one needs `break_lease`.
    pub(super) async fn held_leases(&self) -> Result<Vec<HeldRunLease>> {
        let now = self.clock.now();
        let mut out = Vec::new();
        for lease in self.stores.leases.list().await? {
            let Some(run_id) = lease.resource.strip_prefix(RUN_LEASE_PREFIX) else {
                continue;
            };
            out.push(HeldRunLease {
                run_id: run_id.to_owned(),
                lapsed: lapsed(&lease, now),
                lease,
            });
        }
        out.sort_by(|a, b| {
            locale_compare(&a.lease.acquired_at, &b.lease.acquired_at)
                .then_with(|| locale_compare(&a.run_id, &b.run_id))
        });
        Ok(out)
    }

    /// `breakLease`: take a run's leases away from their holder, so another interpreter may attach.
    ///
    /// The whole subtree by default, not just `run_id`: resuming a parent re-attaches to the children
    /// its interrupted attempt spawned and drives them too, so an operator who takes over a parent and
    /// leaves a child leased has taken over nothing: the resume stops at the first `run_child`.
    ///
    /// Refused while any of them is live unless `force`. Breaking and every execution write share the
    /// ownership mutex, so an obsolete holder's next append is refused immediately. The heartbeat also
    /// stops local execution, including while no events are being emitted. Legacy records require
    /// quiesced recovery; `force` cannot make old unfenced writers safe.
    ///
    /// Returns what was broken, the named run first.
    pub(super) async fn break_leases(&self, run_id: &str, force: bool, descendants: bool) -> Result<Vec<HeldRunLease>> {
        let now = self.clock.now();
        let ids = if descendants {
            self.run_tree(run_id).await?
        } else {
            vec![run_id.to_owned()]
        };
        let mut found = Vec::new();
        for run_id in ids {
            if let Some(lease) = self.stores.leases.get(&run_lease_resource(&run_id)).await? {
                let lapsed = lapsed(&lease, now);
                found.push(HeldRunLease { lease, run_id, lapsed });
            }
        }
        if found.is_empty() {
            let message = format!("no lease is held on run {run_id} or its descendants");
            return Err(OrreryError::new(ErrorCode::LeaseNotFound, message).with_details(json!({ "runId": run_id })));
        }
        let live = Vec::from_iter(found.iter().filter(|held| !held.lapsed));
        if !live.is_empty() && !force {
            let who = live.iter().map(|HeldRunLease { lease, run_id, .. }| {
                let (pid, host, renewed_at) = (lease.pid, &lease.host, &lease.renewed_at);
                format!("run {run_id} (pid {pid} on {host}, last heartbeat {renewed_at})")
            });
            let who = Vec::from_iter(who).join(", ");
            let message = format!("{who} still heartbeating: stop that process, or break with force");
            let live = Vec::from_iter(live.iter().map(|held| describe_lease(&held.lease)));
            return Err(
                OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "runId": run_id, "live": live }))
            );
        }
        for HeldRunLease { lease, run_id, lapsed } in &found {
            self.stores.leases.force_release(&run_lease_resource(run_id)).await?;
            self.logger.warn(
                "run lease broken",
                json!({
                    "runId": run_id,
                    "holder": lease.holder,
                    "pid": lease.pid,
                    "host": lease.host,
                    "forced": !lapsed,
                }),
            );
        }
        Ok(found)
    }
}
