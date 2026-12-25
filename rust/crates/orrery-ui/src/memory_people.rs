//! Who a daemon actor is to project memory (#1395, experimental flag `project-memory`; ADR 0012).
//!
//! User memory is the daemon owner's only for now. The decision is made from the exact credential
//! that authenticated the actor, never from the principal's name or its other credentials:
//! - With token authentication, an actor is the daemon owner when the credential it names is
//!   current, belongs to the same principal, and is an owner credential: an unrestricted scope that
//!   holds the grants only the owner preset gives (`OWNER_ONLY`). The local bootstrap credential is
//!   one. A bounded credential is nobody, even when its principal also holds an owner credential.
//! - In the loopback compatibility mode, which is the pre-authentication daemon and so the owner,
//!   the loopback principal is the daemon owner.
//!
//! Every other actor (an operator, a viewer, a bounded client such as an adapter or a bot, an
//! actor with no credential under token authentication) is nobody: its runs read shared entries
//! only, and it may only propose shared entries.
//!
//! The credential must be current when memory is read or written, so a run whose root credential
//! was revoked or rotated reads shared entries only from then on; the local bootstrap credential is
//! rotated at every daemon start, so a run started before a restart does too. Keeping an owner's
//! access across rotation needs a verified authority record, not an inference from another
//! credential. This is the one place the mapping is made, so per-person memory is a change here.

use std::rc::Rc;

use orrery_auth::bootstrap::LOCAL_OWNER;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::principal::{Permission, holds, local_principal};
use orrery_memory::MemoryPeople;
use orrery_model::MutationActor;

/// The person every daemon-owner actor maps to: the principal the user-memory home is bound to.
pub const DAEMON_OWNER_PERSON: &str = LOCAL_OWNER;

/// Grants the owner preset gives and no other preset does.
const OWNER_ONLY: [Permission; 3] = [
    Permission::ConfigWrite,
    Permission::DaemonMaintenance,
    Permission::PermissionsGrant,
];

struct People {
    credentials: Option<Rc<CredentialStore>>,
    /// The loopback principal's id. Its record is not needed: only its name is compared.
    local: String,
}

/// Token authentication: pass the daemon's credential store. Loopback compatibility mode: pass none.
pub fn memory_people(credentials: Option<Rc<CredentialStore>>) -> Rc<dyn MemoryPeople> {
    Rc::new(People {
        credentials,
        local: local_principal().id,
    })
}

impl MemoryPeople for People {
    fn person_for(&self, actor: &MutationActor) -> Option<String> {
        let Some(credentials) = &self.credentials else {
            let loopback = actor.principal_id == self.local && actor.credential_id.is_none();
            return loopback.then(|| DAEMON_OWNER_PERSON.to_owned());
        };
        let credential_id = actor.credential_id.as_deref().filter(|id| !id.is_empty())?;
        let current = credentials.current(credential_id).ok()?;
        if current.id != actor.principal_id {
            return None;
        }
        let owner = OWNER_ONLY.iter().all(|permission| holds(&current, *permission));
        owner.then(|| DAEMON_OWNER_PERSON.to_owned())
    }
}
