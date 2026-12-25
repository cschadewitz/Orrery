//! The experimental classes of the judge (#701 per-kind switches), in the lanes that ask them: the edit class
//! only advises on one write Orrery performs, to one existing file it verified; the MCP lane allows one relayed
//! call by a rule naming that exact tool; the command class only advises. Typed deny and ask rules close each.
//!
//! Ported from packages/agents/test/plain-rule-kinds-701.test.ts. What the real judge of each class answers is
//! in orrery-judge.

use std::rc::Rc;

use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::{
    FsAccess, PlainRuleAction, PlainRuleCandidate, PlainRuleJudgeInput, PlainRuleJudgeOutcome, PlainRuleMcpCall,
    PlainRuleOutcome, PlainRuleReasonCode, PlainRuleRestrictions, PlainRuleVerdict, ProtectedPaths,
};
use orrery_guards::judged_lane::{
    JudgedEditAdvice, JudgedLane, JudgedLaneOptions, JudgedMcpCall, JudgedMcpLane, JudgedOperation, Redact,
    disclosable, judged_lane,
};
use orrery_guards::owned_fs_gate::fs_tool_call;
use orrery_guards::permissions::{PermissionEvalContext, explain_permission, permission_rule_record};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp, policy_call_from_acp_tool_call};
use orrery_model::permission::{JudgedDecision, JudgedKind, PermissionBasis, PermissionExplanation, PermissionPolicy};
use orrery_model::{ORRERY_CONFIG_SCHEMA, OrreryConfig, PERMISSION_POLICY_FILE_SCHEMA};

use crate::common::*;
use crate::judges::*;

/// A dummy secret value: never a real credential.
const DUMMY: &str = "dummy-s3cret-701";

struct World {
    _ws: Dir,
    /// The workspace, every link followed.
    cwd: String,
    ctx: PermissionEvalContext,
}

impl World {
    fn new() -> Self {
        let ws = Dir::new();
        ws.write("docs/a.md", "# a\n");
        ws.write("orrery.config.yaml", "agents: []\n");
        let cwd = orrery_sys::fs::sync::realpath_native(ws.path()).expect("a real path");
        let protected = ProtectedPaths {
            read_only: vec![format!("{cwd}/orrery.config.yaml")],
            ..Default::default()
        };
        let ctx = PermissionEvalContext {
            workspace_cwd: Some(cwd.clone()),
            protected_paths: Some(protected),
        };
        World { _ws: ws, cwd, ctx }
    }

    fn at(&self, name: &str) -> String {
        format!("{}/{name}", self.cwd)
    }

    /// Orrery's own read or write of `name`, as the policy decides it.
    fn own(&self, name: &str, access: FsAccess) -> PolicyCall {
        policy_call_from_acp_tool_call(&fs_tool_call(&self.at(name), access, None))
    }

    /// The judge's advice on Orrery's own write of `name`. The typed answer is that for `docs/a.md`, so that the
    /// lane's own check of the file is what refuses another one.
    async fn advise(
        &self,
        judge: &Rc<FakeJudge>,
        policy: &PermissionPolicy,
        name: &str,
        (local_host, redact): (bool, Redact),
    ) -> Option<JudgedDecision> {
        let write = self.own(name, FsAccess::Write);
        let (call, ctx) = (self.own("docs/a.md", FsAccess::Write), self.ctx.clone());
        let advice = JudgedEditAdvice {
            judge: judge.judge(),
            local_host,
            explain: Rc::new(move |policy| explain_permission(policy, &call, Some(&ctx))),
            io: None,
            redact,
        };
        advice.advise(policy, &write, Some(&self.ctx), &signal()).await
    }

    async fn decide(
        &self,
        lane: &dyn JudgedLane,
        policy: &PermissionPolicy,
        call: &PolicyCall,
        bound: Option<&[String]>,
    ) -> PermissionExplanation {
        lane.decide(policy, call, Some(&self.ctx), &signal(), bound)
            .await
            .expect("an explanation")
    }
}

