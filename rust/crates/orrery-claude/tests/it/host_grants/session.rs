//! Whole sessions over the stand-in: its `hostask` script asks about a host the way Claude Code's sandbox does
//! (straight to `canUseTool`, no hook), and it keeps each session's prompts, so a resume continues them. `bwrap`
//! and `socat` are stubs that only satisfy the sandbox's start check; nothing is sandboxed here. The judge is a
//! fake, and so is the person, who declines unless a test says otherwise.
//!
//! The TypeScript tests change the agent's configured rules in place under the session. Here a session has its own
//! copy of them, so those tests read the rules through `ClaudeSdkSessionOptions::load_policy`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{Promise, json};
use orrery_claude::host_grants::claude_sdk_host_grants_on;
use orrery_claude::permission_bridge::{CLAUDE_SANDBOX_HOST_ALLOW, denials};
use orrery_claude::remote::ClaudeSdkRemoteLaunch;
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::model::{ConfiguredPermissionPolicy, JudgedDecision};
use orrery_contracts::agents::{
    ConfigOptionValue, JudgePermission, LivePermissionMode, LiveSessionControl, LiveSessionControlKind,
    LiveSettingKind, OpenSessionSubagent, PermissionInvocation, PlainRuleJudgeInput, PlainRuleJudgeOutcome,
    PlainRuleOutcome, PlainRuleReasonCode, PlainRuleVerdict, ProtectedPaths,
};
use orrery_guards::permissions::{PolicyLoad, load_effective_permission_policy};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_testkit::{assert_includes, until};
use pretty_assertions::assert_eq;
use serde_json::Value;

use super::{Session, failure, restart_failure};
use crate::stand::{Heard, Stand, answer, begin, currents, history, stand, turn};
use crate::support::{agent, alive, stand_in};

const LOG: &str = "stand-in.log";
const SIDECAR: &str = "orrery.permissions.json";

fn host_rule(criterion: &str) -> Value {
    json!({
        "match": { "kind": "fetch" },
        "network": { "hosts": ["pkg.example.com"] },
        "judge": { "criterion": criterion },
    })
}

fn sidecar(rules: Value) -> String {
    stringify(&json!({ "agents": { "claude-sdk": { "rules": rules } } }))
}

fn fetches(decision: &str) -> String {
    sidecar(json!([{ "match": { "kind": "fetch" }, "decision": decision }]))
}

/// A judge that gives one answer, and what it was asked.
struct Judge {
    ask: JudgePermission,
    asked: Rc<RefCell<Vec<PlainRuleJudgeInput>>>,
}

impl Judge {
    fn answering(outcome: PlainRuleOutcome, verdict: PlainRuleVerdict, reason: PlainRuleReasonCode) -> Self {
        let asked: Rc<RefCell<Vec<PlainRuleJudgeInput>>> = Rc::default();
        let into = asked.clone();
        let ask: JudgePermission = Rc::new(move |input, _| {
            let rule = input.rules[0].clone();
            into.borrow_mut().push(input);
            let outcome = PlainRuleJudgeOutcome {
                outcome,
                verdict,
                rule_id: Some(rule.rule_id),
                rule_revision: Some(rule.rule_revision),
                reason_code: Some(reason),
                verdicts: Vec::new(),
                judge_config_ref: "judge-ref".to_owned(),
            };
            Box::pin(async move { Ok(outcome) })
        });
        Self { ask, asked }
    }

    fn covering() -> Self {
        Self::answering(
            PlainRuleOutcome::Allow,
            PlainRuleVerdict::Covered,
            PlainRuleReasonCode::MatchesCriterion,
        )
    }

    fn not_covering() -> Self {
        Self::answering(
            PlainRuleOutcome::NoMatch,
            PlainRuleVerdict::NotCovered,
            PlainRuleReasonCode::OutsideCriterion,
        )
    }

    /// The session's `network` judge, beside another that must never be asked about a host.
    fn judges(&self, o: &mut ClaudeSdkSessionOptions) {
        o.judge_permission = Some(Judge::covering().ask);
        o.judge_kinds.network = Some(self.ask.clone());
    }

