//! The agent's `fs/*` requests, which Orrery carries out itself (#703): where the path really lands,
//! what the policy, a judge, the owner's hooks or a person say of it, and the I/O with its record.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, describe_error, json, node_path};
use orrery_contracts::acp::{
    PermissionOption, PermissionOptionKind, ReadTextFileRequest, RequestError, RequestPermissionRequest,
    WriteTextFileRequest,
};
use orrery_contracts::agents::{
    BoundReadOptions, FsAccess, FsAuthorizationRecord, FsIoMode, FsOperationOutcome, FsOutcomeRecorder, HostFileSystem,
    OwnedFsBinding, OwnedFsFailedWithoutEffect, OwnedFsNotDispatched, OwnedFsTarget, PermissionInfo,
    PermissionRuleRecord, RemoteBoundFs, RemoteOwnedFs, fs_display, is_host_file_missing,
};
use orrery_guards::judged_lane::{ExplainUnder, JudgedEditAdvice, JudgedRuleRef, judged_allow_still_holds};
use orrery_guards::owned_fs_gate::{explain_fs_call, fs_tool_call, resolve_owned_fs_target, stricter_explanation};
use orrery_guards::owned_fs_io::{OwnedFsWriteMode, bind_owned_fs, new_file_mode, still_bound};
use orrery_guards::permissions::{
    PathAccess, PermissionContext, PermissionEvalContext, permission_rule_record, protected_path_for,
    resolve_permission, with_hooks,
};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp};
use orrery_guards::tool_hooks::{ToolPreGated, gate_tool_pre};
use orrery_model::permission::{JudgedDecision, PermissionBasis, PermissionExplanation, PermissionPolicy};
use orrery_model::permission_types::PermissionDecision;
use orrery_sys::crypto::random_uuid;
use serde_json::Value;

use super::state::{Shared, Turn};

fn refused(path: &str, reason: &str) -> OrreryError {
    RequestError::invalid_params(Some(json!({ "path": path, "reason": reason }))).into()
}

fn within_roots(path: &str, roots: &[String]) -> bool {
    node_path::is_absolute(path)
        && roots.iter().any(|root| {
            let relative = node_path::relative(root, path);
            relative.is_empty() || (!relative.starts_with("..") && !node_path::is_absolute(&relative))
        })
}

/// One `fs/*` request as the policy sees it: the path as written and, on a host that resolved it, the
/// file it reaches, named under its session root (`resolve_owned_fs_target`). When they differ, both
/// are decided and the stricter answer stands, so a link cannot carry a write past a rule on the file
/// it leads to.
#[derive(Clone)]
struct Operation {
    path: String,
    access: FsAccess,
    resolved: Option<String>,
}

impl Operation {
    fn explain(&self, policy: &PermissionPolicy, scope: &PermissionEvalContext) -> PermissionExplanation {
        let written = explain_fs_call(policy, &self.path, self.access, scope);
        match &self.resolved {
            Some(resolved) if *resolved != self.path => {
                stricter_explanation(written, explain_fs_call(policy, resolved, self.access, scope))
            }
            _ => written,
        }
    }

    /// The request a person, a judge or a hook is shown, naming the file it reaches.
    fn request(
        &self,
        session_id: String,
        id: Option<&str>,
        options: Vec<PermissionOption>,
    ) -> RequestPermissionRequest {
        let path = self.resolved.as_deref().unwrap_or(&self.path);
        RequestPermissionRequest::new(session_id, fs_tool_call(path, self.access, id), options)
    }
}

/// What the I/O is bound to, decided before it is authorized.
enum Way {
    /// A remote host that cannot resolve a path: it is used as written.
    AsWritten,
    /// A local file, or the directory it would be created under, by identity: a path string alone does
    /// not show the object behind it stayed the same (#703 review).
    Bound(OwnedFsBinding),
    /// Resolved and contained on the remote host, not bound to the file's identity (#1032).
    Remote,
    /// Bound on the remote host by its helper (#1032).
    RemoteBound(OwnedFsBinding),
}

