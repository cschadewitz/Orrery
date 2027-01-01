//! The two file reads (#2534, protocol 2.193), for a daemon whose `remote-files` flag is on. Both only
//! read, so a `--read-only` daemon answers them too. From packages/daemon/src/files/methods.ts.

use std::rc::Rc;

use orrery_auth::{MethodContext, MethodTable};
use orrery_protocol::{FILES_READ_PARAMS_SCHEMA, FILES_STAT_PARAMS_SCHEMA, FilesStatParams};
use orrery_reads::files::{FileCall, FilesModel};

use super::row;

fn call_of(ctx: MethodContext) -> FileCall {
    FileCall {
        record_workspace_read: ctx.record_workspace_read,
        ..FileCall::default()
    }
}

pub(super) fn add(table: &mut MethodTable, model: &Rc<FilesModel>) {
    let schema = &FILES_STAT_PARAMS_SCHEMA;
    row!(table, with schema, model, "files.stat", |files, FilesStatParams { r#ref }, ctx| {
        files.stat(r#ref, call_of(ctx)).await
    });
    let schema = &FILES_READ_PARAMS_SCHEMA;
    row!(table, with schema, model, "files.read", |files, params, ctx| {
        files.read(params, call_of(ctx)).await
    });
}
