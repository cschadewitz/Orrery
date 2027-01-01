//! Agent-designed views in the daemon (#1967, #1968): the service its `ui.*` methods answer from, and
//! the guarded table a view's data is read through.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use orrery_auth::errors::{auth_invalid, auth_required};
use orrery_auth::{Authorizer, DaemonAuthOptions, MethodContext, MethodTable};
use orrery_core::features::feature_enabled;
use orrery_store::{JsonlUiViewJournal, UiViewJournalOptions};
use orrery_ui::data::{UiDataAccess, UiDataAccessOptions, UiDataMethodsOptions};
use orrery_ui::view_service::{UiViewService, UiViewServiceOptions};

use crate::methods::MethodSources;

/// The view service of a daemon that keeps views.
#[derive(Default)]
pub(super) struct MountedViews {
    service: Option<UiViewService>,
    /// The guarded table, once it is built. It holds the method that reads through it.
    methods: Rc<RefCell<Weak<MethodTable>>>,
}

impl MountedViews {
    /// A person's own views: only with the flag on, and only where a caller is a principal, since a view
    /// belongs to the credential's principal. Constructing the journal and the service touches nothing on
    /// disk: `ui-views` appears with the first save. A daemon without a control model (`--read-only`)
    /// reads views and writes none.
    pub fn mount(
        views: Option<UiViewServiceOptions>,
        sources: &mut MethodSources,
        auth: &DaemonAuthOptions,
        authorizer: &Rc<Authorizer>,
    ) -> Self {
        let Some(token) = auth
            .token()
            .filter(|_| feature_enabled("agent-ui") && sources.reads.is_some())
        else {
            return Self::default();
        };
        let stored = || {
            let dir = sources.store_dir.as_deref().filter(|dir| !dir.is_empty())?;
            let journal = JsonlUiViewJournal::new(dir, UiViewJournalOptions::default());
            Some(UiViewServiceOptions::new(Rc::new(journal)))
        };
        let Some(mut options) = views.or_else(stored) else {
            return Self::default();
        };
        options.read_only.get_or_insert(sources.control.is_none());
        let service = UiViewService::new(options);
        // A view's data: each binding is read by calling the guarded table again as the caller.
        let methods: Rc<RefCell<Weak<MethodTable>>> = Rc::default();
        let table = methods.clone();
        let credentials = token.credentials.clone();
        let access = UiDataAccess::new(UiDataAccessOptions {
            base: MethodContext::default(),
            methods: Rc::new(move || table.borrow().upgrade()),
            authorizer: authorizer.clone(),
            current: Rc::new(move |principal| {
                let id = principal.credential_id.as_deref().ok_or_else(auth_required)?;
                credentials.current(id).map_err(|_| auth_invalid())
            }),
        });
        sources.ui = Some(service.clone());
        sources.ui_data = Some(Rc::new(UiDataMethodsOptions::new(Rc::new(service.clone()), access)));
        MountedViews {
            service: Some(service),
            methods,
        }
    }

    /// The guarded table exists: a view's data is read through it from now on, and the service starts.
    pub fn start(&self, methods: &Rc<MethodTable>) {
        self.methods.replace(Rc::downgrade(methods));
        if let Some(service) = &self.service {
            service.start();
        }
    }

    pub async fn close(&self) {
        if let Some(service) = &self.service {
            service.close().await;
        }
    }
}