    fn calls(&self) -> usize {
        self.asked.borrow().len()
    }
}

/// The option a person picks.
type Person = Rc<dyn Fn(Option<PermissionInvocation>) -> &'static str>;

fn picks(option: &'static str) -> Person {
    Rc::new(move |_| option)
}

/// A stand with the sandbox's tools, a workspace, an empty sidecar and the agent's configured rules.
struct Hosts<'a> {
    s: &'a Stand,
    configured: Rc<RefCell<ConfiguredPermissionPolicy>>,
}

struct Opened {
    session: Session,
    asked: Rc<RefCell<Vec<(RequestPermissionRequest, Option<JudgedDecision>)>>>,
    decisions: Rc<RefCell<Vec<String>>>,
}

fn hosts(test: impl AsyncFnOnce(&Hosts<'_>)) {
    stand(async |s| {
        let configured = json!({ "default": "ask", "rules": [host_rule(FETCHES_PACKAGES)] });
        let hosts = Hosts {
            s,
            configured: Rc::new(RefCell::new(from_value(configured).unwrap())),
        };
        for tool in ["bwrap", "socat"] {
            s.dir.script(&format!("bin/{tool}"), "exit 0");
        }
        for dir in ["ws", "transcripts"] {
            std::fs::create_dir(s.dir.join(dir)).unwrap();
        }
        hosts.write_sidecar(&stringify(&json!({ "agents": {} })));
        test(&hosts).await;
    });
}

const FETCHES_PACKAGES: &str = "May fetch packages from the package registry.";

impl Hosts<'_> {
    fn write_sidecar(&self, text: &str) {
        self.s.dir.write(SIDECAR, text);
    }

    /// The agent's configured rules, as they are now, over the sidecar.
    fn reads_the_rules_as_they_are_now(&self, o: &mut ClaudeSdkSessionOptions) {
        let (configured, files) = (self.configured.clone(), vec![self.s.dir.join(SIDECAR)]);
        o.load_policy = Some(Rc::new(move || {
            let (now, files) = (configured.borrow().clone(), files.clone());
            Box::pin(async move {
                load_effective_permission_policy("claude-sdk", &now, &files, PolicyLoad::default()).await
            })
        }));
    }

    fn take_the_rule_away(&self) {
        self.configured.borrow_mut().rules.clear();
    }

    async fn open(&self, person: Person, change: impl FnOnce(&mut ClaudeSdkSessionOptions)) -> Opened {
        let (path, transcripts, log) = (self.path(), self.s.dir.join("transcripts"), self.s.dir.join(LOG));
        let env = [
            ("PATH", path.as_str()),
            ("STAND_IN_TRANSCRIPTS", &transcripts),
            ("STAND_IN_LOG", &log),
        ];
        let (asked, decisions): (Rc<RefCell<Vec<_>>>, Rc<RefCell<Vec<_>>>) = Default::default();
        let (into_asked, into_decisions) = (asked.clone(), decisions.clone());
        let session = self.s.open_with(&env, |o| {
            o.agent = agent(json!({
                "cancelGraceMs": 2_000,
                "permissions": to_value(&*self.configured.borrow()),
                "claudeCode": { "settingSources": [], "sandbox": "on" },
            }));
            o.cwd = self.s.dir.join("ws");
            o.protected_paths = Some(ProtectedPaths {
                no_access: vec![self.s.dir.join("orrery")],
                ..ProtectedPaths::default()
            });
            o.permission_files = vec![self.s.dir.join(SIDECAR)];
            o.ask_permission = Some(Rc::new(move |request, invocation, advice| {
                into_asked.borrow_mut().push((request, advice));
                let picked = person(invocation).to_owned();
                Box::pin(async move { Ok(Some(picked)) })
            }));
            o.on_permission = Some(Rc::new(move |info| into_decisions.borrow_mut().push(info.decision)));
            change(o);
        });
        Opened {
            session: session.await,
            asked,
            decisions,
        }
    }

    /// A session whose host asks a judge that covers them decides, by the agent's rules as they are now.
    async fn judged(&self, network: &Judge) -> Opened {
        let change = |o: &mut ClaudeSdkSessionOptions| {
            network.judges(o);
            self.reads_the_rules_as_they_are_now(o);
        };
        self.open(picks("reject"), change).await
    }

    fn path(&self) -> String {
        format!("{}:{}", self.s.dir.join("bin"), std::env::var("PATH").unwrap())
    }

    /// The arguments of every Claude Code the stand-in saw start.
    fn launches(&self) -> Vec<Vec<String>> {
        self.s.argv(LOG)
    }

    /// Two Claude Codes started, the second on the first one's transcript.
    #[track_caller]
    fn assert_resumed(&self, transcript: &str) {
        let argv = self.launches();
        assert_eq!(argv.len(), 2);
        assert!(argv[1].contains(&format!("--resume={transcript}")), "{:?}", argv[1]);
    }
}