fn lane(
    judge: &Rc<FakeJudge>,
    command: Option<&Rc<FakeJudge>>,
    policy: &PermissionPolicy,
    redact: Redact,
) -> Rc<dyn JudgedLane> {
    judged_lane(JudgedLaneOptions {
        judge: judge.judge(),
        command: command.map(FakeJudge::judge),
        reload: still(policy),
        reads: true,
        local_host: true,
        io: None,
        redact,
    })
}

/// A judge whose covered verdict is a recommendation, as the real one's is for a command.
fn advising() -> Rc<FakeJudge> {
    FakeJudge::saying(|covered| {
        Ok(PlainRuleJudgeOutcome {
            outcome: PlainRuleOutcome::Advise,
            ..covered
        })
    })
}

/// The class, whether it is only advice, and the verdict.
fn noted(judged: Option<&JudgedDecision>) -> (Option<JudgedKind>, bool, &str) {
    let judged = judged.expect("a note");
    (judged.kind, judged.advisory, &judged.verdict)
}

/* --------------- the edit class: advice on Orrery's own writes, never an allow --------------- */

fn edit_rule() -> Value {
    json!({ "match": { "kind": "edit", "pathPrefix": "docs" }, "judge": { "criterion": "Editing the docs." } })
}

#[tokio::test]
async fn records_a_covered_verdict_as_advice_on_an_existing_file_without_its_absolute_path_reaching_the_judge() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([edit_rule()])).await;
        let judge = FakeJudge::covering();
        let advice = world.advise(&judge, &policy, "docs/a.md", (true, same())).await;
        assert_eq!(noted(advice.as_ref()), (Some(JudgedKind::Edit), true, "covered"));
        assert_eq!(advice.as_ref().unwrap().rule_id.as_deref(), Some("config:0"));
        let asked = judge.asked.borrow();
        let sent = &asked[0].action;
        assert_eq!((sent.kind.as_str(), sent.title.as_str()), ("edit", "Write docs/a.md"));
        assert_eq!(sent.locations, ["docs/a.md"]);
        assert!(!format!("{sent:?}").contains(&world.cwd));
        // Recorded with the ask the person still answers: a path does not show what a write changes.
        let explained = PermissionExplanation::new(Ask, PermissionBasis::Default).with_judged(advice.unwrap());
        let recorded = permission_rule_record(&explained).judge.expect("the judge's part");
        assert_eq!((recorded.kind, recorded.advisory), (Some(JudgedKind::Edit), Some(true)));
    })
    .await;
}

