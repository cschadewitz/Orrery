//! Generated from packages/core/src/model/actor-via.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Value;

use super::model_coordinator::CoordinatorVia;

/// A hook's call (#1943): the hook's reference and the delivery it was made for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookVia {
    pub hook: String,
    pub delivery: String,
}

/// Either route. A reader tells them apart by `isHookVia`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ActorVia {
    HookVia(HookVia),
    CoordinatorVia(CoordinatorVia),
}

impl<'de> Deserialize<'de> for ActorVia {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["hook", "delivery"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookVia(inner));
        }
        if types::only(&value, &["coordinator", "action", "mandate"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::CoordinatorVia(inner));
        }
        Err(types::no_variant("ActorVia"))
    }
}

impl From<HookVia> for ActorVia {
    fn from(value: HookVia) -> Self {
        Self::HookVia(value)
    }
}

impl From<CoordinatorVia> for ActorVia {
    fn from(value: CoordinatorVia) -> Self {
        Self::CoordinatorVia(value)
    }
}

/// `HookViaSchema`
pub static HOOK_VIA_SCHEMA: Schema = Schema::at(&super::GRAPH, 623);
/// `ActorViaSchema`
pub static ACTOR_VIA_SCHEMA: Schema = Schema::at(&super::GRAPH, 624);
orrery_schema::parsed!(HookVia, HOOK_VIA_SCHEMA);
orrery_schema::parsed!(ActorVia, ACTOR_VIA_SCHEMA);
