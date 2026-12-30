//! Starting an approved one-off workflow without registering it (#2444), on a real configuration directory,
//! file stores and daemon wiring. From packages/cli/test/one-off-start-2444.test.ts.

mod recorded;
mod refused;
mod saved;
mod start;
mod stop;
mod stopped;
mod world;

use orrery_core::features::{OnlyFeatures, only_features};

/// A test's flags, unless it is about one that is off.
fn enabled() -> OnlyFeatures {
    only_features(&["coordinator", "one-off-workflows"])
}