impl Opened {
    async fn ask_for(&self, host: &str) -> Value {
        answer(&self.session, &hostask(json!({ "host": host }))).await
    }

    async fn is_allowed(&self, host: &str) -> bool {
        self.ask_for(host).await["behavior"] == "allow"
    }

    fn asks(&self) -> usize {
        self.asked.borrow().len()
    }

    fn decided(&self) -> Vec<String> {
        self.decisions.borrow().clone()
    }
}

fn hostask(asks: Value) -> String {
    format!("hostask {}", stringify(&asks))
}

/// The last text Claude said in a turn.
async fn say(session: &Session, prompt: &str) -> String {
    let heard = Heard::of(session);
    turn(session, prompt).await.unwrap();
    heard.last()
}

async fn mode_of(session: &Session) -> Value {
    answer(session, "live").await["mode"].take()
}

async fn choose(session: &Session, id: &str, value: &str) {
    let value = ConfigOptionValue::Choice(value.to_owned());
    session.set_config_option(id, value).await.unwrap();
}

#[test]
fn lets_the_judge_allow_an_unlisted_host_for_the_claude_session_and_never_asks_a_person() {
    hosts(async |h| {
        let network = Judge::covering();
        let opened = h.open(picks("reject"), |o| network.judges(o)).await;
        let answer = opened.ask_for("PKG.example.com").await;
        assert_eq!(answer["behavior"], "allow");
        // Claude Code keeps the host on its own; Orrery never writes a rule for it.
        assert_eq!(answer.get("updatedPermissions"), None);
        assert_eq!(network.calls(), 1);
        let action = network.asked.borrow()[0].action.clone();
        assert_eq!(action.kind, "fetch");
        assert_eq!(action.network.unwrap().host, "pkg.example.com");
        assert_eq!(opened.decided(), ["judged:host-session"]);
        assert_eq!(opened.asks(), 0);
        // The grant holds while the policy does: the next prompt runs in the same Claude Code.
        assert_eq!(say(&opened.session, "hello").await, "you said: hello");
        assert_eq!(h.launches().len(), 1);
    });
}

#[test]
fn asks_a_person_about_a_host_no_judged_rule_allows_with_the_judges_view_when_it_gave_one() {
    hosts(async |h| {
        let network = Judge::covering();
        let judged = h.open(picks("reject"), |o| network.judges(o)).await;
        assert_includes(
            &judged.ask_for("other.example.com").await,
            json!({ "behavior": "deny", "message": denials::DECLINED }),
        );
        assert_eq!(network.calls(), 0);
        assert_eq!(judged.asks(), 1);
        assert_eq!(judged.asked.borrow()[0].1, None);

        let not_covering = Judge::not_covering();
        let refused = h.open(picks("reject"), |o| not_covering.judges(o)).await;
        assert!(!refused.is_allowed("pkg.example.com").await);
        assert_eq!(not_covering.calls(), 1);
        assert_eq!(refused.asks(), 1);
        let advice = refused.asked.borrow()[0].1.clone().unwrap();
        assert_eq!(advice.verdict, "not-covered");
        assert_eq!(refused.decided(), ["judged:advisory", "ask:reject_once"]);

        // No network judge: the person is the only one to ask.
        let none = h.open(picks("reject"), |_| {}).await;
        assert!(!none.is_allowed("pkg.example.com").await);
        assert_eq!(none.asks(), 1);
    });
}

