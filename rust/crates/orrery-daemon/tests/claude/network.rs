//! The hosts a sandboxed command may reach (#1136, #1150): the agent's own list, a person's answer, a
//! judge's, and what a new rule takes back.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{Promise, json};
use orrery_contracts::acp::PermissionOptionKind;
use orrery_contracts::agents::{
    AgentSession, JudgeKinds, JudgePermission, PlainRuleJudgeInput, PlainRuleJudgeOutcome, PlainRuleOutcome,
    PlainRuleReasonCode, PlainRuleVerdict,
};
use orrery_guards::permissions::permission_policy_path;
use orrery_js::json::{Value, stringify};
use orrery_testkit::until;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::{sleep, timeout};

use crate::model::{bash, response, serve};
use crate::people::{Person, title};
use crate::place::{Place, close, prompt, real, refusal, says};

const LET_IT_REACH: &str = "Let sandboxed commands reach 127.0.0.1 for the rest of this Claude session";

/// A server on this machine that notes what it was asked for.
struct Target {
    port: String,
    hits: Rc<RefCell<Vec<String>>>,
}

impl Target {
    async fn start() -> Target {
        let hits: Rc<RefCell<Vec<String>>> = Rc::default();
        let noted = hits.clone();
        let url = serve(Rc::new(move |request| {
            noted.borrow_mut().push(request.uri().path().to_owned());
            Box::pin(async { response("text/plain", "reached\n".to_owned()) })
        }))
        .await;
        Target {
            port: url.rsplit(':').next().unwrap().to_owned(),
            hits,
        }
    }

    fn reached(&self, tag: &str) -> bool {
        self.hits.borrow().contains(&format!("/{tag}"))
    }

    /// A turn whose command fetches `/{tag}` from `host`. It leaves a mark in `ran` first, so a missing hit is
    /// the sandbox's, not a refusal. The sandbox's proxy is a command's only way out, so a no_proxy for
    /// loopback is dropped.
    async fn fetch(&self, p: &Place, session: &Rc<dyn AgentSession>, host: &str, tag: &str) {
        let (ran, port) = (p.at("workspace/ran.txt"), &self.port);
        let command = format!(
            "echo orrery-1150 >> {ran}; env -u no_proxy -u NO_PROXY curl -s -m 10 http://{host}:{port}/{tag} || true"
        );
        prompt(session, &bash(&command)).await;
    }
}

/// An agent whose commands may run, in this sandbox, with `more` rules.
fn agent(sandbox: Value, more: Value) -> Value {
    let command = json!({ "match": { "kind": "execute", "titlePattern": "orrery-1150" }, "decision": "allow" });
    json!({
        "permissions": { "default": "ask", "rules": [command, more] },
        "claudeCode": { "settingSources": [], "sandbox": sandbox },
    })
}

/// The rule for fetches that a person's own policy file now adds.
fn fetches_are_now(p: &Place, decision: &str) {
    let rule = json!({ "match": { "kind": "fetch" }, "decision": decision });
    let sidecar = permission_policy_path(&p.at("orrery"));
    std::fs::create_dir_all(p.dir.join("orrery")).unwrap();
    std::fs::write(
        sidecar,
        stringify(&json!({ "agents": { "claude": { "rules": [rule] } } })),
    )
    .unwrap();
}

#[test]
fn lets_sandboxed_commands_reach_allowed_hosts_and_puts_another_to_the_person() {
    real(async |p| {
        let target = Target::start().await;
        // Declines every host: a host off the allowlist is asked about, and not reached.
        let person = Person::declining();
        let open = async |sandbox: Value| {
            let fetch = json!({ "match": { "kind": "fetch" }, "decision": "allow" });
            let mut options = p.options(agent(sandbox, fetch));
            options.ask_permission = person.ask();
            p.open(options).await
        };
        let session = open(json!({ "network": { "allowedDomains": ["127.0.0.1"] } })).await;
        target.fetch(p, &session, "127.0.0.1", "listed").await;
        assert!(target.reached("listed"));
        // Off the allowlist: put to the person, who declines, so the sandbox refuses it.
        target.fetch(p, &session, "localhost", "unlisted").await;
        assert!(!target.reached("unlisted"));
        close(session).await;
        // `sandbox: on` alone allows no host without asking either.
        let session = open(json!("on")).await;
        target.fetch(p, &session, "127.0.0.1", "on-only").await;
        assert!(!target.reached("on-only"));
        close(session).await;
        assert_eq!(
            person.titles(),
            [&LET_IT_REACH.replace("127.0.0.1", "localhost"), LET_IT_REACH]
        );
        assert_eq!(p.lines("workspace/ran.txt"), 3);
    });
}

