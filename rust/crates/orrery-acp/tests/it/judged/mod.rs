//! Plain-language rules in a session (#701): a read or a write that Orrery performs itself, for a real ACP agent
//! over stdio that asks for it, with a judge standing in for the real one.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::Result;
use orrery_contracts::agents::{
    FsOutcomeRecorder, JudgeKinds, JudgePermission, PermissionRuleRecord, PlainRuleJudgeInput, PlainRuleJudgeOutcome,
    PlainRuleOutcome, PlainRuleReasonCode, PlainRuleVerdict, PromptOptions, ProtectedPaths,
};
use orrery_model::permission::JudgedDecision;
use orrery_testkit::TempWorkspace;
use serde_json::{Value, json};

use crate::common::{Here, node_agent, open, options, typed};
use crate::owned_fs::setup::{at, root};

mod edit;
mod read;

/// A dummy secret value for the session: never a real credential.
const DUMMY_SECRET: &str = "dummy-s3cret-701";

/// Answers `covered` for the first rule it is sent, or what `says` makes of that, and keeps what it was asked.
struct FakeJudge {
    asked: RefCell<Vec<PlainRuleJudgeInput>>,
    says: Box<dyn Fn(PlainRuleJudgeOutcome) -> PlainRuleJudgeOutcome>,
}

impl FakeJudge {
    fn covering() -> Rc<Self> {
        Self::saying(|covered| covered)
    }

    fn saying(says: impl Fn(PlainRuleJudgeOutcome) -> PlainRuleJudgeOutcome + 'static) -> Rc<Self> {
        Rc::new(FakeJudge {
            asked: RefCell::default(),
            says: Box::new(says),
        })
    }

    fn judge(self: &Rc<Self>) -> JudgePermission {
        let this = self.clone();
        Rc::new(move |input, _| {
            let rule = &input.rules[0];
            let answer = (this.says)(PlainRuleJudgeOutcome {
                outcome: PlainRuleOutcome::Allow,
                verdict: PlainRuleVerdict::Covered,
                rule_id: Some(rule.rule_id.clone()),
                rule_revision: Some(rule.rule_revision.clone()),
                reason_code: Some(PlainRuleReasonCode::MatchesCriterion),
                verdicts: vec![],
                judge_config_ref: "judge-ref".into(),
            });
            this.asked.borrow_mut().push(input);
            Box::pin(async move { Ok(answer) })
        })
    }

    fn calls(&self) -> usize {
        self.asked.borrow().len()
    }
}

/// A workspace with `docs/a.md`, and a session in it whose policy asks, but for one judged rule.
struct Judged {
    dir: TempWorkspace,
    /// What is not the agent's to see: its log, the secret and the permission sidecar.
    beside: TempWorkspace,
    rule: Value,
    judge: Option<JudgePermission>,
    kinds: JudgeKinds,
    /// The option the person picks, or nobody answers.
    answer: Option<&'static str>,
    /// Gives the session a secret whose value is [`DUMMY_SECRET`].
    secret: bool,
    /// After the decision, before the I/O (while it is recorded).
    before_io: Option<Rc<dyn Fn()>>,
    prompt: String,
}

impl Judged {
    fn new(rule: Value, content: &str) -> Self {
        let dir = TempWorkspace::new();
        dir.write("docs/a.md", content);
        dir.write(&format!("docs/{DUMMY_SECRET}.md"), content);
        let beside = TempWorkspace::new();
        beside.write("token", DUMMY_SECRET);
        Judged {
            dir,
            beside,
            rule,
            judge: None,
            kinds: JudgeKinds::default(),
            answer: None,
            secret: false,
            before_io: None,
            prompt: "go".to_owned(),
        }
    }

    fn judged_by(mut self, judge: &Rc<FakeJudge>) -> Self {
        self.judge = Some(judge.judge());
        self
    }

