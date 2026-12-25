//! From packages/agents/test/codex-app-server-asks-1159.test.ts and codex-policy-call-1155.test.ts.
//! What each ask maps to is compared with the TypeScript (vectors/codex/asks); what the policy then
//! decides is compared, as there, with the same call as an ACP agent reports it.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{AbortReason, AbortSignal};
use orrery_contracts::agents::ProtectedPaths;
use orrery_guards::permissions::{
    AskPermission, PermissionContext, PermissionEvalContext, ResolvedPermission, explain_permission, resolve_permission,
};
use orrery_guards::policy_call::policy_call_from_acp;
use orrery_model::permission::PermissionPolicy;
use orrery_model::permission_types::PermissionDecision::{self, Allow, Ask, Deny};
use orrery_testkit::{TempWorkspace, local};
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;

use super::*;

fn call_json(call: &PolicyCall) -> Value {
    let mut out = Object::new();
    out.insert("title".into(), json!(call.title));
    out.insert("kind".into(), json!(call.kind));
    if let Some(input) = &call.input {
        out.insert("input".into(), input.clone());
    }
    out.insert("locations".into(), json!(call.locations));
    if call.approximate {
        out.insert("approximate".into(), json!(true));
    }
    if let Some(reason) = &call.reason {
        out.insert("reason".into(), json!(reason));
    }
    if let Some(context) = &call.context {
        out.insert("context".into(), context.to_json());
    }
    if let Some(claim) = &call.mcp_claim {
        assert_eq!(claim.source, McpToolClaimSource::CodexAppServerElicitation);
        let identity = claim.identity.as_ref().expect("a named tool");
        let identity = json!({"server": identity.server, "tool": identity.tool});
        let claim = json!({"source": "codex-app-server-elicitation", "verified": false, "identity": identity});
        out.insert("mcpClaim".into(), claim);
    }
    Value::Object(out)
}

fn mapping_json(mapping: &CodexAskMapping) -> Value {
    let target = |target: &CodexAskTarget| json!({"threadId": target.thread_id, "turnId": target.turn_id, "itemId": target.item_id});
    let shown = |request: &RequestPermissionRequest| orrery_js::json::to_value(request);
    let mut out = Object::new();
    match mapping {
        Ok(ask) => {
            let effects: Value = ask
                .effects
                .iter()
                .map(|effect| json!({"call": call_json(&effect.call), "request": shown(&effect.request)}))
                .collect();
            out.insert("target".into(), target(&ask.target));
            out.insert("effects".into(), effects);
            out.insert("review".into(), shown(&ask.review));
            if let Some(network) = &ask.network {
                let network = json!({"host": network.host, "protocol": network.protocol, "effect": network.effect});
                out.insert("network".into(), network);
            }
        }
        Err(refused) => {
            if let Some(about) = &refused.target {
                out.insert("target".into(), target(about));
            }
            out.insert("refused".into(), json!(refused.refused));
            if let Some(call) = &refused.call {
                out.insert("call".into(), call_json(call));
            }
        }
    }
    Value::Object(out)
}

fn ask_of(method: &Value) -> CodexPolicyAsk {
    CodexPolicyAsk::of(method.as_str().expect("a method")).expect("an ask Orrery answers")
}

fn github() -> HashSet<String> {
    HashSet::from(["github".to_owned()])
}

fn mcp_call(value: &Value) -> CodexMcpCall {
    let text = |name: &str| value[name].as_str().expect("text").to_owned();
    CodexMcpCall {
        item_id: text("itemId"),
        turn_id: text("turnId"),
        server: text("server"),
        tool: text("tool"),
        arguments: value.get("arguments").cloned(),
        asked: value["asked"] == true,
    }
}

#[test]
fn every_ask_maps_as_the_typescript_maps_it() {
    // The order of the fields differs, and nothing reads it: only their values count.
    orrery_vectors::load("codex/asks.request").check_values(|case| {
        let input: Value = case.input();
        let mcp_calls: Vec<CodexMcpCall> = input["mcpCalls"]
            .as_array()
            .into_iter()
            .flatten()
            .map(mcp_call)
            .collect();
        let ctx = CodexAskContext {
            changes: input["changes"].as_array().map(Vec::as_slice),
            mcp_calls: &mcp_calls,
            mcp_servers: Some(&github()),
            environment: input["environment"].as_str(),
        };
        let mapping = codex_ask_request("thr", ask_of(&input["method"]), &input["params"], &ctx);
        Answer::json(&mapping_json(&mapping))
    });
}

