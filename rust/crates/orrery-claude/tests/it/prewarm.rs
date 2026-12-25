//! Prewarmed Claude Code processes on the Claude Agent SDK route (#1143): spares kept per agent setup, claimed
//! only by a session with the same setup and only after Orrery's own checks, with every call denied until a
//! session binds its decisions, and a cold start whenever a spare cannot take the session. From
//! packages/agents/test/claude-sdk-prewarm-1143.test.ts.
//!
//! `claude` here is a stand-in (fixtures/claude-sdk-stand-in.mjs) that parks on `--await-claim` and answers
//! `claim_session`, so no account and no model are involved. Where the TypeScript gives a spare 200 ms to park,
//! these tests wait until the pool says that it has. The last test is Rust's own.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, ErrorCode, Promise, Resolver, Result, json};
use orrery_claude::adapter::{
    CanUseTool, Claim, ClaimOptions, ClaudeAdapterProgram, HookCallback, HookMatcher, Hooks, OnUserDialog, Query,
    SdkError, SdkOptions, SpareProcess, query,
};
use orrery_claude::attestation::ClaudeSdkRuntimeAttestation;
use orrery_claude::prewarm::{
    CLAUDE_SDK_PREWARM_MAX, CLAUDE_SDK_SPARE_FAILURES, ClaudeSdkHostLevel, ClaudeSdkSessionCallbacks,
    ClaudeSdkSparePool, ClaudeSdkSparePoolOptions, Prewarm, SpareNeeds, SpareStats, claude_sdk_host_options,
    claude_sdk_spare_key,
};
use orrery_claude::process::{OwnedClaudeProcess, OwnedClaudeProcessOptions};
use orrery_claude::refusal_fallback::claude_refusal_settings;
use orrery_claude::session::{ClaudeSdkSessionAttestation, ClaudeSdkSessionOptions, ClaudeSdkSpares};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentSession, LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
    OpenSessionSubagent, PromptOptions,
};
use orrery_guards::claude_code_options::ClaudeSdkSettingOptions;
use orrery_js::json::{from_value, parse, stringify};
use orrery_model::AGENT_SPEC_SCHEMA;
use orrery_model::AgentSpecClaudeCodeSettingSources::{Local, Project, User};
use orrery_testkit::{assert_includes, local_paused, settle, until};
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Map, Value};

use crate::stand::{Heard, Stand, fails_as, shown, stand, turn};
use crate::support::{adapter_program, agent, alive, env, run};

const CLAIMED_ID: &str = "0b7e1f7a-8a4e-4b7c-9d55-2f5d5c1e9a01";
const LOG: &str = "log.jsonl";

/// An agent's sessions, each beside the same pool of `count` spares.
struct Prewarmed<'a> {
    s: &'a Stand,
    cwd: String,
    pool: ClaudeSdkSparePool,
    count: i64,
    env: Vec<(&'a str, String)>,
}

/// One Claude Code that was started, as it logged itself.
struct Start {
    pid: i32,
    argv: Vec<String>,
    env: Value,
}

impl Start {
    fn is_parked(&self) -> bool {
        self.has("--await-claim")
    }

    fn has(&self, word: &str) -> bool {
        self.argv.iter().any(|arg| arg == word)
    }
}

/// Runs one test over a pool of `count` real spares; Claude Code runs with `env`.
fn prewarmed(count: i64, env: &[(&str, &str)], test: impl AsyncFnOnce(&Prewarmed)) {
    with_pool(ClaudeSdkSparePoolOptions::new(adapter_program()), count, env, test);
}

fn with_pool(pool: ClaudeSdkSparePoolOptions, count: i64, env: &[(&str, &str)], test: impl AsyncFnOnce(&Prewarmed)) {
    stand(async |s| {
        let (cwd, home) = (s.dir.join("ws"), s.dir.join("home"));
        for dir in [&cwd, &home] {
            std::fs::create_dir(dir).unwrap();
        }
        // HOME is where the SDK parks a spare (`~/.claude/spares/…`).
        let mut all = vec![
            ("HOME", home),
            ("STAND_IN_LOG", s.dir.join(LOG)),
            ("STAND_IN_CLAIM_SESSION", CLAIMED_ID.to_owned()),
        ];
        all.extend(env.iter().map(|(name, value)| (*name, (*value).to_owned())));
        let prewarmed = Prewarmed {
            s,
            cwd,
            pool: ClaudeSdkSparePool::new(pool),
            count,
            env: all,
        };
        test(&prewarmed).await;
        // Every spare gone before the folder it writes in is removed.
        prewarmed.pool.close().await;
    });
}