/// Where a request's I/O lands, and how it is carried out: recorded with its authorization.
struct Target {
    io: String,
    resolved: Option<String>,
    way: Way,
    mode: FsIoMode,
}

/// What lets one operation through, for the check just before its I/O.
enum Held {
    /// A rule's allow holds only while the policy still allows it.
    ByRule,
    /// A judged allow (#701), on the same canonical request and against the policy as it is then: the
    /// lane's whole check again (no typed deny, ask or protected path anywhere in the policy, the
    /// allowing rule still there at the same revision, and the file eligible by every rule the judge
    /// relied on, as the very file bound). The read then checks identity and the single link on the
    /// descriptor before any content is read (#701 activation review). Anything unproven: not read.
    ByJudge {
        canonical: Box<PolicyCall>,
        by: JudgedRuleRef,
        identities: [String; 1],
    },
    /// A person's one-time answer holds unless the policy now denies it.
    ByPerson,
}

/// What `authorize_fs` hands the executor: what allowed the operation, and in which turn.
struct Authorized {
    turn: Rc<Turn>,
    decision: &'static str,
    rule: PermissionRuleRecord,
    held: Held,
}

impl Shared {
    pub async fn read_text_file(self: &Rc<Self>, request: ReadTextFileRequest) -> Result<Value> {
        let path = &request.path;
        self.accept_file_request(path, &request.session_id, FsAccess::Read)
            .await?;
        let target = self.owned_target(path, FsAccess::Read).await?;
        let operation = Operation {
            path: path.clone(),
            access: FsAccess::Read,
            resolved: target.resolved.clone(),
        };
        let binding = match &target.way {
            Way::Bound(binding) => Some(binding),
            Way::AsWritten | Way::Remote | Way::RemoteBound(_) => None,
        };
        let authorized = self.authorize_fs(&operation, binding).await?;
        let read = self.execute_owned_fs(&operation, &target, &authorized, None).await;
        let mut content = read.map_err(|error| {
            // A missing file is an answer, not a failure: agents (Gemini CLI among them) find out
            // whether a file exists by reading it, and only "Resource not found" reads as missing. This
            // is past the policy gate, so a path the policy refuses never learns either way.
            if is_host_file_missing(&error) {
                RequestError::resource_not_found(Some(path)).into()
            } else {
                error
            }
        })?;
        if let Some(line) = request.line {
            let first = usize::try_from(line - 1).unwrap_or(0);
            let limit = request
                .limit
                .map_or(usize::MAX, |limit| usize::try_from(limit).unwrap_or(0));
            let lines: Vec<&str> = content.split('\n').skip(first).take(limit).collect();
            content = lines.join("\n");
        }
        Ok(json!({ "content": content }))
    }

    pub async fn write_text_file(self: &Rc<Self>, request: WriteTextFileRequest) -> Result<Value> {
        let path = &request.path;
        self.accept_file_request(path, &request.session_id, FsAccess::Write)
            .await?;
        let target = self.owned_target(path, FsAccess::Write).await?;
        let operation = Operation {
            path: path.clone(),
            access: FsAccess::Write,
            resolved: target.resolved.clone(),
        };
        let authorized = self.authorize_fs(&operation, None).await?;
        self.execute_owned_fs(&operation, &target, &authorized, Some(&request.content))
            .await?;
        Ok(json!({}))
    }