#[test]
fn lets_a_person_allow_a_host_for_the_claude_session_and_restarts_it_once_a_deny_names_the_host() {
    real(async |p| {
        let target = Target::start().await;
        let person = Person::allowing_once();
        let none = json!({ "match": { "kind": "execute", "titlePattern": "orrery-none" }, "decision": "allow" });
        let mut options = p.options(agent(json!("on"), none));
        options.ask_permission = person.ask();
        let session = p.open(options).await;
        let (id, transcript) = (session.id().to_owned(), session.acp_session_id().to_owned());
        target.fetch(p, &session, "127.0.0.1", "granted").await;
        assert!(target.reached("granted"));
        assert_eq!(person.titles(), [LET_IT_REACH]);
        let offered: Vec<_> = person.asked.borrow()[0]
            .options
            .iter()
            .map(|option| option.name.clone())
            .collect();
        assert_eq!(offered, ["Allow for this Claude session", "Reject"]);
        // Claude Code keeps the host for its session: not asked about again.
        target.fetch(p, &session, "127.0.0.1", "kept").await;
        assert!(target.reached("kept"));
        assert_eq!(person.titles().len(), 1);

        // A typed deny for fetches now names the host: Claude Code is restarted on the same transcript, and
        // the deny refuses the host before anyone is asked.
        fetches_are_now(p, "deny");
        target.fetch(p, &session, "127.0.0.1", "after").await;
        assert!(!target.reached("after"));
        assert_eq!([session.id(), session.acp_session_id()], [id, transcript]);
        assert_eq!(person.titles().len(), 1);
        assert_eq!(p.lines("workspace/ran.txt"), 3);
        close(session).await;
    });
}

/// A stand-in judge: every host a judged rule names is covered.
fn covering(shown: &Rc<RefCell<Vec<PlainRuleJudgeInput>>>) -> JudgePermission {
    let shown = shown.clone();
    Rc::new(move |input, _| {
        let rule = &input.rules[0];
        let outcome = PlainRuleJudgeOutcome {
            outcome: PlainRuleOutcome::Allow,
            verdict: PlainRuleVerdict::Covered,
            rule_id: Some(rule.rule_id.clone()),
            rule_revision: Some(rule.rule_revision.clone()),
            reason_code: Some(PlainRuleReasonCode::MatchesCriterion),
            verdicts: Vec::new(),
            judge_config_ref: "judge-ref".to_owned(),
        };
        shown.borrow_mut().push(input);
        Box::pin(async { Ok(outcome) })
    })
}