#[test]
fn puts_the_host_to_a_person_on_a_card_that_says_the_yes_lasts_for_the_claude_session() {
    hosts(async |h| {
        let opened = h.open(picks("allow-session"), |_| {}).await;
        let reply = opened.ask_for("Other.example.com").await;
        assert_eq!(reply["behavior"], "allow");
        assert_eq!(reply.get("updatedPermissions"), None);
        let request = opened.asked.borrow()[0].0.clone();
        assert_eq!(
            request.tool_call.0["title"],
            "Let sandboxed commands reach other.example.com for the rest of this Claude session"
        );
        assert_eq!(
            to_value(&request.options),
            json!([
                { "optionId": "allow-session", "name": CLAUDE_SANDBOX_HOST_ALLOW, "kind": "allow_once" },
                { "optionId": "reject", "name": "Reject", "kind": "reject_once" },
            ])
        );
        assert_eq!(CLAUDE_SANDBOX_HOST_ALLOW, "Allow for this Claude session");
        assert_eq!(opened.decided(), ["ask:host-session"]);
        // The grant holds while the policy still asks: the next prompt runs in the same Claude Code.
        assert_eq!(say(&opened.session, "hello").await, "you said: hello");
        assert_eq!(h.launches().len(), 1);
    });
}

#[test]
fn restarts_claude_code_when_a_typed_deny_later_names_a_host_a_person_allowed() {
    hosts(async |h| {
        let opened = h.open(picks("allow-session"), |_| {}).await;
        let transcript = opened.session.acp_session_id().to_owned();
        assert!(opened.is_allowed("other.example.com").await);
        h.write_sidecar(&fetches("deny"));
        assert!(history(&opened.session).await.contains(&"history".to_owned()));
        h.assert_resumed(&transcript);
        // The new Claude Code holds nothing, and the deny refuses the host before anyone is asked.
        assert_includes(
            &opened.ask_for("other.example.com").await,
            json!({ "behavior": "deny", "message": denials::SANDBOX_NETWORK }),
        );
        assert_eq!(opened.asks(), 1);
    });
}

#[test]
fn refuses_a_host_with_the_persons_note() {
    hosts(async |h| {
        let person: Person = Rc::new(|invocation| {
            let note = invocation.and_then(|invocation| invocation.on_answer_note);
            note.expect("a place for a note")("not that one");
            "reject"
        });
        let declined = h.open(person, |_| {}).await;
        let says = format!("{} Their note: not that one", denials::DECLINED);
        assert_includes(
            &declined.ask_for("other.example.com").await,
            json!({ "behavior": "deny", "message": says }),
        );
    });
}

#[test]
fn refuses_a_host_with_nobody_to_ask() {
    hosts(async |h| {
        let refusal = json!({ "behavior": "deny", "message": denials::SANDBOX_NETWORK });
        let nobody = h.open(picks("reject"), |o| o.ask_permission = None).await;
        assert_includes(&nobody.ask_for("other.example.com").await, refusal.clone());
        // With neither a judge nor a person, host asks are not even on.
        assert_eq!(nobody.decided(), ["deny:sandbox-network"]);
        let judge_only = |o: &mut ClaudeSdkSessionOptions| {
            o.ask_permission = None;
            Judge::not_covering().judges(o);
        };
        let judge_only = h.open(picks("reject"), judge_only).await;
        assert_includes(&judge_only.ask_for("pkg.example.com").await, refusal);
        assert_eq!(judge_only.decided(), ["judged:advisory", "ask:no-answerer"]);
    });
}