    /// The checks no policy can change, before anything is resolved or asked.
    async fn accept_file_request(&self, path: &str, session_id: &str, access: FsAccess) -> Result<()> {
        if !self.admitted.clone().await {
            self.logger.warn(
                "agent file request refused: the session was not admitted",
                json!({ "path": path }),
            );
            return Err(refused(path, "the session was not admitted"));
        }
        // Only this session's own agent session may ask Orrery for file I/O (#703 review).
        if session_id != self.acp_id() {
            return Err(refused(path, "not this session"));
        }
        if !within_roots(path, &self.roots) {
            return Err(refused(path, "outside session roots"));
        }
        // Refuse a request for one of Orrery's own files, ahead of any rule.
        let kind = match access {
            FsAccess::Read => PathAccess::Read,
            FsAccess::Write => PathAccess::Write,
        };
        if protected_path_for(path, kind, self.options.protected_paths.as_ref(), None).is_some() {
            self.logger.warn(
                "agent file request refused: the path is Orrery's own",
                json!({ "path": path, "access": access.as_str() }),
            );
            return Err(refused(path, "protected: Orrery's own files are not open to agents"));
        }
        Ok(())
    }

    /// Where an `fs/*` request really lands (#703): links followed, and inside a session root once they
    /// are. On a remote host that is resolved on the host itself, over SFTP (#1032), and the I/O is
    /// checked there but not bound to the file's identity; a remote host that cannot resolve it (no SFTP
    /// subsystem) has its path used as written.
    async fn owned_target(&self, path: &str, access: FsAccess) -> Result<Target> {
        let inside = |target: OwnedFsTarget| match target {
            OwnedFsTarget::Inside { io, as_written } => Ok((io, as_written)),
            OwnedFsTarget::Outside => Err(refused(path, "outside session roots once links are followed")),
            OwnedFsTarget::Unresolvable => Err(refused(path, "the path cannot be resolved")),
        };
        let fs = self.options.host.fs();
        if !self.local_host {
            let resolved = match fs.remote_owned() {
                Some(remote) => remote.resolve(path, &self.roots).await?.map(|target| (remote, target)),
                None => None,
            };
            let Some((remote, target)) = resolved else {
                return Ok(Target {
                    io: path.to_owned(),
                    resolved: None,
                    way: Way::AsWritten,
                    mode: FsIoMode::Unbound,
                });
            };
            let (io, as_written) = inside(target.target)?;
            let Some(bound) = target.bound else {
                return Ok(Target {
                    io,
                    resolved: Some(as_written),
                    way: Way::Remote,
                    mode: FsIoMode::Unbound,
                });
            };
            // The host's helper resolved it: bound to the file, or the directory it is created under, by
            // identity on the host, as on a local host. A new file whose directories must be made first is
            // still created by the helper, through descriptors from the checked directory, but the
            // directories it makes are checked only for type and device, which does not show the tree
            // stayed inside the roots: that I/O is recorded `unbound`, never as proof of containment
            // (#1032 review).
            let Some(binding) = bound.filter(|_| remote.helper().is_some()) else {
                return Err(refused(
                    path,
                    "not an ordinary file, or the file's identity cannot be established",
                ));
            };
            let contained = binding.exists || node_path::posix::dirname(&binding.io) == binding.anchor;
            return Ok(Target {
                io,
                resolved: Some(as_written),
                way: Way::RemoteBound(binding),
                mode: if contained { FsIoMode::Bound } else { FsIoMode::Unbound },
            });
        }
        let (io, as_written) = inside(resolve_owned_fs_target(path, &self.roots))?;
        if fs.bound().is_none() {
            return Err(refused(path, "the file's identity cannot be established"));
        }
        // Only an ordinary file is read or written; a directory, FIFO or device is refused here.
        let Some(binding) = bind_owned_fs(&io) else {
            return Err(refused(
                path,
                "not an ordinary file, or the file's identity cannot be established",
            ));
        };
        // A new file the strict path cannot bind goes the compatibility way, as its own dispatch, recorded
        // as such; one neither can carry out is refused before anything (#1034).
        let mode = match access {
            FsAccess::Read => FsIoMode::Bound,
            FsAccess::Write => match new_file_mode(&binding) {
                OwnedFsWriteMode::Bound => FsIoMode::Bound,
                OwnedFsWriteMode::Compatibility => FsIoMode::Compatibility,
                OwnedFsWriteMode::Refused => {
                    return Err(refused(
                        path,
                        "this new file cannot be created bound to the checked directory on this host",
                    ));
                }
            },
        };
        Ok(Target {
            io,
            resolved: Some(as_written),
            way: Way::Bound(binding),
            mode,
        })
    }

