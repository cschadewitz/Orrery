//! Two PlanService instances over one store directory: neither loses the other's plan records (#196). From
//! packages/engine/test/plan-service-multiprocess.test.ts.

use std::rc::Rc;

use orrery_base::{Clock, FakeClock};
use orrery_js::json::json;
use orrery_plan::{EnsurePlanInput, PlanService, PlanServiceOptions};
use orrery_store::file_stores;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{human, pluck};

#[test]
fn ensures_one_plan_and_one_risk_from_two_independent_services() {
    local(async {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().to_str().expect("a path that is text");
        // Two services with their own stores over one directory: an `orrery serve` beside a one-shot CLI. The
        // lookups behind ensure_plan/upsert_risk are a list and a filter, so each one only finds the other's
        // record if the store re-reads the file.
        let service = || {
            let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
            let stores = file_stores(dir, Some(clock.clone()), None).unwrap();
            let mut options = PlanServiceOptions::new(Rc::new(stores));
            options.clock = Some(clock);
            PlanService::new(options)
        };
        let (a, b) = (service(), service());
        // Both have read the empty collections before either writes: the long-lived daemon that loaded at 10:00
        // and the CLI command that runs at 10:05.
        assert_eq!(a.list_plans().await.unwrap(), []);
        assert_eq!(b.list_plans().await.unwrap(), []);

        let roadmap = || EnsurePlanInput {
            key: Some("roadmap".to_owned()),
            name: Some("Roadmap".to_owned()),
            ..EnsurePlanInput::default()
        };
        let plan = a.ensure_plan(roadmap(), &human()).await.unwrap();
        assert_eq!(b.ensure_plan(roadmap(), &human()).await.unwrap().id, plan.id);

        // b reads the risks before a writes one, so its view of that collection is stale too.
        assert_eq!(b.snapshot(&plan.id).await.unwrap().risks, []);
        for (service, title) in [(&a, "Migration locks table"), (&b, "Migration locks table, still")] {
            let risk = json!({ "key": "migration", "title": title });
            service.upsert_risk(&plan.id, &risk, &human()).await.unwrap();
        }

        let c = service();
        assert_eq!(pluck(&c.list_plans().await.unwrap(), "key"), ["roadmap"]);
        let risks = c.snapshot(&plan.id).await.unwrap().risks;
        assert_eq!(pluck(&risks, "title"), ["Migration locks table, still"]);
    });
}
