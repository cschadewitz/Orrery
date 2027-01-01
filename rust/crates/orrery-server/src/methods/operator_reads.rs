//! `operator.*` reads: bounded projections for the operator's tools (packages/daemon/src/operator-read-model.ts).
//! A call gets a model of its own, which asks for the caller's current principal at every step.

use std::rc::Rc;
use std::sync::LazyLock;

use orrery_auth::{Method, MethodContext, MethodTable};
use orrery_base::{Json, Result};
use orrery_js::json::to_value;
use orrery_protocol::generated::operator_reads::{
    OPERATOR_ARTIFACT_PARAMS_SCHEMA, OPERATOR_PREFLIGHT_PARAMS_SCHEMA, OPERATOR_TARGET_SCHEMA, OperatorTarget,
};
use orrery_reads::operator_read_model::OperatorReadModel;
use orrery_schema::{Kind, Node, Object, Rest, Schema};
use serde::Deserialize;

/// The operator reads this daemon mounts, and the model that answers one call.
#[derive(Clone)]
pub struct OperatorReads {
    /// What is mounted. The daemon has no source for a method that is not here.
    pub methods: Vec<&'static str>,
    pub model: Rc<dyn Fn(MethodContext) -> Result<OperatorReadModel>>,
}

#[derive(Deserialize)]
struct ConfigParams {
    target: OperatorTarget,
}

fn strict_object(shape: Vec<(String, Schema)>) -> Schema {
    Schema::build(Node::new(Kind::Object(Object::new(shape, Rest::Refused))))
}

static NO_PARAMS: LazyLock<Schema> = LazyLock::new(|| strict_object(Vec::new()));
static CONFIG_PARAMS: LazyLock<Schema> =
    LazyLock::new(|| strict_object(vec![("target".to_owned(), OPERATOR_TARGET_SCHEMA.clone())]));
/// Collection routing is authorized inside the model before its schema diagnostics.
pub(super) static ANY_PARAMS: LazyLock<Schema> = LazyLock::new(|| Schema::build(Node::new(Kind::Unknown)));

pub fn add(table: &mut MethodTable, operator: &OperatorReads) {
    for name in &operator.methods {
        let model = operator.model.clone();
        let method = match *name {
            "operator.discover" => Method::json(&NO_PARAMS, move |_, ctx| {
                let model = model(ctx);
                async move { Ok(to_value(&model?.discover().await?)) }
            }),
            "operator.page" => Method::json(&ANY_PARAMS, move |params: Json, ctx| {
                let model = model(ctx);
                async move { Ok(to_value(&model?.page(&params).await?)) }
            }),
            "operator.preflight" => Method::json(&OPERATOR_PREFLIGHT_PARAMS_SCHEMA, move |params, ctx| {
                let model = model(ctx);
                async move { Ok(to_value(&model?.preflight(&params).await?)) }
            }),
            "operator.config" => Method::new(&CONFIG_PARAMS, move |params: ConfigParams, ctx| {
                let model = model(ctx);
                async move { model?.config(&params.target).await }
            }),
            "operator.artifact" => Method::json(&OPERATOR_ARTIFACT_PARAMS_SCHEMA, move |params, ctx| {
                let model = model(ctx);
                async move { Ok(to_value(&model?.artifact(&params).await?)) }
            }),
            _ => continue,
        };
        table.insert((*name).to_owned(), method);
    }
}
