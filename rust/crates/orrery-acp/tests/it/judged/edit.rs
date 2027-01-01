//! The experimental edit class end to end (#701 per-kind switches): an agent asks Orrery to write a file, the typed
//! rules ask, and a judged rule naming `edit` gets the judge's recommendation recorded with the ask. It allows
//! nothing (#701 review: a path does not show what a write changes): the person answers every time.
//!
//! From packages/agents/test/judged-edit-session-701.test.ts.

use orrery_model::permission::JudgedKind;
use orrery_testkit::local;
use serde_json::json;

use super::{FakeJudge, Judged};

fn writing() -> Judged {
    let docs =
        json!({ "match": { "kind": "edit", "pathPrefix": "docs" }, "judge": { "criterion": "Editing the docs." } });
    Judged::new(docs, "before\n")
}

#[test]
fn records_the_judges_covered_verdict_as_advice_and_the_person_still_answers() {
    local(async {
        let edit = FakeJudge::covering();
        let mut session = writing().judged_by(&FakeJudge::covering()).answered("reject");
        session.kinds.edit = Some(edit.judge());
        let rejected = session.turn("write", "docs/a.md").await;
        assert_eq!(session.content(), "before\n");
        assert_eq!(rejected.decisions[0], "fs:judged:advisory");
        let recorded = rejected.rules[0].as_ref().unwrap().judge.as_ref().unwrap();
        assert_eq!(
            (recorded.kind, recorded.advisory, recorded.verdict.as_str()),
            (Some(JudgedKind::Edit), Some(true), "covered")
        );
        {
            let asked = edit.asked.borrow();
            assert_eq!(asked[0].action.kind, "edit");
            assert_eq!(asked[0].action.locations, ["docs/a.md"]);
        }
        // The same advice goes with the ask, so the person sees it where they answer.
        assert_eq!(rejected.verdict(), "covered");
        let advice = rejected.asked[0].as_ref().unwrap();
        assert_eq!((advice.kind, advice.advisory), (Some(JudgedKind::Edit), true));
        assert_eq!(advice.reason_code.as_deref(), Some("matches-criterion"));

        let allowed = session.answered("allow");
        assert_eq!(allowed.turn("write", "docs/a.md").await.asked.len(), 1);
        assert_eq!(allowed.content(), "written\n");
    });
}

#[test]
fn asks_without_advice_when_there_is_no_edit_judge() {
    local(async {
        let session = writing().judged_by(&FakeJudge::covering()).answered("reject");
        let turn = session.turn("write", "docs/a.md").await;
        assert_eq!(turn.asked, [None]);
        assert!(!turn.decisions.iter().any(|decision| decision == "fs:judged:advisory"));
        assert_eq!(session.content(), "before\n");
    });
}

#[test]
fn is_not_used_without_the_read_judge_as_the_experimental_classes_ride_with_it() {
    local(async {
        let edit = FakeJudge::covering();
        let mut session = writing().answered("reject");
        session.kinds.edit = Some(edit.judge());
        session.turn("write", "docs/a.md").await;
        assert_eq!(edit.calls(), 0);
        assert_eq!(session.content(), "before\n");
    });
}
