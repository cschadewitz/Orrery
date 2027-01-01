//! One row of the method table.

/// Adds the method `$name`. The handler gets the model the row answers from, the params and the call's
/// context. The params are read with the method's entry of a generated table (`in METHODS`), or with a
/// schema of the protocol (`with &SECRETS_LIST_PARAMS_SCHEMA`).
macro_rules! row {
    ($table:ident, in $schemas:ident, $model:expr, $name:literal,
     |$own:pat_param, $params:pat_param, $ctx:pat_param| $answer:expr) => {
        row!(
            $table,
            with & orrery_auth::method::params_of(&$schemas, $name),
            $model,
            $name,
            |$own, $params, $ctx| $answer
        )
    };
    ($table:ident, with $schema:expr, $model:expr, $name:literal,
     |$own:pat_param, $params:pat_param, $ctx:pat_param| $answer:expr) => {{
        let model = $model.clone();
        let method = orrery_auth::Method::new($schema, move |$params, $ctx| {
            let $own = model.clone();
            async move { $answer }
        });
        $table.insert($name.to_owned(), method);
    }};
}

pub(super) use row;