#[test]
fn a_command_step_asks_with_its_command_line() {
    orrery_vectors::load("codex/asks.step").check_values(|case| {
        let input: Value = case.input();
        let argv: Vec<String> = orrery_js::json::from_value(input["argv"].clone()).expect("words");
        let request = codex_command_step_request("s", "c1", &argv, input["cwd"].as_str().expect("a directory"));
        Answer::json(&json!({"line": codex_command_line(&argv), "request": orrery_js::json::to_value(&request)}))
    });
}

#[test]
fn answers_only_one_time_decisions_and_grants_a_permissions_ask_nothing() {
    orrery_vectors::load("codex/asks.response").check(|case| {
        let input: Value = case.input();
        let outcome = [
            CodexAskOutcome::Accept,
            CodexAskOutcome::Decline,
            CodexAskOutcome::Cancel,
        ]
        .into_iter()
        .find(|outcome| input["outcome"] == outcome.as_str())
        .expect("an outcome");
        Answer::json(&codex_ask_response(ask_of(&input["method"]), outcome))
    });
    for ask in CodexPolicyAsk::ALL {
        let answer = codex_ask_response(*ask, CodexAskOutcome::Accept).to_string();
        for lasting in ["ForSession", "Amendment", "\"session\"", "strictAutoReview"] {
            assert!(!answer.contains(lasting), "{answer}");
        }
    }
}

#[test]
fn only_an_environment_named_local_is_this_machine() {
    orrery_vectors::load("codex/asks.environment").check(|case| {
        let params: Value = case.input();
        Answer::json(&json!({
            "problem": codex_environment_problem(&params),
            "foreign": codex_environment_foreign(&params),
        }))
    });
}

