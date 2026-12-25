//! The judge's advice on Claude's ask (#701 per-kind switches, #1146). Advice only: the person still
//! answers, and it is shown with the ask.

use std::rc::Rc;

use orrery_base::node_path::{is_absolute, relative};
use orrery_base::{AbortSignal, Result};
use orrery_contracts::agents::JudgePermission;
use orrery_guards::judged_lane::{
    AdviceAsk, ExplainUnder, JudgedAdvice, JudgedEditAdvice, JudgedLaneOptions, JudgedMcpCall, JudgedMcpLane,
    JudgedNetworkCall, JudgedNetworkLane, JudgedOperation, Redact, judged_lane,
};
use orrery_guards::permissions::explain_permission;
use orrery_guards::policy_call::PolicyCall;
use orrery_js::string::len;
use orrery_model::permission::JudgedAdviceKind;
use orrery_model::permission::{JudgedDecision, JudgedKind, PermissionPolicy};
use serde_json::{Map, Value};
use url::Url;

use super::{ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, mcp_tool_name};
use crate::js::{items_of, text_of};

/// The ask a call was put to Orrery with, as far as the judge's classes look at it.
pub(super) struct Ask<'a> {
    pub tool_input: &'a Value,
    /// The SDK's `canUseTool` context.
    pub context: &'a Value,
    /// The hook saw this very call inside the workspace.
    pub inside: bool,
    /// The hook saw it run outside.
    pub outside: bool,
    pub turn: &'a ClaudeSdkLiveTurn,
}

/// A judge prepared for this session, with what keeps its secrets from being sent.
pub(super) struct Judge {
    pub judge: JudgePermission,
    pub redact: Redact,
}

impl ClaudeSdkPermissionBridge {
    /// The `read` class's judge, which also stands for "a judge was prepared for this session".
    pub(super) fn read_judge(&self) -> Option<Judge> {
        Some(Judge {
            judge: self.o.judge_permission.clone()?,
            redact: self.o.redact.clone()?,
        })
    }

    /// One of the per-kind judges, used only alongside `read_judge`.
    pub(super) fn judge_of(&self, class: &Option<JudgePermission>) -> Option<Judge> {
        let Judge { redact, .. } = self.read_judge()?;
        let judge = class.clone()?;
        Some(Judge { judge, redact })
    }

    /// The typed answer for `call` under a policy.
    fn explain_under(&self, call: &PolicyCall) -> ExplainUnder {
        let (call, scope) = (call.clone(), self.scope.clone());
        Rc::new(move |policy: &PermissionPolicy| explain_permission(policy, &call, Some(&scope)))
    }

