//! The directories agents can write now: those of every open agent session, and those that the
//! configurations name. A launch check refuses a hook's program inside any of them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{Result, finish, spawn};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::hooks::HookRefusedRoot;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};

/// The directories of every agent session this process has open, by the factory that opens them.
/// Clones share them.
#[derive(Clone, Default)]
pub struct SessionRoots(Rc<Open>);

#[derive(Default)]
struct Open {
    /// In the order the sessions were opened.
    sessions: RefCell<IndexMap<u64, Vec<String>>>,
    next: Cell<u64>,
}

impl SessionRoots {
    /// Every directory a session open now can write as its workspace.
    pub fn directories(&self) -> Vec<String> {
        let sessions = self.0.sessions.borrow();
        let each: IndexSet<&String> = sessions.values().flatten().collect();
        each.into_iter().cloned().collect()
    }

    /// `factory`, registering each session's directories before it opens and until its process is gone.
    pub fn wrap(&self, factory: Rc<dyn SessionFactory>) -> Rc<dyn SessionFactory> {
        Rc::new(Registering {
            roots: self.clone(),
            factory,
        })
    }

    fn register(&self, directories: Vec<String>) -> u64 {
        let id = self.0.next.get();
        self.0.next.set(id + 1);
        self.0.sessions.borrow_mut().insert(id, directories);
        id
    }

    fn forget(&self, id: u64) {
        self.0.sessions.borrow_mut().shift_remove(&id);
    }

    /// Open a session whose `declared` directories are registered as `id`.
    async fn opened(
        self,
        id: u64,
        declared: Vec<String>,
        opening: impl Future<Output = Result<Rc<dyn AgentSession>>>,
    ) -> Result<Rc<dyn AgentSession>> {
        let session = match opening.await {
            Ok(session) => session,
            Err(error) => {
                self.forget(id);
                return Err(error);
            }
        };
        let mut directories = declared;
        directories.extend(session.workspace_roots().into_iter().flatten().cloned());
        self.0.sessions.borrow_mut().insert(id, directories);
        let (terminated, closed) = (session.terminated(), session.closed());
        spawn(async move {
            match terminated {
                Some(terminated) => {
                    // An exit that cannot be observed is not evidence it is gone: keep its roots.
                    if terminated.await.is_err() {
                        return;
                    }
                }
                None => closed.await,
            }
            self.forget(id);
        });
        Ok(session)
    }
}

struct Registering {
    roots: SessionRoots,
    factory: Rc<dyn SessionFactory>,
}

#[async_trait(?Send)]
impl SessionFactory for Registering {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let mut declared = vec![options.cwd.clone()];
        declared.extend(options.additional_directories.iter().flatten().cloned());
        let id = self.roots.register(declared.clone());
        let factory = self.factory.clone();
        let opening = async move { factory.open(options, origin).await };
        // The opening goes on when its caller stops waiting, and what is registered must follow it.
        finish(self.roots.clone().opened(id, declared, opening)).await
    }
}

/// The writable roots of `generations` (each generation once, however often it is named) and of the
/// open sessions' `directories`: what a launch check refuses a hook's program inside.
pub fn union_writable_roots<G: ?Sized>(
    generations: impl IntoIterator<Item = Rc<G>>,
    roots_of: impl Fn(&G) -> Vec<HookRefusedRoot>,
    directories: &[String],
) -> Vec<HookRefusedRoot> {
    let mut each: Vec<Rc<G>> = Vec::new();
    for generation in generations {
        if !each.iter().any(|known| Rc::ptr_eq(known, &generation)) {
            each.push(generation);
        }
    }
    let mut roots: Vec<HookRefusedRoot> = each.iter().flat_map(|generation| roots_of(generation)).collect();
    roots.extend(directories.iter().enumerate().map(|(i, path)| HookRefusedRoot {
        source: format!("sessions[{i}]"),
        path: path.clone(),
    }));
    roots
}