    /// Refuses when the path no longer resolves to the same file; run in the dispatch step.
    async fn unchanged(&self, path: &str, target: &Target) -> Result<()> {
        let same = match &target.way {
            Way::AsWritten => true,
            Way::Bound(binding) => still_bound(path, binding),
            Way::Remote => {
                let fs = self.options.host.fs();
                let again = match fs.remote_owned() {
                    Some(remote) => remote.resolve(path, &self.roots).await?,
                    None => None,
                };
                match again.map(|again| again.target) {
                    None => true,
                    Some(OwnedFsTarget::Inside { io, .. }) => io == target.io,
                    Some(OwnedFsTarget::Outside | OwnedFsTarget::Unresolvable) => false,
                }
            }
            Way::RemoteBound(binding) => {
                let fs = self.options.host.fs();
                match remote_helper(&*fs) {
                    Some(helper) => helper.still_bound(path, binding).await?,
                    None => false,
                }
            }
        };
        if same {
            Ok(())
        } else {
            Err(refused(path, "the path changed before the file I/O started"))
        }
    }

    fn record_fs(&self, operation: &Operation, decision: &str, rule: Option<PermissionRuleRecord>) {
        if let Some(on_permission) = &self.options.on_permission {
            let call = fs_tool_call(&operation.path, operation.access, None);
            on_permission(PermissionInfo {
                tool_call_id: None,
                title: call.title().unwrap_or(&operation.path).to_owned(),
                decision: format!("fs:{decision}"),
                rule,
                subagent: None,
            });
        }
        self.logger.debug(
            "fs permission",
            json!({ "path": operation.path, "access": operation.access.as_str(), "decision": decision }),
        );
    }

    fn refuse_fs(
        &self,
        operation: &Operation,
        decision: &str,
        reason: &str,
        rule: Option<PermissionRuleRecord>,
    ) -> OrreryError {
        self.record_fs(operation, decision, rule);
        refused(&operation.path, reason)
    }