    pub(super) async fn advise(
        self: &Rc<Self>,
        loaded: &PermissionPolicy,
        call: &PolicyCall,
        signal: &AbortSignal,
        ask: &Ask<'_>,
    ) -> Result<Option<JudgedDecision>> {
        let Some(judged) = self.read_judge() else {
            return Ok(None);
        };
        let kinds = &self.o.judge_kinds;
        let tool_name = call.tool_name.as_deref().unwrap_or_default();
        // A plan put to a person for approval (#1151): compared with the step's task and deliverables.
        if tool_name == "ExitPlanMode" {
            // A turn whose task holds a protected value (#363) shows the judge nothing of it.
            let step = ask.turn.step.as_deref();
            let judge = self
                .judge_of(&kinds.plan)
                .filter(|_| step.is_none_or(|step| !step.sensitive));
            let (Some(judge), Some(plan)) = (judge, plan_of(Some(tool_name), ask.tool_input)) else {
                return Ok(None);
            };
            let mut evidence = Map::new();
            if let Some(step) = step {
                evidence.insert("task".to_owned(), step.task.as_str().into());
                let required = step.deliverables.iter().filter(|d| d.required).map(|d| {
                    let mut shown = Map::from_iter([("kind".to_owned(), Value::from(d.kind.as_str()))]);
                    if let Some(name) = d.name.as_deref().filter(|name| !name.is_empty()) {
                        shown.insert("name".to_owned(), name.into());
                    }
                    shown.insert("path".to_owned(), shown_path(&self.o.cwd, &d.path).into());
                    Value::Object(shown)
                });
                evidence.insert("deliverables".to_owned(), required.collect());
            }
            evidence.insert("plan".to_owned(), plan.into());
            let title = "Approve a plan before starting work";
            return Ok(judge
                .advise(loaded, JudgedAdviceKind::Plans, title, evidence, signal)
                .await);
        }
        // A call that reaches outside the workspace (#1151): the path Claude was blocked on, or where
        // the call runs, and any directories Claude suggests adding.
        let blocked_path = text_of(ask.context.get("blockedPath"));
        if let Some(judge) = self
            .judge_of(&kinds.outside_path)
            .filter(|_| ask.outside || blocked_path.is_some())
        {
            let directories: Vec<Value> = items_of(ask.context.get("suggestions"))
                .iter()
                .filter(|s| text_of(s.get("type")) == Some("addDirectories"))
                .flat_map(|s| items_of(s.get("directories")))
                .cloned()
                .collect();
            let tool = call.tool_name.as_deref().unwrap_or(&call.title);
            let mut evidence = Map::from_iter([
                ("tool".to_owned(), Value::from(tool)),
                ("kind".to_owned(), call.kind.as_str().into()),
            ]);
            if let Some(path) = blocked_path {
                evidence.insert("blockedPath".to_owned(), path.into());
            }
            if !call.locations.is_empty() {
                evidence.insert("paths".to_owned(), call.locations.clone().into());
            }
            if !directories.is_empty() {
                evidence.insert("addDirectories".to_owned(), directories.into());
            }
            let title = "Reach a path outside the workspace";
            return Ok(judge
                .advise(loaded, JudgedAdviceKind::OutsidePaths, title, evidence, signal)
                .await);
        }
        // A fetch (#1146) or a call to Orrery's own MCP server (#1149): the lane's verdict, shown as
        // advice. A verdict about a host, or about where a call is routed, bounds neither what is sent
        // nor where a redirect leads, nor what the tool does: it never allows on this route.
        let advisory = |operation: Option<JudgedOperation>| {
            let judged = operation.and_then(|operation| operation.judged().cloned());
            Ok(judged.map(|judged| JudgedDecision {
                advisory: true,
                ..judged
            }))
        };
        if ask.inside
            && let Some((host, protocol)) = fetch_target(call)
        {
            return advisory(self.judge_fetch(call, host, protocol, signal).await?);
        }
        if ask.inside
            && let Some((server, tool)) = mcp_tool_name(tool_name)
        {
            return advisory(self.judge_mcp(call, server, tool, ask, signal).await?);
        }
        if call.kind == "execute"
            && let Some(command) = self.judge_of(&kinds.command)
        {
            let lane = judged_lane(JudgedLaneOptions {
                judge: judged.judge,
                command: Some(command.judge),
                // Advice never allows: nothing reloaded after it decides anything.
                reload: self.reload(),
                local_host: self.local_host(),
                redact: judged.redact,
                // Claude carries out what it asks for itself: no read is allowed through this lane.
                reads: false,
                io: None,
            });
            let lane = lane.decide(loaded, call, Some(&self.scope), signal, None).await?;
            return Ok(lane.judged.filter(|judged| judged.kind == Some(JudgedKind::Command)));
        }
        if call.kind == "edit"
            && let Some(edit) = self.judge_of(&kinds.edit)
        {
            let advice = JudgedEditAdvice {
                judge: edit.judge,
                local_host: self.local_host(),
                explain: self.explain_under(call),
                redact: edit.redact,
                io: None,
            };
            return Ok(advice.advise(loaded, call, Some(&self.scope), signal).await);
        }
        Ok(None)
    }

    /// The MCP class (#1149): advice on a call to a tool on one of Orrery's own in-process servers, by
    /// a judged rule naming that server and tool. Asked only when Claude says the server is the host's
    /// (`source: "sdk"`) and its name is one Orrery registered. Advice only: that the call is routed to
    /// Orrery's server says nothing of what the tool does, so a person still decides.
    async fn judge_mcp(
        self: &Rc<Self>,
        call: &PolicyCall,
        server: &str,
        tool: &str,
        ask: &Ask<'_>,
        signal: &AbortSignal,
    ) -> Result<Option<JudgedOperation>> {
        let Some(judge) = self.judge_of(&self.o.judge_kinds.mcp) else {
            return Ok(None);
        };
        let source = ask.context.get("mcpServer");
        let said = |key: &str| text_of(source.and_then(|source| source.get(key)));
        let registered = self.o.mcp_server_names.iter().any(|name| name == server);
        if said("source") != Some("sdk") || said("name") != Some(server) || !registered {
            return Ok(None);
        }
        let lane = JudgedMcpLane {
            judge: judge.judge,
            reload: self.reload(),
            explain: self.explain_under(call),
            redact: judge.redact,
        };
        let asked = JudgedMcpCall {
            server: server.to_owned(),
            tool: tool.to_owned(),
            arguments: ask.tool_input.clone(),
            request: call.clone(),
            ctx: Some(self.scope.clone()),
        };
        Ok(Some(lane.decide(&self.current_policy().await?, &asked, signal).await))
    }

    /// The network class's advice on one call the typed policy asks about only by default (#1146): off
    /// unless the owner turned it on. `None` when the class does not apply to the call; otherwise what
    /// the lane decided. The lane itself closes on any typed deny or ask rule that holds for the call,
    /// and sends nothing holding a session secret.
    async fn judge_fetch(
        self: &Rc<Self>,
        call: &PolicyCall,
        host: String,
        protocol: String,
        signal: &AbortSignal,
    ) -> Result<Option<JudgedOperation>> {
        if !self.local_host() {
            return Ok(None);
        }
        let Some(lane) = self.network_lane(self.explain_under(call)) else {
            return Ok(None);
        };
        let asked = JudgedNetworkCall {
            host,
            protocol,
            request: call.clone(),
            ctx: Some(self.scope.clone()),
        };
        Ok(Some(lane.decide(&self.current_policy().await?, &asked, signal).await))
    }