#[test]
fn refuses_a_host_when_a_deny_was_written_while_the_card_was_open() {
    hosts(async |h| {
        let file = h.s.dir.join(SIDECAR);
        let person: Person = Rc::new(move |_| {
            std::fs::write(&file, fetches("deny")).unwrap();
            "allow-session"
        });
        let changed = h.open(person, |_| {}).await;
        assert_includes(
            &changed.ask_for("other.example.com").await,
            json!({ "behavior": "deny", "message": denials::CHANGED }),
        );
        assert_eq!(changed.decided(), ["ask:host-session:changed-since"]);
    });
}

/// Not a case of the TypeScript, which tests this only for a person's yes. The judge's lane reads the rules again
/// once the judge has answered; the bridge reads them once more as it hands the yes over.
#[test]
fn refuses_a_host_whose_rule_was_taken_away_after_the_judges_yes_was_checked() {
    hosts(async |h| {
        let network = Judge::covering();
        let (configured, asked, checked) = (h.configured.clone(), network.asked.clone(), Cell::new(false));
        let change = |o: &mut ClaudeSdkSessionOptions| {
            network.judges(o);
            h.reads_the_rules_as_they_are_now(o);
            let load = o.load_policy.take().unwrap();
            o.load_policy = Some(Rc::new(move || {
                if !asked.borrow().is_empty() && checked.replace(true) {
                    configured.borrow_mut().rules.clear();
                }
                load()
            }));
        };
        let opened = h.open(picks("allow-session"), change).await;
        assert_includes(
            &opened.ask_for("pkg.example.com").await,
            json!({ "behavior": "deny", "message": denials::SANDBOX_NETWORK }),
        );
        assert_eq!(opened.decided(), ["judged:changed-since"]);
        assert_eq!(opened.asks(), 0);
    });
}

/// A grant is the whole Claude Code process's, and a role held to stricter rules would share it.
#[test]
fn offers_no_host_grant_in_a_session_with_role_subagents_whoever_would_answer() {
    hosts(async |h| {
        let network = Judge::covering();
        let with_a_role = |o: &mut ClaudeSdkSessionOptions| {
            network.judges(o);
            o.subagents = vec![reviewer()];
        };
        let roles = h.open(picks("allow-session"), with_a_role).await;
        assert_includes(
            &roles.ask_for("pkg.example.com").await,
            json!({ "behavior": "deny", "message": denials::SANDBOX_NETWORK }),
        );
        assert!(!roles.is_allowed("other.example.com").await);
        assert_eq!(network.calls(), 0);
        assert_eq!(roles.asks(), 0);
        assert_eq!(roles.decided(), ["deny:sandbox-network", "deny:sandbox-network"]);

        // The same session without roles: the judge grants the covered host, the person the other.
        let plain = h.open(picks("allow-session"), |o| network.judges(o)).await;
        assert!(plain.is_allowed("pkg.example.com").await);
        assert!(plain.is_allowed("other.example.com").await);
        assert_eq!(plain.decided(), ["judged:host-session", "ask:host-session"]);
    });
}

fn reviewer() -> OpenSessionSubagent {
    OpenSessionSubagent {
        role: "reviewer".into(),
        agent_id: "review-agent".into(),
        permissions: from_value(json!({ "default": "deny", "rules": [] })).unwrap(),
        description: "Reviews a change".into(),
        prompt: "You review changes.".into(),
        tools: None,
        model: None,
        background: None,
    }
}

