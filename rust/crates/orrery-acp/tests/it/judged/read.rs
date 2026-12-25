//! Where a plain-language rule may allow a read (#701 activation review): only a read Orrery performs itself
//! (`fs/read_text_file`), of the file it verified and then reads. The same read asked for by the agent in its own
//! permission request, which the agent carries out itself, goes to the person and the judge is not asked.
//!
//! From packages/agents/test/judged-read-session-701.test.ts.

use std::fs;
use std::rc::Rc;

use orrery_contracts::agents::{PlainRuleJudgeOutcome, PlainRuleOutcome, PlainRuleReasonCode, PlainRuleVerdict};
use orrery_core::memory::{BriefOptions, compose_brief};
use orrery_model::permission::PermissionBasis;
use orrery_testkit::{TempWorkspace, local};
use serde_json::{Value, json};

use super::{DUMMY_SECRET, FakeJudge, Judged, Turn};
use crate::common::typed;

fn reading() -> Judged {
    let docs =
        json!({ "match": { "kind": "read", "scope": "workspace" }, "judge": { "criterion": "Reading the docs." } });
    Judged::new(docs, "hello\n")
}

fn hello() -> Value {
    json!({ "result": { "content": "hello\n" } })
}

/// A turn whose read the judge allowed, with `change` made after that and before the I/O.
async fn changed_before_io(session: Judged, change: impl Fn() + 'static) -> Turn {
    let judge = FakeJudge::covering();
    let mut session = session.judged_by(&judge);
    session.before_io = Some(Rc::new(change));
    let turn = session.turn("read", "docs/a.md").await;
    assert_eq!(judge.calls(), 1);
    assert_eq!(turn.decisions, ["fs:judged"]);
    turn
}

#[test]
fn allows_orrerys_own_read_of_a_verified_file_once_with_nobody_asked() {
    local(async {
        let judge = FakeJudge::covering();
        let turn = reading().judged_by(&judge).turn("read", "docs/a.md").await;
        assert!(turn.asked.is_empty());
        assert_eq!(turn.outcome, hello());
        assert_eq!(turn.decisions, ["fs:judged"]);
        let rule = turn.rules[0].as_ref().unwrap();
        assert_eq!(rule.basis, PermissionBasis::Judged);
        let recorded = rule.judge.as_ref().unwrap();
        assert_eq!(
            (recorded.verdict.as_str(), recorded.rule_id.as_deref()),
            ("covered", Some("config:0"))
        );
        let asked = judge.asked.borrow();
        let action = &asked[0].action;
        assert_eq!(action.kind, "read");
        assert_eq!(action.locations, ["docs/a.md"]);
        assert!(action.targets_verified);
        // Orrery's own label for the read, never the agent's wording.
        assert_eq!(action.title, "Read docs/a.md");
    });
}

#[test]
fn builds_the_judges_request_without_the_steps_project_memory_brief() {
    local(async {
        let entry = typed(json!({
            "id": "mem_1",
            "kind": "convention",
            "owner": { "kind": "shared" },
            "place": { "kind": "everywhere" },
            "text": "MEMORY-NOTE-1396 the team reads docs before editing",
            "sources": [{ "kind": "statement", "ref": "local-owner" }],
            "trust": "stated",
            "level": "L1",
            "status": "active",
            "visibility": "shareable",
            "validFrom": "2026-12-01T00:00:00.000Z",
            "supersedes": [],
            "copies": [],
            "origin": { "kind": "person", "actor": "local-owner" },
            "createdAt": "2026-12-01T00:00:00.000Z",
            "updatedAt": "2026-12-01T00:00:00.000Z",
        }));
        let brief = compose_brief(&[entry], &BriefOptions::at("2026-12-02T00:00:00.000Z"));
        let brief = brief.unwrap().expect("a brief").text;
        assert!(brief.contains("MEMORY-NOTE-1396") && brief.contains("What Orrery remembers"));
        let judge = FakeJudge::covering();
        let mut session = reading().judged_by(&judge);
        session.prompt = format!("go\n\n{brief}");
        assert_eq!(session.turn("read", "docs/a.md").await.decisions, ["fs:judged"]);
        let request = format!("{:?}", judge.asked.borrow()[0]);
        assert!(!request.contains("MEMORY-NOTE-1396") && !request.contains("What Orrery remembers"));
    });
}