    /// Decide one `fs/*` request by the policy, immediately before its I/O (#703). It proceeds on a
    /// rule's allow, or on a person's one-time allow for this exact operation that Orrery asks for on the
    /// agent's behalf; anything else fails before the I/O. An answer from the agent's own earlier ask is
    /// not reused: one answer covers one operation (#703 review).
    ///
    /// Every wait is followed by a recheck: the turn must be the same live one, and after a person
    /// answers, the policy is read again and a deny that appeared meanwhile wins. Returning from here is
    /// not the dispatch boundary (#703 review): the executor checks the turn again in the step that
    /// starts the I/O. Each decision is logged like an ask's, prefixed `fs:`; that log is not a durable
    /// authorization or execution record.
    ///
    /// `binding` is the existing file the I/O is bound to (`owned_target`): a judged read must be of this
    /// very file.
    async fn authorize_fs(
        self: &Rc<Self>,
        operation: &Operation,
        binding: Option<&OwnedFsBinding>,
    ) -> Result<Authorized> {
        let refuse = |decision: &str, reason: &str, rule| Err(self.refuse_fs(operation, decision, reason, rule));
        // Outside a live prompt there is nobody to answer and no turn the operation belongs to.
        let Some(turn) = self.live_turn() else {
            return refuse(
                "no-turn",
                "no live turn: Orrery answers file requests only in one",
                None,
            );
        };
        let policy = self.policies.now().await?;
        if !self.is_live(&turn) {
            return refuse("turn-ended", "the turn ended before the file request was decided", None);
        }
        let explained = operation.explain(&policy, &self.scope);
        let decision = explained.decision;
        let rule = permission_rule_record(&explained);
        // The file's own id for this operation: the hooks and the ask both name it.
        let call_id = format!("orrery-fs-{}", random_uuid());
        // The owner's `tool.pre` hooks (#1939), after the policy and any judge; only ever stricter.
        let mut hooked: Option<ToolPreGated> = None;
        if decision == PermissionDecision::Allow && self.options.tool_hooks.is_some() {
            let gated = self.hook_fs(operation, &call_id, explained.clone(), &turn).await;
            if !self.is_live(&turn) {
                return refuse(
                    "turn-ended",
                    "the turn ended while the file request was decided",
                    Some(rule),
                );
            }
            if gated.explained.decision == PermissionDecision::Deny {
                return Err(self.refuse_hooked(operation, &gated, rule));
            }
            hooked = Some(gated);
        }
        let hooks_ask = |hooked: &Option<ToolPreGated>| {
            hooked
                .as_ref()
                .is_some_and(|hooked| hooked.explained.decision == PermissionDecision::Ask)
        };
        if decision == PermissionDecision::Allow && !hooks_ask(&hooked) {
            self.record_fs(operation, "allow", Some(rule.clone()));
            return Ok(Authorized {
                turn,
                decision: "allow",
                rule,
                held: Held::ByRule,
            });
        }
        if decision != PermissionDecision::Ask && !hooks_ask(&hooked) {
            let word = decision.as_str();
            return refuse(word, &format!("not allowed: {word}"), Some(rule));
        }
        let mut advice: Option<JudgedDecision> = None;
        // A plain-language rule may allow a read Orrery performs itself (#701): this one read, once. Only
        // for a path that is the file it reaches (no link), so the file the judge is shown is the one
        // decided and read. The judge is shown the file the I/O is bound to, by identity, and the read
        // opens that file and checks it again on the descriptor (`read_bound`): so the file judged and the
        // file read are one (#701 activation review). With no binding to an existing file (a remote host),
        // no read is judged.
        if hooked.is_none()
            && operation.access == FsAccess::Read
            && let Some(lane) = &self.judged_read
            && let Some(binding) = binding.filter(|binding| binding.exists)
            && operation
                .resolved
                .as_ref()
                .is_none_or(|resolved| *resolved == operation.path)
        {
            // One canonical request for every policy check of this read, at decision and at I/O: the one the
            // file gate's own typed check uses (`explain_fs_call`). The label the provider sees is the lane's
            // own, made separately from the verified workspace-relative path, so the judge never sees the
            // absolute one.
            let canonical = policy_call_from_acp(&operation.request(self.acp_id(), None, Vec::new()));
            let identities = [binding.identity.clone()];
            let lane = lane
                .decide(
                    &policy,
                    &canonical,
                    Some(&self.scope),
                    &turn.signal(),
                    Some(&identities),
                )
                .await?;
            if !self.is_live(&turn) {
                return refuse(
                    "turn-ended",
                    "the turn ended while the file request was judged",
                    Some(rule),
                );
            }
            let by = judged_by(&lane);
            let judged_rule = permission_rule_record(&lane);
            // The judge's allow is still shown to the owner's hooks (#1939), which may only tighten it.
            if by.is_some() && self.options.tool_hooks.is_some() {
                let gated = self.hook_fs(operation, &call_id, lane.clone(), &turn).await;
                if !self.is_live(&turn) {
                    return refuse(
                        "turn-ended",
                        "the turn ended while the file request was decided",
                        Some(rule),
                    );
                }
                if gated.explained.decision == PermissionDecision::Deny {
                    return Err(self.refuse_hooked(operation, &gated, judged_rule));
                }
                hooked = Some(gated);
            }
            if let Some(by) = by.filter(|_| !hooks_ask(&hooked)) {
                self.record_fs(operation, "judged", Some(judged_rule.clone()));
                return Ok(Authorized {
                    turn,
                    decision: "judged",
                    rule: judged_rule,
                    held: Held::ByJudge {
                        canonical: Box::new(canonical),
                        by,
                        identities,
                    },
                });
            }
            // Why the judge did not allow it goes with the ask (#701).
            advice = lane.judged;
        }
        // The experimental edit class (#701): a judge's recommendation on this write, recorded with the ask.
        // It allows nothing: a path does not show what a write changes (#701 review), so the person answers.
        if operation.access == FsAccess::Write
            && let Some(judge) = self.judge_of(|kinds| &kinds.edit)
        {
            let (explains, scope) = (operation.clone(), self.scope.clone());
            let explain: ExplainUnder = Rc::new(move |policy| explains.explain(policy, &scope));
            let advise = JudgedEditAdvice {
                judge,
                local_host: self.local_host,
                explain,
                io: None,
                redact: self.values.redact(),
            };
            let call = policy_call_from_acp(&operation.request(self.acp_id(), None, Vec::new()));
            advice = advise.advise(&policy, &call, Some(&self.scope), &turn.signal()).await;
            if let Some(judged) = &advice {
                let record = permission_rule_record(&explained.clone().with_judged(judged.clone()));
                self.record_fs(operation, "judged:advisory", Some(record));
            }
            if !self.is_live(&turn) {
                return refuse(
                    "turn-ended",
                    "the turn ended before the file request was decided",
                    Some(rule),
                );
            }
        }
        let invocation = self.invocation(&turn, turn.signal());
        let ask = PermissionContext {
            signal: Some(invocation.signal.clone()),
            // The recommendation goes with the ask, so the person sees it where they answer (#701).
            ask: self.ask_through(&turn, &invocation, advice),
            scope: Some(self.scope.clone()),
            // The hooks' answer when they were already asked about this operation; otherwise they are asked
            // there (#1939).
            tool_hooks: self.options.tool_hooks.clone(),
            tool_pre: hooked,
            ..PermissionContext::new(operation.request(self.acp_id(), Some(&call_id), once_or_not()))
        };
        let asked = resolve_permission(&policy, &ask).await?;
        // Only a person's one-time allow for this very operation.
        if asked.decision != "ask:allow_once" {
            let reason = format!("not allowed: {}", asked.decision);
            return refuse(&asked.decision, &reason, Some(asked.rule.unwrap_or(rule)));
        }
        // The wait may have been long: read the policy again, and the turn must still be live.
        let after = operation.explain(&self.policies.now().await?, &self.scope);
        if after.decision == PermissionDecision::Deny {
            return refuse(
                "ask:allow_once:denied-since",
                "not allowed: the policy denies it now",
                Some(permission_rule_record(&after)),
            );
        }
        if !self.is_live(&turn) {
            return refuse(
                "ask:allow_once:turn-ended",
                "the turn ended while the file request was asked",
                Some(rule),
            );
        }
        self.record_fs(operation, "ask:allow_once", Some(rule.clone()));
        Ok(Authorized {
            turn,
            decision: "ask:allow_once",
            rule,
            held: Held::ByPerson,
        })
    }

