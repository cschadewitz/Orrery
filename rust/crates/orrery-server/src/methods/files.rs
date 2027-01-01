//! The two file reads (#2534, protocol 2.193), for a daemon whose `remote-files` flag is on. Both only
//! read, so a `--read-only` daemon answers them too. From packages/daemon/src/files/methods.ts.

use std::rc::Rc;

use orrery_auth::MethodTable;
use orrery_protocol::{FILES_READ_PARAMS_SCHEMA, FILES_STAT_PARAMS_SCHEMA, FilesStatParams};
use orrery_reads::files::FilesModel;

use super::row;

pub(super) fn add(table: &mut MethodTable, model: &Rc<FilesModel>) {
    let schema = &FILES_STAT_PARAMS_SCHEMA;
    row!(table, with schema, model, "files.stat", |files, FilesStatParams { r#ref }, _ctx| {
        files.stat(r#ref, None).await
    });
    let schema = &FILES_READ_PARAMS_SCHEMA;
    row!(table, with schema, model, "files.read", |files, params, _ctx| {
        files.read(params, None).await
    });
}