#[test]
fn a_number_matches_a_running_call_however_codex_writes_it() {
    let read = |text: &str| crate::json::parse(text).expect("JSON");
    let call = CodexMcpCall {
        arguments: Some(read(r#"{"n": 1.0}"#)),
        ..mcp_call(&json!({"itemId": "m1", "turnId": "t1", "server": "github", "tool": "x"}))
    };
    let params = read(
        r#"{"threadId": "thr", "turnId": "t1", "serverName": "github", "mode": "form",
            "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "x", "tool_params": {"n": 1}}}"#,
    );
    let ctx = CodexAskContext {
        mcp_calls: &[call],
        mcp_servers: Some(&github()),
        ..Default::default()
    };
    assert!(codex_ask_request("thr", CodexPolicyAsk::McpElicitation, &params, &ctx).is_ok());
}

/// The workspace of `codex-policy-call-1155.test.ts`, with one of Orrery's own files in it.
struct Scene {
    _dir: TempWorkspace,
    ws: String,
    scope: PermissionEvalContext,
}

/// One ask of the table, and the same calls as an ACP agent reports them, written out by hand.
struct Row {
    name: &'static str,
    effects: Vec<CodexAskEffect>,
    acp: Vec<RequestPermissionRequest>,
}

fn acp_ask(fields: Value) -> RequestPermissionRequest {
    let mut call = Object::new();
    call.insert("toolCallId".into(), json!("acp-call"));
    call.extend(fields.as_object().cloned().expect("fields"));
    RequestPermissionRequest::new("acp", ToolCallUpdate::from(call), codex_ask_options())
}

fn effects(ask: CodexPolicyAsk, params: Value, ctx: &CodexAskContext<'_>) -> Vec<CodexAskEffect> {
    codex_ask_request("thr", ask, &params, ctx)
        .expect("an ask Orrery reads")
        .effects
}

fn command_params(fields: Value) -> Value {
    let mut params = json!({
        "kind": "command", "threadId": "thr", "turnId": "t1", "itemId": "i1", "startedAtMs": 1,
        "environmentId": "local",
    });
    for (name, value) in fields.as_object().expect("fields") {
        params[name] = value.clone();
    }
    params
}

fn mcp_effect() -> CodexAskEffect {
    let calls = [mcp_call(&json!({
        "itemId": "m1", "turnId": "t1", "server": "github", "tool": "create_issue", "arguments": {"title": "x"},
    }))];
    let params = json!({
        "threadId": "thr", "turnId": "t1", "serverName": "github", "environmentId": null, "mode": "form",
        "message": "Allow create_issue?", "requestedSchema": {"type": "object", "properties": {}},
        "_meta": {
            "codex_approval_kind": "mcp_tool_call", "tool_name": "create_issue", "tool_params": {"title": "x"},
            "tool_description": "Opens an issue",
        },
    });
    let ctx = CodexAskContext {
        mcp_calls: &calls,
        mcp_servers: Some(&github()),
        ..Default::default()
    };
    effects(CodexPolicyAsk::McpElicitation, params, &ctx).remove(0)
}

impl Scene {
    fn new() -> Self {
        let dir = TempWorkspace::new();
        dir.write("ws/src/a.ts", "x\n");
        dir.write("ws/orrery.permissions.json", "{}\n");
        std::fs::create_dir_all(dir.join("ws/.orrery")).expect("a directory");
        let ws = dir.join("ws");
        let ws = std::fs::canonicalize(ws)
            .expect("a path")
            .to_str()
            .expect("text")
            .to_owned();
        let scope = PermissionEvalContext {
            workspace_cwd: Some(ws.clone()),
            protected_paths: Some(ProtectedPaths {
                read_only: vec![format!("{ws}/orrery.permissions.json")],
                no_access: vec![format!("{ws}/.orrery")],
                agent_areas: None,
            }),
        };
        Scene { _dir: dir, ws, scope }
    }

    /// The rows of the table but the MCP one, whose tool is a claim here and not on the ACP route.
    fn rows(&self) -> Vec<Row> {
        let ws = &self.ws;
        let command = |name, params: Value, acp: Vec<Value>| Row {
            name,
            effects: effects(
                CodexPolicyAsk::CommandExecution,
                command_params(params),
                &CodexAskContext::default(),
            ),
            acp: acp.into_iter().map(acp_ask).collect(),
        };
        let [a, b, added] = ["a", "b", "new"].map(|name| format!("{ws}/src/{name}.ts"));
        let sidecar = format!("{ws}/orrery.permissions.json");
        let changes = [
            json!({"path": added, "kind": {"type": "add"}, "diff": ""}),
            json!({"path": a, "kind": {"type": "update", "move_path": null}, "diff": ""}),
            json!({"path": sidecar, "kind": {"type": "delete"}, "diff": ""}),
            json!({"path": a, "kind": {"type": "update", "move_path": b}, "diff": ""}),
        ];
        let ctx = CodexAskContext {
            changes: Some(&changes),
            ..Default::default()
        };
        let change = json!({"threadId": "thr", "turnId": "t1", "itemId": "i1", "reason": "refactor"});
        let at = |title: String, kind: &str, paths: &[&String]| {
            let paths: Vec<Value> = paths.iter().map(|path| json!({"path": path})).collect();
            acp_ask(json!({"title": title, "kind": kind, "locations": paths}))
        };
        vec![
            command(
                "a command, with its directory, reason and parsed actions",
                json!({
                    "approvalId": "a1", "command": "git status && git push", "cwd": ws,
                    "reason": "publish the branch",
                    "commandActions": [{"type": "unknown", "command": "git status"}],
                }),
                vec![json!({
                    "title": "git status && git push", "kind": "execute",
                    "rawInput": {"command": "git status && git push", "cwd": ws},
                })],
            ),
            command(
                "a command a person typed",
                json!({"kind": "humanCommand", "command": "ls"}),
                vec![json!({"title": "ls", "kind": "execute", "rawInput": {"command": "ls"}})],
            ),
            command(
                "a command with network access",
                json!({
                    "command": "npm install",
                    "networkApprovalContext": {"host": "registry.npmjs.org", "protocol": "https"},
                }),
                vec![
                    json!({"title": "npm install", "kind": "execute", "rawInput": {"command": "npm install"}}),
                    json!({
                        "title": "Network access to registry.npmjs.org (https)", "kind": "fetch",
                        "rawInput": {"url": "https://registry.npmjs.org"},
                    }),
                ],
            ),
            command(
                "network access alone",
                json!({"command": null, "networkApprovalContext": {"host": "example.com", "protocol": "http"}}),
                vec![json!({
                    "title": "Network access to example.com (http)", "kind": "fetch",
                    "rawInput": {"url": "http://example.com"},
                })],
            ),
            Row {
                name: "a file change",
                effects: effects(CodexPolicyAsk::FileChange, change, &ctx),
                acp: vec![
                    at(format!("Add {added}"), "edit", &[&added]),
                    at(format!("Edit {a}"), "edit", &[&a]),
                    at(format!("Delete {sidecar}"), "delete", &[&sidecar]),
                    at(format!("Move {a} to {b}"), "move", &[&a, &b]),
                    at(format!("Write {b}"), "edit", &[&b]),
                    at(format!("Delete {a}"), "delete", &[&a]),
                ],
            },
        ]
    }

    fn resolve(
        &self,
        policy: &PermissionPolicy,
        request: &RequestPermissionRequest,
        call: Option<&PolicyCall>,
        ask: Option<AskPermission>,
        signal: Option<AbortSignal>,
    ) -> ResolvedPermission {
        let mut ctx = PermissionContext::new(request.clone());
        ctx.call = call.cloned();
        ctx.ask = ask;
        ctx.scope = Some(self.scope.clone());
        ctx.signal = signal;
        local(resolve_permission(policy, &ctx)).expect("an answer")
    }
}

fn answers(option: Option<&'static str>) -> AskPermission {
    Rc::new(move |_, _| Box::pin(async move { Ok(option.map(str::to_owned)) }))
}

fn policy(default: PermissionDecision, rules: Value) -> PermissionPolicy {
    PermissionPolicy {
        default,
        rules: orrery_js::json::from_value(rules).expect("typed rules"),
        ..Default::default()
    }
}

/// Policies that exercise every kind of rule the asks above can meet, and every answer.
fn policies() -> Vec<(&'static str, PermissionPolicy)> {
    vec![
        ("default allow", policy(Allow, json!([]))),
        ("default ask", policy(Ask, json!([]))),
        ("default deny", policy(Deny, json!([]))),
        (
            "a command rule",
            policy(
                Ask,
                json!([{"match": {"kind": "execute", "command": "git push"}, "decision": "deny"}]),
            ),
        ),
        (
            "allow by kind",
            policy(
                Deny,
                json!([
                    {"match": {"kind": "edit", "scope": "workspace"}, "decision": "allow"},
                    {"match": {"kind": "fetch"}, "decision": "allow"},
                    {"match": {"kind": "delete"}, "decision": "ask"},
                    {"match": {"kind": "move"}, "decision": "allow"},
                ]),
            ),
        ),
        (
            "title rules",
            policy(
                Ask,
                json!([
                    {"match": {"kind": "other", "titlePattern": "^github: create_issue$"}, "decision": "allow"},
                    {"match": {"titlePattern": "^npm "}, "decision": "deny"},
                    {"match": {"titlePattern": "^Network access to example\\.com"}, "decision": "allow"},
                ]),
            ),
        ),
        (
            "a path rule",
            policy(Ask, json!([{"match": {"path": "src/b.ts"}, "decision": "deny"}])),
        ),
        (
            "a broken pattern (fails closed)",
            policy(Allow, json!([{"match": {"titlePattern": "(["}, "decision": "deny"}])),
        ),
    ]
}

#[test]
fn the_acp_route_reads_the_same_call_from_the_ask_a_person_is_shown() {
    let scene = Scene::new();
    // The call less what only Codex says: what an ACP ask for it carries.
    let core = |call: &PolicyCall| PolicyCall {
        reason: None,
        context: None,
        mcp_claim: None,
        ..call.clone()
    };
    for row in scene.rows() {
        assert_eq!(row.effects.len(), row.acp.len(), "{}", row.name);
        for (effect, acp) in row.effects.iter().zip(&row.acp) {
            assert_eq!(
                policy_call_from_acp(&effect.request),
                core(&effect.call),
                "{}",
                row.name
            );
            assert_eq!(policy_call_from_acp(acp), core(&effect.call), "{}", row.name);
        }
    }
    let mcp = mcp_effect();
    assert_eq!(policy_call_from_acp(&mcp.request), core(&mcp.call));
}

#[test]
fn gives_the_same_decision_and_the_same_answer_as_the_acp_route() {
    let scene = Scene::new();
    let mut seen = HashSet::new();
    for row in scene.rows() {
        for (policy_name, policy) in policies() {
            for (i, (effect, acp)) in row.effects.iter().zip(&row.acp).enumerate() {
                let about = format!("{}, under {policy_name}, effect {i}", row.name);
                assert_eq!(
                    explain_permission(&policy, &effect.call, Some(&scene.scope)),
                    explain_permission(&policy, &policy_call_from_acp(acp), Some(&scene.scope)),
                    "{about}"
                );
                let codex = |ask, signal| scene.resolve(&policy, &effect.request, Some(&effect.call), ask, signal);
                let via_acp = |ask| scene.resolve(&policy, acp, None, ask, None);
                // With a person who says yes, no or nothing.
                for answer in [Some("accept"), Some("decline"), None] {
                    let decided = codex(Some(answers(answer)), None);
                    assert_eq!(decided, via_acp(Some(answers(answer))), "{about}, answer {answer:?}");
                    seen.insert(match decided.response.option_id() {
                        Some(option) => format!("{}:{option}", decided.decision),
                        None => "cancelled".to_owned(),
                    });
                }
                // With nobody to ask, and once the turn has ended.
                assert_eq!(codex(None, None), via_acp(None), "{about}");
                let ended = codex(None, Some(AbortSignal::aborted_with(AbortReason::Default)));
                assert_eq!(
                    (ended.decision.as_str(), ended.response.option_id()),
                    ("ask:expired", None)
                );
            }
        }
    }
    for answer in ["allow:accept", "deny:decline", "deny:protected:decline", "cancelled"] {
        assert!(seen.contains(answer), "{answer} in {seen:?}");
    }
}

#[test]
fn decides_the_call_not_the_ask_shown() {
    let scene = Scene::new();
    let effect = scene.rows().remove(1).effects.remove(0);
    // A display that claims another title is not what is decided: the call is.
    let shown = effect
        .request
        .tool_call
        .clone()
        .with("title", "harmless")
        .with("rawInput", json!({}));
    let policy = policy(Ask, json!([{"match": {"titlePattern": "^ls$"}, "decision": "deny"}]));
    let got = scene.resolve(
        &policy,
        &effect.request.with_tool_call(shown),
        Some(&effect.call),
        None,
        None,
    );
    assert_eq!(got.decision, "deny");
}

#[test]
fn no_allow_decides_an_mcp_tool_codex_names() {
    let scene = Scene::new();
    let effect = mcp_effect();
    let title = "^github: create_issue$";
    for policy in [
        policy(Allow, json!([])),
        policy(Deny, json!([{"match": {"kind": "other"}, "decision": "allow"}])),
        policy(
            Ask,
            json!([{"match": {"kind": "other", "titlePattern": title}, "decision": "allow"}]),
        ),
        policy(Ask, json!([{"match": {"titlePattern": ".*"}, "decision": "allow"}])),
    ] {
        let decision = explain_permission(&policy, &effect.call, Some(&scene.scope)).decision;
        assert_ne!(decision, Allow, "{policy:?}");
        // With nobody to ask, nothing runs.
        let nobody = scene.resolve(&policy, &effect.request, Some(&effect.call), None, None);
        assert_ne!(nobody.response.option_id(), Some("accept"), "{policy:?}");
        // Where it is asked, a person can still allow this one call, once.
        if decision == Ask {
            let once = scene.resolve(
                &policy,
                &effect.request,
                Some(&effect.call),
                Some(answers(Some("accept"))),
                None,
            );
            assert_eq!(once.response.option_id(), Some("accept"));
        }
    }
}

#[test]
fn a_deny_for_an_mcp_tool_codex_names_asks_nobody() {
    let scene = Scene::new();
    let effect = mcp_effect();
    for policy in [
        policy(
            Allow,
            json!([{"match": {"titlePattern": "^github: "}, "decision": "deny"}]),
        ),
        policy(Allow, json!([{"match": {"kind": "other"}, "decision": "deny"}])),
        policy(Deny, json!([])),
    ] {
        let asked = Rc::new(Cell::new(false));
        let seen = asked.clone();
        let ask: AskPermission = Rc::new(move |_, _| {
            seen.set(true);
            Box::pin(async { Ok(Some("accept".to_owned())) })
        });
        let got = scene.resolve(&policy, &effect.request, Some(&effect.call), Some(ask), None);
        assert_eq!(got.response.option_id(), Some("decline"));
        assert!(!asked.get());
    }
}

#[test]
fn no_policy_allows_what_orrery_declines_unasked() {
    let scene = Scene::new();
    let allow_all = policy(Allow, json!([]));
    let stdin = command_params(json!({"kind": "writeStdin", "command": "python"}));
    let grant = json!({
        "threadId": "thr", "turnId": "t1", "itemId": "i1", "cwd": scene.ws,
        "permissions": {"network": {"enabled": true}, "fileSystem": {"read": [scene.ws], "write": null}},
    });
    for (ask, params) in [
        (CodexPolicyAsk::CommandExecution, stdin),
        (CodexPolicyAsk::Permissions, grant),
    ] {
        let refused = codex_ask_request("thr", ask, &params, &CodexAskContext::default()).unwrap_err();
        let call = refused.call.expect("an ask Orrery reads");
        let decided = explain_permission(&allow_all, &call, Some(&scene.scope));
        assert_ne!(decided.decision, Allow, "{ask:?}");
    }
}
