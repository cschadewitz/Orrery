//! The method table's `memory.*` (#1397, protocol 2.15), from daemon/src/methods.ts.

use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_protocol::generated::memory::{
    MEMORY_ACCEPT_METHOD, MEMORY_ACCEPT_PARAMS_SCHEMA, MEMORY_ADD_METHOD, MEMORY_ADD_PARAMS_SCHEMA,
    MEMORY_DECLINE_PIN_METHOD, MEMORY_DECLINE_PIN_PARAMS_SCHEMA, MEMORY_DIGEST_METHOD, MEMORY_DIGEST_PARAMS_SCHEMA,
    MEMORY_FORGET_METHOD, MEMORY_FORGET_PARAMS_SCHEMA, MEMORY_GET_METHOD, MEMORY_GET_PARAMS_SCHEMA,
    MEMORY_HISTORY_METHOD, MEMORY_HISTORY_PARAMS_SCHEMA, MEMORY_LEVEL_PARAMS_SCHEMA, MEMORY_LIST_METHOD,
    MEMORY_LIST_PARAMS_SCHEMA, MEMORY_PIN_METHOD, MEMORY_REJECT_METHOD, MEMORY_REJECT_PARAMS_SCHEMA,
    MEMORY_SUPERSEDE_METHOD, MEMORY_SUPERSEDE_PARAMS_SCHEMA, MEMORY_UNDO_METHOD, MEMORY_UNDO_PARAMS_SCHEMA,
    MEMORY_UNPIN_METHOD,
};

use crate::memory_model::MemoryModel;

/// The methods `memory` answers. With `control` off (a read-only daemon) only the reads.
pub fn memory_methods(memory: &MemoryModel, control: bool) -> MethodTable {
    /// `call` on the model, for the caller the guard bound.
    macro_rules! method {
        ($params:expr, $call:ident) => {{
            let memory = memory.clone();
            Method::new(&$params, move |params, call: MethodContext| {
                let memory = memory.clone();
                async move { memory.$call(params, call.mutation_actor.as_ref()).await }
            })
        }};
    }
    let mut table = MethodTable::from_iter([
        (MEMORY_LIST_METHOD.to_owned(), method!(MEMORY_LIST_PARAMS_SCHEMA, list)),
        (MEMORY_GET_METHOD.to_owned(), method!(MEMORY_GET_PARAMS_SCHEMA, get)),
        (
            MEMORY_DIGEST_METHOD.to_owned(),
            method!(MEMORY_DIGEST_PARAMS_SCHEMA, digest),
        ),
        (
            MEMORY_HISTORY_METHOD.to_owned(),
            method!(MEMORY_HISTORY_PARAMS_SCHEMA, history),
        ),
    ]);
    if control {
        table.extend(
            [
                (MEMORY_ADD_METHOD, method!(MEMORY_ADD_PARAMS_SCHEMA, add)),
                (
                    MEMORY_SUPERSEDE_METHOD,
                    method!(MEMORY_SUPERSEDE_PARAMS_SCHEMA, supersede),
                ),
                (MEMORY_PIN_METHOD, method!(MEMORY_LEVEL_PARAMS_SCHEMA, pin)),
                (MEMORY_UNPIN_METHOD, method!(MEMORY_LEVEL_PARAMS_SCHEMA, unpin)),
                (MEMORY_FORGET_METHOD, method!(MEMORY_FORGET_PARAMS_SCHEMA, forget)),
                (MEMORY_ACCEPT_METHOD, method!(MEMORY_ACCEPT_PARAMS_SCHEMA, accept)),
                (MEMORY_REJECT_METHOD, method!(MEMORY_REJECT_PARAMS_SCHEMA, reject)),
                (MEMORY_UNDO_METHOD, method!(MEMORY_UNDO_PARAMS_SCHEMA, undo)),
                (
                    MEMORY_DECLINE_PIN_METHOD,
                    method!(MEMORY_DECLINE_PIN_PARAMS_SCHEMA, decline_pin),
                ),
            ]
            .map(|(name, method)| (name.to_owned(), method)),
        );
    }
    table
}