impl Prewarmed<'_> {
    fn env(&self) -> Vec<(&str, &str)> {
        self.env.iter().map(|(name, value)| (*name, value.as_str())).collect()
    }

    fn spares(&self, count: i64) -> Option<ClaudeSdkSpares> {
        let pool = self.pool.clone();
        Some(ClaudeSdkSpares { pool, count })
    }

    async fn try_open(&self, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Result<Rc<dyn AgentSession>> {
        let options = |o: &mut ClaudeSdkSessionOptions| {
            o.cwd = self.cwd.clone();
            o.spares = self.spares(self.count);
            change(o);
        };
        self.s.try_open(&self.env(), options).await
    }

    async fn open_with(&self, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Rc<dyn AgentSession> {
        self.try_open(change).await.expect("a session")
    }

    async fn open(&self) -> Rc<dyn AgentSession> {
        self.open_with(|_| {}).await
    }

    /// The key of the spares these sessions take.
    fn key(&self) -> String {
        let o = self.s.options(&self.env());
        claude_sdk_spare_key(&ClaudeSdkHostLevel {
            agent_id: o.agent.id,
            host_id: o.host_id,
            executable: o.preflight.executable,
            claude_code_version: Some(o.preflight.probe.version),
            env: o.preflight.env,
            setting_options: ClaudeSdkSettingOptions::default(),
            settings: claude_refusal_settings(),
            dialogs: false,
            audit: true,
        })
    }

    /// Until this many spares are parked for the agent's next session.
    #[track_caller]
    fn until_parked(&self, count: usize) -> impl Future<Output = ()> {
        let key = self.key();
        until(move || self.pool.stats(&key).parked == count)
    }

    fn starts(&self) -> Vec<Start> {
        let lines = self.s.log(LOG).into_iter();
        let start = |line: Map<String, Value>| {
            Some(Start {
                argv: from_value(line.get("argv")?.clone()).unwrap(),
                pid: from_value(line["pid"].clone()).unwrap(),
                env: line["env"].clone(),
            })
        };
        lines.filter_map(start).collect()
    }

    fn spare_starts(&self) -> Vec<Start> {
        self.starts().into_iter().filter(Start::is_parked).collect()
    }

    fn cold_starts(&self) -> Vec<Start> {
        self.starts().into_iter().filter(|start| !start.is_parked()).collect()
    }

    /// The claims the stand-in was sent, each with whether it was parked.
    fn claims(&self) -> Vec<Map<String, Value>> {
        let lines = self.s.log(LOG).into_iter();
        lines.filter(|line| line.contains_key("claim")).collect()
    }

    /// The process that `pid` started, once it says so.
    async fn descendant_of(&self, pid: i32) -> i32 {
        let descendant = || {
            let lines = self.s.log(LOG);
            let line = lines.iter().find(|line| line.get("of") == Some(&json!(pid)))?;
            from_value(line["descendant"].clone()).ok()
        };
        until(|| descendant().is_some()).await;
        descendant().unwrap()
    }
}

/// How many claims the stand-ins that write this log were sent.
fn claims_sent(log: &str) -> usize {
    let text = std::fs::read_to_string(log).unwrap();
    let is_claim = |line: &&str| parse(line).is_ok_and(|line| line.get("claim").is_some());
    text.lines().filter(is_claim).count()
}

fn host() -> ClaudeSdkHostLevel {
    ClaudeSdkHostLevel {
        agent_id: "a".into(),
        host_id: "local".into(),
        executable: "/bin/claude".into(),
        claude_code_version: Some("2.1.357".into()),
        env: env([("PATH", "/bin")]),
        setting_options: ClaudeSdkSettingOptions::default(),
        settings: Map::from_iter([("x".to_owned(), json!(1))]),
        dialogs: false,
        audit: false,
    }
}

/// A session's callbacks, which note that they were asked.
fn noting(seen: &Rc<RefCell<Vec<&'static str>>>) -> ClaudeSdkSessionCallbacks {
    let note = |who: &'static str| {
        let seen = seen.clone();
        move || seen.borrow_mut().push(who)
    };
    let (pre, can, audit, dialog) = (note("pre"), note("can"), note("audit"), note("dialog"));
    let audited: HookCallback = Rc::new(move |_, _, _| {
        audit();
        Box::pin(async { json!({ "continue": false }) })
    });
    ClaudeSdkSessionCallbacks {
        pre_tool_use: Rc::new(move |_, _, _| {
            pre();
            Box::pin(async { json!({}) })
        }),
        can_use_tool: Rc::new(move |_, _, _, _| {
            can();
            Box::pin(async { json!({ "behavior": "allow", "updatedInput": {} }) })
        }),
        audit_hooks: Hooks::from_iter([("PostToolUse", vec![HookMatcher::observing(audited)])]),
        user_dialog: Some(Rc::new(move |_, _| {
            dialog();
            Box::pin(async { json!({ "behavior": "completed", "result": 1 }) })
        })),
        edit_hooks: None,
    }
}