    async fn hook_fs(
        &self,
        operation: &Operation,
        call_id: &str,
        decided: PermissionExplanation,
        turn: &Turn,
    ) -> ToolPreGated {
        let call = policy_call_from_acp(&operation.request(self.acp_id(), Some(call_id), Vec::new()));
        let hooks = self.options.tool_hooks.as_ref();
        gate_tool_pre(hooks, decided, &call, Some(call_id), Some(&turn.signal())).await
    }

    fn refuse_hooked(&self, operation: &Operation, gated: &ToolPreGated, rule: PermissionRuleRecord) -> OrreryError {
        let word = if gated.failed { "deny:hook-failed" } else { "deny:hook" };
        self.refuse_fs(
            operation,
            word,
            "not allowed: an owner's hook denies it",
            Some(with_hooks(rule, &gated.hooks)),
        )
    }

    /// Run one authorized `fs/*` operation (#703): a write of `content`, or a read. When the session is
    /// given `record_fs_operation`, the authorization is recorded and that record awaited before the I/O
    /// can start, and a record that cannot be written refuses the operation: nothing is done that was not
    /// first recorded. The dispatch checks (the turn is the same live one, the path still resolves to the
    /// same file) then run in the step that starts the I/O, and the outcome is recorded after it:
    /// `completed`, `failed`, or `not-dispatched` when a dispatch check refused. A crash between the two
    /// records leaves an authorization with no outcome, which reads as execution-unknown
    /// (`owned_fs_executions`): Orrery never repeats the operation itself, and the agent decides what to do
    /// next.
    async fn execute_owned_fs(
        &self,
        operation: &Operation,
        target: &Target,
        authorized: &Authorized,
        content: Option<&str>,
    ) -> Result<String> {
        let path = &operation.path;
        let logged = |error: &OrreryError| json!({ "path": path, "access": operation.access.as_str(), "error": describe_error(error) });
        let recorder = match &self.options.record_fs_operation {
            None => None,
            Some(record) => {
                let authorization = FsAuthorizationRecord {
                    operation_id: random_uuid(),
                    turn_id: authorized.turn.id.clone(),
                    access: operation.access,
                    display: fs_display(path, &self.roots),
                    linked: target.io != *path,
                    io: target.mode,
                    decision: authorized.decision.to_owned(),
                    rule: Some(authorized.rule.clone()),
                };
                Some(record(authorization).await.map_err(|error| {
                    self.logger.warn(
                        "fs authorization could not be recorded; refusing the operation",
                        logged(&error),
                    );
                    refused(
                        path,
                        "the authorization could not be recorded, so the file I/O did not start",
                    )
                })?)
            }
        };
        let outcome = async |result: FsOperationOutcome| {
            let recorder: &Option<FsOutcomeRecorder> = &recorder;
            if let Some(record) = recorder
                && let Err(error) = record(result).await
            {
                self.logger.warn("fs outcome could not be recorded", logged(&error));
            }
        };
        // Recording took time: authority is checked again, from the policy as it is now, and the target must
        // still be the very file authorized. Both in the step that starts the I/O.
        let ready = async {
            let policy = self
                .policies
                .now()
                .await
                .map_err(|_| refused(path, "the policy could not be read again before the file I/O"))?;
            if !self.is_live(&authorized.turn) {
                let reason = "the turn ended before the file I/O started";
                return Err(self.refuse_fs(operation, "dispatch:turn-ended", reason, None));
            }
            if !self.still_allowed(operation, authorized, &policy) {
                return Err(refused(path, "not allowed now: the policy changed before the file I/O"));
            }
            self.unchanged(path, target).await
        };
        if let Err(error) = ready.await {
            outcome(FsOperationOutcome::NotDispatched).await;
            return Err(error);
        }
        let error = match self.owned_io(target, authorized, content).await {
            Ok(result) => {
                outcome(FsOperationOutcome::Completed).await;
                return Ok(result);
            }
            Err(error) => error,
        };
        if let Some(reason) = error.downcast_ref::<OwnedFsNotDispatched>() {
            outcome(FsOperationOutcome::NotDispatched).await;
            return Err(refused(path, &reason.0));
        }
        // A read changes nothing, and a write that failed before changing anything says so. Any other write
        // failure may have changed the file: its effect is unknown, and the agent is told not to take it as a
        // write that never happened (#703 review).
        if let Some(failed) = error.downcast_ref::<OwnedFsFailedWithoutEffect>() {
            outcome(FsOperationOutcome::Failed).await;
            return Err(failed.original.clone());
        }
        if operation.access == FsAccess::Read {
            outcome(FsOperationOutcome::Failed).await;
            return Err(error);
        }
        outcome(FsOperationOutcome::EffectUnknown).await;
        self.logger.warn(
            "fs write failed after it may have started",
            json!({ "path": path, "error": describe_error(&error) }),
        );
        Err(RequestError::internal_error(Some(json!({
            "path": path,
            "reason": "the write failed after it may have started: whether the file changed is unknown, so it is not \
                       safe to retry as if it had not run",
        })))
        .into())
    }

