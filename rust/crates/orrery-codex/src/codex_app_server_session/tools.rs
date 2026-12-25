//! What Orrery's own tools (#1173) see of the session.

use std::rc::Rc;

use orrery_guards::judged_lane::Redact;
use orrery_model::secrets::redact_secret_text;

use crate::codex_app_server_orrery_tools::{CodexLiveTurn, CodexOrreryToolsOptions, CodexOrreryTurn};

use super::state::{ActiveTurn, Connection, Session};

impl Session {
    /// Replaces the session's secret values, as they are when it is called, in a text.
    pub fn redact(&self) -> Redact {
        let values = self.setup.values.clone();
        Rc::new(move |text| redact_secret_text(text, &values.borrow()))
    }

    /// The live turn on `c` when it is the one named.
    async fn tool_turn(self: Rc<Self>, c: Rc<Connection>, turn_id: String) -> Option<CodexOrreryTurn> {
        let turn: Rc<ActiveTurn> = self.active().filter(|turn| self.is_live(&c) && !turn.review)?;
        // A call can come before turn/start has answered with the turn's id.
        if turn.known_turn_id().await.as_deref() != Some(&turn_id) || !self.turn_is_live(&c, &turn) {
            return None;
        }
        Some(CodexOrreryTurn {
            id: turn_id,
            signal: turn.asks.signal(),
            deliverables: turn.deliverables.clone(),
            live: Rc::new(move || self.turn_is_live(&c, &turn)),
        })
    }

    /// What Orrery's own tools see of the session on connection `c`: its thread, the live turn a call
    /// names (bound to that connection), the policy as every ask reads it, and the person who
    /// answers. `None` without `orrery_tools`.
    pub fn orrery_tools(self: &Rc<Self>, c: &Rc<Connection>) -> Option<CodexOrreryToolsOptions> {
        let (setup, opts) = (&self.setup, self.opts());
        let offered = opts.orrery_tools.as_ref()?;
        let live_turn: CodexLiveTurn = {
            let (session, c) = (self.clone(), c.clone());
            Rc::new(move |turn_id| Box::pin(session.clone().tool_turn(c.clone(), turn_id.to_owned())))
        };
        let (thread, failing, emitting) = (self.clone(), self.clone(), self.clone());
        Some(CodexOrreryToolsOptions {
            session_id: setup.id.clone(),
            thread_id: Rc::new(move || thread.thread_id()),
            live_turn,
            roots: vec![opts.cwd.clone()],
            protected_paths: opts.policy_protected_paths.clone(),
            host: opts.host.clone(),
            policy: setup.policy_for_ask.clone(),
            scope: setup.eval_scope.clone(),
            ask_permission: opts.ask_permission.clone(),
            judge_read: setup.lanes.read.clone(),
            on_ask_failed: Some(Rc::new(move |turn_id, error| {
                if let Some(turn) = failing.active().filter(|turn| turn.is_turn(turn_id)) {
                    // A host that cannot hold or record the ask fails the turn, as on the ACP route.
                    failing.ask_failed(&turn, error);
                }
            })),
            read: opts.record_fs_operation.clone().filter(|_| offered.read),
            // Answered only where this session declared them (#376): the same fact as
            // `served_local_mcp_servers`, so a resumed or forked thread, whose retained tools Orrery
            // cannot verify, has its peer tool calls refused and receives at checkpoints only.
            peers: offered.peers.clone().filter(|_| self.peer_tools_declared.get()),
            // Unlike a peer's, a memory call depends on nothing the thread holds: answered wherever offered.
            memory: offered.memory.clone(),
            on_permission: opts.on_permission.clone(),
            emit: Rc::new(move |update| emitting.emit(update)),
            logger: setup.logger.clone(),
        })
    }
}
