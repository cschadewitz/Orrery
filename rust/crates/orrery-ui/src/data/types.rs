//! Agent-designed UI, the data half (#1968, incubating flag `agent-ui`; ADR 0016): what a data
//! source's resolver is given and what it answers.
//!
//! A resolver never reads a store or a read model. The only way it reaches data is `invoke`: a
//! call to a daemon method through the guarded method table, as the caller, on the caller's own
//! invocation. Whatever that call may not see, the resolver never has.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Json, JsonObject, LocalBoxFuture, Result};
use orrery_protocol::{UiGroupsData, UiRecordData, UiRowsData};

/// Call a daemon method through the guarded table as the viewer. It fails as a direct call fails:
/// `AUTH_FORBIDDEN` for a permission the caller lacks, the method's own not-found for an object
/// outside the caller's scope.
pub type UiDataInvoke = Rc<dyn Fn(&str, JsonObject) -> LocalBoxFuture<'static, Result<Json>>>;

pub struct UiDataEnv {
    pub invoke: UiDataInvoke,
    /// The daemon's clock, in milliseconds: what a relative window (`createdWithin`) is resolved
    /// against. One instant for a whole query.
    pub now: i64,
}

/// A binding's validated query: the source's own strict params, and the row limit it asked for.
#[derive(Clone, Debug)]
pub struct UiDataRequest {
    pub params: IndexMap<String, Json>,
    /// Rows to answer, already clamped to the source's bounds. A source with no rows ignores it.
    pub limit: i64,
}

/// What a resolver answers: the shapes its source declares, and when the daemon read them.
#[derive(Clone, Debug, PartialEq)]
pub struct UiDataAnswer {
    pub rows: Option<UiRowsData>,
    pub record: Option<UiRecordData>,
    pub groups: Option<UiGroupsData>,
    pub as_of: String,
}

#[async_trait(?Send)]
pub trait UiDataResolver: Sync {
    /// The daemon methods the resolver calls, and no others. The first is the one its catalog entry
    /// names (`UiDataSourceDefinition::method`); a test holds every one to an operation of the
    /// guard's inventory.
    fn methods(&self) -> &[&'static str];

    async fn resolve(&self, request: UiDataRequest, env: &UiDataEnv) -> Result<UiDataAnswer>;
}
