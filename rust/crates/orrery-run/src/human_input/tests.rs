//! The ports, from the last test of packages/engine/test/human-input.test.ts and the comments in
//! packages/engine/src/human-input.ts. The questions a run asks are tested with the orchestrator.

use orrery_testkit::{local, settle};
use pretty_assertions::assert_eq;

use super::*;

fn query(kind: HumanInputKind, options: &[&str]) -> HumanInputQuery {
    HumanInputQuery {
        run_id: "r".into(),
        step_run_id: "s".into(),
        request_id: "hi".into(),
        kind,
        question: "rm -rf?".into(),
        options: options
            .iter()
            .map(|word| GateOption::new((*word).into(), (*word).into()))
            .collect(),
        permission_options: None,
        elicitation: None,
        needs_person: false,
        context: JsonObject::new(),
        presentation: RefCell::default(),
        signal: None,
        answer_note: RefCell::default(),
        live: RefCell::default(),
        on_note: None,
    }
}

async fn answer(port: &dyn HumanInputPort, query: HumanInputQuery) -> Result<Option<String>> {
    port.ask(Rc::new(query))?.await
}

fn form() -> ElicitationForm {
    ElicitationForm {
        message: "Which database?".into(),
        fields: Vec::new(),
    }
}

/// Keeps the question open and remembers the signal it was given.
#[derive(Default)]
struct Silent {
    asked: RefCell<Vec<Rc<HumanInputQuery>>>,
}

impl HumanInputPort for Silent {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        self.asked.borrow_mut().push(query);
        let (answer, open) = Promise::with_resolver();
        std::mem::forget(open);
        Ok(answer)
    }

    fn records_answer(&self, _query: &HumanInputQuery) -> bool {
        true
    }
}

#[test]
fn cancels_agent_permission_asks_instead_of_parking() {
    local(async {
        let asked = answer(
            &PausingHumanInput,
            query(HumanInputKind::Permission, &["allow", "reject"]),
        )
        .await;
        assert_eq!(asked.unwrap(), None);
        let question = HumanInputQuery {
            elicitation: Some(form()),
            ..query(HumanInputKind::Question, &[])
        };
        assert_eq!(answer(&PausingHumanInput, question).await.unwrap(), None);
    });
}

#[test]
fn parks_a_gate_with_what_the_run_needs_to_ask_again() {
    local(async {
        let gate = query(HumanInputKind::Decision, &["ship", "hold"]);
        let error = answer(&PausingHumanInput, gate).await.unwrap_err();
        assert!(is_human_input_pending(&error));
        assert_eq!(error.message(), "waiting for a human: rm -rf?");
        assert_eq!(
            error.details().map(|details| json!(details)),
            Some(json!({ "requestId": "hi", "stepRunId": "s" }))
        );
        assert_eq!(error.attached::<HumanInputPending>().unwrap().question, "rm -rf?");
    });
}

#[test]
fn an_unattended_run_never_takes_the_first_permission_option() {
    local(async {
        let first = auto_human_input(None);
        let named = auto_human_input(Some("allow".into()));
        let gate = |words: &[&str]| query(HumanInputKind::Decision, words);
        let permission = |words: &[&str]| query(HumanInputKind::Permission, words);
        assert_eq!(
            answer(&*first, gate(&["ship", "hold"])).await.unwrap(),
            Some("ship".into())
        );
        assert_eq!(answer(&*first, gate(&[])).await.unwrap(), None);
        assert_eq!(answer(&*named, gate(&["ship"])).await.unwrap(), Some("allow".into()));
        assert_eq!(answer(&*first, permission(&["allow", "reject"])).await.unwrap(), None);
        assert_eq!(
            answer(&*named, permission(&["reject", "allow"])).await.unwrap(),
            Some("allow".into())
        );
        assert_eq!(
            answer(&*named, permission(&["allow_once", "reject"])).await.unwrap(),
            None
        );
        let question = HumanInputQuery {
            elicitation: Some(form()),
            ..gate(&["postgres"])
        };
        assert_eq!(answer(&*named, question).await.unwrap(), None);
    });
}

#[test]
fn an_abort_ends_the_wait_with_its_reason_and_reaches_the_port() {
    local(async {
        let silent = Rc::new(Silent::default());
        let controller = AbortController::new();
        let port = abortable_human_input(silent.clone(), controller.signal());
        assert!(port.records_answer(&query(HumanInputKind::Decision, &[])));
        let waiting = port.ask(Rc::new(query(HumanInputKind::Decision, &["ship"]))).unwrap();
        assert_eq!(silent.asked.borrow().len(), 1);
        settle().await;
        assert!(!waiting.is_settled());

        controller.abort("run cancelled");
        let error = waiting.await.unwrap_err();
        assert!(error.is(ErrorCode::Cancelled));
        assert_eq!(error.message(), "run cancelled");
        assert!(silent.asked.borrow()[0].signal.as_ref().unwrap().aborted());

        // Already cancelled: the port is not asked at all.
        let late = answer(&*port, query(HumanInputKind::Decision, &["ship"])).await;
        assert!(late.unwrap_err().is(ErrorCode::Cancelled));
        assert_eq!(silent.asked.borrow().len(), 1);
    });
}