#[test]
fn is_on_only_with_the_sandbox_a_local_claude_code_no_role_subagents_and_a_network_judge_or_a_person_to_ask() {
    stand(async |s| {
        let base = s.options(&[]);
        let is_on = |changes: &[&dyn Fn(&mut ClaudeSdkSessionOptions)]| {
            let mut o = base.clone();
            o.agent = agent(json!({ "claudeCode": { "settingSources": [], "sandbox": "on" } }));
            for change in changes {
                change(&mut o);
            }
            claude_sdk_host_grants_on(&o)
        };
        let judge = |o: &mut ClaudeSdkSessionOptions| Judge::covering().judges(o);
        let person = |o: &mut ClaudeSdkSessionOptions| {
            o.ask_permission = Some(Rc::new(|_, _, _| Box::pin(async { Ok(None) })));
        };
        let no_sandbox = |o: &mut ClaudeSdkSessionOptions| {
            o.agent = agent(json!({ "claudeCode": { "settingSources": [], "sandbox": "off" } }));
        };
        let elsewhere = |o: &mut ClaudeSdkSessionOptions| {
            o.remote = Some(ClaudeSdkRemoteLaunch {
                host_id: "far".to_owned(),
                spawn: Rc::new(|_| panic!("nothing is started")),
                leave_on_end: Rc::new(|_| {}),
                stop: Rc::new(|_| Promise::resolved(Ok(()))),
            });
        };
        let a_role = |o: &mut ClaudeSdkSessionOptions| o.subagents = vec![reviewer()];
        for asked in [&judge as &dyn Fn(&mut ClaudeSdkSessionOptions), &person] {
            assert!(is_on(&[asked]));
            for off in [
                &no_sandbox as &dyn Fn(&mut ClaudeSdkSessionOptions),
                &elsewhere,
                &a_role,
            ] {
                assert!(!is_on(&[asked, off]));
            }
        }
        assert!(!is_on(&[&judge, &|o| o.judge_kinds.network = None]));
        assert!(!is_on(&[&judge, &|o| o.judge_permission = None]));
        assert!(!is_on(&[]));
    });
}

/// How a restarted Claude Code answers the host it was granted before.
enum Afresh {
    /// The judge was asked again and allows it.
    Judged,
    /// The judge no longer decides it: the person was asked and declines.
    Declined,
    /// Not asked here.
    Unasked,
}

/// A grant is made, the policy changed, and the next prompt goes to a new Claude Code on the same transcript.
async fn restarts_when(h: &Hosts<'_>, opened: Opened, network: &Judge, change: impl FnOnce(), afresh: Afresh) {
    let session = &opened.session;
    let (id, transcript) = (session.id().to_owned(), session.acp_session_id().to_owned());
    say(session, "hello before").await;
    assert!(opened.is_allowed("pkg.example.com").await);
    change();

    // The check before this prompt finds the grant gone: the prompt was never sent to the old Claude Code, so
    // the new one, resumed on the transcript, answers it.
    let seen = history(session).await;
    for prompt in ["hello before", "history"] {
        assert!(seen.iter().any(|seen| seen == prompt), "{prompt} is not in {seen:?}");
    }
    assert_eq!((session.id(), session.acp_session_id()), (&*id, &*transcript));
    h.assert_resumed(&transcript);
    // The new Claude Code holds no grant: its ask is decided afresh, by the policy as it is now.
    let (allowed, judged, asked) = match afresh {
        Afresh::Judged => (true, 2, 0),
        Afresh::Declined => (false, 1, 1),
        Afresh::Unasked => return assert_eq!(opened.asks(), 0),
    };
    assert_eq!(opened.is_allowed("pkg.example.com").await, allowed);
    assert_eq!((network.calls(), opened.asks()), (judged, asked));
}

#[test]
fn restarts_claude_code_on_its_transcript_when_the_rule_is_taken_away() {
    hosts(async |h| {
        let network = Judge::covering();
        let opened = h.judged(&network).await;
        restarts_when(h, opened, &network, || h.take_the_rule_away(), Afresh::Declined).await;
    });
}

#[test]
fn restarts_claude_code_on_its_transcript_when_the_rules_criterion_changes() {
    hosts(async |h| {
        let network = Judge::covering();
        let opened = h.judged(&network).await;
        let change = || h.configured.borrow_mut().rules[0] = from_value(host_rule("Only the mirror.")).unwrap();
        restarts_when(h, opened, &network, change, Afresh::Judged).await;
    });
}

