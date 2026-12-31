//! From packages/agents/test/codex-judged-read-1186.test.ts: a plain-language rule may allow one
//! read through Orrery's own read tool, once, of the file Orrery verified and bound by identity.

use orrery_contracts::agents::{
    JudgePermission, JudgedDecision, PlainRuleAction, PlainRuleJudgeInput, PlainRuleJudgeOutcome, PlainRuleOutcome,
    PlainRuleReasonCode, PlainRuleVerdict,
};
use orrery_guards::judged_lane::{JudgedLaneOptions, judged_lane};
use orrery_guards::permissions::{PolicyLoad, load_effective_permission_policy};

use pretty_assertions::assert_eq;

use super::*;

const FILE: &str = "docs/a.md";

fn docs_rule() -> Value {
    json!({"match": {"kind": "read", "pathPrefix": "docs"}, "judge": {"criterion": "Reading the docs is fine."}})
}

fn policy_of(rules: Value) -> PermissionPolicy {
    let permissions = orrery_js::json::from_value(json!({"default": "ask", "rules": rules})).expect("a policy");
    let load = load_effective_permission_policy("codex", &permissions, &[], PolicyLoad::default());
    local(load).expect("a policy")
}

/// The judge's calls so far, and a judge that says a rule covers whatever it is asked, after `first`.
fn covers(first: impl Fn() + 'static) -> (Rc<RefCell<Vec<PlainRuleAction>>>, JudgePermission) {
    let calls: Rc<RefCell<Vec<PlainRuleAction>>> = Rc::default();
    let seen = calls.clone();
    let judge: JudgePermission = Rc::new(move |input: PlainRuleJudgeInput, _| {
        first();
        seen.borrow_mut().push(input.action.clone());
        let rule = input.rules.first().expect("a rule").clone();
        Box::pin(async move {
            Ok(PlainRuleJudgeOutcome {
                outcome: PlainRuleOutcome::Allow,
                verdict: PlainRuleVerdict::Covered,
                rule_id: Some(rule.rule_id),
                rule_revision: Some(rule.rule_revision),
                reason_code: Some(PlainRuleReasonCode::MatchesCriterion),
                verdicts: Vec::new(),
                judge_config_ref: "judge-ref".into(),
            })
        })
    });
    (calls, judge)
}

struct Judged {
    scene: Scene,
    /// What the judge had said each time the person was asked.
    asked: Rc<RefCell<Vec<Option<String>>>>,
}

impl Judged {
    fn new() -> Self {
        let scene = Scene::new();
        std::fs::create_dir(scene.at("docs")).expect("a folder");
        std::fs::write(scene.at(FILE), "# a\n").expect("a file");
        scene.seen.policy.replace(policy_of(json!([docs_rule()])));
        Judged {
            scene,
            asked: Rc::default(),
        }
    }

    fn options(&self, judge: Option<JudgePermission>, person: &'static str) -> CodexOrreryToolsOptions {
        let mut o = self.scene.options();
        let asked = self.asked.clone();
        o.ask_permission = Some(Rc::new(move |_, _, judged: Option<JudgedDecision>| {
            asked.borrow_mut().push(judged.map(|judged| judged.verdict));
            Box::pin(async move { Ok(Some(person.to_owned())) })
        }));
        o.judge_read = judge.map(|judge| {
            judged_lane(JudgedLaneOptions {
                judge,
                command: None,
                reload: o.policy.clone(),
                reads: true,
                local_host: true,
                io: None,
                redact: Rc::new(str::to_owned),
            })
        });
        o
    }

    fn read(&self, judge: Option<JudgePermission>) -> (String, bool) {
        self.read_at(FILE, judge)
    }

    fn read_at(&self, name: &str, judge: Option<JudgePermission>) -> (String, bool) {
        let params = call("read_file", json!({"file_path": self.scene.at(name)}));
        answered(&self.options(judge, "decline"), &params)
    }
}

#[test]
fn allows_a_read_by_a_matching_rule_once_showing_the_judge_only_the_workspace_relative_path() {
    let scene = Judged::new();
    let (calls, judge) = covers(|| {});
    let (text, success) = scene.read(Some(judge.clone()));
    assert!(success, "{text}");
    {
        let calls = calls.borrow();
        let action = &calls[0];
        assert_eq!(
            (action.kind.as_str(), action.title.as_str()),
            ("read", "Read docs/a.md")
        );
        assert_eq!(
            (action.locations.as_slice(), action.targets_verified),
            (&[FILE.to_owned()][..], true)
        );
        assert!(!format!("{action:?}").contains(&scene.scene.work));
    }
    assert!(scene.scene.seen.decisions.borrow().contains(&"fs:judged".to_owned()));
    let record = scene.scene.seen.records.borrow()[0].clone();
    assert_eq!((record.decision.as_str(), record.io.as_str()), ("judged", "bound"));
    // Once: the next read is judged again.
    scene.read(Some(judge));
    assert_eq!(calls.borrow().len(), 2);
}