    /// Whether `policy`, read again just before the I/O, still lets this operation through.
    fn still_allowed(&self, operation: &Operation, authorized: &Authorized, policy: &PermissionPolicy) -> bool {
        let decision = || operation.explain(policy, &self.scope).decision;
        match &authorized.held {
            Held::ByRule => decision() == PermissionDecision::Allow,
            Held::ByPerson => decision() != PermissionDecision::Deny,
            Held::ByJudge {
                canonical,
                by,
                identities,
            } => judged_allow_still_holds(policy, canonical, Some(&self.scope), by, identities, None),
        }
    }

    /// The I/O itself: a write of `content`, or a read.
    async fn owned_io(&self, target: &Target, authorized: &Authorized, content: Option<&str>) -> Result<String> {
        let gone = || OrreryError::new(ErrorCode::Internal, "the host no longer gives access to its files");
        let fs = self.options.host.fs();
        let io = &target.io;
        let done = match (&target.way, content) {
            (Way::AsWritten, None) => return fs.read_file(io).await,
            (Way::AsWritten, Some(content)) => fs.write_file(io, content).await,
            (Way::Bound(binding), None) => {
                let options = BoundReadOptions {
                    single_link: matches!(authorized.held, Held::ByJudge { .. }),
                    max_bytes: None,
                };
                return fs.bound().ok_or_else(gone)?.read(binding, options).await;
            }
            (Way::Bound(binding), Some(content)) => {
                let bound = fs.bound().ok_or_else(gone)?;
                if target.mode == FsIoMode::Compatibility {
                    bound.write_compatibility(binding, content).await
                } else {
                    bound.write(binding, content).await
                }
            }
            (Way::Remote, None) => return fs.remote_owned().ok_or_else(gone)?.read(io).await,
            (Way::Remote, Some(content)) => fs.remote_owned().ok_or_else(gone)?.write(io, content).await,
            (Way::RemoteBound(binding), None) => {
                let helper = remote_helper(&*fs).ok_or_else(gone)?;
                return helper.read_bound(binding, BoundReadOptions::default()).await;
            }
            (Way::RemoteBound(binding), Some(content)) => {
                let helper = remote_helper(&*fs).ok_or_else(gone)?;
                helper.write_bound(binding, content).await
            }
        };
        done.map(|()| String::new())
    }
}

fn remote_helper(fs: &dyn HostFileSystem) -> Option<&dyn RemoteBoundFs> {
    fs.remote_owned().and_then(RemoteOwnedFs::helper)
}

/// The judged rule that allowed a call, if one did.
fn judged_by(lane: &PermissionExplanation) -> Option<JudgedRuleRef> {
    if lane.decision != PermissionDecision::Allow || lane.basis != PermissionBasis::Judged {
        return None;
    }
    let judged = lane.judged.as_ref()?;
    Some(JudgedRuleRef {
        rule_id: judged.rule_id.clone()?,
        rule_revision: judged.rule_revision.clone()?,
    })
}

/// The two answers to an ask Orrery makes on the agent's behalf.
pub(super) fn once_or_not() -> Vec<PermissionOption> {
    vec![
        PermissionOption::new("allow", "Allow once", PermissionOptionKind::AllowOnce),
        PermissionOption::new("reject", "Reject", PermissionOptionKind::RejectOnce),
    ]
}
