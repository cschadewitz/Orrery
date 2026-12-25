//! The two reads agent-designed UI starts with (#1965, ADR 0016): what a view may be made of,
//! and whether a spec is one.
//!
//! Neither reads the store or runs anything. `ui.catalog` answers the registries as data, so an
//! agent composing a view and a client drawing one work from the list this daemon enforces.
//! `ui.views.validate` runs the same validator a save will run and writes nothing: an agent can
//! correct a spec against the issues before it proposes it. A spec is untrusted wherever it came
//! from, so it is taken as unknown JSON and only the validator decides what it is.

use std::rc::Rc;

use orrery_auth::method::{Method, MethodTable};
use orrery_base::{Clock, Json};
use orrery_js::json;
use orrery_protocol::agent_ui::UiCatalogBody;
use orrery_protocol::{
    NewerMinor, UI_CATALOG_METHOD, UI_CATALOG_PARAMS_SCHEMA, UI_VIEWS_VALIDATE_METHOD, UI_VIEWS_VALIDATE_PARAMS_SCHEMA,
    UiCatalogParams, UiCatalogResult, UiSpecIssue, UiSpecIssueRead, UiViewsValidateResult,
    UiViewsValidateResultNotValid, UiViewsValidateResultValid, ui_catalog, validate_ui_spec,
};

/// The catalog reads, for a daemon whose `agent-ui` flag is on. `now` is the clock `asOf` reads:
/// `orrery_base::system_clock()` in a daemon.
pub fn ui_catalog_methods(now: Rc<dyn Clock>) -> MethodTable {
    let clock = now.clone();
    let catalog = Method::new(&UI_CATALOG_PARAMS_SCHEMA, move |UiCatalogParams {}, _ctx| {
        let result = catalog_at(ui_catalog(), clock.iso_now());
        async move { Ok(result) }
    });
    // On JSON, because params with no `spec` at all are read too: the validator answers them.
    let validate = Method::json(&UI_VIEWS_VALIDATE_PARAMS_SCHEMA, move |params, _ctx| {
        let result = json::to_value(&validated(params.get("spec"), now.iso_now()));
        async move { Ok(result) }
    });
    MethodTable::from_iter([
        (UI_CATALOG_METHOD.to_owned(), catalog),
        (UI_VIEWS_VALIDATE_METHOD.to_owned(), validate),
    ])
}

fn catalog_at(body: &UiCatalogBody, as_of: String) -> UiCatalogResult {
    let UiCatalogBody {
        spec,
        minors,
        limits,
        data_limits,
        presentations,
        id_kinds,
        shapes,
        windows,
        count_field,
        components,
        sources,
        example,
    } = body.clone();
    UiCatalogResult {
        spec,
        minors,
        limits,
        data_limits,
        presentations,
        id_kinds,
        shapes,
        windows,
        count_field,
        components,
        sources,
        example,
        as_of,
    }
}

fn validated(spec: Option<&Json>, as_of: String) -> UiViewsValidateResult {
    let read = |issues: Vec<UiSpecIssue>| issues.into_iter().map(UiSpecIssueRead::from).collect();
    match validate_ui_spec(spec, NewerMinor::Refuse) {
        Ok(valid) => {
            // A valid spec is an object.
            let spec = match json::to_value(&valid.spec) {
                Json::Object(spec) => spec.into_iter().collect(),
                Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) | Json::Array(_) => Default::default(),
            };
            UiViewsValidateResultValid {
                spec,
                warnings: read(valid.warnings),
                as_of,
            }
            .into()
        }
        Err(issues) => UiViewsValidateResultNotValid {
            issues: read(issues),
            as_of,
        }
        .into(),
    }
}