    pub(super) fn network_lane(self: &Rc<Self>, explain: ExplainUnder) -> Option<JudgedNetworkLane> {
        let judge = self.judge_of(&self.o.judge_kinds.network)?;
        Some(JudgedNetworkLane {
            judge: judge.judge,
            reload: self.reload(),
            explain,
            redact: judge.redact,
        })
    }
}

impl Judge {
    /// Advice on one ask Orrery describes itself.
    pub(super) async fn advise(
        self,
        policy: &PermissionPolicy,
        about: JudgedAdviceKind,
        title: &str,
        evidence: Map<String, Value>,
        signal: &AbortSignal,
    ) -> Option<JudgedDecision> {
        let advice = JudgedAdvice {
            judge: self.judge,
            redact: self.redact,
        };
        let ask = AdviceAsk {
            about,
            title: title.to_owned(),
            evidence,
        };
        advice.advise(policy, &ask, signal).await
    }
}

/// The network class (#1146): Claude's `WebFetch` of one http(s) URL, judged by its host alone.
fn fetch_target(call: &PolicyCall) -> Option<(String, String)> {
    if call.tool_name.as_deref() != Some("WebFetch") || call.kind != "fetch" {
        return None;
    }
    web_fetch_target(call.input.as_ref())
}

/// Where Claude's `WebFetch` goes, as Orrery reads its `url`: the lower-cased host and the scheme, for
/// an absolute http(s) URL only. Anything else (no URL, another scheme, no host, a URL that does not
/// parse) is `None`, and no judge is asked about it.
pub fn web_fetch_target(input: Option<&Value>) -> Option<(String, String)> {
    let raw = text_of(input?.get("url")).filter(|raw| !raw.is_empty() && len(raw) <= 8_192)?;
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    let host = url.host_str().filter(|host| !host.is_empty())?;
    Some((host.to_lowercase(), url.scheme().to_owned()))
}

/// A path as the judge is shown it: workspace-relative inside the workspace, else as given.
fn shown_path(cwd: &str, path: &str) -> String {
    let rel = relative(cwd, path);
    if !rel.is_empty() && !rel.starts_with("..") && !is_absolute(&rel) {
        rel
    } else {
        path.to_owned()
    }
}

/// The plan of an `ExitPlanMode` call, when it carries one as text.
pub(super) fn plan_of<'a>(tool_name: Option<&str>, tool_input: &'a Value) -> Option<&'a str> {
    if tool_name != Some("ExitPlanMode") {
        return None;
    }
    text_of(tool_input.get("plan")).filter(|plan| !orrery_js::string::trim(plan).is_empty())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use orrery_base::{OrreryError, json, silent_logger};
    use orrery_js::json::from_value;

    use super::*;
    use crate::permission_bridge::ClaudeSdkPermissionBridgeOptions;

    /// How often a judge is asked about a fetch taken to run inside the workspace.
    async fn judged(remote_workspace: bool) -> u32 {
        let turn = ClaudeSdkLiveTurn {
            id: "turn-1".to_owned(),
            signal: AbortSignal::never(),
            step: None,
        };
        let (live, asked) = (turn.clone(), Rc::new(Cell::new(0)));
        let live = Rc::new(move || Some(live.clone()));
        let mut o = ClaudeSdkPermissionBridgeOptions::new("claude-sdk", "sess_x", "/ws", live, silent_logger());
        let docs = json!({
            "match": { "kind": "fetch" },
            "network": { "hosts": ["docs.example.com"] },
            "judge": { "criterion": "Reading public documentation." },
        });
        o.permissions = from_value(json!({ "default": "ask", "rules": [docs] })).unwrap();
        let counted = asked.clone();
        let judge: JudgePermission = Rc::new(move |_, _| {
            counted.set(counted.get() + 1);
            Box::pin(async { Err(OrreryError::plain("no view")) })
        });
        o.judge_permission = Some(judge.clone());
        o.judge_kinds.network = Some(judge);
        o.redact = Some(Rc::new(str::to_owned));
        o.remote_workspace = remote_workspace;
        let bridge = ClaudeSdkPermissionBridge::new(o);
        let input = json!({ "url": "https://docs.example.com/guide", "prompt": "p" });
        let call = bridge.describe("WebFetch", Some(&input)).unwrap();
        let ask = Ask {
            tool_input: &input,
            context: &json!({}),
            inside: true,
            outside: false,
            turn: &turn,
        };
        let policy = bridge.current_policy().await.unwrap();
        bridge.advise(&policy, &call, &turn.signal, &ask).await.unwrap();
        asked.get()
    }

    /// The hook takes no call on another machine to run inside the workspace, so only this test gets as far as the
    /// check of the machine itself.
    #[test]
    fn asks_no_judge_about_a_fetch_of_claudes_on_another_machine() {
        orrery_testkit::local(async {
            assert_eq!(judged(false).await, 1);
            assert_eq!(judged(true).await, 0);
        });
    }
}
