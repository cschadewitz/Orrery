//! Whose secrets a hook may use: the daemon owner's. And who decides on the catalog server of an `mcp`
//! hook: the credentials of whoever trusted it.

use std::rc::Rc;

use orrery_auth::bootstrap::{AuthDirectory, LOCAL_OWNER};
use orrery_auth::hook_credential::HookServerUseAuthority;
use orrery_auth::principal::local_principal;
use orrery_auth::secret_use::{HookSecretUseOptions, hook_secret_use_authority};
use orrery_guards::secrets::secret_host_binding;
use orrery_hooks::hook_runner::AuthorizeHookSecretUse;

use crate::bootstrap::App;

/// Each use a hook makes of a secret, decided on the secret grants that the daemon owner holds at that
/// moment, and audited. Without sign-in the owner is whoever is on loopback, who may use every one.
pub fn owner_secret_use(app: &App, auth_dir: Option<&AuthDirectory>) -> AuthorizeHookSecretUse {
    let generations = app.generations.clone();
    let host_binding = Rc::new(move |host_id: &str| {
        let current = generations.current();
        let host = current.snapshot.config.hosts.iter().find(|host| host.id() == host_id);
        host.map(secret_host_binding)
    });
    hook_secret_use_authority(match auth_dir {
        Some(auth_dir) => {
            let credentials = auth_dir.credentials.clone();
            HookSecretUseOptions {
                owner: LOCAL_OWNER.to_owned(),
                principals: Rc::new(move |id| credentials.current_for_principal(id)),
                host_binding,
                audit: Some(auth_dir.audit.clone()),
            }
        }
        None => HookSecretUseOptions {
            owner: local_principal().id,
            principals: Rc::new(|_| vec![local_principal()]),
            host_binding,
            audit: None,
        },
    })
}

/// Each use an `mcp` hook makes of a catalog server, decided on one credential that the principal who
/// trusted it holds at that moment, and audited. Without sign-in that is whoever is on loopback.
pub fn hook_server_use(auth_dir: Option<&AuthDirectory>) -> HookServerUseAuthority {
    match auth_dir {
        Some(auth_dir) => {
            let credentials = auth_dir.credentials.clone();
            HookServerUseAuthority {
                principals: Rc::new(move |id| credentials.current_for_principal(id)),
                audit: Some(auth_dir.audit.clone()),
            }
        }
        None => HookServerUseAuthority {
            principals: Rc::new(|_| vec![local_principal()]),
            audit: None,
        },
    }
}