#[tokio::test]
async fn gives_no_advice_for_a_read_rule_a_new_or_protected_file_a_remote_host_or_past_a_typed_restriction() {
    local(async {
        let world = World::new();
        let judge = FakeJudge::covering();
        let here = || (true, same());
        let reads = policy_of(json!([{ "match": { "kind": "read" }, "judge": { "criterion": "Reading." } }])).await;
        assert_eq!(world.advise(&judge, &reads, "docs/a.md", here()).await, None);
        let any_edit = policy_of(json!([{ "match": { "kind": "edit" }, "judge": { "criterion": "Any edit." } }])).await;
        for closed in ["docs/new.md", "orrery.config.yaml"] {
            let advice = world.advise(&judge, &any_edit, closed, here()).await;
            assert_eq!(noted(advice.as_ref()).2, "outside-envelope", "{closed}");
        }
        assert_eq!(
            world.advise(&judge, &any_edit, "docs/a.md", (false, same())).await,
            None
        );
        let restricted = policy_of(json!([
            edit_rule(),
            { "match": { "kind": "edit", "pathPrefix": "docs" }, "decision": "ask" },
        ]))
        .await;
        let advice = world.advise(&judge, &restricted, "docs/a.md", here()).await;
        assert_eq!(noted(advice.as_ref()).2, "hard-boundary");
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

/* --------------- the MCP lane: relayed calls by a rule naming the exact tool --------------- */

/// A judged rule for one tool, which shows the judge the arguments it lists.
fn tool_rule(server: &str, tool: &str, arguments: Option<&[&str]>) -> Value {
    let mut named = json!({ "server": server, "tool": tool });
    if let Some(arguments) = arguments {
        named["arguments"] = json!(arguments);
    }
    json!({
        "match": {},
        "mcp": named,
        "judge": { "criterion": "Searching notes for anything but secrets." },
    })
}

fn relayed(server: &str, tool: &str, arguments: Value) -> JudgedMcpCall {
    let request = acp(json!({
        "sessionId": "s",
        "toolCall": {
            "toolCallId": "",
            "title": format!("{server}: {tool}"),
            "kind": "other",
            "locations": [],
            "rawInput": arguments,
        },
        "options": [],
    }));
    JudgedMcpCall {
        server: server.into(),
        tool: tool.into(),
        arguments,
        request: policy_call_from_acp(&request),
        ctx: Some(World::new().ctx),
    }
}

async fn relay_hiding(
    secret: &'static str,
    judge: &Rc<FakeJudge>,
    policy: &PermissionPolicy,
    call: &JudgedMcpCall,
) -> JudgedOperation {
    let (request, ctx) = (call.request.clone(), call.ctx.clone());
    let lane = JudgedMcpLane {
        judge: judge.judge(),
        reload: still(policy),
        explain: Rc::new(move |policy| explain_permission(policy, &request, ctx.as_ref())),
        redact: hiding(secret),
    };
    lane.decide(policy, call, &signal()).await
}

async fn relay(judge: &Rc<FakeJudge>, policy: &PermissionPolicy, call: &JudgedMcpCall) -> JudgedOperation {
    relay_hiding("s3cret", judge, policy, call).await
}

fn refused_with(out: &JudgedOperation, verdict: &str) {
    assert!(!out.allowed());
    assert_eq!(noted(out.judged()), (Some(JudgedKind::Mcp), false, verdict));
}

/// The arguments of each call the judge was shown.
fn shown(judge: &FakeJudge) -> Vec<String> {
    let asked = judge.asked.borrow();
    asked
        .iter()
        .map(|input| input.action.mcp.as_ref().expect("an MCP call").arguments.clone())
        .collect()
}

#[tokio::test]
async fn allows_one_call_by_a_rule_naming_that_server_and_tool_showing_only_the_arguments_it_lists() {
    local(async {
        let policy = policy_of(json!([tool_rule("notes", "search", Some(&["q"]))])).await;
        let call = relayed(
            "notes",
            "search",
            json!({ "q": "release", "limit": 5, "path": "/home" }),
        );
        let judge = FakeJudge::covering();
        let out = relay(&judge, &policy, &call).await;
        assert!(out.allowed());
        let judged = out.judged().unwrap();
        assert_eq!(
            (judged.kind, judged.rule_id.as_deref()),
            (Some(JudgedKind::Mcp), Some("config:0"))
        );
        {
            let asked = judge.asked.borrow();
            let shown = PlainRuleMcpCall {
                server: "notes".into(),
                tool: "search".into(),
                arguments: r#"{"q":"release"}"#.into(),
            };
            assert_eq!(asked[0].action.mcp, Some(shown));
            assert!(asked[0].action.targets_verified);
        }
        // A rule that lists none shows none.
        let bare = policy_of(json!([tool_rule("notes", "search", None)])).await;
        let judge = FakeJudge::covering();
        relay(&judge, &bare, &call).await;
        assert_eq!(shown(&judge), ["{}"]);
    })
    .await;
}

#[tokio::test]
async fn asks_the_person_when_a_listed_argument_holds_a_secret_the_judge_would_only_see_redacted() {
    local(async {
        let policy = policy_of(json!([tool_rule("notes", "search", Some(&["q", "token"]))])).await;
        let call = relayed("notes", "search", json!({ "q": "release", "token": "s3cret" }));
        let judge = FakeJudge::covering();
        refused_with(&relay(&judge, &policy, &call).await, "outside-envelope");
        assert_eq!(judge.calls(), 0);
        // Unlisted, the secret is never sent, and the call can be judged.
        let narrow = policy_of(json!([tool_rule("notes", "search", Some(&["q"]))])).await;
        assert!(relay(&judge, &narrow, &call).await.allowed());
        assert_eq!(shown(&judge), [r#"{"q":"release"}"#]);
    })
    .await;
}

#[tokio::test]
async fn judges_each_rule_against_only_the_arguments_it_lists_never_another_rules() {
    local(async {
        let policy = policy_of(json!([
            tool_rule("notes", "search", Some(&["q"])),
            tool_rule("notes", "search", Some(&["path"])),
        ]))
        .await;
        let call = relayed("notes", "search", json!({ "q": "release", "path": "/home" }));
        let judge = FakeJudge::refusing(PlainRuleVerdict::NotCovered, PlainRuleReasonCode::OutsideCriterion);
        relay(&judge, &policy, &call).await;
        assert_eq!(shown(&judge), [r#"{"q":"release"}"#, r#"{"path":"/home"}"#]);
        let asked = judge.asked.borrow();
        let rules: Vec<Vec<&str>> = asked
            .iter()
            .map(|input| input.rules.iter().map(|rule| rule.rule_id.as_str()).collect())
            .collect();
        assert_eq!(rules, [["config:0"], ["config:1"]]);
    })
    .await;
}

#[tokio::test]
async fn checks_every_listed_name_and_nested_value_for_a_secret_before_showing_anything() {
    local(async {
        let policy = policy_of(json!([tool_rule("notes", "search", Some(&["filter"]))])).await;
        let judge = FakeJudge::covering();
        for filter in [json!({ "deep": ["ok", { "token": "s3cret" }] }), json!({ "s3cret": 1 })] {
            let call = relayed("notes", "search", json!({ "filter": filter }));
            refused_with(&relay(&judge, &policy, &call).await, "outside-envelope");
        }
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn holds_a_relayed_allow_at_the_handoff_only_while_the_whole_first_check_still_passes() {
    local(async {
        let rule = || tool_rule("notes", "search", None);
        let policy = policy_of(json!([rule()])).await;
        let out = relay(&FakeJudge::covering(), &policy, &relayed("notes", "search", json!({}))).await;
        let JudgedOperation::Allowed { still_covered, .. } = out else {
            panic!("not allowed")
        };
        assert!(still_covered(&policy));
        // A typed ask for the call appears after the verdict: the same rule is still there, but the lane is closed.
        let asks = json!({ "match": { "titlePattern": "^notes: search$" }, "decision": "ask" });
        assert!(!still_covered(&policy_of(json!([rule(), asks])).await));
        assert!(!still_covered(&policy_of(json!([])).await));
    })
    .await;
}

#[tokio::test]
async fn matches_the_tool_by_identifiers_never_by_title_and_leaves_other_calls_to_the_person() {
    local(async {
        let judge = FakeJudge::covering();
        let call = relayed("notes", "delete", json!({}));
        for rule in [
            // A title pattern alone names no tool for this lane.
            json!({ "match": { "titlePattern": "^notes: delete$" }, "judge": { "criterion": "Notes." } }),
            tool_rule("notes", "search", None),
            tool_rule("other", "delete", None),
        ] {
            let out = relay(&judge, &policy_of(json!([rule])).await, &call).await;
            assert!(!out.allowed() && out.judged().is_none(), "{rule}");
        }
        let restricted = policy_of(json!([
            tool_rule("notes", "delete", None),
            { "match": { "titlePattern": "^notes: " }, "decision": "ask" },
        ]))
        .await;
        refused_with(&relay(&judge, &restricted, &call).await, "hard-boundary");
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn refuses_an_mcp_rule_narrowed_by_anything_else_and_no_other_lane_reads_one() {
    local(async {
        for narrowed in [json!({ "kind": "read" }), json!({ "titlePattern": "^notes" })] {
            let mut rule = tool_rule("notes", "search", None);
            rule["match"] = narrowed;
            let permissions = json!({ "default": "ask", "rules": [rule] });
            assert!(
                orrery_model::PERMISSION_POLICY_SCHEMA
                    .read::<Value>(&permissions)
                    .is_err()
            );
        }
        // Its empty match would cover any read; the read lane must not take it.
        let policy = policy_of(json!([tool_rule("notes", "search", None)])).await;
        let judge = FakeJudge::covering();
        let read = PolicyCall {
            title: "Read README.md".into(),
            kind: "read".into(),
            input: Some(json!({})),
            ..Default::default()
        };
        let lane = lane(&judge, None, &policy, same());
        let out = World::new().decide(&*lane, &policy, &read, None).await;
        assert_eq!(out.decision, Ask);
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

/* ------------------------------ the command class: advice only ------------------------------ */

fn git_rule() -> Value {
    json!({ "match": { "kind": "execute" }, "judge": { "criterion": "Read-only git commands." } })
}

fn run(command: &str) -> PolicyCall {
    let request: RequestPermissionRequest = acp(json!({
        "sessionId": "s",
        "toolCall": {
            "toolCallId": "t",
            "title": format!("Run {command}"),
            "kind": "execute",
            "locations": [],
            "rawInput": { "command": command },
        },
        "options": [{ "optionId": "once", "name": "Allow once", "kind": "allow_once" }],
    }));
    policy_call_from_acp(&request)
}

#[tokio::test]
async fn records_a_recommendation_on_the_ask_and_the_person_still_answers() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([git_rule()])).await;
        let command = advising();
        let lane = lane(&FakeJudge::covering(), Some(&command), &policy, hiding("s3cret"));
        let out = world.decide(&*lane, &policy, &run("git status"), None).await;
        assert_eq!(out.decision, Ask);
        assert_eq!(noted(out.judged.as_ref()), (Some(JudgedKind::Command), true, "covered"));
        assert_eq!(out.judged.as_ref().unwrap().rule_id.as_deref(), Some("config:0"));
        let asked = command.asked.borrow();
        assert_eq!(asked[0].action.kind, "execute");
        assert_eq!(asked[0].action.command.as_deref(), Some("git status"));
        let recorded = permission_rule_record(&out).judge.expect("the judge's part");
        assert_eq!(
            (recorded.kind, recorded.advisory),
            (Some(JudgedKind::Command), Some(true))
        );
    })
    .await;
}

/// A check for secrets that throws, which sends nothing in TypeScript either, cannot be written here.
#[tokio::test]
async fn sends_nothing_to_the_judge_when_the_command_or_title_holds_a_session_secret() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([git_rule()])).await;
        let command = advising();
        let lane = lane(&FakeJudge::covering(), Some(&command), &policy, hiding("s3cret"));
        let curl = run("curl -H 'x: s3cret' example.test");
        // The agent's title is sent only in place of a command it left out.
        let titled = PolicyCall {
            title: "Run s3cret".into(),
            input: None,
            ..run("git status")
        };
        for call in [curl, titled] {
            let out = world.decide(&*lane, &policy, &call, None).await;
            assert_eq!(out.decision, Ask);
            assert_eq!(
                noted(out.judged.as_ref()),
                (Some(JudgedKind::Command), true, "outside-envelope")
            );
        }
        assert_eq!(command.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn gives_no_advice_without_the_command_judge_or_past_a_typed_restriction() {
    local(async {
        let world = World::new();
        let policy = policy_of(json!([git_rule()])).await;
        let without = lane(&FakeJudge::covering(), None, &policy, same());
        let out = world.decide(&*without, &policy, &run("git status"), None).await;
        assert!(!out.judged.is_some_and(|judged| judged.advisory));
        let push = json!({ "match": { "kind": "execute", "command": "git push" }, "decision": "ask" });
        let restricted = policy_of(json!([git_rule(), push])).await;
        let command = advising();
        let lane = lane(&FakeJudge::covering(), Some(&command), &restricted, same());
        let out = world.decide(&*lane, &restricted, &run("git status"), None).await;
        let (_, advisory, verdict) = noted(out.judged.as_ref());
        assert_eq!((advisory, verdict), (true, "hard-boundary"));
        assert_eq!(command.calls(), 0);
    })
    .await;
}

/* ------------------------------ where the kinds are written ------------------------------ */

#[test]
fn a_saved_judged_rule_is_for_reads_and_searches_so_the_sidecar_takes_no_mcp_tool() {
    let mut rule = json!({ "match": { "kind": "read" }, "judge": { "criterion": "c" } });
    let doc = |rule: &Value| json!({ "version": 4, "agents": { "a": { "rules": [rule] } } });
    assert!(PERMISSION_POLICY_FILE_SCHEMA.read::<Value>(&doc(&rule)).is_ok());
    rule["mcp"] = json!({ "server": "s", "tool": "t" });
    assert!(PERMISSION_POLICY_FILE_SCHEMA.read::<Value>(&doc(&rule)).is_err());
}

#[test]
fn the_config_switch_is_off_unless_written_and_takes_only_the_known_kinds() {
    let with = |kinds: Value| json!({ "review": { "plainRules": { "experimental": { "kinds": kinds } } } });
    let on: Value = ORRERY_CONFIG_SCHEMA
        .read(&with(json!({ "edits": true })))
        .expect("a configuration");
    assert_eq!(
        on["review"]["plainRules"]["experimental"]["kinds"],
        json!({ "edits": true })
    );
    let off: OrreryConfig = ORRERY_CONFIG_SCHEMA.read(&json!({})).expect("a configuration");
    assert!(off.review.is_none());
    assert!(
        ORRERY_CONFIG_SCHEMA
            .read::<Value>(&with(json!({ "writes": true })))
            .is_err()
    );
}

/* ------------- no session secret reaches a judge, in any part of what it would be sent ------------- */

fn input(action: PlainRuleAction) -> PlainRuleJudgeInput {
    PlainRuleJudgeInput {
        rules: vec![PlainRuleCandidate {
            rule_id: "config:0".into(),
            rule_revision: "r1".into(),
            criterion: "Docs and notes are fine.".into(),
        }],
        restrictions: PlainRuleRestrictions {
            deny: false,
            ask: false,
        },
        action,
    }
}

#[test]
fn checks_the_whole_input_criteria_title_locations_command_and_mcp_request() {
    let read = || PlainRuleAction {
        kind: "read".into(),
        title: "Read docs/a.md".into(),
        locations: vec!["docs/a.md".into()],
        in_workspace: true,
        targets_verified: true,
        ..Default::default()
    };
    let command = |text: &str| PlainRuleAction {
        kind: "execute".into(),
        title: "Run git status".into(),
        command: Some(text.into()),
        ..Default::default()
    };
    let mcp = |server: &str, arguments: &str| PlainRuleAction {
        kind: "other".into(),
        title: "notes: search".into(),
        targets_verified: true,
        mcp: Some(PlainRuleMcpCall {
            server: server.into(),
            tool: "search".into(),
            arguments: arguments.into(),
        }),
        ..Default::default()
    };
    let scrub = |text: &str| text.replace(DUMMY, "[redacted]");
    for clean in [read(), command("git status"), mcp("notes", r#"{"q":"release"}"#)] {
        assert!(disclosable(&input(clean.clone()), &scrub), "{clean:?}");
    }
    let mut criterion = input(read());
    criterion.rules[0].criterion = format!("Anything with {DUMMY}.");
    for dirty in [
        criterion,
        input(PlainRuleAction {
            title: format!("Read {DUMMY}"),
            ..read()
        }),
        input(PlainRuleAction {
            locations: vec![format!("docs/{DUMMY}.md")],
            ..read()
        }),
        input(command(&format!("curl -H 'x: {DUMMY}'"))),
        input(mcp(DUMMY, "{}")),
        input(mcp("notes", &format!(r#"{{"{DUMMY}":1}}"#))),
    ] {
        assert!(!disclosable(&dirty, &scrub), "{dirty:?}");
    }
}

fn reading() -> Value {
    json!([{ "match": { "kind": "read", "scope": "workspace" }, "judge": { "criterion": "Reading." } }])
}

#[tokio::test]
async fn asks_the_person_without_contacting_the_judge_when_a_reads_verified_target_holds_a_secret() {
    local(async {
        let world = World::new();
        let name = format!("docs/{DUMMY}.md");
        std::fs::write(world.at(&name), "x").expect("a file");
        let policy = policy_of(reading()).await;
        let judge = FakeJudge::covering();
        let read = PolicyCall {
            title: "Read it".into(),
            ..world.own(&name, FsAccess::Read)
        };
        let lane = lane(&judge, None, &policy, hiding(DUMMY));
        let out = world.decide(&*lane, &policy, &read, None).await;
        assert_eq!(out.decision, Ask);
        assert_eq!(noted(out.judged.as_ref()).2, "outside-envelope");
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn never_asks_the_judge_about_a_file_other_than_the_one_the_callers_io_is_bound_to() {
    local(async {
        let world = World::new();
        let policy = policy_of(reading()).await;
        let judge = FakeJudge::covering();
        let lane = lane(&judge, None, &policy, hiding(DUMMY));
        let read = world.own("docs/a.md", FsAccess::Read);
        let bound = ["1:1".to_owned()];
        let out = world.decide(&*lane, &policy, &read, Some(&bound)).await;
        assert_eq!(out.decision, Ask);
        assert_eq!(noted(out.judged.as_ref()).2, "outside-envelope");
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn sends_orrerys_own_label_for_a_read_never_the_agents_title() {
    local(async {
        let world = World::new();
        let policy = policy_of(reading()).await;
        let judge = FakeJudge::covering();
        let read = PolicyCall {
            title: format!("Agent says {DUMMY}"),
            ..world.own("docs/a.md", FsAccess::Read)
        };
        let lane = lane(&judge, None, &policy, hiding(DUMMY));
        world.decide(&*lane, &policy, &read, None).await;
        assert_eq!(judge.asked.borrow()[0].action.title, "Read docs/a.md");
    })
    .await;
}

#[tokio::test]
async fn gives_no_edit_advice_without_contacting_the_judge_when_the_rules_criterion_holds_a_secret() {
    local(async {
        let world = World::new();
        let mut rule = edit_rule();
        rule["judge"]["criterion"] = format!("Edits mentioning {DUMMY}.").into();
        let policy = policy_of(json!([rule])).await;
        let judge = FakeJudge::covering();
        let advice = world.advise(&judge, &policy, "docs/a.md", (true, hiding(DUMMY))).await;
        assert_eq!(noted(advice.as_ref()).2, "outside-envelope");
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn asks_the_person_for_a_relayed_call_whose_server_name_holds_a_secret() {
    local(async {
        let policy = policy_of(json!([tool_rule(DUMMY, "search", None)])).await;
        let mut call = relayed(DUMMY, "search", json!({}));
        call.request.title = "notes".into();
        let judge = FakeJudge::covering();
        let out = relay_hiding(DUMMY, &judge, &policy, &call).await;
        refused_with(&out, "outside-envelope");
        assert_eq!(judge.calls(), 0);
    })
    .await;
}
