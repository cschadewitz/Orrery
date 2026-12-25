//! The judge's MCP class on the Claude Agent SDK route (#1149): advice on a call to a tool on one of Orrery's
//! own in-process servers, keyed on the server's source as Claude reports it (`sdk`, only the host registers
//! one) and on the names Orrery registered, never on a name alone. It never allows: a person still decides.
//! From packages/agents/test/claude-sdk-judge-mcp-1149.test.ts.

use std::rc::Rc;

use orrery_base::json;
use orrery_contracts::agents::JudgePermission;
use orrery_js::json::from_value;
use orrery_model::permission::JudgedKind;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::judging::{FakeJudge, Says, Seen, Turn, prepared};
use crate::mcp::{Relayed, TOUCH_SERVER, local_host, refused, server, server_log};
use crate::stand::{Stand, stand};

fn rule() -> Value {
    let named = json!({ "server": "tools", "tool": "touch" });
    json!({ "match": {}, "mcp": named, "judge": { "criterion": "Touching the tools server." } })
}

struct Setup {
    claude: Relayed,
    seen: Rc<Seen>,
}

/// A session with the server `tools`, whose person refuses whatever is asked. `registered` is the names Orrery
/// says it registered.
fn setup(s: &Stand, rules: Value, judge: Option<JudgePermission>, registered: &str) -> Setup {
    let seen = Rc::new(Seen::default());
    let mut bridge = Rc::new(Turn::default()).bridge(s);
    bridge.permissions = from_value(json!({ "default": "ask", "rules": rules })).unwrap();
    bridge.ask_permission = seen.people(Some("reject"));
    bridge.on_permission = seen.log();
    bridge.judge_permission = prepared();
    bridge.judge_kinds.mcp = judge;
    bridge.mcp_server_names = vec![registered.to_owned()];
    bridge.redact = Some(Rc::new(str::to_owned));
    let tools = server(s, "tools", TOUCH_SERVER, &[]);
    Setup {
        claude: Relayed::new(s, bridge, tools, local_host()),
        seen,
    }
}

impl Setup {
    async fn denied(&self, tool_use: &str, source: &str) {
        let answer = self.claude.asks_of(tool_use, json!({}), source).await;
        assert_eq!(answer["behavior"], "deny", "{source}");
    }
}

#[test]
fn shows_a_covered_call_on_orrerys_own_server_as_advice_only_and_serves_nothing_without_the_person() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Allow);
        let t = setup(s, json!([rule()]), judge.permission(), "tools");
        // Routed to Orrery's own server says nothing of what the tool does: the person is asked, and told what
        // the judge said. They decline here.
        t.denied("toolu_1", "sdk").await;
        assert_eq!(t.seen.asked(), ["tools: touch"]);
        let advice = t.seen.only_advice();
        assert_eq!(
            (advice.kind, &*advice.verdict, advice.advisory),
            (Some(JudgedKind::Mcp), "covered", true)
        );
        refused(t.claude.call(Some("toolu_1"), json!({})).await, "nobody was asked");
        let action = judge.first().action;
        assert_eq!((&*action.kind, &*action.title), ("other", "tools: touch"));
        let call = action.mcp.expect("an MCP call");
        assert_eq!((&*call.server, &*call.tool, &*call.arguments), ("tools", "touch", "{}"));
        let decisions = t.seen.decisions();
        assert!(decisions.contains(&"judged:advisory".to_owned()), "{decisions:?}");
        assert!(!decisions.contains(&"judged".to_owned()), "{decisions:?}");
        assert!(!server_log(s).contains("tools/call"));
        t.claude.relay.close().await;
    });
}

#[test]
fn never_judges_a_server_from_another_source_even_one_with_an_orrery_servers_name() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Allow);
        let t = setup(s, json!([rule()]), judge.permission(), "tools");
        for source in ["project", "user", "plugin", "dynamic"] {
            t.denied(&format!("toolu_{source}"), source).await;
        }
        assert_eq!(t.seen.asked().len(), 4);
        t.claude.relay.close().await;
        // A server Orrery did not register, reported as the host's, is not judged either.
        let other = setup(s, json!([rule()]), judge.permission(), "other");
        other.denied("toolu_x", "sdk").await;
        assert_eq!(judge.calls(), 0);
        assert!(!server_log(s).contains("tools/call"));
        other.claude.relay.close().await;
    });
}

#[test]
fn keeps_the_lane_closed_under_a_typed_ask_rule_and_shows_a_not_covered_verdict_with_the_ask() {
    stand(async |s| {
        let judge = FakeJudge::new(Says::Allow);
        let ask = json!({ "match": { "titlePattern": "^tools: touch$" }, "decision": "ask" });
        let restricted = setup(s, json!([rule(), ask]), judge.permission(), "tools");
        restricted.denied("toolu_1", "sdk").await;
        assert_eq!(judge.calls(), 0);
        let advice = restricted.seen.only_advice();
        assert_eq!(
            (advice.kind, &*advice.verdict),
            (Some(JudgedKind::Mcp), "hard-boundary")
        );
        restricted.claude.relay.close().await;

        let refusing = FakeJudge::new(Says::NoMatch);
        let not_covered = setup(s, json!([rule()]), refusing.permission(), "tools");
        not_covered.denied("toolu_2", "sdk").await;
        let advice = not_covered.seen.only_advice();
        assert_eq!((advice.kind, &*advice.verdict), (Some(JudgedKind::Mcp), "not-covered"));
        not_covered.claude.relay.close().await;
    });
}

#[test]
fn asks_the_person_when_the_mcp_class_is_off() {
    stand(async |s| {
        let t = setup(s, json!([rule()]), None, "tools");
        t.denied("toolu_1", "sdk").await;
        assert_eq!(t.seen.asked(), ["tools: touch"]);
        assert_eq!(t.seen.advice(), [None]);
        t.claude.relay.close().await;
    });
}
