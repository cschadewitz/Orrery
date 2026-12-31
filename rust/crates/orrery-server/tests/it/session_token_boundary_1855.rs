//! `packages/daemon/test/session-token-boundary-1855.test.ts`: what a session token that leaked out of
//! the agent's process can and cannot do (#1855, docs/peer-collaboration.md "The stdio shim's
//! credential boundary"). Here is the case that needs the real `peers` toolset, whose arguments could
//! name somebody else. What the endpoint refuses, by peer, path, proxy and socket, is in
//! `session_rpc.rs`; what the audit log keeps of a token is in orrery-auth (`session_tokens.rs`).
//! Synthetic tokens and ids only.

use std::rc::Rc;

use orrery_auth::session_tokens::{SessionTokenStore, SessionToolsets};
use orrery_base::{AbortSignal, Json, json};
use orrery_core::peers::peer_run_scope_id;
use orrery_guards::peer_tools::PeerToolBinding;
use orrery_js::json::{stringify, to_value};
use orrery_model::PeerAction;
use orrery_peers::{PeerLifecycleEvent, PeerLifecycleKind};
use orrery_protocol::generated::peers::PEERS_TOOL_CALL_METHOD;
use orrery_protocol::session_tools::SessionToolsetName;
use orrery_server::SessionRpcOptions;
use orrery_server::session_rpc::session_rpc;
use orrery_testkit::assert_includes;
use orrery_ui::peers_toolset::peer_token_lifecycle;
use pretty_assertions::assert_eq;

use crate::session_tokens_1855::{Recording, issue, toolset};
use crate::support::{request, run};

const ROOT: &str = "run_ROOT";
const ALICE: &str = "ppt_0000000000000000000000000A";
const BOB: &str = "ppt_0000000000000000000000000B";

fn seat(participant_id: &str, generation: i64, step: &str) -> PeerToolBinding {
    PeerToolBinding {
        scope_id: peer_run_scope_id(ROOT),
        participant_id: participant_id.to_owned(),
        generation,
        run_id: ROOT.to_owned(),
        step_run_id: step.to_owned(),
        delegation_id: step.to_owned(),
    }
}

#[test]
fn binds_every_call_to_the_tokens_own_participant_whatever_the_arguments_name() {
    run(async {
        let (alice, bob) = (seat(ALICE, 1, "step_a"), seat(BOB, 3, "step_b"));
        let tokens = Rc::new(SessionTokenStore::default());
        let handlers = Rc::<Recording>::default();
        let peers = toolset(&handlers, |_| Some("turn".to_owned()));
        let options = SessionRpcOptions {
            tokens: tokens.clone(),
            toolsets: SessionToolsets::from([(SessionToolsetName::Peers, peers)]),
            audit: None,
        };
        let both = [PeerAction::Send, PeerAction::Receive];
        let (a, b) = (issue(&tokens, &alice, &both).secret, issue(&tokens, &bob, &both).secret);
        let call = async |secret: &str, tool: &str, arguments: Json| {
            let params = json!({ "tool": tool, "callId": "c", "arguments": arguments });
            let body = stringify(&request(1, PEERS_TOOL_CALL_METHOD, params));
            let answer = session_rpc(Some(secret), &body, &options, &AbortSignal::never()).await;
            (answer.status, to_value(&answer.body))
        };
        let taken = json!({ "ok": true, "result": { "isError": false } });
        // Alice's token reads Alice's inbox and sends as Alice; an argument naming Bob as the sender or
        // the reader is not one the tools take.
        assert_includes(&call(&a, "inbox_read", json!({})).await.1, taken.clone());
        let message = json!({ "to": [BOB], "body": "hi" });
        assert_includes(&call(&a, "peer_send", message).await.1, taken.clone());
        for forged in [
            ("inbox_read", json!({ "participant": BOB })),
            ("peer_send", json!({ "to": [BOB], "body": "hi", "from": BOB })),
        ] {
            let refused = call(&a, forged.0, forged.1).await.1;
            assert_includes(&refused, json!({ "ok": true, "result": { "isError": true } }));
        }
        assert_includes(&call(&b, "inbox_read", json!({})).await.1, taken);
        let ran_as: Vec<_> = (handlers.calls.borrow().iter())
            .map(|(tool, context)| (*tool, context.binding.clone().unwrap()))
            .collect();
        assert_eq!(
            ran_as,
            [("inbox_read", alice.clone()), ("peer_send", alice), ("inbox_read", bob)]
        );

        // Splicing one token's id with another's secret, or swapping the ids, verifies as neither.
        let part = |secret: &str, index| secret.split('.').nth(index).unwrap().to_owned();
        for (id, hidden) in [(&a, &b), (&b, &a)] {
            let spliced = format!("{}.{}.{}", part(&a, 0), part(id, 1), part(hidden, 2));
            let (status, body) = call(&spliced, "inbox_read", json!({})).await;
            assert_eq!((status, &body["error"]["code"]), (401, &json!("AUTH_INVALID")));
        }
        // One participant's close ends its own tokens only.
        peer_token_lifecycle(tokens.clone())(&PeerLifecycleEvent {
            kind: PeerLifecycleKind::Closed,
            scope_id: peer_run_scope_id(ROOT),
            participant_id: ALICE.to_owned(),
            generation: 1,
        });
        assert_eq!(call(&a, "inbox_read", json!({})).await.0, 401);
        assert_eq!(call(&b, "inbox_read", json!({})).await.0, 200);
        assert_eq!(handlers.calls.borrow().len(), 4);
    });
}
