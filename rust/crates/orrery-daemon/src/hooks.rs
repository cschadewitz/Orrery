//! The hooks model that the daemon's `hooks.*` methods answer from (#1938, #1944), over what `serve`
//! has made for hooks: the owner's trust, and live dispatch where this daemon drives runs.

use std::rc::Rc;

use orrery_control::hooks_model::HooksModel;

use crate::hook_dispatch_serve::ServeHookDispatch;
use crate::hook_trust_serve::DaemonHookTrust;

/// The model over `trust`. A read-only daemon reads hooks and never acts on them.
pub fn hooks_model(trust: &DaemonHookTrust, dispatch: Option<&ServeHookDispatch>, read_only: bool) -> Rc<HooksModel> {
    let mut source = trust.hooks_source(dispatch.map(|dispatch| dispatch.test.clone()));
    if read_only {
        source.acts = None;
    }
    let model = Rc::new(HooksModel::new(source));
    trust.follow(&model);
    model
}
