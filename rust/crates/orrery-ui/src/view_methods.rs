//! The view methods (#1967, protocol 2.141): `ui.views.list` and `ui.views.get` whenever the
//! daemon keeps views, and the six writes only on a daemon that may write.
//!
//! Each handler hands the service the caller the guard verified and nothing else about them: a
//! read gets the actor it bound, a write the `UiCaller` (who, and whether the call carries the
//! owner's authority). No params name an owner, an author or a route.

use orrery_auth::{Method, MethodContext, MethodTable};
use orrery_base::Result;
use orrery_protocol::{
    UI_VIEWS_ACTIVATE_METHOD, UI_VIEWS_ACTIVATE_PARAMS_SCHEMA, UI_VIEWS_DELETE_METHOD, UI_VIEWS_DELETE_PARAMS_SCHEMA,
    UI_VIEWS_GET_METHOD, UI_VIEWS_GET_PARAMS_SCHEMA, UI_VIEWS_LIST_METHOD, UI_VIEWS_LIST_PARAMS_SCHEMA,
    UI_VIEWS_PIN_METHOD, UI_VIEWS_PIN_PARAMS_SCHEMA, UI_VIEWS_RENAME_METHOD, UI_VIEWS_RENAME_PARAMS_SCHEMA,
    UI_VIEWS_SAVE_METHOD, UI_VIEWS_SAVE_PARAMS_SCHEMA, UI_VIEWS_UNPIN_METHOD,
};
use orrery_schema::Schema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::caller::ui_caller;
use crate::view_service::{UiViewSaveOptions, UiViewService};

/// Add a method that `views` answers.
pub(crate) fn add<P, R, F, Fut>(table: &mut MethodTable, views: &UiViewService, name: &str, params: &Schema, handle: F)
where
    P: DeserializeOwned + 'static,
    R: Serialize + 'static,
    F: Fn(UiViewService, P, MethodContext) -> Fut + 'static,
    Fut: Future<Output = Result<R>> + 'static,
{
    let views = views.clone();
    let method = Method::new(params, move |params, call| handle(views.clone(), params, call));
    table.insert(name.to_owned(), method);
}

pub fn ui_view_methods(views: &UiViewService) -> MethodTable {
    let mut table = MethodTable::new();
    add(
        &mut table,
        views,
        UI_VIEWS_LIST_METHOD,
        &UI_VIEWS_LIST_PARAMS_SCHEMA,
        |views, params, call| async move { views.list(params, call.mutation_actor.as_ref()).await },
    );
    add(
        &mut table,
        views,
        UI_VIEWS_GET_METHOD,
        &UI_VIEWS_GET_PARAMS_SCHEMA,
        |views, params, call| async move { views.get(params, call.mutation_actor.as_ref()).await },
    );
    if !views.writable() {
        return table;
    }
    add(
        &mut table,
        views,
        UI_VIEWS_SAVE_METHOD,
        &UI_VIEWS_SAVE_PARAMS_SCHEMA,
        |views, params, call| async move {
            let caller = ui_caller(&call)?;
            let guard = call.coordinator_write_check;
            views.save(params, Some(&caller), UiViewSaveOptions { guard }).await
        },
    );
    add(
        &mut table,
        views,
        UI_VIEWS_ACTIVATE_METHOD,
        &UI_VIEWS_ACTIVATE_PARAMS_SCHEMA,
        |views, params, call| async move { views.activate(params, Some(&ui_caller(&call)?)).await },
    );
    add(
        &mut table,
        views,
        UI_VIEWS_PIN_METHOD,
        &UI_VIEWS_PIN_PARAMS_SCHEMA,
        |views, params, call| async move { views.pin(params, Some(&ui_caller(&call)?)).await },
    );
    add(
        &mut table,
        views,
        UI_VIEWS_UNPIN_METHOD,
        &UI_VIEWS_PIN_PARAMS_SCHEMA,
        |views, params, call| async move { views.unpin(params, Some(&ui_caller(&call)?)).await },
    );
    add(
        &mut table,
        views,
        UI_VIEWS_RENAME_METHOD,
        &UI_VIEWS_RENAME_PARAMS_SCHEMA,
        |views, params, call| async move { views.rename(params, Some(&ui_caller(&call)?)).await },
    );
    add(
        &mut table,
        views,
        UI_VIEWS_DELETE_METHOD,
        &UI_VIEWS_DELETE_PARAMS_SCHEMA,
        |views, params, call| async move { views.delete(params, Some(&ui_caller(&call)?)).await },
    );
    table
}