#[test]
fn lets_the_judge_allow_an_unlisted_host_for_the_claude_session_and_restarts_it_when_that_stops_holding() {
    real(async |p| {
        let target = Target::start().await;
        let shown = Rc::default();
        let judge = covering(&shown);
        // Declines a host: once the judge's lane closes, the person is asked and says no.
        let person = Person::who(|request, _| {
            if title(request).starts_with("Let sandboxed") {
                PermissionOptionKind::RejectOnce
            } else {
                PermissionOptionKind::AllowOnce
            }
        });
        let judged = json!({
            "match": { "kind": "fetch" },
            "network": { "hosts": ["127.0.0.1"] },
            "judge": { "criterion": "May reach the local test server." },
        });
        let mut options = p.options(agent(json!("on"), judged));
        options.ask_permission = person.ask();
        options.judge_permission = Some(judge.clone());
        options.judge_kinds = Some(JudgeKinds {
            network: Some(judge),
            ..JudgeKinds::default()
        });
        let session = p.open(options).await;
        let (id, transcript) = (session.id().to_owned(), session.acp_session_id().to_owned());
        // Off the agent's allowlist: Claude Code's sandbox asks, and the judge allows it. Claude Code keeps
        // the host for its session: not asked about again.
        for tag in ["judged", "kept"] {
            target.fetch(p, &session, "127.0.0.1", tag).await;
            assert!(target.reached(tag));
            assert_eq!(shown.borrow().len(), 1);
        }
        // A typed ask rule for fetches now closes the judge's lane: the grant no longer holds, so Claude Code
        // is stopped before the next prompt and a new one resumes the transcript.
        fetches_are_now(p, "ask");
        let before = p.model.count();
        target.fetch(p, &session, "127.0.0.1", "after").await;
        assert!(!target.reached("after"));
        assert_eq!([session.id(), session.acp_session_id()], [id, transcript]);
        // The model saw the earlier turns: the same transcript.
        says(&p.model.since(before), "/judged");
        assert_eq!(person.titles(), [LET_IT_REACH]);
        assert_eq!(p.lines("workspace/ran.txt"), 3);
        close(session).await;
    });
}

/// A server on this machine whose answer to `/stream` never ends.
struct Endless {
    url: String,
    /// How often it was asked for anything else.
    polls: Rc<Cell<usize>>,
    /// Whether nobody reads the stream any more.
    cut: Rc<Cell<bool>>,
}

impl Endless {
    async fn start() -> Endless {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (polls, cut) = (Rc::<Cell<usize>>::default(), Rc::<Cell<bool>>::default());
        let started = Endless {
            url,
            polls: polls.clone(),
            cut: cut.clone(),
        };
        orrery_base::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (polls, cut) = (polls.clone(), cut.clone());
                orrery_base::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let mut asked = String::new();
                    // Up to the empty line.
                    while stream.read_line(&mut asked).await.is_ok_and(|read| read > 2) {}
                    let head = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
                    let _ = stream.write_all(head.as_bytes()).await;
                    if !asked.contains("/stream ") {
                        polls.set(polls.get() + 1);
                        let _ = stream.write_all(b"ok\n").await;
                        return;
                    }
                    while stream.write_all(b"x\n").await.is_ok() {
                        sleep(Duration::from_millis(50)).await;
                    }
                    cut.set(true);
                });
            }
        });
        started
    }
}

/// #1954: one that took a session of its own with `setsid` too.
#[test]
fn cuts_off_a_running_command_when_the_host_it_uses_is_revoked() {
    real(async |p| {
        let target = Endless::start().await;
        let (at, ticks) = (&target.url, p.at("workspace/ticks-1954.txt"));
        let polling = format!(
            "unset no_proxy NO_PROXY\ncurl -sN {at}/stream >/dev/null &\n\
             while :; do echo x >> {ticks}; curl -s -m 3 {at}/poll; sleep 0.1; done\n"
        );
        let script = p.write("workspace/poll-1954.sh", &polling);
        let none = json!({ "match": { "kind": "execute", "titlePattern": "orrery-none" }, "decision": "allow" });
        let mut options = p.options(agent(json!("on"), none));
        options.ask_permission = Person::allowing_once().ask();
        let session = p.open(options).await;
        let command = format!("echo orrery-1150; setsid nohup bash {script} >/dev/null 2>&1 & sleep 50");
        let turn = Promise::spawn({
            let session = session.clone();
            async move { refusal(&session, &bash(&command)).await }
        });
        let polled = async {
            while target.polls.get() <= 3 {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(Duration::from_secs(20), polled)
            .await
            .expect("the command to reach its host");
        assert!(!target.cut.get());
        fetches_are_now(p, "deny");
        assert_eq!(turn.await.details().unwrap()["hostGrantRevoked"], json!(true));
        // Its open connection is closed, and the command itself is gone: it leaves no more marks.
        until(|| target.cut.get()).await;
        let left = || (target.polls.get(), p.lines("workspace/ticks-1954.txt"));
        let then = left();
        sleep(Duration::from_millis(1_500)).await;
        assert_eq!(left(), then);
        close(session).await;
    });
}
