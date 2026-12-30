//! Starting an approved one-off workflow without registering it (#2444), on a real configuration directory,
//! file stores and daemon wiring. From packages/cli/test/one-off-start-2444.test.ts.

mod proposed;
mod recorded;
mod refused;
mod saved;
mod start;
mod stop;
mod stopped;
mod world;

/// The scripted agent of the coordinator's own tests.
#[allow(dead_code)]
#[path = "../../../orrery-coordinator/tests/coordinator/scripted.rs"]
mod scripted;

use orrery_core::features::{OnlyFeatures, only_features};

/// A test's flags, unless it is about one that is off.
fn enabled() -> OnlyFeatures {
    only_features(&["coordinator", "one-off-workflows"])
}