/// A parked spare no session claims, which counts how often it is closed.
struct Unclaimed {
    closed: Rc<Cell<usize>>,
}

impl SpareProcess for Unclaimed {
    fn claim(&self, _options: ClaimOptions) -> Result<Query, SdkError> {
        panic!("not in this test")
    }

    fn claimed(&self) -> Promise<Result<Claim, SdkError>> {
        Promise::with_resolver().0
    }

    fn close(&self) {
        self.closed.set(self.closed.get() + 1);
    }
}

fn sdk_error(code: Option<&str>) -> SdkError {
    SdkError {
        name: "Error".into(),
        code: code.map(str::to_owned),
    }
}

fn pool_of(prewarm: Prewarm) -> ClaudeSdkSparePoolOptions {
    ClaudeSdkSparePoolOptions {
        prewarm,
        ..ClaudeSdkSparePoolOptions::new(adapter_program())
    }
}

#[test]
fn sends_orrerys_settings_layer_as_one_settings_flag_whatever_the_sdks_default() {
    let process = OwnedClaudeProcess::new(OwnedClaudeProcessOptions {
        agent_id: "a".into(),
        executable: "/bin/claude".into(),
        cwd: None,
        remote: None,
        on_sdk_abort: None,
    });
    let options = claude_sdk_host_options(
        &host(),
        noting(&Rc::default()),
        AbortController::new().signal(),
        process,
    );
    // Pinned: a later SDK defaults to `initialize` (over stdin), a change that needs its own review.
    assert_eq!(options.plain["settingsDelivery"], "argv");
    assert_eq!(options.plain["settings"], json!({ "x": 1 }));
}

#[test]
fn keys_a_spare_on_everything_fixed_at_start_and_nothing_else() {
    let base = claude_sdk_spare_key(&host());
    let same = ClaudeSdkHostLevel {
        env: env([("PATH", "/bin")]),
        ..host()
    };
    assert_eq!(claude_sdk_spare_key(&same), base);
    type Change = fn(&mut ClaudeSdkHostLevel);
    let changes: [(&str, Change); 8] = [
        ("agent", |h| h.agent_id = "b".into()),
        ("environment", |h| {
            h.env = env([("PATH", "/bin"), ("ANTHROPIC_MODEL", "x")])
        }),
        ("executable", |h| h.executable = "/other/claude".into()),
        ("version", |h| h.claude_code_version = Some("2.1.333".into())),
        ("settings sources", |h| h.setting_options.setting_sources = vec![User]),
        ("settings", |h| {
            h.settings = Map::from_iter([("x".to_owned(), json!(2))])
        }),
        ("dialogs", |h| h.dialogs = true),
        ("audit", |h| h.audit = true),
    ];
    for (what, change) in changes {
        let mut other = host();
        change(&mut other);
        assert_ne!(claude_sdk_spare_key(&other), base, "{what}");
    }
    // The key is a digest: no value of the environment is kept in it.
    assert_eq!(base.len(), 64);
    assert!(base.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{base}");
}

#[test]
fn takes_0_to_the_maximum_spares_per_agent_in_config_off_when_left_out() {
    let valid = |claude_code: Value| {
        let agent = json!({
            "id": "c", "type": "acp", "command": "claude", "driver": "claude-agent-sdk", "claudeCode": claude_code,
        });
        AGENT_SPEC_SCHEMA.safe_parse(&agent).is_ok()
    };
    assert!(valid(json!({})));
    assert!(valid(json!({ "prewarm": 0 })));
    assert!(valid(json!({ "prewarm": CLAUDE_SDK_PREWARM_MAX })));
    assert!(!valid(json!({ "prewarm": CLAUDE_SDK_PREWARM_MAX + 1 })));
    assert!(!valid(json!({ "prewarm": -1 })));
    assert!(!valid(json!({ "prewarm": 1.5 })));
}

#[test]
fn keeps_spares_from_sessions_whose_setup_depends_on_the_session_or_the_folder() {
    let ok = SpareNeeds {
        setting_sources: &[User],
        ..SpareNeeds::default()
    };
    assert_eq!(ok.ineligible(), None);
    type Change = fn(&mut SpareNeeds);
    let changes: [(Change, &str); 11] = [
        (|needs| needs.resume = true, "continues"),
        (|needs| needs.remote = true, "another machine"),
        (|needs| needs.typed_result = true, "typed result"),
        (|needs| needs.orrery_tools = true, "Orrery's own tools"),
        (|needs| needs.subagents = true, "roles as subagents"),
        (|needs| needs.file_checkpoints = true, "file checkpoints"),
        (|needs| needs.caps = true, "turn or budget caps"),
        (|needs| needs.mcp_servers = 1, "MCP"),
        (|needs| needs.secret_values = 1, "secrets"),
        (|needs| needs.setting_sources = &[Project], "workspace"),
        (|needs| needs.setting_sources = &[Local], "workspace"),
    ];
    for (change, why) in changes {
        let mut needs = ok;
        change(&mut needs);
        let said = needs.ineligible().expect(why);
        assert!(said.contains(why), "{said}");
    }
}

/// What Claude Code was given to call when the spare was started.
struct Registered {
    hooks: Hooks,
    can_use_tool: CanUseTool,
    user_dialog: OnUserDialog,
}

impl Registered {
    /// What each answers one call: the hook, the ask, the dialog, and the audit hook.
    async fn answers(&self) -> [Value; 4] {
        let signal = AbortSignal::never;
        let call = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": "ls" },
            "tool_use_id": "t1",
            "session_id": "s",
            "transcript_path": "",
            "cwd": "/",
        });
        let hook = async |event: &str, input| {
            let hook = &self.hooks[event][0].hooks[0];
            hook(input, Some("t1".into()), signal()).await
        };
        [
            hook("PreToolUse", call).await,
            (self.can_use_tool)("Bash".into(), json!({}), json!({ "toolUseID": "t1" }), signal()).await,
            (self.user_dialog)(json!({ "dialogKind": "x" }), signal()).await,
            hook("PostToolUse", json!({ "hook_event_name": "PostToolUse" })).await,
        ]
    }
}