#[test]
fn restarts_claude_code_on_its_transcript_when_a_typed_ask_rule_now_names_the_host() {
    hosts(async |h| {
        let network = Judge::covering();
        let opened = h.open(picks("reject"), |o| network.judges(o)).await;
        let change = || h.write_sidecar(&fetches("ask"));
        restarts_when(h, opened, &network, change, Afresh::Declined).await;
    });
}

#[test]
fn restarts_claude_code_on_its_transcript_when_the_sidecar_cannot_be_read() {
    hosts(async |h| {
        let network = Judge::covering();
        let opened = h.open(picks("reject"), |o| network.judges(o)).await;
        let change = || h.write_sidecar("{ not json");
        restarts_when(h, opened, &network, change, Afresh::Unasked).await;
    });
}

/// Until a turn that goes on holds the host, a command still using it.
async fn holds_the_host(heard: &Heard) {
    until(|| heard.texts().iter().any(|said| said.contains("\"allow\""))).await;
}

#[test]
fn stops_a_running_turn_whose_grant_stops_holding_and_the_session_goes_on() {
    hosts(async |h| {
        let session = h.judged(&Judge::covering()).await.session;
        let heard = Heard::of(&session);
        let turn = begin(&session, &hostask(json!({ "host": "pkg.example.com", "hold": true })));
        holds_the_host(&heard).await;
        h.take_the_rule_away();
        let error = failure(turn.await);
        assert!(error.is_orrery());
        assert_eq!(error.detail("hostGrantRevoked"), Some(&json!(true)));
        assert_eq!(say(&session, "hello again").await, "you said: hello again");
        assert_eq!(h.launches().len(), 2);
        // Every update, from either Claude Code, carries the one session id.
        assert!(heard.events().iter().all(|event| event.session_id == session.id()));
    });
}

/// A close gives Claude Code its grace, during which a command of the turn that runs may go on using the host.
#[test]
fn stops_a_closing_claude_code_whose_grant_stops_holding_without_waiting_for_its_grace() {
    hosts(async |h| {
        let stubborn = |o: &mut ClaudeSdkSessionOptions| {
            Judge::covering().judges(o);
            h.reads_the_rules_as_they_are_now(o);
            o.preflight.env.insert("STAND_IN_STUBBORN".to_owned(), "1".to_owned());
            o.exit_grace_ms = 15_000;
        };
        let session = h.open(picks("reject"), stubborn).await.session;
        let heard = Heard::of(&session);
        let turn = begin(&session, &hostask(json!({ "host": "pkg.example.com", "hold": true })));
        holds_the_host(&heard).await;
        let closing = Instant::now();
        let closed = Promise::spawn(async move { session.close().await });
        h.take_the_rule_away();
        assert_eq!(failure(turn.await).detail("hostGrantRevoked"), Some(&json!(true)));
        closed.await.unwrap();
        assert!(closing.elapsed() < Duration::from_secs(10), "{:?}", closing.elapsed());
    });
}

/// The stand-in starts a long `sleep` in its process group, as a command would. Unlike a normal close (#1951), a
/// revoked grant takes the whole group.
#[test]
fn starts_the_new_claude_code_only_after_the_old_ones_commands_are_gone_too() {
    hosts(async |h| {
        let with_a_command = |o: &mut ClaudeSdkSessionOptions| {
            Judge::covering().judges(o);
            h.reads_the_rules_as_they_are_now(o);
            o.preflight.env.insert("STAND_IN_DESCENDANT".to_owned(), "1".to_owned());
        };
        let opened = h.open(picks("reject"), with_a_command).await;
        assert!(opened.is_allowed("pkg.example.com").await);
        h.take_the_rule_away();
        say(&opened.session, "hello").await;
        let commands: Vec<i32> = from_value(h.s.logged(LOG, "descendant").into()).unwrap();
        let [first, second] = commands[..] else {
            panic!("a command of each Claude Code: {commands:?}")
        };
        assert!(!alive(first));
        // The second outlives the session's normal close, so the test ends it.
        let _gone = orrery_sys::process::kill(second, 9);
    });
}