    fn answered(mut self, answer: &'static str) -> Self {
        self.answer = Some(answer);
        self
    }

    fn sidecar(&self) -> String {
        at(&self.beside, "permissions.json")
    }

    /// One turn, in which the agent sends `op` about `path` of the workspace.
    async fn turn(&self, op: &str, path: &str) -> Turn {
        let path = at(&self.dir, path);
        let op = match op {
            "read" => json!({ "read": path }),
            "write" => json!({ "write": path, "content": "written\n" }),
            // A read the agent would do itself.
            _ => json!({ "ask": "read", "title": format!("Read {path}"), "paths": [path] }),
        };
        let (ops, log) = (json!([op]).to_string(), at(&self.beside, "results.json"));
        let spec = json!({ "permissions": { "default": "ask", "rules": [self.rule] } });
        let mut agent = node_agent("prober", "probing", &[("OPS", &ops), ("RESULT_LOG", &log)], spec);
        if self.secret {
            let token = typed(json!({ "secret": "dummy" }));
            agent.env.insert("DUMMY_TOKEN".to_owned(), token);
        }

        let mut options = options(&Here::new(), agent);
        options.cwd = root(&self.dir);
        options.protected_paths = Some(ProtectedPaths::default());
        options.permission_files = Some(vec![self.sidecar()]);
        if self.secret {
            let token = json!({ "host": "local", "provider": "file", "path": at(&self.beside, "token") });
            options.secrets = Some(typed(json!({ "dummy": token })));
            options.authorize_secret_use = Some(Rc::new(|_| Box::pin(async { Ok(()) })));
        }
        options.judge_permission = self.judge.clone();
        options.judge_kinds = Some(self.kinds.clone());
        if let Some(before_io) = self.before_io.clone() {
            options.record_fs_operation = Some(Rc::new(move |_| {
                before_io();
                let recorder: FsOutcomeRecorder = Rc::new(|_| Box::pin(async { Ok(()) }));
                Box::pin(async { Ok(recorder) })
            }));
        }
        let turn = Rc::new(RefCell::new(Turn::default()));
        let decided = turn.clone();
        options.on_permission = Some(Rc::new(move |info| {
            let mut turn = decided.borrow_mut();
            turn.decisions.push(info.decision);
            turn.rules.push(info.rule);
        }));
        let (asked, answer) = (turn.clone(), self.answer.map(str::to_owned));
        options.ask_permission = Some(Rc::new(move |_, _, judged| {
            asked.borrow_mut().asked.push(judged);
            let answer: Result<_> = Ok(answer.clone());
            Box::pin(async { answer })
        }));

        let session = open(options).await;
        let ended = session
            .prompt(self.prompt.clone().into(), PromptOptions::default())
            .await;
        session.close().await.expect("the end of the session");
        ended.expect("a turn");
        let mut turn = turn.take();
        let log = std::fs::read_to_string(log).expect("what came back");
        let outcomes: [Value; 1] = typed(orrery_js::json::parse(&log).expect("JSON"));
        [turn.outcome] = outcomes;
        turn
    }

    /// What `docs/a.md` holds now.
    fn content(&self) -> String {
        self.dir.read("docs/a.md")
    }
}

#[derive(Default)]
struct Turn {
    /// `{ result }` or `{ error }`, as the agent got it.
    outcome: Value,
    decisions: Vec<String>,
    rules: Vec<Option<PermissionRuleRecord>>,
    /// What the judge had said, for each ask that went to the person.
    asked: Vec<Option<JudgedDecision>>,
}

impl Turn {
    #[track_caller]
    fn refused(&self) {
        assert!(self.outcome.get("error").is_some(), "{}", self.outcome);
    }

    /// The verdict that came with the one ask.
    #[track_caller]
    fn verdict(&self) -> &str {
        let [Some(judged)] = &self.asked[..] else {
            panic!("not one judged ask: {:?}", self.asked)
        };
        &judged.verdict
    }
}