#[test]
fn denies_every_call_and_answers_nothing_until_a_session_binds_its_decisions() {
    run(async {
        let closed = Rc::new(Cell::new(0));
        let registered: Rc<RefCell<Option<Registered>>> = Rc::default();
        let prewarm: Prewarm = {
            let (closed, registered) = (closed.clone(), registered.clone());
            Rc::new(move |options: SdkOptions, _| {
                registered.replace(Some(Registered {
                    hooks: options.hooks,
                    can_use_tool: options.can_use_tool,
                    user_dialog: options.dialogs.expect("the dialog is declared").1,
                }));
                let spare: Rc<dyn SpareProcess> = Rc::new(Unclaimed { closed: closed.clone() });
                Box::pin(async { Ok(spare) })
            })
        };
        let pool = ClaudeSdkSparePool::new(pool_of(prewarm));
        let h = ClaudeSdkHostLevel {
            audit: true,
            dialogs: true,
            ..host()
        };
        let key = claude_sdk_spare_key(&h);
        pool.fill(&h, 1, None);
        until(|| pool.stats(&key).parked == 1).await;
        let registered = registered.take().unwrap();
        let [hook, ask, dialog, audited] = registered.answers().await;
        assert_eq!(hook["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(ask["behavior"], "deny");
        assert_eq!(dialog, json!({ "behavior": "cancelled" }));
        assert_eq!(audited, json!({}));

        // Bound: the session's own callbacks decide, and the audit hooks still answer nothing.
        let spare = pool.take(&key).unwrap();
        let seen: Rc<RefCell<Vec<&str>>> = Rc::default();
        spare.bind(noting(&seen)).unwrap();
        let [hook, ask, dialog, audited] = registered.answers().await;
        assert_eq!(hook, json!({}));
        assert_eq!(ask["behavior"], "allow");
        assert_eq!(dialog, json!({ "behavior": "completed", "result": 1 }));
        assert_eq!(audited, json!({}));
        assert_eq!(seen.take(), ["pre", "can", "dialog", "audit"]);
        assert!(spare.bind(noting(&seen)).is_err(), "a spare is bound once");
        assert_eq!(closed.get(), 0);
    });
}

#[test]
fn keeps_at_most_the_maximum_stops_after_failures_in_a_row_and_closes_on_idle() {
    local_paused(async {
        let (started, closed) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let prewarm: Prewarm = {
            let (started, closed) = (started.clone(), closed.clone());
            Rc::new(move |_, _| {
                started.set(started.get() + 1);
                let spare: Rc<dyn SpareProcess> = Rc::new(Unclaimed { closed: closed.clone() });
                Box::pin(async { Ok(spare) })
            })
        };
        let pool = ClaudeSdkSparePool::new(ClaudeSdkSparePoolOptions {
            idle_ms: 200,
            ..pool_of(prewarm)
        });
        let key = claude_sdk_spare_key(&host());
        pool.fill(&host(), 99, None);
        until(|| pool.stats(&key).parked == CLAUDE_SDK_PREWARM_MAX).await;
        assert_eq!(started.get(), CLAUDE_SDK_PREWARM_MAX);
        assert_eq!(closed.get(), 0);
        // No session for the idle time: all closed.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(closed.get(), CLAUDE_SDK_PREWARM_MAX);
        assert_eq!(pool.stats(&key), SpareStats::default());

        let failing = Rc::new(Cell::new(0));
        let prewarm: Prewarm = {
            let failing = failing.clone();
            Rc::new(move |_, _| {
                failing.set(failing.get() + 1);
                Box::pin(async { Err(sdk_error(None)) })
            })
        };
        let broken = ClaudeSdkSparePool::new(pool_of(prewarm));
        for _ in 0..CLAUDE_SDK_SPARE_FAILURES + 2 {
            broken.fill(&host(), 1, None);
            until(|| broken.stats(&key).starting == 0).await;
        }
        assert_eq!(failing.get(), CLAUDE_SDK_SPARE_FAILURES);
    });
}

#[test]
fn starts_cold_first_then_claims_a_parked_spare_in_its_own_folder_and_tops_the_pool_up() {
    prewarmed(1, &[], async |p| {
        let first = p.open().await;
        assert_ne!(first.acp_session_id(), CLAIMED_ID);
        until(|| p.spare_starts().len() == 1).await;
        p.until_parked(1).await;

        let decisions = Rc::new(Cell::new(0));
        let decided = decisions.clone();
        let second = p
            .open_with(|o| o.on_permission = Some(Rc::new(move |_| decided.set(decided.get() + 1))))
            .await;
        // The claim answered with Claude Code's own session id, and in the session's folder.
        assert_eq!(second.acp_session_id(), CLAIMED_ID);
        let [claim] = &p.claims()[..] else { panic!("one claim") };
        assert_includes(
            claim,
            json!({
                "parked": true,
                "claim": { "subtype": "claim_session", "cwd": p.cwd, "permission_mode": "default" },
            }),
        );
        // The spare was started with the same fixed setup as a cold session.
        let spare = &p.spare_starts()[0];
        for word in ["--setting-sources=", "--permission-mode=default", "--strict-mcp-config"] {
            assert!(spare.has(word), "{word} in {:?}", spare.argv);
        }

        // Turns run, and Orrery's own policy decides its tool calls.
        assert_eq!(
            turn(&second, "hello spare").await.unwrap().stop_reason,
            StopReason::EndTurn
        );
        let heard = Heard::of(&second);
        let call = json!({ "name": "Bash", "input": { "command": "curl example.com" }, "asks": true });
        turn(&second, &format!("call {call}")).await.unwrap();
        assert_eq!(heard.last_json()["ran"], "deny");
        assert!(decisions.get() > 0);

        // A new spare is parked for the next session.
        until(|| p.spare_starts().len() == 2).await;
    });
}

#[test]
fn does_not_claim_a_spare_of_another_setup_and_discards_the_agents_old_spares() {
    prewarmed(1, &[], async |p| {
        p.open().await;
        until(|| p.spare_starts().len() == 1).await;
        let old = p.spare_starts()[0].pid;
        assert!(alive(old));
        p.until_parked(1).await;
        // Another environment: not the same setup.
        let other = p
            .open_with(|o| {
                o.preflight.env.insert("ANTHROPIC_MODEL".into(), "x".into());
            })
            .await;
        assert_ne!(other.acp_session_id(), CLAIMED_ID);
        assert_eq!(p.claims().len(), 0);
        // The old spare is gone, and one for the new setup is parked.
        until(|| !alive(old)).await;
        until(|| p.spare_starts().len() == 2).await;
    });
}

#[test]
fn starts_cold_with_nothing_run_in_the_spare_when_the_claim_is_refused_or_lands_elsewhere() {
    for refusal in [("STAND_IN_REFUSE_CLAIM", "cwd_not_found"), ("STAND_IN_CLAIM_CWD", "/")] {
        prewarmed(1, &[refusal], async |p| {
            p.open().await;
            p.until_parked(1).await;
            let session = p.open().await;
            assert_eq!(p.claims().len(), 1);
            // The session runs on a process of its own, started cold after the spare was let go.
            assert_ne!(session.acp_session_id(), CLAIMED_ID);
            assert_eq!(
                turn(&session, "hello cold").await.unwrap().stop_reason,
                StopReason::EndTurn
            );
            let heard = p.s.logged(LOG, "in");
            assert_eq!(heard.iter().filter(|line| line["type"] == "user").count(), 1);
        });
    }
}

/// A spare whose process Orrery can never see exit, and which refuses its claim.
struct Refusing {
    query: Query,
    claims: Rc<Cell<usize>>,
    refused: Resolver<Result<Claim, SdkError>>,
}

impl SpareProcess for Refusing {
    fn claim(&self, _options: ClaimOptions) -> Result<Query, SdkError> {
        self.claims.set(self.claims.get() + 1);
        self.refused.resolve(Err(sdk_error(Some("cwd_not_found"))));
        Ok(self.query.clone())
    }

    fn claimed(&self) -> Promise<Result<Claim, SdkError>> {
        self.refused.promise()
    }

    fn close(&self) {}
}

#[test]
fn refuses_the_launch_and_starts_nothing_cold_when_a_refused_spare_cannot_be_confirmed_stopped() {
    let claims = Rc::new(Cell::new(0));
    let prewarm: Prewarm = {
        let claims = claims.clone();
        Rc::new(move |options, _| {
            let nothing = ClaudeAdapterProgram {
                program: "/nowhere/adapter".into(),
                ..ClaudeAdapterProgram::default()
            };
            let spare: Rc<dyn SpareProcess> = Rc::new(Refusing {
                query: query(&nothing, options),
                claims: claims.clone(),
                refused: Promise::with_resolver().1,
            });
            Box::pin(async { Ok(spare) })
        })
    };
    with_pool(pool_of(prewarm), 1, &[], async |p| {
        // The first session starts cold and has the pool park the (fake) spare for its setup.
        p.open().await;
        assert_eq!(p.starts().len(), 1);
        p.until_parked(1).await;
        let refused = fails_as(
            p.try_open(|_| {}).await.map(|_| ()),
            ErrorCode::AgentTransport,
            "could not confirm it stopped",
        );
        assert_eq!(claims.get(), 1);
        assert_eq!(refused.detail("reason"), Some(&json!("spare-cleanup-unconfirmed")));
        // The claim's fixed code, and nothing of the CLI's text, which never leaves the adapter
        // (`adapter::names_why_a_claim_was_refused_and_only_that`).
        assert_eq!(refused.detail("claim"), Some(&json!("cwd_not_found")));
        assert!(!shown(&refused).contains("SENTINEL"));
        // No cold Claude Code started beside the spare.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(p.starts().len(), 1);
    });
}

#[test]
fn attests_the_spares_own_process_before_the_claim_and_refuses_an_unverified_one() {
    prewarmed(1, &[], async |p| {
        let verified = Rc::new(Cell::new(true));
        // Each attested process, with how many claims had been sent when it was.
        let attested: Rc<RefCell<Vec<(u32, usize)>>> = Rc::default();
        let log = p.s.dir.join(LOG);
        let attestation = ClaudeSdkSessionAttestation {
            required: true,
            attest: Some(Rc::new({
                let (verified, attested, log) = (verified.clone(), attested.clone(), log.clone());
                move |asked| {
                    attested.borrow_mut().push((asked.pid.unwrap(), claims_sent(&log)));
                    let result = if verified.get() {
                        ClaudeSdkRuntimeAttestation::Verified {
                            claude_code: "x".into(),
                            sha256: "y".into(),
                        }
                    } else {
                        ClaudeSdkRuntimeAttestation::Unverified {
                            reason: "not pinned".into(),
                            sha256: None,
                        }
                    };
                    Box::pin(async { result })
                }
            })),
            ..ClaudeSdkSessionAttestation::default()
        };
        p.open_with(|o| o.runtime_attestation = attestation.clone()).await;
        p.until_parked(1).await;
        let spare = u32::try_from(p.spare_starts()[0].pid).unwrap();
        p.open_with(|o| o.runtime_attestation = attestation.clone()).await;
        // Attested while nothing was claimed yet, then claimed.
        assert_eq!(attested.borrow().last(), Some(&(spare, 0)));
        assert_eq!(claims_sent(&log), 1);

        // Unverified: refused before any claim, and the spare is let go.
        p.until_parked(1).await;
        let next = p.spare_starts()[1].pid;
        verified.set(false);
        let refused = p.try_open(|o| o.runtime_attestation = attestation).await;
        fails_as(refused.map(|_| ()), ErrorCode::NotSupported, "not pinned");
        assert_eq!(claims_sent(&log), 1);
        until(|| !alive(next)).await;
    });
}

#[test]
fn opens_a_typed_step_cold_with_its_output_format_beside_a_matching_parked_spare() {
    prewarmed(1, &[], async |p| {
        p.open().await;
        p.until_parked(1).await;
        let schema = json!({
            "type": "object",
            "properties": { "approve": { "type": "boolean" } },
            "required": ["approve"],
        });
        let output_schema = schema.as_object().cloned();
        let typed = p.open_with(|o| o.output_schema = output_schema.clone()).await;
        // Not claimed: a process of its own, started with the schema.
        assert_eq!(p.claims().len(), 0);
        assert_ne!(typed.acp_session_id(), CLAIMED_ID);
        assert_eq!(p.cold_starts().len(), 2);
        let asked = p.s.requests(LOG, "initialize");
        assert!(
            asked
                .iter()
                .any(|request| stringify(&request["jsonSchema"]) == stringify(&schema)),
            "{asked:?}"
        );
        let options = PromptOptions {
            output_schema,
            ..PromptOptions::default()
        };
        let done = typed.prompt(r#"typed {"approve":true}"#.into(), options).await.unwrap();
        assert_eq!(done.final_answer.as_deref(), Some(r#"{"approve":true}"#));
        // The spare was one this agent's untyped sessions take: the next one claims it.
        assert_eq!(p.open().await.acp_session_id(), CLAIMED_ID);
        assert_eq!(p.claims().len(), 1);
    });
}

#[test]
fn opens_a_session_with_file_checkpoints_cold_beside_a_matching_parked_spare() {
    const CHECKPOINTING: &str = "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING";
    prewarmed(1, &[], async |p| {
        p.open().await;
        p.until_parked(1).await;
        let checkpointed = p.open_with(|o| o.file_checkpoints = true).await;
        // Not claimed: a process of its own, started with checkpointing on.
        assert_eq!(p.claims().len(), 0);
        assert_ne!(checkpointed.acp_session_id(), CLAIMED_ID);
        assert!(checkpointed.file_checkpoints().is_some());
        let cold = p.cold_starts();
        assert_eq!(cold.len(), 2);
        assert_eq!(cold[1].env[CHECKPOINTING], "true");
        // The spare never had checkpointing, and the agent's next plain session takes it.
        assert_eq!(p.spare_starts()[0].env.get(CHECKPOINTING), None);
        assert_eq!(p.open().await.acp_session_id(), CLAIMED_ID);
    });
}

#[test]
fn opens_a_capped_session_cold_with_its_caps_beside_a_matching_parked_spare() {
    prewarmed(1, &[], async |p| {
        p.open().await;
        p.until_parked(1).await;
        let caps = json!({ "maxTurns": 2, "maxBudgetUsd": 0.5 });
        let capped = p
            .open_with(|o| o.agent = agent(json!({ "cancelGraceMs": 2_000, "claudeCode": caps })))
            .await;
        // Not claimed: a process of its own, started with the caps.
        assert_eq!(p.claims().len(), 0);
        assert_ne!(capped.acp_session_id(), CLAIMED_ID);
        let cold = p.cold_starts();
        assert_eq!(cold.len(), 2);
        assert!(cold[1].has("--max-turns=2"), "{:?}", cold[1].argv);
        assert!(cold[1].has("--max-budget-usd=0.5"), "{:?}", cold[1].argv);
        // The spare has no caps, and the agent's next plain session takes it.
        assert!(!p.spare_starts()[0].has("--max-turns=2"));
        assert_eq!(p.open().await.acp_session_id(), CLAIMED_ID);
    });
}

#[test]
fn opens_cold_without_spares_when_the_session_may_not_use_one() {
    prewarmed(2, &[], async |p| {
        let no_spares = async || {
            assert_eq!(p.pool.stats(&p.key()), SpareStats::default());
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(p.spare_starts().len(), 0);
        };
        p.open_with(|o| o.secret_values = vec!["s3cret-value".into()]).await;
        no_spares().await;
        p.open_with(|o| o.spares = p.spares(0)).await;
        no_spares().await;
    });
}

/// Kills a process at the end of the test, however it ends.
struct Killed(i32);

impl Drop for Killed {
    fn drop(&mut self) {
        let _gone = orrery_sys::process::kill(self.0, 9);
    }
}

#[test]
fn ends_a_spare_no_session_took_with_everything_in_its_group_and_leaves_a_taken_ones_to_its_session() {
    prewarmed(1, &[("STAND_IN_DESCENDANT", "1")], async |p| {
        p.open().await;
        p.until_parked(1).await;
        let taken = p.spare_starts()[0].pid;
        let of_taken = Killed(p.descendant_of(taken).await);
        // A session takes the spare and closes normally: its process ends, what it started does not (#1951).
        let session = p.open().await;
        assert_eq!(session.acp_session_id(), CLAIMED_ID);
        p.until_parked(1).await;
        session.close().await.unwrap();
        session.terminated().unwrap().await.unwrap();
        assert!(!alive(taken));
        assert!(alive(of_taken.0));

        // The spare parked for the next session is never taken: closing the pool ends its group.
        let parked = p.spare_starts()[1].pid;
        let of_parked = Killed(p.descendant_of(parked).await);
        assert!(alive(of_parked.0));
        p.pool.close().await;
        until(|| !alive(parked) && !alive(of_parked.0)).await;
        // By now a kill of the taken one's group would have shown too.
        assert!(alive(of_taken.0));
    });
}

struct Memory {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
}

#[async_trait(?Send)]
impl LocalMcpServer for Memory {
    fn name(&self) -> &str {
        &self.info.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    async fn call(&self, _: &str, _: Value, _: AbortSignal, _: LocalMcpCallContext) -> Result<LocalMcpToolResult> {
        unreachable!("not called")
    }
}

#[test]
fn starts_a_session_with_project_memorys_tools_cold_and_serves_them_with_role_subagents_not() {
    prewarmed(1, &[], async |p| {
        let memory: Rc<dyn LocalMcpServer> = Rc::new(Memory {
            info: LocalMcpServerInfo {
                name: "orrery-memory".into(),
                version: "1".into(),
            },
            tools: vec![LocalMcpTool {
                name: "memory_search".into(),
                description: "memory".into(),
                input_schema: json!({ "type": "object" }).as_object().unwrap().clone(),
            }],
        });
        p.open().await;
        p.until_parked(1).await;
        let session = p.open_with(|o| o.memory_tools = Some(memory.clone())).await;
        assert_ne!(session.acp_session_id(), CLAIMED_ID);
        assert_eq!(p.claims().len(), 0);
        assert_eq!(
            session.served_local_mcp_servers(),
            Some(vec!["orrery-memory".to_owned()])
        );
        let role = OpenSessionSubagent {
            role: "reviewer".into(),
            agent_id: "r".into(),
            permissions: from_value(json!({ "default": "ask", "rules": [] })).unwrap(),
            description: "Reviews".into(),
            prompt: "Review.".into(),
            tools: None,
            model: None,
            background: None,
        };
        let with_roles = p
            .open_with(|o| {
                o.spares = None;
                o.memory_tools = Some(memory);
                o.subagents = vec![role];
            })
            .await;
        assert_eq!(with_roles.served_local_mcp_servers(), Some(Vec::new()));
    });
}

#[test]
fn closes_every_spare_when_the_pool_closes() {
    prewarmed(2, &[], async |p| {
        p.open().await;
        until(|| p.spare_starts().len() == 2).await;
        let pids: Vec<i32> = p.spare_starts().iter().map(|spare| spare.pid).collect();
        assert!(pids.iter().all(|pid| alive(*pid)));
        p.pool.close().await;
        until(|| pids.iter().all(|pid| !alive(*pid))).await;
    });
}

#[test]
fn a_second_close_waits_for_the_starts_still_running_too() {
    run(async {
        let (held, release) = Promise::with_resolver();
        let prewarm: Prewarm = Rc::new(move |_, _| Box::pin(held.clone()));
        let pool = ClaudeSdkSparePool::new(pool_of(prewarm));
        pool.fill(&host(), 1, None);
        let closing = [pool.clone(), pool].map(|pool| Promise::spawn(async move { pool.close().await }));
        settle().await;
        assert!(closing.iter().all(|close| !close.is_settled()));
        release.resolve(Err(sdk_error(None)));
        for close in closing {
            close.await;
        }
    });
}
