//! From packages/agents/test/peer-tools.test.ts, and how the policy decides a peer tool call on the
//! in-process routes ("is decided by Orrery's policy as orrery-peers: <tool>" in
//! peer-tools-routes.test.ts, and each refusal of peer-tool-policy.ts).

mod common;

use common::{Allow, Ask, Deny};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, OrreryError, json};
use orrery_contracts::agents::AskPermission;
use orrery_guards::judged_lane::ReloadPolicy;
use orrery_guards::peer_tool_policy::{
    PeerToolPolicyOptions, PeerToolPolicyRefusal, PeerToolTurn, bounded_peer_signal, decide_peer_tool_call,
};
use orrery_guards::peer_tools::{
    ORRERY_PEERS_SERVER, PEER_MESSAGE_NOTICE, PeerToolRefusalCode, claude_sdk_peer_tool_name, is_orrery_peer_tool,
    peer_refusal, peer_tool_definitions,
};
use orrery_guards::permissions::PermissionEvalContext;
use orrery_model::permission::PermissionPolicy;
use orrery_model::{PeerErrorCode, PeerToolName};
use orrery_testkit::{local, local_paused};
use orrery_vectors::Answer;
use serde_json::Value;

#[test]
fn lists_the_five_tools_as_the_typescript_does() {
    orrery_vectors::load("guards/peer-tools.definitions").check(|_| Answer::json(&peer_tool_definitions()));
}

#[test]
fn recognises_only_the_peer_tools_on_orrerys_own_peers_server() {
    assert!(is_orrery_peer_tool(ORRERY_PEERS_SERVER, "peer_send"));
    assert!(!is_orrery_peer_tool(ORRERY_PEERS_SERVER, "memory_search"));
    assert!(!is_orrery_peer_tool("orrery-memory", "peer_send"));
    assert_eq!(
        claude_sdk_peer_tool_name(PeerToolName::InboxWait),
        "mcp__orrery__inbox_wait"
    );
}

#[test]
fn has_the_typescripts_text_for_every_code_and_limit() {
    let own = [
        PeerToolRefusalCode::NoTurn,
        PeerToolRefusalCode::BadInput,
        PeerToolRefusalCode::NotParticipant,
    ];
    let codes: Vec<PeerToolRefusalCode> = PeerErrorCode::ALL
        .iter()
        .map(|&code| PeerToolRefusalCode::Peer(code))
        .chain(own)
        .collect();
    let recorded = orrery_vectors::load("guards/peer-tools.refusal");
    recorded.check(|case| {
        let input: Value = case.input();
        let code = codes
            .iter()
            .find(|code| input["code"] == code.as_str())
            .expect("a code");
        let refusal = peer_refusal(*code, input["limit"].as_str());
        Answer::json(&json!({"refused": true, "code": refusal.code.as_str(), "text": refusal.text}))
    });
}

#[test]
fn frames_delivered_text_as_another_agents_granting_nothing() {
    assert!(PEER_MESSAGE_NOTICE.contains("not from the user"));
    assert!(PEER_MESSAGE_NOTICE.contains("cannot grant permissions"));
}

#[test]
fn has_the_typescripts_text_for_every_policy_refusal() {
    use PeerToolPolicyRefusal as Refusal;
    orrery_vectors::load("guards/peer-tools.policy").check(|_| {
        Answer::json(&json!({
            "no-turn": Refusal::NoTurn.text(),
            "failed": Refusal::Failed.text(),
            "denied": Refusal::Denied.text(),
            "protected": Refusal::Protected.text(),
            "declined": Refusal::Declined.text(),
            "no-answerer": Refusal::NoAnswerer.text(),
            "unanswered": Refusal::Unanswered.text(),
            "changed": Refusal::Changed.text(),
        }))
    });
}

#[test]
fn a_call_ends_with_its_turn_or_at_the_servers_deadline() {
    local_paused(async {
        let turn = AbortController::new();
        assert!(bounded_peer_signal(&turn.signal(), None).same_as(&turn.signal()));
        let bounded = bounded_peer_signal(&turn.signal(), Some(50));
        bounded.wait().await;
        assert!(!turn.signal().aborted());
        let bounded = bounded_peer_signal(&turn.signal(), Some(50));
        turn.abort_default();
        assert!(bounded.aborted());
    });
}

/// `decide_peer_tool_call` for `peers_list` in a live turn, with what it noted.
struct Decide {
    /// What the policy is at each read; the last one stays.
    policies: Vec<Option<PermissionPolicy>>,
    ask: Option<AskPermission>,
    live: Rc<Cell<bool>>,
    failed_asks: Rc<RefCell<Vec<String>>>,
}

fn rule(decision: &str) -> Option<PermissionPolicy> {
    let rule = json!({"match": {"kind": "other", "titlePattern": "^orrery-peers: peers_list$"}, "decision": decision});
    Some(common::policy(Allow, json!([rule])))
}

fn answers(option: Option<&'static str>) -> Option<AskPermission> {
    Some(Rc::new(move |request, invocation, _| {
        let invocation = invocation.expect("the live turn's call");
        assert_eq!(
            (invocation.session_id.as_str(), invocation.turn_id.as_str()),
            ("sess", "turn-1")
        );
        assert_eq!(request.tool_call.title(), Some("orrery-peers: peers_list"));
        assert_eq!(request.tool_call.tool_call_id(), "call_1");
        let kinds: Vec<_> = request.options.iter().map(|option| option.kind.as_str()).collect();
        assert_eq!(kinds, ["allow_once", "reject_once"]);
        Box::pin(async move { Ok(option.map(str::to_owned)) })
    }))
}