#[test]
fn changes_nothing_without_the_judge_the_person_decides() {
    let scene = Judged::new();
    assert_eq!(scene.read(None), no(read_refusals::DECLINED));
    assert_eq!(*scene.asked.borrow(), [None]);
}

#[test]
fn refuses_a_hard_linked_target_without_contacting_the_judge_and_asks_the_person() {
    let scene = Judged::new();
    std::fs::hard_link(scene.scene.at(FILE), scene.scene.at("docs/b.md")).expect("a link");
    let (calls, judge) = covers(|| {});
    assert!(!scene.read(Some(judge)).1);
    assert!(calls.borrow().is_empty());
    assert_eq!(*scene.asked.borrow(), [Some("outside-envelope".to_owned())]);
}

#[cfg(unix)]
#[test]
fn never_judges_a_read_reached_through_a_link() {
    let scene = Judged::new();
    std::os::unix::fs::symlink(scene.scene.at(FILE), scene.scene.at("docs/via.md")).expect("a link");
    let (calls, judge) = covers(|| {});
    scene.read_at("docs/via.md", Some(judge));
    assert!(calls.borrow().is_empty());
    assert_eq!(scene.asked.borrow().len(), 1);
}

#[test]
fn refuses_a_file_swapped_while_the_judge_decided_reading_nothing_of_it() {
    let scene = Judged::new();
    let (file, other) = (scene.scene.at(FILE), scene.scene.at("docs/other.md"));
    let (calls, judge) = covers(move || {
        std::fs::write(&other, "swapped\n").expect("a file");
        std::fs::rename(&other, &file).expect("a swap");
    });
    let (text, success) = scene.read(Some(judge));
    assert_eq!(calls.borrow().len(), 1);
    assert!(!success && !text.contains("swapped"), "{text}");
}

// What a judged allow lets Orrery read (Cal on #1681): an inert fake reader stands in for the host's
// bound I/O, so these show the options the read is opened with, not the host's own enforcement
// (`owned_fs_io` checks the descriptor).

#[test]
fn asks_for_the_single_link_check_on_a_judged_read_and_returns_nothing_when_the_opened_file_fails_it() {
    let scene = Judged::new();
    let (_, judge) = covers(|| {});
    assert!(scene.read(Some(judge.clone())).1);
    let fs = &scene.scene.host.fs;
    assert!(fs.opened.take()[0].single_link);
    fs.refuse_single_link.set(true);
    assert_eq!(scene.read(Some(judge)), no(read_refusals::CHANGED));
    assert_eq!(fs.opened.borrow().len(), 1);
    assert_eq!(scene.scene.seen.outcomes.borrow().last(), Some(&"not-dispatched"));
}

#[test]
fn leaves_a_typed_or_a_persons_allow_as_it_was_with_no_single_link_requirement() {
    let scene = Judged::new();
    let fs = &scene.scene.host.fs;
    fs.refuse_single_link.set(true);
    let typed = policy_of(json!([{"match": {"kind": "read"}, "decision": "allow"}]));
    scene.scene.seen.policy.replace(typed);
    assert!(scene.read(Some(covers(|| {}).1)).1);
    scene.scene.seen.policy.replace(policy_of(json!([docs_rule()])));
    let params = call("read_file", json!({"file_path": scene.scene.at(FILE)}));
    assert!(answered(&scene.options(None, "accept"), &params).1);
    let single: Vec<bool> = fs.opened.borrow().iter().map(|options| options.single_link).collect();
    assert_eq!(single, [false, false]);
}

#[test]
fn is_closed_by_a_typed_ask_anywhere_and_a_deny_written_meanwhile_refuses_without_asking() {
    let scene = Judged::new();
    let ask = json!({"match": {"kind": "read", "titlePattern": "a\\.md"}, "decision": "ask"});
    scene.scene.seen.policy.replace(policy_of(json!([docs_rule(), ask])));
    let (calls, judge) = covers(|| {});
    scene.read(Some(judge));
    assert!(calls.borrow().is_empty());
    assert_eq!(scene.asked.take(), [Some("hard-boundary".to_owned())]);

    scene.scene.seen.policy.replace(policy_of(json!([docs_rule()])));
    let seen = scene.scene.seen.clone();
    let denied = policy_of(json!([{"match": {"kind": "read"}, "decision": "deny"}, docs_rule()]));
    let (_, denying) = covers(move || {
        seen.policy.replace(denied.clone());
    });
    assert_eq!(scene.read(Some(denying)), no(read_refusals::DENIED));
    assert!(scene.asked.borrow().is_empty());
}