#[test]
fn asks_the_person_with_the_judges_reason_when_the_judge_does_not_allow_it() {
    local(async {
        let judge = FakeJudge::saying(|covered| PlainRuleJudgeOutcome {
            outcome: PlainRuleOutcome::NoMatch,
            verdict: PlainRuleVerdict::NotCovered,
            reason_code: Some(PlainRuleReasonCode::OutsideCriterion),
            ..covered
        });
        let session = reading().judged_by(&judge).answered("reject");
        let turn = session.turn("read", "docs/a.md").await;
        assert_eq!(turn.verdict(), "not-covered");
        let judged = turn.asked[0].as_ref().unwrap();
        assert_eq!(judged.reason_code.as_deref(), Some("outside-criterion"));
        turn.refused();
    });
}

#[test]
fn asks_the_person_and_never_the_judge_for_a_read_the_agent_asks_to_do_itself() {
    local(async {
        let judge = FakeJudge::covering();
        let session = reading().judged_by(&judge).answered("reject");
        let turn = session.turn("ask", "docs/a.md").await;
        assert_eq!(judge.calls(), 0);
        assert_eq!(turn.asked, [None]);
        assert_eq!(turn.decisions, ["ask:reject_once"]);
    });
}

#[test]
fn asks_the_person_without_contacting_the_judge_when_the_description_would_carry_a_session_secret() {
    local(async {
        let judge = FakeJudge::covering();
        let mut session = reading().judged_by(&judge).answered("reject");
        session.secret = true;
        let turn = session.turn("read", &format!("docs/{DUMMY_SECRET}.md")).await;
        assert_eq!(judge.calls(), 0);
        assert_eq!(turn.verdict(), "outside-envelope");
        // The same session's read of a file whose description holds no secret still reaches the judge.
        let turn = session.turn("read", "docs/a.md").await;
        assert_eq!(judge.calls(), 1);
        assert!(turn.asked.is_empty());
    });
}

#[test]
fn reads_only_the_very_file_the_judge_was_shown_one_replaced_while_it_decided_goes_to_the_person() {
    local(async {
        let judge = FakeJudge::covering();
        let mut session = reading().answered("reject");
        let (decide, dir) = (judge.judge(), session.dir.path().to_owned());
        session.judge = Some(Rc::new(move |input, signal| {
            let (answer, docs) = (decide(input, signal), dir.join("docs"));
            Box::pin(async move {
                let answer = answer.await;
                fs::write(docs.join("other.md"), "swapped\n").unwrap();
                fs::rename(docs.join("other.md"), docs.join("a.md")).unwrap();
                answer
            })
        }));
        let turn = session.turn("read", "docs/a.md").await;
        assert_eq!(judge.calls(), 1);
        // The allow was for the file the I/O was bound to; the one now there is another, so a person is asked.
        assert_eq!(turn.verdict(), "changed-since");
        turn.refused();
        assert!(!turn.outcome.to_string().contains("swapped"));
    });
}

#[test]
fn does_not_read_a_judged_file_that_stopped_being_eligible_after_the_decision_before_the_io() {
    local(async {
        // A second name outside the workspace: the single-link rule the judge relied on no longer holds.
        let (session, outside) = (reading(), TempWorkspace::new());
        let (file, second) = (session.dir.join("docs/a.md"), outside.join("a.md"));
        let linked = changed_before_io(session, move || fs::hard_link(&file, &second).unwrap()).await;
        linked.refused();
        assert!(outside.join("a.md").exists());
        assert!(!linked.outcome.to_string().contains("hello"));
        // The allowed file moved away and another put at its name: not the file bound, so not read.
        let session = reading();
        let (file, aside) = (session.dir.join("docs/a.md"), session.dir.join("docs/moved.md"));
        let moved = changed_before_io(session, move || {
            fs::rename(&file, &aside).unwrap();
            fs::write(&file, "other\n").unwrap();
        })
        .await;
        moved.refused();
        assert!(!moved.outcome.to_string().contains("other"));
    });
}

#[test]
fn does_not_read_a_judged_file_once_a_typed_restriction_that_covers_it_appears_before_the_io() {
    local(async {
        // A person's ask rule for the docs, written after the judge allowed the read and before it is carried out.
        let rule = json!({ "match": { "kind": "read" }, "decision": "ask" });
        let restriction = json!({ "version": 1, "agents": { "prober": { "rules": [rule] } } }).to_string();
        let session = reading();
        let sidecar = session.sidecar();
        let turn = changed_before_io(session, move || fs::write(&sidecar, &restriction).unwrap()).await;
        turn.refused();
        assert!(!turn.outcome.to_string().contains("hello"));
        // Without the new rule the same read is allowed and carried out: the restriction is what stopped it.
        assert_eq!(changed_before_io(reading(), || ()).await.outcome, hello());
    });
}

#[test]
fn asks_without_a_judge_as_before() {
    local(async {
        let turn = reading().answered("allow").turn("read", "docs/a.md").await;
        assert_eq!(turn.asked, [None]);
        assert_eq!(turn.outcome, hello());
    });
}