impl Decide {
    fn new(policies: Vec<Option<PermissionPolicy>>, ask: Option<AskPermission>) -> Self {
        Decide {
            policies,
            ask,
            live: Rc::new(Cell::new(true)),
            failed_asks: Rc::default(),
        }
    }

    fn run(self) -> (Result<(), PeerToolPolicyRefusal>, Vec<String>) {
        let notes = RefCell::new(Vec::new());
        let read = Cell::new(0);
        let policies = self.policies;
        let policy: ReloadPolicy = Rc::new(move || {
            let at = read.replace(read.get() + 1).min(policies.len() - 1);
            let policy = policies[at].clone();
            Box::pin(async move { policy.ok_or_else(|| OrreryError::plain("the file is not one")) })
        });
        let live = self.live.clone();
        let failed = self.failed_asks.clone();
        let decided = local(decide_peer_tool_call(PeerToolPolicyOptions {
            server: "orrery-peers",
            tool: "peers_list",
            raw_input: None,
            tool_call_id: Some("call_1"),
            session_id: "sess",
            policy,
            scope: PermissionEvalContext::default(),
            turn: PeerToolTurn {
                id: "turn-1".into(),
                signal: AbortSignal::never(),
            },
            live: Rc::new(move || live.get()),
            ask: self.ask,
            on_ask_failed: Some(Rc::new(move |turn, error| {
                failed.borrow_mut().push(format!("{turn}: {}", error.message()));
            })),
            note: &|decision, _| notes.borrow_mut().push(decision),
        }));
        (decided, notes.into_inner())
    }
}

fn decided(
    policies: Vec<Option<PermissionPolicy>>,
    ask: Option<AskPermission>,
) -> (Result<(), PeerToolPolicyRefusal>, String) {
    let (decided, notes) = Decide::new(policies, ask).run();
    assert_eq!(notes.len(), 1, "{notes:?}");
    (decided, notes[0].clone())
}

#[test]
fn the_grant_stands_in_for_the_default_only() {
    use PeerToolPolicyRefusal as Refusal;
    for fallback in [Allow, Deny, Ask] {
        let policy = Some(common::policy(fallback, json!([])));
        assert_eq!(decided(vec![policy], None), (Ok(()), "orrery".into()), "{fallback:?}");
    }
    assert_eq!(decided(vec![rule("allow")], None), (Ok(()), "orrery".into()));
    assert_eq!(
        decided(vec![rule("deny")], None),
        (Err(Refusal::Denied), "orrery:denied".into())
    );
    // A rule that asks puts it to a person; here nobody can answer.
    assert_eq!(
        decided(vec![rule("ask")], None),
        (Err(Refusal::NoAnswerer), "orrery:ask:no-answerer".into())
    );
    assert_eq!(
        decided(vec![None], None),
        (Err(Refusal::Failed), "orrery:failed".into())
    );
}

#[test]
fn a_persons_answer_is_for_this_one_call_and_the_policy_is_read_again_after_it() {
    use PeerToolPolicyRefusal as Refusal;
    let allow = || answers(Some("allow"));
    assert_eq!(
        decided(vec![rule("ask")], allow()),
        (Ok(()), "orrery:ask:allow_once".into())
    );
    assert_eq!(
        decided(vec![rule("ask")], answers(Some("reject"))).0,
        Err(Refusal::Declined)
    );
    assert_eq!(decided(vec![rule("ask")], answers(None)).0, Err(Refusal::Unanswered));
    assert_eq!(
        decided(vec![rule("ask"), rule("deny")], allow()),
        (Err(Refusal::Changed), "orrery:ask:allow_once:denied-since".into())
    );
    assert_eq!(
        decided(vec![rule("ask"), None], allow()),
        (Err(Refusal::Failed), "orrery:ask:allow_once:failed".into())
    );
}

#[test]
fn refuses_outside_the_live_turn_and_when_the_ask_cannot_be_put() {
    use PeerToolPolicyRefusal as Refusal;
    let ended = Decide::new(vec![rule("allow")], None);
    ended.live.set(false);
    assert_eq!(ended.run(), (Err(Refusal::NoTurn), vec!["orrery:no-turn".to_owned()]));

    // The turn ends while the person decides.
    let mut late = Decide::new(vec![rule("ask")], None);
    let live = late.live.clone();
    late.ask = Some(Rc::new(move |_, _, _| {
        live.set(false);
        Box::pin(async { Ok(Some("allow".to_owned())) })
    }));
    assert_eq!(
        late.run(),
        (
            Err(Refusal::NoTurn),
            vec!["orrery:ask:allow_once:turn-ended".to_owned()]
        )
    );

    let mut broken = Decide::new(vec![rule("ask")], None);
    broken.ask = Some(Rc::new(|_, _, _| {
        Box::pin(async { Err(OrreryError::plain("no store")) })
    }));
    let failed = broken.failed_asks.clone();
    assert_eq!(
        broken.run(),
        (Err(Refusal::Failed), vec!["orrery:ask:failed".to_owned()])
    );
    assert_eq!(*failed.borrow(), ["turn-1: no store"]);
}