#[test]
fn puts_the_sessions_model_and_effort_back_on_the_restarted_claude_code() {
    hosts(async |h| {
        let opened = h.judged(&Judge::covering()).await;
        choose(&opened.session, "model", "sonnet").await;
        choose(&opened.session, "effort", "high").await;
        assert!(opened.is_allowed("pkg.example.com").await);
        h.take_the_rule_away();
        let state = answer(&opened.session, "config").await;
        assert_eq!(h.launches().len(), 2);
        assert_includes(&state, json!({ "model": "sonnet", "effort": "high" }));
        assert_eq!(currents(&opened.session), ["sonnet", "high"]);
    });
}

#[test]
fn offers_live_controls_through_the_restart_and_a_steps_mode_outlives_it_until_its_put_back() {
    hosts(async |h| {
        let opened = h.judged(&Judge::covering()).await;
        let live = opened.session.live_controls().unwrap();
        assert!(live.kinds().contains(&LiveSessionControlKind::PermissionMode));
        let checkpoint = live.checkpoint().unwrap();
        let plan = LiveSessionControl::PermissionMode {
            mode: LivePermissionMode::Plan,
        };
        live.apply(plan, None).await.unwrap();
        assert!(opened.is_allowed("pkg.example.com").await);
        h.take_the_rule_away();
        // The restarted Claude Code runs in the step's mode, not the default a new one starts in.
        assert_eq!(mode_of(&opened.session).await, "plan");
        assert_eq!(h.launches().len(), 2);
        let mode = live.diagnostics().await.unwrap().permission_mode;
        assert_eq!(mode.as_deref(), Some("plan"));
        let restored = checkpoint.restore().await.unwrap();
        let kinds: Vec<_> = restored.iter().map(|restored| restored.kind).collect();
        assert_eq!(kinds, [LiveSettingKind::PermissionMode]);
        assert_eq!(mode_of(&opened.session).await, "default");
    });
}

#[test]
fn ends_the_session_when_the_restarted_claude_code_cannot_take_the_model_back() {
    hosts(async |h| {
        // Only a resumed Claude Code refuses model and effort changes.
        let script = format!(
            "case \"$*\" in *--resume*) export STAND_IN_REFUSE_CONFIG=1;; esac\nexec \"{}\" \"$@\"",
            stand_in()
        );
        let refusing = |o: &mut ClaudeSdkSessionOptions| {
            Judge::covering().judges(o);
            h.reads_the_rules_as_they_are_now(o);
            o.preflight.executable = h.s.dir.script("claude", &script);
        };
        let opened = h.open(picks("reject"), refusing).await;
        choose(&opened.session, "model", "sonnet").await;
        assert!(opened.is_allowed("pkg.example.com").await);
        h.take_the_rule_away();
        restart_failure(turn(&opened.session, "hello").await, "failed");
        opened.session.closed().await;
        restart_failure(turn(&opened.session, "hello").await, "failed");
    });
}

#[test]
fn ends_the_session_when_claude_code_cannot_be_started_again_on_its_transcript() {
    hosts(async |h| {
        let opened = h.judged(&Judge::covering()).await;
        assert!(opened.is_allowed("pkg.example.com").await);
        let transcript = format!("transcripts/{}", opened.session.acp_session_id());
        std::fs::remove_file(h.s.dir.join(&transcript)).unwrap();
        h.take_the_rule_away();
        restart_failure(turn(&opened.session, "hello").await, "failed");
        opened.session.closed().await;
    });
}

#[test]
fn closes_once_with_the_claude_code_it_is_running() {
    hosts(async |h| {
        let opened = h.judged(&Judge::covering()).await;
        let session = &opened.session;
        assert!(opened.is_allowed("pkg.example.com").await);
        h.take_the_rule_away();
        say(session, "hello").await;
        session.close().await.unwrap();
        session.closed().await;
        // Both Claude Codes were real processes here: both confirmed gone.
        session.terminated().unwrap().await.unwrap();
        let ended = failure(turn(session, "hello").await);
        assert!(ended.message().contains("ended"), "{ended:?}");
    });
}
